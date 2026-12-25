use alloc::string::String;
use indexmap::IndexMap;

use super::{
    checked_cursors_key, checked_cursors_key_lazy, effective_value_cursors_checked,
    member_delimiters_ok, repeat_plan_checked, resolve_display_key, resolve_display_key_shared,
    DisplayKeyGuard, DocumentCursor, DocumentFields, DocumentValue, LazyKeyLedger,
};
use crate::jq::{JqSemantics, YqSemantics};
use crate::json::light::JsonFields;
use crate::json::JsonIndex;
use crate::yaml::{YamlFields, YamlIndex};

/// #8350: `checked_cursors_key`, `checked_cursors_key_lazy`, and `member_delimiters_ok`
/// agree with `DocumentField::checked_key`, `DocumentField::checked_key_lazy`, and
/// `DocumentField::delimiters_ok` across valid and malformed JSON objects (missing `:`,
/// missing/doubled `,`, non-string key, colliding undecodable keys, duplicate keys).
#[test]
fn cursor_helpers_agree_with_document_field_on_json_8350() {
    let docs: [&[u8]; 10] = [
        br#"{"a":1,"b":[1,2],"c":{"d":"x"}}"#,
        br#"{"\u0061":1,"a\nb":2,"a":3}"#,
        br"{}",
        br#"{"a" 1,"b":2}"#,
        br#"{"a":1 "b":2}"#,
        br#"{"a":1,,"b":2}"#,
        br#"{,"a":1}"#,
        br"{123:1}",
        br#"{"a":1,"\ud800":2,"\ud800":3}"#,
        br#"{"a":1,"\q":2,"\q":3}"#,
    ];
    for doc in docs {
        let index = JsonIndex::build(doc);
        let root = index.root(doc);
        let fields = root.value().as_object().expect("fixture is an object");

        // Eager checked_key vs checked_cursors_key (both with value = Some and None).
        let mut f_field = fields;
        let mut f_cur = fields;
        let mut map_a: IndexMap<String, ()> = IndexMap::new();
        let mut map_b: IndexMap<String, ()> = IndexMap::new();
        let mut map_c: IndexMap<String, ()> = IndexMap::new();
        let mut guard_a = DisplayKeyGuard::default();
        let mut guard_b = DisplayKeyGuard::default();
        let mut guard_c = DisplayKeyGuard::default();
        let mut ledger_a = LazyKeyLedger::default();
        let mut ledger_b = LazyKeyLedger::default();
        let mut is_first = true;
        let mut consumed = 0usize;

        while let (Some((field, rest_a)), Some((kc, vc, rest_b))) =
            (DocumentFields::uncons(&f_field), f_cur.uncons_cursors())
        {
            let k = kc.value();
            let v = vc.value();
            assert_eq!(
                field.delimiters_ok::<JsonFields<'_, Vec<u64>>>(is_first),
                member_delimiters_ok::<JsonFields<'_, Vec<u64>>>(&k, &kc, Some(&v), &vc, is_first),
                "{}",
                String::from_utf8_lossy(doc)
            );
            assert_eq!(
                field.delimiters_ok::<JsonFields<'_, Vec<u64>>>(is_first),
                member_delimiters_ok::<JsonFields<'_, Vec<u64>>>(&k, &kc, None, &vc, is_first),
                "{}",
                String::from_utf8_lossy(doc)
            );

            let res_field = field
                .checked_key::<JqSemantics, _, _>(&f_field, &map_a, &mut guard_a, is_first)
                .map_err(|e| e.message);
            let res_cur_val = checked_cursors_key::<JqSemantics, _, _>(
                &k,
                &kc,
                Some(&v),
                &vc,
                &f_cur,
                &map_b,
                &mut guard_b,
                is_first,
            )
            .map_err(|e| e.message);
            let res_cur_none = checked_cursors_key::<JqSemantics, _, _>(
                &k,
                &kc,
                None,
                &vc,
                &f_cur,
                &map_c,
                &mut guard_c,
                is_first,
            )
            .map_err(|e| e.message);
            assert_eq!(res_field, res_cur_val, "{}", String::from_utf8_lossy(doc));
            assert_eq!(res_field, res_cur_none, "{}", String::from_utf8_lossy(doc));

            let lazy_field = field
                .checked_key_lazy::<JqSemantics, _>(
                    &f_field,
                    || Some(fields),
                    consumed,
                    &mut ledger_a,
                )
                .map_err(|e| e.message);
            let lazy_cur = checked_cursors_key_lazy::<JqSemantics, _>(
                &k,
                &kc,
                None,
                &vc,
                &f_cur,
                || Some(fields),
                consumed,
                &mut ledger_b,
            )
            .map_err(|e| e.message);
            assert_eq!(lazy_field, lazy_cur, "{}", String::from_utf8_lossy(doc));

            if let Ok(key) = res_field {
                map_a.insert(key.clone(), ());
                map_b.insert(key.clone(), ());
                map_c.insert(key, ());
            }
            f_field = rest_a;
            f_cur = rest_b;
            is_first = false;
            consumed += 1;
        }
        assert!(
            DocumentFields::uncons(&f_field).is_none() && f_cur.uncons_cursors().is_none(),
            "walks ended out of lockstep: {}",
            String::from_utf8_lossy(doc)
        );
        assert_eq!(DocumentFields::len(&fields), consumed);
    }

    // `effective_value_cursors_checked` and `DocumentFields::keys` reject malformed delimiters.
    for bad in [
        br#"{"a" 1}"#.as_slice(),
        br#"{"a":1 "b":2}"#.as_slice(),
        br#"{"a":1,,"b":2}"#.as_slice(),
        br"{123:1}".as_slice(),
    ] {
        let index = JsonIndex::build(bad);
        let fields = index.root(bad).value().as_object().expect("object");
        assert!(
            effective_value_cursors_checked(&fields, true, false).is_err(),
            "{}",
            String::from_utf8_lossy(bad)
        );
        assert!(
            DocumentFields::keys(&fields).is_err(),
            "{}",
            String::from_utf8_lossy(bad)
        );
    }
}

/// #8350: `checked_cursors_key`, `checked_cursors_key_lazy`, `DocumentFields::len`,
/// `DocumentFields::keys`, `RepeatPlan::value_cursors`, and `effective_value_cursors_checked`
/// agree across YAML mappings (plain, anchors/aliases, merge keys, complex keys, duplicates).
#[test]
fn cursor_helpers_agree_with_document_field_on_yaml_8350() {
    let docs = [
        "a: 1\nb: [1, 2]\nc: {d: x}\n",
        "a: &x {k: 1}\nb: *x\nc: &y 2\nd: *y\n",
        "base: &b {a: 1, b: 2}\nm:\n  <<: *b\n  b: 3\n  c: 4\n",
        "? [1, 2]\n: v\n? {k: 1}\n: w\nz: 0\n",
        "a: 1\nb: 2\na: 3\n",
        "{}\n",
    ];
    for doc in docs {
        let index = YamlIndex::build(doc.as_bytes()).expect("valid yaml");
        let root = index
            .root(doc.as_bytes())
            .first_child()
            .expect("document content");
        let mut visited_mappings = 0usize;
        let mut stack = alloc::vec![root];
        while let Some(c) = stack.pop() {
            let value = c.value();
            let Some(fields) = value.as_object() else {
                continue;
            };
            visited_mappings += 1;
            let mut f_field = fields.clone();
            let mut f_cur = fields.clone();
            let mut map_a: IndexMap<String, ()> = IndexMap::new();
            let mut map_b: IndexMap<String, ()> = IndexMap::new();
            let mut guard_a = DisplayKeyGuard::default();
            let mut guard_b = DisplayKeyGuard::default();
            let mut ledger_a = LazyKeyLedger::default();
            let mut ledger_b = LazyKeyLedger::default();
            let mut is_first = true;
            let mut consumed = 0usize;

            while let (Some((field, rest_a)), Some((kc, vc, rest_b))) =
                (DocumentFields::uncons(&f_field), f_cur.uncons_cursors())
            {
                let k = kc.value();
                let v = vc.value();
                assert_eq!(
                    field.delimiters_ok::<YamlFields<'_, Vec<u64>>>(is_first),
                    member_delimiters_ok::<YamlFields<'_, Vec<u64>>>(
                        &k,
                        &kc,
                        Some(&v),
                        &vc,
                        is_first
                    ),
                    "{doc:?}"
                );
                let res_a = field
                    .checked_key::<JqSemantics, _, _>(&f_field, &map_a, &mut guard_a, is_first)
                    .map_err(|e| e.message);
                let res_b = checked_cursors_key::<JqSemantics, _, _>(
                    &k,
                    &kc,
                    None,
                    &vc,
                    &f_cur,
                    &map_b,
                    &mut guard_b,
                    is_first,
                )
                .map_err(|e| e.message);
                assert_eq!(res_a, res_b, "{doc:?}");

                let lazy_a = field
                    .checked_key_lazy::<JqSemantics, _>(
                        &f_field,
                        || Some(fields.clone()),
                        consumed,
                        &mut ledger_a,
                    )
                    .map_err(|e| e.message);
                let lazy_b = checked_cursors_key_lazy::<JqSemantics, _>(
                    &k,
                    &kc,
                    None,
                    &vc,
                    &f_cur,
                    || Some(fields.clone()),
                    consumed,
                    &mut ledger_b,
                )
                .map_err(|e| e.message);
                assert_eq!(lazy_a, lazy_b, "{doc:?}");

                if let Ok(key) = res_a {
                    map_a.insert(key.clone(), ());
                    map_b.insert(key, ());
                }
                stack.push(vc);
                f_field = rest_a;
                f_cur = rest_b;
                is_first = false;
                consumed += 1;
            }
            assert!(
                DocumentFields::uncons(&f_field).is_none() && f_cur.uncons_cursors().is_none(),
                "walks ended out of lockstep: {doc:?}"
            );
            assert_eq!(DocumentFields::len(&fields), consumed, "{doc:?}");
            assert_eq!(
                DocumentFields::keys(&fields).expect("keys").len(),
                consumed,
                "{doc:?}"
            );
            if let Some(plan) = repeat_plan_checked(&fields, true, false).expect("plan") {
                let planned = plan.value_cursors(&fields);
                let direct = effective_value_cursors_checked(&fields, true, false)
                    .expect("effective cursors");
                assert_eq!(planned.len(), direct.len(), "{doc:?}");
                for (a, b) in planned.iter().zip(direct.iter()) {
                    assert!(a.same_node(b), "{doc:?}");
                }
            }
        }
        assert!(
            visited_mappings > 0,
            "YAML fixture must exercise at least one mapping: {doc:?}"
        );
    }
}

/// #8511: `EvalSemantics::RAISE_ON_UNDECODABLE_KEY` makes `resolve_display_key` raise a decode
/// failure in yq mode while keeping jq mode's lossy fallback, complex YAML keys (#222/#2519),
/// and JSON-sourced invalid-UTF-8 keys (#4536) intact.
#[test]
fn resolve_display_key_respects_raise_on_undecodable_key_8511() {
    // 1. JSON object with undecodable key (`\q`, `\u00zz`, `\uD83D\u00zz`).
    for doc in [
        br#"{"a\q":1}"#.as_slice(),
        br#"{"\u00zz":1}"#.as_slice(),
        br#"{"\uD83D\u00zz":1}"#.as_slice(),
    ] {
        let index = JsonIndex::build(doc);
        let fields = index.root(doc).value().as_object().expect("object");
        let (kc, _, _) = fields.uncons_cursors().expect("first field");
        let kv = kc.value();
        let map: IndexMap<String, ()> = IndexMap::new();
        let mut jq_guard = DisplayKeyGuard::default();
        let mut yq_guard = DisplayKeyGuard::default();
        assert!(
            resolve_display_key::<JqSemantics, _, _>(&kv, &map, &mut jq_guard)
                .unwrap()
                .is_some(),
            "jq mode keeps lossy fallback"
        );
        let err = resolve_display_key::<YqSemantics, _, _>(&kv, &map, &mut yq_guard)
            .expect_err("yq mode raises on undecodable JSON key");
        assert!(err.is_decode_failure(), "{err:?}");
    }

    // 1b. JsonIndex bridge (`--slurp`, `--eval-all`, `--inplace`, `load("f.json")`) preserves
    // #4536 invalid-UTF-8 keys and #3589 lone-high-surrogate keys in yq mode.
    for (doc, want) in [
        (&b"{\"x\xe4y\":1}"[..], "x\u{fffd}y"),
        (&b"{\"x\xe4\\ny\":1}"[..], "x\u{fffd}\ny"),
        (&b"{\"\\uD800\":1}"[..], "\u{fffd}"),
        (&b"{\"\\uD83D\\u0041\":1}"[..], "\u{fffd}A"),
        (&b"{\"\\uD83D\\uDE00\":1}"[..], "\u{1f600}"),
    ] {
        let index = JsonIndex::build(doc);
        let fields = index.root(doc).value().as_object().expect("object");
        let (kc, _, _) = fields.uncons_cursors().expect("first field");
        let kv = kc.value();
        let map: IndexMap<String, ()> = IndexMap::new();
        assert_eq!(
            resolve_display_key::<YqSemantics, _, _>(&kv, &map, &mut DisplayKeyGuard::default())
                .unwrap()
                .as_deref(),
            Some(want),
            "JsonIndex yq key for {doc:?}"
        );
    }

    // 2. Library YAML index with undecodable key raises in yq mode, keeps fallback in jq mode.
    let bad_yaml = b"\"a\\qb\": 1\n";
    let index = YamlIndex::build(bad_yaml).expect("library build");
    let root = index.root(bad_yaml).first_child().expect("doc");
    let fields = root.value().as_object().expect("mapping");
    let (kc, _, _) = fields.uncons_cursors().expect("first field");
    let kv = kc.value();
    let map: IndexMap<String, ()> = IndexMap::new();
    assert_eq!(
        resolve_display_key::<JqSemantics, _, _>(&kv, &map, &mut DisplayKeyGuard::default())
            .unwrap()
            .as_deref(),
        Some("")
    );
    let err = resolve_display_key::<YqSemantics, _, _>(&kv, &map, &mut DisplayKeyGuard::default())
        .expect_err("yq mode raises on undecodable YAML key");
    assert!(err.is_decode_failure(), "{err:?}");

    // 3. Complex YAML key (`? [1]`) is NOT a decode failure: stays `""` in yq mode.
    let complex_yaml = b"? [1]\n: 2\n";
    let index = YamlIndex::build(complex_yaml).expect("build");
    let root = index.root(complex_yaml).first_child().expect("doc");
    let fields = root.value().as_object().expect("mapping");
    let (kc, _, _) = fields.uncons_cursors().expect("first field");
    let kv = kc.value();
    let map: IndexMap<String, ()> = IndexMap::new();
    assert_eq!(
        resolve_display_key::<YqSemantics, _, _>(&kv, &map, &mut DisplayKeyGuard::default())
            .unwrap()
            .as_deref(),
        Some("")
    );

    // 4. JSON-sourced invalid-UTF-8 key (#4536) and lone-surrogate key (#3589) still decode to
    // U+FFFD in yq mode.
    for (doc, want) in [
        (&b"{\"x\xe4y\":1}"[..], "x\u{fffd}y"),
        (&b"{\"\\uD800\":1}"[..], "\u{fffd}"),
    ] {
        let index = YamlIndex::build_json_sourced(doc).expect("build_json_sourced");
        let root = index.root(doc).first_child().expect("doc");
        let fields = root.value().as_object().expect("mapping");
        let (kc, _, _) = fields.uncons_cursors().expect("first field");
        let kv = kc.value();
        let map: IndexMap<String, ()> = IndexMap::new();
        assert_eq!(
            resolve_display_key::<YqSemantics, _, _>(&kv, &map, &mut DisplayKeyGuard::default())
                .unwrap()
                .as_deref(),
            Some(want)
        );
    }
}

/// Step 5e of ADR-0034 (#6547): in yq mode, `DisplayKeyGuard` and `LazyKeyLedger` allow
/// multiple collection keys (and a collection key beside `""`) in one mapping, while jq mode
/// still rejects them and yq mode still rejects colliding non-string alias keys.
#[test]
fn display_key_guard_allows_collection_keys_in_yq_mode_only_6547() {
    fn check<S: crate::jq::EvalSemantics>(yaml: &str, expect_ok: bool) {
        let index = YamlIndex::build(yaml.as_bytes()).expect("valid yaml");
        let root = index.root(yaml.as_bytes()).first_child().expect("doc");
        let fields = root.value().as_object().expect("mapping");
        let (mut map, mut shared) = (IndexMap::<String, ()>::new(), IndexMap::new());
        let (mut g1, mut g2) = (DisplayKeyGuard::default(), DisplayKeyGuard::default());
        let mut ledger = LazyKeyLedger::default();
        let (mut errs, mut f, mut n) = ([None, None, None], fields.clone(), 0);
        while let Some((kc, vc, rest)) = f.uncons_cursors() {
            let kv = kc.value();
            if errs[0].is_none() {
                match resolve_display_key::<S, _, _>(&kv, &map, &mut g1) {
                    Ok(k) => {
                        map.insert(k.expect("key"), ());
                    }
                    Err(e) => errs[0] = Some(e.message),
                }
            }
            if errs[1].is_none() {
                match resolve_display_key_shared::<S, _, _>(&kv, &shared, &mut g2) {
                    Ok(k) => {
                        shared.insert(k.expect("key").into_string(), ());
                    }
                    Err(e) => errs[1] = Some(e.message),
                }
            }
            if errs[2].is_none() {
                errs[2] = checked_cursors_key_lazy::<S, _>(
                    &kv,
                    &kc,
                    None,
                    &vc,
                    &f,
                    || Some(fields.clone()),
                    n,
                    &mut ledger,
                )
                .err()
                .map(|e| e.message);
            }
            (f, n) = (rest, n + 1);
        }
        for err in errs {
            if expect_ok {
                assert_eq!(err, None, "{yaml:?}");
            } else {
                assert!(err.expect(yaml).contains("ambiguous"), "{yaml:?}");
            }
        }
    }
    for yaml in [
        "? [1, 2]\n: a\n? [3, 4]\n: b\n",
        "? {a: 1}\n: a\n? {b: 2}\n: b\n",
        "? [1, 2]\n: a\n\"\": b\n",
        "\"\": a\n? [1, 2]\n: b\n",
    ] {
        check::<YqSemantics>(yaml, true);
        check::<JqSemantics>(yaml, false);
    }
    for yaml in [
        "k: &k [1]\nj: &j [2]\n*k : a\n*j : b\n",
        "k: &k [1]\n*k : a\n? [2]\n: b\n",
        "k: &k [1]\n? [2]\n: b\n*k : a\n",
    ] {
        check::<YqSemantics>(yaml, false);
    }
}
