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

/// Under `--eval-all` the stage after one that left the list empty sees no node, so it is the
/// ordinary empty-list rule's, not the together rule's: yq v4.53.3 answers each row the same with
/// and without `--eval-all`. `select(false) | (.b // 1)` used to answer `1` here.
#[test]
fn an_operator_after_an_empty_stage_under_eval_all_8096() -> Result<()> {
    for (filter, expected) in [
        ("select(false) | (.b // 1)", ""),
        ("select(false) | (.b + 1)", ""),
        ("select(false) | (.b and true)", ""),
        ("select(false) | .r = 1", ""),
        ("select(false) | (.b // error(.q))", ""),
        ("select(false) | (1 + 1)", "2\n"),
        ("select(false) | [.]", "[]\n"),
        ("select(false) | (.[] as $x ireduce (0; . + 1))", "0\n"),
        // A fold's `{}` INIT is built once there too.
        ("select(false) | (. as $i ireduce ({}; . * $i))", "{}\n"),
        ("select(false) | (true and true)", "true\n"),
    ] {
        for args in [&[][..], &["--eval-all"][..]] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\n", args)?;
            assert_eq!(
                (stdout.as_str(), stderr.as_str(), code),
                (expected, "", 0),
                "{filter} {args:?}"
            );
        }
    }
    for args in [&[][..], &["--eval-all"][..]] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr("select(false) | (error(.q) // 1)", "a: 1\n", args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: aborted", 1),
            "{args:?}"
        );
    }
    Ok(())
}

/// An `--eval-all` assignment evaluates its right side once over the list of documents in yq, so
/// a document whose own run raises (an `error` after its stage matched nothing: `aborted`) raises
/// what the list raised (yq v4.53.3).
#[test]
fn an_eval_all_assignment_raises_its_lists_error_8096() -> Result<()> {
    for (input, message) in [
        ("a: 1\n---\nb: 2\n", "2"),
        ("b: 2\n---\na: 1\n", "2"),
        ("5\n---\nb: 2\n", "2"),
        ("a: 1\n---\nc: 3\n", "aborted"),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(".r = (.b | error(.))", input, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{input:?}"
        );
    }
    Ok(())
}

/// A document whose left side cannot be taken raises its own left side's error, not the list's
/// right side's: yq resolves the left side over the whole list first and raises `cannot index array
/// with 'x'` for both orders. With the left side first it is the same error here (in succinctly's
/// wording); the other way round it raises `2`, as before #8096 (recorded in
/// `docs/compliance/yq/limitations.md`).
#[test]
fn an_eval_all_assignment_keeps_a_left_side_error_8096() -> Result<()> {
    for (input, message) in [
        (
            "r: [1]\n---\nb: 2\n",
            "Cannot index array with string \"x\"",
        ),
        ("b: 2\n---\nr: [1]\n", "2"),
    ] {
        for filter in [".r.x = (.b | error(.))", ".r.x += (.b | error(.))"] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--eval-all"])?;
            assert_eq!(
                (stdout.as_str(), stderr.trim_end(), code),
                ("", format!("Error: {message}").as_str(), 1),
                "{filter} {input:?}"
            );
        }
    }
    Ok(())
}

/// The row #8096 took out of #8075's recorded rows: the `error` stage raises `aborted` before the
/// `strenv` it pipes into is reached (yq v4.53.3, `yq -o=json -I0` under `X=hi`).
#[test]
fn an_error_before_a_once_built_stage_raises_8096() -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-o=json", "-I0"])
        .arg("[.x[] | select(false) | {\"t\": (error(.q) | strenv(X))}]")
        .env("X", "hi")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(b"x: [1, 2, 3]\n")?;
    let output = child.wait_with_output()?;
    assert_eq!(
        (
            String::from_utf8(output.stdout)?.as_str(),
            String::from_utf8(output.stderr)?.trim_end(),
            output.status.code()
        ),
        ("", "Error: aborted", Some(1))
    );
    Ok(())
}

/// A message that reads its position inside a collection: since #8096 a pipe that ends in `error`
/// takes the re-emitting route, and a collection still reaches the single-output `error` arm
/// (#8080). yq v4.53.3 over `a: 1` / `b: 5`.
#[test]
fn an_error_message_reads_its_position_inside_a_collection_8096() -> Result<()> {
    for (filter, message) in [(".b | [error(line)]", "2"), ("[error(line)]", "1")] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\nb: 5\n", &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// yq never reads the right side of an assignment whose targets are no-ops or only create what
/// they walk, so an `error` there is never raised, whatever its message (yq v4.53.3): a field or
/// index of a scalar, a `.x?` over a sequence, which matches nothing, and an iteration of a
/// `null`, which becomes `[]`. The read-only `.b` of the right side matches nothing, so
/// evaluating it would raise `aborted` since #8096.
#[test]
fn an_error_in_a_no_op_assignment_is_never_raised_8096() -> Result<()> {
    for (filter, input, expected) in [
        (".r.x = (.b | error(key))", "r: 5\n", "r: 5\n"),
        (".r.x += (.b | error(key))", "r: 5\n", "r: 5\n"),
        (".r[0] = (.b | error(key))", "r: 5\n", "r: 5\n"),
        (".r[] = (.b | error(key))", "r: 5\n", "r: 5\n"),
        (".r.x? = (.b | error(key))", "r: [1]\n", "r: [1]\n"),
        (".r.x? = (.b | error(.))", "r: [1]\n", "r: [1]\n"),
        (".r.x? = error(\"m\")", "r: [1]\n", "r: [1]\n"),
        (".r.x?.y = error(\"m\")", "r: [1]\n", "r: [1]\n"),
        (".r.x? += error(\"m\")", "r: [1]\n", "r: [1]\n"),
        (".r[] = (.b | error(key))", "r: null\n", "r: []\n"),
        (".r[] += (.b | error(key))", "a: 1\n", "a: 1\nr: []\n"),
        (".r[]?.x = (.b | error(key))", "a: 1\n", "a: 1\nr: []\n"),
        (".r[] = (.b | error(key))", "a: 1\n---\nb: 2\n", "a: 1\nr: []\n---\nb: 2\nr: []\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} {input:?}"
        );
    }
    // The next document still raises its own right side's error.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".r.x? = (.b | error(.))", "r: [1]\n---\nb: 2\n", &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("r: [1]\n", "Error: 2", 1)
    );
    Ok(())
}

/// Under `--eval-all` yq runs an update over every document and raises at its last target, so an
/// `error` whose message answers nothing after an empty stage keeps its pre-#8096 answer there,
/// where each document runs in turn: `.r |= (.b | error(.))` over `r: 5` / `b: 2` raises the second
/// document's `null`, not the first's `aborted` (yq v4.53.3). Alone, the first document raises
/// `aborted` in both.
#[test]
fn an_eval_all_update_keeps_the_later_documents_error_8096() -> Result<()> {
    for (filter, input, message) in [
        (".r |= (.b | error(.))", "r: 5\n---\nb: 2\n", "null"),
        (".r |= (.b | error(key))", "r: 5\n---\nb: 2\n", "b"),
        (".r[0] |= (.b | error(.))", "r: [1]\n---\nb: 2\n", "null"),
        (".r |= (.b | error(.))", "r: 5\n", "aborted"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter} {input:?}"
        );
    }
    Ok(())
}

/// A `.x?` whose name spells an integer indexes a sequence in yq, so it is a target, not a miss
/// (yq v4.53.3).
#[test]
fn an_optional_integer_name_indexes_a_sequence_8096() -> Result<()> {
    for (filter, input, expected) in [
        (".r[\"0\"]? = 9", "r: [1]\n", "r: [9]\n"),
        (".r[\"1\"]? += 9", "r: [1, 2]\n", "r: [1, 11]\n"),
        (".r[\"-1\"]? += 9", "r: [1]\n", "r: [10]\n"),
        (".r[\"0\"]? = (.r | key)", "r: [1]\n", "r: [r]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".r[\"0\"]? = error(\"m\")", "r: [1]\n", &[])?;
    assert_eq!((stdout.as_str(), stderr.trim_end(), code), ("", "Error: m", 1));
    Ok(())
}

/// A write through a name that spells an integer over a sequence, or an index of a mapping, steps
/// in as yq writes it, so a target there that is a no-op or only creates what it walks never reads
/// the right side either (yq v4.53.3, `-o=json -I0`).
#[test]
fn an_index_step_of_a_no_op_write_reads_no_right_side_8096() -> Result<()> {
    for (filter, input, expected) in [
        (".r[\"0\"].x = error(\"m\")", "r: [1]\n", "{\"r\":[1]}\n"),
        (".r[\"0\"]?.b = (.b | error(key))", "r: [1]\n", "{\"r\":[1]}\n"),
        (".r[2][] = error(\"m\")", "r: {a: 1}\n", "{\"r\":{\"a\":1,\"2\":[]}}\n"),
        (".r[2].x = error(\"m\")", "r: {a: 1, \"2\": 5}\n", "{\"r\":{\"a\":1,\"2\":5}}\n"),
        (".r[2].x = 1", "r: {a: 1}\n", "{\"r\":{\"a\":1,\"2\":{\"x\":1}}}\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} {input:?}"
        );
    }
    Ok(())
}
