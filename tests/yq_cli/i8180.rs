//! #8180: the rest of #8164. A metadata write's `=` (`PATH line_comment = error(M)`, `style`,
//! `anchor`, ...) behind a stage that leaves the context list empty still evaluates its right side
//! over that list in yq and raises. succinctly answered nothing on several routes, so it exited 0
//! and `-i` emptied the file yq keeps:
//! - without `--eval-all`, a message built of literals and arithmetic (`error("x" + "y")`), a
//!   message that only navigates (`error(.v)`, `aborted` over the empty list) behind stages that
//!   read only values, and a write behind stages that keep the empty list empty (`.b = 1`, `.b |=
//!   1`, another metadata write, a navigated key rename);
//! - under `--eval-all`, a write behind such stages after a list of nodes (`.z[] | .b |= 1 | ...`).
//!
//! Every row is captured from yq v4.53.3 (which writes `Error: <message>` to stderr and exits 1).

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const TWO: &str = "b: 2\nv: m\n---\nb: 3\nv: n\n";

/// `(filter, message)`: raises with and without `--eval-all`, as in yq; main exited 0 without it.
const RAISES: &[(&str, &str)] = &[
    // A message that only navigates answers nothing over the empty list: yq raises `aborted`.
    ("select(.z) | .b line_comment = error(.v)", "aborted"),
    ("select(.z) | .b line_comment = error(.v.w[0])", "aborted"),
    (
        "select(.z) | .b |= 1 | .d line_comment = error(.v)",
        "aborted",
    ),
    // A message built of literals and arithmetic, its failure included.
    ("select(.z) | .b line_comment = error(2 * 3)", "6"),
    (
        "select(.z) | .b line_comment = error(1 - \"a\")",
        "!!int cannot be added to !!str",
    ),
    // Behind writes and `select`s that keep the empty list empty.
    ("select(.z) | .b = 1 | .d line_comment = error(\"x\")", "x"),
    ("select(.z) | .b |= 1 | .d line_comment = error(\"x\")", "x"),
    ("select(.z) | .b += 1 | .d line_comment = error(\"x\")", "x"),
    (
        "select(.z) | .b style = \"double\" | .d style = error(\"x\")",
        "x",
    ),
    (
        "select(.z) | .b line_comment |= \"q\" | .d anchor = error(\"x\")",
        "x",
    ),
    (
        "select(.z) | select(.q) | .b head_comment = error(\"x\")",
        "x",
    ),
    (
        "select(.z) | (.b | key) = \"k\" | .c line_comment = error(\"x\")",
        "x",
    ),
    // Strings joined with `+`, a condition with `and`, `?` navigation, a comma of navigations
    // (`aborted`), and a parenthesised pipe of stages that keep the list empty.
    (
        "select(.z) | .b line_comment = error(\"a\" + \"b\" + \"c\")",
        "abc",
    ),
    (
        "select(.z and .y) | .b = 1 | .d line_comment = error(\"x\")",
        "x",
    ),
    (
        "select(.z?) | .b = 1 | .d line_comment = error(.v?)",
        "aborted",
    ),
    (
        "select(false) | .b |= 1 | .d line_comment = error(.b, .c)",
        "aborted",
    ),
    (
        "select(.z) | (select(.q) | .b = 1) | .d line_comment = error(\"x\")",
        "x",
    ),
    // Pipes whose result keeps no comments (`| 1`, leading `.`, multi-stage prefix).
    (r#". | select(.z) | .b line_comment = error("x") | 1"#, "x"),
    (
        r#"select(.b) | select(.z) | .b line_comment = error("x") | 1"#,
        "x",
    ),
];

/// Pure raising RHS forms for `select(.z) | .b line_comment = <rhs>` (live-verified on yq v4.53.3).
const EMPTY_RHS_RAISES: &[(&str, &str)] = &[
    (r#"(.v, error("x"))"#, "x"),
    ("(.v | error(.w))", "aborted"),
    (r#"(false // error("x"))"#, "x"),
    (r#"(null // error("x"))"#, "x"),
    ("(false // error(.v))", "aborted"),
    (r#"(error("x") // .b)"#, "x"),
    (r#"("a" + error("x"))"#, "x"),
    (r#"(error("x") + "a")"#, "x"),
    (r#"error(.v + "q")"#, "aborted"),
    (r#"error("q" + .v)"#, "aborted"),
    ("error(.v * 2)", "aborted"),
    (r#"error(.v // "d")"#, "aborted"),
    ("error(select(false))", "aborted"),
    ("error(select(false) | .v)", "aborted"),
    (r#"error(.v + "q", .w)"#, "aborted"),
];

/// Stages keeping an already-empty list empty in `select(.z) | <mid> | .c line_comment = error("x")`.
const EMPTY_MID_RAISES: &[&str] = &[
    r#".b line_comment = "q" | .c"#,
    r#".b line_comment = ("y", "z")"#,
    ".b line_comment = (select(false) | .v)",
    ".b |= (1 // 2)",
    r#".b line_comment |= error("r")"#,
    "del(.b)",
];

#[test]
fn a_metadata_write_over_an_empty_list_raises_on_more_routes_8180() -> Result<()> {
    let generated: Vec<(String, &str)> = EMPTY_RHS_RAISES
        .iter()
        .map(|(rhs, msg)| (format!("select(.z) | .b line_comment = {rhs}"), *msg))
        .chain(EMPTY_MID_RAISES.iter().map(|mid| {
            (
                format!("select(.z) | {mid} | .c line_comment = error(\"x\")"),
                "x",
            )
        }))
        .collect();
    for (filter, message) in RAISES
        .iter()
        .copied()
        .chain(generated.iter().map(|(f, m)| (f.as_str(), *m)))
    {
        for args in [&[][..], &["--eval-all"][..]] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO, args)?;
            assert_eq!(
                (stdout.as_str(), stderr.trim_end(), code),
                ("", format!("Error: {message}").as_str(), 1),
                "{filter} {args:?}"
            );
        }
    }
    Ok(())
}

/// Under `--eval-all`, a write behind stages that keep an empty list of nodes empty: yq raises `x`
/// and main exited 0. (Without `--eval-all` a write behind `.z[]` is refused, #2679.)
#[test]
fn an_eval_all_write_behind_stages_that_keep_the_list_empty_raises_8180() -> Result<()> {
    for filter in [
        ".z[] | .b |= 1 | .c line_comment = error(\"x\")",
        ".z[] | .b = 1 | .c line_comment = error(\"x\")",
        ".z[] | .b line_comment = \"q\" | .c line_comment = error(\"x\")",
        ".z[] | .c | .b += 1 | .c line_comment = error(\"x\")",
        ".z[] | .b |= 1 | .c | .d line_comment = error(\"x\")",
        ".z[] | (.b | key) = \"k\" | .c line_comment = error(\"x\")",
        ".[] | select(.z) | .b = 1 | .d line_comment = error(\"x\")",
        ".z[] | .b |= 1 | (.c | select(.q)) | .d line_comment = error(\"x\")",
        ".z[] | .b |= (1 // 2) | .c line_comment = error(\"x\")",
        ".z[] | del(.b) | .c line_comment = error(\"x\")",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: x", 1),
            "{filter}"
        );
    }
    Ok(())
}

/// `(filter, input, args, stdout)`: still answered here where yq raises, as main did (recorded in
/// `docs/compliance/yq/limitations.md`): a navigating message behind a stage that reads metadata,
/// under a binding or in a document with an alias (the write pass reads none of those as the
/// document holds them); a message that is neither constant nor a navigation; a write behind a
/// stage that runs anything else; a key rename whose right side raises; and, on a list that still
/// holds every document, a write behind one whose right side does not raise.
const STILL_ANSWERS: &[(&str, &str, &[&str], &str)] = &[
    // yq raises `m`.
    (
        "select(.b | line_comment == \"x\") | .d line_comment = error(.v)",
        "b: 2 # x\nv: m\n",
        &[],
        "b: 2 # x\nv: m\nd: null\n",
    ),
    // yq raises `aborted` here and in the next row.
    (
        ".b as $x | select(.z) | .d line_comment = error(.v)",
        TWO,
        &[],
        "",
    ),
    (
        "select(.z) | .b line_comment = error(.v)",
        "b: &a 2\nc: *a\nv: m\n",
        &[],
        "",
    ),
    // yq raises `2`: a quotient renders as `2.0` here, so it is not raised by the write pass.
    ("select(.z) | .b line_comment = error(4 / 2)", TWO, &[], ""),
    // yq raises `-0`: behind a stage passed over, a literal is raised only if it renders as yq's.
    (
        "select(.z) | .b = 1 | .d line_comment = error(-0)",
        TWO,
        &[],
        "",
    ),
    // yq raises `x`: a stage that builds a value (`1`) does not keep the empty list empty.
    (
        ".z[] | .b |= 1 | 1 | .d line_comment = error(\"x\")",
        TWO,
        &["--eval-all"],
        "1\n",
    ),
];

#[test]
fn the_shapes_8180_leaves_answer_as_before_8180() -> Result<()> {
    for (filter, input, args, expected) in STILL_ANSWERS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} {args:?}"
        );
    }
    for filter in [
        r#"select(.z) | .b line_comment = ((1 - "a"), error("x"))"#,
        r#"select(.z) | .b line_comment = (1 - "a") | .c line_comment = error("x")"#,
        r#"select(.z) | .b line_comment = (("a" | select(error("boom"))), error("x"))"#,
        r#"select(.z) | .b style = "bogus" | .c line_comment = error("x")"#,
        r#"select(.z) | .b line_comment = (true // error("x"))"#,
        r#"select(.z) | .b line_comment = (.v // error("x"))"#,
    ] {
        let (o, e, c) = run_yq_stdin_with_stderr(filter, TWO, &[])?;
        assert_eq!((o.as_str(), e.as_str(), c), ("", "", 0), "{filter}");
    }
    Ok(())
}

/// The #8240 review's rows: a stage that reads a tag before the empty one is seen empty by the write
/// pass (its document carries no tag), where the real run raises that stage's own error first. So
/// a widened write is left to the run, which raises as yq and main do (the PR raised `x`/`xy`).
#[test]
fn a_stage_that_reads_metadata_leaves_the_write_to_the_run_8180() -> Result<()> {
    let tagged = "v: !foo hi\nb: 2\n";
    for (filter, message) in [
        (
            "select(.v | tag == \"!foo\") | .v |= . - 1 | .d line_comment = error(\"x\")",
            "strings cannot be subtracted",
        ),
        (
            "select(.v | tag == \"!foo\" and error(\"s\")) | .d line_comment = error(\"x\" + \"y\")",
            "s",
        ),
        (
            "select(.v | tag == \"!foo\" and error(\"s\")) | .c = 1 | .d line_comment = error(\"x\")",
            "s",
        ),
        (
            "select(.v | tag == \"!foo\") | .v |= . - 1 | .d line_comment = error(\"x\") | 1",
            "strings cannot be subtracted",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, tagged, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter}"
        );
    }
    Ok(())
}

fn file(text: &str) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new()?;
    file.write_all(text.as_bytes())?;
    Ok(file)
}

/// Under `-i` the error leaves the file as it was, as in yq, where main emptied it.
#[test]
fn an_in_place_write_over_an_empty_list_keeps_the_file_8180() -> Result<()> {
    for (filter, args, message) in [
        (
            "select(.z) | .b line_comment = error(.v)",
            &[][..],
            "aborted",
        ),
        (
            "select(.z) | .b = 1 | .d line_comment = error(\"x\" + \"y\")",
            &[][..],
            "xy",
        ),
        (
            ".z[] | .b |= 1 | .c line_comment = error(\"x\")",
            &["--eval-all"][..],
            "x",
        ),
        (r#"select(.z) | .b line_comment = error("x") | 1"#, &[], "x"),
        (
            r#"select(.z) | .b line_comment = "q" | .c | .d line_comment = error("x")"#,
            &["--eval-all"],
            "x",
        ),
    ] {
        let first = file("b: 2\nv: m\n")?;
        let mut in_place = args.to_vec();
        in_place.push("-i");
        let (stdout, stderr, code) = run_yq_files(filter, &[first.path()], &in_place)?;
        assert_eq!(
            (
                stdout.as_str(),
                stderr.trim_end(),
                code,
                std::fs::read_to_string(first.path())?.as_str()
            ),
            ("", format!("Error: {message}").as_str(), 1, "b: 2\nv: m\n"),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

/// Over a list that has nodes a write behind stages that keep the list empty runs per node, as it
/// did before #8180, under `--eval-all` (the walk now owns the pipe from the first of those
/// stages): these answer as main does. yq prints `2` / `3` with no `---` for the first (so does this
/// binary since #8506) and
/// `b: 3 # 3` for the second (#4380: a write over nodes is not applied under `--eval-all`).
#[test]
fn a_write_behind_such_stages_over_nodes_answers_as_before_8180() -> Result<()> {
    let input = "z:\n  - b: 1\n  - b: 2\n";
    for (filter, expected) in [
        (
            ".z[] | .b |= . + 1 | .b line_comment = (.b // error(\"x\")) | .b",
            "2\n3\n",
        ),
        (
            ".z[] | select(.b == 2) | .b |= . + 1 | .b line_comment = (.b // error(\"x\"))",
            "b: 3\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `-o json`, non-empty prefixes, and prefix errors on comment-dropping pipes (#8180).
#[test]
fn a_comment_dropping_pipe_checks_empty_list_writes_soundly_8180() -> Result<()> {
    for args in [&["-o", "json"][..], &["--eval-all", "-o", "json"][..]] {
        let (o, e, c) =
            run_yq_stdin_with_stderr(r#"select(.z) | .b line_comment = error("x")"#, TWO, args)?;
        assert_eq!((o.as_str(), e.trim_end(), c), ("", "Error: x", 1));
    }
    let one = [
        r#"select(.b) | .b line_comment = error("x") | 1"#,
        r#".b style = "bogus" | select(.z) | .c line_comment = error("x") | 1"#,
    ];
    for f in one {
        let (o, e, c) = run_yq_stdin_with_stderr(f, "b: 2\n", &[])?;
        assert_eq!((o.as_str(), e.as_str(), c), ("1\n", "", 0), "{f}");
    }
    let nav = r#"select(.b) | .b line_comment = "q" | .c | .d line_comment = error("x")"#;
    let (o, e, c) = run_yq_stdin_with_stderr(nav, "b: 2\n", &["--eval-all"])?;
    assert_eq!((o.as_str(), e.as_str(), c), ("d: null\n", "", 0));
    let tail = r#"select(.z) | .b line_comment = error("x") | 1"#;
    let (o, e, c) = run_yq_stdin_with_stderr(tail, "5\n", &[])?;
    assert_eq!((o.as_str(), c, e.contains("Error: x")), ("", 1, false));
    Ok(())
}
