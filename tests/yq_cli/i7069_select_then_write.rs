//! #7069: a metadata write behind a `select` and another write, in the body of a `with`, and a
//! `select` in the path of a `with` or a `|=`. Each was refused (`only supported as a pipe stage`).
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const LIST: &str = "m:\n  - name: a\n    n: 1\n    s: x\n  - name: b\n    n: 2\n    s: y # c\n";
const DOCS: &str = "kind: A\nn: 1\n---\nkind: B\nn: 1\n---\nkind: A\nn: 2 # c\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (LIST, r#"with(.m[]; select(.n == 1) | .s = "z" | .s style="double")"#, "m:\n  - name: a\n    n: 1\n    s: \"z\"\n  - name: b\n    n: 2\n    s: y # c\n"),
    (LIST, r#"with(.m[]; select(.n == 1) | del(.s) | .n line_comment="k")"#, "m:\n  - name: a\n    n: 1 # k\n  - name: b\n    n: 2\n    s: y # c\n"),
    (LIST, r#"with(.m[]; select(.n == 1) | .v = 1 | .v tag="!!str")"#, "m:\n  - name: a\n    n: 1\n    s: x\n    v: \"1\"\n  - name: b\n    n: 2\n    s: y # c\n"),
    (LIST, r#"with(.m[]; select(.n == 2) | .n += 1 | .n line_comment="up" | .t = .name)"#, "m:\n  - name: a\n    n: 1\n    s: x\n  - name: b\n    n: 3 # up\n    s: y # c\n    t: b\n"),
    (LIST, r#"with(.m[]; select(.n == 1) | .s = "z" | .s style="single" | .n = 7 | . style="flow")"#, "m:\n  - {name: a, n: 7, s: 'z'}\n  - name: b\n    n: 2\n    s: y # c\n"),
    (LIST, r#"with(.m[] | select(.n == 2) | .s; . = "z" | . style="double")"#, "m:\n  - name: a\n    n: 1\n    s: x\n  - name: b\n    n: 2\n    s: \"z\" # c\n"),
    (LIST, r#"(.m[] | select(.n == 1)) |= (.s = "z" | .s style="double")"#, "m:\n  - name: a\n    n: 1\n    s: \"z\"\n  - name: b\n    n: 2\n    s: y # c\n"),
    (LIST, r#"with(.; .m[0].s = "z" | .m[0].s style="double")"#, "m:\n  - name: a\n    n: 1\n    s: \"z\"\n  - name: b\n    n: 2\n    s: y # c\n"),
    (LIST, r#"with(.q | select(.n == 1); .s style="double")"#, "m:\n  - name: a\n    n: 1\n    s: x\n  - name: b\n    n: 2\n    s: y # c\nq: null\n"),
    (DOCS, r#"with(select(.kind == "A"); .t = "z" | .t style="double")"#, "kind: A\nn: 1\nt: \"z\"\n---\nkind: B\nn: 1\n---\nkind: A\nn: 2 # c\nt: \"z\"\n"),
];

/// The first three are over shared nodes. The last is no error, but lacks the `c: []` that yq writes.
#[rustfmt::skip]
const JSON: &[(&str, &str, &str)] = &[
    ("d: &d {n: 1}\nm: [*d, *d]\n", r#"with(.m[]; select(.n == 1) | .n += 1 | .n line_comment="up")"#, r#"{"d":{"n":2},"m":[{"n":2},{"n":2}]}"#),
    ("d: &d {n: 1}\nm:\n  - <<: *d\n", r#"with(.m[]; select(kind == "map") | .n += 1 | .n line_comment="up")"#, r#"{"d":{"n":1},"m":[{"n":2}]}"#),
    ("y: 'd: &d {n: 1}\n\n  m: [*d, *d]'\n", r#". = (.y | from_yaml) | with(.m[]; select(.n == 1) | .n += 1 | .n line_comment="up")"#, r#"{"d":{"n":1},"m":[{"n":2},{"n":2}]}"#),
    (LIST, r#"with(.m[]; select(.n == 1) | .s = "z" | .s style="double")"#, r#"{"m":[{"name":"a","n":1,"s":"z"},{"name":"b","n":2,"s":"y"}]}"#),
    ("m: [{a: 1}, {b: 1}, 5]\n", r#"with(.m[] | select(style == "flow"); .foo style="double")"#, r#"{"m":[{"a":1,"foo":null},{"b":1,"foo":null},5]}"#),
    ("m: [{s: x, c: [1]}, {s: y}]\n", r#"with(.m[] | select(.s == "y"); .c[] style="double")"#, r#"{"m":[{"s":"x","c":[1]},{"s":"y"}]}"#),
];

#[test]
fn a_select_before_the_writes_of_a_metadata_body_7069() -> Result<()> {
    for &(doc, filter, want) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}\n{err}");
    }
    Ok(())
}

/// Where positions may share a node (an alias, a merge key, a decoded text, `ea`), the body runs as
/// one: refused in YAML output, and without its metadata in JSON output.
#[test]
fn a_select_before_the_writes_over_shared_nodes_runs_as_one_body_7069() -> Result<()> {
    for &(doc, filter, want) in JSON {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter}: {err}");
    }
    for &(doc, filter, _) in &JSON[..3] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{doc}");
        assert!(err.contains("as a pipe stage"), "{err}");
    }
    let filter = r#"with(.a; select(.n == 1) | .s line_comment=.n | .s = "z")"#;
    let doc = "d: &d {n: 1, s: x}\na: *d\n";
    let want = "d:\n  n: 1\n  s: z\na:\n  n: 1\n  s: z\n";
    let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["ea"])?;
    assert_eq!((out.as_str(), code), (want, 0), "{err}");
    Ok(())
}

/// A body whose stages answer in another order than yq's writes stays refused, and prints nothing.
#[test]
fn a_select_whose_stages_would_answer_otherwise_stays_refused_7069() -> Result<()> {
    for filter in [
        r#"with(.m[]; select(.n == 1) | .s style="double" | .s = "z" | .s line_comment="k")"#,
        r#"with(.m[]; select(.n == 1) | del(.s) | .s style="double")"#,
        r#"with(.m[]; select(.s | style == "") | .t = "z" | .t style="double")"#,
        r#"with(.m[] | select(.n == 1); .c[] style="double")"#,
        r#"with(.m[] | select(.n == 1); .s style="double" | .v tag="!!str")"#,
        r#"with(.. | select(.n == 1); .s style="double")"#,
        r#".m[] |= (select(.n == 1) | .s = "z" | .s style="double")"#,
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, LIST, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert!(err.contains("as a pipe stage"), "{filter}: {err}");
    }
    Ok(())
}
