//! #8209: yq runs the right side of an update `L |= R` at each target from the last to the first,
//! each over the document the later targets already wrote, and raises the first error it meets,
//! the last failing target's. succinctly ran the targets first to last and raised the first
//! target's error. Under `--eval-all` a union at the top of `L` runs branch by branch over every
//! document, so the last branch's targets come first, over the documents from the last to the
//! first. Every row is captured from yq v4.53.3 unless it says otherwise.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

const AB: &str = "a: 1\nb: 5\n";
const TWO: &str = "a: 1\nb: 2\n---\na: 3\nb: 4\n";
const NESTED: &str = "x: [1, 2, 3]\ny: {p: 7, q: 8}\n";

fn assert_raises(filter: &str, input: &str, args: &[&str], message: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", format!("Error: {message}").as_str(), 1),
        "{filter} {args:?} {input:?}"
    );
    Ok(())
}

/// `(input, filter, message)` without `--eval-all`: each document is its own run, the first
/// document raises, at its last failing target.
const RAISES: &[(&str, &str, &str)] = &[
    (AB, "(.a, .b) |= error(.)", "5"),
    (AB, ".[] |= error(.)", "5"),
    (AB, "(.b, .a) |= error(.)", "1"),
    (AB, ".[] |= error(key)", "b"),
    (AB, ".[] |= (key as $k | error($k))", "b"),
    (TWO, "(.a, .b) |= error(.)", "2"),
    (NESTED, ".. |= error(.)", "8"),
    (NESTED, ".x[] |= error(.)", "3"),
    (NESTED, ".[][] |= error(.)", "8"),
    (NESTED, "(.x[], .y[]) |= error(.)", "8"),
    // A union after a stage with one target.
    (NESTED, "(.x | (.[0], .[1])) |= error(.)", "2"),
    // Under a prefix the update's targets stand at, which the message reads.
    (NESTED, ".x | (.[] |= error(key))", "2"),
    (NESTED, ".x | (.[] |= error(path | join(\".\")))", "x.2"),
    // A missing target is created first.
    (AB, "(.a, .b, .c) |= error(.)", "null"),
    (AB, "(.a, .b, .c) |= error(. // \"nul\")", "nul"),
    // The root first in `L`, and so last, over the `a` already written.
    (
        AB,
        "(., .a) |= (((tag == \"!!int\") and true) // error(.a))",
        "true",
    ),
    // A right side that raises only at some targets.
    (AB, "(.b, .a) |= ((. == 1) // error(.))", "5"),
    // One target has no other order.
    (AB, ".a |= error(.)", "1"),
    // yq resolves `L` first, padding an array for an index past its end, so `.c[]` sees the
    // padded member.
    ("c: [5]\n", "(.c[1], .c[]) |= error(key)", "1"),
    ("a: 1\n", "(.c[3], .a) |= error(key)", "a"),
    ("a: 1\n", "(.c[2], .a) |= error(.)", "1"),
    // An error of `L` wins over every error of `R`.
    (
        "c: []\na: 1\n",
        "(.c[-1], .a) |= error(.)",
        "index [-1] out of range, array size is 0",
    ),
    // An index from the end keeps the forward order, as yq answers it there.
    ("a: 1\n", "(.c[0], .c[-1]) |= error(key)", "0"),
    ("c: []\n", "(.c[0], .c[-1]) |= error(key)", "0"),
    ("c: []\n", "(.c[0], .c[-1]) |= error(.)", "null"),
    // A target below a `null` that `L` creates, and one beside it.
    ("c: null\na: 1\n", "(.c.p.q, .a) |= error(.)", "1"),
    // A target before one of its own parents keeps the forward order, which answers as yq does.
    ("a: 1\n", "(.c[0], .c) |= error(.)", "null"),
    ("a: 1\n", "(.c.p.q, .c.p) |= error(.)", "null"),
    // A right side with an update of its own keeps the forward order for both, which answers as
    // yq does here.
    (
        "a: {x: 1, y: 2}\nb: [2, 3]\n",
        "(.b, .a) |= (.[] |= error(.))",
        "2",
    ),
];

#[test]
fn an_update_raises_its_last_failing_target_8209() -> Result<()> {
    for (input, filter, message) in RAISES {
        assert_raises(filter, input, &[], message)?;
    }
    Ok(())
}

/// `(input, filter, message)` under `--eval-all`: the targets of every document are one list.
const RAISES_TOGETHER: &[(&str, &str, &str)] = &[
    (TWO, "(.a, .b) |= error(.)", "4"),
    (TWO, "(.b, .a) |= error(.)", "3"),
    (TWO, ".[] |= error(.)", "4"),
    (TWO, ".. |= error(.)", "4"),
    // A union runs branch by branch over every document: the first document's `b` comes before
    // the last document's `a`.
    (TWO, "(.a, .b) |= ((. == 4) // error(.))", "2"),
    (TWO, "(.b, .a) |= ((. == 1) // error(.))", "3"),
    (TWO, "((.a, .b), .c) |= error(. // \"nul\")", "nul"),
    // Without a union the documents' targets follow one another.
    (TWO, ".[] |= ((. == 4) // error(.))", "3"),
];

#[test]
fn an_eval_all_update_raises_its_last_failing_target_8209() -> Result<()> {
    for (input, filter, message) in RAISES_TOGETHER {
        assert_raises(filter, input, &["--eval-all"], message)?;
    }
    // Over entries a write has made, the union still runs branch by branch.
    assert_raises(".z = 1 | (.a, .b) |= error(.)", TWO, &["--eval-all"], "4")?;
    // A union pads the arrays of every document before any right side runs.
    assert_raises(
        "(.c[1], .c[]) |= error(key)",
        "a: 1\n---\nc: [5]\n",
        &["--eval-all"],
        "1",
    )?;
    assert_raises(
        "(.c[1], .c[-1]) |= error(.)",
        "a: 1\n---\nc: [5]\n",
        &["--eval-all"],
        "null",
    )?;
    // Over documents with an alias a union keeps the documents' order, which yq answers here.
    assert_raises(
        "(.a.x, .b.x) |= error(path | join(\".\"))",
        "a: &m {x: 1}\nb: *m\n",
        &["--eval-all"],
        "a.x",
    )?;
    assert_raises(
        "(.b, .a) |= (.[] |= error(.))",
        "a: {x: 1, y: 2}\nb: [2, 3]\n",
        &["--eval-all"],
        "2",
    )
}

/// Under `--eval-all`, a document whose own replay is declined runs the documents in their order,
/// each update keeping its first failing target's error, as before #8209; these rows answer as
/// yq does, captured from yq v4.53.3 (the reviewer's sweep of #8222).
#[test]
fn eval_all_rows_whose_replay_is_declined_8209() -> Result<()> {
    const XY: &str = "a: {x: 1, y: 2}\nb: {x: 3, y: 4}\n---\na: {x: 5, y: 6}\n";
    for (filter, input, message) in [
        (
            "(.c[-1], .c[0]) |= error(key)",
            "c: [3]\n---\nc: [5, 6]\n",
            "0",
        ),
        (
            "(.c[0], .c[-1], .c[1]) |= error(.)",
            "a: 1\n---\nc: [5]\n",
            "null",
        ),
        ("(.a.x, .a) |= ((. == 1) // error(tag))", XY, "!!map"),
        ("(.a[], .b[]) |= error(document_index)", XY, "0"),
        (
            "(.a.x, .a.y, .b.x) |= error(path | join(\".\"))",
            "a: &m {x: 1}\nb: *m\n",
            "a.x",
        ),
    ] {
        assert_raises(filter, input, &["--eval-all"], message)?;
    }
    Ok(())
}

/// A right side that raises at a target only before a later target's write: on the way back the
/// write is there and nothing raises, and yq raises the first error too (`x`).
#[test]
fn a_right_side_that_raises_nowhere_on_the_way_back_keeps_its_error_8209() -> Result<()> {
    assert_raises(
        "(., .a) |= (((tag == \"!!int\") and true) // (select(.a == 1) | error(\"x\")))",
        AB,
        &[],
        "x",
    )
}

/// yq's `with(p; f)` runs its targets from the first to the last, with or without `--eval-all`;
/// succinctly parses it into `p |= f`, so the first target still raises there.
#[test]
fn with_keeps_the_first_target_8209() -> Result<()> {
    for filter in [
        "with(.[]; error(.))",
        "with(.[]; . |= error(.))",
        "with(.[]; (. == 4) // error(.))",
        "with(.[]; . as $v | error($v))",
        "with(.[]; error(.) | .c = 1)",
    ] {
        assert_raises(filter, AB, &[], "1")?;
        assert_raises(filter, TWO, &["--eval-all"], "1")?;
    }
    Ok(())
}

/// A binding in the right side that is not a write runs at the last target first too.
#[test]
fn a_binding_body_raises_its_last_failing_target_8209() -> Result<()> {
    assert_raises(".[] |= (. as $v | error($v))", AB, &[], "5")?;
    assert_raises(".[] |= (. as $v | error($v))", TWO, &["--eval-all"], "4")
}

/// `(input, filter, args, output)`: an update that raises nowhere answers as before.
const WRITES: &[(&str, &str, &[&str], &str)] = &[
    (
        TWO,
        "(.a, .b) |= (. + 1)",
        &["--eval-all"],
        "a: 2\nb: 3\n---\na: 4\nb: 5\n",
    ),
    (
        TWO,
        ".[] |= (. + 1)",
        &["--eval-all"],
        "a: 2\nb: 3\n---\na: 4\nb: 5\n",
    ),
    (
        TWO,
        ".[] |= (. * 10)",
        &[],
        "a: 10\nb: 20\n---\na: 30\nb: 40\n",
    ),
    (
        NESTED,
        "(.x[], .y[]) |= (. * 2)",
        &[],
        "x: [2, 4, 6]\ny: {p: 14, q: 16}\n",
    ),
];

#[test]
fn an_update_that_answers_is_unchanged_8209() -> Result<()> {
    for (input, filter, args, output) in WRITES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*output, "", 0),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

fn files(texts: &[&str]) -> Result<Vec<NamedTempFile>> {
    texts
        .iter()
        .map(|text| {
            let mut file = NamedTempFile::new()?;
            write!(file, "{text}")?;
            Ok(file)
        })
        .collect()
}

/// Over several files: under `--eval-all` the last file's last target raises, and without it the
/// first file's.
#[test]
fn an_update_over_files_8209() -> Result<()> {
    let inputs = files(&[AB, TWO])?;
    let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
    for (args, message) in [(&["--eval-all"][..], "4"), (&[][..], "5")] {
        let (stdout, stderr, code) = run_yq_files("(.a, .b) |= error(.)", &paths, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{args:?}"
        );
    }
    Ok(())
}

/// In place, an error writes no file, with or without `--eval-all`, as yq does.
#[test]
fn an_in_place_update_that_raises_writes_nothing_8209() -> Result<()> {
    for (args, message) in [(&["--eval-all", "-i"][..], "4"), (&["-i"][..], "5")] {
        let inputs = files(&[AB, TWO])?;
        let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
        let (stdout, stderr, code) = run_yq_files(".[] |= error(.)", &paths, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{args:?}"
        );
        assert_eq!(std::fs::read_to_string(paths[0])?, AB);
        assert_eq!(std::fs::read_to_string(paths[1])?, TWO);
    }
    Ok(())
}

/// Where succinctly differs from yq v4.53.3, recorded in `docs/compliance/yq/limitations.md`: these
/// keep the first failing target's error.
#[test]
fn recorded_updates_keep_the_first_target_8209() -> Result<()> {
    // A union below a stage with several targets runs branch by branch over them in yq (`2`).
    assert_raises(
        "(.[] | (.x, .y)) |= ((. == 4) // error(.))",
        "p: {x: 1, y: 2}\nq: {x: 3, y: 4}\n",
        &[],
        "1",
    )?;
    // A union in a key (yq `8`).
    assert_raises(".y[(\"p\", \"q\")] |= error(.)", NESTED, &[], "7")?;
    // A right side that reads `parent` (yq `true`, `q` already written).
    assert_raises(".y[] |= ((. == 8) // error(parent.q))", NESTED, &[], "8")?;
    // Targets under two equal containers, which may be one aliased node (yq `1.x`).
    assert_raises(
        "(.[0].x, .[1].x) |= error(path | join(\".\"))",
        "[{x: 1}, {x: 1}]\n",
        &[],
        "0.x",
    )?;
    // A target before one of its own parents, here the root (yq `1`, the root's error on the way
    // back).
    assert_raises(
        "(.a, .) |= (((tag == \"!!int\") and true) // error(.a))",
        AB,
        &[],
        "true",
    )?;
    // More than 256 containers on the targets' ways down count as possibly shared (yq `299`).
    let many = format!(
        "[{}]\n",
        (0..300)
            .map(|i| format!("[{i}]"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_raises(".[][] |= error(.)", &many, &[], "0")?;
    // A document with an alias (yq `x`, the alias's name).
    assert_raises("(.a, .b) |= error(.)", "a: &x 1\nb: *x\n", &[], "1")?;
    // A right side that is a write, which `with(p; f)` may have been parsed into (yq `5`, and `4`
    // under `--eval-all`).
    assert_raises(".[] |= (. |= error(.))", AB, &[], "1")?;
    assert_raises("(.a, .b) |= (. = error(.))", TWO, &["--eval-all"], "1")?;
    Ok(())
}

/// Extensions yq does not have, which keep main's answer: a function of the program's own and an
/// effect keep the first target, and a `break` on the way back keeps the error that was raised.
#[test]
fn extension_updates_keep_the_first_target_8209() -> Result<()> {
    for filter in [
        "def f: error(.); .[] |= f",
        "(.a, .b) |= (if . == 1 then error(\"x\") else halt end)",
        "label $f | (.a, .b) |= (if . == 1 then error(\"x\") else break $f end)",
    ] {
        let message = if filter.starts_with("def") { "1" } else { "x" };
        assert_raises(filter, AB, &["--jq-extensions"], message)?;
    }
    Ok(())
}

/// `succinctly jq` keeps jq's order: jq 1.7.1 raises at the first target.
#[test]
fn jq_mode_is_unchanged_8209() -> Result<()> {
    let (stdout, stderr, code) =
        run_jq_stdin_with_stderr(".[] |= error(.)", "{\"a\":1,\"b\":5}", &[])?;
    assert_eq!(stdout, "");
    assert_eq!(code, 5);
    assert!(stderr.trim_end().ends_with(": 1"), "{stderr}");
    Ok(())
}
