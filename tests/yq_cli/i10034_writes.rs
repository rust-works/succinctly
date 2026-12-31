//! #10034: after a write, `-o toml` still writes a date the program did not touch bare, and a string
//! quoted. `ROWS` was captured from yq v4.53.3; it writes the dates of `QUOTED_HERE` bare.

use anyhow::Result;

use crate::run_yq_stdin;

const DATES: &str = "a: 2020-01-02\nb: \"2020-01-02\"\nc: 1\n";
const LIST: &str = "a: [2020-01-02, 2020-01-03, x]\nb: 2020-01-02\n";
const MAP: &str = "m: {d: 2020-01-02, e: 1}\n";
const NESTED: &str = "a: [\"2020-01-02\", 2020-01-02, {b: 2020-01-03}]\n\
     t:\n  d: 2020-01-02\nu:\n  - d: 2020-01-02\n    e: \"2020-01-02\"\n";
const NESTED_OUT: &str = "a = [\"2020-01-02\", 2020-01-02, { b = 2020-01-03 }]\n\
     z = 1\n\n[t]\nd = 2020-01-02\n\n[[u]]\nd = 2020-01-02\ne = \"2020-01-02\"\n";

/// (input, filter, stdout).
type Row = (&'static str, &'static str, &'static str);

const ROWS: &[Row] = &[
    (
        DATES,
        ".z = 1",
        "a = 2020-01-02\nb = \"2020-01-02\"\nc = 1\nz = 1\n",
    ),
    (
        DATES,
        ".c += 1",
        "a = 2020-01-02\nb = \"2020-01-02\"\nc = 2\n",
    ),
    (DATES, "del(.c)", "a = 2020-01-02\nb = \"2020-01-02\"\n"),
    (DATES, "del(.b, .c)", "a = 2020-01-02\n"),
    (
        DATES,
        ".c |= . + 1 | .y.x = [2]",
        "a = 2020-01-02\nb = \"2020-01-02\"\nc = 2\n\n[y]\nx = [2]\n",
    ),
    (
        DATES,
        ".a = \"2020-01-02\"",
        "a = \"2020-01-02\"\nb = \"2020-01-02\"\nc = 1\n",
    ),
    (
        DATES,
        ".a = \"2020-01-02\" | .z = 1",
        "a = \"2020-01-02\"\nb = \"2020-01-02\"\nc = 1\nz = 1\n",
    ),
    (
        DATES,
        ".a |= \"2021-01-01\"",
        "a = \"2021-01-01\"\nb = \"2020-01-02\"\nc = 1\n",
    ),
    (
        DATES,
        "del(.a) | .a = \"2020-01-02\"",
        "b = \"2020-01-02\"\nc = 1\na = \"2020-01-02\"\n",
    ),
    (
        DATES,
        ".a = .b",
        "a = \"2020-01-02\"\nb = \"2020-01-02\"\nc = 1\n",
    ),
    (
        DATES,
        ".z = \"2020-01-02\"",
        "a = 2020-01-02\nb = \"2020-01-02\"\nc = 1\nz = \"2020-01-02\"\n",
    ),
    (
        DATES,
        ".[\"b\"] = \"2020-01-03\"",
        "a = 2020-01-02\nb = \"2020-01-03\"\nc = 1\n",
    ),
    (
        DATES,
        ".[\"?\"] = \"2020-01-02\"",
        "a = \"2020-01-02\"\nb = \"2020-01-02\"\nc = \"2020-01-02\"\n",
    ),
    (
        DATES,
        ".z = {\"k\": .b}",
        "a = 2020-01-02\nb = \"2020-01-02\"\nc = 1\n\n[z]\nk = \"2020-01-02\"\n",
    ),
    (
        LIST,
        ".a[2] = 1",
        "a = [2020-01-02, 2020-01-03, 1]\nb = 2020-01-02\n",
    ),
    (
        LIST,
        ".a[1] = \"2020-01-03\"",
        "a = [2020-01-02, \"2020-01-03\", \"x\"]\nb = 2020-01-02\n",
    ),
    (
        LIST,
        "del(.a[0]) | .a = \"2020-01-03\"",
        "a = \"2020-01-03\"\nb = 2020-01-02\n",
    ),
    (MAP, ".m.e = 5", "[m]\nd = 2020-01-02\ne = 5\n"),
    (
        MAP,
        ".m = {\"d\": \"2020-01-02\"}",
        "[m]\nd = \"2020-01-02\"\n",
    ),
    (
        MAP,
        ".m.d = \"2020-01-02\" | .m.e = 2",
        "[m]\nd = \"2020-01-02\"\ne = 2\n",
    ),
    (MAP, ".m[0] = 1 | .m = 2", "m = 2\n"),
    (
        "0: 2020-01-02\nb: 1\n",
        ".[0] = \"2020-01-02\"",
        "0 = \"2020-01-02\"\nb = 1\n",
    ),
    ("0: 2020-01-02\nb: 1\n", ".b = 2", "0 = 2020-01-02\nb = 2\n"),
    (
        "# h\n# c\na: 2020-01-02 # l\nb: 1\n",
        ".b = 2",
        "a = 2020-01-02  # l\nb = 2\n",
    ),
    (
        "a: !!timestamp \"2020-01-02\"\nb: !!str 2020-01-02\n",
        ".z = 1",
        "a = 2020-01-02\nb = \"2020-01-02\"\nz = 1\n",
    ),
    (NESTED, ".z = 1", NESTED_OUT),
    (
        "a: 2020-01-02\n---\na: \"2020-01-02\"\n",
        ".z = 1",
        "a = 2020-01-02\nz = 1\na = \"2020-01-02\"\nz = 1\n",
    ),
    (
        "x: &x {a: q}\ny: *x\n",
        ".y.a = \"2020-01-02\"",
        "[x]\na = \"2020-01-02\"\n\n[y]\na = \"2020-01-02\"\n",
    ),
    (
        "x: &x {a: q}\ny: *x\n",
        ".y.a = \"2020-01-02\" | .x",
        "a = \"2020-01-02\"\n",
    ),
    (
        "x: &x {a: q}\ny: *x\n",
        ".y.a = \"2020-01-02\" | .x | .z = 1",
        "a = \"2020-01-02\"\nz = 1\n",
    ),
];

/// Where it is not proven here that the date is the document's, or where it is not TOML.
const QUOTED_HERE: &[Row] = &[
    (
        LIST,
        "del(.a[0])",
        "a = [\"2020-01-03\", \"x\"]\nb = 2020-01-02\n",
    ),
    (
        DATES,
        ".z = .a",
        "a = 2020-01-02\nb = \"2020-01-02\"\nc = 1\nz = \"2020-01-02\"\n",
    ),
    (
        DATES,
        ".a tag = \"!!timestamp\" | .z = 1",
        "a = \"2020-01-02\"\nb = \"2020-01-02\"\nc = 1\nz = 1\n",
    ),
    (MAP, ".m[0] = 1", "[m]\nd = \"2020-01-02\"\ne = 1\n0 = 1\n"),
    (
        "a: 2020-1-2\nb: 2020-01-02\n",
        ".z = 1",
        "a = \"2020-1-2\"\nb = 2020-01-02\nz = 1\n",
    ),
    (
        "x: &x 2020-01-02\ny: *x\n",
        ".z = 1",
        "x = \"2020-01-02\"\ny = \"2020-01-02\"\nz = 1\n",
    ),
    (
        "a: \"2020-01-02\"\na: 2020-01-02\nb: 1\n",
        ".b = 2",
        "a = \"2020-01-02\"\na = \"2020-01-02\"\nb = 2\n",
    ),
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
fn a_date_a_write_did_not_touch_stays_bare() -> Result<()> {
    check(ROWS)
}

#[test]
fn a_date_not_proven_to_be_the_documents_is_quoted() -> Result<()> {
    check(QUOTED_HERE)
}
