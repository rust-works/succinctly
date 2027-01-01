//! #10079: an update that filters or sorts the lists of a `,` target (`(.c, .d) |= sort`) keeps each
//! item's tag, comment and quoting on that item (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const TAGS: &str = "c: [!A a, !B b]\nd: [!C b, !D a]\n";
const DOC: &str = "# top\nc:\n  # h0\n  - !A b # c0\n  # h1\n  - \"a\" # c1\n  - b # c2\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n";
const SORTED: &str = "s:\n  - [!G a, \"b\"] # s0\n  - [!H b, c] # s1\nm: {k: 1}\nc: [!A b, 'b']\n";
const ALIAS: &str = "c: &x\n  - !A b # c0\n  - \"a\" # c1\nd: *x\n";

/// Runs each filter on its document and expects yq's output.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn each_branch_keeps_its_items() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (TAGS, r#"(.c, .zz) |= map(select(. == "b"))"#, "c: [!B b]\nd: [!C b, !D a]\nzz: []\n"),
        (TAGS, "(.c, .d) |= sort", "c: [!A a, !B b]\nd: [!D a, !C b]\n"),
        (DOC, r#"(.c, .d) |= map(select(. == "b"))"#, "# top\nc:\n  # h0\n  - !A b # c0\n  - b # c2\nd: [!D \"b\"] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
        (DOC, "(.c, .d) |= sort", "# top\nc:\n  # h1\n  - \"a\" # c1\n  # h0\n  - !A b # c0\n  - b # c2\nd: [!D \"b\", y, !C 'z'] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
        (DOC, r#"(.d, .c) |= (map(select(. != "a")) | unique)"#, "# top\nc:\n  # h0\n  - !A b # c0\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
        (DOC, r#"(.c, .c) |= map(select(. == "b"))"#, "# top\nc:\n  # h0\n  - !A b # c0\n  - b # c2\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
        (DOC, "(.g.e, .q) |= map(select(.n == 1))", "# top\nc:\n  # h0\n  - !A b # c0\n  # h1\n  - \"a\" # c1\n  - b # c2\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n\nq: []\n"),
    ];
    check(rows)
}

#[test]
fn a_branch_that_is_created() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (DOC, r#"(.n, .c) |= map(select(. == "b"))"#, "# top\nc:\n  # h0\n  - !A b # c0\n  - b # c2\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: [] # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
        (DOC, r#"(.c, .x.y) |= map(select(. == "b"))"#, "# top\nc:\n  # h0\n  - !A b # c0\n  - b # c2\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n\nx:\n  y: []\n"),
        (DOC, r#"(.c, .n.y) |= map(select(. == "b"))"#, "# top\nc:\n  # h0\n  - !A b # c0\n  - b # c2\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn:\n  y: []\ns: # n\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
    ];
    check(rows)
}

#[test]
fn other_spellings_of_several_targets() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (DOC, r#".["c", "d"] |= sort"#, "# top\nc:\n  # h1\n  - \"a\" # c1\n  # h0\n  - !A b # c0\n  - b # c2\nd: [!D \"b\", y, !C 'z'] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
        (DOC, ".s[0, 1] |= sort", "# top\nc:\n  # h0\n  - !A b # c0\n  # h1\n  - \"a\" # c1\n  - b # c2\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!H a, !G b]\n  - [a, \"b\"]\n# end\n"),
        (DOC, "(.g | (.e, .q)) |= map(select(.n == 1))", "# top\nc:\n  # h0\n  - !A b # c0\n  # h1\n  - \"a\" # c1\n  - b # c2\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\n  q: []\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
        (DOC, "(.c, (.d | select(length == 9))) |= sort", "# top\nc:\n  # h1\n  - \"a\" # c1\n  # h0\n  - !A b # c0\n  - b # c2\nd: [!C 'z', y, !D \"b\"] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
        (DOC, r#"select(.g.k == 1)["c", "d"] |= sort"#, "# top\nc:\n  # h1\n  - \"a\" # c1\n  # h0\n  - !A b # c0\n  - b # c2\nd: [!D \"b\", y, !C 'z'] # d\ng:\n  e:\n    - {n: 2, v: !Ref x} # e0\n    - {n: 1, v: \"y\"} # e1\n  k: 1 # k\nn: null # n\ns:\n  - [!G b, !H a]\n  - [\"b\", a]\n# end\n"),
    ];
    check(rows)
}

#[test]
fn targets_that_are_not_told_apart() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SORTED, "(.s, .s[0]) |= sort", "s:\n  - [!G a, \"b\"] # s0\n  - [!H b, c] # s1\nm: {k: 1}\nc: [!A b, 'b']\n"),
        (SORTED, "(.s[-1], .c) |= sort", "s:\n  - [!G a, \"b\"] # s0\n  - [!H b, c] # s1\nm: {k: 1}\nc: [!A b, 'b']\n"),
        (SORTED, r#"(.c, .m) |= map(select(. == "b"))"#, "s:\n  - [!G a, \"b\"] # s0\n  - [!H b, c] # s1\nm: []\nc: [!A b, 'b']\n"),
        (SORTED, r#"(.c, .s[2]) |= map(select(. == "b"))"#, "s:\n  - [!G a, \"b\"] # s0\n  - [!H b, c] # s1\n  - []\nm: {k: 1}\nc: [!A b, 'b']\n"),
        (ALIAS, r#"(.c, .zz) |= map(select(. == "b"))"#, "c: &x\n  - !A b # c0\nd: *x\nzz: []\n"),
    ];
    check(rows)
}
