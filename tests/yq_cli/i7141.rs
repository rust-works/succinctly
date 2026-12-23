//! #7141 (the JSON slice): go-yaml types an unsigned integer it reads with `ParseUint` (base 0: decimal, `_`
//! separators, `0x`, `0o`, `0b`, a leading `0` for octal) as `!!int` up to 2^64 - 1, and yq's JSON encoder then calls
//! `ParseInt` on its text, which refuses 2^63 and above: `-o json` of such a scalar is
//! `strconv.ParseInt: parsing "9223372036854775808": value out of range` (the digits alone for `0x` and `0o`,
//! `invalid syntax` with the prefix kept for `0b` and a capital `0O`), wrapped once per node up to the root.
//! `succinctly yq` printed the decimal as a rounded float (`9223372036854776000.0`) and a `0x` spelling as a string.
//! A sign, `.0`, 2^64 and above, and the YAML and props encoders are not affected, as in yq.
//!
//! Every row was captured from yq v4.53.3. What still differs, listed in `limitations.md`:
//! values the filter builds (`[.a]`, `{"k": .a}`), direct alias reads (`.b | to_json`),
//! `sort` exit 1 vs panic, and the owned routes (`--eval-all`, `--slurp`).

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
    let jf: &[&str] = &["-o", "json", "-I=0"];
    #[rustfmt::skip]
    let errs: &[(&str, &str, &[&str], &str)] = &[
        (dec, ".a | to_json", &[], "\"9223372036854775808\": value out of range"),
        (dec, ".a | to_json(0)", &[], "\"9223372036854775808\": value out of range"),
        (dec, ".a | @json", &[], "\"9223372036854775808\": value out of range"),
        (hex, ".a | @json", &[], "\"8000000000000000\": value out of range"),
        ("a: !!int abc\n", ".a | to_json", &[], "\"abc\": invalid syntax"),
        ("a: !!int\n", ".a | to_json", &[], "\"\": invalid syntax"),
        ("a: !!int\n", ".a", jf, "\"\": invalid syntax"),
        ("a: !!int \"\"\n", ".a", jf, "\"\": invalid syntax"),
        ("a: !!int 9223372036854775808\n", ".a", jf, "\"9223372036854775808\": value out of range"),
        ("a: !!int 18446744073709551616\n", ".a", jf, "\"18446744073709551616\": value out of range"),
        ("a: !!int -9223372036854775809\n", ".a", jf, "\"-9223372036854775809\": value out of range"),
        ("a: !!int \"0x8000000000000000\"\n", ".a", jf, "\"8000000000000000\": value out of range"),
        ("a: !!int \"0o1000000000000000000000\"\n", ".a", jf, "\"1000000000000000000000\": value out of range"),
        ("a: !!int 0x10000000000000000g\n", ".a", jf, "\"10000000000000000g\": value out of range"),
        ("a: !!int 0xFFFFFFFFFFFFFFFFg\n", ".a", jf, "\"FFFFFFFFFFFFFFFFg\": invalid syntax"),
        ("a: !!int null\n", ".a | to_json", &[], "\"null\": invalid syntax"),
        ("a: !!int ~\n", ".a | to_json", &[], "\"~\": invalid syntax"),
        ("a: !!int 0X8000000000000000\n", ".a", jf, "\"8000000000000000\": value out of range"),
        ("a: !!int 0x-8000000000000001\n", ".a", jf, "\"-8000000000000001\": value out of range"),
        ("a: !!int 0x+8000000000000000\n", ".a", jf, "\"+8000000000000000\": value out of range"),
        ("a: !!int 0o-1000000000000000000001\n", ".a", jf, "\"-1000000000000000000001\": value out of range"),
        ("a: !<tag:yaml.org,2002:int> abc\n", ".a", jf, "\"abc\": invalid syntax"),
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

#[test]
fn u64_int_arith_cmp_and_container_json_7141() -> Result<()> {
    let dec = "a: 9223372036854775808\n";
    let hex = "a: 0x8000000000000000\n";
    let oct = "a: 01000000000000000000000\n";
    let und = "a: 9_223_372_036_854_775_808\n";
    let pi = |q: &str, why: &str| format!("Error: strconv.ParseInt: parsing \"{q}\": {why}");
    let pf = |q: &str| format!("Error: strconv.ParseFloat: parsing \"{q}\": invalid syntax");
    let pi_d = pi("9223372036854775808", "value out of range");
    let pi_h = pi("8000000000000000", "value out of range");
    let pf_h = pf("0x8000000000000000");
    let w = "json: error calling MarshalJSON for type *yqlib.CandidateNode: ";
    let mj = |n: usize, tail: &str| format!("Error: {}{tail}", w.repeat(n));
    #[rustfmt::skip]
    let errs: &[(&str, &str, String)] = &[
        (dec, ".a + 1", pi_d.clone()), (dec, "1 + .a", pi_d.clone()),
        (dec, ".a - 1", pi_d.clone()), (dec, "0 - .a", pi_d.clone()),
        (dec, ".a * 2", pi_d.clone()), (dec, "2 * .a", pi_d.clone()),
        (dec, ".a % 2", pi_d.clone()), (dec, ".a % 0", pi_d.clone()),
        (dec, ".a * \"x\"", pi_d.clone()), (dec, "\"x\" * .a", pi_d.clone()),
        (dec, ".a < 1", pi_d.clone()), (dec, "1 < .a", pi_d.clone()),
        ("9223372036854775808\n", "select(. < 1)", pi_d.clone()),
        ("a: 18446744073709551615\n", ".a + 1", pi("18446744073709551615", "value out of range")),
        (und, ".a + 1", pi_d.clone()), (oct, ".a + 1", pi("01000000000000000000000", "value out of range")),
        (hex, ".a + 1", pi_h.clone()), (hex, "1 + .a", pi_h.clone()),
        (hex, ".a + 1.5", pf_h.clone()), (hex, "1.5 + .a", pf_h.clone()),
        (hex, ".a / 2", pf_h.clone()), (hex, ".a < 1.5", pf_h.clone()),
        (hex, ".a * 1.5", pf_h.clone()), (hex, "1.5 * .a", pf_h),
        ("a: 0x8000000000000000\nb: 0x8000000000000000\n", ".a + .b", pi_h.clone()),
        ("a: 0x8000000000000000\nb: 0x8000000000000000\n", ".a * .b", pi_h.clone()),
        ("a: !!int 1e309\n", ".a + 1.5", "Error: strconv.ParseFloat: parsing \"1e309\": value out of range".into()),
        ("a: 9223372036854775808\nb: .inf\n", ".a < .b", pf(".inf")),
        ("a: 9223372036854775808\nb: .inf\n", ".a + .b", pf(".inf")),
        ("a: 0o1000000000000000000000\n", ".a + 1", pi("1000000000000000000000", "value out of range")),
        ("a: 0O1777777777777777777777\n", ".a + 1", pi("0O1777777777777777777777", "invalid syntax")),
        ("a: 0b1000000000000000000000000000000000000000000000000000000000000000\n", ".a / 2", pf("0b1000000000000000000000000000000000000000000000000000000000000000")),
        ("a: !!int 9223372036854775808\n", ".a + 1", pi_d.clone()),
        ("a: !!int abc\n", ".a + 1.5", pf("abc")),
        ("a: !!int\n", ".a + 1", pi("", "invalid syntax")),
        ("a: !!int -9223372036854775809\n", ".a + 1", pi("-9223372036854775809", "value out of range")),
        ("a: 9223372036854775808\nb: 0x8000000000000000\n", ".a + .b", pi_d.clone()),
        ("a: 9223372036854775808\nb: 0x8000000000000000\n", ".b < .a", pi_h),
        (dec, ".a + null", "Error: !!int cannot be added to !!null".into()),
        (dec, ".a - null", "Error: !!int cannot be added to !!null".into()),
        (dec, "null * .a", "Error: cannot multiply !!null with !!int".into()),
        (dec, ".a / \"x\"", "Error: !!int cannot be divided by !!str".into()),
        (dec, ".a % \"x\"", "Error: !!int cannot modulo by !!str".into()),
        (dec, ".a < \"x\"", "Error: !!int not yet supported for comparison".into()),
        (dec, "\"x\" < .a", "Error: !!str not yet supported for comparison".into()),
        (dec, ". | to_json", mj(2, &pi_d[7..])),
        (dec, ". | to_json(0)", mj(2, &pi_d[7..])),
        (dec, ". | @json", mj(2, &pi_d[7..])),
        ("a: [1, 9223372036854775808]\n", ".a | to_json", mj(2, &pi_d[7..])),
        ("a: [1, 9223372036854775808]\n", ". | @json", mj(3, &pi_d[7..])),
        ("k:\n  m:\n    - 9223372036854775808\n", ". | to_json", mj(4, &pi_d[7..])),
        ("a: 9223372036854775808\nb: 18446744073709551615\n", ". | to_json", mj(2, &pi_d[7..])),
        ("a: &a 9223372036854775808\nb: *a\n", ". | to_json", mj(2, &pi_d[7..])),
        ("a: !!int abc\n", ". | to_json", mj(2, "strconv.ParseInt: parsing \"abc\": invalid syntax")),
    ];
    for (doc, filter, want) in errs {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (error_line(&err), code),
            (want.as_str(), 1),
            "{doc:?} {filter}"
        );
    }
    #[rustfmt::skip]
    let oks: &[(&str, &str, &[&str], &str)] = &[
        (dec, ".a + 1.5", &[], "9.223372036854776e+18\n"),
        (dec, "1.5 - .a", &[], "-9.223372036854776e+18\n"),
        (dec, ".a * 1.5", &[], "1.3835058055282164e+19\n"),
        (dec, ".a / 2", &[], "4.611686018427388e+18\n"),
        (dec, ".a / 0", &[], "+Inf\n"),
        (dec, ".a / .a", &[], "1\n"),
        (dec, ".a % 1.5", &[], "0.5\n"),
        (dec, "1.5 % .a", &[], "1.5\n"),
        (dec, ".a + \"x\"", &[], "9223372036854775808x\n"),
        (dec, "\"x\" + .a", &[], "x9223372036854775808\n"),
        (hex, ".a + \"x\"", &[], "0x8000000000000000x\n"),
        (dec, "null + .a", &[], "9223372036854775808\n"),
        (dec, "null - .a", &[], "9223372036854775808\n"),
        (dec, ".a * null", &[], "9223372036854775808\n"),
        (hex, "(null + .a) | tag", &[], "!!int\n"),
        (hex, "(.a * null) | tag", &[], "!!int\n"),
        (und, ".a + 1.5", &[], "9.223372036854776e+18\n"),
        (oct, ".a + 1.5", &[], "1e+21\n"),
        (oct, ".a / 2", &[], "5e+20\n"),
        (oct, ".a < 1e22", &[], "true\n"),
        ("a: !!int -9223372036854775809\n", ".a + 1.5", &[], "-9.223372036854776e+18\n"),
        ("a: !!int 1.5\n", ".a + 1.5", &[], "3\n"),
        ("a: !!int 1e5\n", ".a / 2", &[], "50000\n"),
        (dec, "([] + .a) | length", &[], "1\n"),
        (dec, ".a < 1.5", &[], "false\n"), (dec, ".a <= 9223372036854775808.0", &[], "true\n"),
        (dec, ".a > 1.5", &[], "true\n"), (dec, ".a >= 9223372036854775808.0", &[], "true\n"),
        (dec, ".a < null", &[], "false\n"), (dec, "null < .a", &[], "false\n"),
        (dec, ".a == \"9223372036854775808\"", &[], "true\n"),
        (dec, ".a == 9223372036854775808.0", &[], "false\n"),
        (dec, ".a == 1", &[], "false\n"), (dec, ".a != null", &[], "true\n"),
        ("9223372036854775808\n", "select(. == \"9223372036854775808\")", &[], "9223372036854775808\n"),
        ("a: 9223372036854775808\nb: 0x8000000000000000\n", ".a == .b", &[], "false\n"),
        ("a: 9223372036854775808\nb: 9223372036854775808\n", ".a == .b", &[], "true\n"),
        ("a: 18446744073709551616\n", ". | to_json(0)", &[], "{\"a\":18446744073709552000.0}\n"),
        ("a: 9223372036854775807\n", ". | to_json(0)", &[], "{\"a\":9223372036854775807}\n"),
        ("{\"a\":9223372036854775808}\n", ". | to_json(0)", &["-p", "json"], "{\"a\":9223372036854775807}\n"),
    ];
    for &(doc, filter, flags, want) in oks {
        let (out, _, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((out.as_str(), code), (want, 0), "{doc:?} {filter}");
    }
    let (_, _, code) = run_yq_stdin_with_stderr(". | to_json", "a: &a\n  sub:\n    <<: *a\n", &[])?;
    assert_eq!(code, 1, "cyclic merge key must terminate with error");
    Ok(())
}

#[test]
fn u64_int_explicit_tag_underscored_floats_and_inputs_7141() -> Result<()> {
    let jf: &[&str] = &["-o", "json", "-I=0"];
    let w = "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: ";
    let pi = |q: &str, why: &str| format!("Error: strconv.ParseInt: parsing \"{q}\": {why}");
    let pf = |q: &str| format!("Error: strconv.ParseFloat: parsing \"{q}\": invalid syntax");
    let bad_f = "a: 9223372036854775808__0\n";
    let pf_f = pf("9223372036854775808__0");
    let pf_h = pf("0x8000000000000000");
    let pi_d = pi("9223372036854775808", "value out of range");
    let pi_h = pi("8000000000000000", "value out of range");
    let b64_f = "Error: cannot encode !!float as base64, can only operate on strings";
    let b64_i = "Error: cannot encode !!int as base64, can only operate on strings";
    let mj = |tail: &str| format!("{w}{tail}");

    for s in [
        "9223372036854775808__0",
        "1__0.5",
        "1.5_",
        "1_e5",
        "1_.2",
        "1._2",
        "1e_2",
        "08_",
        "09_",
        "1._",
        "1_.",
        "-9223372036854775808__0",
        "+9223372036854775808__0",
        "09__1",
        "08__0",
    ] {
        let doc = format!("a: {s}\n");
        let want_err = mj(&pf(s)[7..]);
        let (out, _, code) = run_yq_stdin_with_stderr(".a | tag", &doc, &[])?;
        assert_eq!((out.as_str(), code), ("!!float\n", 0), "{s} tag");
        let (_, err, code) = run_yq_stdin_with_stderr(".a", &doc, jf)?;
        assert_eq!((error_line(&err), code), (want_err.as_str(), 1), "{s} json");
    }

    #[rustfmt::skip]
    let errs: &[(&str, &str, &[&str], String)] = &[
        (bad_f, ".a | @base64", &[], b64_f.into()),
        (bad_f, ".a | to_json", &[], mj(&pf_f[7..])),
        (bad_f, ".a | @json", &[], mj(&pf_f[7..])),
        (bad_f, ".", jf, format!("{w}{}", &mj(&pf_f[7..])[7..])),
        (bad_f, ".a + 1", &[], pf_f.clone()), (bad_f, "1 + .a", &[], pf_f.clone()),
        (bad_f, ".a + 1.5", &[], pf_f.clone()), (bad_f, ".a - 1", &[], pf_f.clone()),
        (bad_f, ".a * 2", &[], pf_f.clone()), (bad_f, ".a / 2", &[], pf_f.clone()),
        (bad_f, ".a % 2", &[], pf_f.clone()), (bad_f, ".a < 1", &[], pf_f.clone()),
        (bad_f, "1 < .a", &[], pf_f.clone()), (bad_f, ".a < 1.5", &[], pf_f.clone()),
        (bad_f, ".a * \"x\"", &[], "Error: cannot multiply !!float with !!str".into()),
        (bad_f, "\"x\" * .a", &[], "Error: cannot multiply !!str with !!float".into()),
        (bad_f, ".a + null", &[], "Error: !!float cannot be added to !!null".into()),
        (bad_f, ".a - null", &[], "Error: !!float cannot be added to !!null".into()),
        (bad_f, "null * .a", &[], "Error: cannot multiply !!null with !!float".into()),
        (bad_f, ".a / \"x\"", &[], "Error: !!float cannot be divided by !!str".into()),
        (bad_f, ".a % \"x\"", &[], "Error: !!float cannot modulo by !!str".into()),
        (bad_f, ".a < \"x\"", &[], "Error: !!float not yet supported for comparison".into()),
        (bad_f, "\"x\" < .a", &[], "Error: !!str not yet supported for comparison".into()),
        ("9223372036854775808__0\n", "sort", &[], "Error: node at path [] is not an array or map (it's a !!float)".into()),
        ("a: [9223372036854775808__0, 1]\n", ".a | sort", &[], pf_f.clone()),
        ("a: [9223372036854775808__0, 1.0]\n", ".a | sort", &[], pf_f.clone()),
        ("a: [0x8000000000000000, 9223372036854775808__0]\n", ".a | sort", &[], pf_f.clone()),
        ("a: 0x8000000000000000\nb: 9223372036854775808__0\n", ".a + .b", &[], pf_h),
        ("a: 9223372036854775808__0\nb: 0x8000000000000000\n", ".a + .b", &[], pf_f.clone()),
        ("a: !!int \"9223372036854775808\"\n", ".a + 1", &[], pi_d.clone()),
        ("a: !!int \"9223372036854775808\"\n", ".a < 1", &[], pi_d.clone()),
        ("a: !!int \"9223372036854775808\"\n", ".a | to_json", &[], mj(&pi_d[7..])),
        ("a: !!int \"9223372036854775808\"\n", ".a | @json", &[], mj(&pi_d[7..])),
        ("a: !!int \"9223372036854775808\"\n", ".a | @base64", &[], b64_i.into()),
        ("a: !!int 0x8000000000000000\n", ".a", jf, mj(&pi_h[7..])),
        ("a: !!int 0o1000000000000000000000\n", ".a", jf, mj(&pi("1000000000000000000000", "value out of range")[7..])),
        ("a: !!int 0O1000000000000000000000\n", ".a + 1", &[], pi("0O1000000000000000000000", "invalid syntax")),
        ("a: !!int 0b1000000000000000000000000000000000000000000000000000000000000000\n", ".a + 1", &[], pi("0b1000000000000000000000000000000000000000000000000000000000000000", "invalid syntax")),
        ("a: !!int 1.5\n", ".a | to_json", &[], mj(&pi("1.5", "invalid syntax")[7..])),
        ("a: !!int 0x8000__000000000000\n", ".a", jf, mj(&pi_h[7..])),
        ("a: !!int 9223372036854775808__0\n", ".a", jf, mj(&pi("92233720368547758080", "value out of range")[7..])),
        (bad_f, ".a | tonumber", jf, mj(&pf_f[7..])),
        ("a: 9223372036854775808\n", ".a | tonumber", jf, mj(&pi_d[7..])),
        ("a: 0x8000000000000000\n", ".a | tonumber", jf, mj(&pi_h[7..])),
        ("a: !!int \"9223372036854775808\"\n", ".a | tonumber", jf, mj(&pi_d[7..])),
        ("a: !!int abc\n", ".a | tonumber", jf, mj(&pi("abc", "invalid syntax")[7..])),
        ("id\n9223372036854775808\n", ".[0].id", &["-p", "tsv", "-o=json", "-I=0"], mj(&pi_d[7..])),
        ("id\n18446744073709551615\n", ".[0].id", &["-p", "tsv", "-o=json", "-I=0"], mj(&pi("18446744073709551615", "value out of range")[7..])),
        ("id\n0x8000000000000000\n", ".[0].id + 1", &["-p", "tsv"], pi_h.clone()),
        ("id\n9223372036854775808\n", ".[0].id < 1", &["-p", "tsv", "--tsv-auto-parse=false"], pi_d.clone()),
        ("id\n9223372036854775808__0\n", ".[0].id", &["-p", "tsv", "-o=json", "-I=0"], mj(&pf_f[7..])),
        ("id\n9223372036854775808\n", ".[0].id", &["-p", "csv", "-o=json", "-I=0"], mj(&pi_d[7..])),
        ("id\n0x8000000000000000\n", ".[0].id", &["-p", "csv", "--csv-auto-parse=false", "-o=json", "-I=0"], mj(&pi_h[7..])),
    ];
    for (doc, filter, flags, want) in errs {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!(
            (error_line(&err), code),
            (want.as_str(), 1),
            "{doc:?} {filter} {flags:?}"
        );
    }

    #[rustfmt::skip]
    let oks: &[(&str, &str, &[&str], &str)] = &[
        (bad_f, ".a | tostring", &[], "9223372036854775808__0\n"),
        (bad_f, "[.a | tostring]", &[], "- \"9223372036854775808__0\"\n"),
        (bad_f, ".a + \"x\"", &[], "9223372036854775808__0x\n"),
        (bad_f, "null + .a", &[], "9223372036854775808__0\n"),
        (bad_f, ".a < null", &[], "false\n"),
        (bad_f, ".a == 1", &[], "false\n"),
        (bad_f, ".a == \"9223372036854775808__0\"", &[], "true\n"),
        ("a: [9223372036854775808__0, \"x\"]\n", ".a | sort", &[], "[9223372036854775808__0, \"x\"]\n"),
        ("a: -0_\n", ".a | tag", &[], "!!int\n"),
        ("a: -0_\n", ".a", jf, "0\n"),
        ("a: !!int \"9223372036854775808\"\n", ".a + 1.5", &[], "9.223372036854776e+18\n"),
        ("a: !!int \"9223372036854775808\"\n", ".a == 1", &[], "false\n"),
        ("id\n9223372036854775808\n", ".[0].id | tag", &["-p", "tsv"], "!!int\n"),
        ("id\n9223372036854775808\n", ".[0].id | tostring", &["-p", "tsv"], "9223372036854775808\n"),
        ("id\n18446744073709551616\n", ".[0].id | tag", &["-p", "tsv"], "!!float\n"),
        ("id\n9223372036854775807\n", ".[0].id", &["-p", "tsv", "-o=json", "-I=0"], "9223372036854775807\n"),
        ("id\n9223372036854775808__0\n", ".[0].id | tag", &["-p", "tsv"], "!!float\n"),
        ("id\n9223372036854775808\n", ".[0].id | tag", &["-p", "csv"], "!!int\n"),
        ("id = 9223372036854775808\n", ".id | tag", &["-p", "props"], "!!str\n"),
        ("id = 9223372036854775808\n", ".id", &["-p", "props", "-o=json", "-I=0"], "\"9223372036854775808\"\n"),
        ("{\"id\":18446744073709551615}\n", ".id | tag", &["-p", "json"], "!!float\n"),
        (bad_f, ".a | tonumber", &[], "9223372036854775808__0\n"),
        ("a: 9223372036854775808\n", ".a | tonumber", &[], "9223372036854775808\n"),
        ("a: 0x8000000000000000\n", ".a | tonumber | tag", &[], "!!int\n"),
        ("a: !!int \"9223372036854775808\"\n", ".a | tonumber | tag", &[], "!!int\n"),
        ("a: !!int abc\n", ".a | tonumber | tag", &[], "!!int\n"),
    ];
    for &(doc, filter, flags, want) in oks {
        let (out, _, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "{doc:?} {filter} {flags:?}"
        );
    }
    Ok(())
}
