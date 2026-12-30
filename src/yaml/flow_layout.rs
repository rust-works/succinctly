//! The text of a flow collection with comments inside it, laid out the way go-yaml writes it
//! (#2708, #6334). Shared by the DOM emitter of `succinctly yq` and the cursor route, which stream
//! the same collections through different walkers.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// One element of a flow collection being rendered: its text, and the line comment
/// it carries (#2708).
pub struct FlowItem {
    pub text: String,
    /// The element's own trailing comment, `#` and all, possibly several lines.
    pub comment: Option<String>,
    /// Whether the element is itself a collection (empty or not), which takes its
    /// comment differently from a scalar. An alias to one is not: it is written `*x`.
    pub container: bool,
    /// Whether the element is a mapping that is not empty (and not an alias), which takes the
    /// comma before a foot inside its `}` when it is a sequence's last element.
    pub mapping: bool,
    /// Comments written on lines of their own above the element, `#` and all (#6334).
    pub head: Vec<String>,
    /// Comments written on lines of their own below the element (#6334); a mapping entry's are its
    /// key's.
    pub foot: Vec<String>,
    /// The head comment of a mapping entry's scalar value (`{a:` / `# c` / `1}`), `#` and all, which
    /// go-yaml writes after the value (#9970).
    pub value_head: Vec<String>,
}

/// Put each value's head comment where go-yaml writes it: above the next entry, or nowhere when that
/// has a head comment of its own, and below the foot of the last entry after an empty line (#9970).
#[cold]
#[inline(never)]
fn place_value_heads(items: &mut [FlowItem]) {
    for i in 0..items.len() {
        let mut held = core::mem::take(&mut items[i].value_head);
        if held.is_empty() {
            continue;
        }
        if let Some(next) = items.get_mut(i + 1) {
            if next.head.is_empty() {
                next.head = held;
            }
        } else {
            let foot = &mut items[i].foot;
            if foot.last().is_some_and(|line| !line.is_empty()) {
                foot.push(String::new());
            }
            foot.append(&mut held);
        }
    }
}

/// The indent a flow collection's elements continue at after a line break (#2708).
///
/// That is go-yaml's `emitter.indent` once it has entered the collection. The collection's
/// caller computed that as `indent`, except at the document root, where it is empty
/// and the first flow level is one step in.
#[must_use]
pub fn flow_continuation(indent: &str, step: &str) -> String {
    if indent.is_empty() { step } else { indent }.to_string()
}

/// A flow collection's text, `[a, b]` or `{k: v}`, with element line comments placed as go-yaml does.
///
/// `continuation` is the indent the elements continue at after a line break (#2708) and `owner`
/// the indent of the container the collection sits in, where a closing `]` goes.
///
/// A `#` comment runs to the end of the line, so a commented element breaks the
/// line. After a scalar (an alias too) the comma comes first (`[1, # c`) and the
/// next element continues on the next line at `continuation`; when it was the last,
/// go-yaml has written a trailing comma and the closing bracket gets a line of its
/// own. After a collection (an empty one too) the comment follows the closing
/// bracket with no comma (`[[1] # c`) and the comma opens the next line at column 0
/// (`, 2]`). A further line of a multi-line comment sits at `continuation`. A `]`
/// closes at `owner`, but a `}` always at column 0, which go-yaml does not do
/// consistently. Without a comment this is the elements joined by `, `.
///
/// A comment on a line of its own above an element (its head, #6334) sits on a line of its own at
/// `continuation` before the element, which starts a line of its own too; the comma that precedes
/// it ends the line above. One below an element (its foot) follows the element's comma the same way,
/// and then the closing bracket gets a line of its own, or an empty line comes before the next
/// element. A foot on a sequence's element that is a collection comes before the comma instead,
/// which opens the line after it, or is not written when the element is the last. The head comment of
/// a mapping entry's scalar value goes after the value ([`FlowItem::value_head`]).
///
/// Out of line to keep the recursive emitter's frame small (see
/// `emit_yaml_value_panics_past_nesting_depth_limit_1017`).
#[inline(never)]
#[must_use]
pub fn render_flow(
    open: char,
    close: char,
    mut items: Vec<FlowItem>,
    continuation: &str,
    owner: &str,
) -> String {
    if items.iter().any(|item| !item.value_head.is_empty()) {
        place_value_heads(&mut items);
    }
    if items
        .iter()
        .all(|item| item.comment.is_none() && item.head.is_empty() && item.foot.is_empty())
    {
        let joined = items
            .into_iter()
            .map(|item| item.text)
            .collect::<Vec<_>>()
            .join(", ");
        return format!("{open}{joined}{close}");
    }
    #[derive(PartialEq)]
    enum Pending {
        Nothing,
        AfterScalar,
        AfterCollection,
        /// The comma before the foot is still to be written.
        AfterFoot,
        /// The comma was written before the foot.
        AfterCommaAndFoot,
    }
    let mut out = String::from(open);
    let mut pending = Pending::Nothing;
    for (i, item) in items.into_iter().enumerate() {
        let headed = !item.head.is_empty();
        match pending {
            Pending::Nothing if i > 0 => out.push_str(if headed { "," } else { ", " }),
            Pending::Nothing => {}
            Pending::AfterScalar if !headed => {
                out.push('\n');
                out.push_str(continuation);
            }
            Pending::AfterScalar => {}
            Pending::AfterCollection => out.push_str(if headed { "\n," } else { "\n, " }),
            // go-yaml leaves an empty line between that comma and a head comment.
            Pending::AfterFoot => out.push_str(if headed { "\n,\n" } else { "\n, " }),
            Pending::AfterCommaAndFoot => {
                out.push('\n');
                if !headed {
                    out.push('\n');
                    out.push_str(continuation);
                }
            }
        }
        for line in &item.head {
            out.push('\n');
            if !line.is_empty() {
                out.push_str(continuation);
                out.push_str(line);
            }
        }
        if headed {
            out.push('\n');
            out.push_str(continuation);
        }
        // A blank line recorded after the element's foot is not part of it.
        let own_foot = item
            .foot
            .strip_suffix(&[String::new()][..])
            .unwrap_or(&item.foot);
        // go-yaml writes the comma before a foot inside the `}` of a sequence's element when
        // that is a mapping with members, and none after a sequence's last collection (below).
        match item.text.strip_suffix('}') {
            Some(body)
                if open == '['
                    && item.mapping
                    && !own_foot.is_empty()
                    && !item.text.ends_with("\n}") =>
            {
                out.push_str(body);
                out.push_str(",}");
            }
            _ => out.push_str(&item.text),
        }
        pending = Pending::Nothing;
        if let Some(comment) = item.comment {
            let mut lines = comment.split('\n');
            out.push_str(if item.container { " " } else { ", " });
            out.push_str(lines.next().unwrap_or_default());
            for line in lines {
                out.push('\n');
                if !line.is_empty() {
                    out.push_str(continuation);
                    out.push_str(line);
                }
            }
            pending = if item.container {
                Pending::AfterCollection
            } else {
                Pending::AfterScalar
            };
        }
        if !own_foot.is_empty() {
            // go-yaml writes the comma before the foot of a mapping's entry and of a sequence's
            // scalar (where a line comment has not written it), and after that of a sequence's
            // collection.
            let comma_after_foot = open == '[' && item.container;
            if !comma_after_foot {
                match pending {
                    Pending::Nothing => out.push(','),
                    Pending::AfterCollection => out.push_str("\n,"),
                    // The comma is written, before the line comment.
                    _ => {}
                }
            }
            push_comment_lines(&mut out, own_foot, continuation);
            pending = if comma_after_foot {
                Pending::AfterFoot
            } else {
                Pending::AfterCommaAndFoot
            };
        }
    }
    if pending != Pending::Nothing {
        out.push('\n');
        if close == ']' {
            out.push_str(owner);
        }
    }
    out.push(close);
    out
}

/// Each comment line of `lines` on a line of its own at `indent`; an empty one stays empty.
fn push_comment_lines(out: &mut String, lines: &[String], indent: &str) {
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(indent);
            out.push_str(line);
        }
    }
}
