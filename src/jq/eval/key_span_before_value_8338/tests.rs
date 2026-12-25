use super::*;

#[test]
fn key_span_before_value_edge_cases_8338() {
    // Basic compact first & later keys.
    let compact = br#"{"a":1,"beta":2}"#;
    assert_eq!(key_span_before_value(compact, 5, true), Some(&b"a"[..]));
    assert_eq!(
        key_span_before_value(compact, 14, false),
        Some(&b"beta"[..])
    );
    // Wrong `is_first` delimiter is rejected.
    assert_eq!(key_span_before_value(compact, 5, false), None);
    assert_eq!(key_span_before_value(compact, 14, true), None);

    // JSON whitespace (` `, `\t`, `\r`, `\n`) around `{`, `,`, `:`, and value.
    let spaced = b"{ \t\r\n \"ka\" \t : \r\n 1 , \n\t \"kb\" : \t 2 }";
    let v1 = spaced.iter().position(|&b| b == b'1').unwrap();
    let v2 = spaced.iter().position(|&b| b == b'2').unwrap();
    assert_eq!(key_span_before_value(spaced, v1, true), Some(&b"ka"[..]));
    assert_eq!(key_span_before_value(spaced, v2, false), Some(&b"kb"[..]));

    // Empty keys (first and later).
    let empty = br#"{"":1,"":2}"#;
    assert_eq!(key_span_before_value(empty, 4, true), Some(&b""[..]));
    assert_eq!(key_span_before_value(empty, 9, false), Some(&b""[..]));

    // Colons, commas, braces, and brackets inside an escape-free ASCII key.
    let punct = br#"{"a:b,c{d}e":1,"x:y":2}"#;
    let p1 = punct.iter().position(|&b| b == b'1').unwrap();
    let p2 = punct.iter().position(|&b| b == b'2').unwrap();
    assert_eq!(
        key_span_before_value(punct, p1, true),
        Some(&b"a:b,c{d}e"[..])
    );
    assert_eq!(key_span_before_value(punct, p2, false), Some(&b"x:y"[..]));

    // Escaped quotes, even/odd trailing backslashes, other escapes, and non-ASCII all decline.
    for doc in [
        r#"{"a\"b":1}"#,
        r#"{"a\\\"b":1}"#,
        r#"{"a\\":1}"#,
        r#"{"a\\b":1}"#,
        r#"{"\u0061":1}"#,
        r#"{"\"":1}"#,
        "{\"é\":1}",
        "{\"日本語\":1}",
    ] {
        let bytes = doc.as_bytes();
        let v = bytes.iter().position(|&b| b == b'1').unwrap();
        assert_eq!(
            key_span_before_value(bytes, v, true),
            None,
            "expected fallback for {doc}"
        );
    }

    // Out-of-bounds, zero offset, missing colon/quote/opening quote, and malformed prefixes.
    assert_eq!(key_span_before_value(b"", 0, true), None);
    assert_eq!(key_span_before_value(b"{}", 99, true), None);
    assert_eq!(key_span_before_value(br#"{"a" 1}"#, 5, true), None);
    assert_eq!(key_span_before_value(b"{123:1}", 5, true), None);
    assert_eq!(key_span_before_value(b"{:1}", 2, true), None);
    assert_eq!(key_span_before_value(br#"a":1"#, 3, true), None);
    assert_eq!(key_span_before_value(br#"":1"#, 2, true), None);
    assert_eq!(key_span_before_value(br#""a":1"#, 4, true), None);
    assert_eq!(key_span_before_value(br#"{,"a":1}"#, 6, true), None);
    assert_eq!(
        key_span_before_value(br#"{"a":1 : "b":2}"#, 13, false),
        None
    );
    assert_eq!(key_span_before_value(br#"{"a":1 "b":2}"#, 11, false), None);
    assert_eq!(
        key_span_before_value(br#"{"a":1, "a" "b":2}"#, 16, false),
        None
    );
    assert_eq!(
        key_span_before_value(br#"{"a":1, foo"b":2}"#, 15, false),
        None
    );
}

#[test]
fn key_span_and_object_values_agree_with_reference_8338() {
    let docs = [
        "{}",
        r#"{"a":1}"#,
        r#"{"a":1,"b":2}"#,
        r#"{"a":1,"a":2}"#,
        r#"{"":1,"":2}"#,
        r#"{"":1,"a":2}"#,
        r#"{"a\"b":1,"b":2}"#,
        r#"{"a\"b":1,"a\"b":2}"#,
        r#"{"a\\":1,"a\\":2}"#,
        r#"{"a\\\"b":1,"a\\\"b":2}"#,
        r#"{"a":1,"\u0061":2}"#,
        r#"{"a":1,"\u0062":2}"#,
        "{\"a\":1,\"é\":2}",
        "{\"é\":1,\"\\u00e9\":2}",
        "{ \"a\" \t : \r\n {\"x\":1,\"y\":2} , \"b\" : [3,4] }",
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15}"#,
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16}"#,
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k0":99}"#,
    ];
    for doc in docs {
        let bytes = doc.as_bytes();
        let index = crate::json::JsonIndex::build(bytes);
        let StandardJson::Object(fields) = index.root(bytes).value() else {
            panic!("expected object: {doc}");
        };
        // Whenever `key_span_before_value` returns `Some(span)`, it must match `field.key()`.
        let mut walk = fields;
        let mut idx = 0usize;
        while let Some((field, rest)) = walk.uncons() {
            if let Some(val_pos) = field.value_cursor().text_position() {
                if let Some(span) = key_span_before_value(bytes, val_pos, idx == 0) {
                    let StandardJson::String(key) = field.key() else {
                        panic!("key_span_before_value accepted non-string key in {doc}");
                    };
                    let decoded = key.as_str().expect("escape-free ASCII key decodes");
                    assert_eq!(span, decoded.as_bytes(), "mismatch at field {idx} in {doc}");
                }
            }
            walk = rest;
            idx += 1;
        }
        // `object_values` must produce the exact same values as `effective_value_cursors_checked`.
        let got: Vec<String> = object_values::<Vec<u64>, JqSemantics>(fields)
            .expect("valid object")
            .map(|v| to_owned::<JqSemantics, _>(&v).unwrap().to_json())
            .collect();
        let want: Vec<String> = effective_value_cursors_checked(&fields, true, false)
            .expect("valid object")
            .into_iter()
            .map(|c| to_owned::<JqSemantics, _>(&c.value()).unwrap().to_json())
            .collect();
        assert_eq!(got, want, "object_values mismatch for {doc}");
    }
}

#[cfg(feature = "regex")]
#[test]
fn regex_span_and_literal_replacement_fast_paths() {
    let run_jq = |expr_str: &str, json: &str| -> Vec<String> {
        let expr = crate::jq::parse(expr_str).expect("parse jq");
        let index = crate::json::JsonIndex::build(json.as_bytes());
        let cursor = index.root(json.as_bytes());
        match eval::<Vec<u64>, JqSemantics>(&expr, cursor) {
            QueryResult::One(v) => vec![to_owned::<JqSemantics, _>(&v).unwrap().to_json()],
            QueryResult::OneCursor(c) => {
                vec![to_owned::<JqSemantics, _>(&c.value()).unwrap().to_json()]
            }
            QueryResult::Owned(o) => vec![o.to_json()],
            QueryResult::ManyOwned(v) => v.into_iter().map(|o| o.to_json()).collect(),
            other => panic!("unexpected result for `{expr_str}` on `{json}`: {other:?}"),
        }
    };
    let run_yq = |expr_str: &str, json: &str| -> Vec<String> {
        let expr = crate::jq::parse(expr_str).expect("parse yq");
        let index = crate::json::JsonIndex::build(json.as_bytes());
        let cursor = index.root(json.as_bytes());
        match eval::<Vec<u64>, YqSemantics>(&expr, cursor) {
            QueryResult::Owned(o) => vec![o.to_json()],
            QueryResult::ManyOwned(v) => v.into_iter().map(|o| o.to_json()).collect(),
            other => panic!("unexpected yq result for `{expr_str}` on `{json}`: {other:?}"),
        }
    };

    // Literal-engine and Oniguruma-with-groups sub/gsub (single, global, paren, no-match).
    assert_eq!(
        run_jq(r#"sub("foo"; "X")"#, r#""a-foo-b-foo""#),
        vec![r#""a-X-b-foo""#]
    );
    assert_eq!(
        run_jq(r#"sub("foo"; ("X"))"#, r#""a-foo-b-foo""#),
        vec![r#""a-X-b-foo""#]
    );
    assert_eq!(
        run_jq(r#"sub("zzz"; "X")"#, r#""a-foo-b""#),
        vec![r#""a-foo-b""#]
    );
    assert_eq!(
        run_jq(r#"gsub("foo"; "X")"#, r#""a-foo-b-foo""#),
        vec![r#""a-X-b-X""#]
    );
    assert_eq!(
        run_jq(r#"gsub("zzz"; "X")"#, r#""a-foo-b""#),
        vec![r#""a-foo-b""#]
    );
    assert_eq!(
        run_jq(r#"gsub("(foo|bar)"; "X")"#, r#""foo-bar-baz-foo""#),
        vec![r#""X-X-baz-X""#]
    );
    assert_eq!(
        run_jq(r#"sub("(foo|bar)"; "X")"#, r#""foo-bar-baz""#),
        vec![r#""X-bar-baz""#]
    );
    // Non-literal replacement still evaluates capture object per match.
    assert_eq!(
        run_jq(r#"gsub("(?<w>foo|bar)"; "[\(.w)]")"#, r#""foo-bar""#),
        vec![r#""[foo]-[bar]""#]
    );
    // Zero-width global match + empty match advancing.
    assert_eq!(run_jq(r#"gsub(""; "|")"#, r#""ab""#), vec![r#""|a|b|""#]);

    // scan: ASCII 0-group span fast path, non-ASCII, and capture-group path.
    assert_eq!(
        run_jq(r#"[scan("[0-9]+")]"#, r#""a1b22c333""#),
        vec![r#"["1","22","333"]"#]
    );
    assert_eq!(
        run_jq(r#"[scan("([a-z]+)([0-9]+)")]"#, r#""a1b22""#),
        vec![r#"[["a","1"],["b","22"]]"#]
    );
    assert_eq!(run_jq(r#"[scan("é")]"#, "\"aébéc\""), vec![r#"["é","é"]"#]);

    // split/splits via span fast path (LiteralEngine and OnigEngine with groups).
    assert_eq!(
        run_jq(r#"split("-"; "")"#, r#""a-b-c""#),
        vec![r#"["a","b","c"]"#]
    );
    assert_eq!(
        run_jq(r#"[splits("(,|;)")]"#, r#""a,b;c""#),
        vec![r#"["a","b","c"]"#]
    );

    // yq mode: RegexEngine::Std span paths (`gsub`, `sub` with `n` flag suppress_empty,
    // 3-arg empty replace).
    assert_eq!(
        run_yq(r#"gsub("a+"; "X")"#, r#""baabaa""#),
        vec![r#""bXbX""#]
    );
    assert_eq!(
        run_yq(r#"gsub("z+"; "X")"#, r#""baabaa""#),
        vec![r#""baabaa""#]
    );
    assert_eq!(
        run_yq(r#"sub("a"; "X"; "g")"#, r#""abaca""#),
        vec![r#""bc""#]
    );
    assert_eq!(
        run_yq(r#"sub("z"; "X"; "g")"#, r#""abaca""#),
        vec![r#""abaca""#]
    );
    assert_eq!(
        run_yq(r#"gsub("a*"; "X"; "n")"#, r#""baab""#),
        vec![r#""bXb""#]
    );
    assert_eq!(
        run_yq(r#"sub("a*"; "X"; "n")"#, r#""baab""#),
        vec![r#""bb""#]
    );
    // Date parsing zero-copy borrow + NUL truncation.
    assert_eq!(
        run_jq("fromdateiso8601", r#""2026-03-01T00:00:00Z""#),
        vec!["1772323200"]
    );
    assert_eq!(
        run_jq(
            r#"strptime("%Y-%m-%d")[0:3]"#,
            r#""2026-03-01\u0000trailing""#
        ),
        vec!["[2026,2,1]"]
    );
}

#[test]
fn phase3a_sort_set_paths_with_entries_object_compare() {
    let run_both = |doc: &str, filter: &str| -> String {
        let expr = crate::jq::parse(filter).expect("parse filter");
        let bytes = doc.as_bytes();
        let index = crate::json::JsonIndex::build(bytes);
        let root = index.root(bytes);
        let generic_jsons: Vec<String> = crate::jq::eval_generic::eval_with_cursor(&expr, root)
            .collect_owned::<JqSemantics>()
            .unwrap_or_else(|e| panic!("generic error for `{filter}` on `{doc}`: {e:?}"))
            .iter()
            .map(OwnedValue::to_json)
            .collect();
        let full_res = eval::<Vec<u64>, JqSemantics>(&expr, root);
        let full_jsons: Vec<String> = match full_res.materialize_cursor() {
            QueryResult::One(v) => {
                vec![to_owned::<JqSemantics, _>(&v).unwrap().to_json()]
            }
            QueryResult::Owned(v) => vec![v.to_json()],
            QueryResult::Many(vs) => vs
                .iter()
                .map(|v| to_owned::<JqSemantics, _>(v).unwrap().to_json())
                .collect(),
            QueryResult::ManyOwned(vs) => vs.iter().map(OwnedValue::to_json).collect(),
            QueryResult::None => Vec::new(),
            other => panic!("unexpected result for `{filter}` on `{doc}`: {other:?}"),
        };
        assert_eq!(
            generic_jsons, full_jsons,
            "generic vs full mismatch for `{filter}`"
        );
        generic_jsons.join("\n")
    };

    // 1. Object comparison: empty, 1-field, <=16-field stack path, >16-field heap path.
    assert_eq!(
        run_both("[{\"b\":1},{\"a\":2},{}]", "sort"),
        "[{},{\"a\":2},{\"b\":1}]"
    );
    assert_eq!(
        run_both(
            "[{\"b\":2,\"a\":1},{\"a\":1,\"b\":1},{\"a\":1,\"c\":0}]",
            "sort"
        ),
        "[{\"a\":1,\"b\":1},{\"b\":2,\"a\":1},{\"a\":1,\"c\":0}]"
    );
    let wide_a: String = (0..18)
        .map(|i| format!("\"k{i:02}\":{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let wide_b: String = (0..18)
        .rev()
        .map(|i| format!("\"k{i:02}\":{}", if i == 17 { 99 } else { i }))
        .collect::<Vec<_>>()
        .join(",");
    let wide_doc = format!("[{{{wide_b}}},{{{wide_a}}}]");
    let wide_sorted = run_both(&wide_doc, "sort | map(.k17)");
    assert_eq!(wide_sorted, "[17,99]");

    // 2. Hash-accelerated array subtraction (a - b with len(a)*len(b) >= 256).
    assert_eq!(
        run_both(
            "null",
            "([range(0; 30)] + [\"a\",\"b\",null,true,false,-0.0,[1,2],{\"x\":1}]) - ([range(0; 25)] + [\"b\",null,true,0.0,[1,2],{\"x\":1}])"
        ),
        "[25,26,27,28,29,\"a\",false]"
    );
    // High-precision NumberLiteral collision on the same f64: 1.00000000000000001 != 1.0 as literals.
    let lit_a = format!(
        "[1.00000000000000001,1.0,{}]",
        (0..20).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
    );
    let lit_b = format!(
        "[1.0,{}]",
        (0..20).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
    );
    assert_eq!(
        run_both(&format!("[{lit_a},{lit_b}]"), ".[0] - .[1]"),
        "[1.00000000000000001]"
    );
    // Scalar NaN never equals anything in jq (kept in a - b).
    assert_eq!(
        run_both(
            "null",
            "([range(0; 20)] + [nan]) - ([range(0; 20)] + [nan]) | length"
        ),
        "1"
    );

    // 3. Hash-accelerated `contains` (len(a)*len(b) >= 256).
    assert_eq!(
        run_both(
            "null",
            "([range(0; 40)] + [\"foobar\",\"baz\",null,true,[1,2],{\"k\":9}]) | contains([range(0; 20)] + [\"bar\",\"baz\",null,true,[1],{\"k\":9}])"
        ),
        "true"
    );
    assert_eq!(
        run_both(
            "null",
            "([range(0; 40)] + [\"abc\"]) | contains([range(0; 20)] + [\"\"])"
        ),
        "true"
    );
    assert_eq!(
        run_both(
            "null",
            "([range(0; 40)] + [nan]) | contains([range(0; 20)] + [nan])"
        ),
        "false"
    );
    assert_eq!(
        run_both(
            "null",
            "([range(0; 40)] + [-0.0]) | contains([range(0; 20)] + [0.0])"
        ),
        "true"
    );

    // 4. Lazy DFS `paths(f)` (early stop + multi-output filter).
    assert_eq!(
        run_both(
            "{\"a\":{\"x\":1,\"y\":2},\"b\":[3,4]}",
            "first(paths(numbers))"
        ),
        "[\"a\",\"x\"]"
    );
    assert_eq!(
        run_both("[1,2]", "[paths(true, true)]"),
        "[[0],[0],[1],[1]]"
    );

    // 5. Direct owned `with_entries(f)` in jq mode.
    assert_eq!(
        run_both(
            "{\"a\":1,\"b\":2,\"c\":3}",
            "with_entries(select(.key != \"b\") | .value += 10)"
        ),
        "{\"a\":11,\"c\":13}"
    );

    // 6. Homogeneous scalar sort (`Int`, `FiniteFloat` with literal tie-break, `String`),
    //    inline `SortKey::ByEmpty`/`ByOne`/`ByMany`, and container-NaN fallback.
    assert_eq!(
        run_both(
            "[{\"k\":3,\"id\":0},{\"k\":1,\"id\":1},{\"k\":3,\"id\":2},{\"k\":-2,\"id\":3}]",
            "sort_by(.k) | map(.id)"
        ),
        "[3,1,0,2]"
    );
    assert_eq!(
        run_both(
            "[{\"k\":1.00000000000000002,\"id\":0},{\"k\":1.00000000000000001,\"id\":1},{\"k\":-0.0,\"id\":2},{\"k\":0.0,\"id\":3},{\"k\":0.5,\"id\":4}]",
            "sort_by(.k) | map(.id)"
        ),
        "[2,3,4,1,0]"
    );
    assert_eq!(
        run_both(
            "[{\"k\":\"b\",\"id\":0},{\"k\":\"a\",\"id\":1},{\"k\":\"b\",\"id\":2}]",
            "sort_by(.k) | map(.id)"
        ),
        "[1,0,2]"
    );
    // SortKey::ByEmpty + ByOne + ByMany in sort_by/unique_by/group_by/min_by/max_by.
    assert_eq!(
        run_both(
            "[{\"a\":2,\"b\":1},{\"a\":1,\"b\":2},{\"a\":1,\"b\":1}]",
            "sort_by(.a, .b) | map([.a,.b])"
        ),
        "[[1,1],[1,2],[2,1]]"
    );
    assert_eq!(
        run_both(
            "[{\"k\":1,\"id\":0},{\"k\":2,\"id\":1},{\"k\":1,\"id\":2}]",
            "group_by(.k) | map(map(.id))"
        ),
        "[[0,2],[1]]"
    );
    assert_eq!(run_both("[1,2,3]", "sort_by(empty)"), "[1,2,3]");
    assert_eq!(
        run_both(
            "[{\"k\":3,\"id\":0},{\"k\":1,\"id\":1},{\"k\":1,\"id\":2}]",
            "min_by(.k).id"
        ),
        "1"
    );
    assert_eq!(
        run_both(
            "[{\"k\":1,\"id\":0},{\"k\":3,\"id\":1},{\"k\":3,\"id\":2}]",
            "max_by(.k).id"
        ),
        "2"
    );
    // Container-NaN fallback exercises reusable nan_stack.
    assert_eq!(run_both("null", "[[nan], [1], [nan]] | sort | length"), "3");
}

#[test]
fn swar_split_borrow_and_offset_edge_cases() {
    // Pairs where `other == needle ^ 1` (so `other ^ needle == 0x01`) would
    // trigger cross-byte borrow propagation in naive `sub(0x0101...)` SWAR.
    for (needle, other) in [(b',', b'-'), (b'/', b'.'), (b' ', b'!'), (b':', b';')] {
        for offset in 0..8 {
            let mut buf = vec![other; 16];
            buf[offset] = needle;
            assert_eq!(swar_find_byte(&buf, needle), Some(offset));
            assert_eq!(swar_count_byte(&buf, needle), 1);

            // Needle followed by runs of `needle ^ 1` and a second needle.
            buf[offset + 8] = needle;
            assert_eq!(swar_find_byte(&buf, needle), Some(offset));
            assert_eq!(swar_count_byte(&buf, needle), 2);
        }
        // All `needle ^ 1` (0 matches) and all `needle` (16 matches).
        assert_eq!(swar_find_byte(&[other; 16], needle), None);
        assert_eq!(swar_count_byte(&[other; 16], needle), 0);
        assert_eq!(swar_find_byte(&[needle; 16], needle), Some(0));
        assert_eq!(swar_count_byte(&[needle; 16], needle), 16);
    }
    // End-to-end `split(c) | length` checks on exact repro strings.
    assert_eq!(split_piece_count(",-------", ","), 2);
    assert_eq!(split_piece_count("/./foo/bar", "/"), 4);
    assert_eq!(split_piece_count(" !hello world", " "), 3);
    assert_eq!(split_string(",-------", ",").len(), 2);
    assert_eq!(split_string("/./foo/bar", "/").len(), 4);
    assert_eq!(split_string(" !hello world", " ").len(), 3);
}
