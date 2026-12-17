//! #8273: anchor soundness for YAML documents replayed from `load(...)`.
//!
//! The `load` replay of #5439 kept the aliases of the loaded file in its tree after a later write
//! replaced the node one stood on, so `load("f.yaml") | .c = 2` over `b: &a 1` / `c: *a` printed
//! `c: *a`, which reads back as `c: 1`. The anchor soundness pass (#763), which originally ran
//! only for an input document with aliases of its own, now runs over every replayed tree that
//! holds an alias mark or merge record — including after arithmetic/merge operators (`+`, `*`,
//! `*=`, `+=`, `|=` with `+`) and over documents that declare an anchor name more than once — so
//! every alias whose value no longer matches its active preceding anchor is dropped and printed as
//! its value. The yq rows were captured from yq v4.53.3.

use anyhow::Result;
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// The files every row can read.
const FILES: &[(&str, &str)] = &[
    ("f.yaml", "b: &a 1\nc: *a\n"),
    ("t.yaml", "b: &a x\nc: *a\nd: *a\n"),
    ("m.yaml", "b: &a 1\nc: *a\nd: *a\ne: &a 2\nf: *a\n"),
    ("g.yaml", "b: &x {d: 1}\nc: *x\n"),
    ("f1.yaml", "a: &x {p: 1, q: 2}\nb: *x\n"),
    ("k.yaml", "a: &v v\n*v : 2\n"),
    ("s.yaml", "- &i 1\n- *i\n"),
    ("z.yaml", "z: &a 1\na: *a\n"),
    // An input whose `&a` the loaded file's `&a` shadows for `q`.
    ("in.yaml", "p: &a 9\nx: 0\nq: *a\n"),
    ("in2.yaml", "x: 1 # one\n"),
    ("multi.yaml", "x: 1\n---\ny: 2\n"),
];

/// (flags, filter, input file or `-n`, stdout here and in yq). Each reads back as its `-o json` value.
#[rustfmt::skip]
const SAME: &[(&[&str], &str, Option<&str>, &str)] = &[
    // The issue's rows: a write or a merge that replaces the node an alias stood on, plus writes to
    // an anchor or through an alias (#8281).
    (&[], "load(\"f.yaml\") | .c = 2", None, "b: &a 1\nc: 2\n"),
    (&[], "load(\"f.yaml\") | .c |= 3", None, "b: &a 1\nc: 3\n"),
    (&["-o", "json", "-I0"], "load(\"f.yaml\") | .c = 2", None, "{\"b\":1,\"c\":2}\n"),
    (&[], "load(\"f.yaml\") | .b = 2", None, "b: &a 2\nc: *a\n"),
    (&[], "load(\"s.yaml\") | .[0] = 5", None, "- &i 5\n- *i\n"),
    (&[], "load(\"g.yaml\") | .c.d = 2", None, "b: &x {d: 2}\nc: *x\n"),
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
    // Arithmetic/merge operators and redeclared anchor names: soundness still runs when the outer
    // document has no aliases.
    (&[], "load(\"f.yaml\") | .c = 2 | .z = 1 + 1", None, "b: &a 1\nc: 2\nz: 2\n"),
    (&[], "load(\"f.yaml\") * {\"c\": 2}", None, "b: &a 1\nc: 2\n"),
    (&[], "load(\"m.yaml\") | .c = 2", None, "b: &a 1\nc: 2\nd: *a\ne: &a 2\nf: *a\n"),
    (&["-o", "json", "-I0"], "load(\"f.yaml\") * {\"c\": 2}", None, "{\"b\":1,\"c\":2}\n"),
    (&["-o", "json", "-I0"], "load(\"m.yaml\") | .c = 2", None, "{\"b\":1,\"c\":2,\"d\":1,\"e\":2,\"f\":2}\n"),
    (&[], "load(\"f.yaml\") + {\"c\": 2}", None, "b: &a 1\nc: 2\n"),
    (&[], "load(\"f.yaml\") | . *= {\"c\": 2}", None, "b: &a 1\nc: 2\n"),
    (&[], "load(\"f.yaml\") | . += {\"c\": 2}", None, "b: &a 1\nc: 2\n"),
    (&[], "load(\"g.yaml\") * {\"c\": {\"d\": 2}}", None, "b: &x {d: 1}\nc:\n  d: 2\n"),
    (&[], "load(\"m.yaml\") | .f = 9", None, "b: &a 1\nc: *a\nd: *a\ne: &a 2\nf: 9\n"),
    (&[], "load(\"m.yaml\") | .b = 9", None, "b: &a 9\nc: *a\nd: *a\ne: &a 2\nf: *a\n"),
    (&[], "load(\"m.yaml\") | .e = 9", None, "b: &a 1\nc: *a\nd: *a\ne: &a 9\nf: *a\n"),
    (&[], "load(\"f.yaml\") * {\"c\": 2}", Some("in2.yaml"), "b: &a 1\nc: 2\n"),
    (&[], "load(\"f.yaml\") | .c = 2 | .z = 1 + 1", Some("in2.yaml"), "b: &a 1\nc: 2\nz: 2\n"),
    (&[], ". * load(\"f.yaml\") | .c = 2", Some("in2.yaml"), "x: 1 # one\nb: &a 1\nc: 2\n"),
    (&[], ". * load(\"f.yaml\") | .c = 2", Some("in.yaml"), "p: &a 9\nx: 0\nq: *a\nb: &a 1\nc: 2\n"),
    (&[], ". * load(\"f.yaml\") | .c = 2", Some("multi.yaml"), "x: 1\nb: &a 1\nc: 2\n---\ny: 2\nb: &a 1\nc: 2\n"),
    (&[], ". + (load(\"f.yaml\") * {\"c\": 2})", Some("multi.yaml"), "x: 1\nb: &a 1\nc: 2\n---\ny: 2\nb: &a 1\nc: 2\n"),
];

/// (filter over `-n`, stdout here, in main and in yq). Key aliases (`*v : 2`) do not follow writes
/// to their anchor's value here.
#[rustfmt::skip]
const ANCHOR_WRITTEN: &[(&str, &str)] = &[
    ("load(\"k.yaml\") | .a = \"w\"", "a: &v w\n*v : 2\n"),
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
    // The loaded `&a` shadows the input's for `q`, whose alias is dropped: yq's `q: *a` reads
    // back as 1.
    (&[], ".x = load(\"f.yaml\")", Some("in.yaml"), "p: &a 9\nx:\n  b: &a 1\n  c: *a\nq: 9\n", "p: &a 9\nx:\n  b: &a 1\n  c: *a\nq: *a\n"),
    (&[], ".x = load(\"f.yaml\") | .x.c = 2", Some("in.yaml"), "p: &a 9\nx:\n  b: &a 1\n  c: 2\nq: 9\n", "p: &a 9\nx:\n  b: &a 1\n  c: 2\nq: *a\n"),
    // Adding to the loaded document detaches alias identity, so `.b.q = 9` mutates only `b`; yq
    // still prints `b: *x` (which reads back with `q: 2`, silently discarding the write), while
    // succinctly drops the stale alias so the YAML reads back as its `-o json` value (ADR-0018).
    (&[], "(load(\"f1.yaml\") + {\"z\": 1}) | .b.q = 9", None, "a: &x {p: 1, q: 2}\nb:\n  p: 1\n  q: 9\nz: 1\n", "a: &x {p: 1, q: 2}\nb: *x\nz: 1\n"),
    // Redeclared anchor names with `pick`: yq emits an unanchored or mis-bound `*a` (ADR-0018).
    (&[], "load(\"m.yaml\") | pick([\"c\"])", None, "c: 1\n", "c: *a\n"),
    (&[], "load(\"m.yaml\") | pick([\"b\", \"f\"])", None, "b: &a 1\nf: 2\n", "b: &a 1\nf: *a\n"),
    // yq's `+` on an alias node leaves it as `"x"`, whereas succinctly evaluates `"x" + 0` to
    // `"x0"` and drops the stale `*a` so YAML matches `-o json` and plain file input.
    (&[], "load(\"t.yaml\") | .c |= . + 0", None, "b: &a x\nc: x0\nd: *a\n", "b: &a x\nc: *a\nd: *a\n"),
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

/// `env(NAME)` with anchors/aliases declines presentation replay (`env_document_pair`), so a write
/// after it prints plain, sound YAML that reads back as its `-o json` value.
#[test]
fn env_redeclared_anchor_write_prints_sound_yaml_8273() -> Result<()> {
    let dir = files()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    let output = command
        .args(["yq", "-n", "env(V_8273) | .c = 2"])
        .env("V_8273", "b: &a 1\nc: *a\nd: *a\ne: &a 2\nf: *a\n")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let got = String::from_utf8(output.stdout)?;
    assert_eq!(got, "b: 1\nc: 2\nd: 1\ne: 2\nf: 2\n");
    assert_eq!(
        read_back(&dir, &got)?,
        "{\"b\":1,\"c\":2,\"d\":1,\"e\":2,\"f\":2}\n"
    );
    Ok(())
}

/// `-i` writes the same bytes stdout shows, for both aliased and alias-free outer files.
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

    run(
        &dir,
        &["-i"],
        "load(\"f.yaml\") * {\"c\": 2}",
        Some("in2.yaml"),
    )?;
    let written2 = std::fs::read_to_string(dir.path().join("in2.yaml"))?;
    assert_eq!(written2, "b: &a 1\nc: 2\n");
    assert_eq!(read_back(&dir, &written2)?, "{\"b\":1,\"c\":2}\n");
    Ok(())
}
