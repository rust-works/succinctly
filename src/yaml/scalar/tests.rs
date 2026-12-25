use super::*;
use ResolvedScalar::{Bool, Float, Int, Null, Str};

#[track_caller]
fn assert_resolves(input: &str, expected: ResolvedScalar) {
    assert_eq!(resolve_plain(input), expected, "input: {input:?}");
}

/// #3577: Go's saturating `f == float64(int64(f))`, every row from yq
/// v4.53.3 with `-p json` (`.x | tag`).
#[test]
fn whole_float_as_int_follows_gos_saturating_round_trip_3577() {
    for (f, want) in [
        (1.0, Some(1)),
        (-0.0, Some(0)),
        (1e2, Some(100)),
        (20_000_000_000.0, Some(20_000_000_000)),
        (-5.0, Some(-5)),
        // Saturates to `i64::MAX`, whose `float64` is the input itself.
        (9_223_372_036_854_775_808.0, Some(i64::MAX)),
        (-9_223_372_036_854_775_808.0, Some(i64::MIN)),
        (1e19, None),
        (1e20, None),
        (1e300, None),
        (2.5, None),
        (-0.5, None),
        (f64::INFINITY, None),
        (f64::NEG_INFINITY, None),
        (f64::NAN, None),
    ] {
        assert_eq!(whole_float_as_int(f), want, "{f}");
    }
}

/// #6291: an explicit tag on an empty scalar decides the kind, so the text is the empty
/// string for every tag but `!!null` (and `!!bool`, which is `false`); a tag with text that
/// `resolve_tagged` does not model still falls through.
#[test]
fn an_empty_scalar_under_any_tag_is_the_empty_string_6291() {
    for tag in [
        "!!seq",
        "!!map",
        "!!binary",
        "!!timestamp",
        "!custom",
        "!<tag:x,2020:y>",
    ] {
        assert_eq!(resolve_tagged("", tag), Some(Str), "{tag}");
        // With text, only a tag of the secondary handle is the text (#6299).
        let with_text = (!tag.starts_with("!!")).then_some(None);
        assert_eq!(
            resolve_tagged("x", tag),
            with_text.unwrap_or(Some(Str)),
            "{tag}"
        );
    }
    assert_eq!(resolve_tagged("", "!!str"), Some(Str));
    assert_eq!(resolve_tagged("", "!!null"), Some(Null));
    assert_eq!(resolve_tagged("", "!!bool"), Some(Bool(false)));
    assert_eq!(resolve_tagged("", "!!int"), Some(Str));
    assert_eq!(resolve_tagged("", "!!float"), Some(Str));
}

/// #6942: the non-specific tag decides no kind, so on an empty scalar it resolves like no tag at
/// all (`None`: the caller reads the empty plain scalar, a null), where every tag above answers
/// the empty string. Both spellings of it do (`!` and the verbatim `!<!>`). With text it was
/// already no override (the text's own type), and stays so.
#[test]
fn the_non_specific_tag_on_an_empty_scalar_decides_no_kind_6942() {
    for tag in ["!", "!<!>"] {
        assert!(is_non_specific_tag(tag), "{tag}");
        assert_eq!(resolve_tagged("", tag), None, "{tag}");
        assert_eq!(resolve_tagged("x", tag), None, "{tag}");
        assert_eq!(resolve_tagged("12", tag), None, "{tag}");
    }
    for tag in ["!!str", "!foo", "!<!foo>", "!!", "!!null"] {
        assert!(!is_non_specific_tag(tag), "{tag}");
    }
}

/// #6938: yq drops every `_` of a tag-forced number before it reads it. `!!int` takes the
/// underscores wherever they sit; `!!float` only between two digits (Go's `ParseFloat`).
#[test]
fn a_tagged_number_drops_its_underscores_6938() {
    for (text, int) in [
        ("1_000", Some(1000)),
        ("0_8", Some(8)),
        ("0_7", Some(7)),
        ("-0_8", Some(-8)),
        ("+1_0", Some(10)),
        ("1__0", Some(10)),
        ("_1", Some(1)),
        ("1_", Some(1)),
        ("0x1_f", Some(31)),
        ("0x_1f", Some(31)),
        ("0o1_7", Some(15)),
        // Not an integer once the underscores are gone: the text, as for `!!int abc`.
        ("1_2x", None),
        ("1_0.5", None),
        ("1_0e1_0", None),
        ("0b1_0", None),
        ("_", None),
    ] {
        let expected = int.map_or(Str, Int);
        assert_eq!(
            resolve_tagged(text, "!!int"),
            Some(expected),
            "!!int {text}"
        );
    }
    for (text, float) in [
        ("1_000", Some(1000.0)),
        ("0_8", Some(8.0)),
        ("-0_8", Some(-8.0)),
        ("1_0.5", Some(10.5)),
        ("1_0e1_0", Some(1e11)),
        ("1e1_0", Some(1e10)),
        (".5_5", Some(0.55)),
        // Digit-separated underscores around text that is no number stay the text.
        ("1_2x", None),
        ("1_2.3.4", None),
        // A `_` that is not between two digits is refused for a float.
        ("1__0", None),
        ("_1", None),
        ("1_", None),
        ("1_.5", None),
        ("0x_1f", None),
        ("1._5", None),
    ] {
        let expected = float.map_or(Str, Float);
        assert_eq!(
            resolve_tagged(text, "!!float"),
            Some(expected),
            "!!float {text}"
        );
    }
}

/// #6299: a plain scalar under a tag of the secondary handle that is not a core type is its
/// text, whatever the text; a primary-handle custom tag falls through.
#[test]
fn a_plain_scalar_under_an_unknown_secondary_handle_tag_is_its_text_6299() {
    for tag in [
        "!!foo", "!!binary", "!!set", "!!seq", "!!str:", "!!int:", "!!int2",
    ] {
        for text in ["1", "true", "null", "~", "0x1f", "1.5", "abc"] {
            assert_eq!(resolve_tagged(text, tag), Some(Str), "{tag} {text}");
        }
    }
    for tag in ["!foo", "!foo:", "!e!tag", "!<tag:x>"] {
        assert_eq!(resolve_tagged("1", tag), None, "{tag}");
    }
}

/// #6299: the verbatim spelling of a core tag is that tag, for the forced kinds and for the
/// text of a tag that names no core type.
#[test]
fn a_verbatim_yaml_org_tag_is_its_core_tag_6299() {
    assert_eq!(resolve_tagged("1", "!<tag:yaml.org,2002:str>"), Some(Str));
    assert_eq!(
        resolve_tagged("1", "!<tag:yaml.org,2002:int>"),
        Some(Int(1))
    );
    assert_eq!(resolve_tagged("~", "!<tag:yaml.org,2002:null>"), Some(Null));
    assert_eq!(resolve_tagged("1", "!<tag:yaml.org,2002:foo>"), Some(Str));
    assert_eq!(resolve_tagged("1", "!<tag:other.org,2002:int>"), None);
}

#[test]
fn null_spellings() {
    for s in ["null", "Null", "NULL", "~", ""] {
        assert_resolves(s, Null);
    }
    // Mixed case and other 1.1-isms stay strings.
    for s in ["NuLl", "nULL", "~x", "nil", "none"] {
        assert_resolves(s, Str);
    }
}

#[test]
fn bool_spellings() {
    for s in ["true", "True", "TRUE"] {
        assert_resolves(s, Bool(true));
    }
    for s in ["false", "False", "FALSE"] {
        assert_resolves(s, Bool(false));
    }
    // The Norway problem stays solved; mixed case stays a string.
    for s in ["yes", "no", "on", "off", "y", "n", "TrUe", "FALSe"] {
        assert_resolves(s, Str);
    }
}

#[test]
fn decimal_ints() {
    assert_resolves("0", Int(0));
    assert_resolves("42", Int(42));
    assert_resolves("+42", Int(42));
    assert_resolves("-7", Int(-7));
    assert_resolves("-0", Int(0)); // YAML's float `-0` is `resolve_plain_sourced`'s (#3445)
    assert_resolves("052", Int(52)); // decimal with leading zero, not octal
    assert_resolves("9223372036854775807", Int(i64::MAX));
    assert_resolves("-9223372036854775808", Int(i64::MIN));
}

/// `resolve_plain_yq` adds the go-yaml number spellings yq calculates with;
/// `resolve_plain`, the library's core schema, reads each as a string (#8594).
#[test]
fn yq_reads_more_number_spellings_than_the_core_schema_8594() {
    for (s, yq) in [
        ("1_000", Int(1000)),
        ("0X2A", Int(42)),
        ("-_1", Int(-1)),
        ("0_17", Int(17)),
        ("1_000.5", Float(1000.5)),
        ("0_8", Float(8.0)),
        ("0b101", Str),
        ("-0x2A", Str),
        ("1__0.5", Str),
        ("_1", Str),
        ("-_0", Int(0)),
        ("2024_01_02x", Str),
    ] {
        assert_eq!(resolve_plain_yq(s), yq, "{s:?}");
        assert_eq!(resolve_plain(s), Str, "{s:?}");
    }
}

/// go-yaml resolves exactly `-0` as a float that keeps its sign (#3445);
/// every other zero spelling is an integer, and JSON text's `-0` is the
/// integer zero. `Float(0.0) == Float(-0.0)`, so the sign is checked on
/// the bits.
#[test]
fn negative_zero_is_a_float_only_in_yaml_documents_3445() {
    let negative_zero = resolve_plain_sourced("-0", false);
    assert!(
        matches!(negative_zero, Float(f) if f == 0.0 && f.is_sign_negative()),
        "{negative_zero:?}"
    );
    // JSON-sourced, and every other zero spelling, stay integers.
    assert_eq!(resolve_plain_sourced("-0", true), Int(0));
    for zero in ["0", "+0", "-00"] {
        assert_eq!(resolve_plain_sourced(zero, false), Int(0), "{zero}");
    }
    let negative_float = resolve_plain_sourced("-0.0", false);
    assert!(
        matches!(negative_float, Float(f) if f.is_sign_negative()),
        "{negative_float:?}"
    );
}

#[test]
fn based_ints() {
    assert_resolves("0x2A", Int(42));
    assert_resolves("0x2a", Int(42));
    assert_resolves("0o52", Int(42));
    assert_resolves("0xDEADBEEF", Int(0xDEAD_BEEF));
}

#[test]
fn based_int_rejections() {
    // Not core schema: empty digits, invalid digits, signs (either side
    // of the prefix), uppercase prefixes, binary, underscores.
    for s in [
        "0x", "0o", "0x+2A", "0o+52", "0o-52", "-0x2A", "+0x2A", "0X2A", "0O52", "0b101", "0xG",
        "0o8", "0x2A.5", "0x_2A",
    ] {
        assert_resolves(s, Str);
    }
    // i64 overflow stays a string (yq errors on its own JSON output here).
    assert_resolves("0xFFFFFFFFFFFFFFFF", Str);
}

#[test]
fn floats() {
    assert_resolves("2.75", Float(2.75));
    assert_resolves("-1.5", Float(-1.5));
    assert_resolves(".5", Float(0.5));
    assert_resolves("+.5", Float(0.5));
    assert_resolves("-.5", Float(-0.5));
    assert_resolves("5.", Float(5.0));
    assert_resolves("1e2", Float(100.0));
    assert_resolves("1E2", Float(100.0));
    assert_resolves("1e-2", Float(0.01));
    // Underflow rounds to zero, matching go-yaml.
    assert_resolves("1e-999", Float(0.0));
    // Decimal i64 overflow falls through to a finite float.
    assert_resolves("9223372036854775808", Float(9_223_372_036_854_775_808.0));
}

#[test]
fn dot_special_floats() {
    for s in [".inf", ".Inf", ".INF", "+.inf", "+.Inf", "+.INF"] {
        assert_resolves(s, Float(f64::INFINITY));
    }
    for s in ["-.inf", "-.Inf", "-.INF"] {
        assert_resolves(s, Float(f64::NEG_INFINITY));
    }
    for s in [".nan", ".NaN", ".NAN"] {
        assert!(
            matches!(resolve_plain(s), Float(f) if f.is_nan()),
            "input: {s:?}"
        );
    }
}

/// #1071: the table the reindex bridge numbers agrees with `resolve_plain`, spelling by
/// spelling, so a literal's value cannot drift from the one the parser reads.
#[test]
fn nonfinite_literals_agree_with_resolve_plain_1071() {
    for (i, s) in NONFINITE_LITERALS.iter().enumerate() {
        assert_eq!(nonfinite_literal_index(s), Some(i));
        let want = nonfinite_literal_value(s).expect("a table spelling has a value");
        assert!(
            matches!(resolve_plain(s), Float(f) if f == want || (f.is_nan() && want.is_nan())),
            "{s}"
        );
    }
    for s in [".INf", "inf", "-.nan", "+.nan", ".5", "", "1e400"] {
        assert_eq!(nonfinite_literal_index(s), None, "{s}");
        assert_eq!(nonfinite_literal_value(s), None, "{s}");
    }
}

#[test]
fn special_float_rejections() {
    // Bare (dotless) spellings are strings in 1.2 core; Rust's f64
    // parser would accept several of these, hence the explicit guard.
    for s in [
        "nan",
        "NaN",
        "NAN",
        "inf",
        "Inf",
        "INF",
        "+inf",
        "-inf",
        "Infinity",
        "-Infinity",
        "infinity",
    ] {
        assert_resolves(s, Str);
    }
    // Sign/case variants outside the spec list.
    for s in ["-.nan", "+.nan", ".iNf", ".nAn", ".INF2", ".NAN2", ".infx"] {
        assert_resolves(s, Str);
    }
    // Float overflow to infinity is rejected (go-yaml boundary).
    assert_resolves("1e999", Str);
    assert_resolves("-1e999", Str);
}

#[test]
fn strings() {
    for s in [
        "hello", "1_000", "1__0", "1_", "_1", "1,5", "1.2.3", "e5", "+", "-", ".", "-.", "0.0.0",
        "12abc", " 42", "42 ",
    ] {
        assert_resolves(s, Str);
    }
}

#[test]
fn tag_names() {
    assert_eq!(Null.tag(), "!!null");
    assert_eq!(Bool(true).tag(), "!!bool");
    assert_eq!(Int(1).tag(), "!!int");
    assert_eq!(Float(1.0).tag(), "!!float");
    assert_eq!(Str.tag(), "!!str");
}

#[test]
fn type_names() {
    assert_eq!(Null.type_name(), "null");
    assert_eq!(Bool(false).type_name(), "boolean");
    assert_eq!(Int(1).type_name(), "number");
    assert_eq!(Float(1.0).type_name(), "number");
    assert_eq!(Str.type_name(), "string");
}

// Every case below was checked against real `yq` v4.53.3
// (`echo 'a: !!TAG CONTENT' | yq -o=json -`) while writing `resolve_tagged`.

#[test]
fn tagged_str_forces_string_regardless_of_content() {
    assert_eq!(resolve_tagged("1", "!!str"), Some(Str));
    assert_eq!(resolve_tagged("true", "!!str"), Some(Str));
    assert_eq!(resolve_tagged("null", "!!str"), Some(Str));
    assert_eq!(resolve_tagged("", "!!str"), Some(Str));
}

#[test]
fn tagged_null_forces_null_regardless_of_content() {
    assert_eq!(resolve_tagged("foo", "!!null"), Some(Null));
    assert_eq!(resolve_tagged("", "!!null"), Some(Null));
    assert_eq!(resolve_tagged("~", "!!null"), Some(Null));
}

#[test]
fn tagged_bool_accepts_the_yaml_11_word_list_case_insensitively() {
    for s in [
        "y", "Y", "yes", "Yes", "YES", "true", "True", "TrUe", "on", "On", "ON",
    ] {
        assert_eq!(
            resolve_tagged(s, "!!bool"),
            Some(Bool(true)),
            "input: {s:?}"
        );
    }
    for s in [
        "n",
        "no",
        "No",
        "NO",
        "false",
        "False",
        "off",
        "Off",
        "OFF",
        "t",
        "T",
        "1",
        "0",
        "randomjunk",
        "",
    ] {
        assert_eq!(
            resolve_tagged(s, "!!bool"),
            Some(Bool(false)),
            "input: {s:?}"
        );
    }
}

#[test]
fn tagged_int_reuses_core_schema_numeric_grammar() {
    assert_eq!(resolve_tagged("5", "!!int"), Some(Int(5)));
    assert_eq!(resolve_tagged("-5", "!!int"), Some(Int(-5)));
    assert_eq!(resolve_tagged("0x2A", "!!int"), Some(Int(42)));
    // Content that doesn't parse as an int falls back to Str rather than
    // reproducing yq's marshal-time crash for this input.
    assert_eq!(resolve_tagged("abc", "!!int"), Some(Str));
    assert_eq!(resolve_tagged("3.5", "!!int"), Some(Str));
    assert_eq!(resolve_tagged("", "!!int"), Some(Str));
    assert_eq!(resolve_tagged("-0x2A", "!!int"), Some(Str));
}

#[test]
fn tagged_float_widens_int_shaped_text_and_falls_back_on_failure() {
    assert_eq!(resolve_tagged("3", "!!float"), Some(Float(3.0)));
    assert_eq!(resolve_tagged("3.5", "!!float"), Some(Float(3.5)));
    assert_eq!(resolve_tagged("abc", "!!float"), Some(Str));
    // Widening reuses resolve_plain's Int arm uniformly, so a hex int
    // widens too - real `yq`'s plain float parser cannot read "0x2A" and
    // crashes formatting output for it, one of the divergences this
    // function's doc comment calls out.
    assert_eq!(resolve_tagged("0x2A", "!!float"), Some(Float(42.0)));
}

#[test]
fn untagged_and_non_core_schema_tags_return_none() {
    // No override for a primary-handle custom tag, a verbatim one, or no tag at all -
    // the caller falls back to natural resolution. (A tag of the secondary handle that is
    // not a core type is its text, #6299.)
    for tag in [
        "!custom",
        "!<tag:x,2000:y>",
        "!e!tag",
        "!!",
        "!<tag:yaml.org,2002:",
    ] {
        assert_eq!(resolve_tagged("1", tag), None, "tag: {tag}");
    }
    for tag in ["!!set", "!!omap", "!!map", "!!seq"] {
        assert_eq!(resolve_tagged("1", tag), Some(Str), "tag: {tag}");
    }
}

#[test]
fn json_number_syntax_accepts_full_rfc_8259_grammar() {
    // Its own doc comment claims full RFC 8259 support, including the
    // exponent form -- exercised directly here rather than only through
    // `is_preservable_float_literal` (which does route exponent text
    // through it as of #1008; see that predicate's own test below).
    for s in [
        "0", "-0", "42", "-42", "0.0", "2.0", "-2.5", "0.50", "1e10", "1E10", "1e+10", "1e-10",
        "-1.5e-3", "0e0",
    ] {
        assert!(is_json_number_syntax(s), "expected valid: {s:?}");
    }
}

#[test]
fn json_number_syntax_rejects_yaml_legal_json_illegal_spellings() {
    for s in [
        "",      // empty
        "-",     // sign with no digits
        ".5",    // leading dot
        "+2.0",  // leading plus
        "007",   // leading zero, more digits
        "007.5", // leading zero, more digits, with fraction
        "1.",    // trailing dot, no fraction digit
        "2.5e",  // exponent marker, no digits
        "2.5e+", // exponent sign, no digits
        "0x2A",  // hex
        "1e",    // bare exponent marker
        "1.2.3", // trailing garbage
        "1 ",    // trailing whitespace
    ] {
        assert!(!is_json_number_syntax(s), "expected invalid: {s:?}");
    }
}

#[test]
fn preservable_float_literal_requires_a_dot_or_an_exponent() {
    // The core #918 case: a plain decimal float with a literal `.`.
    for s in ["2.0", "-2.0", "0.5", "3.140", "0.0"] {
        assert!(
            is_preservable_float_literal(s),
            "expected preservable: {s:?}"
        );
    }
    // No dot at all - either a plain int, or (per #953) an i64-overflow
    // integer that only resolves to Float as a fallback; echoing its
    // digits verbatim would overstate the f64's actual precision.
    for s in ["2", "-2", "99999999999999999999"] {
        assert!(!is_preservable_float_literal(s), "expected rejected: {s:?}");
    }
    // Exponent form, with or without a dot (#1008): unambiguous float
    // syntax on its own, and real yq preserves it verbatim regardless
    // of magnitude -- confirmed empirically against the pinned oracle.
    for s in ["2e2", "-0e10", "1.5e-3", "1e100", "1E5"] {
        assert!(
            is_preservable_float_literal(s),
            "expected preservable: {s:?}"
        );
    }
    // JSON-unsafe spellings, deliberately out of scope (#954).
    for s in [".5", "+2.0", "1."] {
        assert!(!is_preservable_float_literal(s), "expected rejected: {s:?}");
    }
}

/// #3040: a literal with more significant digits than an `f64` holds keeps its source
/// text, as real yq does; the mantissa length, leading zeros and exponent never matter.
#[test]
fn preservable_float_literal_has_no_digit_cap_3040() {
    for s in [
        "2.7293109604053567083",
        "2.7293109604053567083e5",
        "0.000000000000000000027293109604053567083",
        "1.00000000000000000000000000000000000000001e-400",
    ] {
        assert!(is_preservable_float_literal(s), "expected preserved: {s:?}");
    }
    // Still gated on float syntax: a bare digit run is an overflowed integer (#1129).
    assert!(!is_preservable_float_literal(
        "123456789012345678901234567890"
    ));
}

/// #6899: `08` is the float `8.0` for a literal of a float and the integer `8` for a literal of
/// an integer, and no other text depends on which.
#[test]
fn yq_json_number_text_for_splits_a_zero_padded_8_or_9_by_its_repr_6899() {
    for (raw, float, int) in [
        ("08", "8.0", "8"),
        ("09", "9.0", "9"),
        ("-09", "-9.0", "-9"),
        ("+08", "8.0", "8"),
        ("0018", "18.0", "18"),
        ("00000000000000000000000008", "8.0", "8"),
    ] {
        assert_eq!(
            yq_json_number_text_for(raw, true).as_deref(),
            Some(float),
            "{raw}"
        );
        assert_eq!(
            yq_json_number_text_for(raw, false).as_deref(),
            Some(int),
            "{raw}"
        );
        // The text-only form is the integer's.
        assert_eq!(yq_json_number_text(raw).as_deref(), Some(int), "{raw}");
    }
    // Text that is not a zero-padded 8-or-9 reads the same either way.
    for raw in [
        "007", "0755", "+5", "0x1f", "2.0", "+1.0", "1.", "-0", "42", "1e3",
    ] {
        assert_eq!(
            yq_json_number_text_for(raw, true),
            yq_json_number_text_for(raw, false),
            "{raw}"
        );
    }
}

/// #2802, #1356: only text yq's `parseInt64` reads that is not the canonical decimal is a
/// spelled integer (`0x1f`, `0X1F`, `0o17`, `007`, `+5`, `1_000`, `0x-54`); the canonical
/// integer, a float, an exponent form, `-0` and a prefix with nothing valid after it are not.
#[test]
fn is_spelled_int_classifies_by_text_alone_2802() {
    for (raw, number) in [
        ("0x1f", "31"),
        ("0X1F", "31"),
        ("0o17", "15"),
        ("01", "1"),
        ("007", "7"),
        ("+5", "5"),
        ("-007", "-7"),
        ("00", "0"),
        ("+0", "0"),
        // What yq's arithmetic writes for a negative result (#3027).
        ("0x-54", "-84"),
        ("0o-125", "-85"),
        // What `tonumber` reads with yq's `parseInt64` (#1356).
        ("1_000", "1000"),
        ("_1", "1"),
        ("0X10", "16"),
        ("-007", "-7"),
        ("0x_1", "1"),
    ] {
        if number.is_empty() {
            assert!(!is_spelled_int(raw), "{raw}");
            continue;
        }
        assert!(is_spelled_int(raw), "{raw}");
        assert_eq!(spelled_int_json_text(raw).as_deref(), Some(number), "{raw}");
    }
    for raw in [
        "0",
        "42",
        "-7",
        "-0",
        "",
        "-",
        "+",
        "1.5",
        "1e3",
        ".5",
        "0b11",
        "0xzz",
        "0o9",
        "+0x10",
        "-0x10",
        "99999999999999999999",
        "abc",
    ] {
        assert!(!is_spelled_int(raw), "{raw}");
        assert_eq!(spelled_int_json_text(raw), None, "{raw}");
    }
}

/// #1129/#4921: a `[-+]?digits` run past `i64` keeps its digits, leading
/// zeros and a `+` included.
#[test]
fn overflowed_int_literal_is_a_digit_run_past_i64() {
    for s in [
        "9223372036854775808",
        "-9223372036854775809",
        "99999999999999999999",
        "-99999999999999999999",
        // #4921: the spellings JSON number text does not allow.
        "+99999999999999999999",
        "0099999999999999999999",
        "-0099999999999999999999",
        "+0099999999999999999999",
        "007777777777777777777777",
        "009223372036854775808",
    ] {
        assert!(is_overflowed_int_literal(s), "expected kept: {s:?}");
    }
    for s in [
        "",
        "-",
        "+",
        "9223372036854775807",
        "-9223372036854775808",
        "+9223372036854775807",
        // Padding in front of a value that fits `i64` is still an `i64`.
        "0000000000009223372036854775807",
        "0000000000000000000000",
        "0",
        "++99999999999999999999",
        "+-99999999999999999999",
        "-+99999999999999999999",
        "99999999999999999999.5",
        "99999999999999999999e0",
        "0xFFFFFFFFFFFFFFFFFFFF",
        "1_000_000_000_000_000_000_000",
    ] {
        assert!(!is_overflowed_int_literal(s), "expected declined: {s:?}");
    }
}

/// #1129: the digit bound is `f64::MAX`'s 309 integer digits.
#[test]
fn overflowed_int_literal_is_bounded() {
    let at_cap = "1".repeat(MAX_OVERFLOWED_INT_LITERAL_LEN);
    let past_cap = "1".repeat(MAX_OVERFLOWED_INT_LITERAL_LEN + 1);
    assert!(is_overflowed_int_literal(&at_cap));
    assert!(!is_overflowed_int_literal(&past_cap));
    // 309 ones is a finite double (1.1e308), the longest a scalar can be.
    assert!(overflowed_int_json_text(&at_cap).is_some());
    // #4921: a sign is not a digit, but zero padding is one.
    assert!(is_overflowed_int_literal(&format!("+{at_cap}")));
    assert!(is_overflowed_int_literal(&format!("-{at_cap}")));
    assert!(!is_overflowed_int_literal(&format!("0{at_cap}")));
    assert!(is_overflowed_int_literal(&format!("00{}", &at_cap[2..])));
}

/// #1129: yq's JSON spelling is the rounded double, scientific past its
/// threshold and plain decimal below it.
#[test]
fn overflowed_int_json_text_is_the_double_yq_encodes() {
    assert_eq!(
        overflowed_int_json_text("99999999999999999999").as_deref(),
        Some("100000000000000000000.0")
    );
    assert_eq!(
        overflowed_int_json_text("-9223372036854775809").as_deref(),
        Some("-9223372036854776000.0")
    );
    assert_eq!(overflowed_int_json_text("12"), None);
    assert_eq!(overflowed_int_json_text("1.5e30"), None);
}

/// #4921: a `+`-signed or zero-padded run is encoded as the same double as
/// the bare spelling -- yq's JSON encoder never prints a scalar's text.
#[test]
fn overflowed_int_json_text_ignores_sign_and_padding_4921() {
    for (raw, json) in [
        ("+99999999999999999999", "100000000000000000000.0"),
        ("0099999999999999999999", "100000000000000000000.0"),
        ("-0099999999999999999999", "-100000000000000000000.0"),
        ("+9223372036854775808", "9223372036854776000.0"),
    ] {
        assert_eq!(
            overflowed_int_json_text(raw).as_deref(),
            Some(json),
            "{raw:?}"
        );
    }
}

/// #1211: a zero-mantissa literal has no "significant digits" for the
/// digit cap to bound -- every zero-mantissa spelling represents the
/// same value (`0`) regardless of length, so it stays preservable at
/// any length. Real yq preserves it verbatim too, confirmed live
/// (`0.00000000000000000000e-400` -- the issue's own repro).
#[test]
fn preservable_float_literal_zero_mantissa_ignores_the_digit_cap() {
    let long_zero_mantissa = "0.".to_string() + &"0".repeat(100);
    assert!(is_preservable_float_literal(&format!(
        "{long_zero_mantissa}e-400"
    )));
    // A short zero mantissa (already worked before #1211) must stay
    // preservable too -- the fix must not narrow this case.
    assert!(is_preservable_float_literal("0.000e-400"));
}

/// #1211: a leading run of zeros never matters; kept after #3040 removed the cap.
#[test]
fn preservable_float_literal_leading_zeros_stay_preserved() {
    let mostly_zeros = "0.".to_string() + &"0".repeat(30) + "1";
    assert!(is_preservable_float_literal(&format!(
        "{mostly_zeros}e-400"
    )));
    let many_digits = "0.".to_string() + &"0".repeat(30) + &"1".repeat(40);
    assert!(is_preservable_float_literal(&format!("{many_digits}e-400")));
}

// ========================================================================
// preservable_float_literal_text tests (#954)
// ========================================================================

/// #1356: only text that parses as a float and is not JSON number syntax is a spelled float;
/// a lone dot, a doubled sign and a bare exponent are not, and the ordinary float is not.
#[test]
fn is_spelled_float_classifies_by_text_alone_1356() {
    for (raw, json) in [
        ("+2.0", "2.0"),
        ("2.", "2.0"),
        (".5", "0.5"),
        ("-.5", "-0.5"),
        ("007.5", "7.5"),
        ("00.5", "0.5"),
        ("1.e5", "100000.0"),
        ("+1e5", "100000.0"),
        (".5e3", "500.0"),
        ("+.5", "0.5"),
    ] {
        assert!(is_spelled_float(raw), "{raw}");
        assert_eq!(spelled_float_json_text(raw).as_deref(), Some(json), "{raw}");
    }
    for raw in [
        "3.14", "-1.5e3", "1e5", "1E5", "0.5", "0.0", "1.0", "-0.5", "2", "+5", ".", "+.", "-.",
        ".e5", "+-2.0", "1.2.3", "abc", "", "+", "1e999", "+1e999",
    ] {
        assert!(!is_spelled_float(raw), "{raw}");
        assert_eq!(spelled_float_json_text(raw), None, "{raw}");
    }
}

/// #6958: an underscored float is its text; Go's `ParseFloat` takes an `_` only between two
/// digits, and the JSON writers print the number as yq's `FormatFloat` does.
#[test]
fn an_underscored_float_is_its_text_6958() {
    for (raw, value, json) in [
        ("1_0.5", 10.5, "10.5"),
        ("1_000", 1000.0, "1000.0"),
        ("0_8", 8.0, "8.0"),
        ("1_0e1_0", 1e11, "100000000000.0"),
        ("+1_0.5", 10.5, "10.5"),
        ("-1_0.5", -10.5, "-10.5"),
        ("1_0.", 10.0, "10.0"),
        (".5_5", 0.55, "0.55"),
        ("00_1.5", 1.5, "1.5"),
    ] {
        assert_eq!(underscored_float_value(raw), Some(value), "{raw}");
        assert!(is_spelled_float(raw), "{raw}");
        assert_eq!(spelled_float_json_text(raw).as_deref(), Some(json), "{raw}");
        assert_eq!(
            yq_json_number_text_for(raw, true).as_deref(),
            Some(json),
            "{raw}"
        );
    }
    // The float -0 keeps its sign, which the integer reading of `-00` has not.
    assert!(underscored_float_value("-0_0").is_some_and(f64::is_sign_negative));
    for raw in [
        "1__0.5", "1_.5", "1._5", "_1.5", "1.5_", "1_", "_", "1_a", "1.5",
    ] {
        assert_eq!(underscored_float_value(raw), None, "{raw}");
        assert!(!is_spelled_float(raw), "{raw}");
    }
}

#[test]
fn preservable_float_literal_text_returns_none_when_already_preservable() {
    // Callers check `is_preservable_float_literal` first; this function
    // is only the fallback, so it must not also claim the already-ok case.
    for s in ["2.0", "-2.0", "1e100", "0.5"] {
        assert_eq!(preservable_float_literal_text(s), None, "input: {s:?}");
    }
}

#[test]
fn preservable_float_literal_text_strips_leading_plus() {
    assert_eq!(
        preservable_float_literal_text("+1.0"),
        Some("1.0".to_string())
    );
    assert_eq!(
        preservable_float_literal_text("+2.5e10"),
        Some("2.5e10".to_string())
    );
}

#[test]
fn preservable_float_literal_text_completes_a_bare_trailing_dot() {
    assert_eq!(
        preservable_float_literal_text("1."),
        Some("1.0".to_string())
    );
    assert_eq!(
        preservable_float_literal_text("-1."),
        Some("-1.0".to_string())
    );
}

#[test]
fn preservable_float_literal_text_strips_redundant_leading_zero() {
    assert_eq!(
        preservable_float_literal_text("007e2"),
        Some("7e2".to_string())
    );
    assert_eq!(
        preservable_float_literal_text("-007e2"),
        Some("-7e2".to_string())
    );
    assert_eq!(
        preservable_float_literal_text("007.500"),
        Some("7.500".to_string())
    );
}

#[test]
fn preservable_float_literal_text_composes_multiple_transforms() {
    // Leading `+` AND a redundant leading zero, in one literal.
    assert_eq!(
        preservable_float_literal_text("+007e2"),
        Some("7e2".to_string())
    );
    // Leading `+` AND a bare trailing dot.
    assert_eq!(
        preservable_float_literal_text("+1."),
        Some("1.0".to_string())
    );
}

/// Code review: a naive whole-string trailing-dot check (`s.strip_suffix('.')`)
/// misses a bare dot immediately before an exponent marker, since the
/// exponent digits are the actual string suffix, not the dot. Confirms
/// the mantissa/exponent split fixes this for every combination of
/// leading `+` and redundant leading zero too.
#[test]
fn preservable_float_literal_text_completes_a_trailing_dot_before_an_exponent() {
    assert_eq!(
        preservable_float_literal_text("1.e5"),
        Some("1.0e5".to_string())
    );
    assert_eq!(
        preservable_float_literal_text("+1.e5"),
        Some("1.0e5".to_string())
    );
    assert_eq!(
        preservable_float_literal_text("007.e2"),
        Some("7.0e2".to_string())
    );
    assert_eq!(
        preservable_float_literal_text("-1.e5"),
        Some("-1.0e5".to_string())
    );
}

#[test]
fn preservable_float_literal_text_none_when_normalized_form_still_invalid() {
    // `+1.2.3` normalizes (strip `+`) to `1.2.3`, which is still not a
    // single valid number -- #966's own multi-dot precedent, not
    // something this function should paper over.
    assert_eq!(preservable_float_literal_text("+1.2.3"), None);
    // No dot or exponent at all after stripping -- not float-shaped.
    assert_eq!(preservable_float_literal_text("+5"), None);
}

/// #3040: the normalizing fallback has no digit cap either, including a bare trailing dot
/// on a long mantissa.
#[test]
fn preservable_float_literal_text_has_no_digit_cap_3040() {
    let long = "1".repeat(40);
    assert_eq!(
        preservable_float_literal_text(&format!("+1.{long}")),
        Some(format!("1.{long}"))
    );
    assert_eq!(
        preservable_float_literal_text(&format!("{long}.")),
        Some(format!("{long}.0"))
    );
}

/// #8181: yq's `-e` tag rule, in the `!!` and the verbatim spelling of the core tags.
#[test]
fn yq_tagged_no_match_reads_the_core_null_and_bool_tags_8181() {
    assert_eq!(yq_tagged_no_match("x", "!!null"), Some(true));
    assert_eq!(
        yq_tagged_no_match("", "!<tag:yaml.org,2002:null>"),
        Some(true)
    );
    assert_eq!(yq_tagged_no_match("false", "!!bool"), Some(true));
    assert_eq!(
        yq_tagged_no_match("false", "!<tag:yaml.org,2002:bool>"),
        Some(true)
    );
    assert_eq!(yq_tagged_no_match("False", "!!bool"), Some(false));
    assert_eq!(
        yq_tagged_no_match("no", "!<tag:yaml.org,2002:bool>"),
        Some(false)
    );
    assert_eq!(yq_tagged_no_match("false", "!!str"), None);
    assert_eq!(
        yq_tagged_no_match("false", "!<tag:yaml.org,2002:str>"),
        None
    );
    assert_eq!(yq_tagged_no_match("false", "!foo"), None);
    assert_eq!(
        yq_tagged_no_match("false", "!<tag:yaml.org,2002:bool"),
        None
    );
}
