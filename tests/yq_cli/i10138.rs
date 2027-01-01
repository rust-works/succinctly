//! #10138: `.x = load("f.yaml").y` keeps what the loaded file says about the node it reads: comments,
//! quotes, flow style, tags and plain dates, which were dropped although `.x = load("f.yaml")` kept
//! them. Every row of [`ROWS`] is a live yq v4.53.3 capture.

use anyhow::Result;
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// (filter, the loaded `f.yaml`, the input or `None` for `-n`, yq's stdout).
type Row = (
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static str,
);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (".x = load(\"f.yaml\").y", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", Some("x: old\n"), "x:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n"),
    (".x = load(\"f.yaml\").y", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", Some("z: 1\n"), "z: 1\nx:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n"),
    (".x = load(\"f.yaml\").y", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", None, "x:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n"),
    (".x = (load(\"f.yaml\") | .y)", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", Some("x: old # k\nz: 1\n"), "x:\n  d: 2001-12-14 # when\n  q: \"quoted\"\nz: 1 # k\n"),
    (".m.x = load(\"f.yaml\").y", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", Some("m:\n  x: old # k\nz: 1\n"), "m:\n  x:\n    d: 2001-12-14 # when\n    q: \"quoted\"\nz: 1 # k\n"),
    (".x = load(\"f.yaml\").y", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", Some("x: {} # k\nz: 1\n"), "x:\n  d: 2001-12-14 # when\n  q: \"quoted\"\nz: 1 # k\n"),
    (".x = load(\"f.yaml\").y", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", Some("a: 1\n# above\nx: old # k\n# below\n\nz: 1 # z\n"), "a: 1\n# above\nx:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n# below\n\nz: 1 # z\n"),
    (".x = load(\"f.yaml\").y", "y: {a: [1, 'b'], c: 2} # f\n", Some("a: 1\n# above\nx: old # k\n# below\n\nz: 1 # z\n"), "a: 1\n# above\nx: {a: [1, 'b'], c: 2} # f\n# below\n\nz: 1 # z\n"),
    (".x = load(\"f.yaml\").y", "y: {a: [1, 'b'], c: 2}\n", Some("a: 1\n# above\nx: old # k\n# below\n\nz: 1 # z\n"), "a: 1\n# above\nx: {a: [1, 'b'], c: 2} # k\n# below\n\nz: 1 # z\n"),
    (".x = load(\"f.yaml\").y", "y: \"s\" # c\n", Some("a: 1\n# above\nx: old # k\n# below\n\nz: 1 # z\n"), "a: 1\n# above\nx: \"s\" # c\n# below\n\nz: 1 # z\n"),
    (".x = load(\"f.yaml\").y", "# head\ny:\n  # in\n  a: 1 # c\n  # out\n# foot y\n\nz: 1\n", Some("x: old # k\nz: 1\n"), "x:\n  # in\n  a: 1 # c\n  # out\nz: 1 # k\n"),
    (".x = load(\"f.yaml\").y", "y: 'q'\n# foot y\n\nz: 1\n", Some("x: old # k\nz: 1\n"), "x: 'q' # k\nz: 1\n"),
    (".x = load(\"f.yaml\").y[-1]", "y: [1, 'b']\n", Some("x: old # k\nz: 1\n"), "x: 'b' # k\nz: 1\n"),
    (".x = load(\"f.yaml\").y[0].a", "y:\n  - a: 'b' # c\n", Some("x: old # k\nz: 1\n"), "x: 'b' # c\nz: 1\n"),
    (".x = load(\"f.yaml\")[\"y\"]", "y: 'yes'\n", Some("x: old # k\nz: 1\n"), "x: 'yes' # k\nz: 1\n"),
    (".x = load(\"f.yaml\").y", "y: >-\n  a\n  b\n", Some("x: old # k\nz: 1\n"), "x: >- # k\n  a b\nz: 1\n"),
    (".x = load(\"f.yaml\").y", "y: !t 'b'\n", Some("x: old # k\nz: 1\n"), "x: !t 'b' # k\nz: 1\n"),
    (".x = load(\"f.yaml\").y", "y: !!str 1\n", Some("x: old # k\nz: 1\n"), "x: !!str 1 # k\nz: 1\n"),
    (".x = load(\"f.yaml\").y", "y: &n 'b' # c\n", Some("x: old # k\nz: 1\n"), "x: 'b' # c\nz: 1\n"),
    (".x = load(\"f.yaml\").y", "y:\n  p: &a 1 # c\n  q: *a\n", Some("x: old # k\nz: 1\n"), "x:\n  p: &a 1 # c\n  q: *a\nz: 1 # k\n"),
    (".x = load(\"f.yaml\").y.a", "m: &n\n  a: 'b' # c\ny: *n\n", Some("x: old # k\nz: 1\n"), "x: 'b' # c\nz: 1\n"),
    (".x = load(\"f.yaml\").y.a", "m: &n\n  a: 'b' # c\ny:\n  <<: *n\n  d: 1\n", Some("x: old # k\nz: 1\n"), "x: 'b' # c\nz: 1\n"),
    (".x = load(\"f.yaml\").y", "y: 2001-12-14\n", Some("x: 'old' # k\n"), "x: 2001-12-14 # k\n"),
    (".x = load(\"f.yaml\").y", "y: 2001-12-14 # when\n", Some("x: |\n  old\nz: 1\n"), "x: 2001-12-14 # when\nz: 1\n"),
    (".x = load(\"f.yaml\").y", "y: foo\n", Some("x: \"old\"\n"), "x: \"foo\"\n"),
    (".x = load(\"f.yaml\").y", "y: '1'\n", Some("x: \"old\"\n"), "x: \"1\"\n"),
    (".x = load(\"f.yaml\").none", "y: 1\n", Some("x: old # k\nz: 1\n"), "x: old # k\nz: 1\n"),
    (".x = load(\"f.yaml\").none", "y: 1\n", Some("z: 1\n"), "z: 1\nx: null\n"),
    (".c = load(\"f.yaml\").y", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", Some("a: &a\n  x: 1\nb: *a\nc: 3\n"), "a: &a\n  x: 1\nb: *a\nc:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n"),
    (".x = load(\"f.yaml\").y", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", Some("x: 1\n---\n# second\nx: 2\n"), "x:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n---\n# second\nx:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n"),
    (".a = load(\"f.yaml\").p | .b = load(\"f.yaml\").q", "p:\n  k: 'v' # c\nq: \"w\" # d\n", Some("# t\na: 1 # one\nb: 2 # two\nz: 3\n"), "# t\na:\n  k: 'v' # c\nb: \"w\" # d\nz: 3 # one\n"),
    (".x = load(\"f.yaml\").y | .w = load(\"f.yaml\")", "y: 'v' # c\n", Some("x: old\n"), "x: 'v' # c\nw:\n  y: 'v' # c\n"),
    (".z = .w | .x = load(\"f.yaml\").y", "y: v\n", Some("x: old\nw: 'v' # w\n"), "x: v\nw: 'v' # w\nz: 'v' # w\n"),
    (".x = load(\"f.yaml\").y", "y: !!map {a: 1}\n", Some("x: {b: 1}\n"), "x: {a: 1}\n"),
    (".x = load(\"f.yaml\").y", "y: !!seq [1]\n", Some("x: [2]\n"), "x: [1]\n"),
    (".x = load(\"f.yaml\").y", "y: !!str 'a'\n", Some("x: 'o'\n"), "x: 'a'\n"),
    (".x = load(\"f.yaml\").y", "y: !!map {a: 1}\n", Some("x: {}\n"), "x: !!map {a: 1}\n"),
    (".x = load(\"f.yaml\").y", "y: !t {a: 1}\n", Some("x: {b: 1}\n"), "x: !t {a: 1}\n"),
    (".x = load(\"f.yaml\").y", "y: !t 'a'\n", Some("x: 'o'\n"), "x: !t 'a'\n"),
];

fn check((filter, loaded, input, expected): Row) -> Result<()> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("f.yaml"), loaded)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    command
        .arg("yq")
        .current_dir(dir.path())
        .stdin(Stdio::null());
    if let Some(input) = input {
        std::fs::write(dir.path().join("in.yaml"), input)?;
        command.args([filter, "in.yaml"]);
    } else {
        command.args(["-n", filter]);
    }
    let output = command.output()?;
    assert_eq!(
        String::from_utf8(output.stdout)?,
        expected,
        "{filter} over {loaded:?} and {input:?}"
    );
    Ok(())
}

#[test]
fn a_node_of_a_loaded_file_keeps_its_presentation_where_it_is_written_10138() -> Result<()> {
    ROWS.iter().try_for_each(|row| check(*row))
}

/// yq writes `p: *a` here, with no `&a` in its output, and then cannot read that back. The alias is
/// written as its value (ADR-0018), and the rest of the node as yq writes it.
#[test]
fn an_alias_whose_anchor_is_not_loaded_is_written_as_its_value_10138() -> Result<()> {
    check((
        ".x = load(\"f.yaml\").y",
        "b: &a 1\ny:\n  p: *a # c\n  q: 'x'\n",
        Some("x: old\n"),
        "x:\n  p: 1 # c\n  q: 'x'\n",
    ))
}
