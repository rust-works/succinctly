//! `succinctly yq -o=hcl` (#7245): a port of yq's HCL encoder and of `hclwrite`'s layout.
//!
//! An entry is a block (`key {`) when its value is a block-style mapping and an attribute (`key = value`)
//! otherwise; a chain of one-entry mappings gives a block's labels (`a "b" "c" {`); and an unquoted string
//! that is an attribute's value is an HCL expression. So the encoder reads the document's nodes, for their
//! style. HCL that yq writes and no reader takes, or that holds another value, is refused.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::jq::document::{DocumentCursor, DocumentElements, DocumentFields, DocumentValue};
use crate::jq::eval::note_output_encoder_result;
use crate::jq::go_print::is_print;
use crate::jq::value::{assert_value_tree_depth, correct_shortest_decimal_tiebreak};

use super::{yq_type_tag_read, EvalError, GenericResult, OwnedValue};

type Entry = (String, Node);

/// A document node as the encoder reads it.
enum Node {
    /// A null, a boolean or a number, as HCL spells it.
    Literal(String),
    /// A string, and its style (`""` for a plain one).
    Str(String, &'static str),
    Seq(Vec<Self>),
    /// A mapping, and whether it is a flow one.
    Map(bool, Vec<Entry>),
}

fn refuse<T>(what: &str) -> Result<T, EvalError> {
    let message = format!("failed to encode HCL: {what}");
    Err(EvalError::output_encoder(message))
}

/// The HCL text of the mapping at `cursor`.
#[cold]
#[inline(never)]
pub(super) fn encode<V: DocumentValue>(cursor: Option<V::Cursor>) -> GenericResult<V> {
    let text = cursor.map_or_else(
        || refuse("no document node"),
        |c| {
            refuse_comment_above(&c)?;
            let mut writer = Writer::default();
            if let Node::Map(_, entries) = read_node(&c, c.document_has_comments(), 0)? {
                writer.body(&entries)?;
            }
            Ok(writer.out)
        },
    );
    match text {
        Ok(text) => {
            // A mapping is a match for `-e`.
            note_output_encoder_result(&OwnedValue::Bool(true));
            GenericResult::Owned(OwnedValue::String(text.into()))
        }
        Err(e) => GenericResult::Error(e),
    }
}

/// yq puts a comment above every line that looks like its entry's, in no fixed order. A document's header
/// is no node's, and yq drops it.
fn refuse_comment_above<C: DocumentCursor>(node: &C) -> Result<(), EvalError> {
    if node.head_comment_yq_raw().iter().any(|l| l.contains('#')) {
        return refuse("a comment above a mapping or a key is not supported yet");
    }
    Ok(())
}

/// `comments` is whether yq reads the head comments here: in no sequence.
fn read_node<C: DocumentCursor>(
    cursor: &C,
    comments: bool,
    depth: usize,
) -> Result<Node, EvalError> {
    assert_value_tree_depth(depth);
    if cursor.is_alias() || cursor.explicit_tag().is_some() {
        return refuse("an alias or an explicit tag is not supported yet");
    }
    let value = cursor.value();
    if let Some(mut fields) = value.as_object().filter(|f| !f.is_merge_resolved()) {
        let mut entries = Vec::new();
        let mut seen = BTreeSet::new();
        while let Some((key_cursor, value_cursor, rest)) = fields.uncons_cursors() {
            fields = rest;
            if comments {
                refuse_comment_above(&key_cursor)?;
            }
            let Node::Str(key, _) = read_node(&key_cursor, false, depth + 1)? else {
                return refuse("a key that is not a string is not supported yet");
            };
            if !seen.insert(key.clone()) {
                return refuse(&format!("the key {key:?} is repeated"));
            }
            entries.push((key, read_node(&value_cursor, comments, depth + 1)?));
        }
        return Ok(Node::Map(cursor.style() == "flow", entries));
    }
    if let Some(mut elements) = value.as_array() {
        let mut items = Vec::new();
        while let Some((element, rest)) = elements.uncons_cursor() {
            elements = rest;
            items.push(read_node(&element, false, depth + 1)?);
        }
        return Ok(Node::Seq(items));
    }
    let tag = yq_type_tag_read(&value, Some(*cursor))?;
    let source = cursor.plain_scalar_source(&value);
    match tag.as_str() {
        "!!null" => Ok(Node::Literal("null".to_string())),
        // yq writes `True` as `false`.
        "!!bool" => match (source.as_deref(), value.as_bool()) {
            (None | Some("true" | "false"), Some(truth)) => Ok(Node::Literal(truth.to_string())),
            _ => refuse("write a boolean as `true` or `false`"),
        },
        "!!int" | "!!float" => {
            let text = match (source.or_else(|| value.number_text()), value.as_i64()) {
                (Some(text), _) => text.to_string(),
                (None, Some(n)) => n.to_string(),
                (None, None) => value.as_f64().map_or_else(String::new, |f| f.to_string()),
            };
            match number(&text, cursor.canonicalize_numbers()) {
                Some(number) => Ok(Node::Literal(number)),
                None => refuse(&format!("the number `{text}` would change")),
            }
        }
        "!!str" | "!!timestamp" => {
            let quoted = tag == "!!timestamp";
            let style = if quoted { "double" } else { cursor.style() };
            Ok(Node::Str(value.as_str().unwrap_or_default().into(), style))
        }
        _ => refuse(&format!("a {tag} node or a merge key is not supported yet")),
    }
}

/// What yq makes of a number's text, or `None` where it reads another number (`0x10` is `0` to its
/// `Sscanf`, `1_000` is `1`), an octal, an integer past 64 bits, or a JSON float past 2^53.
fn number(text: &str, json: bool) -> Option<String> {
    let digits = text.trim_start_matches(['+', '-']);
    if digits.bytes().all(|b| b.is_ascii_digit()) {
        let zero_led = digits.starts_with('0') && text != "0";
        let n = text.parse::<i64>().ok().filter(|_| !zero_led)?;
        return Some(n.to_string());
    }
    // Not `.inf`, `0x10` or `1_000.5`.
    if text.contains(|c: char| !c.is_ascii_digit() && !".eE+-".contains(c)) {
        return None;
    }
    let limit = if json {
        9_007_199_254_740_992.0
    } else {
        f64::MAX
    };
    let f = text.parse::<f64>().ok();
    let f = f.filter(|f| (-limit..=limit).contains(f))?;
    // yq's JSON reader keeps no negative zero.
    let f = if json { f + 0.0 } else { f };
    Some(correct_shortest_decimal_tiebreak(f, f.to_string(), 0))
}

/// yq's `isValidHCLIdentifier`, which knows only ASCII.
fn is_identifier(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Whether `c` is surely what it was after the NFC normalization `cty` gives every string: the blocks
/// in common use that hold no combining mark and no character that decomposes to another.
fn is_nfc_stable(c: char) -> bool {
    matches!(u32::from(c), 0..=0x2ff | 0x400..=0x482 | 0x2010..=0x2027 | 0x3041..=0x3096
        | 0x4e00..=0x9fff | 0xac00..=0xd7a3 | 0x1f300..=0x1f64f)
}

/// The output, a line at a time: `hclwrite` indents a line by the brackets left open above it.
#[derive(Default)]
struct Writer {
    out: String,
    line: String,
    /// Brackets opened less brackets closed on `line`.
    net: isize,
    /// For each line that left brackets open, how many are open still.
    open: Vec<isize>,
}

impl Writer {
    fn end_line(&mut self) {
        for _ in self.net..0 {
            if let Some(open) = self.open.last_mut() {
                *open -= 1;
                if *open == 0 {
                    self.open.pop();
                }
            }
        }
        self.out.push_str(&"  ".repeat(self.open.len()));
        self.out.push_str(&self.line);
        self.out.push('\n');
        self.line.clear();
        if self.net > 0 {
            self.open.push(self.net);
        }
        self.net = 0;
    }

    fn bracket(&mut self, bracket: char) {
        self.net += if matches!(bracket, '{' | '[') { 1 } else { -1 };
        self.line.push(bracket);
    }

    /// `text` as `hclwrite`'s `escapeQuotedStringLit` quotes it.
    fn quoted(&mut self, text: &str) -> Result<(), EvalError> {
        // yq takes any spaces before a `=` for alignment and leaves one, in a string too.
        if text.contains("  =") || !text.chars().all(is_nfc_stable) {
            return refuse(&format!("the string {text:?} would change"));
        }
        self.line.push('"');
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\n' | '\r' | '\t' | '"' | '\\' => self.line.extend(c.escape_default()),
                '$' | '%' if chars.peek() == Some(&'{') => self.line.extend([c, c]),
                c if is_print(c) => self.line.push(c),
                // None that is stable is past U+FFFF, where the escape is another.
                c => self.line.push_str(&format!("\\u{:04x}", u32::from(c))),
            }
        }
        self.line.push('"');
        Ok(())
    }

    /// The value of an attribute.
    fn attribute(&mut self, value: &Node) -> Result<(), EvalError> {
        match value {
            Node::Str(text, "" | "literal") => {
                // `var.x` is read back as itself. A JSON string `"true"` would be read back as a boolean.
                if !text.split('.').all(is_identifier)
                    || matches!(text.as_str(), "true" | "false" | "null")
                {
                    let what = "an unquoted string is an expression in yq's HCL";
                    return refuse(&format!("{what}, and {text:?} is not a name; quote it"));
                }
                self.line.push_str(text);
                Ok(())
            }
            // yq writes the text as it is, with nothing escaped.
            Node::Str(text, "double") if text.contains("${") => {
                refuse(&format!("the template {text:?} is not supported yet"))
            }
            other => self.expression(other),
        }
    }

    /// `hclwrite`'s tokens for a value: every string is quoted and a mapping's keys are sorted.
    fn expression(&mut self, value: &Node) -> Result<(), EvalError> {
        match value {
            Node::Literal(text) => self.line.push_str(text),
            Node::Str(text, _) => self.quoted(text)?,
            Node::Seq(items) => {
                self.bracket('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.line.push_str(", ");
                    }
                    self.expression(item)?;
                }
                self.bracket(']');
            }
            Node::Map(_, entries) => {
                self.bracket('{');
                if !entries.is_empty() {
                    self.end_line();
                }
                let mut sorted: Vec<&Entry> = entries.iter().collect();
                sorted.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
                for (key, item) in sorted {
                    // `{ for = 1 }` starts a `for` expression.
                    if key == "for" || !key.is_ascii() {
                        return refuse(&format!("the key {key:?} is not supported yet"));
                    }
                    if is_identifier(key) {
                        self.line.push_str(key);
                    } else {
                        self.quoted(key)?;
                    }
                    self.line.push_str(" = ");
                    self.expression(item)?;
                    self.end_line();
                }
                self.bracket('}');
            }
        }
        Ok(())
    }

    /// The entries of the root or of a block.
    fn body(&mut self, entries: &[Entry]) -> Result<(), EvalError> {
        for (key, value) in entries {
            if !is_identifier(key) {
                return refuse(&format!("the key {key:?} is no HCL identifier"));
            }
            self.line.push_str(key);
            if let Node::Map(false, entries) = value {
                self.block(entries)?;
            } else {
                self.line.push_str(" = ");
                self.attribute(value)?;
            }
            self.end_line();
        }
        Ok(())
    }

    /// A block after its type: its labels, then its body.
    fn block(&mut self, entries: &[Entry]) -> Result<(), EvalError> {
        let mut body = entries;
        let mut labels = 0;
        while let [(label, Node::Map(_, entries))] = body {
            self.line.push(' ');
            self.quoted(label)?;
            labels += 1;
            body = entries;
        }
        let is_block = |(_, node): &Entry| matches!(node, Node::Map(false, _));
        if labels > 1 && !body.is_empty() && body.iter().all(is_block) {
            return refuse("yq loses the last label of a block that holds only blocks");
        }
        self.line.push(' ');
        self.bracket('{');
        self.end_line();
        self.body(body)?;
        self.bracket('}');
        Ok(())
    }
}
