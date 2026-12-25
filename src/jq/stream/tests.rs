use super::*;
use indexmap::IndexMap;

#[test]
fn stream_lazy_keys_yaml_writes_each_key_as_its_node_5469() {
    use crate::jq::document::DocumentValue;
    use crate::yaml::YamlIndex;

    let yaml = b"b: &a xy\n&k !!str key: 1\n!foo bar: 2\n!!str 1: 4\n*a : 5\nplain: 6\n";
    let index = YamlIndex::build(yaml).unwrap();
    let value = index.root(yaml).first_child().unwrap().value();
    let fields = value.as_object().unwrap();
    // Captured from yq v4.53.3: `keys | . style="flow"`, and `keys`. A `<<` key is pinned
    // through the CLI (`tests/yq_cli/i5469d.rs`): this crate-level read expands a merge.
    for (indent, expected) in [
        (
            IndentSpec::COMPACT,
            "[b, &k !!str key, !foo bar, !!str 1, *a, plain]",
        ),
        (
            IndentSpec::spaces(2),
            "- b\n- &k !!str key\n- !foo bar\n- !!str 1\n- *a\n- plain",
        ),
    ] {
        let mut out = String::new();
        let mut error = None;
        stream_lazy_keys_yaml(&fields, false, &mut out, indent, &mut error).unwrap();
        assert!(error.is_none(), "{error:?}");
        assert_eq!(out, expected);
    }
}

#[test]
fn stream_lazy_keys_yaml_preserves_quotes_in_flow_and_block_3615() {
    use crate::jq::document::DocumentValue;
    use crate::yaml::YamlIndex;

    let yaml = b"\"a\": 1\n'b''c': 2\n\"1\": 3\n";
    let index = YamlIndex::build(yaml).unwrap();
    let value = index.root(yaml).first_child().unwrap().value();
    let fields = value.as_object().unwrap();
    // Captured from yq v4.53.3: `keys | . style="flow"` and `keys`.
    for (indent, expected) in [
        (IndentSpec::COMPACT, "[\"a\", 'b''c', \"1\"]"),
        (IndentSpec::spaces(2), "- \"a\"\n- 'b''c'\n- \"1\""),
    ] {
        let mut out = String::new();
        let mut error = None;
        stream_lazy_keys_yaml(&fields, false, &mut out, indent, &mut error).unwrap();
        assert!(error.is_none(), "{error:?}");
        assert_eq!(out, expected);
    }
}

/// #3588: a computed string is written the way go-yaml's encoder writes one, in
/// block context and, inside `[...]`/`{...}`, in flow context; a string with a
/// line break, which go-yaml writes as a block scalar, keeps the escaped
/// double-quoted text.
#[test]
fn stream_yaml_string_follows_go_yaml_in_block_and_flow() {
    let render = |s: &str, flow: bool| {
        let mut out = String::new();
        stream_yaml_string_in(&mut out, s, flow).unwrap();
        out
    };
    for (s, block, flow) in [
        ("abc", "abc", "abc"),
        ("1", "\"1\"", "\"1\""),
        ("", "\"\"", "\"\""),
        ("2001-12-14", "\"2001-12-14\"", "\"2001-12-14\""),
        ("- x", "'- x'", "'- x'"),
        ("a,b", "a,b", "'a,b'"),
        ("a:b", "a:b", "'a:b'"),
        ("a\nb", "\"a\\nb\"", "\"a\\nb\""),
    ] {
        assert_eq!(render(s, false), block, "{s:?} in block");
        assert_eq!(render(s, true), flow, "{s:?} in flow");
    }
    let mut out = String::new();
    stream_yaml_string(&mut out, "a,b").unwrap();
    assert_eq!(out, "a,b", "the block entry point");
}

#[test]
fn test_stream_null() {
    let mut buf = String::new();
    OwnedValue::Null
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "null");
}

/// #852: `OwnedValue::stream_yaml` (the top-level `StreamableValue`
/// entry point, not the recursive `stream_owned_value_yaml` it calls
/// for nested values) drops all styling for a root `String`, printing
/// it raw even when `stream_yaml_string`'s own heuristic would have
/// quoted it. Exercised directly here since the CLI-level tests for
/// this fix (`-n` construction, `.a + .b` arithmetic) happen to route
/// through `output_value`'s identical, separately-fixed special case
/// instead of through this trait method specifically.
#[test]
fn test_stream_yaml_string_root_drops_ambiguous_styling_852() {
    let mut buf = String::new();
    OwnedValue::String("true".to_string().into())
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "true");
}

#[test]
fn test_stream_bool() {
    let mut buf = String::new();
    OwnedValue::Bool(true)
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "true");

    buf.clear();
    OwnedValue::Bool(false)
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "false");
}

#[test]
fn test_stream_int() {
    let mut buf = String::new();
    OwnedValue::Int(42)
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "42");

    buf.clear();
    OwnedValue::Int(-123)
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "-123");
}

#[test]
fn test_stream_float() {
    let mut buf = String::new();
    OwnedValue::Float(3.125)
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "3.125");
}

/// #1514 review: `stream_lazy_keys_json`/`stream_lazy_keys_yaml` are the
/// M2 fast path's key-array writers. They used to walk `fields.uncons()`
/// directly with no dedup logic at all -- every other `LazyKeys`
/// consumer touched by #1514 was rewired through `DistinctKeyCursors`,
/// but these two were missed, so a `collapse: true` caller would have
/// printed a repeated key twice. Reachable today only from
/// `yq_runner.rs`, where `collapse` is always `false`, so this is
/// unexercised by any CLI test; pinned directly here so the rule holds
/// if a jq-mode caller ever reaches this path.
#[test]
fn test_stream_lazy_keys_honors_collapse_1514() {
    use crate::json::light::{JsonIndex, StandardJson};

    let json = br#"{"b":1,"a":2,"b":3}"#;
    let index = JsonIndex::build(json);
    let StandardJson::Object(fields) = index.root(json).value() else {
        panic!("expected object");
    };

    let mut collapsed = String::new();
    let mut err = None;
    stream_lazy_keys_json(&fields, true, &mut collapsed, IndentSpec::COMPACT, &mut err).unwrap();
    assert!(err.is_none(), "{err:?}");
    assert_eq!(
        collapsed, r#"["b","a"]"#,
        "collapse: true drops the repeat of \"b\""
    );

    let mut uncollapsed = String::new();
    let mut err = None;
    stream_lazy_keys_json(
        &fields,
        false,
        &mut uncollapsed,
        IndentSpec::COMPACT,
        &mut err,
    )
    .unwrap();
    assert!(err.is_none(), "{err:?}");
    assert_eq!(
        uncollapsed, r#"["b","a","b"]"#,
        "collapse: false (yq) keeps every occurrence"
    );

    let mut collapsed_yaml = String::new();
    let mut err = None;
    stream_lazy_keys_yaml(
        &fields,
        true,
        &mut collapsed_yaml,
        IndentSpec::COMPACT,
        &mut err,
    )
    .unwrap();
    assert!(err.is_none(), "{err:?}");
    assert_eq!(
        collapsed_yaml, "[b, a]",
        "the YAML writer applies the same rule"
    );

    let mut uncollapsed_yaml = String::new();
    let mut err = None;
    stream_lazy_keys_yaml(
        &fields,
        false,
        &mut uncollapsed_yaml,
        IndentSpec::COMPACT,
        &mut err,
    )
    .unwrap();
    assert!(err.is_none(), "{err:?}");
    assert_eq!(uncollapsed_yaml, "[b, a, b]");
}

/// #1679: a #1194 key (the format's grammar never allowed it at all, not
/// just a decode failure) used to be silently skipped by both writers --
/// `keys_unsorted` would come back one entry short with exit 0, while
/// `keys`/`length` on the same document raised/counted it. Both writers
/// now stop at the offending key and report it via `error`, keeping
/// whatever was already written (the same `Partial` idiom
/// `owned_or_stream_error`'s callers use) rather than a diagnostic
/// reaching `out`.
#[test]
fn test_stream_lazy_keys_raises_on_non_string_key_1679() {
    use crate::json::light::{JsonIndex, StandardJson};

    let json = br#"{"b":2,123:1}"#;
    let index = JsonIndex::build(json);
    let StandardJson::Object(fields) = index.root(json).value() else {
        panic!("expected object");
    };

    let mut json_out = String::new();
    let mut err = None;
    stream_lazy_keys_json(&fields, true, &mut json_out, IndentSpec::COMPACT, &mut err).unwrap();
    let e = err.expect("a bare numeric key is not JSON");
    assert!(e.message.contains("expected string key"), "{e:?}");
    assert_eq!(
        json_out, r#"["b"]"#,
        "the key written before the fault stays written"
    );

    let mut yaml_flow = String::new();
    let mut err = None;
    stream_lazy_keys_yaml(&fields, true, &mut yaml_flow, IndentSpec::COMPACT, &mut err).unwrap();
    assert!(err.is_some());
    assert_eq!(yaml_flow, "[b]");

    let mut yaml_block = String::new();
    let mut err = None;
    stream_lazy_keys_yaml(
        &fields,
        true,
        &mut yaml_block,
        IndentSpec {
            width: 2,
            unit: ' ',
        },
        &mut err,
    )
    .unwrap();
    assert!(err.is_some());
    assert_eq!(yaml_block, "- b");
}

/// #2261: a trailing stray comma after a real last key (`{"a":1,}`) --
/// caught by `trailing_gap_ok` rather than `is_malformed()`, the same
/// "ask only once the walk is done" contract as the #1679 tests above.
///
/// **Not reachable from either shipped CLI today**, the same "library-
/// API-only completeness fix" shape `test_stream_lazy_keys_honors_
/// collapse_1514` already documents for this function: `succinctly jq`
/// excludes bare `Builtin::KeysUnsorted` from its own M2 fast-path gate
/// unconditionally (`m2_json_fallback_safe`, `jq_runner/evaluation.rs`, since
/// #1679 -- this writer's own malformed-key detection wasn't
/// established when that gate was written), so this function is never
/// invoked from `succinctly jq` regardless of AST shape; `succinctly
/// yq --input-format json` has no such exclusion and does reach this
/// function, but only with YAML-sourced `fields` (JSON parses through
/// `YamlIndex` there, per #1975/#2262), whose own `trailing_gap_ok`
/// always answers `true` by design (YAML's flow-mapping grammar
/// legitimately allows a trailing `,`) -- so a genuinely JSON-sourced
/// `fields` never reaches this function from either CLI as things
/// stand today. Pinned directly here, calling the function itself,
/// exactly as #1514's own review already established the precedent for
/// doing when a fix to this function outruns what any CLI path
/// currently exercises.
#[test]
fn test_stream_lazy_keys_raises_on_trailing_comma_2261() {
    use crate::json::light::{JsonIndex, StandardJson};

    let json = br#"{"a":1,}"#;
    let index = JsonIndex::build(json);
    let StandardJson::Object(fields) = index.root(json).value() else {
        panic!("expected object");
    };

    let mut json_out = String::new();
    let mut err = None;
    stream_lazy_keys_json(&fields, true, &mut json_out, IndentSpec::COMPACT, &mut err).unwrap();
    let e = err.expect("a trailing stray comma is not JSON");
    assert!(e.message.contains("Invalid JSON text"), "{e:?}");
    assert_eq!(
        json_out, r#"["a"]"#,
        "the one real key written before the fault stays written, closing bracket \
             included -- unlike jq_runner/json_printer.rs's own `JqValue::LazyKeysArray` writer, this \
             function always finishes the bracket and lets `error` (not a truncated `[`) \
             signal the fault to its caller, matching test_stream_lazy_keys_raises_on_non_\
             string_key_1679's identical convention"
    );
}

/// #2261: the well-formed sibling of the test above -- a genuine `{}`
/// and an ordinary multi-key object are both unaffected by the new
/// check.
#[test]
fn test_stream_lazy_keys_wellformed_unaffected_by_trailing_comma_check_2261() {
    use crate::json::light::{JsonIndex, StandardJson};

    for (json, expected) in [
        (&b"{}"[..], "[]"),
        (&b"{\"a\":1}"[..], r#"["a"]"#),
        (&b"{\"a\":1,\"b\":2}"[..], r#"["a","b"]"#),
    ] {
        let index = JsonIndex::build(json);
        let StandardJson::Object(fields) = index.root(json).value() else {
            panic!("{json:?}: expected object");
        };
        let mut json_out = String::new();
        let mut err = None;
        stream_lazy_keys_json(&fields, true, &mut json_out, IndentSpec::COMPACT, &mut err).unwrap();
        assert!(err.is_none(), "{json:?}: {err:?}");
        assert_eq!(json_out, expected, "{json:?}");
    }
}

/// #1679: the unpaired-tail sibling of the test above -- an object whose
/// last child has no value to pair with. Only
/// [`DistinctKeyCursors::ended_unpaired`] (meaningful once the walk is
/// exhausted) can tell this apart from a clean, shorter object, so the
/// offending key is never even yielded to the loop -- both writers must
/// check it *after* the loop, not just inside it.
#[test]
fn test_stream_lazy_keys_raises_on_unpaired_field_1679() {
    use crate::json::light::{JsonIndex, StandardJson};

    for json in [&b"{invalid}"[..], &b"{\"a\"}"[..]] {
        let index = JsonIndex::build(json);
        let StandardJson::Object(fields) = index.root(json).value() else {
            panic!("expected object");
        };

        let mut json_out = String::new();
        let mut err = None;
        stream_lazy_keys_json(&fields, true, &mut json_out, IndentSpec::COMPACT, &mut err).unwrap();
        err.expect("an unpaired member is not JSON");
        assert_eq!(json_out, "[]");

        let mut yaml_flow = String::new();
        let mut err = None;
        stream_lazy_keys_yaml(&fields, true, &mut yaml_flow, IndentSpec::COMPACT, &mut err)
            .unwrap();
        err.expect("an unpaired member is not JSON");
        assert_eq!(yaml_flow, "[]");

        let mut yaml_block = String::new();
        let mut err = None;
        stream_lazy_keys_yaml(
            &fields,
            true,
            &mut yaml_block,
            IndentSpec {
                width: 2,
                unit: ' ',
            },
            &mut err,
        )
        .unwrap();
        err.expect("an unpaired member is not JSON");
        assert_eq!(yaml_block, "");
    }
}

/// #1956: sibling of the unpaired-field test above, for the *other* fault
/// [`DistinctKeyCursors::is_malformed`] covers -- a missing `,`/`:`
/// delimiter (#1677) with an even member count, so the walk yields both
/// keys cleanly and only `delimiter_fault()` (not `ended_unpaired()`)
/// catches it at exhaustion. All three writers here used to check
/// `ended_unpaired()` alone and missed this fault entirely, matching the
/// gap `Builtin::Last`'s own arm had (`eval_generic.rs`) before this fix.
#[test]
fn test_stream_lazy_keys_raises_on_missing_delimiter_1956() {
    use crate::json::light::{JsonIndex, StandardJson};

    let json = br#"{"a" 1, "b": 2}"#;
    let index = JsonIndex::build(json);
    let StandardJson::Object(fields) = index.root(json).value() else {
        panic!("expected object");
    };

    let mut json_out = String::new();
    let mut err = None;
    stream_lazy_keys_json(&fields, true, &mut json_out, IndentSpec::COMPACT, &mut err).unwrap();
    err.expect("a missing ':' delimiter is not JSON");
    assert_eq!(
        json_out, r#"["a","b"]"#,
        "both keys are written before the post-loop fault check fires"
    );

    let mut yaml_flow = String::new();
    let mut err = None;
    stream_lazy_keys_yaml(&fields, true, &mut yaml_flow, IndentSpec::COMPACT, &mut err).unwrap();
    err.expect("a missing ':' delimiter is not JSON");
    assert_eq!(yaml_flow, "[a, b]");

    let mut yaml_block = String::new();
    let mut err = None;
    stream_lazy_keys_yaml(
        &fields,
        true,
        &mut yaml_block,
        IndentSpec {
            width: 2,
            unit: ' ',
        },
        &mut err,
    )
    .unwrap();
    err.expect("a missing ':' delimiter is not JSON");
    assert_eq!(yaml_block, "- a\n- b");
}

/// The `yq` JSON convention (what the M2 fast path for `.field`/`.[0]`/
/// `.[]` streams through) must keep a whole float's decimal point,
/// matching the identity path and the DOM pretty-printer (issue #169).
#[test]
fn test_stream_json_whole_float_keeps_decimal_point() {
    let mut buf = String::new();
    OwnedValue::Float(1.0)
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "1.0");

    buf.clear();
    OwnedValue::Float(-0.0)
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "-0.0");

    buf.clear();
    OwnedValue::array_from(vec![OwnedValue::Float(1.0), OwnedValue::Float(2.5)])
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "[1.0,2.5]");
}

/// Unlike the JSON M2 convention above, a bare (computed) `Float`'s YAML
/// rendering drops the decimal point on a whole number *at document-root
/// scalar position*: real yq's YAML output shows `2`, not `2.0`, for a
/// genuinely computed whole float (e.g. `. + 1` on `1.0`) — issue #949.
/// This deliberately diverges from
/// `test_stream_json_whole_float_keeps_decimal_point` above: YAML output
/// and JSON output of the *same* root-level computed value are not
/// required to agree, matching real yq. An untouched literal still keeps
/// its own `.0` via the sibling `NumberLiteral` variant, unaffected by
/// this. A *nested* computed float (inside the array case below) keeps
/// the same shortest spelling but gains an explicit `!!float` tag when
/// that spelling would read back as an int — real yq's own nested
/// disambiguation, added in #1090 (see `format_float_yq_yaml_nested`'s
/// doc comment for the full reasoning).
#[test]
fn test_stream_yaml_computed_whole_float_drops_decimal_point_949() {
    let mut buf = String::new();
    OwnedValue::Float(1.0)
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "1");

    buf.clear();
    OwnedValue::Float(-0.0)
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "-0");

    // Nested (depth > 0): same shortest spelling as the root case above,
    // but tagged when it would otherwise read back as an int. `2.5`
    // needs no tag — its own `.` is already unambiguous.
    buf.clear();
    OwnedValue::array_from(vec![OwnedValue::Float(1.0), OwnedValue::Float(2.5)])
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "[!!float 1, 2.5]");

    // Scientific-notation threshold agrees with the DOM path's
    // `format_float_yq_yaml` (and `format_float_yq`'s own JSON
    // threshold): shortest mantissa only past exponent `>= 6`/`<= -5`.
    // This is still root position, so the threshold applies via
    // `format_float_yq_yaml` rather than the nested fallback.
    buf.clear();
    OwnedValue::Float(1_500_000.0)
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "1.5e+06");
}

/// The `jq` error convention is a distinct writer (`stream_owned_value_json_jq`,
/// used only for embedding values in `jq`'s own error messages) and must NOT
/// gain whole-float repair: real jq shows a decimal point only when echoing an
/// unmodified source literal (handled upstream, before `OwnedValue` exists),
/// not for computed values — `1.0 + 2.0` prints as `3`, not `3.0`.
#[test]
fn test_stream_json_jq_convention_keeps_shortest_float() {
    let mut buf = String::new();
    stream_owned_value_json_jq(&OwnedValue::Float(3.0), &mut buf).unwrap();
    assert_eq!(buf, "3");
}

/// `stream_json` is `StreamableValue`'s yq-convention entry point --
/// per #1008, a finite `NumberLiteral`'s source text is echoed
/// verbatim here (real yq preserves it byte-for-byte, regardless of
/// magnitude), not reformatted via `format_number_jq_compat`'s
/// jq-specific rules (that remains correct only for
/// `stream_owned_value_json_jq`, jq's own convention).
#[test]
fn test_stream_json_number_literal() {
    let mut buf = String::new();
    OwnedValue::NumberLiteral(NumberRepr::Float(1.2e3), "1.2e3".into())
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "1.2e3");
}

#[test]
fn test_stream_json_number_literal_nan_and_infinite() {
    // A `NumberLiteral` whose source text overflows/underflows to a
    // non-finite float (e.g. `1e400`) must render as `null` like a plain
    // non-finite Float does, not fall through to `format_number_jq_compat`.
    let mut buf = String::new();
    OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into())
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "null");

    buf.clear();
    OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "1e400".into())
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "null");
}

/// #6319: an infinite number is jq's to print under the jq conventions, yq's (`null`) under
/// `Preserve`. A computed infinity is the `DBL_MAX` text, an overflowing literal its canonical
/// spelling (`JqCompat`) or its own text (`JqPreserveInput`).
#[test]
fn test_stream_json_infinite_numbers_follow_the_convention_6319() {
    let literal = || OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "1e400".into());
    let negative =
        || OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-1e400".into());
    let float = || OwnedValue::Float(f64::INFINITY);
    let print = |value: OwnedValue, numbers| {
        let mut buf = String::new();
        value
            .stream_json(&mut buf, IndentSpec::COMPACT, false, numbers)
            .unwrap();
        buf
    };
    for (numbers, literal_text, negative_text, float_text) in [
        (
            JsonConvention::JqCompat,
            "1E+400",
            "-1E+400",
            "1.7976931348623157e+308",
        ),
        (
            JsonConvention::JqPreserveInput,
            "1e400",
            "-1e400",
            "1.7976931348623157e+308",
        ),
        (JsonConvention::Preserve, "null", "null", "null"),
    ] {
        assert_eq!(
            print(literal(), numbers),
            literal_text,
            "{numbers:?} literal"
        );
        assert_eq!(
            print(negative(), numbers),
            negative_text,
            "{numbers:?} negative"
        );
        assert_eq!(print(float(), numbers), float_text, "{numbers:?} float");
    }
    assert_eq!(
        print(
            OwnedValue::Float(f64::NEG_INFINITY),
            JsonConvention::JqCompat
        ),
        "-1.7976931348623157e+308"
    );
}

/// #2209: `JqPreserveInput` is jq mode under `--preserve-input` --
/// jq's escape table paired with the source number spelling. It is the
/// one convention neither pre-existing owned-value streamer could
/// express: `Preserve` carries yq's table, `JqCompat` canonicalizes
/// numbers.
///
/// Covers `stream_owned_value_json_jq_preserve_input`, which no CLI
/// filter currently reaches -- every M2-eligible jq-mode filter that
/// produces an `OwnedValue` today falls back to the DOM path. It is
/// still live behind `GenericResult::stream_json`'s owned arms, which
/// forward whatever convention the runner selected, so the arm is
/// pinned here rather than left to a future filter to discover.
#[test]
fn test_stream_json_jq_preserve_input_pairs_jq_escapes_with_source_numbers_2209() {
    // Number axis: the source spelling survives, as under `Preserve`,
    // and is canonicalized only by `JqCompat`.
    let literal = || OwnedValue::NumberLiteral(NumberRepr::Float(1.2e3), "1.2e3".into());
    for (numbers, expected) in [
        (JsonConvention::Preserve, "1.2e3"),
        (JsonConvention::JqPreserveInput, "1.2e3"),
        (JsonConvention::JqCompat, "1.2E+3"),
    ] {
        let mut buf = String::new();
        literal()
            .stream_json(&mut buf, IndentSpec::COMPACT, false, numbers)
            .unwrap();
        assert_eq!(buf, expected, "{numbers:?} number spelling");
    }

    // Escape axis: jq's table, unlike `Preserve`'s. U+0008 and DEL are
    // two of the three code points the tables disagree on.
    let s = || OwnedValue::String("\u{8}x\u{7f}".into());
    for (numbers, expected) in [
        (JsonConvention::JqCompat, "\"\\bx\\u007f\""),
        (JsonConvention::JqPreserveInput, "\"\\bx\\u007f\""),
        (JsonConvention::Preserve, "\"\\u0008x\u{7f}\""),
    ] {
        let mut buf = String::new();
        s().stream_json(&mut buf, IndentSpec::COMPACT, false, numbers)
            .unwrap();
        assert_eq!(buf, expected, "{numbers:?} escape table");
    }
}

/// #930: unlike real output (above), jq's error-message value previews
/// (`stream_owned_value_json_jq`, used by `describe()`/`dump_truncated()`
/// in `src/jq/error.rs`) aren't constrained by RFC 8259 - jq's own
/// previews show real text for a non-finite float, not `null`. A plain
/// `Float` carries no source literal, so an infinite one renders as
/// jq's `DBL_MAX` text (oracle-verified: `infinite`/`-infinite`/any
/// arithmetic overflow all match this exactly). NaN still has no
/// literal to fall back to either way, so it stays `null` - unchanged
/// from real output and from jq itself.
#[test]
fn test_stream_json_jq_float_non_finite() {
    let mut buf = String::new();
    stream_owned_value_json_jq(&OwnedValue::Float(f64::INFINITY), &mut buf).unwrap();
    assert_eq!(buf, "1.7976931348623157e+308");

    buf.clear();
    stream_owned_value_json_jq(&OwnedValue::Float(f64::NEG_INFINITY), &mut buf).unwrap();
    assert_eq!(buf, "-1.7976931348623157e+308");

    buf.clear();
    stream_owned_value_json_jq(&OwnedValue::Float(f64::NAN), &mut buf).unwrap();
    assert_eq!(buf, "null");
}

/// #930: a `NumberLiteral` carries its document source text, so an
/// overflowed one gets jq's literal-preserving text instead of `DBL_MAX`
/// text - matching how real jq distinguishes an echoed literal from a
/// computed value. `format_number_jq_compat` is exercised directly here
/// rather than via a CLI-level `keys`/`.[]` probe purely to keep this a
/// focused unit test of the formatting logic on its own - `keys`/`.[]`
/// do reach this same text today (`OwnedValue::to_json_for_reindex`
/// reuses a document-sourced overflow literal's own text rather than
/// substituting its `1e999` round-trip sentinel, fixed by #939; see
/// `tests/jq_cli_tests.rs`'s CLI-level coverage of that bridge).
#[test]
fn test_stream_json_jq_number_literal_overflow_preserves_literal_text() {
    let mut buf = String::new();
    stream_owned_value_json_jq(
        &OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "1e400".into()),
        &mut buf,
    )
    .unwrap();
    assert_eq!(buf, "1E+400");

    buf.clear();
    stream_owned_value_json_jq(
        &OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into()),
        &mut buf,
    )
    .unwrap();
    assert_eq!(buf, "null");
}

#[test]
fn test_stream_yaml_number_literal_nan_and_infinite() {
    let mut buf = String::new();
    OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into())
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, ".nan");

    buf.clear();
    OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "1e400".into())
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, ".inf");

    buf.clear();
    OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-1e400".into())
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "-.inf");
}

/// #1064: the plain `OwnedValue::Float` arm (a *computed* non-finite,
/// as opposed to the `NumberLiteral` test above's document-sourced
/// one) goes through a separate match arm and was independently
/// reimplementing the same `.nan`/`.inf`/`-.inf` decision.
#[test]
fn test_stream_yaml_computed_float_nan_and_infinite() {
    let mut buf = String::new();
    OwnedValue::Float(f64::NAN)
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "NaN");

    buf.clear();
    OwnedValue::Float(f64::INFINITY)
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "+Inf");

    buf.clear();
    OwnedValue::Float(f64::NEG_INFINITY)
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "-Inf");
}

#[test]
fn test_stream_string() {
    let mut buf = String::new();
    OwnedValue::String("hello".to_string().into())
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "\"hello\"");
}

#[test]
fn test_stream_string_escaping() {
    let mut buf = String::new();
    OwnedValue::String("hello\nworld".to_string().into())
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "\"hello\\nworld\"");

    buf.clear();
    OwnedValue::String("tab\there".to_string().into())
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "\"tab\\there\"");

    buf.clear();
    OwnedValue::String("quote\"here".to_string().into())
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "\"quote\\\"here\"");
}

#[test]
fn test_stream_array() {
    let mut buf = String::new();
    OwnedValue::array_from(vec![
        OwnedValue::Int(1),
        OwnedValue::Int(2),
        OwnedValue::Int(3),
    ])
    .stream_json(
        &mut buf,
        IndentSpec::COMPACT,
        false,
        JsonConvention::Preserve,
    )
    .unwrap();
    assert_eq!(buf, "[1,2,3]");
}

#[test]
fn test_stream_object() {
    let mut buf = String::new();
    let mut map = IndexMap::new();
    map.insert(
        "name".to_string(),
        OwnedValue::String("Alice".to_string().into()),
    );
    map.insert("age".to_string(), OwnedValue::Int(30));
    OwnedValue::Object(map.into())
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "{\"name\":\"Alice\",\"age\":30}");
}

#[test]
fn test_stream_json_pretty_nested_containers() {
    // All the pretty-print (indent_spaces > 0) tests above use indent 0;
    // this covers the indented recursion path for a container nested
    // inside another container (object-in-object, array-in-object).
    let mut buf = String::new();
    let mut inner = IndexMap::new();
    inner.insert(
        "name".to_string(),
        OwnedValue::String("Alice".to_string().into()),
    );
    let mut outer = IndexMap::new();
    outer.insert("user".to_string(), OwnedValue::Object(inner.into()));
    outer.insert(
        "tags".to_string(),
        OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]),
    );
    OwnedValue::Object(outer.into())
        .stream_json(
            &mut buf,
            IndentSpec::spaces(2),
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(
        buf,
        "{\n  \"user\": {\n    \"name\": \"Alice\"\n  },\n  \"tags\": [\n    1,\n    2\n  ]\n}"
    );
}

/// A `core::fmt::Write` that fails as soon as it sees a specific marker
/// string, simulating a downstream write failure (e.g. a broken pipe)
/// partway through streaming.
struct FailOnMarker {
    marker: &'static str,
}

impl core::fmt::Write for FailOnMarker {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        if s.contains(self.marker) {
            Err(core::fmt::Error)
        } else {
            Ok(())
        }
    }
}

#[test]
fn test_stream_json_pretty_object_propagates_write_error() {
    // A write failure while streaming an object field's value (not the
    // key or punctuation around it) must propagate out of the recursive
    // call rather than being silently swallowed.
    let mut map = IndexMap::new();
    map.insert(
        "a".to_string(),
        OwnedValue::String("boom".to_string().into()),
    );
    let mut out = FailOnMarker { marker: "boom" };
    let result = OwnedValue::Object(map.into()).stream_json(
        &mut out,
        IndentSpec::spaces(2),
        false,
        JsonConvention::Preserve,
    );
    assert!(result.is_err());
}

/// A [`core::fmt::Write`] that fails on its `fail_after`-th call to
/// `write_str`, counting every call it sees regardless of outcome --
/// used to prove an early write failure actually *stops* traversal
/// instead of just being ignored by the caller.
struct FailAfterNCalls {
    calls: usize,
    fail_after: usize,
}

impl core::fmt::Write for FailAfterNCalls {
    fn write_str(&mut self, _s: &str) -> core::fmt::Result {
        self.calls += 1;
        if self.calls > self.fail_after {
            Err(core::fmt::Error)
        } else {
            Ok(())
        }
    }
}

/// #931: the `Object` arm used to unconditionally collect every
/// key/value pair into a `Vec` before writing anything, even when
/// `sort_keys` is `false` and nothing needs reordering -- so an early
/// write failure (e.g. `PreviewSink`'s truncation budget, the actual
/// caller `describe()`/`dump_truncated()` always uses) still paid an
/// O(n) allocation+copy over the *whole* object first before the
/// failure was ever observed. Fixed by only collecting into a `Vec`
/// when `sort_keys` is `true`; the unsorted path now consumes
/// `obj.iter()` directly via the shared `write_object_entries` helper.
///
/// This doesn't directly measure the removed allocation (a unit test
/// can't assert "no O(n) Vec was built" without instrumentation), but
/// it does pin the refactor's correctness: an early write failure on
/// the unsorted path still propagates via a handful of `write_str`
/// calls, not one per entry of a 100,000-entry object -- if a future
/// change routed the unsorted path back through an eager
/// `entries.into_iter()` collected up front, this would still pass
/// (the collect itself doesn't call `write_str`), so it's a guard
/// against `write_object_entries` itself losing its early-`Err`
/// propagation, not a full performance regression test.
#[test]
fn test_stream_json_unsorted_object_stops_at_first_write_failure_931() {
    let mut map = IndexMap::new();
    for i in 0..100_000 {
        map.insert(format!("k{i}"), OwnedValue::Int(i));
    }
    let mut out = FailAfterNCalls {
        calls: 0,
        fail_after: 5,
    };
    let result = OwnedValue::Object(map.into()).stream_json(
        &mut out,
        IndentSpec::COMPACT,
        false,
        JsonConvention::Preserve,
    );
    assert!(result.is_err());
    assert!(out.calls <= 20, "calls: {}", out.calls);
}

/// #963 review companion to the test above: the `sort_keys=true`
/// branch (`ObjectEntries::Sorted`) must propagate an early write
/// failure through `write_object_entries`'s shared loop just as
/// reliably as the unsorted branch does -- the sorted path's `Vec`
/// collect happens unconditionally either way (sorting genuinely needs
/// every key), so this isn't guarding the same O(n)-avoidance property
/// the test above pins, only that the write loop itself still stops at
/// the first failing `write_str` once writing starts, regardless of
/// which `ObjectEntries` variant is driving it.
#[test]
fn test_stream_json_sorted_object_stops_at_first_write_failure_963() {
    let mut map = IndexMap::new();
    for i in 0..1_000 {
        map.insert(format!("k{i}"), OwnedValue::Int(i));
    }
    let mut out = FailAfterNCalls {
        calls: 0,
        fail_after: 5,
    };
    let result = OwnedValue::Object(map.into()).stream_json(
        &mut out,
        IndentSpec::COMPACT,
        true,
        JsonConvention::Preserve,
    );
    assert!(result.is_err());
    assert!(out.calls <= 20, "calls: {}", out.calls);
}

// The `sort_keys` (`-S`) parameter was threaded through
// `stream_owned_value_json_with`/`stream_owned_value_yaml` in #746, but
// nothing exercised its actual sort branch: the M2 CLI fast path only
// ever reaches these `OwnedValue` streamers via `GenericResult::Owned`/
// `ManyOwned`/`One`/`Many`, and no existing test carried a
// multi-key object through one of those with `sort_keys: true`.
#[test]
fn test_stream_json_object_sorts_keys() {
    let mut map = IndexMap::new();
    map.insert("b".to_string(), OwnedValue::Int(1));
    map.insert("a".to_string(), OwnedValue::Int(2));
    let mut buf = String::new();
    OwnedValue::Object(map.into())
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            true,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert_eq!(buf, "{\"a\":2,\"b\":1}");
}

#[test]
fn test_stream_yaml_empty_object() {
    let mut buf = String::new();
    OwnedValue::Object(IndexMap::new().into())
        .stream_yaml(&mut buf, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(buf, "{}");
}

#[test]
fn test_stream_yaml_array_flow_style_multiple_elements() {
    let mut buf = String::new();
    OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)])
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "[1, 2]");
}

#[test]
fn test_stream_yaml_array_block_style_nested_container() {
    // Covers the "nested containers render in real yq's compact form"
    // branch (#785), distinct from the plain-scalar-element branch
    // `test_stream_array`-style tests already exercise.
    let mut buf = String::new();
    OwnedValue::Array(
        vec![
            OwnedValue::array_from(vec![OwnedValue::Int(1)]),
            OwnedValue::Int(2),
        ]
        .into(),
    )
    .stream_yaml(&mut buf, IndentSpec::spaces(2), false)
    .unwrap();
    assert_eq!(buf, "- - 1\n- 2");
}

#[test]
fn test_stream_yaml_object_flow_style_sorts_keys() {
    let mut map = IndexMap::new();
    map.insert("b".to_string(), OwnedValue::Int(1));
    map.insert("a".to_string(), OwnedValue::Int(2));
    let mut buf = String::new();
    OwnedValue::Object(map.clone().into())
        .stream_yaml(&mut buf, IndentSpec::COMPACT, true)
        .unwrap();
    assert_eq!(buf, "{a: 2, b: 1}");

    // `sort_keys: false` skips the `sort_by` call above but shares the
    // rest of this function -- covers that branch too.
    buf.clear();
    OwnedValue::Object(map.into())
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(buf, "{b: 1, a: 2}");
}

#[test]
fn test_stream_yaml_object_block_style_sorts_keys_with_nested_and_scalar_values() {
    // Sorts "b" before "a" out of insertion order, and covers both the
    // nested-container-gets-its-own-line branch (key "a") and the
    // plain-scalar-value branch (key "b") in the same pass.
    let mut map = IndexMap::new();
    map.insert("b".to_string(), OwnedValue::Int(1));
    let mut nested = IndexMap::new();
    nested.insert("x".to_string(), OwnedValue::Int(9));
    map.insert("a".to_string(), OwnedValue::Object(nested.into()));
    let mut buf = String::new();
    OwnedValue::Object(map.into())
        .stream_yaml(&mut buf, IndentSpec::spaces(2), true)
        .unwrap();
    assert_eq!(buf, "a:\n  x: 9\nb: 1");
}

#[test]
fn test_is_falsy() {
    assert!(OwnedValue::Null.is_falsy());
    assert!(OwnedValue::Bool(false).is_falsy());
    assert!(!OwnedValue::Bool(true).is_falsy());
    assert!(!OwnedValue::Int(0).is_falsy());
    assert!(!OwnedValue::String(String::new().into()).is_falsy());
}

/// `depth` levels of single-element array nesting: `[[[...[null]...]]]`.
/// Mirrors `value.rs`/`eval.rs`'s own `linear_array_nest` helper (#1005).
fn linear_array_nest(depth: usize) -> OwnedValue {
    let mut v = OwnedValue::Null;
    for _ in 0..depth {
        v = OwnedValue::array_from(vec![v]);
    }
    v
}

/// #1021: `stream_owned_value_json_with` (backs `stream_json`/`syq -o
/// json`, and `stream_owned_value_json_jq`'s error-message convention)
/// had no depth guard at all before this issue.
#[test]
fn stream_owned_value_json_with_panics_past_nesting_depth_limit_1021() {
    use crate::jq::value::MAX_VALUE_TREE_DEPTH;

    let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
    let mut buf = String::new();
    under
        .stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
        .unwrap();
    assert!(!buf.is_empty(), "{buf:?}");

    let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut buf = String::new();
        over.stream_json(
            &mut buf,
            IndentSpec::COMPACT,
            false,
            JsonConvention::Preserve,
        )
    }));
    assert!(
        result.is_err(),
        "stream_owned_value_json_with should panic at MAX_VALUE_TREE_DEPTH"
    );
}

/// #1183: `@yaml` and the CLI's YAML output share one renderer, so for
/// every value the two documents agree except where `@yaml` deliberately
/// differs (a root string -- see
/// [`owned_value_to_yaml_format`]). A fifth copy of the renderer cannot
/// appear without this failing.
#[test]
fn at_yaml_agrees_with_the_cli_streamer_1183() {
    let values = [
        OwnedValue::Null,
        OwnedValue::Bool(true),
        OwnedValue::Int(5),
        OwnedValue::Array(Vec::new().into()),
        OwnedValue::Array(
            vec![
                OwnedValue::Int(1),
                OwnedValue::String("a: b".into()),
                OwnedValue::Array(vec![OwnedValue::Null].into()),
            ]
            .into(),
        ),
    ];
    for value in &values {
        let mut cli = String::new();
        value
            .stream_yaml(
                &mut cli,
                IndentSpec {
                    width: 2,
                    unit: ' ',
                },
                false,
            )
            .unwrap();
        cli.push('\n');
        assert_eq!(owned_value_to_yaml_format(value), cli, "{value:?}");
    }
}

/// #1021: `stream_owned_value_yaml` (backs `stream_yaml`/`yq`'s default
/// output) had no depth guard at all before this issue.
#[test]
fn stream_owned_value_yaml_panics_past_nesting_depth_limit_1021() {
    use crate::jq::value::MAX_VALUE_TREE_DEPTH;

    let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
    let mut buf = String::new();
    under
        .stream_yaml(&mut buf, IndentSpec::COMPACT, false)
        .unwrap();
    assert!(!buf.is_empty(), "{buf:?}");

    let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut buf = String::new();
        over.stream_yaml(&mut buf, IndentSpec::COMPACT, false)
    }));
    assert!(
        result.is_err(),
        "stream_owned_value_yaml should panic at MAX_VALUE_TREE_DEPTH"
    );
}
