//! Tracks strings that yq's `tostring` produced from a non-string value, which yq writes in
//! double quotes (`DoubleQuotedStyle`, #9492).
//!
//! `OwnedValue::String` carries no presentation metadata of its own. While a yq evaluation scope
//! ([`enter`]) is open, [`mark`] promotes a `tostring`-produced string to refcounted storage
//! (`SharableString::promote`) and keeps a handle in the scope's table keyed by data pointer, so
//! every clone of that string shares the same allocation and [`is_marked`] recognizes it in O(1)
//! via [`SharableString::ptr_eq`] with no `unsafe` and no pointer reuse (the scope holds the `Rc`
//! alive until pruned as unreachable or until the outermost [`Guard`] drops).
//!
//! `std` only, like `node_text` and `presentation_bridge`: without `std` every call is a no-op.

use super::value::{OwnedValue, SharableString, MAX_VALUE_TREE_DEPTH};

pub use imp::{
    enter, has_any_flag, has_any_marks, has_marks, is_marked, is_non_str_source, mark,
    mark_non_str_source, take_unique_mark, Guard,
};

/// Whether `value` is a marked string or a container holding one (as a value or mapping key).
#[inline]
pub fn carried_by(value: &OwnedValue) -> bool {
    if !has_marks() {
        return false;
    }
    carried_by_at(value, false, 0)
}

/// Whether `value` carries either a `"double"` `tostring` mark or a non-`!!str` source mark.
#[inline]
pub(crate) fn carried_by_any(value: &OwnedValue) -> bool {
    if !has_any_marks() {
        return false;
    }
    carried_by_at(value, true, 0)
}

#[cold]
#[inline(never)]
fn carried_by_at(value: &OwnedValue, include_non_str: bool, depth: usize) -> bool {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return false;
    }
    let check = |s: &SharableString| {
        if include_non_str {
            has_any_flag(s)
        } else {
            is_marked(s)
        }
    };
    match value {
        OwnedValue::String(s) => check(s),
        OwnedValue::Array(items) => items
            .iter()
            .any(|item| carried_by_at(item, include_non_str, depth + 1)),
        OwnedValue::Object(map) => {
            map.iter_stored()
                .any(|(k, v)| check(k) || carried_by_at(v, include_non_str, depth + 1))
                || (map.has_shadows()
                    && map
                        .occurrences()
                        .flagged()
                        .any(|(_, v, live)| !live && carried_by_at(v, include_non_str, depth + 1)))
        }
        _ => false,
    }
}

#[cfg(feature = "std")]
mod imp {
    use super::SharableString;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    const INITIAL_PRUNE_THRESHOLD: usize = 256;
    const FLAG_DOUBLE: u8 = 1;
    const FLAG_NON_STR_SOURCE: u8 = 2;

    thread_local! {
        static DEPTH: Cell<usize> = const { Cell::new(0) };
        static HAS_MARKS: Cell<bool> = const { Cell::new(false) };
        static HAS_NON_STR_SOURCES: Cell<bool> = const { Cell::new(false) };
        static PRUNE_AT: Cell<usize> = const { Cell::new(INITIAL_PRUNE_THRESHOLD) };
        // Keyed by `SharableString::shared_id()` (`Rc::into_raw` address of the `RcInner`
        // payload), which is unique across all live promoted strings (`TAG_SHARED` and
        // `TAG_SHARED_BUF`, even when empty); `ptr_eq` double-checks identity on lookup.
        static MARKED: RefCell<HashMap<usize, (SharableString, u8)>> = RefCell::new(HashMap::new());
    }

    /// Keeps marked `tostring` strings recognizable until dropped.
    #[must_use]
    pub struct Guard(());

    impl Drop for Guard {
        fn drop(&mut self) {
            let remaining = DEPTH.with(|d| {
                let next = d.get().saturating_sub(1);
                d.set(next);
                next
            });
            if remaining == 0 {
                HAS_MARKS.with(|h| h.set(false));
                HAS_NON_STR_SOURCES.with(|h| h.set(false));
                PRUNE_AT.with(|p| p.set(INITIAL_PRUNE_THRESHOLD));
                MARKED.with(|m| m.borrow_mut().clear());
            }
        }
    }

    /// Opens a scope in which `tostring`-produced strings are tracked. Nested scopes share the
    /// active table and clear it when the outermost guard drops.
    #[inline]
    pub fn enter() -> Guard {
        DEPTH.with(|d| d.set(d.get().saturating_add(1)));
        Guard(())
    }

    /// Whether any string is marked double-quoted in the active scope.
    #[inline]
    pub fn has_marks() -> bool {
        HAS_MARKS.with(Cell::get)
    }

    /// Whether any double-quoted or non-`!!str` source string is tracked in the active scope.
    #[inline]
    pub fn has_any_marks() -> bool {
        HAS_MARKS.with(Cell::get) || HAS_NON_STR_SOURCES.with(Cell::get)
    }

    /// Marks `s` as double-quoted when a scope is active.
    #[inline]
    pub fn mark(s: &mut SharableString) {
        if DEPTH.with(Cell::get) == 0 {
            return;
        }
        mark_cold(s, FLAG_DOUBLE);
    }

    /// Marks `s` as materialized from a non-`!!str` YAML cursor (`!foo old`, plain timestamp).
    ///
    /// Owned `tostring` turns such strings into fresh double-quoted strings without styling `s`
    /// itself.
    #[inline]
    pub fn mark_non_str_source(s: &mut SharableString) {
        if DEPTH.with(Cell::get) == 0 {
            return;
        }
        mark_cold(s, FLAG_NON_STR_SOURCE);
    }

    #[cold]
    #[inline(never)]
    fn mark_cold(s: &mut SharableString, flag: u8) {
        s.promote();
        let Some(key) = s.shared_id() else {
            return; // patchcov: coverage tolerate-line reason="unreachable: promote() always transitions to TAG_SHARED or TAG_SHARED_BUF"
        };
        MARKED.with(|m| {
            let mut map = m.borrow_mut();
            if map.len() >= PRUNE_AT.with(Cell::get) {
                prune_dead(&mut map);
            }
            map.entry(key)
                .and_modify(|(_, flags)| *flags |= flag)
                .or_insert_with(|| (s.clone(), flag));
        });
        if flag == FLAG_DOUBLE {
            HAS_MARKS.with(|h| h.set(true));
        } else {
            HAS_NON_STR_SOURCES.with(|h| h.set(true));
        }
    }

    /// Drop entries whose only remaining reference is in `MARKED` (`strong_count == 1`), so a
    /// long fold producing many transient `tostring` values keeps O(live) memory.
    #[cold]
    #[inline(never)]
    fn prune_dead(map: &mut HashMap<usize, (SharableString, u8)>) {
        map.retain(|_, (item, _)| item.strong_count().is_some_and(|c| c > 1));
        let remaining = map.len();
        PRUNE_AT.with(|p| p.set(remaining.saturating_mul(2).max(INITIAL_PRUNE_THRESHOLD)));
        if remaining == 0 {
            HAS_MARKS.with(|h| h.set(false));
            HAS_NON_STR_SOURCES.with(|h| h.set(false));
        }
    }

    /// Whether `s` was marked double-quoted in the active scope.
    #[inline]
    pub fn is_marked(s: &SharableString) -> bool {
        if !HAS_MARKS.with(Cell::get) {
            return false;
        }
        let Some(key) = s.shared_id() else {
            return false;
        };
        has_flag_cold(key, s, FLAG_DOUBLE)
    }

    /// Whether `s` was materialized from a non-`!!str` YAML scalar in the active scope.
    #[inline]
    pub fn is_non_str_source(s: &SharableString) -> bool {
        if !HAS_NON_STR_SOURCES.with(Cell::get) {
            return false;
        }
        let Some(key) = s.shared_id() else {
            return false;
        };
        has_flag_cold(key, s, FLAG_NON_STR_SOURCE)
    }

    /// Whether `s` carries either flag in the active scope.
    #[inline]
    pub fn has_any_flag(s: &SharableString) -> bool {
        if !has_any_marks() {
            return false;
        }
        let Some(key) = s.shared_id() else {
            return false;
        };
        has_flag_cold(key, s, FLAG_DOUBLE | FLAG_NON_STR_SOURCE)
    }

    #[cold]
    #[inline(never)]
    fn has_flag_cold(key: usize, s: &SharableString, flag: u8) -> bool {
        MARKED.with(|m| {
            m.borrow()
                .get(&key)
                .is_some_and(|(item, flags)| (flags & flag) != 0 && item.ptr_eq(s))
        })
    }

    /// Reports whether `s` is marked, dropping a unique table handle before mutation.
    ///
    /// When `s` and the table are the only holders of its `Rc` (`strong_count == 2`), removing the
    /// table's handle lets the caller's subsequent in-place `push_str` avoid a copy-on-write clone
    /// before re-marking.
    #[inline]
    pub fn take_unique_mark(s: &SharableString) -> bool {
        if !HAS_MARKS.with(Cell::get) {
            return false;
        }
        let Some(key) = s.shared_id() else {
            return false;
        };
        take_unique_mark_cold(key, s)
    }

    #[cold]
    #[inline(never)]
    fn take_unique_mark_cold(key: usize, s: &SharableString) -> bool {
        MARKED.with(|m| {
            let mut map = m.borrow_mut();
            let is_double = map
                .get(&key)
                .is_some_and(|(item, flags)| (flags & FLAG_DOUBLE) != 0 && item.ptr_eq(s));
            if !is_double {
                return false;
            }
            if s.strong_count() == Some(2) {
                map.remove(&key);
                if map.is_empty() {
                    HAS_MARKS.with(|h| h.set(false));
                    HAS_NON_STR_SOURCES.with(|h| h.set(false));
                }
            }
            true
        })
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    use super::SharableString;

    /// No-op guard without `std`.
    #[must_use]
    pub struct Guard(());

    #[inline]
    pub fn enter() -> Guard {
        Guard(())
    }

    #[inline]
    pub fn has_marks() -> bool {
        false
    }

    #[inline]
    pub fn has_any_marks() -> bool {
        false
    }

    #[inline]
    pub fn mark(_s: &mut SharableString) {}

    #[inline]
    pub fn mark_non_str_source(_s: &mut SharableString) {}

    #[inline]
    pub fn is_marked(_s: &SharableString) -> bool {
        false
    }

    #[inline]
    pub fn is_non_str_source(_s: &SharableString) -> bool {
        false
    }

    #[inline]
    pub fn has_any_flag(_s: &SharableString) -> bool {
        false
    }

    #[inline]
    pub fn take_unique_mark(_s: &SharableString) -> bool {
        false
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::jq::value::ObjectMap;
    use alloc::{format, vec};

    #[test]
    fn scope_marks_tracks_clones_and_clears_on_drop() {
        // Without an active scope, mark / mark_non_str_source are no-ops.
        let mut outside = SharableString::from("outside");
        assert_eq!(outside.strong_count(), None);
        mark(&mut outside);
        mark_non_str_source(&mut outside);
        assert!(!is_marked(&outside));
        assert!(!is_non_str_source(&outside));
        assert!(!has_any_flag(&outside));
        assert!(!has_marks());
        assert!(!has_any_marks());

        let marked_clone = {
            let _outer = enter();
            let mut short = SharableString::from("short");
            let mut long = SharableString::from("a string longer than twenty-three bytes");
            mark(&mut short);
            mark(&mut long);
            // Re-marking the same promoted string does not duplicate the bucket entry.
            mark(&mut short);
            assert!(has_marks());
            assert!(is_marked(&short));
            assert!(is_marked(&long));
            // Both TAG_SHARED (short) and TAG_SHARED_BUF (long) report exact Rc strong counts.
            assert_eq!(short.strong_count(), Some(2));
            assert_eq!(long.strong_count(), Some(2));

            // Nested scope shares marks and does not clear them when dropped.
            {
                let _inner = enter();
                assert!(is_marked(&short));
            }
            assert!(is_marked(&short));
            assert!(has_marks());

            // Two distinct empty promoted strings have distinct `shared_id()`s and never collide.
            let mut empty_a = SharableString::from("");
            let mut empty_b = SharableString::from("");
            mark(&mut empty_a);
            empty_b.promote();
            assert_ne!(empty_a.shared_id(), empty_b.shared_id());
            assert!(is_marked(&empty_a));
            assert!(!is_marked(&empty_b));

            // An unmarked string with the same text is distinct.
            let plain = SharableString::from("short");
            assert!(!is_marked(&plain));
            assert!(!take_unique_mark(&plain));

            short.clone()
        };
        // Outermost guard drop clears the table.
        assert!(!has_marks());
        assert!(!is_marked(&marked_clone));
    }

    #[test]
    fn take_unique_mark_releases_only_unaliased_entries() {
        let _guard = enter();

        // Unique holder (strong_count == 2): taking the mark removes the table handle so
        // strong_count drops to 1 and push_str mutates in place.
        let mut unique = SharableString::from("[3, 4]");
        mark(&mut unique);
        assert_eq!(unique.strong_count(), Some(2));
        assert!(take_unique_mark(&unique));
        assert_eq!(unique.strong_count(), Some(1));
        assert!(!is_marked(&unique));
        assert!(!has_marks());

        // Shared holder (strong_count == 3): taking the mark returns true while preserving
        // the mark for the sibling clone.
        let mut shared = SharableString::from("{k: v}");
        mark(&mut shared);
        let sibling = shared.clone();
        assert_eq!(shared.strong_count(), Some(3));
        assert!(take_unique_mark(&shared));
        assert!(is_marked(&sibling));
        assert_eq!(sibling.strong_count(), Some(3));

        // Unmarked promoted string in a non-empty scope returns false.
        let mut other = SharableString::from("other");
        other.promote();
        assert!(!take_unique_mark(&other));
    }

    #[test]
    fn prune_dead_reclaims_transient_marks_and_keeps_live_ones() {
        let _guard = enter();
        let mut live = SharableString::from("live");
        mark(&mut live);

        // Exceed INITIAL_PRUNE_THRESHOLD (256) with transient strings that are dropped
        // immediately, then trigger a prune on the next mark.
        for i in 0..300usize {
            let mut transient = SharableString::from(format!("transient-{i}"));
            mark(&mut transient);
        }
        assert!(is_marked(&live));

        // After dropping `live` too, exceeding the prune threshold again drains the table.
        drop(live);
        for i in 0..300usize {
            let mut transient = SharableString::from(format!("transient2-{i}"));
            mark(&mut transient);
        }
        assert!(has_marks());
    }

    #[test]
    fn carried_by_checks_strings_arrays_objects_and_shadows() {
        let _guard = enter();
        assert!(!carried_by(&OwnedValue::Int(1)));

        let mut s = SharableString::from("[1, 2]");
        mark(&mut s);

        assert!(carried_by(&OwnedValue::String(s.clone())));
        assert!(carried_by(&OwnedValue::array_from(vec![
            OwnedValue::Int(1),
            OwnedValue::String(s.clone()),
        ])));

        // Marked mapping key
        let mut obj_key = ObjectMap::new();
        obj_key.insert_shared(s.clone(), OwnedValue::Int(1));
        assert!(carried_by(&OwnedValue::Object(obj_key)));

        // Marked shadowed occurrence
        let mut obj_shadow = ObjectMap::new();
        obj_shadow.push_occurrence("k".into(), OwnedValue::String(s.clone()));
        obj_shadow.push_occurrence("k".into(), OwnedValue::Int(2));
        assert!(obj_shadow.has_shadows());
        assert!(carried_by(&OwnedValue::Object(obj_shadow)));

        // Unmarked container
        let mut clean = ObjectMap::new();
        clean.insert("k".into(), OwnedValue::String(SharableString::from("v")));
        assert!(!carried_by(&OwnedValue::Object(clean)));

        // Non-!!str source mark is separate from double-quoted mark.
        let mut src = SharableString::from("2020-01-01");
        mark_non_str_source(&mut src);
        assert!(is_non_str_source(&src));
        assert!(!is_marked(&src));
        assert!(has_any_flag(&src));
        assert!(!carried_by(&OwnedValue::String(src.clone())));
        assert!(carried_by_any(&OwnedValue::String(src)));
        let inline_plain = SharableString::from("plain");
        assert!(!is_non_str_source(&inline_plain));
        assert!(!has_any_flag(&inline_plain));
    }
}
