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
//! There is no prefilter on the document's text: presentation needs no mark byte to exist (yq
//! prints `a:` copied as `-`, an empty null, and `a: True` as `- True`), and a filter that missed
//! one would drop presentation silently, which only a false positive may cost.
//!
//! A handle is resolved only against the document whose gate made it ([`resolve`]): one stamped
//! in another document's evaluation, or under a gate a nested evaluation opened, answers `None`,
//! and its node keeps no presentation (today's behaviour) rather than another document's.
//!
//! **Internal and unstable**, as [`NodeSource`](super::NodeSource) is.

use super::value::SrcRef;

#[cfg(feature = "std")]
mod imp {
    use super::SrcRef;
    use std::cell::Cell;

    /// The open gate: its document slot, and the document token of the index it was opened for.
    #[derive(Clone, Copy)]
    struct Open {
        slot: u32,
        token: usize,
    }

    thread_local! {
        static OPEN: Cell<Option<Open>> = const { Cell::new(None) };
        static NEXT_SLOT: Cell<u32> = const { Cell::new(0) };
        static STAMPED: Cell<bool> = const { Cell::new(false) };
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
        let previous = OPEN.with(|open| open.replace(Some(Open { slot, token })));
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

    pub fn resolve(_src: SrcRef, _token: usize) -> Option<usize> {
        None
    }
}

pub use imp::{enter, is_open, resolve, stamp, stamped, Guard};

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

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
