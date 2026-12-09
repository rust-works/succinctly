//! #8582: with a recursive `def` in scope (the call machine's route), `map(f) | first`, `.[0]`
//! and the `limit`, `first(...)`, `try` and `?` around them skipped every element after the first
//! once the document was past the size at which it is read as a document (about 10,000
//! elements), as the shipped route's lazy `first` does (#725): a later element's error or effect
//! was lost, where jq builds the whole array first and raises it. The machine now runs `map(f) |
//! length`, `first` / `.[0]` and `last` / `.[-1]` as a fold over `.[] | f` that runs `f` on every
//! element in order and keeps a count or one output (#8377), and a fused lazy chain stops before a
//! `first` or `.[0]` that would pull one element of a sequence whose `map` stages can raise or
//! have an effect (#8408's chain).
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c` and the
//! same program (with the `def`): the small rows with the input on standard input, the large
//! ones over the same file.

use anyhow::Result;

use crate::{run_jq_full, spawn_jq_with_env};

/// A recursive `def`: its presence is what hands the program to the machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `succinctly jq -c <DEF><program>` over `input` in a file (a node of the document): its stdout,
/// its stderr with the file's path read as `<stdin>`, its exit status, and whether the call
/// machine took the program.
fn run_over_file(program: &str, input: &str) -> Result<((String, String, i32), bool)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("input.json");
    std::fs::write(&path, input)?;
    let log = dir.path().join("decisions.log");
    let with_def = format!("{DEF}{program}");
    let file = path.to_string_lossy().into_owned();
    let (output, exit) = spawn_jq_with_env(
        &["-c", &with_def, &file],
        "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG",
        &log,
        None,
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?.replace(&file, "<stdin>");
    let taken = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .any(|line| line == "taken");
    Ok(((stdout, stderr, exit), taken))
}

/// `(program, input, stdout, stderr, exit, whether the shipped route agrees)`. The shipped route
/// is the same program without the `def` (where the `def` is not called); its lazy `first`
/// skips the elements after the first (#725, `docs/compliance/jq/limitations.md`).
const ROWS: &[(&str, &str, &str, &str, i32, bool)] = &[
    ("map(. + 1) | length", "[1,2,3]", "3\n", "", 0, true),
    (
        "map(. + 1) | length",
        r#"[1,"x",3]"#,
        "",
        "jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n",
        5,
        true,
    ),
    (
        "map(. + 1) | length",
        "5",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
        true,
    ),
    (
        "map(. + 1) | length",
        r#"{"a":1,"b":2}"#,
        "2\n",
        "",
        0,
        true,
    ),
    ("map(. + 1) | length", "[]", "0\n", "", 0, true),
    ("map(. + 1) | .[0]", "[1,2,3]", "2\n", "", 0, true),
    (
        "map(. + 1) | .[0]",
        r#"[1,"x",3]"#,
        "",
        "jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n",
        5,
        false,
    ),
    ("map(. + 1) | first", "[]", "null\n", "", 0, true),
    ("map(. + 1) | .[-1]", "[1,2,3]", "4\n", "", 0, true),
    (
        "map(. + 1) | last",
        r#"[1,"x",3]"#,
        "",
        "jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n",
        5,
        true,
    ),
    (
        "map(.) | length",
        "[1.000,100000000000000000000001]",
        "2\n",
        "",
        0,
        true,
    ),
    (
        "map(.) | .[0]",
        "[1.000,100000000000000000000001]",
        "1.000\n",
        "",
        0,
        true,
    ),
    (
        "map(.) | last",
        "[1.000,100000000000000000000001]",
        "100000000000000000000001\n",
        "",
        0,
        true,
    ),
    (
        "map(debug) | .[0]",
        "[1,2,3]",
        "1\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
        false,
    ),
    (
        "map(debug) | length",
        "[1,2,3]",
        "3\n",
        "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
        0,
        true,
    ),
    ("map(empty) | .[0]", "[1,2,3]", "null\n", "", 0, true),
    ("map(., .) | last", "[1,2,3]", "3\n", "", 0, true),
    ("map(., .) | length", "[1,2,3]", "6\n", "", 0, true),
    ("map(select(. > 1)) | first", "[1,2,3]", "2\n", "", 0, true),
    (
        r#"map(if . == 2 then error("x") else . end) | last"#,
        "[1,2,3]",
        "",
        "jq: error (at <stdin>:0): x\n",
        5,
        true,
    ),
    (
        "label $f | map(if . == 2 then break $f else . end) | length",
        "[1,2,3]",
        "",
        "",
        0,
        true,
    ),
    (
        r#"try (map(if . == 2 then error("x") else . end) | .[0]) catch ."#,
        "[1,2,3]",
        "\"x\"\n",
        "",
        0,
        false,
    ),
    ("map(. + 1) | length | . * 2", "[1,2,3]", "6\n", "", 0, true),
    ("map(d(1) + 1) | .[0]", "[1,2,3]", "2\n", "", 0, false),
    ("map(d(1) + 1) | length", "[1,2,3]", "3\n", "", 0, false),
    (
        r#"map(d(0) | if . == 2 then error("x") else . end) | last"#,
        "[1,2,3]",
        "",
        "jq: error (at <stdin>:0): x\n",
        5,
        false,
    ),
    (
        "[.[] | map(. + 1) | .[-1]]",
        "[[1],[2,3]]",
        "[2,4]\n",
        "",
        0,
        true,
    ),
    ("map(. + 1) | first", r#"{"a":1,"b":2}"#, "2\n", "", 0, true),
    ("map(. + 1) | last", r#"{"a":1,"b":2}"#, "3\n", "", 0, true),
    ("map(. + 1) | length", "{}", "0\n", "", 0, true),
    (
        "map(. + 1) | length",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over null (null)\n",
        5,
        true,
    ),
    (
        "map(. + 1) | first",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over null (null)\n",
        5,
        true,
    ),
    (
        "map(. + 1) | last",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over null (null)\n",
        5,
        true,
    ),
    (
        "map(. + 1) | .[0]",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over null (null)\n",
        5,
        true,
    ),
    (
        "map(. + 1) | .[-1]",
        "null",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over null (null)\n",
        5,
        true,
    ),
    (
        "map(. + 1) | length",
        r#""ab""#,
        "",
        "jq: error (at <stdin>:0): Cannot iterate over string (\"ab\")\n",
        5,
        true,
    ),
    (
        "map(. + 1) | first",
        r#""ab""#,
        "",
        "jq: error (at <stdin>:0): Cannot iterate over string (\"ab\")\n",
        5,
        true,
    ),
    (
        "map(. + 1) | last",
        r#""ab""#,
        "",
        "jq: error (at <stdin>:0): Cannot iterate over string (\"ab\")\n",
        5,
        true,
    ),
    (
        "map(. + 1) | .[0]",
        r#""ab""#,
        "",
        "jq: error (at <stdin>:0): Cannot iterate over string (\"ab\")\n",
        5,
        true,
    ),
    (
        "map(. + 1) | .[-1]",
        r#""ab""#,
        "",
        "jq: error (at <stdin>:0): Cannot iterate over string (\"ab\")\n",
        5,
        true,
    ),
    (
        "map(. + 1) | first",
        "5",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
        true,
    ),
    (
        "map(. + 1) | last",
        "5",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
        true,
    ),
    (
        "map(. + 1) | .[0]",
        "5",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
        true,
    ),
    (
        "map(. + 1) | .[-1]",
        "5",
        "",
        "jq: error (at <stdin>:0): Cannot iterate over number (5)\n",
        5,
        true,
    ),
    ("map(. + 1) | last", "[]", "null\n", "", 0, true),
    ("map(. + 1) | .[0]", "[]", "null\n", "", 0, true),
    ("map(. + 1) | .[-1]", "[]", "null\n", "", 0, true),
    (
        "[.[] | map(. + 1) | length]",
        "[[1],[2,3],[]]",
        "[1,2,0]\n",
        "",
        0,
        true,
    ),
    (
        "[.[] | map(. + 1) | first]",
        "[[1],[2,3],[]]",
        "[2,3,null]\n",
        "",
        0,
        true,
    ),
    (
        "[.[] | map(. + 1) | last]",
        "[[1],[2,3],[]]",
        "[2,4,null]\n",
        "",
        0,
        true,
    ),
    (
        "def g: if length == 0 then 0 else (map(. + 1) | length) + (.[1:] | g) end; g",
        "[1,2,3]",
        "6\n",
        "",
        0,
        true,
    ),
    (
        "def g: if length == 0 then [] else [(map(. * 2) | last)] + (.[1:] | g) end; g",
        "[1,2,3]",
        "[6,6,6]\n",
        "",
        0,
        true,
    ),
    ("map(empty) | length", "[1,2,3]", "0\n", "", 0, true),
    ("map(range(.)) | length", "[0,1,2,3]", "6\n", "", 0, true),
    ("map(range(.)) | first", "[0,1,2,3]", "0\n", "", 0, true),
    ("map(range(.)) | last", "[0,1,2,3]", "2\n", "", 0, true),
    (
        "map(select(. > 5)) | last",
        "[1,2,3]",
        "null\n",
        "",
        0,
        true,
    ),
];

#[test]
fn map_then_length_first_or_last_over_a_small_document_8582() -> Result<()> {
    for (program, input, stdout, stderr, exit, shipped_agrees) in ROWS {
        let want = ((*stdout).to_string(), (*stderr).to_string(), *exit);
        let (over_file, taken) = run_over_file(program, input)?;
        assert_eq!(over_file, want, "machine over a file: {program} on {input}");
        assert!(taken, "the machine did not take {program}");
        let with_def = format!("{DEF}{program}");
        let over_stdin = run_jq_full(&["-c", &with_def], Some(input))?;
        assert_eq!(over_stdin, want, "machine over stdin: {program} on {input}");
        if *shipped_agrees {
            let shipped = run_jq_full(&["-c", program], Some(input))?;
            assert_eq!(shipped, want, "shipped: {program} on {input}");
        }
    }
    Ok(())
}

/// What a large row writes to standard error.
enum Expect {
    /// This text.
    Text(&'static str),
    /// `["DEBUG:",i]` for every element `i`, in order.
    Debug,
    /// Every element written out with no separator, in order (`stderr`).
    Stderr,
}

/// `(program, whether the last element is "x" rather than a number, stdout, stderr, exit)` over an
/// array of `n` numbers `0..n`, above the size at which the run reads its input as a document
/// (#8582). `<N>` and `<LAST>` in a program, and `<LAST>` in an expected stderr, are `n` and
/// `n - 1`.
const LARGE: &[(&str, bool, &str, Expect, i32)] = &[
    (
        "map(. + 1) | first",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "map(. + 1) | .[0]",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "first(map(. + 1) | .[0])",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "[limit(1; map(. + 1) | .[0])]",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "limit(1; map(. + 1) | first)",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "try (map(. + 1) | first) catch \"c\"",
        true,
        "\"c\"\n",
        Expect::Text(""),
        0,
    ),
    ("(map(. + 1) | .[0])?", true, "", Expect::Text(""), 0),
    (
        "map(. + 1) | .[0] | d(0)",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "map(. + 1) | map(. * 2) | .[0]",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "map(. + 1) | .[:1]",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "map(. + 1) | .[1]",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    ("map(.) | .[0]", true, "0\n", Expect::Text(""), 0),
    ("map(.) | first", true, "0\n", Expect::Text(""), 0),
    (
        "map(. + 1) | last",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "map(. + 1) | length",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "map(if . == <LAST> then error(\"late\") else . end) | .[0]",
        false,
        "",
        Expect::Text("jq: error (at <stdin>:0): late\n"),
        5,
    ),
    (
        "map(if . == <LAST> then error else . end) | first",
        false,
        "",
        Expect::Text("jq: error (at <stdin>:0) (not a string): <LAST>\n"),
        5,
    ),
    (
        "map(.) | map(if . == <LAST> then error(\"late\") else . end) | .[0]",
        false,
        "",
        Expect::Text("jq: error (at <stdin>:0): late\n"),
        5,
    ),
    (
        "map(. + 1) | map(if . == <N> then error(\"late\") else . end) | first",
        false,
        "",
        Expect::Text("jq: error (at <stdin>:0): late\n"),
        5,
    ),
    // A `sort_by` leaf hands its sorted array to the shipped evaluator, whose `map` is lazy: the
    // same rule as a `map` chain's (#8582). `group_by` and `reverse` read every element anyway.
    (
        "sort_by(.) | map(. + 1) | first",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "sort_by(.) | map(. + 1) | .[0]",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "sort_by(.) | map(. + 1) | map(.) | first",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "sort_by(.) | map(. + 1) | .[:1] | first",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): string (\"x\") and number (1) cannot be added\n"),
        5,
    ),
    (
        "sort_by(.) | map(if . == \"x\" then error(\"late\") else . end) | .[0]",
        true,
        "",
        Expect::Text("jq: error (at <stdin>:0): late\n"),
        5,
    ),
    (
        "first(sort_by(., .) | map(if . == <LAST> then error(\"late\") else . end) | first | length)",
        false,
        "",
        Expect::Text("jq: error (at <stdin>:0): late\n"),
        5,
    ),
    (
        "group_by(.) | map(if .[0] == <LAST> then error(\"late\") else . end) | first",
        false,
        "",
        Expect::Text("jq: error (at <stdin>:0): late\n"),
        5,
    ),
    (
        "group_by(.) | map(if .[0] == <LAST> then error(\"late\") else . end) | .[0]",
        false,
        "",
        Expect::Text("jq: error (at <stdin>:0): late\n"),
        5,
    ),
    (
        "reverse | map(if . == 0 then error(\"late\") else . end) | first",
        false,
        "",
        Expect::Text("jq: error (at <stdin>:0): late\n"),
        5,
    ),
    ("sort_by(.) | map(.) | first", true, "0\n", Expect::Text(""), 0),
    ("sort_by(.) | map(. + 1) | .[0]", false, "1\n", Expect::Text(""), 0),
    ("group_by(.) | map(length) | first", true, "1\n", Expect::Text(""), 0),
    ("map(debug) | .[0]", false, "0\n", Expect::Debug, 0),
    ("map(stderr) | first", false, "0\n", Expect::Stderr, 0),
    ("map(. + 1) | first", false, "1\n", Expect::Text(""), 0),
    ("map(.) | .[0]", false, "0\n", Expect::Text(""), 0),
];

#[test]
fn a_late_error_or_effect_under_a_truncating_consumer_is_jqs_8582() -> Result<()> {
    for n in [10_000usize, 100_000] {
        for (late, input) in [false, true].map(|late| {
            let mut items: Vec<String> = (0..n).map(|i| i.to_string()).collect();
            if late {
                items[n - 1] = String::from("\"x\"");
            }
            (late, format!("[{}]", items.join(",")))
        }) {
            for (program, row_late, stdout, stderr, exit) in LARGE {
                if *row_late != late {
                    continue;
                }
                let program = program
                    .replace("<N>", &n.to_string())
                    .replace("<LAST>", &(n - 1).to_string());
                let stderr = match stderr {
                    Expect::Text(text) => text.replace("<LAST>", &(n - 1).to_string()),
                    Expect::Debug => (0..n).map(|i| format!("[\"DEBUG:\",{i}]\n")).collect(),
                    Expect::Stderr => (0..n).map(|i| i.to_string()).collect(),
                };
                let want = ((*stdout).to_string(), stderr, *exit);
                let (got, taken) = run_over_file(&program, &input)?;
                assert!(taken, "the machine did not take {program}");
                assert!(
                    got == want,
                    "{n} elements, last {late}: {program}: {:?}",
                    (&got.0, &got.1.chars().take(200).collect::<String>(), got.2)
                );
            }
        }
    }
    Ok(())
}
