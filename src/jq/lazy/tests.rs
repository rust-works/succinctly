use super::super::document::DocumentCursor;
use super::*;

/// #3000: `JqValue` is the *output* representation -- `jq_runner`'s
/// the CLI's output path turned every materialized result into one through
/// [`JqValue::try_from_owned`], which walks the `OwnedValue` tree
/// object by object, freeing each source map and immediately allocating
/// the `JqValue` one. The two maps' `entries` buffers are
/// `capacity * (8 + size_of::<String>() + size_of::<V>())` bytes, so
/// while `OwnedValue` was 72 and `JqValue` was 72 those two chunk sizes
/// were *identical* and the allocator recycled every freed chunk: peak
/// RSS tracked live heap.
///
/// Boxing only `OwnedValue`'s map broke that. Measured with valgrind
/// DHAT on `wide_10mb | to_entries` (7950X), the first form of #3000
/// held **15% less** live heap at peak (454 MB vs 533 MB) and **23%
/// more** RSS, because per two-key entry object it freed
/// `[table 64][entries 208][box 80]` and asked for
/// `[table 64][entries 320]`: nothing freed fit anything requested,
/// ~290 bytes of hole per entry, ~220 MB over 763k entries.
///
/// So this size is not cosmetic -- it is half of a *pair* that has to
/// stay as close as the two enums' own contents allow. The derivation:
///
/// - `Object(ObjectMapOf<Self>)` is two pointers, 16 bytes (the map's, and since #1344 the
///   repeated-key side list's -- in the handle, so the map's heap block is unchanged).
/// - `Cursor(JsonCursor<'a, W>)` is 32: `text: &[u8]` (16) +
///   `index: &JsonIndex<W>` (8) + `bp_pos: usize` (8).
/// - `LazyKeysArray { fields: JsonFields<'a, W>, collapse: bool }` is
///   also 32 + 1 -> 40: `JsonFields` is `Option<JsonCursor>`, which is
///   32 because it already spent `JsonCursor`'s single niche (a
///   reference's niche is the one value 0) on its own `None`.
/// - Nothing is left for `JqValue`'s own 11-way discriminant to hide
///   in, so the enum is `32 + tag` rounded to **40**.
///
/// **32 is therefore unreachable here** without boxing `Cursor`, which
/// is the lazy path's entire reason to exist. 40 leaves an 8-byte
/// residual against `OwnedValue`'s 32: the `table` and the box recycle
/// exactly, and only the `entries` buffer still steps one allocator bin
/// (208 freed, 224 wanted for a two-key object). The measured effect of
/// closing the rest is in the PR and in #3000's corrected comment.
/// Re-pinning this number means re-doing that measurement.
///
/// Same 64-bit gate as the crate's other exact-size pins. #2999 made
/// both `Object` arms refcounted and `OwnedValue::Array` one pointer too;
/// neither moves either width (the pointer is still 8 bytes, `Cursor`
/// still 32).
#[test]
#[cfg(target_pointer_width = "64")]
fn jq_value_width_tracks_owned_value_3000() {
    assert_eq!(
        core::mem::size_of::<JqValue<'_, alloc::vec::Vec<u64>>>(),
        40,
        "size_of::<JqValue>() moved -- it is the output representation \
             try_from_owned allocates per object, and its distance from \
             size_of::<OwnedValue>() is what decides whether the allocator can \
             recycle. See #3000 before re-pinning."
    );
    // The residual the boxing could not remove, asserted rather than
    // described, so a future change that closes it (or widens it) has to
    // come here and say so.
    assert_eq!(
        core::mem::size_of::<JqValue<'_, alloc::vec::Vec<u64>>>()
            - core::mem::size_of::<OwnedValue>(),
        8,
        "the JqValue/OwnedValue width gap moved; see this test's derivation"
    );
}

/// #3009: [`OwnedValue::check_tree_depth`] stands in for the depth rejection
/// [`JqValue::try_from_owned`] gives while it rebuilds an owned result. The two must agree
/// exactly -- not merely "both reject deep trees" -- because the CLI's identity route still
/// reports a document-derived input through the first, with the message the second gives
/// (#5554 removed the same check for a value the program built, which jq's writers print).
///
/// Swept either side of the ceiling in both container shapes: an
/// off-by-one here is invisible until a 383-deep value is wrongly
/// suppressed or a 384-deep one is wrongly printed as a partial prefix.
#[test]
fn check_tree_depth_matches_try_from_owned_3009() {
    use crate::jq::value::MAX_VALUE_TREE_DEPTH;

    fn array_nest(depth: usize) -> OwnedValue {
        let mut v = OwnedValue::Int(0);
        for _ in 0..depth {
            v = OwnedValue::array_from(alloc::vec![v]);
        }
        v
    }

    fn object_nest(depth: usize) -> OwnedValue {
        let mut v = OwnedValue::Int(0);
        for _ in 0..depth {
            v = OwnedValue::object_from([("k".to_string(), v)]);
        }
        v
    }

    for build in [
        array_nest as fn(usize) -> OwnedValue,
        object_nest as fn(usize) -> OwnedValue,
    ] {
        for depth in [
            0,
            1,
            MAX_VALUE_TREE_DEPTH - 2,
            MAX_VALUE_TREE_DEPTH - 1,
            MAX_VALUE_TREE_DEPTH,
            MAX_VALUE_TREE_DEPTH + 1,
        ] {
            let value = build(depth);
            let checked = value.check_tree_depth().err().map(|e| e.to_string());
            let rebuilt = JqValue::<'_, alloc::vec::Vec<u64>>::try_from_owned(value)
                .err()
                .map(|e| e.to_string());
            assert_eq!(
                checked, rebuilt,
                "check_tree_depth and try_from_owned disagree at nesting depth {depth}"
            );
        }
    }
}

/// #3009 sibling: the sweep above proves the two agree, but both could
/// agree on the wrong ceiling. Pin the boundary itself -- a value nested
/// exactly to the limit passes, one level more does not, and the message
/// is the shared one the CLI's diagnostic is asserted against.
#[test]
fn check_tree_depth_boundary_is_max_value_tree_depth_3009() {
    use crate::jq::value::MAX_VALUE_TREE_DEPTH;

    let mut at_limit = OwnedValue::Int(0);
    for _ in 0..MAX_VALUE_TREE_DEPTH - 1 {
        at_limit = OwnedValue::array_from(alloc::vec![at_limit]);
    }
    assert!(at_limit.check_tree_depth().is_ok());

    let past_limit = OwnedValue::array_from(alloc::vec![at_limit]);
    let err = past_limit
        .check_tree_depth()
        .expect_err("one level past the ceiling must be rejected");
    assert_eq!(
        err.to_string(),
        crate::jq::value::nesting_depth_exceeded_message(MAX_VALUE_TREE_DEPTH)
    );
}

/// #2868: these real JSON cursors must preserve source spelling on
/// both walks. Include jq's accepted non-RFC spellings, overflow and
/// underflow, rather than only ordinary i64 inputs.
#[test]
fn cursor_materializers_preserve_number_spellings_2868() {
    use crate::json::JsonIndex;
    for literal in [
        "0",
        "-0",
        "-0.0",
        "1.2300",
        "4e4",
        "1E+009",
        "1e999",
        "-1e999",
        "1e-999",
        "9223372036854775808",
        "18446744073709551616",
        "2.7293109604053567083",
        "007",
        "007.500",
        "007e5",
        ".5",
        "-.5",
        "1.e999",
        "-1.e5",
    ] {
        let index = JsonIndex::build(literal.as_bytes());
        let cursor = index.root(literal.as_bytes());
        assert!(!cursor.canonicalize_numbers());
        for owned in [
            cursor_to_owned(&cursor).unwrap(),
            try_cursor_to_owned(&cursor).unwrap(),
            super::super::eval_generic::to_owned_cursor::<JqSemantics, _>(&cursor).unwrap(),
        ] {
            let OwnedValue::NumberLiteral(_, spelling) = owned else {
                panic!("{literal}: expected a source-backed number, got {owned:?}");
            };
            assert_eq!(&*spelling, literal);
        }
    }
}

/// #5864: the no-text-range fallback of a `LazyKeysArray` key raises on a key that will not
/// decode (a bad escape, invalid UTF-8) rather than writing `""`, and writes a key that
/// decodes as the quoted, escaped JSON string. The branch itself is unreachable through a
/// semi-index (every string-token key has a text range), so the helper is exercised directly.
#[test]
fn key_without_text_range_raises_when_it_will_not_decode_5864() {
    use crate::json::JsonIndex;
    let decode = |json: &[u8]| {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let mut out = String::new();
        write_key_decoded(&mut out, &cursor.value()).map(|()| out)
    };
    assert_eq!(decode(br#""a\u00e9\n""#), Ok("\"a\u{e9}\\n\"".to_string()));
    assert_eq!(decode(br#""bad\q""#), Err(core::fmt::Error));
    assert_eq!(decode(b"\"\xff\""), Err(core::fmt::Error));
    assert_eq!(decode(b"123"), Err(core::fmt::Error));
}

/// #2868: compare complete results, including nested containers,
/// duplicate keys and errors, before replacing either traversal.
#[test]
fn cursor_materializers_agree_on_values_and_errors_2868() {
    use crate::json::JsonIndex;
    let values: &[&[u8]] = &[
        b"null",
        b"true",
        b"false",
        br#""escaped\n\u00e9""#,
        br#"[1.2300,{"a":[null,true,"x"],"a":[-0,1e999]}]"#,
        br#"{"bad\q":1,"ok":[.5,007,1.e999]}"#,
    ];
    for json in values {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let expected = try_cursor_to_owned(&cursor).unwrap();
        assert_eq!(cursor_to_owned(&cursor).unwrap(), expected, "{json:?}");
        assert_eq!(
            super::super::eval_generic::to_owned_cursor::<JqSemantics, _>(&cursor).unwrap(),
            expected,
            "{json:?}"
        );
    }
    let malformed: &[&[u8]] = &[
        b"[,]",
        b"[1,]",
        b"[1 2]",
        b"{,}",
        br#"{"a":1,}"#,
        br#"{"a" 1}"#,
        b"{123:1}",
        br#"{"a"}"#,
        b"[xyz123]",
        br#"["bad\q"]"#,
        b"[\"\xff\"]",
    ];
    for json in malformed {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let expected = try_cursor_to_owned(&cursor).unwrap_err();
        assert!(expected.is_decode_failure(), "{json:?}: {expected:?}");
        for actual in [
            cursor_to_owned(&cursor).unwrap_err(),
            super::super::eval_generic::to_owned_cursor::<JqSemantics, _>(&cursor).unwrap_err(),
        ] {
            assert_eq!(actual.message, expected.message, "{json:?}");
            assert_eq!(actual.is_decode_failure(), expected.is_decode_failure());
        }
    }
}

/// #2868: raw-byte conversion restores the reindex bridge's non-finite
/// values. Calling the generic scalar fallback here would lose them.
#[test]
fn lazy_cursor_materialization_restores_bridge_numbers_2868() {
    use super::super::eval::JqSemantics;
    use crate::json::JsonIndex;
    let source = OwnedValue::Array(
        vec![
            OwnedValue::Float(f64::NAN),
            OwnedValue::Float(f64::INFINITY),
            OwnedValue::Float(f64::NEG_INFINITY),
            // #2902 now bridges finite computed floats with a private token.
            OwnedValue::Float(2e16),
            OwnedValue::Float(-0.0),
        ]
        .into(),
    )
    .to_json_for_reindex::<JqSemantics>()
    .unwrap();
    let index = JsonIndex::build_reindex(source.as_bytes());
    let cursor = index.root(source.as_bytes());
    for owned in [
        cursor_to_owned(&cursor).unwrap(),
        try_cursor_to_owned(&cursor).unwrap(),
    ] {
        let OwnedValue::Array(values) = owned else {
            panic!("expected an array")
        };
        assert_eq!(values.len(), 5);
        assert!(matches!(values[0], OwnedValue::Float(f) if f.is_nan()));
        assert!(matches!(values[1], OwnedValue::Float(f) if f == f64::INFINITY));
        assert!(matches!(values[2], OwnedValue::Float(f) if f == f64::NEG_INFINITY));
        assert!(matches!(values[3], OwnedValue::Float(f) if f == 2e16));
        assert!(matches!(values[4], OwnedValue::Float(f) if f.to_bits() == (-0.0f64).to_bits()));
    }
}

/// #2868: both cursor materializers agree on a trailing dot without an
/// exponent. They took the raw-number parser's plain Float fallback until
/// #6052, which keeps the digits as a literal instead (jq prints
/// `100000000000000000000` for this token); the value and its text are
/// pinned here.
#[test]
fn lazy_cursor_materialization_reads_a_trailing_dot_as_an_integer_literal_2868() {
    use crate::json::JsonIndex;
    let json = br"[100000000000000000000.]";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    for owned in [
        cursor_to_owned(&cursor).unwrap(),
        try_cursor_to_owned(&cursor).unwrap(),
    ] {
        let OwnedValue::Array(values) = owned else {
            panic!("expected an array")
        };
        assert_eq!(values.len(), 1);
        assert_eq!(values[0].as_f64(), Some(1e20));
        assert_eq!(
            values[0].number_str().as_deref(),
            Some("100000000000000000000")
        );
    }
}

/// #2868: the depth ceiling agrees, but the three existing boundary
/// contracts deliberately differ: panic, catchable error, decode error.
#[test]
fn cursor_materializers_keep_depth_error_contracts_2868() {
    use super::super::eval_generic::{to_owned_cursor, MAX_NESTING_DEPTH};
    use crate::json::JsonIndex;
    for depth in [
        MAX_NESTING_DEPTH - 1,
        MAX_NESTING_DEPTH,
        MAX_NESTING_DEPTH + 1,
    ] {
        let json = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
        let index = JsonIndex::build(json.as_bytes());
        let cursor = index.root(json.as_bytes());
        // #6631: the ceiling counts containers, so a document of exactly 256 is read.
        if depth <= MAX_NESTING_DEPTH {
            assert_eq!(try_cursor_to_owned(&cursor).unwrap().to_json(), json);
            assert_eq!(cursor_to_owned(&cursor).unwrap().to_json(), json);
            assert_eq!(
                to_owned_cursor::<JqSemantics, _>(&cursor)
                    .unwrap()
                    .to_json(),
                json
            );
        } else {
            let checked = try_cursor_to_owned(&cursor).unwrap_err();
            let generic = to_owned_cursor::<JqSemantics, _>(&cursor).unwrap_err();
            assert_eq!(checked.message, generic.message);
            assert!(!checked.is_decode_failure());
            assert!(generic.is_decode_failure());
            assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                cursor_to_owned(&cursor)
            }))
            .is_err());
        }
    }
}

#[test]
fn test_constructors() {
    let null: JqValue<'_, Vec<u64>> = JqValue::null();
    assert!(null.is_null());

    let b: JqValue<'_, Vec<u64>> = JqValue::bool(true);
    assert_eq!(b.as_bool(), Some(true));

    let n: JqValue<'_, Vec<u64>> = JqValue::int(42);
    assert_eq!(n.as_i64(), Some(42));

    let f: JqValue<'_, Vec<u64>> = JqValue::float(2.5);
    assert!((f.as_f64().unwrap() - 2.5).abs() < f64::EPSILON);

    let s: JqValue<'_, Vec<u64>> = JqValue::string("hello");
    assert_eq!(
        s.as_str().map(alloc::borrow::Cow::into_owned),
        Some("hello".to_string())
    );
}

#[test]
fn test_type_name() {
    let null: JqValue<'_, Vec<u64>> = JqValue::null();
    assert_eq!(null.type_name(), "null");

    let b: JqValue<'_, Vec<u64>> = JqValue::bool(true);
    assert_eq!(b.type_name(), "boolean");

    let n: JqValue<'_, Vec<u64>> = JqValue::int(42);
    assert_eq!(n.type_name(), "number");

    let f: JqValue<'_, Vec<u64>> = JqValue::float(2.5);
    assert_eq!(f.type_name(), "number");

    let s: JqValue<'_, Vec<u64>> = JqValue::string("hello");
    assert_eq!(s.type_name(), "string");

    let arr: JqValue<'_, Vec<u64>> = JqValue::empty_array();
    assert_eq!(arr.type_name(), "array");

    let obj: JqValue<'_, Vec<u64>> = JqValue::empty_object();
    assert_eq!(obj.type_name(), "object");
}

#[test]
fn test_truthy() {
    let null: JqValue<'_, Vec<u64>> = JqValue::null();
    assert!(!null.is_truthy());

    let false_val: JqValue<'_, Vec<u64>> = JqValue::bool(false);
    assert!(!false_val.is_truthy());

    let true_val: JqValue<'_, Vec<u64>> = JqValue::bool(true);
    assert!(true_val.is_truthy());

    // In jq, 0 is truthy!
    let zero: JqValue<'_, Vec<u64>> = JqValue::int(0);
    assert!(zero.is_truthy());

    // Empty string is truthy in jq
    let empty: JqValue<'_, Vec<u64>> = JqValue::string("");
    assert!(empty.is_truthy());

    // Empty array is truthy in jq
    let arr: JqValue<'_, Vec<u64>> = JqValue::empty_array();
    assert!(arr.is_truthy());
}

#[test]
fn test_length() {
    let null: JqValue<'_, Vec<u64>> = JqValue::null();
    assert_eq!(null.length(), Some(0));

    let s: JqValue<'_, Vec<u64>> = JqValue::string("hello");
    assert_eq!(s.length(), Some(5));

    let unicode: JqValue<'_, Vec<u64>> = JqValue::string("héllo");
    assert_eq!(unicode.length(), Some(5));

    let arr: JqValue<'_, Vec<u64>> = JqValue::array(vec![JqValue::int(1), JqValue::int(2)]);
    assert_eq!(arr.length(), Some(2));

    // Numbers don't have length
    let n: JqValue<'_, Vec<u64>> = JqValue::int(42);
    assert_eq!(n.length(), None);
}

#[test]
fn test_materialize() {
    let arr: JqValue<'_, Vec<u64>> = JqValue::array(vec![
        JqValue::int(1),
        JqValue::string("hello"),
        JqValue::null(),
    ]);

    let owned = arr.materialize().unwrap();
    match owned {
        OwnedValue::Array(items) => {
            assert_eq!(items.len(), 3);
            assert_eq!(items[0], OwnedValue::Int(1));
            assert_eq!(items[1], OwnedValue::String("hello".to_string().into()));
            assert_eq!(items[2], OwnedValue::Null);
        }
        _ => panic!("expected array"),
    }
}

#[test]
fn test_from_literal() {
    let lit = Literal::Int(42);
    let val: JqValue<'_, Vec<u64>> = JqValue::from_literal(&lit);
    assert_eq!(val.as_i64(), Some(42));

    let lit = Literal::String("hello".into());
    let val: JqValue<'_, Vec<u64>> = JqValue::from_literal(&lit);
    assert_eq!(
        val.as_str().map(alloc::borrow::Cow::into_owned),
        Some("hello".to_string())
    );

    // #1035: a filter-literal number keeps its own source spelling
    // through this construction path too, same as the eval.rs/
    // eval_generic.rs sibling conversions.
    let lit = Literal::number_literal("1.500".to_string());
    let val: JqValue<'_, Vec<u64>> = JqValue::from_literal(&lit);
    assert!(matches!(val, JqValue::NumberLiteral(ref s) if s.as_ref() == "1.500"));
    assert_eq!(val.as_f64(), Some(1.5));
}

/// #3309: a parsed NaN's literal text is `null`, jq's printing, not a
/// spelling -- both constructors must hand back the NaN itself rather
/// than defer a parse of that text into a `null`.
#[test]
fn test_nan_instance_stays_a_nan_3309() {
    let instance = OwnedValue::fresh_nan_instance(false);
    let OwnedValue::NumberLiteral(repr, text) = instance.clone() else {
        panic!("a NaN instance is a literal"); // patchcov: coverage tolerate-line reason="failure message for the shape the test asserts"
    };
    let from_literal: JqValue<'_, Vec<u64>> =
        JqValue::from_literal(&Literal::NumberLiteral(repr, text.to_string()));
    let from_owned: JqValue<'_, Vec<u64>> = JqValue::from_owned(instance);
    for val in [from_literal, from_owned] {
        assert!(val.as_f64().is_some_and(f64::is_nan), "{val:?}");
        assert_eq!(val.type_name(), "number");
        assert!(matches!(val.materialize(), Ok(OwnedValue::Float(f)) if f.is_nan()));
    }
}

/// #1098/#1247: sibling of `eval_generic::to_owned`'s own regression
/// test -- `JsonIndex::build`'s semi-index scan finds string
/// quote/escape boundaries without decoding/validating what's between
/// them, so invalid UTF-8 inside a string span indexes fine and only
/// surfaces once `materialize`/`into_owned` reaches
/// `JsonString::as_str()`.
///
/// This test used to assert the *degrade* -- an empty string, which is
/// worse than the `null` its `eval_generic` sibling produced, because
/// `""` is a perfectly ordinary value that compares, sorts and prints
/// as real data. #1247 made both raise instead.
#[test]
fn test_materialize_errors_on_decode_failure_1247() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"{\"a\": \"\xff\xfe\"}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val = JqValue::from_cursor(cursor);
    let err = val
        .materialize()
        .expect_err("an undecodable string must not materialize");
    assert!(
        err.message.contains("invalid UTF-8"),
        "message: {}",
        err.message
    );
    // `into_owned` is a separate walk of the same tree; it must agree.
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(index.root(json));
    assert!(val.into_owned().is_err());
}

/// #2211 code review: `cursor_to_owned_at_depth`'s `Array` arm never
/// validated *any* element delimiter at all -- unlike its `Object` arm
/// neighbor, which already had the #1956/#1677 `key_delimiter_ok`/
/// `value_delimiter_ok` check. `[1 2, 3]` is missing the comma between
/// its first two (real) elements.
///
/// No CLI-level test accompanies this: `-e`/`--exit-status` (the flag
/// that forces `.materialize()` at all) still always prints its result
/// through `write_output_jq_value`/`print_json` afterward regardless of
/// what `.materialize()` found, and `print_json`'s own independent
/// #1643/#1676 checks catch this document too -- confirmed live against
/// the pre-fix binary (`git stash`) that `succinctly jq -e -c '...'`
/// already rejected every one of this test's inputs before this fix,
/// via that unrelated, redundant check rather than this function's own
/// validation. Calling `materialize`/`into_owned` directly is the only
/// way to exercise this function's own gap in isolation.
#[test]
fn materialize_raises_on_missing_delimiter_between_array_elements_2211() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"[1 2, 3]";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val = JqValue::from_cursor(cursor);
    let err = val
        .materialize()
        .expect_err("a missing comma between two real elements is not JSON");
    assert!(
        err.message.contains("Invalid JSON text"),
        "message: {}",
        err.message
    );

    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(index.root(json));
    assert!(val.into_owned().is_err(), "into_owned must agree");
}

/// #2211: a stray `,` with no real child at all (`[,]`, `{,}`) left
/// both the array loop (which now validates a *real* element's own
/// preceding delimiter, added by this same fix) and the pre-existing
/// object loop (which validates a real field's own key/value
/// delimiters) with nothing to check a delimiter against, since neither
/// loop body ever ran -- the same "no real child to check against" gap
/// #2211's `eval_generic::to_owned_cursor_at_depth` fix closed via
/// `DocumentCursor::container_gap_ok`, needed again here for this
/// independent materializer.
#[test]
fn materialize_raises_on_stray_comma_in_empty_containers_2211() {
    use crate::json::JsonIndex;

    for json in [b"[,]".as_slice(), b"{,}".as_slice()] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let val = JqValue::from_cursor(cursor);
        let err = val
            .materialize()
            .expect_err("a stray comma in an apparently-empty container is not JSON");
        assert!(
            err.message.contains("Invalid JSON text"),
            "{json:?}: message: {}",
            err.message
        );

        let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(index.root(json));
        assert!(val.into_owned().is_err(), "{json:?}: into_owned must agree");
    }
}

/// #2358: a stray `,` *after* a real last child (`[1,]`, `{"a":1,}`,
/// #2243) now raises here too -- this materializer always holds a real
/// cursor, at every depth including the true top level (unlike
/// `eval_generic::to_owned_at_depth`'s bare-value entry point), so
/// swapping its old `container_gap_ok`-only check for the shared
/// `container_tail_gap_ok` closes the gap the STYLE-0013 comment this
/// replaced used to defer to this issue, with no residual "top level
/// stays unchecked" caveat the way `eval_generic.rs`'s fix has to carry.
/// Confirmed live against `/usr/bin/jq` 1.7.1: both exit 5.
#[test]
fn materialize_raises_on_trailing_comma_after_last_child_2358() {
    use crate::json::JsonIndex;

    for json in [b"[1,]".as_slice(), br#"{"a":1,}"#.as_slice()] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let val = JqValue::from_cursor(cursor);
        let err = val
            .materialize()
            .expect_err("a stray trailing comma after a real last child is not JSON");
        assert!(
            err.message.contains("Invalid JSON text"),
            "{json:?}: message: {}",
            err.message
        );

        let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(index.root(json));
        assert!(val.into_owned().is_err(), "{json:?}: into_owned must agree");
    }
}

/// #2211: well-formed arrays/objects (including genuinely empty ones,
/// which must still materialize as `[]`/`{}` rather than being caught
/// by either new check above) are unaffected.
#[test]
fn materialize_wellformed_containers_unaffected_2211() {
    use crate::json::JsonIndex;

    for (json, expected) in [
        (b"[]".as_slice(), OwnedValue::array()),
        (b"{}".as_slice(), OwnedValue::Object(IndexMap::new().into())),
        (
            b"[1,2,3]".as_slice(),
            OwnedValue::Array(
                vec![
                    OwnedValue::from_number_literal::<JqSemantics>("1"),
                    OwnedValue::from_number_literal::<JqSemantics>("2"),
                    OwnedValue::from_number_literal::<JqSemantics>("3"),
                ]
                .into(),
            ),
        ),
    ] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let val = JqValue::from_cursor(cursor);
        assert_eq!(
            val.materialize().unwrap(),
            expected,
            "{json:?}: materialize"
        );

        let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(index.root(json));
        assert_eq!(val.into_owned().unwrap(), expected, "{json:?}: into_owned");
    }
}

/// #1247 used to raise here; #1642 preserves instead, matching
/// `length`/`keys_unsorted`/`.` -- an undecodable *key* must never drop
/// its whole field silently (#1247's original fix), but nor should it
/// make the object unusable when every other route already tolerates
/// it.
#[test]
fn test_materialize_preserves_object_key_decode_failure_1642() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"{\"\xff\xfe\": 1}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val = JqValue::from_cursor(cursor);
    let owned = val
        .materialize()
        .expect("an undecodable key is preserved, not raised on (#1642)");
    assert_eq!(
        owned,
        OwnedValue::Object(
            IndexMap::from([(
                "\u{FFFD}\u{FFFD}".to_string(),
                OwnedValue::from_number_literal::<JqSemantics>("1")
            )])
            .into()
        )
    );
}

#[test]
fn test_cursor_raw_bytes_simple_number() {
    use crate::json::JsonIndex;

    // Just a number
    let json = br"4e4";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);

    let val = JqValue::from_cursor(cursor);
    let bytes = val.raw_bytes();
    assert!(
        bytes.is_some(),
        "raw_bytes should return Some for simple number"
    );
    assert_eq!(bytes.unwrap(), json.as_slice());
}

#[test]
fn test_write_json_preserves_cursor_format() {
    use crate::json::JsonIndex;

    // JSON with exponential notation that would be reformatted if parsed
    let json = br"4e4";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);

    let val = JqValue::from_cursor(cursor);
    let output = val.to_json_string();

    // Should preserve original format "4e4", not "40000"
    assert_eq!(output, "4e4");
}

#[test]
fn test_write_json_materialized() {
    // Materialized values serialize normally
    let arr: JqValue<'_, Vec<u64>> = JqValue::array(vec![
        JqValue::int(1),
        JqValue::string("hello"),
        JqValue::bool(true),
    ]);

    let output = arr.to_json_string();
    assert_eq!(output, r#"[1,"hello",true]"#);
}

#[test]
fn test_mixed_cursor_and_materialized() {
    use crate::json::JsonIndex;

    // Create a cursor value
    let json = br"4e4";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let cursor_val = JqValue::from_cursor(cursor);

    // Create a materialized value
    let computed_val: JqValue<'_, Vec<u64>> = JqValue::int(100);

    // Mix them in an array
    let arr = JqValue::array(vec![cursor_val, computed_val]);
    let output = arr.to_json_string();

    // cursor_val should preserve "4e4", computed_val is "100"
    assert_eq!(output, "[4e4,100]");
}

#[test]
fn test_jqvalue_object_constructor() {
    let obj: JqValue<'_, Vec<u64>> = JqValue::object([("a".to_string(), JqValue::Int(1))]);
    assert_eq!(obj.to_json_string(), r#"{"a":1}"#);
}

#[test]
fn test_jqvalue_array_into_owned() {
    let arr: JqValue<'_, Vec<u64>> = JqValue::Array(vec![JqValue::Int(1), JqValue::Int(2)]);
    assert_eq!(
        arr.into_owned().unwrap(),
        OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)])
    );
}

#[test]
fn test_jqvalue_float_json() {
    let f: JqValue<'_, Vec<u64>> = JqValue::Float(2.5);
    assert_eq!(f.to_json_string(), "2.5");
}

#[test]
fn test_jqvalue_number_literal_materialize_into_owned_and_write() {
    // `JqValue::NumberLiteral` is `OwnedValue::NumberLiteral`'s lazy-side
    // counterpart (built by `from_owned`, e.g. by the CLI's output
    // formatter).
    let owned = OwnedValue::from_number_literal::<JqSemantics>("1e100");

    // `materialize`/`into_owned` round-trip through `OwnedValue`, whose
    // own `to_json` reformats through jq's canonical algorithm (see
    // `format_number_jq_compat`) -- so both give jq's spelling.
    let via_materialize: JqValue<'_, Vec<u64>> = JqValue::from_owned(owned.clone());
    assert!(matches!(via_materialize, JqValue::NumberLiteral(_)));
    assert_eq!(via_materialize.materialize().unwrap().to_json(), "1E+100");

    let via_into_owned: JqValue<'_, Vec<u64>> = JqValue::from_owned(owned.clone());
    assert_eq!(via_into_owned.into_owned().unwrap().to_json(), "1E+100");

    // `write_json`/`to_json_string`, by contrast, is this module's
    // documented format-*preserving* serializer (see the module doc and
    // `test_write_json_preserves_cursor_format`'s `4e4` case) -- it
    // writes the source literal verbatim rather than jq's reformatting,
    // consistent with how it treats `RawNumber`/`Cursor`.
    let via_write: JqValue<'_, Vec<u64>> = JqValue::from_owned(owned);
    assert_eq!(via_write.to_json_string(), "1e100");
}

#[test]
fn test_jqvalue_number_literal_as_i64_and_as_f64() {
    // Builtins like skip(n; ...)/nth(n; ...)/parent(n) read a numeric
    // argument through as_i64()/as_f64() (or an equivalent match on
    // Int/Float); a NumberLiteral-typed argument (the common case once a
    // document number flows through) must resolve the same as a plain
    // Int/Float, not silently read as "not a number".
    let int_lit: JqValue<'_, Vec<u64>> =
        JqValue::from_owned(OwnedValue::from_number_literal::<JqSemantics>("2"));
    assert_eq!(int_lit.as_i64(), Some(2));
    assert_eq!(int_lit.as_f64(), Some(2.0));

    let float_lit: JqValue<'_, Vec<u64>> =
        JqValue::from_owned(OwnedValue::from_number_literal::<JqSemantics>("1.5"));
    assert_eq!(float_lit.as_i64(), None);
    assert_eq!(float_lit.as_f64(), Some(1.5));

    // An integral-valued Float repr (e.g. from "2.0") still converts to
    // i64, same as JqValue::Float's own integral-value branch above.
    let integral_float_lit: JqValue<'_, Vec<u64>> =
        JqValue::from_owned(OwnedValue::from_number_literal::<JqSemantics>("2.0"));
    assert_eq!(integral_float_lit.as_i64(), Some(2));
}

#[test]
fn test_jqvalue_raw_number_into_owned() {
    let raw: JqValue<'_, Vec<u64>> = JqValue::RawNumber(b"4e4");
    assert_eq!(raw.into_owned().unwrap().to_json(), "4E+4");
}

#[test]
fn test_jqvalue_raw_number_materialize() {
    let raw: JqValue<'_, Vec<u64>> = JqValue::RawNumber(b"4e4");
    assert_eq!(raw.materialize().unwrap().to_json(), "4E+4");
}

#[test]
fn test_jqvalue_lazy_index_range_type_name_and_length() {
    let empty: JqValue<'_, Vec<u64>> = JqValue::LazyIndexRange(0);
    assert_eq!(empty.type_name(), "array");
    assert_eq!(empty.length(), Some(0));

    let three: JqValue<'_, Vec<u64>> = JqValue::LazyIndexRange(3);
    assert_eq!(three.type_name(), "array");
    assert_eq!(three.length(), Some(3));
}

#[test]
fn test_jqvalue_lazy_index_range_materialize_and_into_owned() {
    let empty: JqValue<'_, Vec<u64>> = JqValue::LazyIndexRange(0);
    assert_eq!(empty.materialize().unwrap(), OwnedValue::array());

    let three: JqValue<'_, Vec<u64>> = JqValue::LazyIndexRange(3);
    assert_eq!(
        three.materialize().unwrap(),
        OwnedValue::Array(vec![OwnedValue::Int(0), OwnedValue::Int(1), OwnedValue::Int(2)].into())
    );

    let three: JqValue<'_, Vec<u64>> = JqValue::LazyIndexRange(3);
    assert_eq!(
        three.into_owned().unwrap(),
        OwnedValue::Array(vec![OwnedValue::Int(0), OwnedValue::Int(1), OwnedValue::Int(2)].into())
    );
}

#[test]
fn test_jqvalue_lazy_index_range_write_json() {
    let empty: JqValue<'_, Vec<u64>> = JqValue::LazyIndexRange(0);
    assert_eq!(empty.to_json_string(), "[]");

    let three: JqValue<'_, Vec<u64>> = JqValue::LazyIndexRange(3);
    assert_eq!(three.to_json_string(), "[0,1,2]");
}

#[test]
fn test_jqvalue_cursor_number_materialize_and_into_owned() {
    use crate::json::JsonIndex;

    // Materializing/consuming a cursor over a number (as opposed to
    // reading its raw bytes, which takes a separate fast path in
    // `write_json`) goes through `cursor_to_owned`, which must also
    // preserve the source literal rather than round-tripping through
    // `f64`.
    let json = br"1e100";

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let materialize_val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    assert_eq!(materialize_val.materialize().unwrap().to_json(), "1E+100");

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let into_owned_val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    assert_eq!(into_owned_val.into_owned().unwrap().to_json(), "1E+100");
}

/// Sibling of the number test above for successful string decoding,
/// alongside the decode-error test. Since #2868 both lazy materializers
/// use the generic scalar fallback for strings.
#[test]
fn test_jqvalue_cursor_string_materialize_and_into_owned() {
    use crate::json::JsonIndex;

    let json = br#""hello""#;

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let materialize_val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    assert_eq!(
        materialize_val.materialize().unwrap(),
        OwnedValue::String("hello".to_string().into())
    );

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let into_owned_val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    assert_eq!(
        into_owned_val.into_owned().unwrap(),
        OwnedValue::String("hello".to_string().into())
    );
}

/// `depth` levels of single-element array nesting: `[[[...[null]...]]]`.
/// Mirrors `value.rs`/`eval.rs`'s own `linear_array_nest` helper (#1005),
/// built directly out of `JqValue` since `materialize`/`into_owned`
/// recurse over that type, not `OwnedValue`.
fn linear_jqvalue_nest(depth: usize) -> JqValue<'static, Vec<u64>> {
    let mut v = JqValue::Null;
    for _ in 0..depth {
        v = JqValue::Array(vec![v]);
    }
    v
}

/// #1021: `JqValue::materialize` had no depth guard at all before this
/// issue -- unlike its `Cursor` arm (already guarded independently via
/// `cursor_to_owned_at_depth`), the `Array`/`Object` arms recursed
/// unbounded.
#[test]
fn materialize_panics_past_nesting_depth_limit_1021() {
    use crate::jq::value::MAX_VALUE_TREE_DEPTH;

    let under = linear_jqvalue_nest(MAX_VALUE_TREE_DEPTH - 1);
    assert!(matches!(under.materialize().unwrap(), OwnedValue::Array(_)));

    // The `Object` arm is a separate match arm from `Array`'s, with its
    // own recursive `.map()` closure -- exercise it too so both arms are
    // covered, not just the array-nesting shape `linear_jqvalue_nest`
    // builds.
    let nested_object: JqValue<'_, Vec<u64>> = JqValue::Object(
        IndexMap::from([("a".to_string(), JqValue::Array(vec![JqValue::Null]))]).into(),
    );
    assert!(matches!(
        nested_object.materialize().unwrap(),
        OwnedValue::Object(_)
    ));

    let over = linear_jqvalue_nest(MAX_VALUE_TREE_DEPTH);
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| over.materialize().unwrap()));
    assert!(
        result.is_err(),
        "materialize should panic at MAX_VALUE_TREE_DEPTH"
    );
}

/// #2850: [`JqValue::try_materialize`]'s own boundary coverage --
/// [`materialize_panics_past_nesting_depth_limit_1021`]'s checked twin.
/// Reports past `MAX_VALUE_TREE_DEPTH` as an ordinary `Err` instead of
/// panicking, the way a CLI-output-boundary call site
/// (`jq_runner/write_output.rs`'s `write_output_jq_value` and `-e`'s exit-status
/// check) needs -- confirmed live before this fix that `-e` alone on
/// deeply-nested input leaked Rust's raw panic backtrace to stderr
/// ahead of the clean, correctly exit-5'd diagnostic.
#[test]
fn try_materialize_reports_past_nesting_depth_limit_2850() {
    use crate::jq::value::MAX_VALUE_TREE_DEPTH;

    let under = linear_jqvalue_nest(MAX_VALUE_TREE_DEPTH - 1);
    assert!(matches!(
        under.try_materialize().unwrap(),
        OwnedValue::Array(_)
    ));

    // Exercise the `Object` arm too -- see `materialize`'s sibling test
    // above for why.
    let nested_object: JqValue<'_, Vec<u64>> = JqValue::Object(
        IndexMap::from([("a".to_string(), JqValue::Array(vec![JqValue::Null]))]).into(),
    );
    assert!(matches!(
        nested_object.try_materialize().unwrap(),
        OwnedValue::Object(_)
    ));

    let over = linear_jqvalue_nest(MAX_VALUE_TREE_DEPTH);
    let err = over
        .try_materialize()
        .expect_err("try_materialize should report an Err at MAX_VALUE_TREE_DEPTH, not panic");
    assert!(
        err.message.contains("nesting depth exceeds limit"),
        "unexpected message: {}",
        err.message
    );
}

/// #2850: the `Cursor` arm's own, *separate* depth budget --
/// `try_materialize`'s recursion through a real `JsonCursor` (built from
/// raw JSON text, as `-e`/`-S`/`-a`/`-C` actually encounter it) restarts
/// at 0 and is capped by `MAX_NESTING_DEPTH` (256), not
/// `MAX_VALUE_TREE_DEPTH` (384) -- the two guards this fix's own
/// `try_cursor_to_owned`/`try_materialize_at_depth` split mirrors from
/// the panicking `cursor_to_owned`/`materialize_at_depth` pair. A
/// `JqValue` tree built directly (as the test above does) never
/// exercises this arm at all.
#[test]
fn try_cursor_to_owned_reports_past_nesting_depth_limit_2850() {
    use crate::json::JsonIndex;

    let mut json = String::new();
    for _ in 0..300 {
        json.push('[');
    }
    json.push('1');
    for _ in 0..300 {
        json.push(']');
    }

    let index = JsonIndex::build(json.as_bytes());
    let cursor = index.root(json.as_bytes());
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);

    // The existing panicking contract is unchanged.
    let panicked =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| val.materialize().unwrap()));
    assert!(
        panicked.is_err(),
        "materialize should still panic past MAX_NESTING_DEPTH through a Cursor"
    );

    // The checked twin reports the identical condition cleanly instead.
    let index = JsonIndex::build(json.as_bytes());
    let cursor = index.root(json.as_bytes());
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    let err = val
        .try_materialize()
        .expect_err("try_materialize should report an Err at MAX_NESTING_DEPTH, not panic");
    assert!(
        err.message.contains("nesting depth exceeds limit of 256"),
        "unexpected message: {}",
        err.message
    );

    // A well-formed, under-the-limit cursor round-trips correctly.
    let mut shallow = String::new();
    for _ in 0..10 {
        shallow.push('[');
    }
    shallow.push('1');
    for _ in 0..10 {
        shallow.push(']');
    }
    let index = JsonIndex::build(shallow.as_bytes());
    let cursor = index.root(shallow.as_bytes());
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    assert!(matches!(
        val.try_materialize().unwrap(),
        OwnedValue::Array(_)
    ));
}

/// #2850: scalar coverage through both owned and cursor entry points.
/// The cursor Bool/Null cases now use the shared generic scalar fallback
/// (#2868); a directly constructed JqValue exercises a different path.
#[test]
fn materialize_and_try_materialize_cover_the_remaining_scalar_arms_2850() {
    use crate::json::JsonIndex;

    let b: JqValue<'_, Vec<u64>> = JqValue::bool(true);
    assert_eq!(b.materialize().unwrap(), OwnedValue::Bool(true));

    let f: JqValue<'_, Vec<u64>> = JqValue::float(1.5);
    assert_eq!(f.try_materialize().unwrap(), OwnedValue::Float(1.5));

    let raw: JqValue<'_, Vec<u64>> = JqValue::RawNumber(b"4e4");
    assert_eq!(raw.try_materialize().unwrap().to_json(), "4E+4");

    let bool_json = b"true";
    let index = JsonIndex::build(bool_json);
    let cursor = index.root(bool_json);
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    assert_eq!(val.materialize().unwrap(), OwnedValue::Bool(true));

    let json = b"null";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    assert_eq!(val.try_materialize().unwrap(), OwnedValue::Null);
}

/// #1021: `JqValue::into_owned` had no depth guard at all before this
/// issue -- same gap as `materialize`, just on the consuming twin.
#[test]
fn into_owned_panics_past_nesting_depth_limit_1021() {
    use crate::jq::value::MAX_VALUE_TREE_DEPTH;

    let under = linear_jqvalue_nest(MAX_VALUE_TREE_DEPTH - 1);
    assert!(matches!(under.into_owned().unwrap(), OwnedValue::Array(_)));

    // Exercise the `Object` arm too -- see `materialize`'s sibling test
    // above for why.
    let nested_object: JqValue<'_, Vec<u64>> = JqValue::Object(
        IndexMap::from([("a".to_string(), JqValue::Array(vec![JqValue::Null]))]).into(),
    );
    assert!(matches!(
        nested_object.into_owned().unwrap(),
        OwnedValue::Object(_)
    ));

    let over = linear_jqvalue_nest(MAX_VALUE_TREE_DEPTH);
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| over.into_owned().unwrap()));
    assert!(
        result.is_err(),
        "into_owned should panic at MAX_VALUE_TREE_DEPTH"
    );
}

/// `depth` levels of single-element array nesting: `[[[...[Null]...]]]`.
/// Mirrors `eval.rs`/`value.rs`'s own identically-shaped `linear_array_nest`
/// helper -- a separate copy (rather than a shared one) because
/// `OwnedValue` construction has no cross-module-visible builder to
/// share, same as `stream.rs`'s own copy of this shape.
fn linear_owned_nest(depth: usize) -> OwnedValue {
    let mut v = OwnedValue::Null;
    for _ in 0..depth {
        v = OwnedValue::array_from(vec![v]);
    }
    v
}

/// The `Object`-arm counterpart to [`linear_owned_nest`] -- a
/// depth-threading bug isolated to an `Object` match arm would pass a
/// boundary test built only from array nesting (#1025 code review).
fn linear_owned_object_nest(depth: usize) -> OwnedValue {
    let mut v = OwnedValue::Object(IndexMap::new().into());
    for _ in 0..depth {
        let mut obj = IndexMap::new();
        obj.insert("k".to_string(), v);
        v = OwnedValue::Object(obj.into());
    }
    v
}

/// #1025: `JqValue::from_owned` had no depth guard at all -- since
/// `OwnedValue::Array`/`Object` are `pub` and re-exported from
/// `succinctly::jq`, any library consumer can build a deeply-nested
/// value with a plain loop and hand it to this constructor.
#[test]
fn from_owned_panics_past_nesting_depth_limit_1025() {
    use crate::jq::value::MAX_VALUE_TREE_DEPTH;

    let under = linear_owned_nest(MAX_VALUE_TREE_DEPTH - 1);
    let value: JqValue<'_, Vec<u64>> = JqValue::from_owned(under);
    assert!(matches!(value, JqValue::Array(_)));

    let over = linear_owned_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        JqValue::<Vec<u64>>::from_owned(over)
    }));
    assert!(
        result.is_err(),
        "from_owned should panic at MAX_VALUE_TREE_DEPTH"
    );

    let under_obj = linear_owned_object_nest(MAX_VALUE_TREE_DEPTH - 1);
    let value: JqValue<'_, Vec<u64>> = JqValue::from_owned(under_obj);
    assert!(matches!(value, JqValue::Object(_)));

    let over_obj = linear_owned_object_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        JqValue::<Vec<u64>>::from_owned(over_obj)
    }));
    assert!(
        result.is_err(),
        "from_owned should panic at MAX_VALUE_TREE_DEPTH (Object arm)"
    );
}

/// The `Object`-arm counterpart to `linear_jqvalue_nest` -- see
/// [`linear_owned_object_nest`]'s doc comment for why this arm needs
/// its own boundary coverage, not just `Array`'s.
fn linear_jqvalue_object_nest(depth: usize) -> JqValue<'static, Vec<u64>> {
    let mut v = JqValue::Object(IndexMap::new().into());
    for _ in 0..depth {
        let mut obj = IndexMap::new();
        obj.insert("k".to_string(), v);
        v = JqValue::Object(obj.into());
    }
    v
}

/// #1025: `JqValue::write_json` (and its `to_json_string` caller) had
/// no depth guard at all -- reachable the same way as `materialize`/
/// `into_owned` above, just on the serialization path instead.
#[test]
fn write_json_panics_past_nesting_depth_limit_1025() {
    use crate::jq::value::MAX_VALUE_TREE_DEPTH;

    let under = linear_jqvalue_nest(MAX_VALUE_TREE_DEPTH - 1);
    let mut buf = String::new();
    assert!(under.write_json(&mut buf).is_ok());

    let over = linear_jqvalue_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| over.to_json_string()));
    assert!(
        result.is_err(),
        "write_json/to_json_string should panic at MAX_VALUE_TREE_DEPTH"
    );

    let under_obj = linear_jqvalue_object_nest(MAX_VALUE_TREE_DEPTH - 1);
    let mut buf = String::new();
    assert!(under_obj.write_json(&mut buf).is_ok());

    let over_obj = linear_jqvalue_object_nest(MAX_VALUE_TREE_DEPTH);
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| over_obj.to_json_string()));
    assert!(
        result.is_err(),
        "write_json/to_json_string should panic at MAX_VALUE_TREE_DEPTH (Object arm)"
    );
}

/// #684/#1247/#1642: `lazy_keys_array_to_owned` is `LazyKeysArray`'s own
/// materializer -- the escape hatch `materialize`/`into_owned` reach for
/// `sort_keys`/color output/etc. Exercise it directly, both outcomes: a
/// clean object hits the `Ok(OwnedValue::Array(keys))` return, and an
/// object with an undecodable key hits the *same* `Ok` return -- the
/// key preserved via its raw source span (lossily decoded, since this
/// key is raw invalid UTF-8 rather than a bad escape) instead of either
/// raising (#1247's answer) or the field silently vanishing (the fault
/// #1247 fixed).
#[test]
fn test_lazy_keys_array_to_owned_ok_and_preserves_decode_failure_1642() {
    use crate::json::JsonIndex;

    let json: &[u8] = br#"{"b":1,"a":2}"#;
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let fields = match cursor.value() {
        StandardJson::Object(fields) => fields,
        other => panic!("expected object, got {other:?}"),
    };
    assert_eq!(
        lazy_keys_array_to_owned(&fields, true).unwrap(),
        OwnedValue::Array(
            vec![
                OwnedValue::String("b".to_string().into()),
                OwnedValue::String("a".to_string().into()),
            ]
            .into()
        )
    );

    let json: &[u8] = b"{\"\xff\xfe\": 1}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let fields = match cursor.value() {
        StandardJson::Object(fields) => fields,
        other => panic!("expected object, got {other:?}"),
    };
    assert_eq!(
        lazy_keys_array_to_owned(&fields, true).expect("preserved, not raised (#1642)"),
        OwnedValue::array_from(vec![OwnedValue::String(
            "\u{FFFD}\u{FFFD}".to_string().into()
        )])
    );
}

/// #1679: the #1194 sibling of the #1642 test above -- a key the
/// format's grammar never allowed at all (a bare numeric key) has no
/// name to report and must raise, not silently drop the field. Before
/// this fix, `sjq -c 'keys_unsorted'` on `{123:1,"a":1}` returned
/// `["a"]` (one entry short, exit 0) while `keys`/`length` on the same
/// document disagreed.
#[test]
fn test_lazy_keys_array_to_owned_raises_on_non_string_key_1679() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"{123: 1, \"b\": 2}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let fields = match cursor.value() {
        StandardJson::Object(fields) => fields,
        other => panic!("expected object, got {other:?}"),
    };
    let err = lazy_keys_array_to_owned(&fields, true).expect_err("a bare numeric key is not JSON");
    assert!(err.message.contains("expected string key"), "{err:?}");
}

/// #1679: the other #1194 shape -- an object whose last child has no
/// sibling to pair as its value. Only [`DistinctKeyCursors::ended_unpaired`]
/// (checked only once the walk is exhausted) can tell this apart from a
/// clean object with fewer keys.
#[test]
fn test_lazy_keys_array_to_owned_raises_on_unpaired_field_1679() {
    use crate::json::JsonIndex;

    for json in [&b"{invalid}"[..], &b"{\"a\"}"[..]] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = match cursor.value() {
            StandardJson::Object(fields) => fields,
            other => panic!("expected object, got {other:?}"),
        };
        lazy_keys_array_to_owned(&fields, true).expect_err("an unpaired member is not JSON");
    }
}

/// #1679: `write_json_at_depth`'s `LazyKeysArray` arm (`JqValue::write_json`/
/// `to_json_string`'s own escape hatch, independent of
/// `lazy_keys_array_to_owned`) had the same silent-corruption shape,
/// but worse: it wrote a non-string key's *raw, unquoted* bytes
/// straight into the array, producing invalid JSON (`{123:1}` ->
/// `[123]`) rather than merely dropping the field. Found by code review
/// (this PR's own "everywhere" claim didn't hold for this fifth call
/// site until this test/fix).
#[test]
fn test_write_json_lazy_keys_array_raises_on_non_string_key_1679() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"{123: 1, \"b\": 2}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let fields = match cursor.value() {
        StandardJson::Object(fields) => fields,
        other => panic!("expected object, got {other:?}"),
    };
    let val: JqValue<'_, Vec<u64>> = JqValue::LazyKeysArray {
        fields,
        collapse: true,
    };
    let mut out = String::new();
    assert!(
        val.write_json(&mut out).is_err(),
        "a bare numeric key must not be written verbatim as invalid JSON: {out:?}"
    );
}

/// #1679: the unpaired-tail sibling of the test above.
#[test]
fn test_write_json_lazy_keys_array_raises_on_unpaired_field_1679() {
    use crate::json::JsonIndex;

    for json in [&b"{invalid}"[..], &b"{\"a\"}"[..]] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = match cursor.value() {
            StandardJson::Object(fields) => fields,
            other => panic!("expected object, got {other:?}"),
        };
        let val: JqValue<'_, Vec<u64>> = JqValue::LazyKeysArray {
            fields,
            collapse: true,
        };
        let mut out = String::new();
        assert!(
            val.write_json(&mut out).is_err(),
            "an unpaired member must not silently close the array: {out:?}"
        );
    }
}

/// #1679: `cursor_to_owned_at_depth`'s `Object` arm had the identical
/// silent-drop shape as `lazy_keys_array_to_owned` above, reached via
/// `materialize`/`into_owned`'s `JqValue::Cursor` arm (`--sort-keys`/
/// `-C` forcing a full materialize).
#[test]
fn test_cursor_to_owned_object_raises_on_non_string_key_1679() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"{123: 1, \"b\": 2}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val = JqValue::from_cursor(cursor);
    let err = val
        .materialize()
        .expect_err("a bare numeric key is not JSON");
    assert!(err.message.contains("expected string key"), "{err:?}");

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    let err = val
        .into_owned()
        .expect_err("a bare numeric key is not JSON");
    assert!(err.message.contains("expected string key"), "{err:?}");
}

/// #1679: the unpaired-tail sibling of the test above.
#[test]
fn test_cursor_to_owned_object_raises_on_unpaired_field_1679() {
    use crate::json::JsonIndex;

    for json in [&b"{invalid}"[..], &b"{\"a\"}"[..]] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let val = JqValue::from_cursor(cursor);
        val.materialize()
            .expect_err("an unpaired member is not JSON");

        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
        val.into_owned()
            .expect_err("an unpaired member is not JSON");
    }
}

/// #1247/#1642: the same `LazyKeysArray` arms as above, reached this
/// time through `materialize`/`into_owned`'s recursive `Array`/`Object`
/// cases at depth > 0 -- e.g. `[keys_unsorted]`/`{x: keys_unsorted}`
/// forced to materialize by `--sort-keys`/`-C` at the CLI boundary
/// (`write_output_jq_value`'s "complex output" branch in
/// `jq_runner/write_output.rs`), rather than `lazy_keys_array_to_owned` being called
/// on a bare top-level `keys_unsorted` result.
#[test]
fn test_lazy_keys_array_nested_materialize_and_into_owned_1642() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"{\"\xff\xfe\": 1}";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let fields = match cursor.value() {
        StandardJson::Object(fields) => fields,
        other => panic!("expected object, got {other:?}"),
    };
    let lazy_keys: JqValue<'_, Vec<u64>> = JqValue::LazyKeysArray {
        fields,
        collapse: true,
    };

    let nested_in_array = JqValue::Array(vec![lazy_keys.clone()]);
    assert_eq!(
        nested_in_array
            .materialize()
            .expect("a nested undecodable key is preserved, not raised on (#1642)"),
        OwnedValue::Array(
            vec![OwnedValue::Array(
                vec![OwnedValue::String("\u{FFFD}\u{FFFD}".to_string().into())].into()
            )]
            .into()
        )
    );

    let nested_in_object: JqValue<'_, Vec<u64>> =
        JqValue::Object(IndexMap::from([("x".to_string(), lazy_keys)]).into());
    let owned = nested_in_object
        .into_owned()
        .expect("a nested undecodable key is preserved, not raised on (#1642)");
    assert_eq!(
        owned,
        OwnedValue::Object(
            IndexMap::from([(
                "x".to_string(),
                OwnedValue::Array(
                    vec![OwnedValue::String("\u{FFFD}\u{FFFD}".to_string().into())].into()
                )
            )])
            .into()
        )
    );
}

/// #1956: `lazy_keys_array_to_owned` (backing `materialize`/`into_owned`)
/// and `write_json`'s own `LazyKeysArray` arm both used to check only
/// `cursors.ended_unpaired()`, missing the `delimiter_fault()` half of
/// the #1194/#1677 check that `eval_generic.rs`'s
/// `distinct_key_cursors_checked`/`keys_are_well_formed` already get
/// right. A missing `,`/`:` delimiter (not a non-string key, not an
/// unpaired tail) used to silently succeed here.
#[test]
fn test_lazy_keys_array_raises_on_missing_delimiter_1956() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"{\"a\" 1, \"b\": 2}";

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let fields = match cursor.value() {
        StandardJson::Object(fields) => fields,
        other => panic!("expected object, got {other:?}"),
    };
    let val: JqValue<'_, Vec<u64>> = JqValue::LazyKeysArray {
        fields,
        collapse: true,
    };

    let mut out = String::new();
    assert!(
        val.write_json(&mut out).is_err(),
        "a missing delimiter must not be written past silently: {out:?}"
    );
    val.materialize()
        .expect_err("a missing delimiter is not well-formed JSON");
    val.into_owned()
        .expect_err("a missing delimiter is not well-formed JSON");
}

/// #1974: `length()`'s `LazyKeysArray` arm calls `effective_len`, the
/// infallible sibling of `effective_len_checked` -- it computes the
/// same census internally but discards the malformed flag, so it
/// silently answers a count instead of surfacing the #1194/#1677 fault
/// `write_json`/`materialize`/`into_owned` on the identical value
/// already catch (per #1956, pinned by
/// [`test_lazy_keys_array_raises_on_missing_delimiter_1956`] above).
/// `length()` itself stays infallible (see its new sibling's doc
/// comment); `length_checked()` is the fix -- same fault, reported.
#[test]
fn test_lazy_keys_array_length_checked_raises_on_missing_delimiter_1974() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"{\"a\" 1, \"b\": 2}";

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let fields = match cursor.value() {
        StandardJson::Object(fields) => fields,
        other => panic!("expected object, got {other:?}"),
    };
    let val: JqValue<'_, Vec<u64>> = JqValue::LazyKeysArray {
        fields,
        collapse: true,
    };

    assert_eq!(
        val.length(),
        Some(2),
        "documents the known gap: length() can't see the malformed member"
    );
    val.length_checked()
        .expect_err("a missing delimiter is not well-formed JSON");
}

/// #1956: `cursor_to_owned_at_depth`'s `StandardJson::Object` arm (backing
/// `JqValue::Cursor`'s own `materialize`/`into_owned`) walked `uncons()`
/// and checked only `ends_unpaired()`, never `key_delimiter_ok`/
/// `value_delimiter_ok` -- unlike its `eval_generic::to_owned_at_depth`
/// sibling, which checks both. An even member count with a missing `:`
/// used to materialize cleanly here.
#[test]
fn test_cursor_to_owned_raises_on_missing_delimiter_1956() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"{\"a\" 1, \"b\": 2}";

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    val.materialize()
        .expect_err("a missing delimiter is not well-formed JSON");

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    val.into_owned()
        .expect_err("a missing delimiter is not well-formed JSON");
}

/// #1194: sibling of `jq_runner/json_checks.rs`'s `standard_json_to_jq_value` and its
/// own `test_standard_json_to_jq_value_raises_on_malformed_top_level_value_1194`
/// -- a bareword garbage token (`StandardJson::Error`, not a decode
/// failure) raises through the cursor materializer's scalar fallback
/// too, reached whenever `materialize`/`into_owned` walks a cursor whose
/// value is structurally malformed (e.g. `--sort-keys`/`-C` forcing a
/// full materialize of a query result that otherwise streams straight
/// from a cursor over raw document bytes).
#[test]
fn test_materialize_and_into_owned_error_on_malformed_top_level_value_1194() {
    use crate::json::JsonIndex;

    let json: &[u8] = b"xyz123";

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val = JqValue::from_cursor(cursor);
    let err = val
        .materialize()
        .expect_err("a bareword is not a JSON value");
    assert!(!err.message.is_empty(), "{err:?}");

    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let val: JqValue<'_, Vec<u64>> = JqValue::from_cursor(cursor);
    let err = val
        .into_owned()
        .expect_err("a bareword is not a JSON value");
    assert!(!err.message.is_empty(), "{err:?}");
}
