//! #8273: the `load` replay of #5439 kept an alias of the loaded file in its tree after a later write
//! replaced the value it named, so `load("f.yaml") | .c = 2` over `b: &a 1` / `c: *a` printed
//! `c: *a`, which reads back as `c: 1`. A write or a merge into what `load` read is no longer replayed
//! where the tree holds an alias (the result prints in block style, without the file's anchors), and
//! an alias of a replayed tree that would read back as another value is dropped, so the node prints
//! as its value. Every row's printed YAML is read back here and compared with the `-o json` value of
//! the same run. The yq rows were captured from yq v4.53.3; where yq keeps an alias the evaluator's
//! value does not follow (a loaded document here is an owned copy, so a write through an alias does
//! not reach its anchor), the value printed here is the evaluator's.

use anyhow::Result;
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// The files every row can read.
const FILES: &[(&str, &str)] = &[
    ("f.yaml", "b: &a 1\nc: *a\n"),
    ("g.yaml", "b: &x {d: 1}\nc: *x\n"),
    ("k.yaml", "a: &v v\n*v : 2\n"),
    ("s.yaml", "- &i 1\n- *i\n"),
    ("z.yaml", "z: &a 1\na: *a\n"),
    // An input whose `&a` the loaded file's `&a` shadows for `q`.
    ("in.yaml", "p: &a 9\nx: 0\nq: *a\n"),
    ("in2.yaml", "x: 1 # one\n"),
];

/// (flags, filter, input file or `-n`, stdout here, yq's stdout where it is the same).
#[rustfmt::skip]
const SAME: &[(&[&str], &str, Option<&str>, &str)] = &[
    // Nothing written into the loaded document: its anchors and aliases stay.
    (&[], "load(\"f.yaml\")", None, "b: &a 1\nc: *a\n"),
    (&[], "load(\"k.yaml\")", None, "a: &v v\n*v : 2\n"),
    (&[], "load(\"s.yaml\")", None, "- &i 1\n- *i\n"),
    (&[], "load(\"z.yaml\")", None, "z: &a 1\na: *a\n"),
    // A merge whose right side is the loaded document places it whole.
    (&[], ". * load(\"f.yaml\")", Some("in2.yaml"), "x: 1 # one\nb: &a 1\nc: *a\n"),
    (&[], ". * load(\"f.yaml\")", Some("in.yaml"), "p: &a 9\nx: 0\nq: *a\nb: &a 1\nc: *a\n"),
    (&[], ".x = load(\"f.yaml\") | .x", Some("in.yaml"), "b: &a 1\nc: *a\n"),
    (&["-o", "json", "-I0"], "load(\"f.yaml\") | .c = 2", None, "{\"b\":1,\"c\":2}\n"),
];

/// (flags, filter, input file or `-n`, stdout here, yq's stdout).
#[rustfmt::skip]
const DIFFERENT: &[(&[&str], &str, Option<&str>, &str, &str)] = &[
    // The issue's rows: a write or a merge into the loaded document that holds an alias.
    (&[], "load(\"f.yaml\") | .c = 2", None, "b: 1\nc: 2\n", "b: &a 1\nc: 2\n"),
    (&[], "load(\"f.yaml\") | .c |= 3", None, "b: 1\nc: 3\n", "b: &a 1\nc: 3\n"),
    (&[], "load(\"f.yaml\") * {\"c\": 2}", None, "b: 1\nc: 2\n", "b: &a 1\nc: 2\n"),
    (&[], "load(\"g.yaml\") | .c.d = 2", None, "b:\n  d: 1\nc:\n  d: 2\n", "b: &x {d: 2}\nc: *x\n"),
    (&[], "load(\"f.yaml\") | .b = 2", None, "b: 2\nc: 1\n", "b: &a 2\nc: *a\n"),
    (&[], "load(\"f.yaml\") | (.b | key) = \"x\"", None, "x: 1\nc: 1\n", "x: &a 1\nc: *a\n"),
    // An alias used as a key, and an alias in a sequence.
    (&[], "load(\"k.yaml\") | .n = 1", None, "a: v\nv: 2\nn: 1\n", "a: &v v\n*v : 2\nn: 1\n"),
    (&[], "load(\"s.yaml\") | .[0] = 5", None, "- 5\n- 1\n", "- &i 5\n- *i\n"),
    // A write after the load placed it.
    (&[], ".x = load(\"f.yaml\") | .x.c = 2", Some("in.yaml"), "p: &a 9\nx:\n  b: 1\n  c: 2\nq: *a\n", "p: &a 9\nx:\n  b: &a 1\n  c: 2\nq: *a\n"),
    // The loaded `&a` shadows the input's for `q`, whose alias is dropped: yq's `q: *a` reads
    // back as 1.
    (&[], ".x = load(\"f.yaml\")", Some("in.yaml"), "p: &a 9\nx:\n  b: &a 1\n  c: *a\nq: 9\n", "p: &a 9\nx:\n  b: &a 1\n  c: *a\nq: *a\n"),
];

fn run(dir: &TempDir, args: &[&str], filter: &str, input: Option<&str>) -> Result<String> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    command
        .arg("yq")
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::null());
    if input.is_none() {
        command.arg("-n");
    }
    command.arg(filter);
    command.args(input);
    let output = command.output()?;
    assert!(output.status.success(), "{args:?} {filter}: {output:?}");
    Ok(String::from_utf8(output.stdout)?)
}

/// The value `yaml` reads back as, as one-line JSON.
fn read_back(dir: &TempDir, yaml: &str) -> Result<String> {
    std::fs::write(dir.path().join("printed.yaml"), yaml)?;
    run(dir, &["-o", "json", "-I0"], ".", Some("printed.yaml"))
}

fn files() -> Result<TempDir> {
    let dir = TempDir::new()?;
    for (name, text) in FILES {
        std::fs::write(dir.path().join(name), text)?;
    }
    Ok(dir)
}

/// The printed YAML reads back as the value the same filter answers with `-o json`.
fn assert_reads_back(
    dir: &TempDir,
    filter: &str,
    input: Option<&str>,
    printed: &str,
) -> Result<()> {
    let value = run(dir, &["-o", "json", "-I0"], filter, input)?;
    assert_eq!(
        read_back(dir, printed)?,
        value,
        "{filter} over {input:?}: {printed:?}"
    );
    Ok(())
}

#[test]
fn load_keeps_aliases_nothing_writes_into_8273() -> Result<()> {
    let dir = files()?;
    for (args, filter, input, want) in SAME {
        let got = run(&dir, args, filter, *input)?;
        assert_eq!(got, *want, "{args:?} {filter} over {input:?}");
        if args.is_empty() {
            assert_reads_back(&dir, filter, *input, &got)?;
        }
    }
    Ok(())
}

#[test]
fn load_write_prints_no_stale_alias_8273() -> Result<()> {
    let dir = files()?;
    for (args, filter, input, want, yq) in DIFFERENT {
        assert_ne!(want, yq, "{filter}: a row that matches yq belongs in SAME");
        let got = run(&dir, args, filter, *input)?;
        assert_eq!(got, *want, "{args:?} {filter} over {input:?}");
        assert_reads_back(&dir, filter, *input, &got)?;
    }
    Ok(())
}

/// `-i` writes the same bytes stdout shows.
#[test]
fn load_write_in_place_prints_no_stale_alias_8273() -> Result<()> {
    let dir = files()?;
    run(
        &dir,
        &["-i"],
        ".x = load(\"f.yaml\") | .x.c = 2",
        Some("in.yaml"),
    )?;
    let written = std::fs::read_to_string(dir.path().join("in.yaml"))?;
    assert_eq!(written, "p: &a 9\nx:\n  b: 1\n  c: 2\nq: *a\n");
    assert_eq!(
        read_back(&dir, &written)?,
        "{\"p\":9,\"x\":{\"b\":1,\"c\":2},\"q\":9}\n"
    );
    Ok(())
}

/// `-S` writes `a` before `z`, where `*a` would come before its anchor: the alias is dropped.
#[test]
fn load_sorted_keys_drop_a_forward_alias_8273() -> Result<()> {
    let dir = files()?;
    let got = run(&dir, &["-S"], "load(\"z.yaml\")", None)?;
    assert_eq!(got, "a: 1\nz: &a 1\n");
    assert_eq!(read_back(&dir, &got)?, "{\"a\":1,\"z\":1}\n");
    Ok(())
}
