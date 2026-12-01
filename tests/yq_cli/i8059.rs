//! #8059: inside an update, a plain `=` right side whose path-context read follows a stage that
//! matched nothing.
//!
//! An update positions its filter at the target, rewriting `key` into the target's key as a
//! literal. On the right side of `=`, #8002's empty-stage rule then took that literal for one that
//! re-emits, so `with(.a; . = (select(false) | key))` wrote `"a"`. In yq the `key` reads the empty
//! context and yields nothing, so the write is a no-op.
//!
//! One shape of right side now decides which stages may re-emit as written, as the right side of
//! `|=` already did (#8002): navigation steps and `select`s, then a bare `key`, `path`, `parent` or
//! `parent(n)`, or a collect or object of only those, with nothing after it. Every other right side
//! keeps its positioned reading, and so does every compound operator and `//=`.
//!
//! Every row was captured from yq v4.53.3 unless it says otherwise. `succinctly jq` is unchanged.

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

/// `parent(n)` is one read: the writes after it still line up with the filter as written.
#[test]
fn a_parent_n_read_keeps_the_writes_lined_up_8059() -> Result<()> {
    rows(
        "{\"a\":{\"b\":1}}",
        &["-o=json", "-I0"],
        &[
            (
                "with(.a.b; (. = (select(false) | parent(1))) | (. = (select(false) | key)))",
                "{\"a\":{\"b\":1}}",
            ),
            (
                "with(.a; .b = (.[] | select(false) | key))",
                "{\"a\":{\"b\":1}}",
            ),
        ],
    )
}

/// A write inside a nested update is a statement of the filter too. One that is another write's
/// right side is not, and keeps its positioned reading (succinctly's answer, as before #8059; yq
/// 4.53.3 writes an empty mapping of its own there).
#[test]
fn only_a_statement_of_the_update_is_decided_as_written_8059() -> Result<()> {
    rows(
        "{\"d\":{\"e\":{\"f\":5}}}",
        &["-o=json", "-I0"],
        &[
            (
                "with(.d; with(.e; . = (select(false) | key)))",
                "{\"d\":{\"e\":{\"f\":5}}}",
            ),
            (
                "with(.d; .e = (.f = (select(false) | key)))",
                "{\"d\":{\"e\":{\"e\":{\"f\":5},\"f\":\"d\"}}}",
            ),
        ],
    )
}

/// The `-i` route writes the file unchanged, and `--eval-all` agrees. A compound operator that
/// raises leaves the file alone.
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
