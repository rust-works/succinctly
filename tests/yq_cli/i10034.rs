//! #10034: `-o toml` writes a date of the document bare, so it stays a date. Answers were captured
//! from yq v4.53.3, except where it writes text TOML cannot read (`QUOTED_HERE`), which is quoted.

use anyhow::Result;

use crate::run_yq_stdin;

/// (input, filter, stdout).
const ROWS: &[(&str, &str, &str)] = &[
    (
        "a: 2020-01-02\nb: \"2020-01-02\"\n",
        ".",
        "a = 2020-01-02\nb = \"2020-01-02\"\n",
    ),
    ("a: '2020-01-02'\n", ".", "a = \"2020-01-02\"\n"),
    ("a: |-\n  2020-01-02\n", ".", "a = \"2020-01-02\"\n"),
    ("a: !!str 2020-01-02\n", ".", "a = \"2020-01-02\"\n"),
    ("a: ! \"2020-01-02\"\n", ".", "a = \"2020-01-02\"\n"),
    ("a: ! 2020-01-02\n", ".", "a = 2020-01-02\n"),
    ("a: !!timestamp \"2020-01-02\"\n", ".", "a = 2020-01-02\n"),
    (
        "a: 2001-12-15T02:59:43.1Z\n",
        ".",
        "a = 2001-12-15T02:59:43.1Z\n",
    ),
    (
        "a: 2001-12-14t21:59:43.10-05:00\n",
        ".",
        "a = 2001-12-14t21:59:43.10-05:00\n",
    ),
    ("a: 2001-12-14 21:59:43\n", ".", "a = 2001-12-14 21:59:43\n"),
    (
        "a: 2001-12-14T21:59:43\n",
        ".",
        "a = \"2001-12-14T21:59:43\"\n",
    ),
    ("a: 2020-02-30\n", ".", "a = \"2020-02-30\"\n"),
    ("a: 12:30:00\n", ".", "a = \"12:30:00\"\n"),
    (
        "a: [2020-01-02, \"2020-01-02\", {b: 2020-01-03}]\n",
        ".",
        "a = [2020-01-02, \"2020-01-02\", { b = 2020-01-03 }]\n",
    ),
    (
        "t:\n  d: 2020-01-02\nu:\n  - d: 2020-01-02\n",
        ".",
        "[t]\nd = 2020-01-02\n\n[[u]]\nd = 2020-01-02\n",
    ),
    (
        "x: &x 2020-01-02\ny: *x\nz: [*x]\n",
        ".",
        "x = 2020-01-02\ny = 2020-01-02\nz = [2020-01-02]\n",
    ),
    (
        "x: &x \"2020-01-02\"\ny: *x\n",
        ".",
        "x = \"2020-01-02\"\ny = \"2020-01-02\"\n",
    ),
    (
        "# c\na: 2020-01-02 # l\nb: [2020-01-02] # m\n",
        ".",
        "a = 2020-01-02  # l\nb = [2020-01-02]  # m\n",
    ),
    ("a: {b: 2020-01-02}\n", ".a", "b = 2020-01-02\n"),
    ("a: 2020-01-02\n", "select(.a)", "a = 2020-01-02\n"),
    (
        "a: [1, 2020-01-02]\nb: 1\nc: {d: 1, e: 2020-01-03}\n",
        ".",
        "a = [1, 2020-01-02]\nb = 1\n\n[c]\nd = 1\ne = 2020-01-03\n",
    ),
    // The merged string is quoted in its source, so it stays a string.
    (
        "x: &x {a: \"2021-01-01\"}\ny: {a: 2020-01-02, <<: *x}\n",
        ".",
        "[x]\na = \"2021-01-01\"\n\n[y]\na = \"2021-01-01\"\n",
    ),
    (
        "z: 2020-01-02 # l\nx: &x {a: \"2021-01-01\"}\ny: {a: 2020-01-02, <<: *x}\n",
        ".",
        "z = 2020-01-02  # l\n\n[x]\na = \"2021-01-01\"\n\n[y]\na = \"2021-01-01\"\n",
    ),
];

/// Spellings yq writes bare that are not TOML.
const QUOTED_HERE: &[&str] = &[
    "2020-1-2",
    "2001-12-15T2:59:43Z",
    "2001-12-14T21:59:43,5Z",
    "2001-12-14T21:59:43+24:60",
];

#[test]
fn a_date_of_the_document_is_written_bare() -> Result<()> {
    for &(input, filter, expected) in ROWS {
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
fn a_spelling_toml_cannot_read_stays_quoted() -> Result<()> {
    for &text in QUOTED_HERE {
        let (stdout, status) = run_yq_stdin(".", &format!("a: {text}\n"), &["-o", "toml"])?;
        assert_eq!((stdout, status), (format!("a = \"{text}\"\n"), 0));
    }
    Ok(())
}

#[test]
fn a_toml_date_time_read_and_written_keeps_its_type() -> Result<()> {
    let input = "t = 1979-05-27T07:32:00Z\ns = \"1979-05-27\"\n";
    let (stdout, status) = run_yq_stdin(".", input, &["-p", "toml", "-o", "toml"])?;
    assert_eq!((stdout.as_str(), status), (input, 0));
    Ok(())
}
