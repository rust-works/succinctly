//! #8273: the `load` replay of #5439 kept the aliases of the loaded file in its tree after a later write
//! replaced the node one stood on, so `load("f.yaml") | .c = 2` over `b: &a 1` / `c: *a` printed `c: *a`,
//! which reads back as `c: 1`. The anchor soundness pass (#763), which ran only for an input document with
//! aliases of its own, now also runs over a replayed tree that holds an alias, and judges each alias by its
//! own node: one whose node no longer holds what it read as when the file was read is dropped, so the node
//! prints as its value, and so is one that `-S` would write before its anchor. An alias whose node still
//! holds that value is kept, as main and yq print it. The yq rows were captured from yq v4.53.3.

use anyhow::Result;
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// The files every row can read.
const FILES: &[(&str, &str)] = &[
    ("f.yaml", "b: &a 1\nc: *a\n"),
    ("t.yaml", "b: &a x\nc: *a\nd: *a\n"),
    ("m.yaml", "b: &a 1\nc: *a\nd: *a\ne: &a 2\nf: *a\n"),
    ("g.yaml", "b: &x {d: 1}\nc: *x\n"),
    ("k.yaml", "a: &v v\n*v : 2\n"),
    ("s.yaml", "- &i 1\n- *i\n"),
    ("z.yaml", "z: &a 1\na: *a\n"),
    // An input whose `&a` the loaded file's `&a` shadows for `q`.
    ("in.yaml", "p: &a 9\nx: 0\nq: *a\n"),
    ("in2.yaml", "x: 1 # one\n"),
];

/// (flags, filter, input file or `-n`, stdout here and in yq). Each reads back as its `-o json` value.
#[rustfmt::skip]
const SAME: &[(&[&str], &str, Option<&str>, &str)] = &[
    // The issue's rows: a write or a merge that replaces the node an alias stood on.
    (&[], "load(\"f.yaml\") | .c = 2", None, "b: &a 1\nc: 2\n"),
    (&[], "load(\"f.yaml\") | .c |= 3", None, "b: &a 1\nc: 3\n"),
    (&["-o", "json", "-I0"], "load(\"f.yaml\") | .c = 2", None, "{\"b\":1,\"c\":2}\n"),
    // Aliases a write leaves as they were: on a key, and after a rename.
    (&[], "load(\"k.yaml\") | .n = 1", None, "a: &v v\n*v : 2\nn: 1\n"),
    (&[], "load(\"f.yaml\") | (.b | key) = \"x\"", None, "x: &a 1\nc: *a\n"),
    // Nothing written into the loaded document.
    (&[], "load(\"f.yaml\")", None, "b: &a 1\nc: *a\n"),
    (&[], "load(\"k.yaml\")", None, "a: &v v\n*v : 2\n"),
    (&[], "load(\"s.yaml\")", None, "- &i 1\n- *i\n"),
    (&[], "load(\"z.yaml\")", None, "z: &a 1\na: *a\n"),
    (&[], ". * load(\"f.yaml\")", Some("in2.yaml"), "x: 1 # one\nb: &a 1\nc: *a\n"),
    (&[], ". * load(\"f.yaml\")", Some("in.yaml"), "p: &a 9\nx: 0\nq: *a\nb: &a 1\nc: *a\n"),
    (&[], ".x = load(\"f.yaml\") | .x", Some("in.yaml"), "b: &a 1\nc: *a\n"),
];

/// (filter over `-n`, stdout here, in main and in yq). A loaded document is an owned copy, so a write
/// to an anchor does not reach its aliases here; the alias's own node still holds what it read as, and
/// it is kept as main and yq print it, though it reads back as the anchor's new value. yq's `+` on an
/// alias node leaves it as it was, and so does this one.
#[rustfmt::skip]
const ANCHOR_WRITTEN: &[(&str, &str)] = &[
    ("load(\"f.yaml\") | .b = 2", "b: &a 2\nc: *a\n"),
    ("load(\"s.yaml\") | .[0] = 5", "- &i 5\n- *i\n"),
    ("load(\"k.yaml\") | .a = \"w\"", "a: &v w\n*v : 2\n"),
    ("load(\"t.yaml\") | .c |= . + 0", "b: &a x\nc: *a\nd: *a\n"),
];

/// (filter over `-n`, stdout here and in main, yq's stdout). After an operator, or where an anchor
/// name is declared twice, the aliases of a loaded file print as main prints them: the alias of a
/// node a write changed is kept, and reads back as its anchor's value.
#[rustfmt::skip]
const AS_MAIN: &[(&str, &str, &str)] = &[
    ("load(\"f.yaml\") | .c = 2 | .z = 1 + 1", "b: &a 1\nc: *a\nz: 2\n", "b: &a 1\nc: 2\nz: 2\n"),
    ("load(\"f.yaml\") * {\"c\": 2}", "b: &a 1\nc: *a\n", "b: &a 1\nc: 2\n"),
    ("load(\"m.yaml\") | .c = 2", "b: &a 1\nc: *a\nd: *a\ne: &a 2\nf: *a\n", "b: &a 1\nc: 2\nd: *a\ne: &a 2\nf: *a\n"),
];

/// A row: (flags, filter, input file or `-n`, stdout here, yq's stdout).
type Row = (
    &'static [&'static str],
    &'static str,
    Option<&'static str>,
    &'static str,
    &'static str,
);

#[rustfmt::skip]
const DIFFERENT: &[Row] = &[
    // A write through an alias changes that node only here: its alias is dropped.
    (&[], "load(\"g.yaml\") | .c.d = 2", None, "b: &x {d: 1}\nc:\n  d: 2\n", "b: &x {d: 2}\nc: *x\n"),
    // The loaded `&a` shadows the input's for `q`, whose alias is dropped: yq's `q: *a` reads
    // back as 1.
    (&[], ".x = load(\"f.yaml\")", Some("in.yaml"), "p: &a 9\nx:\n  b: &a 1\n  c: *a\nq: 9\n", "p: &a 9\nx:\n  b: &a 1\n  c: *a\nq: *a\n"),
    (&[], ".x = load(\"f.yaml\") | .x.c = 2", Some("in.yaml"), "p: &a 9\nx:\n  b: &a 1\n  c: 2\nq: 9\n", "p: &a 9\nx:\n  b: &a 1\n  c: 2\nq: *a\n"),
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
fn load_prints_its_aliases_as_yq_does_8273() -> Result<()> {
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

#[test]
fn load_anchor_write_keeps_the_alias_as_main_does_8273() -> Result<()> {
    let dir = files()?;
    for (filter, want) in ANCHOR_WRITTEN {
        assert_eq!(run(&dir, &[], filter, None)?, *want, "{filter}");
    }
    Ok(())
}

#[test]
fn load_alias_after_an_operator_prints_as_main_does_8273() -> Result<()> {
    let dir = files()?;
    for (filter, want, yq) in AS_MAIN {
        assert_ne!(want, yq, "{filter}: a row that matches yq belongs in SAME");
        assert_eq!(run(&dir, &[], filter, None)?, *want, "{filter}");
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
    assert_eq!(written, "p: &a 9\nx:\n  b: &a 1\n  c: 2\nq: 9\n");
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
