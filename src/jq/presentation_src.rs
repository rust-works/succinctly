//! The presentation gate of ADR-0030 P2 (#5429): whether the value being built may be printed as
//! YAML with the presentation of the nodes it was copied from, and the [`SrcRef`] stamps that name
//! those nodes.
//!
//! The yq runner opens the gate ([`enter`]) for one document's evaluation, and only where the
//! output is YAML, the run is a read (a write reconciles its own presentation by position), and so
//! the result's presentation tree would otherwise be empty. Nothing else opens it, so jq mode and
//! `-o=json` never stamp. Inside the gate a builder that copies document nodes into an owned array
//! asks [`stamp`] for each node's handle: O(1), the cursor's balanced-parentheses position. The
//! first stamp of a document also scans its text once for a byte that presentation is spelled
//! with ([`may_hold_presentation`]); a document with none gets no stamps at all, so plain YAML
//! pays one scan per document and builds nothing. A false positive costs time, never output: the
//! handle is resolved and checked against the value at output, and a node with nothing to say
//! resolves to the empty tree.
//!
//! A handle is resolved only against the document whose gate made it ([`resolve`]): one stamped
//! in another document's evaluation, or under a gate a nested evaluation opened, answers `None`,
//! and its node keeps no presentation (today's behaviour) rather than another document's.
//!
//! **Internal and unstable**, as [`NodeSource`](super::NodeSource) is.

use super::value::SrcRef;

/// Whether `text` may spell presentation that a copied node would carry.
///
/// That is a comment (`#`), quoting
/// (`'`, `"`), a flow collection (`[`, `{`), a block scalar (`|`, `>`), an anchor or alias (`&`,
/// `*`), a tag (`!`), or a null spelled other than `null` (`~`, or an `N` before a `u`, which
/// `Null` and `NULL` begin with). A plain document with none of these prints the same with or
/// without its presentation tree; a false positive (`Number`) costs only the resolve.
pub fn may_hold_presentation(text: &[u8]) -> bool {
    // A fixed-size block is tested without a branch per byte, which the compiler vectorizes
    // (about 0.1 ns a byte on an Apple M-series core): the scan is a small fraction of indexing
    // the same text. Each byte is tested with the one after it, for the `Nu` of a spelled null.
    const BLOCK: usize = 64;
    let mut start = 0;
    while start + BLOCK < text.len() {
        let block = &text[start..start + BLOCK];
        let next = &text[start + 1..=start + BLOCK];
        let mut hit = 0u8;
        for (&b, &after) in block.iter().zip(next) {
            hit |= u8::from(is_mark(b, after));
        }
        if hit != 0 {
            return true;
        }
        start += BLOCK;
    }
    (start..text.len()).any(|at| is_mark(text[at], text.get(at + 1).copied().unwrap_or(0)))
}

/// Whether byte `b`, followed by `next`, is one [`may_hold_presentation`] looks for. Bitwise on
/// purpose: a short-circuiting `||` is a branch per byte, which the block loop must not have.
#[inline(always)]
#[allow(clippy::needless_bitwise_bool)]
fn is_mark(b: u8, next: u8) -> bool {
    (b == b'#')
        | (b == b'\'')
        | (b == b'"')
        | (b == b'[')
        | (b == b'{')
        | (b == b'|')
        | (b == b'>')
        | (b == b'&')
        | (b == b'*')
        | (b == b'!')
        | (b == b'~')
        | ((b == b'N') & ((next | 0x20) == b'u'))
}

#[cfg(feature = "std")]
mod imp {
    use super::SrcRef;
    use std::cell::Cell;

    /// The open gate: its document slot, the document token of the index it was opened for, and
    /// whether that document's text may hold presentation (`None` until the first stamp asks).
    #[derive(Clone, Copy)]
    struct Open {
        slot: u32,
        token: usize,
        marks: Option<bool>,
    }

    thread_local! {
        static OPEN: Cell<Option<Open>> = const { Cell::new(None) };
        static NEXT_SLOT: Cell<u32> = const { Cell::new(0) };
        static STAMPED: Cell<bool> = const { Cell::new(false) };
        // The last document scanned, by token, and its answer: every document of a `---` stream
        // shares one index, and so one text, which is scanned once rather than once per document.
        // A token is an address, so a later index can reuse one: a stale answer then costs either
        // an unneeded resolve or a document printed without presentation, never wrong output.
        static SCANNED: Cell<Option<(usize, bool)>> = const { Cell::new(None) };
    }

    /// Closes the gate [`enter`] opened, restoring the one it replaced.
    #[must_use]
    pub struct Guard {
        previous: Option<Open>,
        previous_stamped: bool,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            OPEN.with(|open| open.set(self.previous));
            STAMPED.with(|stamped| stamped.set(self.previous_stamped));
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
                marks: None,
            }))
        });
        let previous_stamped = STAMPED.with(|stamped| stamped.replace(false));
        Guard {
            previous,
            previous_stamped,
        }
    }

    /// Whether a gate is open: the one check a builder makes before it stamps anything.
    #[inline]
    pub fn is_open() -> bool {
        OPEN.with(|open| open.get().is_some())
    }

    /// The handle of the node at `node_id` of the document with `token`, whose text `text` reads,
    /// or `None` where the gate is closed, was opened for another document, or that document
    /// cannot hold presentation.
    pub fn stamp(token: usize, node_id: usize, text: impl FnOnce() -> bool) -> Option<SrcRef> {
        let mut open = OPEN.with(Cell::get)?;
        if open.token != token {
            return None;
        }
        let marks = match open.marks {
            Some(marks) => marks,
            None => {
                let marks = match SCANNED.with(Cell::get) {
                    Some((scanned, marks)) if scanned == token => marks,
                    _ => {
                        let marks = text();
                        SCANNED.with(|cell| cell.set(Some((token, marks))));
                        marks
                    }
                };
                open.marks = Some(marks);
                OPEN.with(|cell| cell.set(Some(open)));
                marks
            }
        };
        if !marks {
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

    pub fn stamp(_token: usize, _node_id: usize, _text: impl FnOnce() -> bool) -> Option<SrcRef> {
        None
    }

    #[inline]
    pub fn stamped() -> bool {
        false
    }

    pub fn resolve(_src: SrcRef, _token: usize) -> Option<usize> {
        None
    }
}

pub use imp::{enter, is_open, resolve, stamp, stamped, Guard};

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn plain_text_holds_no_presentation_5429() {
        assert!(!may_hold_presentation(b"a: 1\nb:\n  - x\n  - null\n"));
        for marked in [
            &b"a: 1 # c"[..],
            b"a: 'x'",
            b"a: \"x\"",
            b"a: [1]",
            b"a: {b: 1}",
            b"a: |\n  x\n",
            b"a: >\n  x\n",
            b"a: &x 1",
            b"b: *x",
            b"a: !!str 1",
            b"a: ~",
            b"a: Null",
            b"a: NULL",
        ] {
            assert!(may_hold_presentation(marked), "{marked:?}");
        }
        // A mark anywhere in a long text, in a block or its remainder, and a `Null` across the
        // boundary between two blocks; an `N` that spells no null is no mark.
        let plain = "key: New value\n".repeat(40);
        assert!(
            may_hold_presentation(b"a: Number"),
            "a false positive, never a miss"
        );
        assert!(!may_hold_presentation(plain.as_bytes()));
        for at in [0, 63, 64, 65, plain.len() - 1] {
            let mut marked = plain.clone().into_bytes();
            marked[at] = b'#';
            assert!(may_hold_presentation(&marked), "# at {at}");
        }
        for at in 58..66 {
            let mut marked = plain.clone().into_bytes();
            marked[at..at + 4].copy_from_slice(b"Null");
            assert!(may_hold_presentation(&marked), "Null at {at}");
        }
    }

    #[test]
    fn a_stamp_resolves_only_under_its_own_gate_5429() {
        assert!(!is_open());
        assert_eq!(stamp(7, 3, || true), None);
        let outer = enter(7);
        assert!(is_open());
        assert!(!stamped());
        // Another document's cursor is not stamped.
        assert_eq!(stamp(8, 3, || true), None);
        let src = stamp(7, 3, || true).expect("stamped");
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

    #[test]
    fn a_document_without_presentation_is_never_stamped_5429() {
        let _gate = enter(1);
        let mut scans = 0;
        assert_eq!(
            stamp(1, 0, || {
                scans += 1;
                false
            }),
            None
        );
        // The scan's answer is kept for the document.
        assert_eq!(
            stamp(1, 1, || {
                scans += 1;
                true
            }),
            None
        );
        assert_eq!(scans, 1);
        assert!(!stamped());
        drop(_gate);
        // A later gate over the same index (the next `---` document) does not scan it again.
        let _next = enter(1);
        assert_eq!(
            stamp(1, 2, || {
                scans += 1;
                true
            }),
            None
        );
        assert_eq!(scans, 1);
    }
}
