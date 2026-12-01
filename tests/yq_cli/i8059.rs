//! #8059: inside an update, a plain `=` right side whose path-context read follows a stage that
//! matched nothing.
//!
//! An update positions its filter at the target, rewriting `key` into the target's key as a
//! literal. On the right side of `=` (and `+=`, `//=`), #8002's empty-stage rule then took that
//! literal for one that re-emits, so `with(.a; . = (select(false) | key))` wrote `"a"`. In yq the
//! `key` reads the empty context and yields nothing, so the write is a no-op. The right side of a
//! write now decides which stages may re-emit as written, as the right side of `|=` already did
//! (#8002). A real literal still re-emits.
//!
//! Every row was captured from yq v4.53.3. `succinctly jq` is unchanged.

use anyhow::Result;

use std::io::Write;

use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin};

fn rows(input: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, format!("{expected}\n"), "{filter}");
    }
    Ok(())
}

/// The issue's rows: a positioned `key` after an empty stage writes nothing.
#[test]
fn a_positioned_key_after_an_empty_stage_writes_nothing_8059() -> Result<()> {
    rows(
        "{\"a\":1}",
        &["-o=json", "-I0"],
        &[
            ("with(.a; . = (select(false) | key))", "{\"a\":1}"),
            (".a |= (. = (select(false) | key))", "{\"a\":1}"),
            ("with(.a; . = (select(false) | key | .))", "{\"a\":1}"),
            ("with(.a; . += (select(false) | key))", "{\"a\":1}"),
            (".a |= (select(false) | key)", "{\"a\":1}"),
            ("with(.a; . = (select(. == 99) | key))", "{\"a\":1}"),
            ("with(.a; . = (select(false) | {\"k\": key}))", "{\"a\":1}"),
        ],
    )
}

/// A real literal after the empty stage still re-emits, and so does one after the `key`.
#[test]
fn a_literal_still_re_emits_8059() -> Result<()> {
    rows(
        "{\"a\":1}",
        &["-o=json", "-I0"],
        &[
            (".a = (select(false) | \"k\")", "{\"a\":\"k\"}"),
            ("with(.a; . = (select(false) | \"k\"))", "{\"a\":\"k\"}"),
            ("with(.a; . = (select(false) | key | \"x\"))", "{\"a\":\"x\"}"),
            ("with(.a; . = (select(false) | (key, 3)))", "{\"a\":3}"),
            ("with(.a; . = (select(false) | [key]))", "{\"a\":[]}"),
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
            ("with(.a.b; . = (select(false) | parent(1)))", "{\"a\":{\"b\":1}}"),
            ("with(.a.b; . = (select(false) | parent(1) | \"x\"))", "{\"a\":{\"b\":\"x\"}}"),
            ("with(.a; .b |= (. = (select(false) | parent(1))))", "{\"a\":{\"b\":1}}"),
            (
                "with(.a; .b |= (. = (select(false) | parent(1) | \"x\")))",
                "{\"a\":{\"b\":\"x\"}}",
            ),
            (
                "with(.a.b; (. = (select(false) | parent(1))) | (. = (select(false) | key)))",
                "{\"a\":{\"b\":1}}",
            ),
            (
                "with(.a.b; (. = (select(false) | parent(1) | \"x\")) | (. = (select(false) | key)))",
                "{\"a\":{\"b\":\"x\"}}",
            ),
        ],
    )
}

/// An `error` after the empty stage still raises, as it did before #8059.
#[test]
fn an_error_after_an_empty_stage_still_raises_8059() -> Result<()> {
    for filter in [
        "with(.a; . = (select(false) | error(key)))",
        "with(.a; . = (select(false) | key | error(.)))",
        "with(.a; . = (select(false) | {\"k\": error(key)}))",
    ] {
        let (stdout, code) = run_yq_stdin(filter, "{\"a\":1}", &["-o=json", "-I0"])?;
        assert_eq!(code, 1, "{filter}");
        assert_eq!(stdout, "", "{filter}");
    }
    Ok(())
}

/// The `-i` route writes the file unchanged, and `--eval-all` agrees.
#[test]
fn in_place_and_eval_all_8059() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    writeln!(file, "a: 1")?;
    let filter = "with(.a; . = (select(false) | key))";
    let (_, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
    assert_eq!(code, 0, "{stderr}");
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
        let (stdout, code) = run_jq_stdin(filter, "{\"a\":1}", &["-c"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, format!("{expected}\n"), "{filter}");
    }
    Ok(())
}
