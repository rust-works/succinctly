use super::*;

fn s(v: &str) -> OwnedValue {
    OwnedValue::String(v.to_string().into())
}

#[test]
fn dump_under_the_budget_is_verbatim() {
    // 14 bytes including the quotes — jq's errbuf holds exactly this.
    assert_eq!(dump_truncated(&s("abcdefghijkl")), "\"abcdefghijkl\"");
}

#[test]
fn dump_over_the_budget_keeps_eleven_bytes() {
    assert_eq!(dump_truncated(&s("abcdefghijklm")), "\"abcdefghij...");
    assert_eq!(dump_truncated(&s("abcdefghijklmn")), "\"abcdefghij...");
}

#[test]
fn dump_truncation_counts_bytes_not_characters() {
    // Five 2-byte characters plus the opening quote is exactly 11 bytes,
    // so this cut lands on a character boundary just as jq's does.
    assert_eq!(dump_truncated(&s("ααααααααα")), "\"ααααα...");
}

#[test]
fn dump_truncation_that_splits_a_character_backs_up_to_its_start_7524() {
    // jq 1.7.1 cuts mid-character here and its message holds U+FFFD; jq 1.8 (jqlang/jq#3249)
    // moves the cut back to the character start, and so do we (#7524, which reversed #6434).
    assert_eq!(dump_truncated(&s("あああああ")), "\"あああ...");
    assert_eq!(dump_truncated(&s("a😀😀😀")), "\"a😀😀...");
    assert_eq!(dump_truncated(&s("abc😀😀😀")), "\"abc😀...");
    assert_eq!(dump_truncated(&s("abcd😀😀😀")), "\"abcd😀...");
    // A cut on a boundary writes none.
    assert_eq!(dump_truncated(&s("ab😀😀😀")), "\"ab😀😀...");
    // One rule in both modes: a yq-mode message that cuts a value uses jq's convention.
    assert_eq!(
        dump_truncated_with(EvalTag::Yq, &s("あああああ")),
        "\"あああ..."
    );
}

/// The preview must cost a bounded amount of work, not a copy of the value.
///
/// [`dump_truncated`] is the reason: jq builds the whole dump and throws all
/// but 14 bytes away, which for succinctly would mean serialising a 100 MB
/// operand to produce a 14-byte message. The sink is what prevents that, so
/// pin the sink directly — a `dump_truncated` result is short either way and
/// would not catch a regression here (#358).
#[test]
fn preview_sink_copies_at_most_its_cap() {
    use core::fmt::Write;

    // A single oversized `write_str` is the case that matters: the streaming
    // writer hands a long JSON string over as one span.
    let mut sink = PreviewSink::new(14);
    let huge = "x".repeat(1_000_000);
    assert!(sink.write_str(&huge).is_err(), "should stop the writer");
    assert!(sink.overflowed);
    assert_eq!(sink.buf.len(), 14, "must not copy beyond the cap");

    // An exactly-fitting dump completes without reporting overflow, which is
    // what lets a 14-byte dump through verbatim.
    let mut sink = PreviewSink::new(14);
    assert!(sink.write_str("12345678901234").is_ok());
    assert!(!sink.overflowed);
    assert_eq!(sink.buf, "12345678901234");
    // One more byte tips it over.
    assert!(sink.write_str("5").is_err());
    assert!(sink.overflowed);

    // Multi-byte characters are cut back to a boundary, never split.
    let mut sink = PreviewSink::new(14);
    let _ = sink.write_str(&"あ".repeat(20)); // 3 bytes each: 12 < 14 < 15
    assert_eq!(sink.buf, "ああああ", "cut back to a char boundary");
    assert!(sink.buf.len() <= 14);
}

/// #930: an infinite `NumberLiteral` reaching `dump_truncated` now
/// renders its own source text (rather than the unconditional `"null"`
/// this whole area used to take) via `format_number_jq_compat` - which,
/// same spirit as `preview_sink_copies_at_most_its_cap` above, must stay
/// bounded even if the document's mantissa is enormous, since almost
/// none of it will ever be visible past `dump_truncated`'s own budget.
#[test]
fn dump_truncated_bounds_an_overflowed_literal_with_a_huge_mantissa() {
    let mantissa = "9".repeat(2_000_000);
    let literal: Box<str> = format!("{mantissa}.5e400").into();
    let value = OwnedValue::NumberLiteral(
        super::super::value::NumberRepr::Float(f64::INFINITY),
        literal.into(),
    );
    let result = dump_truncated(&value);
    assert!(
        result.len() < 100,
        "must not render anywhere near the full 2,000,000-digit mantissa: got {} bytes",
        result.len()
    );
    assert!(result.starts_with("9.999999999"), "got: {result}");
    assert!(result.ends_with("..."), "must be truncated: {result}");
}

/// #1304/#5508: a near-zero literal with a huge saturated exponent. It
/// used to echo the whole exponent digit string (bounded only by
/// `dump_truncated`'s `PreviewSink`); jq prints it clamped to decNumber's
/// floor, which is short whatever the input, so nothing is left to cut.
#[test]
fn dump_truncated_bounds_a_near_zero_literal_with_a_huge_saturated_exponent() {
    let exponent = "9".repeat(100_000);
    let literal: Box<str> = format!("0.005e-{exponent}").into();
    let value =
        OwnedValue::NumberLiteral(super::super::value::NumberRepr::Float(0.0), literal.into());
    assert_eq!(dump_truncated(&value), "0E-1147483646");
}

/// #930 review: `from_value`'s non-string branch used `OwnedValue::to_json`,
/// which is the *real-output* convention (RFC-8259-safe `null` for a
/// non-finite float) - wrong for `error(v)`'s message, which (like
/// `describe`/`dump_truncated` above) isn't JSON and should show jq's
/// real preview text instead. Oracle-verified: `error(infinite)`
/// uncaught reports `1.7976931348623157e+308` in real jq, not `null`.
#[test]
fn from_value_renders_infinite_float_like_jq_not_as_null() {
    assert_eq!(
        EvalError::from_value(OwnedValue::Float(f64::INFINITY)).message,
        "1.7976931348623157e+308"
    );
    assert_eq!(
        EvalError::from_value(OwnedValue::Float(f64::NEG_INFINITY)).message,
        "-1.7976931348623157e+308"
    );
    // NaN still has no literal to fall back to either way - unchanged.
    assert_eq!(
        EvalError::from_value(OwnedValue::Float(f64::NAN)).message,
        "null"
    );
    // A container holding a non-finite field renders it the same way,
    // not just a bare top-level value.
    let mut obj = indexmap::IndexMap::new();
    obj.insert("a".to_string(), OwnedValue::Float(f64::INFINITY));
    obj.insert("b".to_string(), OwnedValue::String("x".to_string().into()));
    assert_eq!(
        EvalError::from_value(OwnedValue::Object(obj.into())).message,
        r#"{"a":1.7976931348623157e+308,"b":"x"}"#
    );
    // `from_value`'s message is the whole value, not a truncated
    // preview - unlike `dump_truncated`'s budget above.
    let long = "x".repeat(100);
    assert_eq!(
        EvalError::from_value(s(&long)).message,
        long,
        "a string payload is used as-is, unmodified and untruncated"
    );
}

#[test]
fn index_message_quotes_string_keys_and_names_other_kinds() {
    assert_eq!(
        EvalError::cannot_index("number", &s("foo")).message,
        "Cannot index number with string \"foo\""
    );
    assert_eq!(
        EvalError::cannot_index("number", &OwnedValue::Int(0)).message,
        "Cannot index number with number"
    );
    assert_eq!(
        EvalError::cannot_index("object", &OwnedValue::Null).message,
        "Cannot index object with null"
    );
}

/// `path(1)` reports `result 1`, not `result number (1)` — the bare
/// dump, unlike `describe`'s `<type> (<dump>)` shape used elsewhere.
#[test]
fn invalid_path_expression_embeds_the_bare_dump() {
    assert_eq!(
        EvalError::invalid_path_expression(&OwnedValue::Int(1)).message,
        "Invalid path expression with result 1"
    );
    assert_eq!(
        EvalError::invalid_path_expression(&s("ab")).message,
        "Invalid path expression with result \"ab\""
    );
}

/// #2179: long results are truncated wider than every other embedded
/// value (`DUMP_KEEP_WIDE` = 26 bytes, not the shared `DUMP_KEEP` = 11) —
/// jq's own `PATH_END` case uses `char errbuf[30]`, not `errbuf[15]`,
/// confirmed against jq 1.7.1's C source and live-verified: 26 bytes of
/// the dump (opening quote plus 25 characters here) then `...`.
#[test]
fn invalid_path_expression_truncates_a_long_result() {
    let long = "a".repeat(40);
    let kept: String = "a".repeat(25);
    assert_eq!(
        EvalError::invalid_path_expression(&s(&long)).message,
        format!("Invalid path expression with result \"{kept}...")
    );
}

/// #2179: `invalid_path_expression_near_access`'s `container` argument
/// uses the same wide (26-byte) truncation as `invalid_path_expression`
/// above -- jq's `INDEX`/`INDEX_OPT` case truncates it with
/// `char objbuf[30]`, not `errbuf[15]`.
#[test]
fn invalid_path_expression_near_access_truncates_a_long_container() {
    let long = "a".repeat(40);
    let kept: String = "a".repeat(25);
    assert_eq!(
        EvalError::invalid_path_expression_near_access(&OwnedValue::Int(1), &s(&long)).message,
        format!("Invalid path expression near attempt to access element 1 of \"{kept}...")
    );
}

/// #2179: unlike its own sibling `container` argument, `element` keeps
/// the narrow (11-byte) truncation -- jq's `INDEX`/`INDEX_OPT` case
/// truncates it with `char keybuf[15]`, the same width every
/// `describe`-shaped message uses.
#[test]
fn invalid_path_expression_near_access_element_stays_narrow() {
    let long = "a".repeat(20);
    let kept: String = "a".repeat(10);
    assert_eq!(
        EvalError::invalid_path_expression_near_access(&s(&long), &OwnedValue::Int(1)).message,
        format!("Invalid path expression near attempt to access element \"{kept}... of 1")
    );
}

/// #2179: `invalid_path_expression_near_iterate`'s `container` argument
/// uses the same wide (26-byte) truncation as the two constructors
/// above -- jq's `EACH`/`EACH_OPT` case truncates it with
/// `char errbuf[30]`, not `errbuf[15]`.
#[test]
fn invalid_path_expression_near_iterate_truncates_a_long_container() {
    let long = "a".repeat(40);
    let kept: String = "a".repeat(25);
    assert_eq!(
        EvalError::invalid_path_expression_near_iterate(&s(&long)).message,
        format!("Invalid path expression near attempt to iterate through \"{kept}...")
    );
}

#[test]
fn index_keys_are_not_truncated() {
    let key = "aaaaaaaaaaaaaaaaaaaa";
    assert_eq!(
        EvalError::cannot_index("number", &s(key)).message,
        format!("Cannot index number with string \"{key}\"")
    );
}

/// #5817: a key of 30 bytes or more is left out of the message, counted in bytes (jq 1.7.1:
/// 29 `k` or 14 `\u{e9}` keep it, 30 `k` or 15 `\u{e9}` drop it).
#[test]
fn a_long_index_key_is_left_out_of_the_message_5817() {
    for (key, kept) in [
        ("k".repeat(29), true),
        ("k".repeat(30), false),
        ("\u{e9}".repeat(14), true),
        ("\u{e9}".repeat(15), false),
    ] {
        let expected = if kept {
            format!("Cannot index array with string \"{key}\"")
        } else {
            String::from("Cannot index array with string")
        };
        assert_eq!(EvalError::cannot_index("array", &s(&key)).message, expected);
        assert_eq!(
            EvalError::cannot_index_with_field("array", &key).message,
            expected
        );
    }
}

/// #7450: the key is written with a C `%s`, which stops at a NUL byte; the length that leaves
/// a long key out is the whole key's.
#[test]
fn an_index_key_stops_at_its_nul_7450() {
    for (key, want) in [
        ("a\0b", "Cannot index array with string \"a\""),
        ("\0", "Cannot index array with string \"\""),
        ("\u{e9}\0x", "Cannot index array with string \"\u{e9}\""),
    ] {
        assert_eq!(EvalError::cannot_index("array", &s(key)).message, want);
        assert_eq!(
            EvalError::cannot_index_with_field("array", key).message,
            want
        );
    }
    let long = format!("a\0{}", "b".repeat(28));
    assert_eq!(
        EvalError::cannot_index("array", &s(&long)).message,
        "Cannot index array with string"
    );
}

/// The object-key refusal names the kind and previews the value, and the
/// preview is truncated like every other — a long key is what jq reports
/// as `number (12345678901...)`, not in full.
#[test]
fn object_key_message_names_the_kind_and_truncates_the_preview() {
    assert_eq!(
        EvalError::cannot_use_as_object_key(&OwnedValue::Int(0)).message,
        "Cannot use number (0) as object key"
    );
    assert_eq!(
        EvalError::cannot_use_as_object_key(&OwnedValue::Null).message,
        "Cannot use null (null) as object key"
    );
    assert_eq!(
        EvalError::cannot_use_as_object_key(&OwnedValue::Int(12345678901234567)).message,
        "Cannot use number (12345678901...) as object key"
    );
}

#[test]
fn modulo_reports_itself_as_remainder_division() {
    assert_eq!(
        EvalError::binary_op(&OwnedValue::Int(1), &s("a"), BinOp::Modulo).message,
        "number (1) and string (\"a\") cannot be divided (remainder)"
    );
    assert_eq!(
        EvalError::divisor_is_zero(&OwnedValue::Int(1), &OwnedValue::Int(0), BinOp::Divide).message,
        "number (1) and number (0) cannot be divided because the divisor is zero"
    );
}

#[test]
fn numeric_literal_column_is_the_byte_length() {
    assert_eq!(
        EvalError::invalid_numeric_literal("0x10").message,
        "Invalid numeric literal at EOF at line 1, column 4 (while parsing '0x10')"
    );
    assert_eq!(
        EvalError::invalid_numeric_literal("").message,
        "Expected JSON value (while parsing '')"
    );
}

/// #5312: the column starts after a leading BOM, which the message still quotes.
#[test]
fn numeric_literal_column_skips_a_leading_bom_5312() {
    // The plain constructor (yq's) counts the whole text.
    assert_eq!(
        EvalError::invalid_numeric_literal("\u{feff}0x10").message,
        "Invalid numeric literal at EOF at line 1, column 7 (while parsing '\u{feff}0x10')"
    );
    assert_eq!(
        EvalError::invalid_numeric_literal_after_bom("\u{feff}0x10").message,
        "Invalid numeric literal at EOF at line 1, column 4 (while parsing '\u{feff}0x10')"
    );
    assert_eq!(
        EvalError::invalid_numeric_literal_after_bom("\u{feff}\u{feff}1").message,
        "Invalid numeric literal at EOF at line 1, column 4 (while parsing '\u{feff}\u{feff}1')"
    );
    assert_eq!(
        EvalError::invalid_numeric_literal_after_bom("\u{feff}").message,
        "Expected JSON value (while parsing '\u{feff}')"
    );
}

#[test]
fn internal_errors_carry_no_payload_but_catch_sees_the_message() {
    let err = EvalError::cannot_iterate_with(EvalTag::Jq, &OwnedValue::Int(1));
    assert_eq!(err.message, "Cannot iterate over number (1)");
    assert_eq!(err.value, EvalErrorPayload::None);
    assert_eq!(
        err.payload(),
        OwnedValue::String("Cannot iterate over number (1)".to_string().into())
    );
}

/// #1840: `EvalErrorPayload`'s whole reason for existing is riding along
/// in the same space `Option<OwnedValue>` already used -- verify that
/// empirically rather than trusting the doc comment's claim, and pin
/// `EvalError`'s own size so a future change to either type can't
/// silently regress it back into the #1021 stack-overflow class of bug
/// (see `jq::lazy::tests::into_owned_panics_past_nesting_depth_limit_1021`,
/// which exercises the actual regression this guards).
#[test]
fn eval_error_payload_is_no_larger_than_the_option_it_replaces() {
    assert_eq!(
        core::mem::size_of::<EvalErrorPayload>(),
        core::mem::size_of::<Option<OwnedValue>>(),
        "EvalErrorPayload must not be larger than the Option<OwnedValue> it replaces"
    );
}

// 32-bit targets shrink String/OwnedValue's pointer-sized fields, so this
// exact byte count doesn't hold there -- matches this crate's existing
// convention for exact-size assertions (e.g. `trees::bp`'s own
// `#[cfg(target_pointer_width = "64")]`-gated tests).
//
// Re-derived for #3000 (96 -> 56), not bumped: `EvalError` is
// `message: String` (24) + `value: EvalErrorPayload`, and
// `EvalErrorPayload` rides in `Option<OwnedValue>`'s space (the pin
// directly above asserts exactly that). #3000 boxed
// `OwnedValue::Object`'s map, taking `OwnedValue` from 72 to 32 bytes,
// so the payload went 72 -> 32 and the struct 96 -> 56. Shrinking is the
// *safe* direction for what this guards: the hazard is growth, which
// deepens every recursive frame that carries an `EvalError` until
// `into_owned_panics_past_nesting_depth_limit_1021`'s controlled panic
// becomes a stack overflow. That test still panics in a controlled way
// at 56.
#[test]
#[cfg(target_pointer_width = "64")]
fn eval_error_size_is_pinned_for_the_1021_stack_overflow_fix() {
    assert_eq!(
        core::mem::size_of::<EvalError>(),
        56,
        "EvalError's size regressed -- see #1021's doc comment on EvalErrorPayload \
             for why an 8-byte increase here turns a controlled panic into a stack overflow"
    );
}

/// #1216: a truncated multi-byte character hex-escapes each raw byte,
/// matching real yq's own Go-`%q`-style escaping (live-verified,
/// tests/yq_cli_tests.rs's own `_1216`-suffixed CLI tests carry the
/// oracle comparison) -- this is the unit-level equivalent, pinning
/// `quote_bytes_go_style` directly rather than only through `@urid`.
#[test]
fn quote_bytes_go_style_hex_escapes_a_truncated_multibyte_character() {
    // 中 = E4 B8 AD, truncated to its first two bytes.
    assert_eq!(quote_bytes_go_style(b"%\xe4\xb8"), r#""%\xe4\xb8""#);
    // 4-byte character (outside the BMP), truncated the same way.
    assert_eq!(quote_bytes_go_style(b"%\xf0\x9f"), r#""%\xf0\x9f""#);
}

#[test]
fn quote_bytes_go_style_leaves_a_complete_character_unescaped() {
    // é = C3 A9, not truncated at all.
    assert_eq!(quote_bytes_go_style("%é".as_bytes()), "\"%é\"");
}

#[test]
fn quote_bytes_go_style_escapes_special_ascii_like_rust_debug() {
    assert_eq!(quote_bytes_go_style(br#"%"y"#), r#""%\"y""#);
    assert_eq!(quote_bytes_go_style(br"%\y"), r#""%\\y""#);
    assert_eq!(quote_bytes_go_style(b"%\ty"), r#""%\ty""#);
}

/// #6925: a control character or one Go does not print is written as Go writes it, as yq v4.53.3
/// does for `@urid` (`"%\x01"`, `"%\x7f"`, `"%\u00ad"`), not as Rust's `Debug` does.
#[test]
fn quote_bytes_go_style_escapes_control_characters_as_go_does_6925() {
    assert_eq!(quote_bytes_go_style(b"%\x01"), r#""%\x01""#);
    assert_eq!(quote_bytes_go_style(b"%\x7f"), r#""%\x7f""#);
    assert_eq!(quote_bytes_go_style("%\u{ad}".as_bytes()), r#""%\u00ad""#);
    assert_eq!(quote_bytes_go_style(b"%\x00"), r#""%\x00""#);
}

#[test]
fn quote_bytes_go_style_handles_empty_and_ascii_only() {
    assert_eq!(quote_bytes_go_style(b""), "\"\"");
    assert_eq!(quote_bytes_go_style(b"%"), "\"%\"");
    assert_eq!(quote_bytes_go_style(b"%y"), "\"%y\"");
}

/// A run of genuinely invalid bytes (not just an incomplete valid
/// prefix) also hex-escapes, one `\xHH` per byte -- `error_len()`'s
/// `Some(n)` branch, not just its `None` (ran-out-of-input) branch
/// `quote_bytes_go_style`'s other tests exercise.
#[test]
fn quote_bytes_go_style_escapes_genuinely_invalid_bytes() {
    // 0xFF is never a valid UTF-8 lead byte at all.
    assert_eq!(quote_bytes_go_style(b"%\xff"), r#""%\xff""#);
    assert_eq!(quote_bytes_go_style(b"%\xff\xfe"), r#""%\xff\xfe""#);
}

/// #6726: jq 1.8.2's `@urid` error text. A dump of at most 29 bytes is whole; a longer one keeps its
/// first 25 bytes cut back to a character boundary (never a U+FFFD), then `...` and the closing
/// quote. Every row captured from jq 1.8.2 over `@urid`.
#[test]
fn urid_not_a_valid_uri_encoding_truncates_as_jq_1_8_2_does_6726() {
    let a = |n: usize| "a".repeat(n);
    for (text, shown) in [
        ("%".to_string(), "\"%\"".to_string()),
        ("abc%".to_string(), "\"abc%\"".to_string()),
        // 29 bytes of dump: whole. 30: cut.
        (format!("%{}", a(26)), format!("\"%{}\"", a(26))),
        (format!("%{}", a(27)), format!("\"%{}...\"", a(23))),
        (format!("%{}", a(40)), format!("\"%{}...\"", a(23))),
        // The cut never splits a character (here an `\u{e9}` that would straddle byte 25).
        (
            format!("{}\u{e9}%tail...more", a(21)),
            format!("\"{}\u{e9}%...\"", a(21)),
        ),
        (
            format!("{}\u{e9}%tail...more", a(22)),
            format!("\"{}\u{e9}...\"", a(22)),
        ),
        (
            format!("{}\u{e9}%tail...more", a(23)),
            format!("\"{}...\"", a(23)),
        ),
        (
            format!("{}\u{e9}%tail...more", a(24)),
            format!("\"{}...\"", a(24)),
        ),
        // The dump is JSON: control characters and quotes are escaped before it is cut.
        (
            "%\n\t\\xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".to_string(),
            "\"%\\n\\t\\\\xxxxxxxxxxxxxxxxx...\"".to_string(),
        ),
        (
            "\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}%".to_string(),
            "\"\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}...\"".to_string(),
        ),
    ] {
        assert_eq!(
            EvalError::urid_not_a_valid_uri_encoding(&text).message,
            format!("string ({shown}) is not a valid uri encoding"),
            "{text:?}"
        );
    }
}

#[test]
fn urid_invalid_escape_message_matches_1216_wording() {
    assert_eq!(
        EvalError::urid_invalid_escape(b"%\xe4\xb8").message,
        r#"invalid URL escape "%\xe4\xb8""#
    );
}

/// #3267: a navigation refusal the path resolver only guessed at is made
/// uncatchable at both predicates without losing jq's wording, and any
/// other error passes through as is.
#[test]
fn guessed_path_refusal_is_uncatchable_everywhere_and_keeps_its_wording_3267() {
    let caught = EvalError::invalid_path_expression_near_access(
        &OwnedValue::String("a".into()),
        &OwnedValue::Null,
    );
    assert!(caught.is_untracked_navigation_error());
    assert!(!caught.is_uncatchable());
    let message = caught.message.clone();

    let refusal = caught.into_guessed_path_refusal();
    assert!(refusal.is_guessed_path_refusal());
    assert!(refusal.is_uncatchable());
    assert!(
        refusal.is_uncatchable_at_value_position(),
        "jq may not have raised at all, so value position must not catch it either"
    );
    assert!(!refusal.is_untracked_navigation_error());
    assert_eq!(refusal.message, message, "jq's own wording survives");

    // Anything else is handed back untouched.
    let user = EvalError::new("boom");
    assert_eq!(
        user.clone().into_guessed_path_refusal().message,
        user.message
    );
    assert!(!user.into_guessed_path_refusal().is_uncatchable());
}

/// #3579: the terminal "with result" refusal raised as a guess keeps jq's
/// wording and is uncatchable at both predicates. The reclassifier above
/// cannot do this one -- it converts only the "near attempt to ..." family
/// -- and a caught guess is a write jq makes, silently dropped.
#[test]
fn guessed_terminal_refusal_is_uncatchable_and_keeps_its_wording_3579() {
    let genuine = EvalError::invalid_path_expression(&OwnedValue::Null);
    assert!(genuine.is_invalid_path_expression());
    assert!(!genuine.is_guessed_path_refusal());
    assert!(
        !genuine.is_uncatchable_at_value_position(),
        "jq's own terminal refusal is an ordinary error at value position"
    );
    // The reclassifier leaves it alone, which is why the constructor exists.
    assert!(!genuine
        .clone()
        .into_guessed_path_refusal()
        .is_guessed_path_refusal());

    let guessed = EvalError::invalid_path_expression_guessed(&OwnedValue::Null);
    assert!(guessed.is_guessed_path_refusal());
    assert!(guessed.is_uncatchable());
    assert!(guessed.is_uncatchable_at_value_position());
    assert_eq!(
        guessed.message, genuine.message,
        "jq's own wording survives"
    );
    assert_eq!(guessed.message, "Invalid path expression with result null");
}

/// #2132: a resource-limit raise is uncatchable at both predicates, and
/// a user's own `error(..)` carrying the identical *message* is not --
/// the tag decides, never the text. That second half is the #1660 class
/// of bug `ErrorKind` exists to make structurally impossible: a
/// message-matching classifier once forced a user's
/// `error("invalid escape sequence")` uncatchable because it collided
/// with a literal list.
#[test]
fn resource_limit_is_uncatchable_by_tag_not_message_2132() {
    let capped = EvalError::resource_limit("range: maximum iterations exceeded");
    assert!(capped.is_resource_limit());
    assert!(capped.is_uncatchable());
    assert!(capped.is_uncatchable_at_value_position());
    // Not any *other* kind: the predicates must not overlap.
    assert!(!capped.is_decode_failure());
    assert!(!capped.is_invalid_path_expression());

    let user = EvalError::new("range: maximum iterations exceeded");
    assert!(!user.is_resource_limit());
    assert!(!user.is_uncatchable());
    assert!(!user.is_uncatchable_at_value_position());

    // Message text is unchanged by the tag -- every existing
    // message-asserting test stays valid.
    assert_eq!(capped.message, user.message);
}

/// #8392: streaming `dump_truncated_at` (`PreviewSink`) matches full-dump-then-truncate
/// byte-for-byte across exact boundaries, multi-byte UTF-8, escapes, numbers with literals,
/// empty containers, and nested arrays/objects in both jq and yq modes.
#[test]
fn dump_truncated_matches_full_dump_then_truncate_across_edge_cases_8392() {
    let full_then_trunc = |tag: EvalTag, v: &OwnedValue, budget: usize, keep: usize| {
        let mut full = String::new();
        let _ = stream_value_preview(tag, v, &mut full);
        if full.len() <= budget {
            return full;
        }
        let cut = floor_char_boundary(&full, keep, 0);
        full.truncate(cut);
        full.push_str("...");
        full
    };

    let mut nested_obj = super::super::value::ObjectMap::new();
    nested_obj.insert(
        "k".to_string(),
        OwnedValue::array_from(vec![s("abc"), OwnedValue::Int(12345)]),
    );
    nested_obj.insert("z".to_string(), OwnedValue::Bool(true));

    let lit_num =
        OwnedValue::NumberLiteral(super::super::value::NumberRepr::Float(1.0), "1.000".into());
    let long_lit = OwnedValue::NumberLiteral(
        super::super::value::NumberRepr::Float(1.2345678901234567),
        "1.2345678901234567890".into(),
    );

    let cases = [
        OwnedValue::Null,
        OwnedValue::Bool(true),
        OwnedValue::Bool(false),
        OwnedValue::Int(0),
        OwnedValue::Int(-1234567890123456),
        OwnedValue::Float(1.5),
        lit_num,
        long_lit,
        OwnedValue::array(),
        OwnedValue::Object(super::super::value::ObjectMap::new()),
        s(""),
        s("abcdefghijkl"),                 // 14 bytes (exact narrow budget)
        s("abcdefghijklm"),                // 15 bytes (1 past narrow budget)
        s("abcdefghijklmnopqrstuvwxyz0"),  // 29 bytes (exact wide budget)
        s("abcdefghijklmnopqrstuvwxyz01"), // 30 bytes (1 past wide budget)
        s("ααααααααα"),                    // 2-byte UTF-8 on boundary
        s("ああああああああああああ"),     // 3-byte UTF-8 split at narrow & wide
        s("a😀😀😀😀😀😀😀😀"),            // 4-byte UTF-8 split at narrow & wide
        s("abcdefghi\"x"),                 // quote escape straddling byte 11
        s("abcdefghij\nx"),                // \n escape straddling byte 11
        s("abcdefg\u{0000}x"),             // \u0000 escape straddling byte 11
        s("a\x08\x0c\t\r\n\\\"end0123456789"),
        OwnedValue::array_from(vec![
            OwnedValue::Int(1),
            OwnedValue::Int(2),
            OwnedValue::Int(3),
            OwnedValue::Int(4),
            OwnedValue::Int(5),
            OwnedValue::Int(6),
        ]),
        OwnedValue::Object(nested_obj),
    ];

    for tag in [EvalTag::Jq, EvalTag::Yq] {
        for value in &cases {
            assert_eq!(
                dump_truncated_with(tag, value),
                full_then_trunc(tag, value, DUMP_BUDGET, DUMP_KEEP),
                "narrow mismatch for {tag:?}: {value:?}"
            );
            assert_eq!(
                dump_truncated_wide_with(tag, value),
                full_then_trunc(tag, value, DUMP_BUDGET_WIDE, DUMP_KEEP_WIDE),
                "wide mismatch for {tag:?}: {value:?}"
            );
        }
    }
}

/// #8392: `dump_truncated_with` and `dump_truncated_wide_with` stop at the preview budget on
/// both an exponential 2^30 shared DAG and a 10,000-deep nested array without blowing up
/// memory or stack.
#[test]
fn dump_truncated_bounds_shared_dag_and_deep_nesting_8392() {
    let mut dag =
        OwnedValue::NumberLiteral(super::super::value::NumberRepr::Float(1.0), "1.000".into());
    for i in 0..30 {
        dag = OwnedValue::array_from(vec![dag.clone(), OwnedValue::Int(i), dag]);
    }
    assert_eq!(dump_truncated_with(EvalTag::Jq, &dag), "[[[[[[[[[[[...");
    assert_eq!(
        dump_truncated_wide_with(EvalTag::Jq, &dag),
        "[[[[[[[[[[[[[[[[[[[[[[[[[[..."
    );

    let mut deep = OwnedValue::Int(1);
    for _ in 0..10_000 {
        deep = OwnedValue::array_from(vec![deep]);
    }
    assert_eq!(dump_truncated_with(EvalTag::Jq, &deep), "[[[[[[[[[[[...");
    assert_eq!(
        dump_truncated_wide_with(EvalTag::Jq, &deep),
        "[[[[[[[[[[[[[[[[[[[[[[[[[[..."
    );
    // Unwind iteratively so dropping 10,000 nested arrays cannot overflow a small test stack.
    while let OwnedValue::Array(arr) = deep {
        deep = arr.into_iter().next().unwrap_or(OwnedValue::Null);
    }
}
