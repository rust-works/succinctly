//! #8059: inside an update, a plain `=` right side whose path-context read follows a stage that
//! matched nothing.
//!
//! An update positions its filter at the target, rewriting `key` into the target's key as a
//! literal. On the right side of `=`, #8002's empty-stage rule then took that literal for one that
//! re-emits, so `with(.a; . = (select(false) | key))` wrote `"a"`. In yq the `key` reads the empty
//! context and yields nothing, so the write is a no-op.
//!
//! One write now decides which stages may re-emit as written, as the right side of `|=` already did
//! (#8002): the one in tail position of the program, reached through parentheses, the last stage of
//! a pipe and the filter of an update at one path (`with`, `|=`). It must be a plain `=` whose right
//! side is navigation steps and `select`s, then a bare `key`, `path`, `parent` or `parent(n)`, or a
//! collect or object of only those, with nothing after it. Every other write keeps its positioned
//! reading: a stage run after a write reads what it wrote, and can answer differently from yq over
//! the value yq leaves.
//!
//! Rows are yq v4.53.3's unless a test says they are succinctly's. `succinctly jq` is unchanged.

use anyhow::Result;

use std::io::Write;

use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin};

const DOC: &str = "{\"a\":1}";

fn rows(input: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, format!("{expected}\n"), "{filter}");
    }
    Ok(())
}

fn raises(input: &str, filters: &[&str]) -> Result<()> {
    for filter in filters {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I0"])?;
        assert_eq!(code, 1, "{filter}");
        assert_eq!(stdout, "", "{filter}");
    }
    Ok(())
}

/// The issue's rows, and the other heads and bare reads: nothing is written.
#[test]
fn a_bare_read_after_an_empty_stage_writes_nothing_8059() -> Result<()> {
    rows(
        DOC,
        &["-o=json", "-I0"],
        &[
            ("with(.a; . = (select(false) | key))", DOC),
            (".a |= (. = (select(false) | key))", DOC),
            (".a |= (select(false) | key)", DOC),
            ("with(.a; . = (select(. == 99) | key))", DOC),
            ("with(.a; . = (.zz | key))", DOC),
            ("with(.a; . = (.zz[]? | key))", DOC),
            ("with(.a; . = (.[]? | path))", DOC),
            ("with(.a; . = (select(false) | parent))", DOC),
            ("with(.a; . = (select(false) | parent(1)))", DOC),
            ("with(.a; . = (select(false) | (key)))", DOC),
            ("with(.a; . = ((select(false) | key)))", DOC),
            ("(.a |= (. = (select(false) | key)))", DOC),
            ("with((.a); . = (select(false) | key))", DOC),
            ("with(.a?; . = (select(false) | key))", DOC),
            ("with(.a; . |= (. = (select(false) | key)))", DOC),
        ],
    )
}

/// A collect of bare reads is the `[]` it builds over the empty context, and an object of them
/// writes nothing.
#[test]
fn a_collect_or_object_of_bare_reads_8059() -> Result<()> {
    rows(
        DOC,
        &["-o=json", "-I0"],
        &[
            ("with(.a; . = (select(false) | [key]))", "{\"a\":[]}"),
            ("with(.a; . = (select(false) | [key, path]))", "{\"a\":[]}"),
            ("with(.a; . = (select(false) | [parent]))", "{\"a\":[]}"),
            ("with(.a; . = (select(false) | {\"k\": key}))", DOC),
            (
                "with(.a; . = (select(false) | {\"k\": key, \"j\": path}))",
                DOC,
            ),
        ],
    )
}

/// A real literal after the empty stage still re-emits, and so does one around a read.
#[test]
fn a_literal_still_re_emits_8059() -> Result<()> {
    rows(
        DOC,
        &["-o=json", "-I0"],
        &[
            (".a = (select(false) | \"k\")", "{\"a\":\"k\"}"),
            ("with(.a; . = (select(false) | \"k\"))", "{\"a\":\"k\"}"),
            (
                "with(.a; . = (select(false) | key | \"x\"))",
                "{\"a\":\"x\"}",
            ),
            ("with(.a; . = (select(false) | (key, 3)))", "{\"a\":3}"),
        ],
    )
}

/// Anything done with a read keeps the positioned reading, where yq builds a value or raises over
/// the empty context.
#[test]
fn a_read_that_is_used_is_decided_as_before_8059() -> Result<()> {
    rows(
        DOC,
        &["-o=json", "-I0"],
        &[
            (
                "with(.a; . = (select(false) | (3 == key)))",
                "{\"a\":false}",
            ),
            ("with(.a; . = (select(false) | (3 != key)))", "{\"a\":true}"),
            (
                "with(.a; . = (select(false) | (false and key)))",
                "{\"a\":false}",
            ),
            (
                "with(.a; . = (select(false) | [key] | .[0]))",
                "{\"a\":null}",
            ),
            ("with(.a; . = (select(false) | key | [1][0]))", DOC),
        ],
    )?;
    raises(
        DOC,
        &[
            "with(.a; . = (select(false) | [key].a))",
            "with(.a; . = (select(false) | error(key)))",
            "with(.a; . = (select(false) | key | error(.)))",
            "with(.a; . += (select(false) | (3 == key)))",
        ],
    )
}

/// Stages before the tail write leave it in tail position, as do the updates around it.
#[test]
fn the_tail_write_is_reached_through_pipes_and_updates_8059() -> Result<()> {
    rows(
        "{\"a\":{\"b\":1},\"c\":2}",
        &["-o=json", "-I0"],
        &[
            (
                ".c = 3 | (with(.a; . = (select(false) | key)))",
                "{\"a\":{\"b\":1},\"c\":3}",
            ),
            (
                ".c |= . | with(.a.b; . = (select(false) | parent(1)))",
                "{\"a\":{\"b\":1},\"c\":2}",
            ),
            (
                "with(.a; .b | . = (select(false) | key))",
                "{\"a\":{\"b\":1},\"c\":2}",
            ),
            (
                "with(.a; with(.b; . = (select(false) | key)))",
                "{\"a\":{\"b\":1},\"c\":2}",
            ),
            (
                ".a |= (.b |= (. = (select(false) | key)))",
                "{\"a\":{\"b\":1},\"c\":2}",
            ),
            (
                "with(.a; .b = (.[] | select(false) | key))",
                "{\"a\":{\"b\":1},\"c\":2}",
            ),
        ],
    )
}

/// A write with anything after it keeps its positioned reading. These are succinctly's answers, as
/// before #8059, and the raising ones are yq's too: each later stage reads what the write left.
#[test]
fn a_write_with_a_stage_after_it_is_decided_as_before_8059() -> Result<()> {
    let date = "{\"a\":\"2020-01-01\"}";
    raises(
        date,
        &[
            "with(.a; . = (select(false) | key) | . = (. - 0))",
            "with(.a; . = (select(false) | key) | . -= 0)",
            "with(.a; . = (select(false) | key) | . |= . - 0)",
        ],
    )?;
    rows(
        date,
        &["-o=json", "-I0"],
        &[("with(.a; . = (select(false) | key)) | .a | . * 0", "\"\"")],
    )?;
    rows(
        "{\"a\":[1,2]}",
        &["-o=json", "-I0"],
        &[(
            "with(.a; . = (select(false) | key) | . = (array_to_map))",
            "{\"a\":{}}",
        )],
    )?;
    // yq leaves `a` alone in each of these; succinctly does not yet.
    rows(
        DOC,
        &["-o=json", "-I0"],
        &[
            ("with(.a; . = (select(false) | key)) | .", "{\"a\":\"a\"}"),
            ("with(.a; . = (select(false) | key) | .)", "{\"a\":\"a\"}"),
            (".a |= (. = (select(false) | key)) | .a", "\"a\""),
        ],
    )
}

/// An update of several targets runs its filter again after each write, and a write inside another
/// write's right side has that write after it. A `select` before the write in a `with` becomes the
/// target of an update of its own, which is not one path. All are succinctly's answers, as before
/// #8059.
#[test]
fn only_a_write_at_one_path_is_a_tail_write_8059() -> Result<()> {
    rows(
        "{\"c\":[1,2]}",
        &["-o=json", "-I0"],
        &[
            ("with(.c[]; . = (select(false) | key))", "{\"c\":[0,1]}"),
            (".c[] |= (. = (select(false) | key))", "{\"c\":[0,1]}"),
        ],
    )?;
    rows(
        "{\"a\":{\"b\":1},\"c\":2}",
        &["-o=json", "-I0"],
        &[(
            "with(.a; select(true) | . = (select(false) | key))",
            "{\"a\":\"a\",\"c\":2}",
        )],
    )?;
    rows(
        "{\"d\":{\"e\":{\"f\":5}}}",
        &["-o=json", "-I0"],
        &[(
            "with(.d; .e = (.f = (select(false) | key)))",
            "{\"d\":{\"e\":{\"e\":{\"f\":5},\"f\":\"d\"}}}",
        )],
    )
}

/// The tail write is known by its right side, so one spelled twice in the program keeps its
/// positioned reading (succinctly's answer, as before #8059; yq leaves both).
#[test]
fn a_right_side_written_twice_is_decided_as_before_8059() -> Result<()> {
    rows(
        "{\"a\":1,\"b\":2}",
        &["-o=json", "-I0"],
        &[(
            "with(.b; . = (select(false) | key)) | with(.a; . = (select(false) | key))",
            "{\"a\":\"a\",\"b\":\"b\"}",
        )],
    )
}

/// An output encoder runs after the program, so under one the write is not in tail position
/// (succinctly's answer, as before #8059; yq writes `a = 1`).
#[test]
fn an_output_encoder_runs_after_the_write_8059() -> Result<()> {
    rows(
        DOC,
        &["-o=props"],
        &[("with(.a; . = (select(false) | key))", "a = a")],
    )
}

/// The `-i` route writes the file unchanged, and `--eval-all` agrees. A compound operator that
/// raises, and a stage that raises after a write, leave the file alone.
#[test]
fn in_place_and_eval_all_8059() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    writeln!(file, "a: 1")?;
    let filter = "with(.a; . = (select(false) | key))";
    let (_, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(std::fs::read_to_string(file.path())?, "a: 1\n");
    let compound = "with(.a; . += (select(false) | (3 == key)))";
    let (_, stderr, code) = run_yq_files(compound, &[file.path()], &["-i"])?;
    assert_eq!(code, 1, "{stderr}");
    assert_eq!(std::fs::read_to_string(file.path())?, "a: 1\n");

    let mut date = NamedTempFile::new()?;
    writeln!(date, "a: \"2020-01-01\"")?;
    let follow_on = "with(.a; . = (select(false) | key) | . = (. - 0))";
    let (_, stderr, code) = run_yq_files(follow_on, &[date.path()], &["-i"])?;
    assert_eq!(code, 1, "{stderr}");
    assert_eq!(std::fs::read_to_string(date.path())?, "a: \"2020-01-01\"\n");
    rows(
        "a: 1\n---\na: 2\n",
        &["--eval-all", "-o=json", "-I0"],
        &[(filter, "{\"a\":1}\n{\"a\":2}")],
    )
}

/// jq has no empty-stage rule.
#[test]
fn jq_is_unchanged_8059() -> Result<()> {
    for (filter, expected) in [
        (".a |= (. = (select(false) | \"k\"))", "{}"),
        (".a |= (. = 2)", "{\"a\":2}"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, DOC, &["-c"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, format!("{expected}\n"), "{filter}");
    }
    Ok(())
}
