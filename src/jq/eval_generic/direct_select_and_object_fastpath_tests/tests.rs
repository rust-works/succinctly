use super::*;
use crate::jq::parse;
use crate::json::JsonIndex;

fn run_jq(doc: &str, filter: &str) -> Result<Vec<OwnedValue>, EvalError> {
    let bytes = doc.as_bytes();
    let index = JsonIndex::build(bytes);
    let root = index.root(bytes);
    let expr = parse(filter).expect("filter parses");
    let mut out = Vec::new();
    let mut err = None;
    let flow =
        eval_each_generic::<JqSemantics, _>(&expr, root.value(), false, Some(root), &mut |item| {
            match generic_item_into_owned::<_, JqSemantics>(item) {
                Ok(v) => {
                    out.push(v);
                    Demand::Continue
                }
                Err(Control::Error(e)) => {
                    err = Some(e);
                    Demand::Stop
                }
                Err(_) => Demand::Stop,
            }
        });
    if let Some(e) = err {
        return Err(e);
    }
    match flow {
        Flow::Escaped(Control::Error(e)) => Err(e),
        _ => Ok(out),
    }
}

#[test]
fn direct_field_select_and_compare_cover_all_types_and_edges() {
    let doc = r#"[
            {"id":1,"age":25,"score":42.5,"name":"alice","active":true,"meta":{"tag":"a"},"arr":[1],"obj":{"k":1},"nil":null},
            {"id":2,"age":60,"score":100.0,"name":"bob","active":false,"meta":null,"arr":null},
            {"id":3,"age":9007199254740993,"score":0.0,"name":"carol"},
            null
        ]"#;
    // Int/Float/String/Bool/Null/Container comparisons (both operand sides)
    assert_eq!(
        run_jq(doc, "[.[] | select(.age > 50) | .id]").unwrap(),
        vec![OwnedValue::array_from(vec![
            OwnedValue::Int(2),
            OwnedValue::Int(3),
        ])]
    );
    assert_eq!(
        run_jq(doc, "[.[] | select(50 < .age) | .id]").unwrap(),
        vec![OwnedValue::array_from(vec![
            OwnedValue::Int(2),
            OwnedValue::Int(3),
        ])]
    );
    assert_eq!(
        run_jq(doc, "[.[] | select(.score < 100 and .active) | .name]").unwrap(),
        vec![OwnedValue::array_from(vec![OwnedValue::String(
            "alice".into()
        )])]
    );
    assert_eq!(
        run_jq(
            doc,
            "[.[] | select(.score == 100.0 or .name == \"carol\") | .id]"
        )
        .unwrap(),
        vec![OwnedValue::array_from(vec![
            OwnedValue::Int(2),
            OwnedValue::Int(3),
        ])]
    );
    // Nested field chain `.meta.tag`, missing fields, and `null.field`
    assert_eq!(
        run_jq(doc, "[.[] | select(.meta.tag == \"a\") | .id]").unwrap(),
        vec![OwnedValue::array_from(vec![OwnedValue::Int(1)])]
    );
    assert_eq!(
        run_jq(doc, "[.[] | select(.meta.tag | not) | .id]").unwrap(),
        vec![OwnedValue::array_from(vec![
            OwnedValue::Int(2),
            OwnedValue::Int(3),
            OwnedValue::Null,
        ])]
    );
    // Cross-type ordering (`null < bool < number < string < array < object`)
    assert_eq!(
        run_jq(doc, "[.[] | select(.arr > \"z\") | .id]").unwrap(),
        vec![OwnedValue::array_from(vec![OwnedValue::Int(1)])]
    );
    assert_eq!(
        run_jq(doc, "[.[] | select(.obj > \"z\") | .id]").unwrap(),
        vec![OwnedValue::array_from(vec![OwnedValue::Int(1)])]
    );
    assert_eq!(
        run_jq(doc, "[.[] | select(.nil == null) | .id]").unwrap(),
        vec![OwnedValue::array_from(vec![
            OwnedValue::Int(1),
            OwnedValue::Int(2),
            OwnedValue::Int(3),
            OwnedValue::Null,
        ])]
    );
    // Beyond-2^53 exact integer comparison
    assert_eq!(
        run_jq(doc, "[.[] | select(.age == 9007199254740993) | .id]").unwrap(),
        vec![OwnedValue::array_from(vec![OwnedValue::Int(3)])]
    );
    // Short-circuit `and` avoids indexing into non-object on RHS
    assert_eq!(
        run_jq(r#"[{"a":false,"b":1}]"#, "[.[] | select(.a and .b.c)]").unwrap(),
        vec![OwnedValue::array_from(vec![])]
    );
    // Non-object field read still raises error
    assert!(run_jq("[1]", ".[] | select(.a == 1)").is_err());
}

#[test]
fn owned_tojson_fromjson_join_and_single_object_fastpaths() {
    let doc = r#"{"users":[{"id":1,"name":"a\"b","score":10.5},{"id":2,"name":"c","score":20.0}]}"#;
    // Single-object streaming fast path (`{id: .id, name: .name, score: (.score + 0.5)}`)
    let built = run_jq(
        doc,
        ".users[] | {id: .id, name: .name, score: (.score + 0.5)}",
    )
    .unwrap();
    assert_eq!(built.len(), 2);
    // Owned `tojson` on string, `fromjson` on string, and `join` on array
    assert_eq!(
        run_jq(doc, ".users[0].name | tojson | fromjson").unwrap(),
        vec![OwnedValue::String("a\"b".into())]
    );
    assert_eq!(
        run_jq(doc, "[.users[].name] | join(\", \")").unwrap(),
        vec![OwnedValue::String("a\"b, c".into())]
    );
    // Eager `build_object_entries_generic` literal-key fast path inside array construction
    let arr = run_jq(doc, "[.users[] | {id: .id, doubled: (.score * 2)}]").unwrap();
    assert_eq!(arr.len(), 1);
}

#[cfg(feature = "std")]
#[test]
fn yq_tracked_var_restores_origin_and_rootness_across_detached_stage_7180() {
    let json = br#"{"a":1}"#;
    let index = JsonIndex::build(json);
    let root = index.root(json);
    let origin = NodeOrigin {
        file: 2,
        document: Some(4),
        document_fallback: Some(4),
        json_sourced: false,
        detached: false,
        synthetic: false,
    };
    let eval_yq_one = |filter: &str| {
        let expr =
            crate::jq::parse_with_mode_and_extensions(filter, crate::jq::ParserMode::Yq, false)
                .expect("parse yq");
        let res = with_node_origin(origin, || {
            eval_with_cursor_using::<YqSemantics, _>(&expr, root)
        });
        let mut out = Vec::new();
        let control = push_generic_owned_values::<_, YqSemantics>(res, &mut out);
        assert!(control.is_none(), "unexpected control for `{filter}`");
        assert_eq!(
            out.len(),
            1,
            "expected 1 output for `{filter}`, got {out:?}"
        );
        out.remove(0)
    };
    // `.a` is non-root in file 2, doc 4: survives `5 | $x` and `length` (`ReplaceAtParent`).
    assert_eq!(eval_yq_one(".a as $x | 5 | $x | fi"), OwnedValue::Int(2));
    assert_eq!(eval_yq_one(".a as $x | 5 | $x | di"), OwnedValue::Int(4));
    assert_eq!(
        eval_yq_one(".a as $x | 5 | $x | length | fi"),
        OwnedValue::Int(2)
    );
    // `.` is at root in file 2: survives `5 | $x | fi`, but `length` detaches it to 0.
    assert_eq!(eval_yq_one(". as $x | 5 | $x | fi"), OwnedValue::Int(2));
    assert_eq!(
        eval_yq_one(". as $x | 5 | $x | length | fi"),
        OwnedValue::Int(0)
    );
    // `5` is detached: `$x | fi` is 0.
    assert_eq!(eval_yq_one("5 as $x | $x | fi"), OwnedValue::Int(0));
}

#[test]
fn yaml_cursor_add_and_interpolation_preserve_plain_scalar_types() {
    let run_yaml = |yaml: &str, expr: &str| -> Result<Vec<OwnedValue>, EvalError> {
        let idx = crate::yaml::YamlIndex::build(yaml.as_bytes()).unwrap();
        let doc = idx.root(yaml.as_bytes()).first_child().unwrap();
        let parsed = crate::jq::parse(expr).unwrap();
        let mut out = Vec::new();
        let mut err = None;
        let flow = eval_each_generic::<JqSemantics, _>(
            &parsed,
            doc.value(),
            false,
            Some(doc),
            &mut |item| match generic_item_into_owned::<_, JqSemantics>(item) {
                Ok(v) => {
                    out.push(v);
                    Demand::Continue
                }
                Err(Control::Error(e)) => {
                    err = Some(e);
                    Demand::Stop
                }
                Err(_) => Demand::Stop,
            },
        );
        if let Some(e) = err {
            return Err(e);
        }
        if let Flow::Escaped(Control::Error(e)) = flow {
            return Err(e);
        }
        // Also verify the collecting entry point agrees.
        let doc2 = idx.root(yaml.as_bytes()).first_child().unwrap();
        match eval_with_cursor(&parsed, doc2) {
            GenericResult::Owned(v) => assert_eq!(out, vec![v]),
            GenericResult::Error(e) => return Err(e),
            other => panic!("unexpected collecting result: {other:?}"),
        }
        Ok(out)
    };
    // `["a", null] | add` must yield `"a"` (null is additive identity), NOT `"anull"`.
    assert_eq!(
        run_yaml("- a\n- null\n", "add").unwrap(),
        vec![OwnedValue::String("a".into())]
    );
    assert_eq!(
        run_yaml("- a\n- ~\n", "add").unwrap(),
        vec![OwnedValue::String("a".into())]
    );
    // `["a", 1] | add` and `["a", true] | add` must raise a type error, NOT `"a1"`/`"atrue"`.
    assert!(run_yaml("- a\n- 1\n", "add").is_err());
    assert!(run_yaml("- a\n- true\n", "add").is_err());
    // String interpolation over YAML plain scalars must resolve `~`, `True`, `0x10`
    // rather than echoing raw YAML spelling via `YamlValue::as_str()`.
    assert_eq!(
        run_yaml("a: ~\nb: True\nc: 0x10\n", r#""\(.a)-\(.b)-\(.c)""#).unwrap(),
        vec![OwnedValue::String("null-true-16".into())]
    );
}

/// #6547 (ADR-0034): every walk that copies a yq document's mapping notes the same keys, each
/// repeated key's entries apart, and the reindex bridge carries the notes.
#[test]
fn copying_a_mapping_notes_its_keys_and_the_bridge_carries_them_6547() {
    use crate::yaml::YamlIndex;

    let yaml = b"x: &k 5\nm:\n  \"200\": a\n  200: b\n  !!str 7: c\n  !t 8: d\n  !t name: e\n  \
            ~: f\n  \"~\": g\n  true: h\n  *k : i\n  type: j\n  \"<<\": k\n  200: l\n";
    let index = YamlIndex::build_yq(yaml).unwrap();
    let top = index.root(yaml).first_child().expect("document root");
    let cursor = top.value().as_object().unwrap().find_cursor("m").unwrap();
    let check = |route: &str, copied: &OwnedValue| {
        let OwnedValue::Object(map) = copied else {
            panic!("{route}: expected an object, got {copied:?}");
        };
        let tagged = KeyNote::Tagged("!t".into());
        let expected = [
            ("200", Some(&KeyNote::Str)),
            ("200", Some(&KeyNote::Plain)),
            ("7", Some(&KeyNote::Str)),
            ("8", Some(&tagged)),
            ("name", Some(&tagged)),
            ("~", Some(&KeyNote::Plain)),
            ("~", Some(&KeyNote::Str)),
            ("true", Some(&KeyNote::Plain)),
            ("5", Some(&KeyNote::Alias)),
            ("type", None),
            ("<<", Some(&KeyNote::Str)),
            ("200", Some(&KeyNote::Plain)),
        ];
        let keys = map.occurrences().map(|(key, _)| key);
        let noted: Vec<_> = keys.zip(map.occurrence_notes()).collect();
        assert_eq!(noted, expected, "{route}");
    };
    let copied = to_owned_cursor::<YqSemantics, _>(&cursor).unwrap();
    check("cursor walk", &copied);
    check(
        "value walk",
        &to_owned::<YqSemantics, _>(&cursor.value()).unwrap(),
    );
    check(
        "checked value walk",
        &to_owned_checked::<YqSemantics, _>(&cursor.value()).unwrap(),
    );

    let doc = copied.reindexed::<YqSemantics>().unwrap();
    let root = doc.root();
    check(
        "bridge, cursor walk",
        &to_owned_cursor::<YqSemantics, _>(&root).unwrap(),
    );
    check(
        "bridge, value walk",
        &to_owned::<YqSemantics, _>(&root.value()).unwrap(),
    );
    check(
        "bridge, StandardJson walk",
        &owned_from_standard_json::<YqSemantics, _>(&root.value()).unwrap(),
    );
    check(
        "bridge, eval.rs walk",
        &crate::jq::eval::to_owned::<YqSemantics, _>(&root.value()).unwrap(),
    );
    check(
        "bridge, lossy walk",
        &crate::jq::eval::to_owned_lossy::<YqSemantics, _>(&root.value()),
    );
    // The notes are yq's alone, whatever document they are asked of.
    let jq = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(matches!(&jq, OwnedValue::Object(map) if map.key_notes().is_none()));
}

/// #6547: a key is noted only when its text is not enough. A JSON document's keys are strings,
/// and a bridge key that lost its note stays without one.
#[test]
fn a_key_is_noted_only_when_its_text_is_not_enough_6547() {
    use crate::json::JsonIndex;

    let notes = |value: &OwnedValue| match value {
        OwnedValue::Object(map) => map.key_notes().cloned(),
        other => panic!("expected an object, got {other:?}"),
    };
    let text = br#"{"name":1,"type":2,"off":3,"1st":4}"#;
    let index = JsonIndex::build(text);
    let plain = to_owned_cursor::<YqSemantics, _>(&index.root(text)).unwrap();
    assert_eq!(notes(&plain), None);

    let text = br#"{"200":1}"#;
    let index = JsonIndex::build(text);
    let root = index.root(text);
    let held = notes(&to_owned_cursor::<YqSemantics, _>(&root).unwrap()).unwrap();
    assert_eq!(held.live("200"), Some(&KeyNote::Str));
    let jq = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert_eq!(notes(&jq), None);

    let doc = jq.reindexed::<YqSemantics>().unwrap();
    let back = to_owned_cursor::<YqSemantics, _>(&doc.root()).unwrap();
    assert_eq!(notes(&back), None, "a lost note is not a string's");
}

/// #6547: a key whose text is a word has a note where a tag or an alias makes it more than that
/// word, over the document and over the bridge, beside words that have none.
#[test]
fn a_word_key_with_a_tag_or_an_alias_keeps_its_note_6547() {
    use crate::yaml::YamlIndex;
    type Noted = Vec<(&'static str, Option<KeyNote>)>;
    let notes_of = |value: &OwnedValue| -> Vec<(String, Option<KeyNote>)> {
        let OwnedValue::Object(map) = value else {
            panic!("expected an object, got {value:?}");
        };
        map.iter()
            .map(|(key, _)| (key.to_owned(), map.key_note(key).cloned()))
            .collect()
    };
    let tagged = Some(KeyNote::Tagged("!t".into()));
    let cases: [(&[u8], Noted); 4] = [
        (b"a: 1\nname: 2\n", vec![("a", None), ("name", None)]),
        (
            b"a: 1\n!t b: 2\n!!str c: 3\nname: 4\n",
            vec![("a", None), ("b", tagged), ("c", None), ("name", None)],
        ),
        (
            b"a: &k w\n*k : 1\nname: 2\n",
            vec![("a", None), ("w", Some(KeyNote::Alias)), ("name", None)],
        ),
        (
            b"a: 1\n1: 2\nname: 3\n\"2\": 4\nb: 5\n",
            vec![
                ("a", None),
                ("1", Some(KeyNote::Plain)),
                ("name", None),
                ("2", Some(KeyNote::Str)),
                ("b", None),
            ],
        ),
    ];
    for (yaml, want) in cases {
        let want: Vec<_> = want
            .into_iter()
            .map(|(key, note)| (key.to_owned(), note))
            .collect();
        let index = YamlIndex::build_yq(yaml).unwrap();
        let top = index.root(yaml).first_child().expect("document root");
        let copy = to_owned_cursor::<YqSemantics, _>(&top).unwrap();
        assert_eq!(notes_of(&copy), want);
        let doc = copy.reindexed::<YqSemantics>().unwrap();
        let back = to_owned_cursor::<YqSemantics, _>(&doc.root()).unwrap();
        assert_eq!(notes_of(&back), want, "over the bridge");
    }
}

/// #6547: which strings a filter is sure of. A computed one may be the key that `to_entries`
/// gave as a string, and a path step may be the key of another type that has the same step.
#[test]
fn a_string_that_may_be_a_typed_key_is_noted_as_one_6547() {
    use KeyNote::{Str, Text};
    for (key, computed, path) in [
        ("name", None, None),
        ("1", Some(Str), Some(Str)),
        ("-3", Some(Str), Some(Str)),
        ("<<", Some(Str), Some(Str)),
        ("1.5", Some(Str), Some(Text)),
        ("0x1", Some(Str), Some(Text)),
        ("true", Some(Text), Some(Text)),
        ("~", Some(Text), Some(Text)),
        ("2020-01-01", Some(Text), Some(Text)),
    ] {
        assert_eq!(computed_key_note(key), computed, "computed {key}");
        assert_eq!(path_key_note(key), path, "path {key}");
    }
}

/// #6547: the shortcuts of `key_text_may_mislead` never differ from the resolver they spare:
/// over every text of up to two ASCII characters, and every keyword in every case, whole, with
/// one character replaced, left out or added.
#[test]
fn key_text_may_mislead_agrees_with_the_resolver_6547() {
    let check = |key: &str| {
        let typed = crate::yaml::go_yaml_resolved_tag(key) != "!!str";
        assert_eq!(key_text_may_mislead(key), typed, "{key:?}");
        typed
    };
    let ascii = || (0..128u8).map(char::from);
    check("");
    for a in ascii() {
        check(&a.to_string());
        for b in ascii() {
            check(&[a, b].iter().collect::<String>());
        }
    }
    let mut typed = 0;
    for word in [
        "null",
        "true",
        "false",
        "yes",
        "no",
        "on",
        "off",
        "~",
        "<<",
        ".nan",
        ".inf",
        "+.inf",
        "-.inf",
        "name",
        "type",
        "0x1f",
        "1.5e3",
        "1_000",
        "007",
        "2024-01-02",
    ] {
        for cases in 0..1u32 << word.len() {
            let key: Vec<char> = word
                .chars()
                .enumerate()
                .map(|(at, c)| {
                    if cases >> at & 1 == 1 {
                        c.to_ascii_uppercase()
                    } else {
                        c
                    }
                })
                .collect();
            typed += usize::from(check(&key.iter().collect::<String>()));
            // The near misses of each case that the keywords are written in, and of one more.
            if ![0, 1, 2, (1 << word.len()) - 1].contains(&cases) {
                continue;
            }
            for at in 0..=key.len() {
                let (head, tail) = key.split_at(at);
                for c in ascii() {
                    check(&head.iter().chain([&c]).chain(tail).collect::<String>());
                    if let [_, rest @ ..] = tail {
                        check(&head.iter().chain([&c]).chain(rest).collect::<String>());
                    }
                }
                if let [_, rest @ ..] = tail {
                    check(&head.iter().chain(rest).collect::<String>());
                }
            }
        }
    }
    assert!(
        typed >= 9,
        "{typed}: the keywords themselves are among the texts"
    );
    for key in [
        "123456789012345678",
        "1234567890123456789",
        "99999999999999999999",
        "é",
        "né",
    ] {
        check(key);
    }
}

/// #6547: the keys of a mapping without notes stay without one over the bridge where they lie
/// between the keys of noted mappings, and the other way round.
#[test]
fn a_key_between_noted_mappings_gets_no_note_over_the_bridge_6547() {
    let object = |members: Vec<(&str, OwnedValue)>, note: Option<&KeyNote>| {
        let mut map = crate::jq::ObjectMap::new();
        for (key, value) in members {
            map.insert(key.into(), value);
            map.set_key_note(key, note.cloned());
        }
        OwnedValue::Object(map)
    };
    fn all_notes(value: &OwnedValue, out: &mut Vec<(String, Option<KeyNote>)>) {
        if let OwnedValue::Object(map) = value {
            for (key, value) in map {
                out.push((key.to_owned(), map.key_note(key).cloned()));
                all_notes(value, out);
            }
        }
    }
    let notes = [None, Some(&KeyNote::Plain), Some(&KeyNote::Str)];
    for outer in notes {
        for inner in notes {
            let of = |key| object(vec![(key, OwnedValue::Null)], inner);
            let value = object(vec![("1", of("7")), ("2", of("8")), ("3", of("9"))], outer);
            let doc = value.reindexed::<YqSemantics>().unwrap();
            let back = to_owned_cursor::<YqSemantics, _>(&doc.root()).unwrap();
            let (mut want, mut got) = (Vec::new(), Vec::new());
            all_notes(&value, &mut want);
            all_notes(&back, &mut got);
            assert_eq!(got, want, "{outer:?} over {inner:?}");
            assert_eq!(got.len(), 6);
        }
    }
}

/// #6547 (ADR-0034): the stages that rebuild a mapping from its members note the same keys the
/// document has, over the document and over a copy of it alike.
#[test]
fn rebuilding_a_mapping_keeps_its_key_notes_6547() {
    use crate::jq::{parse_with_mode, ParserMode};
    use crate::yaml::YamlIndex;

    let yaml = b"z: 1\n200: 2\n\"200\": 3\n\"7\": 4\n!t 8: 5\ntrue: 6\n";
    let index = YamlIndex::build_yq(yaml).unwrap();
    let top = index.root(yaml).first_child().expect("document root");
    let tagged = KeyNote::Tagged("!t".into());
    let (str, plain) = (Some(&KeyNote::Str), Some(&KeyNote::Plain));
    let two_hundreds = [("200", plain), ("200", str)];
    let tail = [("7", str), ("8", Some(&tagged)), ("true", plain)];
    let whole = [&[("z", None)][..], &two_hundreds, &tail].concat();
    let sorted = [&two_hundreds[..], &tail, &[("z", None)]].concat();
    let check = |filter: &str, value: &OwnedValue, expected: &[(&str, Option<&KeyNote>)]| {
        let OwnedValue::Object(map) = value else {
            panic!("{filter}: expected an object, got {value:?}");
        };
        // One note per entry, or none at all for a mapping without notes.
        let notes = map.occurrence_notes();
        let noted: Vec<_> = map
            .occurrences()
            .enumerate()
            .map(|(at, (key, _))| (key, notes.get(at).copied().flatten()))
            .collect();
        assert_eq!(noted, expected, "{filter}");
    };
    let copy = to_owned_cursor::<YqSemantics, _>(&top).unwrap();
    let bridge = copy.reindexed::<YqSemantics>().unwrap();
    for (filter, expected) in [
        ("map_values(.)", &whole[..]),
        ("map_values(. + 1)", &whole[..]),
        ("sort_keys(.)", &sorted[..]),
        (r#"omit(["z"])"#, &sorted[..5]),
        (r#"pick(["7"])"#, &tail[..1]),
    ] {
        let expr = parse_with_mode(filter, ParserMode::Yq).unwrap();
        let one =
            |result: Result<Option<OwnedValue>, EvalError>| result.unwrap().expect("one result");
        let document = eval_with_cursor_using::<YqSemantics, _>(&expr, top);
        let document = one(document.into_owned::<YqSemantics>());
        check(filter, &document, expected);
        let copied = eval_with_cursor_using::<YqSemantics, _>(&expr, bridge.root());
        let copied = one(copied.into_owned::<YqSemantics>());
        check(&format!("{filter} over a copy"), &copied, expected);
    }

    // A construction's keys are what the filter wrote or computed, the last one of a repeat.
    let made = |filter: &str| {
        let expr = parse_with_mode(filter, ParserMode::Yq).unwrap();
        let result = eval_with_cursor_using::<YqSemantics, _>(&expr, top);
        result.into_owned::<YqSemantics>().unwrap().expect("one")
    };
    for (filter, expected) in [
        (r#"{"1": 0, "a": 0}"#, &[("1", str), ("a", None)][..]),
        (
            r#"{(1): 0, "a": 0, (true): 0}"#,
            &[("1", plain), ("a", None), ("true", plain)],
        ),
        (r#"{(1): 0, "1": 0}"#, &[("1", str)]),
        (r#"{"1": 0, (1): 0}"#, &[("1", plain)]),
        (r#"{"a": .z, (.z): .z}"#, &[("a", None), ("1", plain)]),
        // `+` keeps both operands' keys. `*` takes the right one's type, `*n` the left's.
        (
            r#"{"a": 0} + {(1): 0, "2": 0}"#,
            &[("a", None), ("1", plain), ("2", str)],
        ),
        ("{(1): 0} + {(1): 1}", &[("1", plain)]),
        (r#"{(1): 0} * {"1": 1}"#, &[("1", str)]),
        (r#"{"1": 0} * {(1): 1}"#, &[("1", plain)]),
        (r#"{(1): null} *n {"1": 1}"#, &[("1", plain)]),
        (r#"{"a": 0} *? {(1): 1}"#, &[("a", None)]),
        (r#"{"a": {(1): {}}} * {"a": {"1": {}}} | .a"#, &[("1", str)]),
        // A custom tag stays unless `c` clobbers it.
        (r#". * {"8": 0}"#, &whole),
        (
            r#". *c {"8": 0}"#,
            &[&whole[..4], &[("8", str), ("true", plain)]].concat(),
        ),
        // The left side repeats a key, so `+` writes entry by entry.
        (
            r#". + {(9): 0, "b": 0}"#,
            &[&whole[..], &[("9", plain), ("b", None)]].concat(),
        ),
    ] {
        check(filter, &made(filter), expected);
    }

    // A path write makes a string of a field step and the index's own type of an index step. A
    // key that is there already stays what it is.
    // `setpath` makes strings only. A rename makes the key of the value it is given, and leaves
    // the other keys alone.
    let key_writes = [
        (
            r#"{"a": {}} | setpath(["a", "1"]; 5) | .a"#,
            &[("1", str)][..],
        ),
        (r#"{"a": {}} | setpath(["a", 1]; 5) | .a"#, &[("1", str)]),
        (r#"{} | setpath(["a", "true"]; 5) | .a"#, &[("true", str)]),
        (
            r#"{"a": {(1): 0}} | setpath(["a", "1"]; 5) | .a"#,
            &[("1", plain)],
        ),
        (
            r#"{"a": {(1): 0}} | (.a[] | key) = "5" | .a"#,
            &[("5", str)],
        ),
        (
            r#"{"a": {"1": 0}} | (.a[] | key) = 5 | .a"#,
            &[("5", plain)],
        ),
        (
            r#"{"a": {(1): 0}} | (.a[] | key) = "1" | .a"#,
            &[("1", str)],
        ),
        (
            r#"{"a": {"1": 0}} | (.a[] | key) = 1 | .a"#,
            &[("1", plain)],
        ),
        (
            r#"{"a": {"1": 0, "x": 0}} | (.a.x | key) = "y" | .a"#,
            &[("1", str), ("y", None)],
        ),
    ];
    let path_writes = [
        (r#"{"a": {}} | .a["1"] = 5 | .a"#, &[("1", str)][..]),
        (r#"{"a": {}} | .a["1"] |= 5 | .a"#, &[("1", str)]),
        (r#"{"a": {}} | .a["1"] += 5 | .a"#, &[("1", str)]),
        (r#"{"a": {}} | .a[1] = 5 | .a"#, &[("1", plain)]),
        (r#"{"a": {}} | .a[1] |= 5 | .a"#, &[("1", plain)]),
        (r#"{"a": {}} | .a[1] += 5 | .a"#, &[("1", plain)]),
        (r#"{"a": {}, "n": 1} | .a[.n] = 5 | .a"#, &[("1", plain)]),
        (r#"{"a": {}, "n": "1"} | .a[.n] = 5 | .a"#, &[("1", str)]),
        (r#"{"a": {}} | .a["x"] = 5 | .a"#, &[("x", None)]),
        (r#"{"a": {(1): 0}} | .a["1"] = 5 | .a"#, &[("1", plain)]),
        (r#"{"a": {"1": 0}} | .a[1] = 5 | .a"#, &[("1", str)]),
        // Every level of the path that the write creates.
        (r#"{} | .a["1"].["2"] = 5 | .a"#, &[("1", str)]),
        (r#"{} | .a["1"].["2"] = 5 | .a["1"]"#, &[("2", str)]),
        (r#"{"a": {}} | .a[1].["2"] = 5 | .a"#, &[("1", plain)]),
        (r#"{"a": {}} | .a[1].["2"] = 5 | .a[1]"#, &[("2", str)]),
        (r#"{"a": [{}]} | .a[0][3] = 5 | .a[0]"#, &[("3", plain)]),
        (r#"{"a": [{}]} | .a[]["3"] = 5 | .a[0]"#, &[("3", str)]),
        (
            r#"{"a": {}} | (.a[1], .a["2"]) = 5 | .a"#,
            &[("1", plain), ("2", str)],
        ),
    ];
    for (filter, expected) in path_writes.into_iter().chain(key_writes) {
        check(filter, &made(filter), expected);
    }

    // `from_entries` makes each key of the value it is given.
    let entry = |key: OwnedValue| OwnedValue::entry(key, OwnedValue::Null);
    let made = || {
        let keys = [OwnedValue::Int(1), OwnedValue::Null, OwnedValue::Bool(true)];
        let strings = ["2", "a"].map(|key| OwnedValue::String(key.into()));
        keys.into_iter().chain(strings).map(entry)
    };
    let object = crate::jq::eval::entries_to_object::<YqSemantics, _>(made()).unwrap();
    let expected = [
        ("1", plain),
        ("null", plain),
        ("true", plain),
        ("2", str),
        ("a", None),
    ];
    check("from_entries", &OwnedValue::Object(object), &expected);
    let strings = made().skip(3);
    let object = crate::jq::eval::entries_to_object::<JqSemantics, _>(strings).unwrap();
    assert!(object.key_notes().is_none());
}

/// #8766: `copied_merge` survives a `ReindexedDoc` crossing (`(.a[0] | .z = 9) | select(.z == 9)`)
/// under both `std` and `no_std`, and any non-identity write to `"<<"` (even with an equal
/// literal value) clears it.
#[test]
fn copied_merge_survives_reindexed_doc_without_std_and_clears_on_equal_write_8766() {
    use crate::jq::{parse_with_mode, ParserMode};
    use crate::yaml::YamlIndex;

    let yaml =
        b"base: &base {p: 1, q: 2}\nmid: &mid\n  <<: *base\n  r: 3\na:\n  - <<: *mid\n    z: 3\n";
    let index = YamlIndex::build_yq(yaml).unwrap();
    let top = index.root(yaml).first_child().expect("document root");

    // Post-write stage crossing `ReindexedDoc` keeps `copied_merge` without `std` TLS.
    let expr = parse_with_mode("(.a[0] | .z = 9) | select(.z == 9)", ParserMode::Yq).unwrap();
    let mut owned = eval_with_cursor_using::<YqSemantics, _>(&expr, top)
        .into_owned::<YqSemantics>()
        .unwrap()
        .expect("one result");
    assert!(
        owned.has_any_copied_merge(),
        "copied_merge must survive ReindexedDoc round-trip: {owned:?}"
    );
    owned.splice_copied_merges();
    assert!(!owned.has_any_copied_merge());
    match &owned {
        OwnedValue::Object(map) => {
            assert!(
                !map.contains_key("<<"),
                "spliced map still has `<<`: {map:?}"
            );
            assert_eq!(map.get("p"), Some(&OwnedValue::Int(1)));
            assert_eq!(map.get("q"), Some(&OwnedValue::Int(2)));
            assert_eq!(map.get("r"), Some(&OwnedValue::Int(3)));
            assert_eq!(map.get("z"), Some(&OwnedValue::Int(9)));
        }
        other => panic!("expected object, got {other:?}"),
    }

    // Direct `ReindexedDoc::reindexed::<YqSemantics>` round-trip also preserves `copied_merge`.
    let expr_nav = parse_with_mode(".a[0] | .z = 9", ParserMode::Yq).unwrap();
    let written = eval_with_cursor_using::<YqSemantics, _>(&expr_nav, top)
        .into_owned::<YqSemantics>()
        .unwrap()
        .expect("one result");
    assert!(written.has_any_copied_merge());
    let doc = written.reindexed::<YqSemantics>().unwrap();
    let round_tripped = to_owned_cursor::<YqSemantics, _>(&doc.root()).unwrap();
    assert!(
        round_tripped.has_any_copied_merge(),
        "ReindexedDoc cursor must preserve copied_merge under no_std"
    );

    // Any non-identity write to `"<<"` clears `copied_merge` even when the written literal
    // equals the existing `{"p": 1, "q": 2}` value.
    for filter in [
        r#".a[0] | .["<<"] |= {"p": 1, "q": 2}"#,
        r#".a[0] | .["<<"] = {"p": 1, "q": 2}"#,
        r#".a[0] | (.["<<"] | .) |= {"p": 1, "q": 2}"#,
        r#".a[0] | .["<<"] += {}"#,
        r#".a[0] | map_values({"p": 1, "q": 2})"#,
        r#".a[0] | .[] |= {"p": 1, "q": 2}"#,
    ] {
        let expr = parse_with_mode(filter, ParserMode::Yq).unwrap();
        let val = eval_with_cursor_using::<YqSemantics, _>(&expr, top)
            .into_owned::<YqSemantics>()
            .unwrap()
            .expect("one result");
        assert!(
            !val.has_any_copied_merge(),
            "{filter} must clear copied_merge even for an equal literal: {val:?}"
        );
    }

    // Pure identity updates preserve `copied_merge`.
    for filter in [
        r#".a[0] | .["<<"] |= ."#,
        ".a[0] | .[] |= .",
        ".a[0] | map_values(.)",
    ] {
        let expr = parse_with_mode(filter, ParserMode::Yq).unwrap();
        let val = eval_with_cursor_using::<YqSemantics, _>(&expr, top)
            .into_owned::<YqSemantics>()
            .unwrap()
            .expect("one result");
        assert!(
            val.has_any_copied_merge(),
            "{filter} must preserve copied_merge: {val:?}"
        );
    }
}

/// #6547 (ADR-0034): `collection_key_value` and `YqMatchNode::of_owned` round-trip alias and
/// merge entries inside a collection key.
#[test]
fn collection_key_value_alias_and_merge_round_trip_6547() {
    use crate::jq::{YqMatchNode, YqScalarNode};

    let merge = YqMatchNode::Scalar(YqScalarNode::of_document("<<", None, true).into_owned());
    let null = YqMatchNode::Scalar(YqScalarNode::of_document("null", None, true).into_owned());
    let node = YqMatchNode::Map(vec![
        (YqMatchNode::Alias, YqMatchNode::Alias),
        (merge.clone(), YqMatchNode::Seq(vec![YqMatchNode::Alias])),
    ]);
    let owned = collection_key_value(&node);
    assert_eq!(
        YqMatchNode::of_owned(&owned).map(YqMatchNode::into_owned),
        Some(YqMatchNode::Map(vec![
            (YqMatchNode::Alias, null.clone()),
            (merge, YqMatchNode::Seq(vec![null])),
        ]))
    );
}
