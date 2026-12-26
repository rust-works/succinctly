//! #8132: an `--eval-all` key rename over a source with value aliases (scalar, collection, or
//! null) is answered a document at a time, keeping the aliases, comments and quoting; key aliases,
//! anchored keys and merge keys keep the owned-value route. Kept rows are captured from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::{Builder, NamedTempFile};

use crate::{run_yq_files, run_yq_stdin_with_stderr};

/// `(filter, input, stdout)`: yq exits 0 with this output.
const KEPT: &[(&str, &str, &str)] = &[
    (
        "(.m[\"0x1\"] | key) = \"q\"",
        "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n",
        "m:\n  \"q\": five # f\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n",
    ),
    (
        "(.m.k | key) = \"q\"",
        "s: &x a\nl:\n  - - *x # d\nm:\n  k: 2 # c\n---\nm:\n  k: &y 3\n  j: *y\n",
        "s: &x a\nl:\n  - - *x # d\nm:\n  q: 2 # c\n---\nm:\n  q: &y 3\n  j: *y\n",
    ),
    (
        "(.m.k | key) = \"q\"",
        "m:\n  k: 1 # c\ns: &x {a: 1}\nr: *x\n",
        "m:\n  q: 1 # c\ns: &x {a: 1}\nr: *x\n",
    ),
    (
        "(.m.k | key) = \"q\"",
        "m:\n  k: 1 # c\ns: &x [1]\nr: *x\n",
        "m:\n  q: 1 # c\ns: &x [1]\nr: *x\n",
    ),
    (
        "(.m.k | key) = \"q\"",
        "m:\n  k: 1 # c\ns: &x ~\nr: *x\n",
        "m:\n  q: 1 # c\ns: &x ~\nr: *x\n",
    ),
];

/// An aliased, anchored or merge key: these keep the owned-value route, which drops the comments
/// (yq keeps them).
const DECLINED: &[&str] = &[
    "m:\n  &n k: 1 # c\nr: *n\n",
    "n: &n foo\nm:\n  *n : 1\n  k: 2 # c\n",
    "b: &b {x: 1}\nm:\n  <<: *b\n  k: 2 # c\n",
];

#[test]
fn eval_all_key_rename_keeps_scalar_aliases_8132() -> Result<()> {
    for &(filter, input, want) in KEPT {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["ea"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn eval_all_key_rename_keeps_the_list_route_for_other_aliases_8132() -> Result<()> {
    for &input in DECLINED {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr("(.m.k | key) = \"q\"", input, &["ea"])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "over {input:?}");
        assert!(
            stdout.contains("q: ") && !stdout.contains('#'),
            "{stdout:?} over {input:?}"
        );
    }
    Ok(())
}

/// Each file is checked on its own; a `*` in a JSON string is not an alias.
#[test]
fn eval_all_key_rename_over_alias_files_8132() -> Result<()> {
    let filter = "(.m.k | key) = \"q\"";
    let mut first = NamedTempFile::new()?;
    writeln!(first, "m:\n  k: 1 # c")?;
    let mut second = NamedTempFile::new()?;
    writeln!(second, "s: &x \"v\" # s\nm:\n  k: *x # d")?;
    let (stdout, stderr, code) = run_yq_files(filter, &[first.path(), second.path()], &["ea"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "m:\n  q: 1 # c\n---\ns: &x \"v\" # s\nm:\n  q: *x # d\n",
            "",
            0
        )
    );
    let mut json = Builder::new().suffix(".json").tempfile()?;
    writeln!(json, "{{\"m\":{{\"k\":\"*\"}}}}")?;
    let (stdout, _, code) = run_yq_files(filter, &[first.path(), json.path()], &["ea"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("m:\n  q: 1 # c\n---\n{\"m\": {\"q\": \"*\"}}\n", 0)
    );
    Ok(())
}
