//! #10052: `-o toml` writes an infinity or a NaN of the document bare, so it stays a float, and a string
//! quoted. `TOML_ROWS` and `YAML_ROWS` were captured from yq v4.53.3; `NOT_AS_YQ` is where yq writes text
//! that is not TOML, or where this does not prove that the text is the document's.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_file, run_yq_stdin};

const FILE: &str = "a = inf\nb = -inf\nc = nan\nd = +inf\ns = \"inf\"\nl = [inf, \"nan\", nan]\n\n\
     [t]\nk = -inf\n\n[[u]]\nk = nan\n";
const TABLES: &str = "\n[t]\nk = -inf\n\n[[u]]\nk = nan\n";

/// (input, filter, stdout).
type Row = (&'static str, &'static str, &'static str);

/// Filters over `FILE`: the attributes yq prints ahead of `TABLES`.
const TOML_ROWS: &[(&str, &str)] = &[
    (
        ".",
        "a = inf\nb = -inf\nc = nan\nd = +inf\ns = \"inf\"\nl = [inf, \"nan\", nan]\n",
    ),
    (
        ".z = 1",
        "a = inf\nb = -inf\nc = nan\nd = +inf\ns = \"inf\"\nl = [inf, \"nan\", nan]\nz = 1\n",
    ),
    (
        ".b = 2",
        "a = inf\nb = 2\nc = nan\nd = +inf\ns = \"inf\"\nl = [inf, \"nan\", nan]\n",
    ),
    (
        ".b = \"inf\"",
        "a = inf\nb = \"inf\"\nc = nan\nd = +inf\ns = \"inf\"\nl = [inf, \"nan\", nan]\n",
    ),
    (
        "del(.a)",
        "b = -inf\nc = nan\nd = +inf\ns = \"inf\"\nl = [inf, \"nan\", nan]\n",
    ),
    (
        ".l[0] = 1",
        "a = inf\nb = -inf\nc = nan\nd = +inf\ns = \"inf\"\nl = [1, \"nan\", nan]\n",
    ),
];

const YAML_ROWS: &[Row] = &[
    (
        "a: &x !!float inf\nb: *x\nc: !!float \"nan\"\nd: !!str inf\ne: inf\n",
        ".",
        "a = inf\nb = inf\nc = nan\nd = \"inf\"\ne = \"inf\"\n",
    ),
    (
        "f: !<tag:yaml.org,2002:float> -inf\ng: !!float -nan # c\n",
        ".",
        "f = -inf\ng = -nan  # c\n",
    ),
    ("a: {k: !!float inf}\n", ".a", "k = inf\n"),
    // A result that is one scalar is its text, not a TOML document.
    ("a: .inf\n", ".a", ".inf\n"),
    ("a: \".inf\"\n", ".", "a = \".inf\"\n"),
];

const NOT_AS_YQ: &[Row] = &[
    // yq writes these bare.
    ("a: !!float Inf\n", ".", "a = \"Inf\"\n"),
    ("a: !!float infinity\n", ".", "a = \"infinity\"\n"),
    ("a: !!float NaN\n", ".", "a = \"NaN\"\n"),
    // yq writes YAML's spelling.
    (
        "a: .inf\nb: -.INF\nc: +.Inf\nd: .NaN\ne: [.inf, \".inf\"]\n",
        ".",
        "a = inf\nb = -inf\nc = inf\nd = nan\ne = [inf, \".inf\"]\n",
    ),
    // yq writes `+Inf` and `-Inf`.
    ("a: 1\n", ".a = 1 / 0", "a = inf\n"),
    ("a: 1\n", ".a = -1 / 0", "a = -inf\n"),
    // yq writes `inf`.
    ("a: !t inf\n", ".", "a = \"inf\"\n"),
    ("a: !!float inf\n", ".z = .a", "a = inf\nz = \"inf\"\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    for &(input, filter, expected) in rows {
        let (stdout, status) = run_yq_stdin(filter, input, &["-o", "toml"])?;
        assert_eq!(
            (stdout.as_str(), status),
            (expected, 0),
            "{input:?} {filter}"
        );
    }
    Ok(())
}

#[test]
fn a_toml_infinity_or_nan_is_written_as_it_was_read() -> Result<()> {
    for &(filter, attributes) in TOML_ROWS {
        let (stdout, status) = run_yq_stdin(filter, FILE, &["-p", "toml", "-o", "toml"])?;
        assert_eq!(
            (stdout, status),
            (format!("{attributes}{TABLES}"), 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn an_in_place_write_leaves_a_toml_infinity_alone() -> Result<()> {
    let dir = TempDir::new()?;
    let path = dir.path().join("f.toml");
    std::fs::write(&path, "a = inf\nb = 1\n")?;
    let (_, status) = run_yq_file(".b = 2", &path.to_string_lossy(), &["-i"])?;
    assert_eq!(status, 0);
    assert_eq!(std::fs::read_to_string(&path)?, "a = inf\nb = 2\n");
    Ok(())
}

#[test]
fn a_float_tagged_infinity_or_nan_of_a_yaml_document_is_written_bare() -> Result<()> {
    check(YAML_ROWS)
}

#[test]
fn what_toml_cannot_read_is_not_written() -> Result<()> {
    check(NOT_AS_YQ)
}
