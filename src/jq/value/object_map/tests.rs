use super::*;
use indexmap::IndexMap;
use proptest::prelude::*;

type Map = ObjectMapOf<u32>;

impl Teardown for u32 {}

/// An element that counts how many were made and how many were dropped,
/// to pin that every by-value conversion drops each exactly once (#5782:
/// they move the fields out of a wrapper that has a `Drop`).
#[derive(Debug)]
struct Counted(std::rc::Rc<core::cell::Cell<(usize, usize)>>);

impl Counted {
    fn new(counter: &std::rc::Rc<core::cell::Cell<(usize, usize)>>) -> Self {
        let (made, dropped) = counter.get();
        counter.set((made + 1, dropped));
        Self(counter.clone())
    }
}

impl Clone for Counted {
    fn clone(&self) -> Self {
        Self::new(&self.0)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let (made, dropped) = self.0.get();
        self.0.set((made, dropped + 1));
    }
}

impl Teardown for Counted {}

/// [`ObjectMapOf::add_entries`] against the plain list it stands for: every entry of the right
/// side overwrites the first one of its key and type, or is appended (#6547).
#[test]
fn add_entries_is_the_entry_by_entry_sum_6547() {
    type Entry = (&'static str, Option<KeyNote>);
    let kinds: [Entry; 5] = [
        ("1", Some(KeyNote::Plain)),
        ("1", Some(KeyNote::Str)),
        ("2", Some(KeyNote::Str)),
        ("k", None),
        ("<<", Some(KeyNote::Merge)),
    ];
    let same = |key: &str, a: Option<&KeyNote>, b: Option<&KeyNote>| key == "<<" || a == b;
    let build = |entries: &[(Entry, u32)]| {
        let mut map = ObjectMapOf::<u32>::new();
        let mut notes = KeyNotes::new();
        for ((key, note), value) in entries {
            notes.push(key, note.clone());
            map.push_occurrence((*key).to_string(), *value);
        }
        map.set_key_notes(notes);
        map
    };
    // Every left side of up to three entries with every right side of up to two.
    let sides = |len: usize, first: u32| {
        (0..kinds.len().pow(len as u32)).map(move |mut code| {
            (0..len as u32)
                .map(|at| {
                    let kind = code % 5;
                    code /= 5;
                    (kind, first + at)
                })
                .collect::<Vec<_>>()
        })
    };
    let typed = |side: Vec<(usize, u32)>| -> Vec<(Entry, u32)> {
        let entry = |(kind, value): (usize, u32)| (kinds[kind].clone(), value);
        side.into_iter().map(entry).collect()
    };
    for left in (0..=3).flat_map(|len| sides(len, 0)).map(typed) {
        for right in (1..=2).flat_map(|len| sides(len, 10)).map(typed) {
            let mut want = left.clone();
            for ((key, note), value) in right.clone() {
                let first = want.iter_mut().find(|((held, held_note), _)| {
                    *held == key && same(key, held_note.as_ref(), note.as_ref())
                });
                match first {
                    Some(entry) => *entry = ((key, note), value),
                    None => want.push(((key, note), value)),
                }
            }
            let mut sum = build(&left);
            let shared = sum.clone();
            sum.add_entries(build(&right), same);
            sum.assert_invariants();
            let notes = sum.occurrence_notes();
            let got: Vec<(Entry, u32)> = sum
                .occurrences()
                .enumerate()
                .map(|(at, (key, value))| {
                    let (text, _) = kinds.iter().find(|(text, _)| *text == key).unwrap();
                    ((*text, notes.get(at).copied().flatten().cloned()), *value)
                })
                .collect();
            assert_eq!(got, want, "{left:?} + {right:?}");
            assert!(
                shared.eq_occurrences(&build(&left)),
                "a shared handle changed"
            );
        }
    }
}

#[test]
fn every_by_value_conversion_drops_each_element_exactly_once_5782() {
    let counter = std::rc::Rc::new(core::cell::Cell::new((0, 0)));
    let build = || {
        let mut map = ObjectMapOf::new();
        for key in ["a", "b", "c"] {
            map.insert(key.to_string(), Counted::new(&counter));
        }
        map.push_occurrence("a".to_string(), Counted::new(&counter));
        map
    };
    drop(build().into_index_map());
    drop(build().into_occurrences());
    drop(build().into_iter().collect::<Vec<_>>());
    // A shared handle copies on the way out; the copies are counted too.
    let shared = build();
    drop(shared.clone().into_index_map());
    drop(shared);
    let (made, dropped) = counter.get();
    assert!(made > 0);
    assert_eq!(made, dropped, "every element made is dropped exactly once");
}

/// The array twin, for an element type without the teardown: its `Drop`
/// releases the `ManuallyDrop` storage on every path, unique or shared,
/// whole or after a by-value conversion (#5868).
#[test]
fn every_array_release_drops_each_element_exactly_once_5868() {
    use super::super::ArrayOf;
    let counter = std::rc::Rc::new(core::cell::Cell::new((0, 0)));
    let build = || ArrayOf::from(vec![Counted::new(&counter), Counted::new(&counter)]);
    drop(build());
    drop(ArrayOf::<Counted>::new());
    drop(build().into_vec());
    drop(build().into_iter().collect::<Vec<_>>());
    let shared = build();
    let other = shared.clone();
    drop(shared.clone().into_vec());
    drop(shared.clone().into_iter().collect::<Vec<_>>());
    drop(shared);
    assert_eq!(
        counter.get().0,
        counter.get().1 + 2,
        "the last handle still holds two"
    );
    drop(other);
    let (made, dropped) = counter.get();
    assert_eq!(made, dropped, "every element made is dropped exactly once");
}

fn owned(map: &Map) -> Vec<(String, u32)> {
    map.occurrences().map(|(k, v)| (k.to_owned(), *v)).collect()
}

fn pairs(entries: &[(&str, u32)]) -> Vec<(String, u32)> {
    entries
        .iter()
        .map(|(k, v)| ((*k).to_string(), *v))
        .collect()
}

fn with_repeats(entries: &[(&str, u32)]) -> Map {
    let mut map = Map::new();
    for (k, v) in entries {
        map.push_occurrence((*k).to_string(), *v);
    }
    map.assert_invariants();
    map
}

#[test]
fn a_map_without_a_repeat_has_no_shadows() {
    let map = with_repeats(&[("a", 1), ("b", 2)]);
    assert!(!map.has_shadows());
    assert_eq!(map.occurrence_len(), 2);
    assert_eq!(owned(&map), pairs(&[("a", 1), ("b", 2)]));
}

#[test]
fn a_repeat_keeps_the_earlier_entry_and_collapses_to_the_last() {
    let map = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
    assert!(map.has_shadows());
    assert_eq!(map.occurrence_len(), 3);
    assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 2), ("b", 3)]));
    let collapsed: Vec<_> = map.iter().map(|(k, v)| (k, *v)).collect();
    assert_eq!(collapsed, [("a", 2), ("b", 3)]);
    assert_eq!(map.len(), 2);
    assert_eq!(map.get("a"), Some(&2));
}

#[test]
fn an_interleaved_repeat_sits_at_its_first_entry_in_the_collapsed_view() {
    // yq: `[.[]]` on `b: 1 / a: 2 / b: 3` is `[3, 2]`.
    let map = with_repeats(&[("b", 1), ("a", 2), ("b", 3)]);
    let collapsed: Vec<_> = map.values().copied().collect();
    assert_eq!(collapsed, [3, 2]);
    assert_eq!(owned(&map), pairs(&[("b", 1), ("a", 2), ("b", 3)]));
}

#[test]
fn a_write_through_a_key_reaches_only_the_last_entry() {
    let mut map = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
    // `.a = 5`
    assert_eq!(map.insert("a".into(), 5), Some(2));
    assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 5), ("b", 3)]));
    // `.a |= . + 10`
    *map.get_mut("a").unwrap() += 10;
    assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 15), ("b", 3)]));
    // `.[] |= . + 1` and `map_values`
    for (_, v) in &mut map {
        *v += 1;
    }
    for v in map.values_mut() {
        *v += 1;
    }
    assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 17), ("b", 5)]));
    // `.c = 1`
    map.insert("c".into(), 1);
    assert_eq!(
        owned(&map),
        pairs(&[("a", 1), ("a", 17), ("b", 5), ("c", 1)])
    );
    map.assert_invariants();
}

#[test]
fn a_removal_takes_every_entry_for_the_key() {
    let mut map = with_repeats(&[("a", 1), ("b", 2), ("a", 3), ("c", 4)]);
    assert_eq!(map.shift_remove("a"), Some(3));
    assert_eq!(owned(&map), pairs(&[("b", 2), ("c", 4)]));
    assert!(!map.has_shadows(), "the last shadow went with its key");
    map.assert_invariants();

    let mut map = with_repeats(&[("a", 1), ("b", 2), ("a", 3), ("c", 4)]);
    assert_eq!(map.shift_remove("b"), Some(2));
    assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 3), ("c", 4)]));
    assert!(map.has_shadows());
    map.assert_invariants();
}

#[test]
fn swap_remove_moves_the_last_key_into_the_hole_and_keeps_document_order() {
    let mut map = with_repeats(&[("a", 1), ("b", 2), ("c", 3), ("a", 4)]);
    assert_eq!(map.swap_remove("a"), Some(4));
    let slots: Vec<_> = map.keys().collect();
    assert_eq!(slots, ["c", "b"]);
    // No shadow is left, so the full view is the collapsed view's own
    // (permuted) order.
    assert_eq!(owned(&map), pairs(&[("c", 3), ("b", 2)]));
    assert!(!map.has_shadows());
    map.assert_invariants();

    let mut map = with_repeats(&[("a", 1), ("b", 2), ("c", 3), ("c", 4), ("a", 5)]);
    assert_eq!(map.swap_remove("a"), Some(5));
    assert_eq!(owned(&map), pairs(&[("b", 2), ("c", 3), ("c", 4)]));
    map.assert_invariants();
}

#[test]
fn retain_judges_the_live_entry_and_drops_the_whole_key() {
    let mut map = with_repeats(&[("a", 1), ("b", 2), ("a", 3), ("b", 4), ("c", 5)]);
    map.retain(|_, v| *v != 3);
    assert_eq!(owned(&map), pairs(&[("b", 2), ("b", 4), ("c", 5)]));
    map.assert_invariants();
}

#[test]
fn a_raw_map_borrow_collapses_first() {
    let mut map = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
    (*map).insert("c".into(), 9);
    assert!(!map.has_shadows());
    assert_eq!(owned(&map), pairs(&[("a", 2), ("b", 3), ("c", 9)]));
    map.assert_invariants();
}

#[test]
fn the_by_value_conversions_collapse() {
    let map = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
    let owned_map: IndexMap<String, u32> = map.clone().into_index_map();
    assert_eq!(owned_map.get("a"), Some(&2));
    assert_eq!(owned_map.len(), 2);
    assert_eq!(
        map.clone().into_iter().collect::<Vec<_>>(),
        pairs(&[("a", 2), ("b", 3)])
    );
    assert_eq!(
        map.into_occurrences(),
        pairs(&[("a", 1), ("a", 2), ("b", 3)])
    );
}

#[test]
fn equality_is_the_collapsed_view_and_eq_occurrences_sees_every_entry() {
    let twice = with_repeats(&[("a", 1), ("a", 2)]);
    let once = with_repeats(&[("a", 2)]);
    assert_eq!(twice, once);
    assert!(!twice.eq_occurrences(&once));
    assert!(twice.eq_occurrences(&twice.clone()));
    let other = with_repeats(&[("a", 9), ("a", 2)]);
    assert_eq!(twice, other);
    assert!(!twice.eq_occurrences(&other));
}

#[test]
fn first_occurrence_finds_the_earliest_entry_and_can_write_it() {
    let mut map = with_repeats(&[("b", 0), ("a", 1), ("a", 2), ("a", 3)]);
    assert_eq!(map.first_occurrence("a"), Some(&1));
    assert_eq!(map.first_occurrence("b"), Some(&0));
    assert_eq!(map.first_occurrence("z"), None);
    // yq's `. + {"a": 9}` overwrites the first entry.
    *map.first_occurrence_mut("a").unwrap() = 9;
    assert_eq!(
        owned(&map),
        pairs(&[("b", 0), ("a", 9), ("a", 2), ("a", 3)])
    );
    assert_eq!(map.get("a"), Some(&3));
    map.assert_invariants();
}

#[test]
fn a_clone_is_unaffected_by_a_write_through_the_original() {
    let mut map = with_repeats(&[("a", 1), ("a", 2)]);
    let before = map.clone();
    map.push_occurrence("a".into(), 3);
    map.insert("b".into(), 4);
    assert_eq!(owned(&before), pairs(&[("a", 1), ("a", 2)]));
    assert_eq!(
        owned(&map),
        pairs(&[("a", 1), ("a", 2), ("a", 3), ("b", 4)])
    );
}

#[test]
fn identity_follows_both_pointers_so_a_shadow_only_difference_is_not_the_same_node() {
    let map = with_repeats(&[("a", 1), ("a", 2)]);
    let mut copy = map.clone();
    assert!(map.ptr_eq(&copy));
    assert!(map.is_shared());
    // Writing a shadow copies the map as well as the side list.
    *copy.first_occurrence_mut("a").unwrap() = 9;
    assert!(!map.ptr_eq(&copy));
    assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 2)]));
    assert_eq!(owned(&copy), pairs(&[("a", 9), ("a", 2)]));
    // Dropping the shadows leaves the map shared but is not the same node.
    let mut collapsed = map.clone();
    collapsed.collapse();
    assert!(!map.ptr_eq(&collapsed));
    assert!(!collapsed.has_shadows());
    assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 2)]));
}

#[test]
fn value_only_accessors_keep_the_shadows() {
    let mut map = with_repeats(&[("a", 1), ("b", 2), ("a", 3)]);
    *map.get_full_mut("a").unwrap().2 += 10;
    *map.get_key_value_mut("b").unwrap().1 += 10;
    *map.first_mut().unwrap().1 += 100;
    *map.last_mut().unwrap().1 += 1000;
    assert_eq!(owned(&map), pairs(&[("a", 1), ("b", 1012), ("a", 113)]));
    map.assert_invariants();
}

#[test]
fn replacing_a_live_value_does_not_copy_a_shared_side_list() {
    let map = with_repeats(&[("a", 1), ("a", 2)]);
    let mut copy = map.clone();
    copy.insert("a".into(), 9);
    copy.entry("a".into()).and_modify(|v| *v += 1);
    assert!(
        Rc::ptr_eq(map.shadows_rc().unwrap(), copy.shadows_rc().unwrap()),
        "the side list was copied by a write that did not change it"
    );
    assert_eq!(owned(&copy), pairs(&[("a", 1), ("a", 10)]));
    // A new key does change it.
    copy.insert("b".into(), 5);
    assert!(!Rc::ptr_eq(
        map.shadows_rc().unwrap(),
        copy.shadows_rc().unwrap()
    ));
    assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 2)]));
}

#[test]
fn the_entry_api_appends_a_vacant_key_in_document_order() {
    let mut map = with_repeats(&[("a", 1), ("a", 2)]);
    *map.entry("b".into()).or_insert(5) += 1;
    *map.entry("a".into()).or_insert(0) += 10;
    map.entry("a".into()).and_modify(|v| *v += 100).or_default();
    assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 112), ("b", 6)]));
    map.assert_invariants();
}

#[test]
fn clear_forgets_the_shadows() {
    let mut map = with_repeats(&[("a", 1), ("a", 2)]);
    map.clear();
    assert!(map.is_empty());
    assert!(!map.has_shadows());
    assert_eq!(map.occurrence_len(), 0);
}

/// The shortcut for short decimal keys gives what the tag resolver does (#6547).
#[test]
fn a_decimal_key_misleads_as_its_tag_says_6547() {
    for key in [
        "0",
        "7",
        "10",
        "2024",
        "20241231",
        "2024-01-02",
        "007",
        "08",
        "00",
        "1_0",
        "1e3",
        "1.5",
        "-1",
        "+1",
        "1a",
        "12 ",
        "",
        "x",
        "999999999999999999",
        "9999999999999999999",
        "99999999999999999999999",
    ] {
        assert_eq!(
            crate::jq::eval_generic::key_text_may_mislead(key),
            crate::yaml::go_yaml_resolved_tag(key) != "!!str",
            "{key:?}"
        );
    }
}

#[test]
fn a_map_without_a_repeat_behaves_as_its_index_map() {
    let mut map: Map = [("a".to_string(), 1), ("b".to_string(), 2)]
        .into_iter()
        .collect();
    map.insert("c".into(), 3);
    map.shift_remove("a");
    map.swap_remove("c");
    assert!(!map.has_shadows());
    assert_eq!(owned(&map), pairs(&[("b", 2)]));
    assert_eq!(map.occurrences().len(), 1);
    assert_eq!(map.occurrences().next_back(), Some(("b", &2)));
}

/// One step of the model-based test.
#[derive(Debug, Clone)]
enum Op {
    Insert(u8, u32),
    PushOccurrence(u8, u32),
    GetMut(u8, u32),
    IterMutAdd(u32),
    EntryOrInsert(u8, u32),
    EntryAndModify(u8, u32),
    FirstOccurrenceMut(u8, u32),
    ShiftRemove(u8),
    SwapRemove(u8),
    Retain(u32),
    Clear,
    RawDerefMut(u8, u32),
    CloneThenWriteTheOriginal(u8, u32),
    IntoOccurrences,
}

fn key(k: u8) -> String {
    // A small alphabet, so repeats are common -- but more letters than
    // `SMALL_FIELDS`, so maps also take the indexed shape (#7260). The
    // digits are keys whose text misleads (#6547).
    match k % 22 {
        k @ 0..=9 => k.to_string(),
        k => char::from(b'a' + k).to_string(),
    }
}

fn op() -> impl Strategy<Value = Op> {
    let k = 0u8..44;
    let v = 0u32..1000;
    prop_oneof![
        4 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::Insert(k, v)),
        6 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::PushOccurrence(k, v)),
        2 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::GetMut(k, v)),
        1 => v.clone().prop_map(Op::IterMutAdd),
        2 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::EntryOrInsert(k, v)),
        2 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::EntryAndModify(k, v)),
        2 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::FirstOccurrenceMut(k, v)),
        3 => k.clone().prop_map(Op::ShiftRemove),
        2 => k.clone().prop_map(Op::SwapRemove),
        1 => (2u32..5).prop_map(Op::Retain),
        1 => Just(Op::Clear),
        1 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::RawDerefMut(k, v)),
        1 => (k, v).prop_map(|(k, v)| Op::CloneThenWriteTheOriginal(k, v)),
        1 => Just(Op::IntoOccurrences),
    ]
}

/// A reference implementation: every entry in document order, plus the
/// `IndexMap` the collapsed view must equal -- kept in step by applying
/// each operation to a real `IndexMap` directly, so the slot order after
/// a `swap_remove` is `IndexMap`'s, not a re-derivation of it.
struct Reference {
    entries: Vec<(String, u32)>,
    collapsed: IndexMap<String, u32>,
}

impl Reference {
    fn last_index(&self, key: &str) -> Option<usize> {
        self.entries.iter().rposition(|(k, _)| k == key)
    }

    fn remove_key(&mut self, key: &str) {
        self.entries.retain(|(k, _)| k != key);
    }
}

fn check(map: &Map, reference: &mut Reference) {
    if reference.entries.len() == reference.collapsed.len() {
        // With no repeated key the full view *is* the collapsed view, in
        // its slot order -- which a `swap_remove` earlier in the run may
        // have permuted away from the document order.
        reference.entries = reference
            .collapsed
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
    }
    map.assert_invariants();
    // I1: the collapsed view is the reference IndexMap, slot for slot.
    assert!(
        map.iter()
            .eq(reference.collapsed.iter().map(|(k, v)| (k.as_str(), v))),
        "collapsed view {:?} != {:?}",
        map.iter().collect::<Vec<_>>(),
        reference.collapsed
    );
    // The full view is the reference's document order.
    assert_eq!(owned(map), reference.entries);
    assert_eq!(map.occurrence_len(), reference.entries.len());
    // I2.
    let repeats = reference.entries.len() != reference.collapsed.len();
    assert_eq!(map.has_shadows(), repeats);
    for k in 0..22 {
        let k = key(k);
        let first = reference.entries.iter().find(|(e, _)| *e == k);
        assert_eq!(map.first_occurrence(&k), first.map(|(_, v)| v));
    }
}

fn apply(map: &mut Map, reference: &mut Reference, op: &Op) {
    match op {
        Op::Insert(k, v) => {
            let k = key(*k);
            let old = map.insert(k.clone(), *v);
            assert_eq!(old, reference.collapsed.insert(k.clone(), *v));
            match reference.last_index(&k) {
                Some(i) => reference.entries[i].1 = *v,
                None => reference.entries.push((k, *v)),
            }
        }
        Op::PushOccurrence(k, v) => {
            let k = key(*k);
            map.push_occurrence(k.clone(), *v);
            reference.collapsed.insert(k.clone(), *v);
            reference.entries.push((k, *v));
        }
        Op::GetMut(k, v) => {
            let k = key(*k);
            if let Some(slot) = map.get_mut(&k) {
                *slot = *v;
                *reference.collapsed.get_mut(&k).unwrap() = *v;
                let i = reference.last_index(&k).unwrap();
                reference.entries[i].1 = *v;
            } else {
                assert!(!reference.collapsed.contains_key(&k));
            }
        }
        Op::IterMutAdd(d) => {
            for (_, v) in map.iter_mut() {
                *v += d;
            }
            for v in reference.collapsed.values_mut() {
                *v += d;
            }
            let keys: Vec<String> = reference.collapsed.keys().cloned().collect();
            for k in keys {
                let i = reference.last_index(&k).unwrap();
                reference.entries[i].1 += d;
            }
        }
        Op::EntryOrInsert(k, v) => {
            let k = key(*k);
            let got = *map.entry(k.clone()).or_insert(*v);
            assert_eq!(got, *reference.collapsed.entry(k.clone()).or_insert(*v));
            if reference.last_index(&k).is_none() {
                reference.entries.push((k, *v));
            }
        }
        Op::EntryAndModify(k, v) => {
            let k = key(*k);
            map.entry(k.clone())
                .and_modify(|slot| *slot += v)
                .or_default();
            reference
                .collapsed
                .entry(k.clone())
                .and_modify(|slot| *slot += v)
                .or_default();
            match reference.last_index(&k) {
                Some(i) => reference.entries[i].1 += v,
                None => reference.entries.push((k, 0)),
            }
        }
        Op::FirstOccurrenceMut(k, v) => {
            let k = key(*k);
            if let Some(slot) = map.first_occurrence_mut(&k) {
                *slot = *v;
                let first = reference.entries.iter().position(|(e, _)| *e == k).unwrap();
                reference.entries[first].1 = *v;
                // The collapsed view holds the last entry, which is the
                // first one only when the key does not repeat.
                if reference.last_index(&k) == Some(first) {
                    *reference.collapsed.get_mut(&k).unwrap() = *v;
                }
            } else {
                assert!(!reference.collapsed.contains_key(&k));
            }
        }
        Op::ShiftRemove(k) => {
            let k = key(*k);
            assert_eq!(map.shift_remove(&k), reference.collapsed.shift_remove(&k));
            reference.remove_key(&k);
        }
        Op::SwapRemove(k) => {
            let k = key(*k);
            assert_eq!(map.swap_remove(&k), reference.collapsed.swap_remove(&k));
            reference.remove_key(&k);
        }
        Op::Retain(m) => {
            let dropped: Vec<String> = reference
                .collapsed
                .iter()
                .filter(|(_, v)| **v % m == 0)
                .map(|(k, _)| k.clone())
                .collect();
            map.retain(|_, v| *v % m != 0);
            reference.collapsed.retain(|_, v| *v % m != 0);
            for k in dropped {
                reference.remove_key(&k);
            }
        }
        Op::Clear => {
            map.clear();
            reference.collapsed.clear();
            reference.entries.clear();
        }
        Op::RawDerefMut(k, v) => {
            // A raw `&mut IndexMap` collapses: the document order becomes
            // the collapsed view's slot order.
            let k = key(*k);
            (**map).insert(k.clone(), *v);
            reference.collapsed.insert(k, *v);
            reference.entries = reference
                .collapsed
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect();
            assert!(!map.has_shadows());
        }
        Op::CloneThenWriteTheOriginal(k, v) => {
            let before = map.clone();
            let was = owned(&before);
            apply(map, reference, &Op::PushOccurrence(*k, *v));
            assert_eq!(
                owned(&before),
                was,
                "a clone saw a write through the original"
            );
            before.assert_invariants();
        }
        Op::IntoOccurrences => {
            assert_eq!(map.clone().into_occurrences(), reference.entries);
        }
    }
}

/// A step of the key-note model test: an object operation, or a note set
/// on a key's live entry.
#[derive(Debug, Clone)]
enum NoteStep {
    Map(Op),
    SetNote(u8, Option<KeyNote>),
}

fn note() -> impl Strategy<Value = Option<KeyNote>> {
    prop_oneof![
        Just(None),
        Just(Some(KeyNote::Str)),
        Just(Some(KeyNote::Text)),
        Just(Some(KeyNote::Plain)),
        Just(Some(KeyNote::Alias)),
        Just(Some(KeyNote::Merge)),
        Just(Some(KeyNote::Tagged("!t".into()))),
    ]
}

fn note_step() -> impl Strategy<Value = NoteStep> {
    prop_oneof![
        op().prop_map(NoteStep::Map),
        (0u8..44, note()).prop_map(|(k, note)| NoteStep::SetNote(k, note)),
    ]
}

/// What `op` does to `entries`, every entry's key and note in document
/// order. `map` is the object after the operation.
fn apply_to_notes(entries: &mut Vec<(String, Option<KeyNote>)>, map: &Map, op: &Op) {
    match op {
        Op::Insert(k, _) | Op::EntryOrInsert(k, _) | Op::EntryAndModify(k, _) => {
            let k = key(*k);
            if entries.iter().all(|(held, _)| *held != k) {
                entries.push((k, None));
            }
        }
        Op::PushOccurrence(k, _) | Op::CloneThenWriteTheOriginal(k, _) => {
            entries.push((key(*k), None));
        }
        Op::ShiftRemove(_) | Op::SwapRemove(_) | Op::Retain(_) | Op::Clear => {
            entries.retain(|(held, _)| map.contains_key(held));
        }
        Op::RawDerefMut(..) => {
            *entries = map.keys().map(|k| (k.to_owned(), None)).collect();
        }
        Op::GetMut(..) | Op::IterMutAdd(_) | Op::FirstOccurrenceMut(..) | Op::IntoOccurrences => {}
    }
}

fn check_notes(map: &Map, entries: &[(String, Option<KeyNote>)]) {
    map.assert_invariants();
    let rest = map.key_notes().is_some_and(|notes| notes.rest.is_some());
    let noted = entries.iter().any(|(_, note)| note.is_some());
    assert!(map.key_notes().is_some() == noted || rest);
    for k in 0..22 {
        let k = key(k);
        let notes = entries.iter().rev().filter(|(held, _)| *held == k);
        let mut entry_count = 0;
        for (later, (_, note)) in notes.enumerate() {
            let held = map.key_notes().and_then(|notes| notes.nth_back(&k, later));
            assert_eq!(held, note.as_ref(), "{k}, {later} from the last");
            if later == 0 {
                assert_eq!(map.key_note(&k), note.as_ref(), "{k}, live");
            }
            entry_count += 1;
        }
        let past = map
            .key_notes()
            .and_then(|notes| notes.nth_back(&k, entry_count));
        assert!(
            past.is_none() || rest,
            "{k} has no entry {entry_count} from the last"
        );
    }
    // A `swap_remove` permutes the entries away from `entries`' order, but keeps each key's
    // own, so each entry of the map takes the next one of its key.
    let mut left = entries.to_vec();
    let expected: Vec<_> = map
        .occurrences()
        .map(|(k, _)| {
            let at = left.iter().position(|(held, _)| held == k).unwrap();
            left.remove(at).1
        })
        .collect();
    let expected: Vec<_> = match map.key_notes() {
        Some(_) => expected.iter().map(Option::as_ref).collect(),
        None => Vec::new(),
    };
    assert_eq!(map.occurrence_notes(), expected);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn key_notes_follow_their_entries_after_every_operation_6547(
        rest in prop_oneof![
            Just(None),
            Just(Some(KeyNote::Str)),
            Just(Some(KeyNote::Plain)),
        ],
        built in proptest::collection::vec((0u8..44, note()), 0..32),
        steps in proptest::collection::vec(note_step(), 0..128)
    ) {
        let mut map = Map::new();
        let mut reference = Reference {
            entries: Vec::new(),
            collapsed: IndexMap::new(),
        };
        let mut entries = Vec::new();
        // What a document walk builds: its keys' notes, most of them the one of the rest.
        let mut notes = rest.map_or_else(KeyNotes::new, KeyNotes::with_rest);
        for (k, note) in built {
            apply(&mut map, &mut reference, &Op::PushOccurrence(k, 1));
            let k = key(k);
            let note = note.filter(|note| {
                !matches!(note, KeyNote::Str | KeyNote::Text | KeyNote::Plain)
                    || crate::jq::eval_generic::key_text_may_mislead(&k)
            });
            notes.push(&k, note.clone());
            entries.push((k, note));
        }
        map.set_key_notes(notes);
        check(&map, &mut reference);
        check_notes(&map, &entries);
        for step in &steps {
            match step {
                NoteStep::Map(op) => {
                    apply(&mut map, &mut reference, op);
                    apply_to_notes(&mut entries, &map, op);
                }
                NoteStep::SetNote(k, note) => {
                    let k = key(*k);
                    map.set_key_note(&k, note.clone());
                    if let Some(entry) = entries.iter_mut().rev().find(|(held, _)| *held == k) {
                        entry.1 = note.clone();
                    }
                }
            }
            // Notes change no value and no order.
            check(&map, &mut reference);
            check_notes(&map, &entries);
        }
    }

    #[test]
    fn matches_a_multimap_reference_after_every_operation(
        ops in proptest::collection::vec(op(), 0..128)
    ) {
        let mut map = Map::new();
        let mut reference = Reference {
            entries: Vec::new(),
            collapsed: IndexMap::new(),
        };
        check(&map, &mut reference);
        for op in &ops {
            apply(&mut map, &mut reference, op);
            check(&map, &mut reference);
        }
    }

    #[test]
    fn a_sequence_that_never_repeats_a_key_equals_its_index_map(
        ops in proptest::collection::vec(op(), 0..128)
    ) {
        let mut map = Map::new();
        let mut plain: IndexMap<String, u32> = IndexMap::new();
        for op in &ops {
            match op {
                Op::Insert(k, v) | Op::PushOccurrence(k, v) => {
                    let k = key(*k);
                    if plain.contains_key(&k) {
                        continue;
                    }
                    map.push_occurrence(k.clone(), *v);
                    plain.insert(k, *v);
                }
                Op::ShiftRemove(k) => {
                    let k = key(*k);
                    prop_assert_eq!(map.shift_remove(&k), plain.shift_remove(&k));
                }
                Op::SwapRemove(k) => {
                    let k = key(*k);
                    prop_assert_eq!(map.swap_remove(&k), plain.swap_remove(&k));
                }
                Op::GetMut(k, v) => {
                    let k = key(*k);
                    prop_assert_eq!(map.get_mut(&k).map(|s| { *s = *v; *v }),
                                    plain.get_mut(&k).map(|s| { *s = *v; *v }));
                }
                Op::Retain(m) => {
                    map.retain(|_, v| *v % m != 0);
                    plain.retain(|_, v| *v % m != 0);
                }
                _ => {}
            }
            prop_assert!(!map.has_shadows());
            prop_assert!(map.iter().eq(plain.iter().map(|(k, v)| (k.as_str(), v))));
            prop_assert!(map
                .occurrences()
                .eq(plain.iter().map(|(k, v)| (k.as_str(), v))));
        }
    }
}

#[test]
#[cfg(target_pointer_width = "64")]
fn object_map_and_extra_sizes_match_carrier_2a_7243() {
    assert_eq!(core::mem::size_of::<ObjectMapOf<u32>>(), 16);
    assert_eq!(core::mem::size_of::<ObjectExtra<u32>>(), 16);
}

#[test]
fn extra_tracks_none_shadows_only_src_only_and_both_7243() {
    let src = Rc::new(NodeSource::origin(2, 1));
    let src2 = Rc::new(NodeSource::origin(4, 3));

    // 1. Neither shadows nor source: `extra` stays `None`.
    let mut plain = Map::new();
    plain.insert("a".into(), 1);
    assert!(plain.extra.is_none());
    assert!(!plain.has_shadows());
    assert!(plain.source().is_none());
    plain.assert_invariants();

    // 2. Source-only: `extra` is `Some`, no shadows, `clear_source` restores `None` (I2).
    plain.set_source(Rc::clone(&src));
    assert!(plain.extra.is_some());
    assert!(!plain.has_shadows());
    assert_eq!(plain.source(), Some(&*src));
    plain.assert_invariants();
    // `collapse` is a no-op when there are no shadows, preserving `src`.
    plain.collapse();
    assert_eq!(plain.source(), Some(&*src));
    plain.clear_source();
    assert!(plain.extra.is_none());
    assert!(plain.source().is_none());
    plain.assert_invariants();

    // 3. Shadows-only: `extra` is `Some`, `src` is `None`.
    let mut with_shadow = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
    assert!(with_shadow.extra.is_some());
    assert!(with_shadow.has_shadows());
    assert!(with_shadow.source().is_none());
    with_shadow.assert_invariants();

    // 4. Both shadows and source: `set_source`, `clone`, `clear_source`, and `collapse`.
    with_shadow.set_source(Rc::clone(&src));
    assert!(with_shadow.has_shadows());
    assert_eq!(with_shadow.source(), Some(&*src));
    with_shadow.assert_invariants();

    let mut cloned = with_shadow.clone();
    assert!(with_shadow.ptr_eq(&cloned));
    assert_eq!(with_shadow.storage_key(), cloned.storage_key());
    assert_eq!(with_shadow, cloned);
    assert!(with_shadow.eq_occurrences(&cloned));

    // Replacing `src` on a clone does not affect the original or storage identity.
    cloned.set_source(Rc::clone(&src2));
    assert_eq!(with_shadow.source(), Some(&*src));
    assert_eq!(cloned.source(), Some(&*src2));
    assert!(with_shadow.ptr_eq(&cloned));
    assert_eq!(with_shadow.storage_key(), cloned.storage_key());
    assert_eq!(with_shadow, cloned);

    // Clearing `src` keeps shadows intact and leaves `extra` unique to `cloned`.
    cloned.clear_source();
    assert!(cloned.has_shadows());
    assert!(cloned.source().is_none());
    assert_eq!(with_shadow.source(), Some(&*src));
    assert!(with_shadow.ptr_eq(&cloned));
    cloned.assert_invariants();

    // Collapsing drops both shadows and `src` (restoring `extra: None`).
    with_shadow.collapse();
    assert!(with_shadow.extra.is_none());
    assert!(!with_shadow.has_shadows());
    assert!(with_shadow.source().is_none());
    with_shadow.assert_invariants();
}

#[test]
fn live_value_write_clears_source_without_copying_shared_shadows_7243() {
    let src = Rc::new(NodeSource::origin(1, 0));
    let map = with_repeats(&[("a", 1), ("a", 2)]).with_source(Rc::clone(&src));
    let mut copy = map.clone();
    copy.insert("a".into(), 9);
    assert!(copy.source().is_none());
    assert_eq!(map.source(), Some(&*src));
    assert!(
        Rc::ptr_eq(map.shadows_rc().unwrap(), copy.shadows_rc().unwrap()),
        "clearing src on a live-value write must not deep-copy shared shadows"
    );
    assert_eq!(owned(&copy), pairs(&[("a", 1), ("a", 9)]));
    copy.assert_invariants();
}

#[test]
fn every_mutator_invalidates_object_source_and_conversions_do_not_leak_7243() {
    let src = Rc::new(NodeSource::origin(5, 2));
    let base = || {
        let mut m = Map::new();
        m.insert("a".into(), 1);
        m.insert("b".into(), 2);
        m.with_source(Rc::clone(&src))
    };

    // Equality, storage identity, and Debug ignore `src`.
    let plain: Map = [("a".to_string(), 1), ("b".to_string(), 2)]
        .into_iter()
        .collect();
    let sourced = base();
    assert_eq!(sourced, plain);
    assert!(sourced.eq_occurrences(&plain));
    assert_eq!(format!("{sourced:?}"), format!("{plain:?}"));
    let shared_plain = {
        let mut c = sourced.clone();
        c.clear_source();
        c
    };
    assert!(sourced.ptr_eq(&shared_plain));
    assert_eq!(sourced.storage_key(), shared_plain.storage_key());
    drop(shared_plain);
    drop(sourced);

    // Mutators on src-only objects clear `src` and restore `extra: None`.
    let mut m = base();
    m.insert("c".into(), 3);
    assert!(m.extra.is_none());
    m.assert_invariants();

    let mut m = base();
    *m.get_mut("a").unwrap() = 10;
    assert!(m.extra.is_none());

    let mut m = base();
    *m.get_index_mut(0).unwrap().1 = 10;
    assert!(m.extra.is_none());

    let mut m = base();
    *m.get_full_mut("a").unwrap().2 = 10;
    assert!(m.extra.is_none());

    let mut m = base();
    *m.get_key_value_mut("a").unwrap().1 = 10;
    assert!(m.extra.is_none());

    let mut m = base();
    *m.first_mut().unwrap().1 = 10;
    assert!(m.extra.is_none());

    let mut m = base();
    *m.last_mut().unwrap().1 = 10;
    assert!(m.extra.is_none());

    let mut m = base();
    for (_, v) in &mut m {
        *v += 1;
    }
    assert!(m.extra.is_none());

    let mut m = base();
    for v in m.values_mut() {
        *v += 1;
    }
    assert!(m.extra.is_none());

    let mut m = base();
    *m.first_occurrence_mut("a").unwrap() = 10;
    assert!(m.extra.is_none());

    let mut m = base();
    m.entry("c".into()).or_insert(3);
    assert!(m.extra.is_none());

    let mut m = base();
    m.push_occurrence("a".into(), 9);
    assert!(m.has_shadows());
    assert!(m.source().is_none());
    m.assert_invariants();

    let mut m = base();
    assert_eq!(m.shift_remove("a"), Some(1));
    assert!(m.extra.is_none());

    let mut m = base();
    assert_eq!(m.swap_remove("a"), Some(1));
    assert!(m.extra.is_none());

    let mut m = base();
    m.retain(|_, v| *v == 1);
    assert!(m.extra.is_none());

    let mut m = base();
    m.clear();
    assert!(m.extra.is_none());

    let mut m = base();
    (*m).insert("z".into(), 99);
    assert!(m.extra.is_none());

    // By-value conversions drop `Rc<NodeSource>` cleanly with no leak.
    let before = Rc::strong_count(&src);
    assert_eq!(before, 1);
    drop(base().into_index_map());
    drop(base().into_field_map());
    drop(base().into_occurrences());
    drop(base().into_iter().collect::<Vec<_>>());
    let with_both = with_repeats(&[("a", 1), ("a", 2)]).with_source(Rc::clone(&src));
    let shared = with_both.clone();
    drop(with_both.into_occurrences());
    drop(shared.into_iter().collect::<Vec<_>>());
    assert_eq!(
        Rc::strong_count(&src),
        1,
        "every by-value conversion must release Rc<NodeSource>"
    );
}

/// #8913: on an object with no `extra`, `get_index_mut_unsourced` reaches
/// the same slot `get_index_mut` does, and leaves `extra` `None`.
#[test]
fn get_index_mut_unsourced_matches_get_index_mut_8913() {
    let mut map = Map::new();
    map.insert("a".into(), 1);
    map.insert("b".into(), 2);
    *map.get_index_mut_unsourced(1).expect("in bounds").1 = 20;
    assert_eq!(map.get_index_mut_unsourced(2), None);
    let (key, value) = map.get_index_mut(1).expect("in bounds");
    assert_eq!((key, *value), ("b", 20));
    assert!(map.extra.is_none());
    map.assert_invariants();
}

/// #8913: the precondition is checked in debug builds, for a source handle
/// and for shadows alike: a caller that cannot rule both out must use
/// `get_index_mut`.
#[test]
#[cfg(debug_assertions)]
fn get_index_mut_unsourced_rejects_extra_in_debug_8913() {
    let call = |mut map: Map| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            map.get_index_mut_unsourced(0).map(|(_, v)| *v)
        }))
    };
    let mut sourced = Map::new();
    sourced.insert("a".into(), 1);
    sourced.set_source(Rc::new(NodeSource::origin(1, 0)));
    assert!(call(sourced).is_err(), "a source handle");
    let mut shadowed = Map::new();
    shadowed.push_occurrence("a".into(), 1);
    shadowed.push_occurrence("a".into(), 2);
    assert!(shadowed.has_shadows());
    assert!(call(shadowed).is_err(), "shadows");
}

/// `JsonIndex` is `Send`, and has to carry notes across the reindex bridge.
const _: () = {
    const fn is_send<T: Send>() {}
    is_send::<KeyNote>();
};

#[test]
fn key_notes_share_extra_with_the_other_metadata_6547() {
    let src = Rc::new(NodeSource::origin(1, 0));
    let mut map = Map::new();
    map.insert("1".into(), 1);
    map.insert("<<".into(), 2);
    map.set_key_note("absent", Some(KeyNote::Plain));
    assert!(map.extra.is_none(), "a note needs its key");
    map.set_key_note("1", None);
    assert!(map.extra.is_none(), "no note is nothing to keep");

    map.set_source(Rc::clone(&src));
    map.set_copied_merge(true);
    map.set_key_note("1", Some(KeyNote::Plain));
    assert_eq!(map.source(), Some(&*src), "a note is not a write");
    assert!(map.has_copied_merge());
    map.assert_invariants();

    // Each of the three goes by itself, in any order.
    let mut a = map.clone();
    a.clear_source();
    assert_eq!(a.key_note("1"), Some(&KeyNote::Plain));
    assert!(a.has_copied_merge());
    a.clear_copied_merge();
    assert_eq!(a.key_note("1"), Some(&KeyNote::Plain));
    a.assert_invariants();
    a.set_key_note("1", None);
    assert!(a.extra.is_none());

    let mut b = map.clone();
    b.set_key_note("1", None);
    assert!(b.key_notes().is_none());
    assert_eq!(b.source(), Some(&*src));
    assert!(b.has_copied_merge());
    b.assert_invariants();

    // The handle they were cloned from still has all three.
    assert_eq!(map.key_note("1"), Some(&KeyNote::Plain));
    assert_eq!(map.source(), Some(&*src));
    assert!(map.has_copied_merge());

    // Extending keeps this side's note of a key both have, and takes a new key's.
    let mut other = Map::from_iter([("1".into(), 3), ("2".into(), 4), ("z".into(), 5)]);
    other.set_key_note("1", Some(KeyNote::Str));
    other.set_key_note("2", Some(KeyNote::Alias));
    let mut c = map.clone();
    c.extend_from_map(other.clone());
    assert_eq!(c.key_note("1"), Some(&KeyNote::Plain));
    assert_eq!(c.key_note("2"), Some(&KeyNote::Alias));
    assert_eq!(c.key_note("z"), None);
    c.assert_invariants();
    let mut plain = Map::from_iter([("1".into(), 3)]);
    plain.extend_from_map(other);
    assert_eq!(plain.key_note("1"), None, "the key is not the other side's");
    assert_eq!(plain.key_note("2"), Some(&KeyNote::Alias));

    // The split into entries has nowhere to keep a note.
    let split: Map = map.clone().into_occurrences().into_iter().collect();
    assert!(split.key_notes().is_none());

    // A write keeps the note and drops the handle; `clear` drops all.
    map.insert("1".into(), 9);
    assert_eq!(map.key_note("1"), Some(&KeyNote::Plain));
    assert!(map.source().is_none());
    map.clear();
    assert!(map.extra.is_none());
}

#[test]
fn a_repeated_key_has_a_note_per_entry_6547() {
    // `"1": a / x: b / 1: c / !t 1: d`, as a builder records it.
    let mut notes = KeyNotes::new();
    let mut map = Map::new();
    for (k, v, note) in [
        ("1", 1, None),
        ("1", 2, Some(KeyNote::Str)),
        ("x", 3, None),
        ("1", 4, Some(KeyNote::Plain)),
        ("1", 5, Some(KeyNote::Tagged("!t".into()))),
    ] {
        map.push_occurrence(k.into(), v);
        notes.push(k, note);
    }
    map.set_key_notes(notes);
    map.assert_invariants();
    let held = map.key_notes().unwrap();
    assert_eq!(held.live("1"), Some(&KeyNote::Tagged("!t".into())));
    assert_eq!(held.nth_back("1", 1), Some(&KeyNote::Plain));
    assert_eq!(held.nth_back("1", 2), Some(&KeyNote::Str));
    assert_eq!(
        held.nth_back("1", 3),
        None,
        "the entry before the first note"
    );
    assert_eq!(held.live("x"), None);

    // Without the shadows, only the live entry's note is left.
    let mut collapsed = map.clone();
    collapsed.collapse();
    collapsed.assert_invariants();
    let held = collapsed.key_notes().unwrap();
    assert_eq!(held.live("1"), Some(&KeyNote::Tagged("!t".into())));
    assert_eq!(held.nth_back("1", 1), None);

    // A live entry without a note leaves none behind.
    map.push_occurrence("1".into(), 6);
    assert_eq!(map.key_note("1"), None);
    assert_eq!(
        map.key_notes().unwrap().nth_back("1", 2),
        Some(&KeyNote::Plain)
    );
    map.collapse();
    assert!(map.extra.is_none());
}

/// The mappings whose keys are all integers share one note, and a change to one of them is not
/// a change to the others.
#[cfg(feature = "std")]
#[test]
fn objects_of_alike_keys_share_their_note_6547() {
    use crate::jq::OwnedValue;
    let build = |rest: KeyNote| {
        let mut map = ObjectMapOf::<OwnedValue>::new();
        map.insert("1".into(), OwnedValue::Null);
        map.set_key_notes(KeyNotes::with_rest(rest));
        map
    };
    let (mut one, two) = (build(KeyNote::Plain), build(KeyNote::Plain));
    let side = |map: &ObjectMapOf<OwnedValue>| Rc::as_ptr(map.extra.as_ref().unwrap());
    assert_eq!(side(&one), side(&two));
    assert_ne!(side(&one), side(&build(KeyNote::Str)));

    one.insert("2".into(), OwnedValue::Null);
    one.set_key_note("1", Some(KeyNote::Str));
    one.set_copied_merge(true);
    assert_eq!(one.key_note("1"), Some(&KeyNote::Str));
    assert_eq!(one.key_note("2"), None);
    for map in [two, build(KeyNote::Plain)] {
        assert_eq!(map.key_note("1"), Some(&KeyNote::Plain));
        assert_eq!(map.key_note("2"), Some(&KeyNote::Plain));
        assert!(!map.has_copied_merge());
        map.assert_invariants();
    }
    one.assert_invariants();
}

/// A mapping whose keys are alike has one note for them all, and an entry that comes later
/// does not get it.
#[test]
fn the_rest_of_the_keys_share_one_note_6547() {
    let mut notes = KeyNotes::with_rest(KeyNote::Plain);
    let mut map = Map::new();
    for (k, note) in [
        ("1", Some(KeyNote::Plain)),
        ("x", None),
        ("2", Some(KeyNote::Str)),
        ("3", Some(KeyNote::Plain)),
        ("1", Some(KeyNote::Str)),
    ] {
        map.push_occurrence(k.into(), 0);
        notes.push(k, note);
    }
    assert_eq!(notes.by_key.len(), 2);
    map.set_key_notes(notes);
    let (str, plain) = (Some(&KeyNote::Str), Some(&KeyNote::Plain));
    assert_eq!(map.occurrence_notes(), [plain, None, str, plain, str]);

    // Every way to add a key: it has no note until it is given one.
    map.insert("4".into(), 0);
    map.entry("5".into()).or_insert(0);
    map.push_occurrence("6".into(), 0);
    map.push_occurrence("3".into(), 0);
    for key in ["4", "5", "6", "3"] {
        assert_eq!(map.key_note(key), None, "{key}");
    }
    assert_eq!(map.key_notes().unwrap().nth_back("3", 1), plain);
    map.set_key_note("4", Some(KeyNote::Plain));
    assert_eq!(map.key_note("4"), plain);
    map.shift_remove("2");
    map.insert("2".into(), 0);
    assert_eq!(map.key_note("2"), None);
    map.assert_invariants();

    // An object takes the notes of the keys that another adds to it, and keeps its own.
    let with = |rest: KeyNote, keys: &[&str]| {
        let mut notes = KeyNotes::with_rest(rest.clone());
        let mut map = Map::new();
        for key in keys {
            map.push_occurrence((*key).into(), 0);
            notes.push(key, Some(rest.clone()));
        }
        map.set_key_notes(notes);
        map
    };
    let mut sum = with(KeyNote::Plain, &["1", "2"]);
    sum.extend_from_map(with(KeyNote::Str, &["2", "3"]));
    assert_eq!(sum.occurrence_notes(), [plain, plain, str]);
    let mut unnoted = Map::new();
    unnoted.insert("1".into(), 0);
    sum = unnoted.clone();
    sum.extend_from_map(with(KeyNote::Str, &["2"]));
    assert_eq!(sum.occurrence_notes(), [None, str]);
    sum = with(KeyNote::Str, &["2"]);
    sum.extend_from_map(unnoted);
    assert_eq!(sum.occurrence_notes(), [str, None]);
    sum.assert_invariants();
}

/// Removing keys one by one from a noted object must not copy the other
/// notes each time, which would be quadratic in the number of keys.
#[test]
fn removing_a_key_edits_the_notes_in_place_6547() {
    let mut map = Map::new();
    for k in 0..100 {
        map.insert(k.to_string(), k);
        map.set_key_note(&k.to_string(), Some(KeyNote::Plain));
    }
    let notes: *const KeyNotes = map.key_notes().unwrap();
    for k in 0..99 {
        if k % 2 == 0 {
            map.shift_remove(&k.to_string());
        } else {
            map.swap_remove(&k.to_string());
        }
        let held: *const KeyNotes = map.key_notes().unwrap();
        assert!(core::ptr::eq(held, notes), "copied when {k} was removed");
    }
    assert_eq!(map.key_note("99"), Some(&KeyNote::Plain));
    map.assert_invariants();
    map.retain(|_, _| false);
    assert!(map.extra.is_none());
}

#[test]
fn copied_merge_flag_lifecycle_and_invariants_8766() {
    let src = Rc::new(NodeSource::origin(1, 0));
    let mut map = Map::new();
    map.insert("<<".into(), 1);
    map.insert("z".into(), 3);
    assert!(!map.has_copied_merge());
    map.set_copied_merge(true);
    assert!(map.has_copied_merge());
    assert!(map.extra.is_some());
    map.assert_invariants();

    // Attaching and clearing a source handle keeps `copied_merge` intact.
    map.set_source(Rc::clone(&src));
    assert_eq!(map.source(), Some(&*src));
    assert!(map.has_copied_merge());
    map.assert_invariants();

    // Writing or deleting another key clears `src` but preserves `copied_merge`.
    map.insert("z".into(), 9);
    assert!(map.source().is_none());
    assert!(map.has_copied_merge());
    map.assert_invariants();

    let mut del_other = map.clone();
    del_other.shift_remove("z");
    assert!(del_other.has_copied_merge());
    del_other.assert_invariants();

    // Replacing or deleting `"<<"` clears `copied_merge` and collapses `extra` back to `None`.
    let mut replaced = map.clone();
    replaced.insert("<<".into(), 99);
    assert!(!replaced.has_copied_merge());
    assert!(replaced.extra.is_none());
    replaced.assert_invariants();

    let mut deleted = map.clone();
    deleted.shift_remove("<<");
    assert!(!deleted.has_copied_merge());
    assert!(deleted.extra.is_none());
    deleted.assert_invariants();

    // `extend_from_map` propagates `copied_merge` unless the right operand replaces `"<<"`.
    let mut extra_key = Map::new();
    extra_key.insert("k".into(), 4);
    let mut sum_left = map.clone();
    sum_left.extend_from_map(extra_key.clone());
    assert!(sum_left.has_copied_merge());
    sum_left.assert_invariants();

    let mut sum_right = extra_key;
    sum_right.extend_from_map(map.clone());
    assert!(sum_right.has_copied_merge());
    sum_right.assert_invariants();

    let mut literal_merge = Map::new();
    literal_merge.insert("<<".into(), 7);
    let mut overwritten = map;
    overwritten.extend_from_map(literal_merge);
    assert!(!overwritten.has_copied_merge());
    assert!(overwritten.extra.is_none());
    overwritten.assert_invariants();
}

#[test]
fn json_merge_view_invariants_5521() {
    let mut map = Map::new();
    map.insert("q".into(), 1);
    map.insert("k".into(), 2);
    map.set_json_merge(JsonMergeView(vec![
        ("q".into(), None),
        ("k".into(), Some("2".into())),
    ]));
    assert!(map.json_merge_view().is_some());
    map.assert_invariants();
    map.shift_remove("q");
    assert_eq!(map.json_merge_view().unwrap().get("q"), None);
    assert_eq!(map.json_merge_view().unwrap().get("k"), Some(Some("2")));
    map.assert_invariants();
    map.retain(|k, _| k != "k");
    assert!(map.json_merge_view().is_none() && map.extra.is_none());
    map.assert_invariants();
}
