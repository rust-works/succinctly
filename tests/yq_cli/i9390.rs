//! #9390: multi-target yq update bodies that read their target, read `key`/`path`, put `select`
//! after a write or over written nodes/mappings, or run on documents with `<<` merges run in one
//! linear pass and mirror once at the end. Every answer is yq v4.53.3's.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const OUTSIDE: &str = "x: &x {p: 1, q: 5, k: {z: 1}}\nrefs: [{e: *x, n: 0}, {e: *x, n: 1}, {e: {p: 7, q: 5, k: {z: 2}}, n: 2}, {e: *x, n: 3}]\nz: *x\n";
const ALIASES: &str = "x: &x {p: 1}\nl: [*x, *x, *x]\nz: *x\n";
const MERGED: &str =
    "b: &b {p: 1, q: 5}\nm: {<<: *b}\nrefs: [{e: *b, n: 0}, {e: *b, n: 1}, {e: *b, n: 2}]\nz: *b\n";
const MERGE_TARGETS: &str = "b: &b {p: 1, q: 0}\nrefs: [{<<: *b, e: *b, n: 0}, {<<: *b, e: *b, n: 1}, {<<: *b, e: *b, n: 2}]\n";
const MULTI_MERGE: &str =
    "a: &a {p: 1}\nb: &b {p: 2}\nm: {<<: [*a, *b]}\nrefs: [{e: *a, n: 0}, {e: *a, n: 1}]\n";
const NESTED: &str = "y: &y {v: 0}\nx: &x {y: *y}\nrefs: [{e: *x, n: 1}, {e: *x, n: 2}]\nz: *y\n";
const ARR: &str = "a: &a {p: 1}\nrefs: [{l: [*a], n: 0}, {l: [*a], n: 1}]\nz: *a\n";

#[test]
fn linear_alias_update_bodies_match_yq_9390() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (OUTSIDE, ".refs[] |= (.e.p = .n)", r#"{"x":{"p":0,"q":5,"k":{"z":1}},"refs":[{"e":{"p":0,"q":5,"k":{"z":1}},"n":0},{"e":{"p":0,"q":5,"k":{"z":1}},"n":1},{"e":{"p":2,"q":5,"k":{"z":2}},"n":2},{"e":{"p":0,"q":5,"k":{"z":1}},"n":3}],"z":{"p":0,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, "with(.refs[]; .e.p = .n)", r#"{"x":{"p":3,"q":5,"k":{"z":1}},"refs":[{"e":{"p":3,"q":5,"k":{"z":1}},"n":0},{"e":{"p":3,"q":5,"k":{"z":1}},"n":1},{"e":{"p":2,"q":5,"k":{"z":2}},"n":2},{"e":{"p":3,"q":5,"k":{"z":1}},"n":3}],"z":{"p":3,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, ".refs[] |= (select(.e.p < 3) | .e.p += 1)", r#"{"x":{"p":3,"q":5,"k":{"z":1}},"refs":[{"e":{"p":3,"q":5,"k":{"z":1}},"n":0},{"e":{"p":3,"q":5,"k":{"z":1}},"n":1},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":3,"q":5,"k":{"z":1}},"n":3}],"z":{"p":3,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, ".refs[] |= (select(.e.p < 0) | .e.p += 1)", r#"{"x":{"p":1,"q":5,"k":{"z":1}},"refs":[{"e":{"p":1,"q":5,"k":{"z":1}},"n":0},{"e":{"p":1,"q":5,"k":{"z":1}},"n":1},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":1,"q":5,"k":{"z":1}},"n":3}],"z":{"p":1,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, ".refs[] |= (select(.e.k | length == 1) | .e.p += 1)", r#"{"x":{"p":4,"q":5,"k":{"z":1}},"refs":[{"e":{"p":4,"q":5,"k":{"z":1}},"n":0},{"e":{"p":4,"q":5,"k":{"z":1}},"n":1},{"e":{"p":8,"q":5,"k":{"z":2}},"n":2},{"e":{"p":4,"q":5,"k":{"z":1}},"n":3}],"z":{"p":4,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, ".refs[] |= (.e.new = .n + 1)", r#"{"x":{"p":1,"q":5,"k":{"z":1},"new":1},"refs":[{"e":{"p":1,"q":5,"k":{"z":1},"new":1},"n":0},{"e":{"p":1,"q":5,"k":{"z":1},"new":1},"n":1},{"e":{"p":7,"q":5,"k":{"z":2},"new":3},"n":2},{"e":{"p":1,"q":5,"k":{"z":1},"new":1},"n":3}],"z":{"p":1,"q":5,"k":{"z":1},"new":1}}"#),
        (ALIASES, "with(.l[]; . | .k = key)", r#"{"x":{"p":1,"k":2},"l":[{"p":1,"k":2},{"p":1,"k":2},{"p":1,"k":2}],"z":{"p":1,"k":2}}"#),
        (ALIASES, ".l[] |= (.k = key)", r#"{"x":{"p":1,"k":0},"l":[{"p":1,"k":0},{"p":1,"k":0},{"p":1,"k":0}],"z":{"p":1,"k":0}}"#),
        (ALIASES, r#"with(.l[]; .k = (path | join(".")))"#, r#"{"x":{"p":1,"k":"l.2"},"l":[{"p":1,"k":"l.2"},{"p":1,"k":"l.2"},{"p":1,"k":"l.2"}],"z":{"p":1,"k":"l.2"}}"#),
        (ALIASES, "with(.l[]; select(key > 0) | .p += key)", r#"{"x":{"p":4},"l":[{"p":4},{"p":4},{"p":4}],"z":{"p":4}}"#),
        (OUTSIDE, ".refs[] |= (.e.p += 1 | select(.n > 0) | .e.q = .n)", r#"{"x":{"p":4,"q":1,"k":{"z":1}},"refs":[{"e":{"p":4,"q":1,"k":{"z":1}},"n":0},{"e":{"p":4,"q":1,"k":{"z":1}},"n":1},{"e":{"p":8,"q":2,"k":{"z":2}},"n":2},{"e":{"p":4,"q":1,"k":{"z":1}},"n":3}],"z":{"p":4,"q":1,"k":{"z":1}}}"#),
        (MERGED, ".refs[] |= (.e.p = .n)", r#"{"b":{"p":0,"q":5},"m":{"p":0,"q":5},"refs":[{"e":{"p":0,"q":5},"n":0},{"e":{"p":0,"q":5},"n":1},{"e":{"p":0,"q":5},"n":2}],"z":{"p":0,"q":5}}"#),
        (MERGED, ".refs[] |= (.e.new.sub = .n)", r#"{"b":{"p":1,"q":5,"new":{"sub":0}},"m":{"p":1,"q":5,"new":{"sub":0}},"refs":[{"e":{"p":1,"q":5,"new":{"sub":0}},"n":0},{"e":{"p":1,"q":5,"new":{"sub":0}},"n":1},{"e":{"p":1,"q":5,"new":{"sub":0}},"n":2}],"z":{"p":1,"q":5,"new":{"sub":0}}}"#),
        (MERGED, ".refs[] |= (.e.p = .n | .e.new = 1)", r#"{"b":{"p":0,"q":5,"new":1},"m":{"p":0,"q":5,"new":1},"refs":[{"e":{"p":0,"q":5,"new":1},"n":0},{"e":{"p":0,"q":5,"new":1},"n":1},{"e":{"p":0,"q":5,"new":1},"n":2}],"z":{"p":0,"q":5,"new":1}}"#),
        (MERGE_TARGETS, ".refs[] |= (select(.p < 3) | .e.p += 1 | .q = .n)", r#"{"b":{"p":3,"q":1},"refs":[{"p":3,"q":1,"e":{"p":3,"q":1},"n":0},{"p":3,"q":1,"e":{"p":3,"q":1},"n":1},{"p":3,"q":1,"e":{"p":3,"q":1},"n":2}]}"#),
        (MULTI_MERGE, ".refs[] |= (.e.p = .n)", r#"{"a":{"p":0},"b":{"p":2},"m":{"p":0},"refs":[{"e":{"p":0},"n":0},{"e":{"p":0},"n":1}]}"#),
        (NESTED, ".refs[] |= (select(.e.y.v < 2) | .e.y.v += .n)", r#"{"y":{"v":2},"x":{"y":{"v":2}},"refs":[{"e":{"y":{"v":2}},"n":1},{"e":{"y":{"v":2}},"n":2}],"z":{"v":2}}"#),
        (ARR, ".refs[] |= (select(.l[0].p < 2) | .l[0].p += 1)", r#"{"a":{"p":2},"refs":[{"l":[{"p":2}],"n":0},{"l":[{"p":2}],"n":1}],"z":{"p":2}}"#),
        (OUTSIDE, ".refs | (.[] |= (select(.e.p < 3) | .e.p += 1))", r#"[{"e":{"p":3,"q":5,"k":{"z":1}},"n":0},{"e":{"p":3,"q":5,"k":{"z":1}},"n":1},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":3,"q":5,"k":{"z":1}},"n":3}]"#),
        (OUTSIDE, ".refs[] |= ((.e.p, .e.q) = .n)", r#"{"x":{"p":0,"q":0,"k":{"z":1}},"refs":[{"e":{"p":0,"q":0,"k":{"z":1}},"n":0},{"e":{"p":0,"q":0,"k":{"z":1}},"n":1},{"e":{"p":2,"q":2,"k":{"z":2}},"n":2},{"e":{"p":0,"q":0,"k":{"z":1}},"n":3}],"z":{"p":0,"q":0,"k":{"z":1}}}"#),
        (OUTSIDE, ".refs[] |= (.e.k = (.n | key))", r#"{"x":{"p":1,"q":5,"k":"n"},"refs":[{"e":{"p":1,"q":5,"k":"n"},"n":0},{"e":{"p":1,"q":5,"k":"n"},"n":1},{"e":{"p":7,"q":5,"k":"n"},"n":2},{"e":{"p":1,"q":5,"k":"n"},"n":3}],"z":{"p":1,"q":5,"k":"n"}}"#),
        (OUTSIDE, ".refs[] |= (.e.p = .zz)", r#"{"x":{"p":1,"q":5,"k":{"z":1}},"refs":[{"e":{"p":1,"q":5,"k":{"z":1}},"n":0},{"e":{"p":1,"q":5,"k":{"z":1}},"n":1},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":1,"q":5,"k":{"z":1}},"n":3}],"z":{"p":1,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, ".refs[] |= (.e.new = (1 | select(false)))", r#"{"x":{"p":1,"q":5,"k":{"z":1},"new":null},"refs":[{"e":{"p":1,"q":5,"k":{"z":1},"new":null},"n":0},{"e":{"p":1,"q":5,"k":{"z":1},"new":null},"n":1},{"e":{"p":7,"q":5,"k":{"z":2},"new":null},"n":2},{"e":{"p":1,"q":5,"k":{"z":1},"new":null},"n":3}],"z":{"p":1,"q":5,"k":{"z":1},"new":null}}"#),
        (OUTSIDE, ".refs[] |= (.m = (.e | .) | .e.p = .n)", r#"{"x":{"p":0,"q":5,"k":{"z":1}},"refs":[{"e":{"p":0,"q":5,"k":{"z":1}},"n":0,"m":{"p":0,"q":5,"k":{"z":1}}},{"e":{"p":0,"q":5,"k":{"z":1}},"n":1,"m":{"p":0,"q":5,"k":{"z":1}}},{"e":{"p":2,"q":5,"k":{"z":2}},"n":2,"m":{"p":7,"q":5,"k":{"z":2}}},{"e":{"p":0,"q":5,"k":{"z":1}},"n":3,"m":{"p":0,"q":5,"k":{"z":1}}}],"z":{"p":0,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, ".refs[] |= (.e.p = (.n, .n))", r#"{"x":{"p":0,"q":5,"k":{"z":1}},"refs":[{"e":{"p":0,"q":5,"k":{"z":1}},"n":0},{"e":{"p":0,"q":5,"k":{"z":1}},"n":1},{"e":{"p":2,"q":5,"k":{"z":2}},"n":2},{"e":{"p":0,"q":5,"k":{"z":1}},"n":3}],"z":{"p":0,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (.e.k *= {"a": 1})"#, r#"{"x":{"p":1,"q":5,"k":{"z":1,"a":1}},"refs":[{"e":{"p":1,"q":5,"k":{"z":1,"a":1}},"n":0},{"e":{"p":1,"q":5,"k":{"z":1,"a":1}},"n":1},{"e":{"p":7,"q":5,"k":{"z":2,"a":1}},"n":2},{"e":{"p":1,"q":5,"k":{"z":1,"a":1}},"n":3}],"z":{"p":1,"q":5,"k":{"z":1,"a":1}}}"#),
    ];
    for (doc, filter, want) in rows {
        let (o, e, c) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((o.trim_end(), e.as_str(), c), (*want, "", 0), "{filter}");
    }
    let (_, _, c) = run_yq_stdin_with_stderr(".refs[] |= (.e.p += {})", OUTSIDE, &["-o=json"])?;
    assert_eq!(c, 1);
    let (o, c) = run_yq_stdin(
        ".refs[] |= (.e.p += (.n | halt_error))",
        OUTSIDE,
        &["--jq-extensions"],
    )?;
    assert_eq!((o.as_str(), c), ("", 1));
    Ok(())
}

/// 2,000 aliases of one node across all five #9390 shapes.
#[test]
fn alias_update_bodies_over_many_aliases_are_linear_9390() -> Result<()> {
    let refs: Vec<String> = (0..2000).map(|n| format!("{{e: *x, n: {n}}}")).collect();
    let doc = format!(
        "x: &x {{p: 0, q: 0, k: {{z: 1}}}}\nm: {{<<: *x}}\nrefs: [{}]\n",
        refs.join(", ")
    );
    #[rustfmt::skip]
    let cases = [
        (".refs[] |= (.e.p = .n)", r#"{"x":{"p":0,"q":0,"#),
        ("with(.refs[]; .e.p = .n)", r#"{"x":{"p":1999,"q":0,"#),
        (".refs[] |= (select(.e.p < 3) | .e.p += 1)", r#"{"x":{"p":3,"q":0,"#),
        (".refs[] |= (select(.e.k | length == 1) | .e.p += 1)", r#"{"x":{"p":2000,"q":0,"#),
        (".refs[] |= (.e.p += 1 | select(.n > 0) | .e.q = 1)", r#"{"x":{"p":2000,"q":1,"#),
    ];
    for (filter, want) in cases {
        let (out, code) = run_yq_stdin(filter, &doc, &["-o=json", "-I=0"])?;
        assert_eq!((code, out.starts_with(want)), (0, true), "{filter}");
    }
    let l = format!("x: &x {{p: 1}}\nl: [{}]\n", vec!["*x"; 2000].join(", "));
    let (out, code) = run_yq_stdin("with(.l[]; .k = key)", &l, &["-o=json", "-I=0"])?;
    assert!(code == 0 && out.starts_with(r#"{"x":{"p":1,"k":1999},"#));
    Ok(())
}
