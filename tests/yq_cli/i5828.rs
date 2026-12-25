//! #5828: an assignment whose target is a literal (`1 = 5`, `"a" |= 5`) selects no node, so yq returns
//! its context unchanged, and under `-n` that context is yq's empty node (#7052): `yq -n '1 = 5'` is a
//! blank line, not `null`. Every expected value is captured from yq v4.53.3 (stdout, exit status 0);
//! stdin carries a document that `-n` must not read.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin, run_yq_stdin_with_stderr};

/// `(filter, stdout)` of `yq -n FILTER`, which `succinctly yq` answers as yq does.
const ROWS: &[(&str, &str)] = &[
    ("1 = 5", "\n"),
    ("\"a\" = 5", "\n"),
    ("null = 5", "\n"),
    ("(1,2) = 5", "\n"),
    ("1 |= 5", "\n"),
    ("1 += 5", "\n"),
    ("true = 5", "\n"),
    ("[1] = 5", "\n"),
    ("{} = 5", "\n"),
    ("(1 = 5) | length", "0\n"),
    ("(1 = 5) | tag", "!!null\n"),
    ("(1 = 5) == null", "true\n"),
    ("(1 = 5) == (1 = 5)", "true\n"),
    ("(1 = 5) // 3", "3\n"),
    ("(1 = 5) | not", "true\n"),
    ("(1 = 5) | . + 1", "1\n"),
    ("[1 = 5] | length", "1\n"),
    ("(1 = 5) | select(.)", ""),
    ("(1 = 5) | select(. == null)", "\n"),
    ("1 = (2, 3)", "\n"),
    (".a != (1 = 5)", "false\n"),
    ("[(1 = 5)] == [.a]", "false\n"),
    ("[.[] | 1 = 5]", "[]\n"),
    ("with(1; . = 5)", "\n"),
    ("(1 = 5) // 3", "3\n"),
    ("[(1 = 5) // 3]", "- 3\n"),
    ("(1 = 5) | @json", "null\n"),
    ("(1 = 5) | to_json", "null\n\n"),
];

/// `(filter, stdout)` of `yq -n FILTER` where the result of the assignment is built into something (a
/// comma, an array, an object, a variable, a string conversion): yq's empty node, kept since #9106.
const BUILT_INTO: &[(&str, &str)] = &[
    ("[1 = 5]", "-\n"),
    ("[(1,2) = 5]", "-\n"),
    ("(1 = 5), 7", "\n7\n"),
    ("{\"a\": (1 = 5)}", "a:\n"),
    ("(1 = 5) | tostring", "\n"),
    ("(1 = 5) as $x | [$x]", "-\n"),
    ("[(1 = 5), 2]", "-\n- 2\n"),
    ("(1 = 5) | [.]", "-\n"),
    ("{\"a\": (1 = 5), \"b\": 2}", "a:\nb: 2\n"),
    ("[1 |= 5]", "-\n"),
    ("[1 += 5]", "-\n"),
    ("[\"a\" = 5]", "-\n"),
    ("(1 = 5) | . as $x | $x", "\n"),
    ("[(1 = 5) | .]", "-\n"),
    ("(1 = 5) | @yaml", "\n\n"),
];

/// `(filter, stdout here, stdout in yq)`: a comparison with the `null` of an absent key does not tell
/// the empty node apart. Recorded in `docs/compliance/yq/limitations.md`.
const COMPARED: &[(&str, &str, &str)] = &[
    (".a == (1 = 5)", "true\n", "false\n"),
    ("(1 = 5) == .a", "true\n", "false\n"),
];

fn run(filter: &str) -> Result<(String, i32)> {
    run_yq_stdin(filter, "a: 1\n", &["-n"])
}

#[test]
fn literal_target_assignment_returns_the_empty_node_5828() -> Result<()> {
    for &(filter, expected) in ROWS {
        let (stdout, code) = run(filter)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "yq -n {filter:?}");
    }
    Ok(())
}

#[test]
fn literal_target_assignment_built_into_a_value_stays_empty_5828() -> Result<()> {
    for &(filter, expected) in BUILT_INTO {
        let (stdout, code) = run(filter)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "yq -n {filter:?}");
    }
    for &(filter, here, yq) in COMPARED {
        assert_ne!(here, yq, "{filter:?} is a divergence row");
        let (stdout, code) = run(filter)?;
        assert_eq!((stdout.as_str(), code), (here, 0), "yq -n {filter:?}");
    }
    Ok(())
}

/// Literal targets (`1`, `"a"`, `true`, `null`, `[1]`, `{"a": 1}`) and metadata-reader targets
/// (`style()`, `tag()`, `anchor()`, `alias()`, `line_comment()`, `head_comment()`, `foot_comment()`,
/// `line`, `column`, `kind`, `is_key`, `document_index`, `file_index`, `filename`, `path`) still
/// run their update filter or assignment RHS and propagate errors, matching yq v4.53.3.
#[test]
fn literal_and_metadata_targets_propagate_errors_5828() -> Result<()> {
    const DOC: &str = "a: 1\n";
    const TWO: &str = "a: 1\n---\nb: 2\n";
    const TWO_LIST: &str = "a: [1]\n---\na: [2]\n";
    const MODES: &[(&str, &[&str])] = &[(DOC, &[]), (DOC, &["-o=json", "-I=0"]), (DOC, &["-n"])];
    const ERROR_Z: &[&str] = &[
        r#"1 |= error("z")"#,
        r#""a" |= error("z")"#,
        r#"true |= error("z")"#,
        r#"null |= error("z")"#,
        r#"[1] |= error("z")"#,
        r#"{"a": 1} |= error("z")"#,
        r#"1 = error("z")"#,
        r#"1 += error("z")"#,
        r#"(1, 2) |= error("z")"#,
        r#"(1, .a) |= error("z")"#,
        r#"(.a, 1) |= error("z")"#,
        r#"style() |= error("z")"#,
        r#"tag() |= error("z")"#,
        r#"anchor() |= error("z")"#,
        r#"alias() |= error("z")"#,
        r#"line_comment() |= error("z")"#,
        r#"head_comment() |= error("z")"#,
        r#"foot_comment() |= error("z")"#,
        r#"style() = error("z")"#,
        r#"style() += error("z")"#,
        r#"(.a, style()) |= error("z")"#,
        r#"(style(), .a) |= error("z")"#,
        r#"(.a | style) |= error("z")"#,
        r#"line |= error("z")"#,
        r#"column |= error("z")"#,
        r#"kind |= error("z")"#,
        r#"is_key |= error("z")"#,
        r#"document_index |= error("z")"#,
        r#"file_index |= error("z")"#,
        r#"filename |= error("z")"#,
        r#"path |= error("z")"#,
    ];
    for &filter in ERROR_Z {
        for &(input, flags) in MODES {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
            assert_eq!((stdout.as_str(), code), ("", 1), "{flags:?} {filter}");
            assert!(stderr.contains('z'), "{flags:?} {filter}: {stderr}");
        }
    }
    // Under `--eval-all`, literal and metadata-reader targets (including navigated pipes) still
    // run their filter/RHS.
    for &(filter, input) in &[
        (r#"1 |= error("z")"#, TWO),
        (r#""a" |= error("z")"#, TWO),
        (r#"true |= error("z")"#, TWO),
        (r#"null |= error("z")"#, TWO),
        (r#"[1] |= error("z")"#, TWO),
        (r#"{"a": 1} |= error("z")"#, TWO),
        (r#"1 = error("z")"#, TWO),
        (r#"1 += error("z")"#, TWO),
        (r#"style() |= error("z")"#, TWO),
        (r#"tag() |= error("z")"#, TWO),
        (r#"style() = error("z")"#, TWO),
        (r#"style() += error("z")"#, TWO),
        (r#"(.a, style()) |= error("z")"#, TWO),
        (r#"(style(), .a) |= error("z")"#, TWO),
        (r#"(.a, 1) |= error("z")"#, TWO),
        (r#"(1, .a) |= error("z")"#, TWO),
        (r#"(1, 2) |= error("z")"#, TWO),
        (r#"(.a | style) |= error("z")"#, TWO),
        (r#"(.a | line) |= error("z")"#, TWO),
        (r#"(.a | style()) |= error("z")"#, TWO),
        (r#"(.a | tag()) |= error("z")"#, TWO),
        (r#"(. | . | style()) |= error("z")"#, TWO),
        (r#"(.a[0] | style()) |= error("z")"#, TWO_LIST),
        (r#"(.a[] | style()) |= error("z")"#, TWO_LIST),
        (r#"line |= error("z")"#, TWO),
        (r#"column |= error("z")"#, TWO),
        (r#"kind |= error("z")"#, TWO),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--eval-all"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "--eval-all {filter}");
        assert!(stderr.contains('z'), "--eval-all {filter}: {stderr}");
    }
    // Bare `style` stays refused as expecting 2 args.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(r#"style |= error("z")"#, DOC, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "style |= error(\"z\")");
    assert!(stderr.contains("expects 2 args"), "{stderr}");
    // Arithmetic type errors propagate from detached literal and metadata targets.
    for filter in [
        r#"1 |= . - "bad""#,
        r#"1 -= "bad""#,
        "style() |= . - 1",
        "style() -= 1",
        r#"line -= "a""#,
        r#"column -= "a""#,
    ] {
        for &(input, flags) in MODES {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
            assert_eq!((stdout.as_str(), code), ("", 1), "{flags:?} {filter}");
            assert!(!stderr.is_empty(), "{flags:?} {filter}: empty stderr");
        }
    }
    for filter in [
        r#"1 -= "bad""#,
        "style() -= 1",
        r#"line -= "a""#,
        r#"column -= "a""#,
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO, &["--eval-all"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "--eval-all {filter}");
        assert!(!stderr.is_empty(), "--eval-all {filter}: empty stderr");
    }
    Ok(())
}

/// Successful updates/assignments on literal and metadata-reader targets leave the document
/// unchanged (and `key` at root / `select(false)` emit zero targets so RHS errors do not fire),
/// matching yq v4.53.3.
#[test]
fn literal_and_metadata_targets_noop_when_rhs_succeeds_or_empty_5828() -> Result<()> {
    const DOC: &str = "a: 1\n";
    const TWO: &str = "a: 1\n---\nb: 2\n";
    for &(filter, expected) in &[
        (r#"1 |= . + "x""#, DOC),
        ("style() |= . + 1", DOC),
        (r#"style() |= . + "x""#, DOC),
        ("style() = 5", DOC),
        ("style() |= 5", DOC),
        ("style() += 5", DOC),
        (r#"key |= error("z")"#, DOC),
        (r#"select(false) |= error("z")"#, DOC),
        ("(.a, style()) |= 5", "a: 5\n"),
        ("(style(), .a) |= 5", "a: 5\n"),
        ("(.a, 1) |= 5", "a: 5\n"),
        ("(1, .a) |= . + 1", "a: 2\n"),
        ("1 |= (.a = 9) | .a", "1\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    for &(filter, input) in &[
        ("1 |= 5", TWO),
        ("style() |= 5", TWO),
        ("(.a | length) |= 5", "a:\n  - 1\n---\na:\n  - 2\n"),
        ("((.a + 1) | style()) |= 5", TWO),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (input, "", 0),
            "--eval-all {filter}"
        );
    }
    // `jq` mode stays untouched: literal `|=` targets raise `Invalid path expression`.
    for filter in [
        r#"1 |= error("z")"#,
        r#""a" |= error("z")"#,
        r#"[1] |= error("z")"#,
        r#"{"a":1} |= error("z")"#,
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, "null", &[])?;
        assert_eq!((stdout.as_str(), code), ("", 5), "jq {filter}: {stderr}");
        assert!(
            stderr.contains("Invalid path expression"),
            "jq {filter}: {stderr}"
        );
    }
    for filter in [r#"1 = error("z")"#, r#"1 += error("z")"#] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, "null", &[])?;
        assert_eq!((stdout.as_str(), code), ("", 5), "jq {filter}: {stderr}");
        assert!(stderr.contains('z'), "jq {filter}: {stderr}");
    }
    let (stdout, stderr, code) =
        run_jq_stdin_with_stderr(r#"select(false) |= error("z")"#, "null", &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("null\n", "", 0),
        "jq select(false)"
    );
    Ok(())
}

/// General untracked no-path targets (`select`-filtered literals, `//`, builtins, `with`, and
/// `--eval-all` computed targets) and live cursor-metadata targets (`line`, `column`, `style()`,
/// `tag()`, `kind`, `anchor()`, `alias()`, `*_comment()`) match yq v4.53.3 and leave jq untouched.
#[test]
fn untracked_nopath_and_cursor_metadata_targets_5828() -> Result<()> {
    const D: &str = "a: 1\n";
    const F: &str = "{a: 1}\n";
    const Q: &str = "a: \"hi\"\n";
    const M: &str = "a: 1\nb: 2\n";
    const L: &str = "a:\n  - 1\n  - 2\n";
    const TWO: &str = "a: 1\n---\nb: 2\n";
    for &(inp, filter, needle) in &[
        (D, r#"(1 | select(. == 1)) |= error("z")"#, "z"),
        (D, r#"(1 | select(. == 1)) = error("z")"#, "z"),
        (D, r#"(1 | select(. == 1)) -= "x""#, ""),
        (D, "(1 // 2) |= error(tostring)", "1"),
        (D, "(.missing // 9) |= error(tostring)", "9"),
        (D, r#"(.missing // 1) -= "x""#, ""),
        (D, r#"has("a") |= error(tostring)"#, "true"),
        (D, r#"has("a") -= 1"#, ""),
        (D, r#"has("a") = error("z")"#, "z"),
        ("arr: [1, 2]\n", r#"(.arr | join(",")) |= error(.)"#, "1,2"),
        ("s: a\n", r#"(.s | sub("a"; "b")) |= error(.)"#, "b"),
        (D, r#"(. | to_json) |= error("z")"#, "z"),
        (D, r#"(.a, has("a")) |= (. - 1)"#, ""),
        (D, r#"with(1 | select(. == 1); error("z"))"#, "z"),
        (D, "(.a | line) |= error(tostring)", "1"),
        (D, "(.a | column) |= error(tostring)", "4"),
        (F, "style() |= error(.)", "flow"),
        (Q, "(.a | style()) |= error(.)", "double"),
        ("a: 1 # hi\n", "(.a | line_comment()) |= error(.)", "hi"),
        ("# top\na: 1\n", "head_comment() |= error(.)", "top"),
        ("a: &anc 1\n", "(.a | anchor()) |= error(.)", "anc"),
        ("x: &anc 1\na: *anc\n", "(.a | alias()) |= error(.)", "anc"),
        ("a: !!custom 1\n", "(.a | tag()) |= error(.)", "!!custom"),
        (D, "kind |= error(.)", "map"),
        (M, r#"(.b | key | parent) = error("x")"#, "x"),
        (D, r#"(.a | key | select(. == "a")) = error("z")"#, "z"),
        (F, r#"(style | select(. == "flow")) |= error("z")"#, "z"),
        (F, r#"(style() | select(. == "flow")) |= error("z")"#, "z"),
        (F, r#"(style() | select(. == "flow")) = error("z")"#, "z"),
        (D, "(line | select(. == 1)) |= error(tostring)", "1"),
        (L, "(.a[0] | line) |= error(tostring)", "2"),
        (L, "(.a[-1] | line) |= error(tostring)", "3"),
        (L, "(.a[] | line | select(. == 3)) |= error(tostring)", "3"),
        (M, "(.[] | line | select(. == 2)) |= error(tostring)", "2"),
        (M, ".b | line |= error(tostring)", "2"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, inp, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert!(!err.is_empty() && err.contains(needle), "{filter}: {err}");
    }
    for &(inp, flags, filter, needle) in &[
        (TWO, &["--eval-all"][..], r#"length |= error("z")"#, "z"),
        (TWO, &["--eval-all"], r#"(1 + 2) |= error("z")"#, "z"),
        (TWO, &["--eval-all"], r#"has("a") |= error("z")"#, "z"),
        (TWO, &["--eval-all"], r#"(1 // 2) |= error("z")"#, "z"),
        (TWO, &["--eval-all"], "line |= error(tostring)", "3"),
        (D, &["-n"], "line |= (1 % .)", "modulo by 0"),
        (r#"{"a":1}"#, &["-p=json"], "line |= (1 % .)", "modulo by 0"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, inp, flags)?;
        assert_eq!((out.as_str(), code), ("", 1), "{flags:?} {filter}");
        assert!(err.contains(needle), "{flags:?} {filter}: {err}");
    }
    for &(inp, filter, expected) in &[
        (D, r#"(1 | select(. == 2)) |= error("z")"#, D),
        (D, r#"(1 | select(. == 2)) = error("z")"#, D),
        (D, r#"(1 | select(. == 2)) -= "x""#, D),
        (D, r#"(.a | length | select(. == 0)) = error("z")"#, D),
        (D, r#"key = error("z")"#, D),
        (D, r#"with(1 | select(false); error("z"))"#, D),
        (D, "(.missing // 1) |= 5", "a: 1\nmissing: null\n"),
        (D, "(1 | select(. == 1), .a) |= (. + 1)", "a: 2\n"),
        (D, "line |= (1 % .)", D),
        (D, "column |= (1 % .)", D),
        (D, r#"(line | select(. == 2)) = error("z")"#, D),
        (F, r#"(style | select(. == "double")) |= error("z")"#, F),
        (F, r#"(style() | select(. == "double")) |= error("z")"#, F),
        (F, r#"(style() | select(. == "double")) = error("z")"#, F),
        (L, "(.a[-1] | line) |= (1 % .)", L),
        (L, "(.a[] | line) |= (1 % .)", L),
        (M, "(.[] | line) |= (1 % .)", M),
        (Q, "(.a, (.a | style())) |= 5", "a: 5\n"),
        ("5\n", "(.a | line) |= (1 % .)", "5\n"),
        (D, "(.a[0] | line) |= (1 % .)", D),
        (D, "(.a | select(line == 1)) |= 5", "a: 5\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, inp, &[])?;
        assert_eq!((out.as_str(), err.as_str(), code), (expected, "", 0));
    }
    for &(inp, flags, filter, expected) in &[
        (
            D,
            &["-o=json", "-I=0"][..],
            "line |= (1 % .)",
            "{\"a\":1}\n",
        ),
        (TWO, &["--eval-all"], "line |= (1 % .)", TWO),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, inp, flags)?;
        assert_eq!((out.as_str(), err.as_str(), code), (expected, "", 0));
    }
    for filter in [
        r#"(1 | select(. == 1)) |= error("z")"#,
        r#"has("a") |= error("z")"#,
        r#"(1 // 2) |= error("z")"#,
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, r#"{"a":1}"#, &[])?;
        assert_eq!((out.as_str(), code), ("", 5), "jq {filter}: {err}");
        assert!(err.contains("Invalid path expression"), "jq {filter}");
    }
    let (out, err, code) = run_jq_stdin_with_stderr(
        r#"(1 | select(. == 2)) |= error("z")"#,
        r#"{"a":1}"#,
        &["-c"],
    )?;
    assert_eq!((out.as_str(), err.as_str(), code), ("{\"a\":1}\n", "", 0));
    Ok(())
}
