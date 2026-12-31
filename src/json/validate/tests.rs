use super::*;
use crate::jq::JqSemantics;

/// #1071: a document non-finite's bridge token round-trips every spelling, and decodes
/// nothing else -- not the NaN/infinity tokens, not a computed-float token, not a
/// padded or out-of-range index.
#[test]
fn nonfinite_literal_token_round_trips_1071() {
    for (i, literal) in crate::yaml::NONFINITE_LITERALS.iter().enumerate() {
        let token = nonfinite_literal_token(i);
        assert!(
            token.parse::<f64>().is_err() && token.parse::<i64>().is_err(),
            "{token}"
        );
        assert_eq!(
            parse_nonfinite_literal_token(token.as_bytes()),
            Some(*literal)
        );
    }
    for bytes in [
        "9e999e999",
        "8e999e999",
        "-8e999e999",
        "1e0e0",
        "7e999e999",
        "712e999e999",
        "7012e999e999",
        "707e999e999",
        "7e999e999e999",
        "7-1e999e999",
        "70e999e998",
        "",
    ] {
        assert_eq!(
            parse_nonfinite_literal_token(bytes.as_bytes()),
            None,
            "{bytes}"
        );
    }
}

/// #2802: a scalar's spelling round-trips through its bridge token for every shape yq
/// resolves and then some -- and the token is never a number to `str::parse`, so no document
/// literal can spell it.
#[test]
fn spelling_token_round_trips_2802() {
    for text in [
        "~",
        "Null",
        "NULL",
        "True",
        "TRUE",
        "False",
        "yes",
        "0x1f",
        "0X1F",
        "0o17",
        "01",
        "007",
        "+5",
        "+2.0",
        "2.",
        ".5",
        "-.5",
        "1_000",
        "1e3",
        "1E+3",
        "-0x10",
        "",
        "a",
        "é",
        "日本",
        "\u{1F600}",
    ] {
        let token = spelling_token(text);
        assert!(
            token.parse::<f64>().is_err() && token.parse::<i64>().is_err(),
            "{token}"
        );
        assert!(!is_valid_number(token.as_bytes()), "{token}");
        assert!(token.as_bytes()[0].is_ascii_digit(), "{token}");
        assert!(
            token.bytes().all(|b| b.is_ascii_digit() || b == b'e'),
            "{token}"
        );
        assert_eq!(
            parse_spelling_token(token.as_bytes()).as_deref(),
            Some(text),
            "{token}"
        );
    }
    assert_eq!(spelling_token(""), "6e999e999");
    assert_eq!(spelling_token("~"), "6126e999e999");
    assert_eq!(spelling_token("0x1f"), "6048120049102e999e999");
}

/// #2802: nothing but a token decodes, and the token keeps clear of the other bridge tokens
/// in both directions -- each of theirs is rejected here, and this one is rejected by each of
/// theirs.
#[test]
fn parse_spelling_token_rejects_everything_else_2802() {
    for text in [
        // The other bridge tokens.
        "9e999e999",
        "8e999e999",
        "-8e999e999",
        "9e999e999e1",
        "1e0e0",
        "7e999e999",
        "70e999e999",
        // Near misses: no prefix, wrong prefix, no suffix, partial triple, non-digit,
        // a triple past 255, a sign, bytes that are not UTF-8.
        "126e999e999",
        "7126e999e999",
        "6126",
        "6126e999e99",
        "61e999e999",
        "6126ee999e999",
        "6256e999e999",
        "6999e999e999",
        "6-26e999e999",
        "6+26e999e999",
        "6 26e999e999",
        "6126e999e999e999",
        "6255e999e999",
        "6195e999e999",
        "",
        "6",
        "+6126e999e999",
        "6126e999e9990",
    ] {
        assert_eq!(parse_spelling_token(text.as_bytes()), None, "{text}");
    }
    for text in ["", "~", "0x1f", "\u{1F600}"] {
        let token = spelling_token(text);
        assert_eq!(parse_nonfinite_literal_token(token.as_bytes()), None);
        assert_eq!(parse_computed_float_token(token.as_bytes()), None);
    }
}

// ========================================================================
// computed-float token tests (#2902)
// ========================================================================

/// #6958: a float whose text reads as an integer crosses under its own token family, apart
/// from the plain spelling (`6`) and the integer's (`5`).
#[test]
fn float_spelling_token_is_its_own_family_6958() {
    for text in ["1_000", "1_0.5", "0_8", "1_0e1_0"] {
        let token = float_spelling_token(text);
        assert!(token.starts_with('4'), "{token}");
        assert_eq!(
            parse_float_spelling_token(token.as_bytes()).as_deref(),
            Some(text)
        );
        assert_eq!(parse_spelling_token(token.as_bytes()), None, "{token}");
        assert_eq!(parse_int_spelling_token(token.as_bytes()), None, "{token}");
        assert_eq!(
            parse_float_spelling_token(spelling_token(text).as_bytes()),
            None
        );
        assert_eq!(
            parse_float_spelling_token(int_spelling_token(text).as_bytes()),
            None
        );
    }
    assert_eq!(float_spelling_token("1_000"), "4049095048048048e999e999");
}

/// #9106: every null and boolean spelling crosses the bridge as a token of its own family, and a
/// text with no place in the table has none.
#[test]
fn scalar_spelling_token_round_trips_9106() {
    use crate::jq::ScalarKind;
    for (kind, text) in SCALAR_SPELLINGS {
        let token = scalar_spelling_token(kind, text).expect("a spelling in the table");
        assert!(token.ends_with(NONFINITE_LITERAL_TOKEN_SUFFIX), "{token}");
        assert_eq!(
            parse_scalar_spelling_token(token.as_bytes()),
            Some((kind, text)),
            "{token}"
        );
        assert!(token.parse::<f64>().is_err(), "{token}");
        assert_eq!(parse_nonfinite_literal_token(token.as_bytes()), None);
        assert_eq!(parse_spelling_token(token.as_bytes()), None);
        assert_eq!(parse_int_spelling_token(token.as_bytes()), None);
        assert_eq!(parse_float_spelling_token(token.as_bytes()), None);
    }
    assert_eq!(scalar_spelling_token(ScalarKind::Null, "null"), None);
    assert_eq!(scalar_spelling_token(ScalarKind::Null, "zzz"), None);
    assert_eq!(scalar_spelling_token(ScalarKind::True, "~"), None);
    assert_eq!(scalar_spelling_token(ScalarKind::False, "yes"), None);
    assert_eq!(scalar_spelling_token(ScalarKind::False, "maybe"), None);
    for other in [
        "3",
        "30",
        "324e999e999",
        "308e999e999",
        "3100e999e999",
        "3e999e999",
        "31e999",
        "31e999e9990",
        &nonfinite_literal_token(0),
        &spelling_token("~"),
    ] {
        assert_eq!(
            parse_scalar_spelling_token(other.as_bytes()),
            None,
            "{other}"
        );
    }
}

/// #6927: the integer's spelling token round-trips like the plain one, decodes only under
/// its own leading digit, and is no number to `str::parse`.
#[test]
fn int_spelling_token_is_its_own_family_6927() {
    for text in ["08", "09", "0018", "-09"] {
        let token = int_spelling_token(text);
        assert!(token.starts_with('5'), "{token}");
        assert!(token.parse::<f64>().is_err() && token.parse::<i64>().is_err());
        assert_eq!(
            parse_int_spelling_token(token.as_bytes()).as_deref(),
            Some(text)
        );
        // Neither family decodes the other's token.
        assert_eq!(parse_spelling_token(token.as_bytes()), None, "{token}");
        assert_eq!(
            parse_int_spelling_token(spelling_token(text).as_bytes()),
            None
        );
    }
    assert_eq!(int_spelling_token("08"), "5048056e999e999");
    // No other family's decoder reads it, and it reads none of theirs.
    let token = int_spelling_token("08");
    assert_eq!(parse_nonfinite_literal_token(token.as_bytes()), None);
    assert_eq!(parse_computed_float_token(token.as_bytes()), None);
    assert_eq!(parse_computed_int_token(token.as_bytes()), None);
    for other in [
        "9e999e999",
        "8e999e999",
        "7e999e999",
        &nonfinite_literal_token(0),
        &computed_float_token(1.5),
    ] {
        assert_eq!(parse_int_spelling_token(other.as_bytes()), None, "{other}");
    }
}

/// Load-bearing for #2902, the same way
/// `test_nan_sentinel_is_unparseable_as_a_real_number` is for #472: the
/// token is only safe to reserve because no legitimately formatted
/// number can ever spell it -- both parses must fail, and it must still
/// be a number span to the semi-index scanner (digit-leading, drawn from
/// `[0-9.eE+-]`).
#[test]
fn computed_float_token_is_unparseable_as_a_real_number_2902() {
    for f in [
        0.0,
        -0.0,
        1.0,
        0.1 + 0.2,
        5e-6,
        2e16,
        1e300,
        f64::MAX,
        5e-324,
    ] {
        let token = computed_float_token(f);
        assert!(token.parse::<f64>().is_err(), "{token}");
        assert!(token.parse::<i64>().is_err(), "{token}");
        assert!(!is_valid_number(token.as_bytes()), "{token}");
    }
    // That the semi-index scanner captures the token whole is pinned
    // against the scanner itself, in `json/light.rs`
    // (`json_number_decodes_the_computed_float_token_2902`), rather than
    // by re-spelling its character class here.
    assert_eq!(computed_float_token(1.0), "1e0e0");
    assert_eq!(computed_float_token(2e16), "2e16e0");
    assert_eq!(computed_float_token(-0.5), "-5e-1e0");
}

/// The decode is bit-exact, including the sign of zero and both
/// subnormal and maximal magnitudes -- the reparse must hand back the
/// very `f64` the bridge was given, not a nearby one.
#[test]
fn computed_float_token_round_trips_bit_exactly_2902() {
    for f in [
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.1 + 0.2,
        5e-6,
        2e16,
        1e300,
        f64::MIN_POSITIVE,
        5e-324,
        f64::MAX,
        -f64::MAX,
    ] {
        let token = computed_float_token(f);
        let back = parse_computed_float_token(token.as_bytes())
            .unwrap_or_else(|| panic!("{token} must decode"));
        assert_eq!(back.to_bits(), f.to_bits(), "{token}");
    }
}

/// #6275: the computed-integer token is reserved the way the float one is: neither number
/// parse reads it, no valid JSON number spells it, and the decode is exact over the whole
/// `i64` range.
#[test]
fn computed_int_token_round_trips_and_is_no_real_number_6275() {
    for n in [
        0i64,
        1,
        -1,
        7,
        -7,
        1000,
        1 << 53,
        -(1 << 53),
        i64::MAX,
        i64::MIN,
    ] {
        let token = computed_int_token(n);
        assert!(token.parse::<f64>().is_err(), "{token}");
        assert!(token.parse::<i64>().is_err(), "{token}");
        assert!(!is_valid_number(token.as_bytes()), "{token}");
        assert_eq!(
            parse_computed_int_token(token.as_bytes()),
            Some(n),
            "{token}"
        );
        assert_eq!(
            parse_computed_float_token(token.as_bytes()),
            None,
            "{token}"
        );
    }
    assert_eq!(computed_int_token(2), "2e0e1");
    assert_eq!(computed_int_token(-7), "-7e0e1");
    // Neither token reads as the other, and nothing else reads as an integer token.
    assert_eq!(
        parse_computed_int_token(computed_float_token(2.0).as_bytes()),
        None
    );
    for text in [
        "",
        "e0e1",
        "-e0e1",
        "2",
        "2e0",
        "2e0e0",
        "2e0e1e0",
        "+2e0e1",
        "2.5e0e1",
        "--2e0e1",
        "2e0e11",
        " 2e0e1",
        "2e0e1 ",
        "0x2e0e1",
        "92233720368547758080e0e1",
    ] {
        assert_eq!(parse_computed_int_token(text.as_bytes()), None, "{text:?}");
    }
}

/// Nothing but a token decodes: a genuine literal that happens to end in
/// `e0` has no exponent left once the suffix is gone, the overflow
/// sentinels keep their own decoders, and a token with a non-finite or
/// malformed remainder is not one either.
#[test]
fn parse_computed_float_token_rejects_everything_else_2902() {
    for text in [
        "1e0",
        "10e0",
        "1",
        "1.0",
        "1e0e00",
        "e0",
        "1ee0",
        "9e999e999",
        "8e999e999",
        "-8e999e999",
        "1e999e0",
        "1e0e0e0",
        "",
        "e0e0",
        "+1e0e0",
    ] {
        assert_eq!(parse_computed_float_token(text.as_bytes()), None, "{text}");
    }
}

// ========================================================================
// validate_jq_lenient tests (#2052)
// ========================================================================

/// The four spellings jq accepts and RFC 8259 does not: strict mode
/// rejects each, lenient mode accepts each. Every expectation captured
/// from `/usr/bin/jq` 1.7.1 via `jq -nc --argjson x <value> '$x'`.
#[test]
fn jq_lenient_accepts_exactly_the_four_documented_leniencies_2052() {
    for s in [
        // redundant leading zero (#1094)
        "007",
        "00",
        "00.5",
        "01",
        "-01",
        "-00",
        "007e5",
        "00e5",
        "0099999999999999999999999",
        // elided integer part (#2240)
        ".5",
        "-.5",
        ".05",
        ".0",
        ".5e3",
        // fraction elided before an exponent (#2240)
        "1.e5",
        "1.E5",
        "007.e5",
        // lone low surrogate escape (#2012)
        r#""\udc00""#,
        r#""\uDFFF""#,
        r#""a\udc00b""#,
        // and all of them at once, the composition #2012's own retry got
        // wrong before it was fixed
        r#"[007,"\udc00",.5,1.e5]"#,
        // leading `+` (#2877), composing with every escape above
        "+1",
        "+0",
        "+01",
        "+.5",
        "+1.500",
        "+1e400",
        "+1.e5",
        "+.5e3",
        "+007.e5",
        r#"[+007,"\udc00",+.5,+1.e5]"#,
        // decNumber's special values (#2877)
        "nan",
        "NaN",
        "nAn",
        "-nan",
        "+nan",
        "nan0",
        "nan000",
        "sNaN",
        "SNAN00",
        "-sNaN",
        "inf",
        "INF",
        "Infinity",
        "iNfInItY",
        "-Infinity",
        "+inf",
        "[nan,+1]",
        r#"{"a":Infinity,"b":[sNaN,-inf]}"#,
    ] {
        assert!(
            validate(s.as_bytes()).is_err(),
            "strict mode must still reject: {s:?}"
        );
        assert!(
            validate_jq_lenient(s.as_bytes()).is_ok(),
            "lenient mode must accept: {s:?}"
        );
    }
}

/// Lenient mode moves nothing else. The first group is rejected by jq
/// too; the second is every way the #2877 word and sign gates can fail
/// to fire -- each row captured as `Invalid numeric literal` (or
/// `Invalid literal`) from jq 1.7.1. (A bare trailing dot used to be a
/// third group, rule 4c; it is accepted since #6052 and pinned below.)
#[test]
fn jq_lenient_rejects_everything_outside_the_four_leniencies_2052() {
    for s in [
        // jq rejects these too
        r#""\ud800""#,
        r#"{"a":1,}"#,
        "[1,]",
        "1 2",
        "1e",
        "0x10",
        "'a'",
        "1.2.3",
        "1_000",
        ".",
        "-.",
        "-",
        ".e5",
        "..5",
        "1.e",
        ".5.",
        "0..5",
        "\"tab\tin\"",
        "[,]",
        "{,}",
        "1.5.",
        "1..",
        "5.x",
        "+.",
        "+-5.",
        // #2877: not decNumber's words, not a peelable `+`
        "nana",
        "nanx",
        "nan.",
        "nan1.5",
        "nan1e3",
        "nan-1",
        "nan(1)",
        "qnan",
        "ssnan",
        "nA",
        "infin",
        "infinit",
        "Infinite",
        "infinity1",
        "inf1",
        "sinf",
        "infx",
        "infinityx",
        "1nan",
        "+0x10",
        "+",
        "++1",
        "+-1",
        "-+1",
        "+ 1",
        "+e5",
        "-nope",
        "-snan.",
        "[nanx]",
        "[+]",
        "{nan:1}",
        "[nan1.5,2]",
        // the reindex bridge's own tokens are never user-writable
        "+9e999e999",
        "+1e0e0",
    ] {
        assert!(
            validate_jq_lenient(s.as_bytes()).is_err(),
            "lenient mode must reject: {s:?}"
        );
    }
}

/// Ordinary RFC 8259 documents are unaffected: whatever strict mode
/// accepts, lenient mode accepts identically -- the mode only ever
/// *widens*, so a leniency bug cannot narrow the base grammar.
#[test]
fn jq_lenient_accepts_everything_strict_mode_does_2052() {
    for s in [
        "null",
        "true",
        "false",
        "0",
        "-0",
        "42",
        "-42",
        "0.0",
        "1e10",
        "1E+10",
        "-1.5e-3",
        r#""x""#,
        r#""é""#,
        r#""😀""#,
        "[]",
        "{}",
        "[1,2,3]",
        r#"{"a":[1,{"b":2.5}],"c":null}"#,
        " 1 ",
        "1.500",
        "99999999999999999",
    ] {
        assert_eq!(
            validate(s.as_bytes()).is_ok(),
            validate_jq_lenient(s.as_bytes()).is_ok(),
            "strict and lenient must agree on: {s:?}"
        );
        assert!(validate_jq_lenient(s.as_bytes()).is_ok(), "{s:?}");
    }
}

/// The accept-set must equal what the decoder materializes, or an
/// admitted spelling becomes a #1247 "validated, then failed to decode"
/// error one layer down. `from_number_bytes` is that decoder's number
/// half, and it routes the two dot leniencies through this module's own
/// [`has_leading_dot`]/[`has_trailing_dot_before_exponent`] gates -- so
/// this asserts the two agree rather than assuming it.
#[test]
fn jq_lenient_accept_set_matches_the_decoder_2052() {
    use crate::jq::OwnedValue;
    for s in [
        "007",
        "00",
        "00.5",
        "01",
        "-01",
        "007e5",
        ".5",
        "-.5",
        ".05",
        ".0",
        ".5e3",
        "1.e5",
        "1.E5",
        "0099999999999999999999999",
        "42",
        "-1.5e-3",
        "1e400",
        // #6052: a bare trailing dot, jq's `5`, `7`, `0` and `99999999999999999`
        "5.",
        "-5.",
        "1.",
        "0.",
        "007.",
        "+5.",
        "+007.",
        "99999999999999999.",
        // #2877
        "+1",
        "+01",
        "+.5",
        "+1.500",
        "+1e400",
        "+007.e5",
        "nan",
        "-nan",
        "NaN0",
        "sNaN",
        "SNAN00",
        "inf",
        "Infinity",
        "-Infinity",
        "+inf",
    ] {
        assert!(
            validate_jq_lenient(s.as_bytes()).is_ok(),
            "test bug -- not a lenient-accepted spelling: {s:?}"
        );
        assert!(
            matches!(
                OwnedValue::from_number_bytes::<JqSemantics>(s.as_bytes()),
                OwnedValue::Int(_) | OwnedValue::Float(_) | OwnedValue::NumberLiteral(..)
            ),
            "validator admits a number the decoder does not read as one: {s:?}"
        );
    }
}

/// #6052: jq reads a bare trailing dot as the integer and prints it as one. The literal the
/// decoder keeps is the digits -- `99999999999999999.` was `100000000000000000` while the dot
/// went to the lossy `f64` fallback, which is why rule 4c refused it. Each row captured from
/// jq 1.7.1 (`printf %s <tok> | jq -c .`, and `fromjson` and `--argjson` agree).
#[test]
fn a_bare_trailing_dot_is_the_integer_6052() {
    use crate::jq::OwnedValue;
    for (s, literal) in [
        ("5.", "5"),
        ("-5.", "-5"),
        ("0.", "0"),
        ("-0.", "-0"),
        ("007.", "7"),
        ("+5.", "5"),
        ("99999999999999999.", "99999999999999999"),
        ("-99999999999999999.", "-99999999999999999"),
        ("100000000000000000000.", "100000000000000000000"),
    ] {
        assert!(validate_jq_lenient(s.as_bytes()).is_ok(), "{s:?}");
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(s.as_bytes())
                .number_str()
                .as_deref(),
            Some(literal),
            "{s:?}"
        );
    }
    for s in ["[5.]", r#"{"a":5.}"#, "[1., 2.]", "1. ", " 1."] {
        assert!(validate_jq_lenient(s.as_bytes()).is_ok(), "{s:?}");
    }
    // Not a number token in jq either: no integer part, a second dot, a trailing letter.
    for s in [".", "-.", "+.", "1.5.", "1..", "1.x", "[1.x]"] {
        assert!(validate_jq_lenient(s.as_bytes()).is_err(), "{s:?}");
    }
    // Strict mode keeps RFC 8259.
    assert!(validate(b"5.").is_err());
}

// ========================================================================
// jq_special_number / strip_leading_plus / is_preservable_number_literal
// tests (#2877)
// ========================================================================

/// The decNumber word grammar, both columns captured from `/usr/bin/jq`
/// 1.7.1 (`printf '[%s]' <tok> | jq -c .` and the bare top-level form
/// agree on every row).
#[test]
fn jq_special_number_is_decnumbers_grammar_2877() {
    for s in [
        "nan", "NaN", "nAn", "NAN", "-nan", "+nan", "nan0", "nan000", "sNaN", "snan", "SNAN",
        "-sNaN", "+sNaN", "sNaN0", "-snan00",
    ] {
        assert!(
            jq_special_number(s.as_bytes()).is_some_and(f64::is_nan),
            "expected NaN: {s:?}"
        );
    }
    for s in [
        "inf",
        "Inf",
        "INF",
        "infinity",
        "INFINITY",
        "iNfInItY",
        "+inf",
        "+Infinity",
    ] {
        assert_eq!(
            jq_special_number(s.as_bytes()),
            Some(f64::INFINITY),
            "{s:?}"
        );
    }
    for s in ["-inf", "-Infinity", "-INF"] {
        assert_eq!(
            jq_special_number(s.as_bytes()),
            Some(f64::NEG_INFINITY),
            "{s:?}"
        );
    }
    for s in [
        "",
        "+",
        "-",
        "s",
        "n",
        "na",
        "nA",
        "nana",
        "nanx",
        "nan.",
        // A payload (#7522): jq 1.8.2 refuses it (CVE-2024-53427), 1.7.1 reads it.
        "nan1",
        "NaN123",
        "nan0012",
        "NaN01",
        "SNAN12",
        "sNaN1",
        "-sNaN12",
        "+NaN1",
        "nan1.5",
        "nan1e3",
        "nan-1",
        "nan(1)",
        "nan()",
        "qnan",
        "ssnan",
        "infin",
        "infinit",
        "Infinite",
        "infinity1",
        "inf1",
        "sinf",
        "infx",
        "infinityx",
        "1nan",
        "1",
        "-1",
        "+1",
        "1e5",
        "9e999e999",
        "8e999e999",
        "1e0e0",
        "null",
        "true",
        "nul",
        "nan 1",
        " nan",
        "nan ",
    ] {
        assert_eq!(jq_special_number(s.as_bytes()), None, "must reject: {s:?}");
    }
}

#[test]
fn strip_leading_plus_peels_only_before_a_digit_or_dot_2877() {
    for (s, unsigned) in [
        ("+1", "1"),
        ("+0", "0"),
        ("+01", "01"),
        ("+.5", ".5"),
        ("+1.500", "1.500"),
        ("+1e400", "1e400"),
        ("+007.e5", "007.e5"),
        ("+5.", "5."),
        ("+1.2.3", "1.2.3"),
        ("+9e999e999", "9e999e999"),
    ] {
        assert_eq!(
            strip_leading_plus(s.as_bytes()),
            Some(unsigned.as_bytes()),
            "{s:?}"
        );
    }
    for s in [
        "+",
        "++1",
        "+-1",
        "-+1",
        "-1",
        "1",
        "+nan",
        "+inf",
        "+Infinity",
        "+e5",
        "+x",
        "+ 1",
        "",
    ] {
        assert_eq!(
            strip_leading_plus(s.as_bytes()),
            None,
            "must not peel: {s:?}"
        );
    }
}

/// `+X` is preservable exactly when `X` is: the peel and the four gates
/// compose. A bare trailing dot is not a preservable literal *as written*; the funnels drop
/// it first ([`strip_bare_trailing_dot`], #6052), so it rides along as not preservable.
#[test]
fn is_preservable_number_literal_names_the_four_gates_2877() {
    for s in [
        "0", "42", "-1.5e-3", "1.500", "1e400", "007", "-007e5", "007.500", ".5", "-.5", ".05",
        "1.e5", "1.E5", "007.e5", "007.e999",
    ] {
        assert!(is_preservable_number_literal(s.as_bytes()), "{s:?}");
        let plus = format!("+{s}");
        assert_eq!(
            strip_leading_plus(plus.as_bytes()).is_some_and(is_preservable_number_literal),
            !s.starts_with('-'),
            "`+X` must follow `X`: {plus:?}"
        );
    }
    for s in [
        "",
        "+1",
        "-",
        ".",
        "-.",
        "1.",
        "5.",
        "007.",
        "1.2.3",
        "1e",
        "1e0e0",
        "9e999e999",
        "nan",
        "inf",
        "Infinity",
        "0x10",
        "1_000",
        "e5",
        ".e5",
    ] {
        assert!(!is_preservable_number_literal(s.as_bytes()), "{s:?}");
    }
}

// ========================================================================
// is_valid_number tests (#957/#966)
// ========================================================================

#[test]
fn is_valid_number_accepts_full_rfc_8259_grammar() {
    for s in [
        "0", "-0", "42", "-42", "0.0", "2.0", "-2.5", "0.50", "1e10", "1E10", "1e+10", "1e-10",
        "-1.5e-3", "0e0",
    ] {
        assert!(is_valid_number(s.as_bytes()), "expected valid: {s:?}");
    }
}

#[test]
fn is_valid_number_rejects_lenient_semi_index_spans() {
    // These are exactly the spans #966 found the semi-index scanner
    // over-accepting as a single number token.
    for s in ["007", "1.2.3", "1-2", "1.", ".5", "1e", "-", "1e+", ""] {
        assert!(!is_valid_number(s.as_bytes()), "expected invalid: {s:?}");
    }
}

#[test]
fn valid_number_str_is_is_valid_number_as_text() {
    // #7287: `Some` exactly when `is_valid_number` accepts, and then the same text
    // `str::from_utf8` reads.
    for bytes in [
        &b"0"[..],
        b"-0",
        b"1",
        b"-3.14e10",
        b"1E+2",
        b"1e-2",
        b"0.000000",
        b"123456789012345678.9",
        b"007",
        b"1.2.3",
        b"1.",
        b".5",
        b"+1",
        b"-",
        b"",
        b"1e",
        b"42x",
        b"42 ",
        b"nan",
        "\u{0663}".as_bytes(),
        b"\xff",
        b"1\xff",
    ] {
        let expected = is_valid_number(bytes).then(|| core::str::from_utf8(bytes).unwrap());
        assert_eq!(valid_number_str(bytes), expected, "{bytes:?}");
    }
}

#[test]
fn is_valid_number_rejects_trailing_garbage() {
    // The whole slice must be one number -- this differs from
    // `Validator::validate_number`, which only needs a number to start
    // at the current position (a sibling `,`/`}` may legitimately
    // follow within a larger document).
    assert!(!is_valid_number(b"42x"));
    assert!(!is_valid_number(b"42 "));
}

// ========================================================================
// Valid JSON tests
// ========================================================================

#[test]
fn test_valid_null() {
    assert!(validate(b"null").is_ok());
}

#[test]
fn test_valid_true() {
    assert!(validate(b"true").is_ok());
}

#[test]
fn test_valid_false() {
    assert!(validate(b"false").is_ok());
}

#[test]
fn test_valid_empty_object() {
    assert!(validate(b"{}").is_ok());
}

#[test]
fn test_valid_empty_array() {
    assert!(validate(b"[]").is_ok());
}

#[test]
fn test_valid_simple_object() {
    assert!(validate(br#"{"key": "value"}"#).is_ok());
}

#[test]
fn test_valid_simple_array() {
    assert!(validate(b"[1, 2, 3]").is_ok());
}

#[test]
fn test_valid_nested() {
    assert!(validate(br#"{"arr": [1, {"nested": true}]}"#).is_ok());
}

#[test]
fn test_valid_string_escapes() {
    assert!(validate(br#""hello\nworld""#).is_ok());
    assert!(validate(br#""tab\there""#).is_ok());
    assert!(validate(br#""quote\"here""#).is_ok());
    assert!(validate(br#""backslash\\here""#).is_ok());
    assert!(validate(br#""slash\/here""#).is_ok());
    assert!(validate(br#""controls\b\f\r""#).is_ok());
}

#[test]
fn test_valid_unicode_escape() {
    assert!(validate(br#""\u0041""#).is_ok()); // 'A'
    assert!(validate(br#""\u00e9""#).is_ok()); // 'é'
    assert!(validate(br#""\u4e2d""#).is_ok()); // '中'
}

#[test]
fn test_valid_surrogate_pair() {
    // U+1F600 (😀) encoded as surrogate pair
    assert!(validate(br#""\uD83D\uDE00""#).is_ok());
}

#[test]
fn test_valid_numbers() {
    assert!(validate(b"0").is_ok());
    assert!(validate(b"123").is_ok());
    assert!(validate(b"-456").is_ok());
    assert!(validate(b"3.14159").is_ok());
    assert!(validate(b"-0.5").is_ok());
    assert!(validate(b"1e10").is_ok());
    assert!(validate(b"1E10").is_ok());
    assert!(validate(b"1e+10").is_ok());
    assert!(validate(b"1e-10").is_ok());
    assert!(validate(b"2.5e3").is_ok());
    assert!(validate(b"-1.23e-45").is_ok());
}

#[test]
fn test_valid_whitespace() {
    assert!(validate(b"  null  ").is_ok());
    assert!(validate(b"\t\n\r null \t\n\r ").is_ok());
    assert!(validate(b"{ \"key\" : \"value\" }").is_ok());
    assert!(validate(b"[ 1 , 2 , 3 ]").is_ok());
}

#[test]
fn test_valid_utf8() {
    assert!(validate("\"日本語\"".as_bytes()).is_ok());
    assert!(validate("\"émoji: 😀\"".as_bytes()).is_ok());
}

// ========================================================================
// Invalid JSON tests
// ========================================================================

#[test]
fn test_invalid_empty() {
    let err = validate(b"").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedEof { .. }
    ));
}

#[test]
fn test_invalid_whitespace_only() {
    let err = validate(b"   ").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedEof { .. }
    ));
}

#[test]
fn test_invalid_trailing_content() {
    let err = validate(b"null extra").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::TrailingContent));
}

#[test]
fn test_invalid_trailing_comma_object() {
    let err = validate(br#"{"key": "value",}"#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter { found: '}', .. }
    ));
}

#[test]
fn test_invalid_trailing_comma_array() {
    let err = validate(b"[1, 2, 3,]").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter { found: ']', .. }
    ));
}

#[test]
fn test_invalid_leading_zero() {
    let err = validate(b"01").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));

    let err = validate(b"007").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));
}

#[test]
fn test_invalid_leading_plus() {
    let err = validate(b"+1").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::LeadingPlus));
}

#[test]
fn test_invalid_number_trailing_dot() {
    let err = validate(b"1.").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidNumber { .. }
    ));
}

#[test]
fn test_invalid_number_leading_dot() {
    let err = validate(b".5").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter { .. }
    ));
}

#[test]
fn test_invalid_number_empty_exponent() {
    let err = validate(b"1e").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidNumber { .. }
    ));

    let err = validate(b"1e+").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidNumber { .. }
    ));
}

#[test]
fn test_invalid_escape_sequence() {
    let err = validate(br#""\q""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidEscape { sequence: 'q' }
    ));
}

/// The byte after `\` (or at any other `UnexpectedCharacter`/`InvalidEscape`
/// offset) can be the lead byte of a multi-byte UTF-8 sequence; the
/// reported character must be the real decoded one, not a Latin-1 cast of
/// its lead byte (#1422).
#[test]
fn test_unexpected_character_decodes_multibyte_char_1422() {
    let err = validate("\"\\日\"".as_bytes()).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidEscape { sequence: '日' }
    ));

    let err = validate("{日: 1}".as_bytes()).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter {
            expected: "string key",
            found: '日'
        }
    ));

    let err = validate("{\"a\"日1}".as_bytes()).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter {
            expected: "':'",
            found: '日'
        }
    ));

    let err = validate("[1,2日".as_bytes()).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter {
            expected: "',' or ']'",
            found: '日'
        }
    ));

    let err = validate("{\"a\":1 日}".as_bytes()).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter {
            expected: "',' or '}'",
            found: '日'
        }
    ));

    let err = validate("🎉".as_bytes()).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter {
            expected: "JSON value",
            found: '🎉'
        }
    ));
}

#[test]
fn test_invalid_unicode_escape_short() {
    let err = validate(br#""\u00""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnclosedString | ValidationErrorKind::InvalidUnicodeEscape { .. }
    ));
}

#[test]
fn test_invalid_unicode_escape_bad_hex() {
    let err = validate(br#""\u00GG""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidUnicodeEscape { .. }
    ));
}

#[test]
fn test_invalid_lone_high_surrogate() {
    let err = validate(br#""\uD83D""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnpairedSurrogate { .. }
    ));
}

#[test]
fn test_invalid_lone_low_surrogate() {
    let err = validate(br#""\uDE00""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnpairedSurrogate { .. }
    ));
}

#[test]
fn test_invalid_bad_surrogate_pair() {
    // High surrogate followed by non-surrogate
    let err = validate(br#""\uD83D\u0041""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnpairedSurrogate { .. }
    ));
}

#[test]
fn test_invalid_control_character() {
    let err = validate(b"\"hello\x00world\"").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::ControlCharacter { byte: 0x00 }
    ));

    let err = validate(b"\"hello\x1Fworld\"").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::ControlCharacter { byte: 0x1F }
    ));
}

#[test]
fn test_invalid_unclosed_string() {
    let err = validate(br#""unclosed"#).unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::UnclosedString));
}

#[test]
fn test_invalid_unclosed_object() {
    let err = validate(br#"{"key": "value""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedEof { .. }
    ));
}

#[test]
fn test_invalid_unclosed_array() {
    let err = validate(b"[1, 2, 3").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedEof { .. }
    ));
}

/// A keyword immediately followed by more `[a-z]` is one bad keyword, not a
/// good keyword plus trailing content.
///
/// This is the constraint that forces `validate_keyword`'s fast path to
/// look one byte past the literal. Without that lookahead `truex` would
/// match the `true` prefix and be reported as `UnexpectedCharacter` at the
/// `x`; the greedy `[a-z]*` slow path reports `InvalidKeyword` at the `t`.
/// The two differ in kind *and* offset, and the CLI renders both.
#[test]
fn test_keyword_prefix_of_longer_run_is_one_bad_keyword() {
    for (input, found, offset) in [
        (&b"truex"[..], "truex", 0),
        (&b"nulll"[..], "nulll", 0),
        (&b"falsey"[..], "falsey", 0),
        (&b"[truex]"[..], "truex", 1),
    ] {
        let err = validate(input).unwrap_err();
        assert_eq!(
            err.kind,
            ValidationErrorKind::InvalidKeyword {
                found: found.to_string()
            },
            "{}",
            String::from_utf8_lossy(input)
        );
        assert_eq!(
            err.position.offset,
            offset,
            "{}",
            String::from_utf8_lossy(input)
        );
    }
}

/// The mirror case: a keyword followed by a non-`[a-z]` byte really is a
/// complete keyword, so the error belongs to what follows it.
#[test]
fn test_keyword_followed_by_non_letter_is_complete() {
    let err = validate(b"true1").unwrap_err();
    assert_eq!(err.kind, ValidationErrorKind::TrailingContent);
    assert_eq!(err.position.offset, 4);

    let err = validate(b"[true1]").unwrap_err();
    assert_eq!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter {
            expected: "',' or ']'",
            found: '1'
        }
    );
    assert_eq!(err.position.offset, 5);

    // And the plain forms still validate.
    for ok in [&b"true"[..], b"false", b"null", b"[true,false,null]"] {
        assert!(validate(ok).is_ok(), "{}", String::from_utf8_lossy(ok));
    }
}

#[test]
fn test_invalid_keyword() {
    let err = validate(b"nul").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidKeyword { .. }
    ));

    let err = validate(b"tru").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidKeyword { .. }
    ));

    let err = validate(b"fals").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidKeyword { .. }
    ));

    // "undefined" starts with 'u' which is not a valid JSON value start
    let err = validate(b"undefined").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter { .. }
    ));
}

#[test]
fn test_invalid_utf8() {
    // Invalid UTF-8 sequence
    let err = validate(b"\"hello\xFF\xFEworld\"").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
}

// ========================================================================
// Position accuracy tests
// ========================================================================

#[test]
fn test_error_position_single_line() {
    let err = validate(br#"{"key": "value",}"#).unwrap_err();
    assert_eq!(err.position.line, 1);
    assert_eq!(err.position.column, 17); // position of '}'
}

#[test]
fn test_error_position_multiline() {
    let input = b"{\n  \"key\": \"value\",\n}";
    let err = validate(input).unwrap_err();
    assert_eq!(err.position.line, 3);
    assert_eq!(err.position.column, 1); // position of '}' on line 3
}

#[test]
fn test_error_position_crlf() {
    let input = b"{\r\n  \"key\": \"value\",\r\n}";
    let err = validate(input).unwrap_err();
    assert_eq!(err.position.line, 3);
}

// ========================================================================
// RFC 8259 comprehensive coverage tests
// ========================================================================

/// RFC 8259 Section 7: All control characters (U+0000 through U+001F) must be escaped.
#[test]
fn test_all_control_characters_rejected() {
    for byte in 0x00u8..=0x1F {
        let input = format!("\"hello{}world\"", byte as char);
        let err = validate(input.as_bytes()).unwrap_err();
        assert!(
            matches!(err.kind, ValidationErrorKind::ControlCharacter { byte: b } if b == byte),
            "Control char 0x{byte:02X} should be rejected"
        );
    }
}

/// RFC 8259 Section 6: -0 is a valid number.
#[test]
fn test_negative_zero() {
    assert!(validate(b"-0").is_ok());
    assert!(validate(b"[-0]").is_ok());
    assert!(validate(br#"{"value": -0}"#).is_ok());
}

/// RFC 8259 Section 6: Zero with exponent is valid.
#[test]
fn test_zero_with_exponent() {
    assert!(validate(b"0e0").is_ok());
    assert!(validate(b"0E0").is_ok());
    assert!(validate(b"0e+0").is_ok());
    assert!(validate(b"0e-0").is_ok());
    assert!(validate(b"0.0e0").is_ok());
}

/// RFC 8259 Section 4: Empty string keys are valid.
#[test]
fn test_empty_string_key() {
    assert!(validate(br#"{"": 1}"#).is_ok());
    assert!(validate(br#"{"": ""}"#).is_ok());
    assert!(validate(br#"{"": null, "a": 1}"#).is_ok());
}

/// RFC 8259: High surrogate followed by non-\u escape should error.
#[test]
fn test_high_surrogate_followed_by_regular_escape() {
    // \uD83D followed by \n (not another \uXXXX)
    let err = validate(br#""\uD83D\n""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnpairedSurrogate { .. }
    ));

    // \uD83D followed by \t
    let err = validate(br#""\uD83D\t""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnpairedSurrogate { .. }
    ));
}

/// RFC 8259: High surrogate at end of string should error.
#[test]
fn test_high_surrogate_at_string_end() {
    let err = validate(br#""\uD83D""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnpairedSurrogate { .. }
    ));
}

/// UTF-8: Standalone continuation bytes (0x80-0xBF) are invalid.
#[test]
fn test_invalid_utf8_standalone_continuation() {
    let err = validate(b"\"hello\x80world\"").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));

    let err = validate(b"\"hello\xBFworld\"").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
}

/// UTF-8: Overlong encodings are invalid (C0, C1 lead bytes).
#[test]
fn test_invalid_utf8_overlong_2byte() {
    // C0 80 is overlong encoding of NUL
    let err = validate(b"\"hello\xC0\x80world\"").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));

    // C1 BF is overlong encoding of U+007F
    let err = validate(b"\"hello\xC1\xBFworld\"").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
}

/// UTF-8: Invalid lead bytes F5-FF are rejected.
#[test]
fn test_invalid_utf8_f5_and_above() {
    for lead in 0xF5u8..=0xFF {
        let input = [b'"', b'x', lead, 0x80, 0x80, 0x80, b'"'];
        let err = validate(&input).unwrap_err();
        assert!(
            matches!(err.kind, ValidationErrorKind::InvalidUtf8),
            "Lead byte 0x{lead:02X} should be rejected"
        );
    }
}

/// UTF-8: Truncated multi-byte sequences are invalid.
#[test]
fn test_invalid_utf8_truncated() {
    // 2-byte sequence truncated (missing continuation)
    let err = validate(b"\"hello\xC2\"").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnclosedString | ValidationErrorKind::InvalidUtf8
    ));

    // 3-byte sequence truncated (missing 1 continuation)
    let err = validate(b"\"hello\xE0\xA0\"").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnclosedString | ValidationErrorKind::InvalidUtf8
    ));

    // 4-byte sequence truncated (missing 2 continuations)
    let err = validate(b"\"hello\xF0\x90\"").unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnclosedString | ValidationErrorKind::InvalidUtf8
    ));
}

/// UTF-8: Surrogate codepoints encoded directly in UTF-8 (ED A0 80 - ED BF BF) are invalid.
#[test]
fn test_invalid_utf8_surrogate_codepoints() {
    // U+D800 encoded as UTF-8: ED A0 80
    let err = validate(b"\"hello\xED\xA0\x80world\"").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));

    // U+DFFF encoded as UTF-8: ED BF BF
    let err = validate(b"\"hello\xED\xBF\xBFworld\"").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
}

/// UTF-8: Codepoints above U+10FFFF are invalid.
#[test]
fn test_invalid_utf8_above_max_codepoint() {
    // F4 90 80 80 would encode U+110000 (above max)
    let err = validate(b"\"hello\xF4\x90\x80\x80world\"").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
}

/// RFC 8259 Section 7: All valid escape sequences.
#[test]
fn test_all_valid_escapes() {
    assert!(validate(br#""\"""#).is_ok()); // quotation mark
    assert!(validate(br#""\\""#).is_ok()); // reverse solidus
    assert!(validate(br#""\/""#).is_ok()); // solidus
    assert!(validate(br#""\b""#).is_ok()); // backspace
    assert!(validate(br#""\f""#).is_ok()); // form feed
    assert!(validate(br#""\n""#).is_ok()); // line feed
    assert!(validate(br#""\r""#).is_ok()); // carriage return
    assert!(validate(br#""\t""#).is_ok()); // tab
    assert!(validate(br#""\u0000""#).is_ok()); // unicode escape
}

/// RFC 8259: Invalid escape sequences.
#[test]
fn test_invalid_escapes() {
    // Common mistakes
    let err = validate(br#""\a""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidEscape { sequence: 'a' }
    ));

    let err = validate(br#""\v""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidEscape { sequence: 'v' }
    ));

    let err = validate(br#""\x00""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidEscape { sequence: 'x' }
    ));

    let err = validate(br#""\0""#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::InvalidEscape { sequence: '0' }
    ));
}

/// RFC 8259 Section 6: Number edge cases.
#[test]
fn test_number_edge_cases() {
    // Valid edge cases
    assert!(validate(b"0").is_ok());
    assert!(validate(b"-0").is_ok());
    assert!(validate(b"0.0").is_ok());
    assert!(validate(b"-0.0").is_ok());
    assert!(validate(b"1e1").is_ok());
    assert!(validate(b"1E1").is_ok());
    assert!(validate(b"1e+1").is_ok());
    assert!(validate(b"1e-1").is_ok());
    assert!(validate(b"0.1e1").is_ok());
    assert!(validate(b"123456789012345678901234567890").is_ok()); // large integer

    // Invalid: multiple leading zeros
    let err = validate(b"00").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));

    // Invalid: leading zero before digit
    let err = validate(b"01").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));

    // Invalid: negative with leading zero
    let err = validate(b"-01").unwrap_err();
    assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));
}

/// RFC 8259: Structural edge cases.
#[test]
fn test_structural_edge_cases() {
    // Deeply nested (but valid)
    let deep_array = "[".repeat(100) + &"]".repeat(100);
    assert!(validate(deep_array.as_bytes()).is_ok());

    let deep_object = r#"{"a":"#.repeat(50) + "1" + &"}".repeat(50);
    assert!(validate(deep_object.as_bytes()).is_ok());

    // Empty containers
    assert!(validate(b"{}").is_ok());
    assert!(validate(b"[]").is_ok());
    assert!(validate(b"[[]]").is_ok());
    assert!(validate(b"{{}}").is_err()); // invalid - key required
    assert!(validate(br#"{"a":{}}"#).is_ok());
}

/// Issue #151: deeply nested input must return an error instead of
/// overflowing the stack. Passing at all is the proof — an overflow
/// would abort the test process.
#[test]
fn test_deep_array_errors_instead_of_aborting() {
    let input = "[".repeat(20_000);
    let err = validate(input.as_bytes()).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::NestingTooDeep { .. }
    ));
}

#[test]
fn test_deep_object_errors_instead_of_aborting() {
    let input = r#"{"a":"#.repeat(20_000);
    let err = validate(input.as_bytes()).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::NestingTooDeep { .. }
    ));
}

#[test]
fn test_deep_alternating_errors_instead_of_aborting() {
    let input = r#"[{"a":"#.repeat(10_000);
    let err = validate(input.as_bytes()).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::NestingTooDeep { .. }
    ));
}

#[test]
fn test_nesting_at_cap_validates() {
    let input = "[".repeat(MAX_NESTING_DEPTH) + &"]".repeat(MAX_NESTING_DEPTH);
    assert!(validate(input.as_bytes()).is_ok());
}

/// #5688: a caller may raise the ceiling, and learn how deep the walk went.
#[test]
fn test_with_max_depth_raises_the_ceiling_and_reports_the_deepest_level() {
    let nested = |n: usize| "[".repeat(n) + &"]".repeat(n);
    let raised_ceiling = MAX_NESTING_DEPTH * 2;
    let hundred = nested(MAX_NESTING_DEPTH - 28);
    let mut at_default = Validator::new(hundred.as_bytes());
    assert!(at_default.validate().is_ok());
    assert_eq!(at_default.deepest(), MAX_NESTING_DEPTH - 28);

    let past_default = nested(MAX_NESTING_DEPTH + 72);
    assert!(validate(past_default.as_bytes()).is_err());
    let mut raised = Validator::new(past_default.as_bytes()).with_max_depth(raised_ceiling);
    assert!(raised.validate().is_ok());
    assert_eq!(raised.deepest(), MAX_NESTING_DEPTH + 72);

    let over = nested(raised_ceiling + 1);
    let err = Validator::new(over.as_bytes())
        .with_max_depth(raised_ceiling)
        .validate()
        .unwrap_err();
    assert_eq!(
        err.kind,
        ValidationErrorKind::NestingTooDeep {
            limit: raised_ceiling
        }
    );
}

#[test]
fn test_nesting_one_past_cap_errors() {
    let input = "[".repeat(MAX_NESTING_DEPTH + 1) + &"]".repeat(MAX_NESTING_DEPTH + 1);
    let err = validate(input.as_bytes()).unwrap_err();
    assert_eq!(err.kind, ValidationErrorKind::NestingTooDeep { limit: 128 });
    // The guard fires at the 129th '[', before it is consumed.
    assert_eq!(err.position.offset, 128);
    assert_eq!(err.position.column, 129);
}

/// Sibling containers at the same depth must not accumulate: the
/// counter is decremented when each container's frame exits, so three
/// siblings of depth 65 (195 containers total) stay under the cap.
#[test]
fn test_wide_but_shallow_nesting_validates() {
    let element = "[".repeat(64) + &"]".repeat(64);
    let input = format!("[{element},{element},{element}]");
    assert!(validate(input.as_bytes()).is_ok());
}

/// RFC 8259 Section 2: Whitespace handling.
#[test]
fn test_whitespace_edge_cases() {
    // All valid whitespace characters
    assert!(validate(b" null").is_ok());
    assert!(validate(b"\tnull").is_ok());
    assert!(validate(b"\nnull").is_ok());
    assert!(validate(b"\rnull").is_ok());
    assert!(validate(b" \t\n\r null \t\n\r ").is_ok());

    // Whitespace in structures
    assert!(validate(b"{ }").is_ok());
    assert!(validate(b"[ ]").is_ok());
    assert!(validate(br#"{ "a" : 1 }"#).is_ok());
    assert!(validate(b"[ 1 , 2 , 3 ]").is_ok());
}

/// RFC 8259: Unicode escape edge cases.
#[test]
fn test_unicode_escape_edge_cases() {
    // Lowercase hex
    assert!(validate(br#""\u00ff""#).is_ok());
    // Uppercase hex
    assert!(validate(br#""\u00FF""#).is_ok());
    // Mixed case
    assert!(validate(br#""\u00Ff""#).is_ok());

    // Valid surrogate pair (U+1F600 GRINNING FACE)
    assert!(validate(br#""\uD83D\uDE00""#).is_ok());

    // Multiple surrogate pairs
    assert!(validate(br#""\uD83D\uDE00\uD83D\uDE01""#).is_ok());
}

/// RFC 8259: String with all printable ASCII.
#[test]
fn test_printable_ascii_in_string() {
    // All printable ASCII (0x20-0x7E) except quote and backslash
    let mut s = String::from("\"");
    for c in 0x20u8..=0x7E {
        if c != b'"' && c != b'\\' {
            s.push(c as char);
        }
    }
    s.push('"');
    assert!(validate(s.as_bytes()).is_ok());
}

#[test]
fn test_validation_error_kind_display() {
    assert_eq!(
        ValidationErrorKind::UnexpectedCharacter {
            expected: "','",
            found: '}'
        }
        .to_string(),
        "expected ',', found '}'"
    );
    assert_eq!(
        ValidationErrorKind::UnexpectedEof { expected: "value" }.to_string(),
        "unexpected end of input, expected value"
    );
    assert_eq!(
        ValidationErrorKind::TrailingContent.to_string(),
        "trailing content after JSON value"
    );
    assert_eq!(
        ValidationErrorKind::UnclosedString.to_string(),
        "unclosed string"
    );
    assert_eq!(
        ValidationErrorKind::InvalidEscape { sequence: 'x' }.to_string(),
        "invalid escape sequence '\\x'"
    );
    assert_eq!(
        ValidationErrorKind::InvalidUnicodeEscape { reason: "bad hex" }.to_string(),
        "invalid unicode escape: bad hex"
    );
    assert_eq!(
        ValidationErrorKind::UnpairedSurrogate { codepoint: 0xD800 }.to_string(),
        "unpaired surrogate \\uD800"
    );
    assert_eq!(
        ValidationErrorKind::ControlCharacter { byte: 0x01 }.to_string(),
        "unescaped control character 0x01"
    );
    assert_eq!(
        ValidationErrorKind::LeadingZero.to_string(),
        "leading zeros not allowed in numbers"
    );
    assert_eq!(
        ValidationErrorKind::LeadingPlus.to_string(),
        "leading plus sign not allowed in numbers"
    );
    assert_eq!(
        ValidationErrorKind::InvalidNumber {
            reason: "no digits"
        }
        .to_string(),
        "invalid number: no digits"
    );
    assert_eq!(
        ValidationErrorKind::InvalidKeyword {
            found: "nul".to_string()
        }
        .to_string(),
        "invalid keyword 'nul' (expected null, true, or false)"
    );
    assert_eq!(
        ValidationErrorKind::InvalidUtf8.to_string(),
        "invalid UTF-8 sequence"
    );
    assert_eq!(
        ValidationErrorKind::NestingTooDeep { limit: 128 }.to_string(),
        "nesting depth exceeds limit of 128"
    );
}

#[test]
fn test_missing_colon_in_object() {
    // Triggers the object-key colon error path.
    let err = validate(br#"{"a" 1}"#).unwrap_err();
    assert!(matches!(
        err.kind,
        ValidationErrorKind::UnexpectedCharacter { .. }
    ));
}

// ========================================================================
// strip_redundant_leading_zeros tests (#1149)
// ========================================================================

#[test]
fn test_strip_redundant_leading_zeros_basic() {
    assert_eq!(strip_redundant_leading_zeros(b"007"), Some(b"7".to_vec()));
    assert_eq!(strip_redundant_leading_zeros(b"-007"), Some(b"-7".to_vec()));
    assert_eq!(
        strip_redundant_leading_zeros(b"007e5"),
        Some(b"7e5".to_vec())
    );
    assert_eq!(
        strip_redundant_leading_zeros(b"007.500"),
        Some(b"7.500".to_vec())
    );
}

#[test]
fn test_strip_redundant_leading_zeros_all_zero_run_collapses_to_one_zero() {
    // An all-zero digit run strips down to a single `0`, not empty.
    assert_eq!(strip_redundant_leading_zeros(b"00"), Some(b"0".to_vec()));
    assert_eq!(strip_redundant_leading_zeros(b"000"), Some(b"0".to_vec()));
    assert_eq!(strip_redundant_leading_zeros(b"-000"), Some(b"-0".to_vec()));
}

#[test]
fn test_strip_redundant_leading_zeros_nothing_to_strip_returns_none() {
    // Bare `0`/`0.x` is already RFC-8259-valid; no allocation, no strip.
    assert_eq!(strip_redundant_leading_zeros(b"0"), None);
    assert_eq!(strip_redundant_leading_zeros(b"-0"), None);
    assert_eq!(strip_redundant_leading_zeros(b"0.5"), None);
    // Ordinary numbers with no leading zero at all.
    assert_eq!(strip_redundant_leading_zeros(b"42"), None);
    assert_eq!(strip_redundant_leading_zeros(b"-42"), None);
    assert_eq!(strip_redundant_leading_zeros(b"7e5"), None);
}

#[test]
fn test_strip_redundant_leading_zeros_non_number_input_returns_none() {
    // No leading digit at all -- not this function's job to validate,
    // just to decline stripping when there's nothing zero-prefixed.
    assert_eq!(strip_redundant_leading_zeros(b""), None);
    assert_eq!(strip_redundant_leading_zeros(b"-"), None);
    assert_eq!(strip_redundant_leading_zeros(b"abc"), None);
    assert_eq!(strip_redundant_leading_zeros(b".5"), None);
}

#[test]
fn test_strip_redundant_leading_zeros_result_may_still_be_invalid() {
    // The stripped result can itself be invalid -- this function only
    // strips, it doesn't validate; callers re-check `is_valid_number`
    // on the result before trusting it (#966's `1.2.3`-style leniency).
    assert_eq!(
        strip_redundant_leading_zeros(b"007.5.3"),
        Some(b"7.5.3".to_vec())
    );
    assert!(!is_valid_number(b"7.5.3"));
}
