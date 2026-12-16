//! The presentation gate of ADR-0030 P2 (#5429): whether the value being built may be printed as
//! YAML with the presentation of the nodes it was copied from, and the [`SrcRef`] stamps that name
//! those nodes.
//!
//! The yq runner opens the gate ([`enter`]) for one document's evaluation, and only where the
//! output is YAML, the run is a read (a write reconciles its own presentation by position), and so
//! the result's presentation tree would otherwise be empty. Nothing else opens it, so jq mode and
//! `-o=json` never stamp. Inside the gate a builder that copies document nodes into an owned array
//! asks [`stamp`] for each node's handle: O(1), the cursor's balanced-parentheses position. Nothing
//! is resolved until output, where a node with nothing to say resolves to the empty tree.
//!
//! A node whose own lines cannot hold presentation ([`may_hold_presentation_in`]) is not stamped,
//! so plain YAML builds no trees. Only the node's lines are read, so a small copy out of a large
//! document reads little, and nothing is cached between nodes. The filter may answer a false positive (time), never a false negative (presentation
//! dropped): it counts the spellings yq keeps that no mark byte announces, `True`/`FALSE` and the
//! empty null of `a:`.
//!
//! A handle is resolved only against the document whose gate made it ([`resolve`]): one stamped
//! in another document's evaluation, or under a gate a nested evaluation opened, answers `None`,
//! and its node keeps no presentation (today's behaviour) rather than another document's.
//!
//! **Internal and unstable**, as [`NodeSource`](super::NodeSource) is.

use super::value::SrcRef;

/// Whether `text` may spell presentation that a copied node carries and its value does not.
///
/// That is a mark byte: a comment (`#`), quoting (`'`, `"`), a flow collection (`[`, `{`, `]`, `}`), a block
/// scalar (`|`, `>`), an anchor or alias (`&`, `*`), a tag (`!`), an explicit key or a directive
/// (`?`, `%`), a merge key (`<`), a document marker (`--`); a spelling the value does not keep
/// (`~`, an `N` before `u` for `Null`/`NULL`, a `T` before `r` and an `F` before `a` for
/// `True`/`TRUE`/`False`/`FALSE`); or an empty value (a key or a dash with nothing after it). Every other spelling
/// yq keeps (`0x1F`, `1e3`, `+5`, `.inf`) the value itself keeps.
pub fn may_hold_presentation(text: &[u8]) -> bool {
    may_hold_presentation_in(text, 0, text.len())
}

/// [`may_hold_presentation`] for the lines of `text` in `from..to`, the copied node's own.
///
/// A small copy out of a large plain document reads only its own lines. An empty value on the
/// last line is judged by the line after it, wherever that is.
pub fn may_hold_presentation_in(text: &[u8], from: usize, to: usize) -> bool {
    // A fixed-size block is tested without a branch per byte, which the compiler vectorizes
    // (about 0.1 ns a byte on an Apple M-series core). Each byte is tested with the one after it:
    // for a mark, and for a line end that may close an empty value, whose line is then read.
    const BLOCK: usize = 64;
    let to = to.min(text.len());
    let mut start = from.min(to);
    while start + BLOCK < to {
        let block = &text[start..start + BLOCK];
        let next = &text[start + 1..=start + BLOCK];
        let mut hit = 0u8;
        let mut ends = [0u8; BLOCK];
        for ((&b, &after), end) in block.iter().zip(next).zip(&mut ends) {
            hit |= u8::from(is_mark(b, after));
            *end = u8::from(may_end_empty(b, after));
        }
        if hit != 0 {
            return true;
        }
        // The line ends found, eight flags to a word, so a word with none is passed at once.
        for (group, flags) in ends.chunks_exact(8).enumerate() {
            let mut word = u64::from_le_bytes(flags.try_into().unwrap_or([0; 8]));
            while word != 0 {
                let byte = word.trailing_zeros() / 8;
                if empty_value_line_ends_at(text, start + group * 8 + byte as usize + 1) {
                    return true;
                }
                word &= !(0xff << (byte * 8));
            }
        }
        start += BLOCK;
    }
    (start..to).any(|at| {
        let after = text.get(at + 1).copied().unwrap_or(b'\n');
        is_mark(text[at], after)
            || (may_end_empty(text[at], after) && empty_value_line_ends_at(text, at + 1))
    })
}

/// Whether byte `b`, followed by `next`, is one [`may_hold_presentation`] looks for. Bitwise on
/// purpose: a short-circuiting `||` is a branch per byte, which the block loop must not have.
#[inline(always)]
#[allow(clippy::needless_bitwise_bool)]
fn is_mark(b: u8, next: u8) -> bool {
    let next = next | 0x20;
    (b == b'#')
        | (b == b'\'')
        | (b == b'"')
        | (b == b'[')
        | (b == b'{')
        | (b == b']')
        | (b == b'}')
        | (b == b'|')
        | (b == b'>')
        | (b == b'&')
        | (b == b'*')
        | (b == b'!')
        | (b == b'~')
        | (b == b'?')
        | (b == b'%')
        | (b == b'<')
        | ((b == b'-') & (next == (b'-' | 0x20)))
        | ((b == b'N') & (next == b'u'))
        | ((b == b'T') & (next == b'r'))
        | ((b == b'F') & (next == b'a'))
}

/// Whether `b` is the last byte of a line, before `next`, that may end in an empty value: a `:`,
/// a `-`, or trailing blanks (which [`empty_value_line_ends_at`] looks past).
#[inline(always)]
#[allow(clippy::needless_bitwise_bool)]
fn may_end_empty(b: u8, next: u8) -> bool {
    ((next == b'\n') | (next == b'\r')) & ((b == b':') | (b == b'-') | (b == b' ') | (b == b'\t'))
}

/// Whether the line of block-style `text` (one with no mark byte, so no flow, quoting or comment)
/// that ends at `end` holds an empty value: it ends in `:` (a key) or is only dashes (an item),
/// and no line indented past the key or the last dash follows, nor, for a key, a `-` item at the
/// key's own column, which is the key's sequence. Anything it is unsure of answers `true`.
fn empty_value_line_ends_at(text: &[u8], end: usize) -> bool {
    let start = text[..end]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |at| at + 1);
    let line = &text[start..end];
    let line = &line[..line.len()
        - line
            .iter()
            .rev()
            .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r'))
            .count()];
    // The column of the key or the item's content, past the dashes that open items on it.
    let mut col = line.iter().take_while(|&&b| b == b' ').count();
    let mut last_dash = None;
    while line.get(col) == Some(&b'-') && matches!(line.get(col + 1), None | Some(b' ')) {
        last_dash = Some(col);
        col += 1;
        col += line[col..].iter().take_while(|&&b| b == b' ').count();
    }
    let (column, key) = if col >= line.len() {
        match last_dash {
            Some(dash) => (dash, false),
            None => return false,
        }
    } else if line.ends_with(b":") {
        (col, true)
    } else {
        return false;
    };
    // The next line with anything on it.
    let mut at = end;
    let next = loop {
        match text[at..].iter().position(|&b| b == b'\n') {
            None => return true,
            Some(nl) => {
                let from = at + nl + 1;
                let to = text[from..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(text.len(), |len| from + len);
                let line = &text[from..to];
                if line.iter().any(|&b| !matches!(b, b' ' | b'\t' | b'\r')) {
                    break line;
                }
                at = to;
            }
        }
    };
    let indent = next.iter().take_while(|&&b| b == b' ').count();
    let holds_value = indent > column
        || (key
            && indent == column
            && next.get(indent) == Some(&b'-')
            && matches!(next.get(indent + 1), None | Some(b' ' | b'\r')));
    !holds_value
}

#[cfg(feature = "std")]
mod imp {
    use super::SrcRef;
    use std::cell::Cell;

    /// The open gate: its document slot, and the document token of the index it was opened for.
    #[derive(Clone, Copy)]
    struct Open {
        slot: u32,
        token: usize,
        /// Set once a mapping construction found the whole document plain: no later one stamps.
        plain_constructions: bool,
    }

    thread_local! {
        static OPEN: Cell<Option<Open>> = const { Cell::new(None) };
        static NEXT_SLOT: Cell<u32> = const { Cell::new(0) };
        static STAMPED: Cell<bool> = const { Cell::new(false) };
        static CONSTRUCTION_STAMPS: Cell<usize> = const { Cell::new(0) };
    }

    /// Closes the gate [`enter`] opened, restoring the one it replaced.
    #[must_use]
    pub struct Guard {
        previous: Option<Open>,
        previous_stamped: bool,
        previous_construction_stamps: usize,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            OPEN.with(|open| open.set(self.previous));
            STAMPED.with(|stamped| stamped.set(self.previous_stamped));
            CONSTRUCTION_STAMPS.with(|count| count.set(self.previous_construction_stamps));
        }
    }

    /// Open the gate for the document whose cursors carry `token`
    /// ([`DocumentCursor::document_token`](crate::jq::document::DocumentCursor::document_token)),
    /// under a slot no earlier evaluation used.
    pub fn enter(token: usize) -> Guard {
        let slot = NEXT_SLOT.with(|next| {
            let slot = next.get();
            next.set(slot.wrapping_add(1));
            slot
        });
        let previous = OPEN.with(|open| {
            open.replace(Some(Open {
                slot,
                token,
                plain_constructions: false,
            }))
        });
        let previous_stamped = STAMPED.with(|stamped| stamped.replace(false));
        let previous_construction_stamps = CONSTRUCTION_STAMPS.with(|count| count.replace(0));
        Guard {
            previous,
            previous_stamped,
            previous_construction_stamps,
        }
    }

    /// Counts one more mapping construction this gate was asked to stamp, and answers the count:
    /// a builder of many small mappings switches from reading each node's lines to asking the
    /// whole document once.
    #[inline]
    pub fn count_construction_stamp() -> usize {
        CONSTRUCTION_STAMPS.with(|count| {
            let next = count.get().saturating_add(1);
            count.set(next);
            next
        })
    }

    /// Whether a gate is open: the one check a builder makes before it stamps anything.
    #[inline]
    pub fn is_open() -> bool {
        OPEN.with(|open| open.get().is_some())
    }

    /// Whether a gate is open and no mapping construction under it has found its document plain:
    /// the one check a mapping construction makes before it stamps anything.
    #[inline]
    pub fn is_open_for_constructions() -> bool {
        OPEN.with(|open| open.get().is_some_and(|open| !open.plain_constructions))
    }

    /// Records that the open gate's document is plain, so that no later mapping construction
    /// under it stamps ([`is_open_for_constructions`]).
    pub fn mark_constructions_plain() {
        OPEN.with(|open| {
            if let Some(mut gate) = open.get() {
                gate.plain_constructions = true;
                open.set(Some(gate));
            }
        });
    }

    /// The handle of the node at `node_id` of the document with `token`, or `None` where the gate
    /// is closed or was opened for another document.
    #[inline]
    pub fn stamp(token: usize, node_id: usize) -> Option<SrcRef> {
        let open = OPEN.with(Cell::get)?;
        if open.token != token {
            return None;
        }
        let src = SrcRef::at(open.slot, node_id)?;
        STAMPED.with(|stamped| stamped.set(true));
        Some(src)
    }

    /// Whether this gate stamped any handle: a run that stamped none has nothing to resolve.
    #[inline]
    pub fn stamped() -> bool {
        STAMPED.with(Cell::get)
    }

    /// The node id `src` names in the document with `token`, when the open gate made it for that
    /// document.
    pub fn resolve(src: SrcRef, token: usize) -> Option<usize> {
        let open = OPEN.with(Cell::get)?;
        (open.slot == src.doc && open.token == token).then(|| src.bp_position())
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    use super::SrcRef;

    /// Without `std` there is no `thread_local!` to hold a gate, so none is ever open and nothing
    /// is stamped: every value prints as it did before P2.
    #[must_use]
    pub struct Guard;

    pub fn enter(_token: usize) -> Guard {
        Guard
    }

    #[inline]
    pub fn is_open() -> bool {
        false
    }

    pub fn stamp(_token: usize, _node_id: usize) -> Option<SrcRef> {
        None
    }

    #[inline]
    pub fn stamped() -> bool {
        false
    }

    #[inline]
    pub fn count_construction_stamp() -> usize {
        0
    }

    #[inline]
    pub fn is_open_for_constructions() -> bool {
        false
    }

    pub fn mark_constructions_plain() {}

    pub fn resolve(_src: SrcRef, _token: usize) -> Option<usize> {
        None
    }
}

pub use imp::{
    count_construction_stamp, enter, is_open, is_open_for_constructions, mark_constructions_plain,
    resolve, stamp, stamped, Guard,
};

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn a_text_may_hold_presentation_only_where_it_can_5429() {
        for plain in [
            &b"a: 1\nb:\n  - x\n  - null\n"[..],
            b"a:\n- x\n- y\n",
            b"- a: 1\n  b:\n    c: 2\n- d: x\n",
            b"-\n  a: 1\n",
            b"key: New value and true\n",
            b"",
        ] {
            assert!(!may_hold_presentation(plain), "{plain:?}");
        }
        for marked in [
            &b"a: 1 # c"[..],
            b"a: 'x'",
            b"a: \"x\"",
            b"a: [1]",
            b"a: {b: 1}",
            b"y: }",
            b"1]",
            b"a: |\n  x\n",
            b"a: >\n  x\n",
            b"a: &x 1",
            b"b: *x",
            b"a: !!str 1",
            b"a: ~",
            b"a: Null",
            b"a: NULL",
            b"a: True",
            b"a: TRUE",
            b"a: False",
            b"a: FALSE",
            b"? a\n: 1\n",
            b"<<:\n  a: 1\n",
            b"---\na: 1\n",
            // Empty values: at the end, before a sibling, an item at the key's column under a
            // dash, a lone dash, and a key followed by a shallower line.
            b"a:\n",
            b"a:   \r\nb: 1\n",
            b"- a:\n  b: 1\n",
            b"-\n- x\n",
            b"a:\n  b:\nc: 1\n",
            b"a: 1\nb:",
        ] {
            assert!(may_hold_presentation(marked), "{marked:?}");
        }
        // A mark anywhere in a long text, in a block or its remainder, and a `True` across the
        // boundary between two blocks.
        let plain = "key: New value\n".repeat(40);
        assert!(!may_hold_presentation(plain.as_bytes()));
        for at in [0, 63, 64, 65, plain.len() - 1] {
            let mut marked = plain.clone().into_bytes();
            marked[at] = b'#';
            assert!(may_hold_presentation(&marked), "# at {at}");
        }
        for at in 58..66 {
            let mut marked = plain.clone().into_bytes();
            marked[at..at + 4].copy_from_slice(b"True");
            assert!(may_hold_presentation(&marked), "True at {at}");
        }
    }

    #[test]
    fn a_stamp_resolves_only_under_its_own_gate_5429() {
        assert!(!is_open());
        assert_eq!(stamp(7, 3), None);
        let outer = enter(7);
        assert!(is_open());
        assert!(!stamped());
        // Another document's cursor is not stamped.
        assert_eq!(stamp(8, 3), None);
        let src = stamp(7, 3).expect("stamped");
        assert!(stamped());
        assert_eq!(src.bp_position(), 3);
        assert_eq!(resolve(src, 7), Some(3));
        assert_eq!(resolve(src, 8), None);
        {
            // A nested gate is another slot: the outer stamp does not resolve under it.
            let _inner = enter(7);
            assert!(!stamped());
            assert_eq!(resolve(src, 7), None);
        }
        assert!(stamped());
        assert_eq!(resolve(src, 7), Some(3));
        drop(outer);
        assert!(!is_open());
        assert_eq!(resolve(src, 7), None);
    }
}
