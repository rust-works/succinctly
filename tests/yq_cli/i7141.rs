//! #7141 (the JSON slice): go-yaml types an unsigned integer it reads with `ParseUint` (base 0: decimal, `_`
//! separators, `0x`, `0o`, `0b`, a leading `0` for octal) as `!!int` up to 2^64 - 1, and yq's JSON encoder then calls
//! `ParseInt` on its text, which refuses 2^63 and above: `-o json` of such a scalar is
//! `strconv.ParseInt: parsing "9223372036854775808": value out of range` (the digits alone for `0x` and `0o`,
//! `invalid syntax` with the prefix kept for `0b` and a capital `0O`), wrapped once per node up to the root.
//! `succinctly yq` printed the decimal as a rounded float (`9223372036854776000.0`) and a `0x` spelling as a string.
//! A sign, `.0`, 2^64 and above, and the YAML and props encoders are not affected, as in yq.
//!
//! Every row was captured from yq v4.53.3. What still differs, listed in `limitations.md`:
//! arithmetic and comparisons, values the filter builds (`[.a]`), container-level `to_json`/`@json`,
//! `sort` exit 1 vs panic, and the owned routes.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// `(document, filter, yq's error line)` under `-o json -I=0`.
const ERRS: &[(&str, &str, &str)] = &[
    ("a: 9223372036854775808\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"9223372036854775808\": value out of range"),
    ("- 9223372036854775808\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"9223372036854775808\": value out of range"),
    ("k:\n  - 9223372036854775808\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"9223372036854775808\": value out of range"),
    ("a: 9223372036854775808\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"9223372036854775808\": value out of range"),
    ("a: 18446744073709551615\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"18446744073709551615\": value out of range"),
    ("- 18446744073709551615\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"18446744073709551615\": value out of range"),
    ("k:\n  - 18446744073709551615\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"18446744073709551615\": value out of range"),
    ("a: 18446744073709551615\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"18446744073709551615\": value out of range"),
    ("a: 9_223_372_036_854_775_808\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"9223372036854775808\": value out of range"),
    ("- 9_223_372_036_854_775_808\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"9223372036854775808\": value out of range"),
    ("k:\n  - 9_223_372_036_854_775_808\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"9223372036854775808\": value out of range"),
    ("a: 9_223_372_036_854_775_808\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"9223372036854775808\": value out of range"),
    ("a: 0x8000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"8000000000000000\": value out of range"),
    ("- 0x8000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"8000000000000000\": value out of range"),
    ("k:\n  - 0x8000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"8000000000000000\": value out of range"),
    ("a: 0x8000000000000000\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"8000000000000000\": value out of range"),
    ("a: 0xFFFFFFFFFFFFFFFF\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"FFFFFFFFFFFFFFFF\": value out of range"),
    ("- 0xFFFFFFFFFFFFFFFF\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"FFFFFFFFFFFFFFFF\": value out of range"),
    ("k:\n  - 0xFFFFFFFFFFFFFFFF\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"FFFFFFFFFFFFFFFF\": value out of range"),
    ("a: 0xFFFFFFFFFFFFFFFF\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"FFFFFFFFFFFFFFFF\": value out of range"),
    ("a: 0XFfFfFfFfFfFfFfFf\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"FfFfFfFfFfFfFfFf\": value out of range"),
    ("- 0XFfFfFfFfFfFfFfFf\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"FfFfFfFfFfFfFfFf\": value out of range"),
    ("k:\n  - 0XFfFfFfFfFfFfFfFf\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"FfFfFfFfFfFfFfFf\": value out of range"),
    ("a: 0XFfFfFfFfFfFfFfFf\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"FfFfFfFfFfFfFfFf\": value out of range"),
    ("a: 0x8_000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"8000000000000000\": value out of range"),
    ("- 0x8_000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"8000000000000000\": value out of range"),
    ("k:\n  - 0x8_000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"8000000000000000\": value out of range"),
    ("a: 0x8_000000000000000\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"8000000000000000\": value out of range"),
    ("a: 0o1000000000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"1000000000000000000000\": value out of range"),
    ("- 0o1000000000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"1000000000000000000000\": value out of range"),
    ("k:\n  - 0o1000000000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"1000000000000000000000\": value out of range"),
    ("a: 0o1000000000000000000000\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"1000000000000000000000\": value out of range"),
    ("a: 0O1777777777777777777777\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0O1777777777777777777777\": invalid syntax"),
    ("- 0O1777777777777777777777\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0O1777777777777777777777\": invalid syntax"),
    ("k:\n  - 0O1777777777777777777777\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0O1777777777777777777777\": invalid syntax"),
    ("a: 0O1777777777777777777777\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0O1777777777777777777777\": invalid syntax"),
    ("a: 0b1000000000000000000000000000000000000000000000000000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0b1000000000000000000000000000000000000000000000000000000000000000\": invalid syntax"),
    ("- 0b1000000000000000000000000000000000000000000000000000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0b1000000000000000000000000000000000000000000000000000000000000000\": invalid syntax"),
    ("k:\n  - 0b1000000000000000000000000000000000000000000000000000000000000000\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0b1000000000000000000000000000000000000000000000000000000000000000\": invalid syntax"),
    ("a: 0b1000000000000000000000000000000000000000000000000000000000000000\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0b1000000000000000000000000000000000000000000000000000000000000000\": invalid syntax"),
    ("a: 0B1111111111111111111111111111111111111111111111111111111111111111\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0B1111111111111111111111111111111111111111111111111111111111111111\": invalid syntax"),
    ("- 0B1111111111111111111111111111111111111111111111111111111111111111\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0B1111111111111111111111111111111111111111111111111111111111111111\": invalid syntax"),
    ("k:\n  - 0B1111111111111111111111111111111111111111111111111111111111111111\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0B1111111111111111111111111111111111111111111111111111111111111111\": invalid syntax"),
    ("a: 0B1111111111111111111111111111111111111111111111111111111111111111\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"0B1111111111111111111111111111111111111111111111111111111111111111\": invalid syntax"),
    ("a: 01777777777777777777777\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"01777777777777777777777\": value out of range"),
    ("- 01777777777777777777777\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"01777777777777777777777\": value out of range"),
    ("k:\n  - 01777777777777777777777\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"01777777777777777777777\": value out of range"),
    ("a: 01777777777777777777777\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"01777777777777777777777\": value out of range"),
    ("a: 12345678901234567890\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"12345678901234567890\": value out of range"),
    ("- 12345678901234567890\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"12345678901234567890\": value out of range"),
    ("k:\n  - 12345678901234567890\n", ".", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"12345678901234567890\": value out of range"),
    ("a: 12345678901234567890\n", ".a", "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"12345678901234567890\": value out of range"),
];

/// `(document, flags, stdout)`: what is not an error.
const OKS: &[(&str, &str, &str)] = &[
    (
        "a: 9223372036854775807\n",
        "-o json -I=0 .",
        "{\"a\":9223372036854775807}\n",
    ),
    (
        "a: 9223372036854775807\n",
        "-o yaml .",
        "a: 9223372036854775807\n",
    ),
    (
        "a: 18446744073709551616\n",
        "-o json -I=0 .",
        "{\"a\":18446744073709552000.0}\n",
    ),
    (
        "a: 18446744073709551616\n",
        "-o yaml .",
        "a: 18446744073709551616\n",
    ),
    (
        "a: +9223372036854775808\n",
        "-o json -I=0 .",
        "{\"a\":9223372036854776000.0}\n",
    ),
    (
        "a: +9223372036854775808\n",
        "-o yaml .",
        "a: +9223372036854775808\n",
    ),
    (
        "a: 0x10000000000000000\n",
        "-o json -I=0 .",
        "{\"a\":\"0x10000000000000000\"}\n",
    ),
    (
        "a: 0x10000000000000000\n",
        "-o yaml .",
        "a: 0x10000000000000000\n",
    ),
    (
        "a: 0x7FFFFFFFFFFFFFFF\n",
        "-o json -I=0 .",
        "{\"a\":9223372036854775807}\n",
    ),
    (
        "a: 0x7FFFFFFFFFFFFFFF\n",
        "-o yaml .",
        "a: 0x7FFFFFFFFFFFFFFF\n",
    ),
    (
        "a: -9223372036854775809\n",
        "-o json -I=0 .",
        "{\"a\":-9223372036854776000.0}\n",
    ),
    (
        "a: -9223372036854775809\n",
        "-o yaml .",
        "a: -9223372036854775809\n",
    ),
    (
        "a: 9223372036854775808.0\n",
        "-o json -I=0 .",
        "{\"a\":9223372036854775808.0}\n",
    ),
    (
        "a: 9223372036854775808.0\n",
        "-o yaml .",
        "a: 9223372036854775808.0\n",
    ),
    (
        "a: 1234567890123456789\n",
        "-o json -I=0 .",
        "{\"a\":1234567890123456789}\n",
    ),
    (
        "a: 1234567890123456789\n",
        "-o yaml .",
        "a: 1234567890123456789\n",
    ),
    ("a: 0x\n", "-o json -I=0 .", "{\"a\":\"0x\"}\n"),
    ("a: 0x\n", "-o yaml .", "a: 0x\n"),
    (
        "a: 0b2000000000000000000000000000000000000000000000000000000000000000\n",
        "-o json -I=0 .",
        "{\"a\":\"0b2000000000000000000000000000000000000000000000000000000000000000\"}\n",
    ),
    (
        "a: 0b2000000000000000000000000000000000000000000000000000000000000000\n",
        "-o yaml .",
        "a: 0b2000000000000000000000000000000000000000000000000000000000000000\n",
    ),
    (
        "a: 9223372036854775808\n",
        "-o yaml .",
        "a: 9223372036854775808\n",
    ),
    (
        "a: 9223372036854775808\n",
        "-o props .",
        "a = 9223372036854775808\n",
    ),
    (
        "a: 0x8000000000000000\n",
        "-o yaml .",
        "a: 0x8000000000000000\n",
    ),
    (
        "a: 0x8000000000000000\n",
        "-o props .",
        "a = 0x8000000000000000\n",
    ),
];

fn error_line(stderr: &str) -> &str {
    stderr.lines().next().unwrap_or("")
}

#[test]
fn an_integer_past_i64_fails_in_json_output_as_in_yq_7141() -> Result<()> {
    for &(doc, filter, want) in ERRS {
        let (_, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o", "json", "-I=0"])?;
        assert_eq!(code, 1, "{doc:?} {filter}");
        assert_eq!(error_line(&stderr), want, "{doc:?} {filter}");
    }
    Ok(())
}

#[test]
fn an_integer_that_fits_a_float_or_a_string_or_is_not_json_is_unchanged_7141() -> Result<()> {
    for &(doc, flags, want) in OKS {
        let flags: Vec<&str> = flags.split(' ').filter(|f| *f != ".").collect();
        let (stdout, _, code) = run_yq_stdin_with_stderr(".", doc, &flags)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{doc:?} {flags:?}");
    }
    Ok(())
}

#[test]
fn u64_int_tag_tostring_json_sort_and_explicit_int_tag_7141() -> Result<()> {
    let dec = "a: 9223372036854775808\n";
    let hex = "a: 0x8000000000000000\n";
    let pi_dec = "Error: strconv.ParseInt: parsing \"9223372036854775808\": value out of range";
    let pf_hex = "Error: strconv.ParseFloat: parsing \"0x8000000000000000\": invalid syntax";
    let w = "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing ";
    let b64 = "Error: cannot encode !!int as base64, can only operate on strings";
    for doc in [
        dec,
        "a: 18446744073709551615\n",
        "a: 9_223_372_036_854_775_808\n",
        hex,
        "a: 0o1000000000000000000000\n",
        "a: 0O1777777777777777777777\n",
        "a: 0b1000000000000000000000000000000000000000000000000000000000000000\n",
        "a: 01777777777777777777777\n",
        "a: !!int 9223372036854775808\n",
        "a: !!int abc\n",
        "a: !!int\n",
    ] {
        for f in [".a | tag", ".a | type"] {
            let (out, _, code) = run_yq_stdin_with_stderr(f, doc, &[])?;
            assert_eq!((out.as_str(), code), ("!!int\n", 0), "{doc:?} {f}");
        }
        let (_, err, code) = run_yq_stdin_with_stderr(".a | @base64", doc, &[])?;
        assert_eq!((error_line(&err), code), (b64, 1), "{doc:?}");
    }
    let errs: &[(&str, &str, &[&str], &str)] = &[
        (
            dec,
            ".a | to_json",
            &[],
            "\"9223372036854775808\": value out of range",
        ),
        (
            dec,
            ".a | to_json(0)",
            &[],
            "\"9223372036854775808\": value out of range",
        ),
        (
            dec,
            ".a | @json",
            &[],
            "\"9223372036854775808\": value out of range",
        ),
        (
            hex,
            ".a | @json",
            &[],
            "\"8000000000000000\": value out of range",
        ),
        (
            "a: !!int abc\n",
            ".a | to_json",
            &[],
            "\"abc\": invalid syntax",
        ),
        ("a: !!int\n", ".a | to_json", &[], "\"\": invalid syntax"),
        (
            "a: !!int\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"\": invalid syntax",
        ),
        (
            "a: !!int \"\"\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"\": invalid syntax",
        ),
        (
            "a: !!int 9223372036854775808\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"9223372036854775808\": value out of range",
        ),
        (
            "a: !!int 18446744073709551616\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"18446744073709551616\": value out of range",
        ),
        (
            "a: !!int -9223372036854775809\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"-9223372036854775809\": value out of range",
        ),
        (
            "a: !!int \"0x8000000000000000\"\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"8000000000000000\": value out of range",
        ),
        (
            "a: !!int \"0o1000000000000000000000\"\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"1000000000000000000000\": value out of range",
        ),
        (
            "a: !!int 0x10000000000000000g\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"10000000000000000g\": value out of range",
        ),
        (
            "a: !!int 0xFFFFFFFFFFFFFFFFg\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"FFFFFFFFFFFFFFFFg\": invalid syntax",
        ),
        (
            "a: !!int null\n",
            ".a | to_json",
            &[],
            "\"null\": invalid syntax",
        ),
        ("a: !!int ~\n", ".a | to_json", &[], "\"~\": invalid syntax"),
        (
            "a: !!int 0X8000000000000000\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"8000000000000000\": value out of range",
        ),
        (
            "a: !!int 0x-8000000000000001\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"-8000000000000001\": value out of range",
        ),
        (
            "a: !!int 0x+8000000000000000\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"+8000000000000000\": value out of range",
        ),
        (
            "a: !!int 0o-1000000000000000000001\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"-1000000000000000000001\": value out of range",
        ),
        (
            "a: !<tag:yaml.org,2002:int> abc\n",
            ".a",
            &["-o", "json", "-I=0"],
            "\"abc\": invalid syntax",
        ),
    ];
    for &(doc, filter, flags, tail) in errs {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!(
            (error_line(&err), code),
            (format!("{w}{tail}").as_str(), 1),
            "{doc:?} {filter}"
        );
    }
    for &(doc, filter, want) in &[
        (
            "9223372036854775808\n",
            "sort",
            "Error: node at path [] is not an array or map (it's a !!int)",
        ),
        ("a: [9223372036854775808, 1]\n", ".a | sort", pi_dec),
        ("a: [9223372036854775808, 1]\n", ".a | min", pi_dec),
        ("a: [9223372036854775808, 1]\n", ".a | max", pi_dec),
        ("a: [0x8000000000000000, 1.0]\n", ".a | sort", pf_hex),
        (
            "a: [9223372036854775808, 18446744073709551615]\n",
            ".a | sort",
            "Error: strconv.ParseInt: parsing \"18446744073709551615\": value out of range",
        ),
        (
            "a: [!!int \"1\", 9223372036854775808]\n",
            ".a | sort",
            pi_dec,
        ),
    ] {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((error_line(&err), code), (want, 1), "{doc:?} {filter}");
    }
    let oks: &[(&str, &str, &[&str], &str)] = &[
        (dec, ".a | tostring", &[], "9223372036854775808\n"),
        (dec, "[.a | tostring]", &[], "- \"9223372036854775808\"\n"),
        (hex, "[.a | tostring]", &[], "- \"0x8000000000000000\"\n"),
        ("k: &a 9223372036854775808\nb: *a\n", ".b | tag", &[], "\n"),
        ("a: !!str 9223372036854775808\n", ".a | tag", &[], "!!str\n"),
        ("a: !!int 08\n", ".a | tag", &[], "!!int\n"),
        (
            "a: [9223372036854775808, 1.0]\n",
            ".a | sort",
            &[],
            "[1.0, 9223372036854775808]\n",
        ),
        (
            "a: [9_223_372_036_854_775_808, 1.0]\n",
            ".a | sort",
            &[],
            "[1.0, 9_223_372_036_854_775_808]\n",
        ),
        (
            "a: [!!str 1, 9223372036854775808]\n",
            ".a | sort",
            &[],
            "[!!str 1, 9223372036854775808]\n",
        ),
        (
            "a: [9223372036854775808, 9223372036854775808]\n",
            ".a | unique",
            &[],
            "[9223372036854775808]\n",
        ),
        (
            "{\"a\":9223372036854775808}\n",
            ".a | @json",
            &["-p", "json"],
            "9223372036854775807\n",
        ),
        ("a: !!int 08\n", ".a", &["-o", "json", "-I=0"], "8\n"),
    ];
    for &(doc, filter, flags, want) in oks {
        let (out, _, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((out.as_str(), code), (want, 0), "{doc:?} {filter}");
    }
    Ok(())
}
