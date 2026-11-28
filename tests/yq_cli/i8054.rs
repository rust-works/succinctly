//! #8054: a `del()` or write whose target selects by node metadata (`select(style == "")`,
//! `select(line == 2)`, `select(tag == "!!str")`, ...) is resolved on the document's cursor, as yq
//! reads that metadata from the node. `--eval-all`, a top-level `def`, a collect, a leading `.` or a
//! pipe whose first stage is the write kept it off that resolution, so it ran on the owned value,
//! which answers `style`, `line`, `anchor` and the comment readers with their defaults:
//! `yq ea 'del(.[] | select(style == ""))'` deleted every key of `a: "x"` / `b: 1`, where yq keeps
//! `a: "x"`. Every expected output was captured from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

/// A double-quoted scalar beside a plain one.
const QUOTED: &str = "a: \"x\"\nb: 1\n";

/// The same, then a single-quoted scalar beside a plain one.
const TWO_DOCS: &str = "a: \"x\"\nb: 1\n---\nc: 'y'\nd: 2\n";

/// A flow mapping holding a double-quoted scalar: the issue's comment's document.
const FLOW: &str = "x: {a: \"q\", b: 1, c: 2}\n";

/// Custom tags on scalars and a mapping.
const TAGGED: &str = "a: !Ref x\nb: y\nc: !!str z\nd: !Foo {p: q}\n";

/// An alias, and a mapping with no member: a reader after `..` there is resolved on the cursor, and
/// resolves to nothing.
const ALIASED: &str = "a: &x 1\nb: *x\nc: 5\ne: {}\n";

/// (flags, filter, stdin, yq's stdout).
const ROWS: &[(&[&str], &str, &str, &str)] = &[
    // `--eval-all` takes the per-document route for a `del()` of its own.
    (
        &["ea"],
        "del(.[] | select(style == \"\"))",
        QUOTED,
        "a: \"x\"\n",
    ),
    (
        &["ea"],
        "del(.[] | select(style == \"double\"))",
        QUOTED,
        "b: 1\n",
    ),
    (
        &["ea"],
        "del(.[] | select(style == \"\"))",
        TWO_DOCS,
        "a: \"x\"\n---\nc: 'y'\n",
    ),
    (
        &["ea", "-o=json", "-I0"],
        "del(.[] | select(style == \"\"))",
        QUOTED,
        "{\"a\":\"x\"}\n",
    ),
    (
        &["ea"],
        "del(.x[] | select(style == \"\"))",
        FLOW,
        "x: {a: \"q\"}\n",
    ),
    (
        &["ea"],
        "del(.[] | select(line == 2))",
        QUOTED,
        "a: \"x\"\n",
    ),
    (
        &["ea", "--jq-extensions"],
        "def f: style == \"\"; del(.[] | select(f))",
        QUOTED,
        "a: \"x\"\n",
    ),
    (
        &["ea", "-o=json", "-I0"],
        "del(.[]? | select(style == \"\"))",
        QUOTED,
        "{\"a\":\"x\"}\n",
    ),
    (
        &["ea", "-o=json", "-I0"],
        "del(.c, (.[] | select(style == \"\")))",
        QUOTED,
        "{\"a\":\"x\"}\n",
    ),
    (
        &["ea", "-o=json", "-I0"],
        "del(select(di == 0) | .[] | select(style == \"\"))",
        QUOTED,
        "{\"a\":\"x\"}\n",
    ),
    // Not rerouted: a target with a slice, whose answer has no parent in yq.
    (
        &["ea", "-o=json", "-I0"],
        "del((.[] | select(style == \"double\")), (select(.[0] == 1) | .[0:0]))",
        "[\"a\", b]\n---\n[1, \"d\"]\n",
        "[\"a\",\"b\"]\n[1,\"d\"]\n",
    ),
    (
        &["ea", "-o=json", "-I0"],
        "del(.[0:2][] | select(style == \"double\"))",
        "[\"a\", b, \"c\"]\n",
        "[\"a\",\"b\",\"c\"]\n",
    ),
    // Not rerouted: a target that starts at a literal, or whose key is computed (`.b*`, yq's
    // wildcard), answers as yq does on the owned value.
    (
        &["ea", "-o=json", "-I0"],
        "del(\"x\" | select(style == \"\"))",
        QUOTED,
        "{\"a\":\"x\",\"b\":1}\n",
    ),
    (
        &["ea", "-o=json", "-I0"],
        "del(.b* | select(style == \"\"))",
        QUOTED,
        "{\"a\":\"x\"}\n",
    ),
    // A top-level `def` keeps the write the document's.
    (
        &["--jq-extensions"],
        "def f: style == \"\"; del(.x[] | select(f))",
        FLOW,
        "x: {a: \"q\"}\n",
    ),
    (
        &["--jq-extensions"],
        "def f: style == \"\"; (.x[] | select(f)) = \"Z\"",
        FLOW,
        "x: {a: \"q\", b: Z, c: Z}\n",
    ),
    // A selection the cursor finds empty is `empty`, which resolves no further.
    (
        &["-o=json", "-I0"],
        "del(.e[] | .. | line)",
        ALIASED,
        "{\"a\":1,\"b\":1,\"c\":5,\"e\":{}}\n",
    ),
    (
        &["-o=json", "-I0"],
        "[del(.e[] | .. | line)]",
        ALIASED,
        "[{\"a\":1,\"b\":1,\"c\":5,\"e\":{}}]\n",
    ),
    // A write in a collect the cursor finds empty runs as written, so it still creates `x`.
    (
        &["-o=json", "-I0"],
        "[(.x[] | select(style == \"\")) = \"Z\"]",
        QUOTED,
        "[{\"a\":\"x\",\"b\":1,\"x\":[]}]\n",
    ),
    // A collect, a leading `.` and a pipe's first stage hand the write the document.
    (
        &["-o=json", "-I0"],
        "[del(.x[] | select(style == \"\"))]",
        FLOW,
        "[{\"x\":{\"a\":\"q\"}}]\n",
    ),
    (
        &["-o=json", "-I0"],
        ". | del(.x[] | select(style == \"\"))",
        FLOW,
        "{\"x\":{\"a\":\"q\"}}\n",
    ),
    (
        &["-o=json", "-I0"],
        "[(.[] | select(tag == \"!!str\")) |= \"S\"] | .[0].b",
        TAGGED,
        "\"S\"\n",
    ),
    (
        &["-o=json", "-I0"],
        "[(.[] | select(tag == \"!!str\")) |= \"S\"] | .[0].a",
        TAGGED,
        "\"x\"\n",
    ),
];

#[test]
fn a_metadata_selection_is_resolved_on_the_cursor_8054() -> Result<()> {
    for (flags, filter, stdin, want) in ROWS {
        let got = run_yq_stdin_with_stderr(filter, stdin, flags)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*want, "", 0),
            "{flags:?} {filter} over {stdin:?}"
        );
    }
    Ok(())
}

#[test]
fn eval_all_del_by_metadata_across_files_8054() -> Result<()> {
    let mut first = NamedTempFile::new()?;
    first.write_all(QUOTED.as_bytes())?;
    let mut second = NamedTempFile::new()?;
    second.write_all(TWO_DOCS.as_bytes())?;
    let got = run_yq_files(
        "del(.[] | select(style == \"\"))",
        &[first.path(), second.path()],
        &["ea"],
    )?;
    assert_eq!(
        (got.0.as_str(), got.1.as_str(), got.2),
        ("a: \"x\"\n---\na: \"x\"\n---\nc: 'y'\n", "", 0)
    );
    Ok(())
}

#[test]
fn jq_mode_selects_by_type_as_before_8054() -> Result<()> {
    // `type` is a JSON type in jq, not a tag.
    for (filter, want) in [
        ("del(.[] | select(type == \"string\"))", "{\"b\":1}\n"),
        (
            "[del(.[] | select(type == \"number\"))]",
            "[{\"a\":\"x\"}]\n",
        ),
    ] {
        let got = run_jq_stdin_with_stderr(filter, "{\"a\":\"x\",\"b\":1}", &["-c"])?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn a_def_that_raises_keeps_its_message_8054() -> Result<()> {
    // The condition calls a `def` whose body raises: it runs as written, so the message is the
    // program's (yq's `del(.[] | select(error("boom")))` raises `boom` too), not a refusal.
    for flags in [&["--jq-extensions"][..], &["ea", "--jq-extensions"]] {
        let got = run_yq_stdin_with_stderr(
            "def f: error(\"boom\"); del(.[] | select(f))",
            QUOTED,
            flags,
        )?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            ("", "Error: boom\n", 1),
            "{flags:?}"
        );
    }
    Ok(())
}
