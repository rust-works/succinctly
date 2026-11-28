//! #8096: `error(m)` behind a stage that matched nothing raises in yq whatever `m` is: yq's
//! `errorOperator` (v4.53.3) never loops over its context, so it raises the first answer of `m`
//! over the empty context, or `aborted` when `m` answers nothing there (`.a.x | error(key)` over
//! `a: 1`). A literal message already raised (#5261); any other used to print nothing and exit 0.
//! Every row is captured from yq v4.53.3, which writes `Error: <message>` to stderr and exits 1.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

/// `(filter, message)` over `a: 1` / `b: 5`.
const ROWS: &[(&str, &str)] = &[
    // The issue's table.
    (".a.x | error(key)", "aborted"),
    (".b | select(false) | error(key)", "aborted"),
    (".b | select(false) | error(.q)", "aborted"),
    (".a.x | error(\"lit\")", "lit"),
    // A message that answers over the empty context raises its first answer.
    ("select(false) | error(1)", "1"),
    ("select(false) | error(null)", "null"),
    ("select(false) | error((1, .b))", "1"),
    ("select(false) | error([.])", "[]"),
    ("select(false) | error(\"a\\(.)\")", "a"),
    ("select(false) | error(error(\"x\"))", "x"),
    // ... and one that answers nothing there raises `aborted`.
    ("select(false) | error(.)", "aborted"),
    ("select(false) | error(\"a\" + .b)", "aborted"),
    ("select(false) | error(.b // \"d\")", "aborted"),
    ("select(false) | error(1 | select(false))", "aborted"),
    ("select(false) | error(path | join(\".\"))", "aborted"),
    ("select(false) | error(error(.q))", "aborted"),
    // Inside an operator, an object, a union, `//`, a binding, a fold and `with_dtf`.
    ("select(false) | (1 + error(.q))", "aborted"),
    ("select(false) | (error(.q) == 1)", "aborted"),
    ("select(false) | {\"t\": error(.q)}", "aborted"),
    ("select(false) | {\"t\": error(key)}", "aborted"),
    ("select(false) | (error(.q), 1)", "aborted"),
    ("select(false) | (1, error(.q))", "aborted"),
    ("select(false) | (error(.q) // 1)", "aborted"),
    ("select(false) | (null // error(.q))", "aborted"),
    ("select(false) | (error(.q) | 1)", "aborted"),
    ("select(false) | {\"t\": (error(.q) | 1)}", "aborted"),
    ("select(false) | (. as $v | error(.q))", "aborted"),
    ("select(false) | ((1, 2) as $v | error($v))", "1"),
    (
        "select(false) | (.[] as $x ireduce (error(.q); .))",
        "aborted",
    ),
    ("select(false) | with_dtf(\"2006\"; error(.q))", "aborted"),
    // A write's right side, and `map`.
    (".b |= (select(false) | error(key))", "aborted"),
    (".b |= (select(false) | error(\"x\"))", "x"),
    (".b = (select(false) | error(.q))", "aborted"),
    (".b = (.zz | error(.q))", "aborted"),
    (".a |= (.zz | error(.q))", "aborted"),
    ("with(.zz; error(.q))", "aborted"),
    ("[.a.x | error(key)]", "aborted"),
];

#[test]
fn an_error_after_an_empty_stage_raises_8096() -> Result<()> {
    for (filter, message) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\nb: 5\n", &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// Rows where the `error` is never reached, or answered by something else first, are unchanged.
#[test]
fn an_error_after_an_empty_stage_that_is_not_reached_8096() -> Result<()> {
    for (filter, expected) in [
        // `//` never reaches its right side after a truthy left one, and a left side that answers
        // nothing leaves nothing.
        ("select(false) | (1 // error(.q))", "1\n"),
        ("select(false) | (.b // error(.q))", ""),
        // A collection is `[]` whatever its body, and a fold over no source is its INIT.
        ("select(false) | [error(.q)]", "[]\n"),
        ("select(false) | (.[] as $x ireduce (0; error(.q)))", "0\n"),
        // `select` loops over its context, so its condition never runs.
        ("select(false) | select(error(.q))", ""),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\nb: 5\n", &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Over several documents the first one whose stage matched nothing raises, as in yq: before
/// #8096 that document printed nothing and a later one raised its own position (#8080).
#[test]
fn an_error_after_an_empty_stage_over_documents_8096() -> Result<()> {
    let two_docs = "a: 1\n---\nb: 2\n";
    for (filter, args, message) in [
        (".a.x | error(key)", &[][..], "aborted"),
        (".a.x | (key as $k | error($k))", &[][..], "aborted"),
        // Under `--eval-all` yq's `.a.x` matches the second document's absent node.
        (".a.x | error(key)", &["--eval-all"][..], "x"),
        ("[.b | error(.)]", &["--eval-all"][..], "aborted"),
        ("[.b | error(key)]", &[][..], "b"),
        ("[.b | error(.)]", &[][..], "null"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, two_docs, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

/// jq mode is unchanged (jq 1.7.1, captured from `/usr/bin/jq`): its pipe loops zero times over an
/// empty stage, so nothing is raised.
#[test]
fn jq_error_after_an_empty_stage_is_unchanged_8096() -> Result<()> {
    for filter in [
        "select(false) | error(.q)",
        ".[] | select(false) | error(.)",
        "empty | error(\"x\")",
        "[.[] | select(false) | error(.q)]",
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, "{\"a\":1}\n", &["-c"])?;
        let expected = if filter.starts_with('[') { "[]\n" } else { "" };
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// The recorded divergences (`docs/compliance/yq/limitations.md`, "A pipe's empty context list"):
/// two `--eval-all` gaps that predate #8096 and that an `error` now reaches. yq v4.53.3's answer is
/// in each row's comment.
#[test]
fn an_error_after_an_empty_stage_under_eval_all_divergences_8096() -> Result<()> {
    // yq: nothing. The operator after a head that selects nothing is evaluated over empty
    // operands here (`select(false) | (.b // 1)` is `1`).
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "select(false) | (.b // error(.q))",
        "a: 1\n",
        &["--eval-all"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: aborted", 1)
    );
    // yq: `2`. The right side asks the rule of each document here, and the first one's `.b`
    // matched nothing.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".r = (.b | error(.))", "a: 1\n---\nb: 2\n", &["--eval-all"])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: aborted", 1)
    );
    Ok(())
}
