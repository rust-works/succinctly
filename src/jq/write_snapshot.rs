//! One `OwnedValue` of the document for a whole-document yq write (#6879).
//!
//! The yq runner builds the document as an `OwnedValue` before a write, to carry its presentation
//! over to the result. The evaluator then built two more of its own: one to write out as the
//! re-index bridge's text (`eval_generic::bridge_ambient_input`) and one read back out of that text
//! for the write to change (`eval::write_input_owned`), each alive beside the runner's.
//!
//! The runner names its value here for the length of the evaluation, and both of the evaluator's
//! reads take a handle on it. A container is one refcounted pointer, so the write copies the
//! containers on the way to what it changes and shares the rest.
//!
//! The first read is a walk of the document's cursor, as the runner's was, and the two build one
//! value, so it takes the handle whatever the document holds (JSON-sourced input aside, whose
//! numbers it reads another way: the runner names no such document).
//!
//! The second is a read of the bridge's text, and the bridge is not the identity on every value, so
//! it takes the handle only where `crosses_unchanged` shows that it would build the value again.
//! The one difference that lets through is the bridge's own: a bare `Int(n)` reads back as the
//! literal `n`, which yq's number model does not tell apart (`value::bridge_keeps_int_computed`).
//! The alias table does: it asks with `OwnedValue::identical` whether an alias still holds its
//! anchor's node, and the `1` a filter wrote would then pass for the `1` that was read. A document
//! with aliases or merge keys therefore shares its first read alone ([`SecondRead::Own`]).
//!
//! `#[cfg(feature = "std")]` only: without `std` the evaluator builds its own copies.

use super::document::DocumentCursor;
use super::value::OwnedValue;

/// Whether the read of the bridge text written from `value` may be taken to build `value` again.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SecondRead {
    /// Where `crosses_unchanged` says so.
    Shared,
    /// Never: the document has aliases or merge keys.
    Own,
}

/// Whether the read of the bridge text written from `value` builds `value` again.
///
/// Only what is plainly the same on every side is let through. A null or boolean spelled `~` or
/// `True`, an integer spelled `0x1f` and an `.inf` cross under a token that the reader decodes to
/// the same text ([`spelling_crosses`]). A key that reads as a number, boolean or null crosses with
/// its note ([`key_crosses`]). A spelled float (`.5`, `08`), a repeated key and a copied `<<` all
/// have rules of their own on the bridge, and leave that read to the evaluator.
#[cfg(feature = "std")]
fn crosses_unchanged(value: &OwnedValue) -> bool {
    use super::value::NumberRepr;
    match value {
        OwnedValue::Null
        | OwnedValue::Bool(_)
        | OwnedValue::Int(_)
        | OwnedValue::Float(_)
        | OwnedValue::String(_) => true,
        // A tag-forced text with no token crosses as its canonical value.
        OwnedValue::SpelledScalar(kind, text) => {
            crate::json::validate::scalar_spelling_token(*kind, text).is_some()
        }
        OwnedValue::NumberLiteral(repr, text) if spelling_crosses(repr, text) => {
            super::presentation_bridge::same_tree(
                value,
                &OwnedValue::from_number_literal::<super::YqSemantics>(text),
            )
        }
        OwnedValue::NumberLiteral(NumberRepr::Float(f), text) => {
            f.is_finite()
                && crate::json::validate::is_valid_number(text.as_bytes())
                && super::presentation_bridge::same_tree(
                    value,
                    &OwnedValue::from_number_bytes::<super::YqSemantics>(text.as_bytes()),
                )
        }
        OwnedValue::NumberLiteral(..) => false,
        OwnedValue::Array(items) => items.source().is_none() && items.iter().all(crosses_unchanged),
        OwnedValue::Object(map) => {
            map.source().is_none()
                && !map.has_shadows()
                && !map.has_copied_merge()
                && map
                    .occurrences()
                    .all(|(key, member)| key_crosses(map, key) && crosses_unchanged(member))
        }
    }
}

/// Whether the key `key` of `map`, which repeats none, is read alike on every side: a string, or a
/// plain scalar whose text says what it is (`80`, `true`, `~`). The bridge writes the text of
/// either and carries beside it which one it is ([`KeyNote`](super::value::KeyNote)), and every
/// reader makes the note the same way. A key with a tag, an alias, a collection and `<<`, quoted or
/// not, are left to the evaluator.
#[cfg(feature = "std")]
fn key_crosses(map: &super::value::ObjectMap, key: &str) -> bool {
    use super::value::KeyNote;
    match map.key_note(key) {
        None => !super::key_text_may_mislead(key),
        Some(KeyNote::Str | KeyNote::Plain) => key != "<<",
        Some(_) => false,
    }
}

/// Whether the keys of `named` and `source`, two handles on one storage, are the same keys. The
/// storage holds their text alone, so a rename of `1` to `"1"` leaves a handle on it that is
/// another mapping. Only the root can differ: a change further down copies the containers above it.
#[cfg(feature = "std")]
fn same_root_keys(named: &OwnedValue, source: &OwnedValue) -> bool {
    match (named, source) {
        (OwnedValue::Object(named), OwnedValue::Object(source)) => {
            named.key_notes() == source.key_notes()
        }
        _ => true,
    }
}

/// Whether the bridge writes a number spelled `text` as a token for that text, which its reader
/// hands to `OwnedValue::from_number_literal`: a spelled integer (`0x1f`, `0644`) or a document
/// `.inf`/`.nan`. An integer the text alone reads as a float (`!!int 08`) has a token of its own,
/// and the caller's comparison turns it down.
#[cfg(feature = "std")]
fn spelling_crosses(repr: &super::value::NumberRepr, text: &str) -> bool {
    match repr {
        super::value::NumberRepr::Int(_) => crate::yaml::is_spelled_int(text),
        super::value::NumberRepr::Float(_) => crate::yaml::nonfinite_literal_index(text).is_some(),
    }
}

#[cfg(feature = "std")]
mod imp {
    use super::{crosses_unchanged, same_root_keys, DocumentCursor, OwnedValue, SecondRead};
    use crate::jq::eval::{EvalSemantics, EvalTag};
    use crate::jq::value::ReindexedDoc;
    use std::cell::RefCell;

    struct Snapshot {
        /// The node the value was built from: its document's token, and its id there.
        document: usize,
        node: usize,
        value: OwnedValue,
        /// What [`crosses_unchanged`] said of `value`, once a write that bridges has asked.
        crosses: Option<bool>,
        /// The address of the live bridge text that was written from `value`.
        text: Option<usize>,
    }

    thread_local! {
        static CURRENT: RefCell<Option<Snapshot>> = const { RefCell::new(None) };
    }

    /// Restores what was named before it, on drop.
    #[must_use]
    pub struct Scope(Option<Snapshot>);

    impl Drop for Scope {
        fn drop(&mut self) {
            drop(CURRENT.with(|c| c.replace(self.0.take())));
        }
    }

    /// Name `value` as what the node at `cursor` materializes as under yq semantics.
    pub fn enter<C: DocumentCursor>(cursor: &C, value: &OwnedValue, second: SecondRead) -> Scope {
        let snapshot = Snapshot {
            document: cursor.document_token(),
            node: cursor.node_id(),
            value: value.clone(),
            crosses: (second == SecondRead::Own).then_some(false),
            text: None,
        };
        Scope(CURRENT.with(|c| c.replace(Some(snapshot))))
    }

    /// The value named for the node at `cursor`, which a read of that cursor would build again.
    pub(crate) fn of_node<C: DocumentCursor>(cursor: &C) -> Option<OwnedValue> {
        if crate::jq::node_text::capturing() {
            return None;
        }
        CURRENT.with(|c| {
            let current = c.borrow();
            let snapshot = current.as_ref()?;
            (snapshot.node == cursor.node_id() && snapshot.document == cursor.document_token())
                .then(|| snapshot.value.clone())
        })
    }

    /// Forgets the bridge text on drop, so that no later text at its address is taken for it. An
    /// earlier text is not restored: a read of it then builds its own value. Zero-sized (ADR-0025).
    #[must_use]
    pub(crate) struct BridgeGuard(());

    impl Drop for BridgeGuard {
        fn drop(&mut self) {
            CURRENT.with(|c| {
                if let Some(snapshot) = c.borrow_mut().as_mut() {
                    snapshot.text = None;
                }
            });
        }
    }

    /// Record that `doc` was written from the named value, where `source`, what it was written
    /// from, is still that value's own storage: a handle that was written to has its own, except
    /// for a change to a key's type alone ([`same_root_keys`]). `None` where the text would not
    /// read back as that value ([`crosses_unchanged`]).
    #[inline]
    pub(crate) fn enter_bridge<S: EvalSemantics>(
        source: &OwnedValue,
        doc: &ReindexedDoc,
    ) -> Option<BridgeGuard> {
        if S::TAG != EvalTag::Yq {
            return None;
        }
        CURRENT.with(|c| {
            let mut current = c.borrow_mut();
            let snapshot = current.as_mut()?;
            let named = &snapshot.value;
            if snapshot.crosses == Some(false)
                || !named.shares_storage_with(source)
                || !same_root_keys(named, source)
            {
                return None;
            }
            if snapshot.crosses.is_none() {
                snapshot.crosses = Some(crosses_unchanged(named));
                if snapshot.crosses == Some(false) {
                    return None;
                }
            }
            snapshot.text = Some(doc.text().as_ptr() as usize);
            Some(BridgeGuard(()))
        })
    }

    /// Whether a bridge text written from the named value is live.
    #[inline]
    pub(crate) fn bridged() -> bool {
        CURRENT.with(|c| c.borrow().as_ref().is_some_and(|s| s.text.is_some()))
    }

    /// The named value, for a read of the root of the bridge text at address `text`.
    pub(crate) fn of_bridge(text: usize) -> Option<OwnedValue> {
        CURRENT.with(|c| {
            let current = c.borrow();
            let snapshot = current.as_ref().filter(|s| s.text == Some(text))?;
            Some(snapshot.value.clone())
        })
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    use super::{DocumentCursor, OwnedValue, SecondRead};
    use crate::jq::{eval::EvalSemantics, value::ReindexedDoc};

    #[must_use]
    pub struct Scope(());

    pub fn enter<C: DocumentCursor>(
        _cursor: &C,
        _value: &OwnedValue,
        _second: SecondRead,
    ) -> Scope {
        Scope(())
    }

    pub(crate) fn of_node<C: DocumentCursor>(_cursor: &C) -> Option<OwnedValue> {
        None
    }

    #[must_use]
    pub(crate) struct BridgeGuard(());

    pub(crate) fn enter_bridge<S: EvalSemantics>(
        _source: &OwnedValue,
        _doc: &ReindexedDoc,
    ) -> Option<BridgeGuard> {
        None
    }

    pub(crate) fn bridged() -> bool {
        false
    }

    pub(crate) fn of_bridge(_text: usize) -> Option<OwnedValue> {
        None
    }
}

pub(crate) use imp::{bridged, enter_bridge, of_bridge, of_node, BridgeGuard};
pub use imp::{enter, Scope};

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::jq::eval_generic::{
        eval_with_cursor_using, to_owned_cursor, to_owned_with_comments, GenericResult,
    };
    use crate::jq::presentation_bridge::same_tree;
    use crate::jq::{parse_with_mode, JqSemantics, ParserMode, YqSemantics};
    use crate::yaml::YamlIndex;
    use alloc::format;

    /// The value the runner's snapshot holds for the document `yaml`.
    fn snapshot_of(yaml: &str) -> OwnedValue {
        let index = YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
        let root = index.root(yaml.as_bytes()).first_child().expect("a root");
        to_owned_with_comments::<_, YqSemantics>(&root.value(), Some(&root))
            .expect("materializes")
            .0
    }

    /// What `filter` answers over `yaml`, with the snapshot named or not, and the snapshot.
    fn written(yaml: &str, filter: &str, named: bool) -> (OwnedValue, OwnedValue) {
        written_with(yaml, filter, named, SecondRead::Shared)
    }

    fn written_with(
        yaml: &str,
        filter: &str,
        named: bool,
        second: SecondRead,
    ) -> (OwnedValue, OwnedValue) {
        let index = YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
        let root = index.root(yaml.as_bytes()).first_child().expect("a root");
        let snapshot = snapshot_of(yaml);
        let expr = parse_with_mode(filter, ParserMode::Yq).expect("parses");
        let scope = named.then(|| enter(&root, &snapshot, second));
        let result = eval_with_cursor_using::<YqSemantics, _>(&expr, root);
        drop(scope);
        assert!(!bridged(), "the bridge text is forgotten with its document");
        match result {
            GenericResult::Owned(value) => (value, snapshot),
            _ => panic!("{filter}: a write answers one owned document"),
        }
    }

    const PLAIN: &str =
        "users:\n  - {name: ann, age: 31, score: 1.50}\n  - name: \"b\\\"ob\"\n    \
                         ok: true\n    none: null\n    big: 9007199254740993\n    e: 1.5e3\n    \
                         l: [[], {}]\nmeta: {a: 1}\n";

    /// Every spelling that crosses under a token of its own text.
    const SPELLED: &str =
        "users:\n  - {name: ann, a: ~, b: Null, c: NULL}\n  - d:\n    e: True\n    \
                           f: TRUE\n    g: [False, FALSE]\n    h: [0x1F, 0o17, 0644, +5, .inf, \
                           -.INF, .NaN]\nmeta: {a: 1}\n";

    /// Keys that read as another type, plain and quoted, beside others and on their own.
    const TYPED_KEYS: &str =
        "users:\n  200: {a: 1}\n  \"404\": {80: x, 1.5: y, 0x1F: z}\n  c: 1\n  ~: n\n  \
                              \"true\": s\nmeta: {a: 1, \"1\": {\"2\": q}}\ntrue: b\n\"\": e\n";

    /// Whether the mappings of two trees of one shape have the same key notes.
    fn same_notes(a: &OwnedValue, b: &OwnedValue) -> bool {
        match (a, b) {
            (OwnedValue::Array(a), OwnedValue::Array(b)) => {
                a.iter().zip(b.iter()).all(|(a, b)| same_notes(a, b))
            }
            (OwnedValue::Object(x), OwnedValue::Object(y)) => {
                same_root_keys(a, b) && x.values().zip(y.values()).all(|(a, b)| same_notes(a, b))
            }
            _ => true,
        }
    }

    /// A document the snapshot stands for is what each of the evaluator's two reads builds.
    #[test]
    fn an_accepted_document_is_what_both_reads_build_6879() {
        // A merge is expanded on every side alike (the runner declines it for its own reasons).
        let merged = "a: &a {k: 1}\nb:\n  <<: *a\n";
        for yaml in [
            PLAIN,
            SPELLED,
            TYPED_KEYS,
            "1: a\n",
            "\"1\": a\n2: b\n",
            "~: a\n",
            "~\n",
            "- 1\n- -2.25\n- a b\n- ''\n",
            "{}\n",
            "[]\n",
            merged,
        ] {
            let snapshot = snapshot_of(yaml);
            assert!(crosses_unchanged(&snapshot), "{yaml:?}");
            let index = YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
            let root = index.root(yaml.as_bytes()).first_child().expect("a root");
            let read = to_owned_cursor::<YqSemantics, _>(&root).expect("materializes");
            assert!(same_tree(&snapshot, &read), "{yaml:?}");
            assert!(same_notes(&snapshot, &read), "{yaml:?}");
            let doc = snapshot.reindexed::<YqSemantics>().expect("indexes");
            let back = to_owned_cursor::<YqSemantics, _>(&doc.root()).expect("materializes");
            assert!(same_tree(&snapshot, &back), "{yaml:?}");
            assert!(same_notes(&snapshot, &back), "{yaml:?}");
        }
    }

    /// Whatever the bridge has a rule for is read back by the evaluator, however deep it sits.
    #[test]
    fn a_document_with_a_spelled_float_or_a_tagged_key_is_turned_down_6879() {
        for member in [
            "x: 08",
            "x: !!int 08",
            "x: +2.0",
            "!!int 1: x",
            "!!foo k: x",
            "? [1, 2]\n    : x",
            "\"<<\": x",
            "x: 1\n    x: 2",
            "1: x\n    \"1\": y",
        ] {
            let yaml = format!("a:\n  - b: 0\n    {member}\n");
            assert!(!crosses_unchanged(&snapshot_of(&yaml)), "{yaml:?}");
        }
        let nan = OwnedValue::Array(alloc::vec![OwnedValue::Float(f64::NAN)].into());
        assert!(crosses_unchanged(&nan), "a computed NaN crosses as itself");
    }

    /// The first read takes the handle whatever the document holds, since the runner's walk and
    /// the cursor's build one value; the second reads the text where the bridge or an alias says so.
    #[test]
    fn a_turned_down_document_shares_its_first_read_alone_6879() {
        for (yaml, second) in [
            ("a: {f: .5, g: 08, h: +2.0}\nz: 0\n", SecondRead::Shared),
            ("a: {!!int 7: x, ? [1, 2] : y}\nz: 0\n", SecondRead::Shared),
            (
                "a: {k: 1, k: 2, \"<<\": q}\na: {k: 3}\nz: 0\n",
                SecondRead::Shared,
            ),
            (
                "a: {t: !!float 1, i: !!int 08, s: !!str 5, c: !x v}\nz: 0\n",
                SecondRead::Shared,
            ),
            (
                "a: &x {p: 1, \"2\": ~}\nb: *x\nc: [*x, .5]\nz: 0\n",
                SecondRead::Own,
            ),
            (
                "a: &k key\nm: {*k : 1, n: &n 2017-01-02}\no: *n\nz: 0\n",
                SecondRead::Own,
            ),
            (
                "a: &x {p: 1}\nb:\n  <<: *x\n  p: 2\n  q: 3\nz: 0\n",
                SecondRead::Own,
            ),
            (
                "a: [&x {p: 1}, &y {q: .5}]\nb:\n  <<: [*x, *y]\nz: 0\n",
                SecondRead::Own,
            ),
        ] {
            let index = YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
            let root = index.root(yaml.as_bytes()).first_child().expect("a root");
            let snapshot = snapshot_of(yaml);
            let read = to_owned_cursor::<YqSemantics, _>(&root).expect("materializes");
            assert!(same_tree(&snapshot, &read), "{yaml:?}");
            assert!(snapshot.identical(&read), "{yaml:?}");
            assert!(same_notes(&snapshot, &read), "{yaml:?}");
            {
                let _scope = enter(&root, &snapshot, second);
                let first = of_node(&root).expect("the first read");
                assert!(first.shares_storage_with(&snapshot), "{yaml:?}");
                let doc = first.reindexed::<YqSemantics>().expect("indexes");
                for _ in 0..2 {
                    assert!(enter_bridge::<YqSemantics>(&first, &doc).is_none());
                    assert!(!bridged(), "{yaml:?}");
                }
            }
            for filter in [".zzz = 1", ".z |= . + 1", ".z += 1", "del(.z)"] {
                let (plain, _) = written_with(yaml, filter, false, second);
                let (named, snapshot) = written_with(yaml, filter, true, second);
                assert!(named.identical(&plain), "{yaml:?} {filter}");
                assert!(same_notes(&named, &plain), "{yaml:?} {filter}");
                assert!(snapshot.identical(&read), "{filter} leaves the snapshot");
            }
        }
    }

    /// Each write answers as without the snapshot, and shares with it what it did not touch.
    #[test]
    fn a_write_shares_what_it_leaves_with_the_snapshot_6879() {
        for (yaml, filter, untouched) in [
            (".zzz = 1", "users"),
            (".meta.a += 1", "users"),
            (".meta.a |= . + 1", "users"),
            ("del(.meta)", "users"),
            (".users[0].name = \"x\"", "meta"),
            (".users[].k = 1", "meta"),
        ]
        .into_iter()
        .flat_map(|(filter, untouched)| [(PLAIN, filter, untouched), (SPELLED, filter, untouched)])
        .chain([
            (TYPED_KEYS, ".zzz = 1", "users"),
            (TYPED_KEYS, "del(.meta)", "users"),
            (TYPED_KEYS, ".meta.a |= . + 1", "users"),
            (TYPED_KEYS, ".users[\"404\"].k = 1", "meta"),
        ]) {
            let (plain, apart) = written(yaml, filter, false);
            let (named, snapshot) = written(yaml, filter, true);
            assert!(same_tree(&named, &plain), "{filter}");
            assert!(same_notes(&named, &plain), "{filter}");
            let member = |value: &OwnedValue| {
                value
                    .as_object()
                    .and_then(|map| map.get(untouched))
                    .cloned()
                    .expect("the untouched member")
            };
            assert!(
                member(&named).shares_storage_with(&member(&snapshot)),
                "{filter} shares `{untouched}`"
            );
            assert!(
                !member(&plain).shares_storage_with(&member(&apart)),
                "{filter} without a snapshot reads its own copy"
            );
            assert!(
                same_tree(&snapshot, &snapshot_of(yaml)),
                "{filter} leaves the snapshot as it was"
            );
        }
    }

    /// A key retyped in place leaves the storage shared, and the text written then is another one.
    #[test]
    fn a_text_of_a_retyped_root_key_is_not_the_named_value_6879() {
        use crate::jq::value::KeyNote;
        let yaml = "1: a\nb: 2\n";
        let index = YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
        let root = index.root(yaml.as_bytes()).first_child().expect("a root");
        let snapshot = snapshot_of(yaml);
        let _scope = enter(&root, &snapshot, SecondRead::Shared);
        let mut retyped = of_node(&root).expect("the first read");
        let doc = retyped.reindexed::<YqSemantics>().expect("indexes");
        assert!(enter_bridge::<YqSemantics>(&retyped, &doc).is_some());
        let OwnedValue::Object(map) = &mut retyped else {
            panic!("a mapping");
        };
        map.set_key_note("1", Some(KeyNote::Str));
        assert!(retyped.shares_storage_with(&snapshot));
        assert!(
            !same_notes(&retyped, &snapshot),
            "the snapshot keeps its key"
        );
        let doc = retyped.reindexed::<YqSemantics>().expect("indexes");
        assert!(enter_bridge::<YqSemantics>(&retyped, &doc).is_none());
    }

    /// The value is handed out for its own node alone, and the scope before comes back.
    #[test]
    fn a_scope_names_one_node_and_restores_the_one_before_6879() {
        let yaml = "a: {b: 1}\nc: 2\n";
        let index = YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
        let sequence = index.root(yaml.as_bytes());
        let root = sequence.first_child().expect("a root");
        let snapshot = snapshot_of(yaml);
        assert!(of_node(&root).is_none());
        let outer = enter(&root, &snapshot, SecondRead::Shared);
        assert!(of_node(&root).is_some_and(|v| v.shares_storage_with(&snapshot)));
        assert!(of_node(&root.first_child().expect("a key")).is_none());
        {
            let other = snapshot_of(yaml);
            let _inner = enter(&root, &other, SecondRead::Shared);
            assert!(of_node(&root).is_some_and(|v| v.shares_storage_with(&other)));
        }
        assert!(of_node(&root).is_some_and(|v| v.shares_storage_with(&snapshot)));
        {
            let doc = snapshot.reindexed::<YqSemantics>().expect("indexes");
            let text = doc.text().as_ptr() as usize;
            assert!(enter_bridge::<YqSemantics>(&snapshot_of(yaml), &doc).is_none());
            assert!(enter_bridge::<JqSemantics>(&snapshot, &doc).is_none());
            let _bridge = enter_bridge::<YqSemantics>(&snapshot, &doc);
            assert!(of_bridge(text).is_some());
            assert!(of_bridge(text + 1).is_none(), "another text");
        }
        assert!(!bridged(), "forgotten with the guard");
        drop(outer);
        assert!(of_node(&root).is_none());
    }
}
