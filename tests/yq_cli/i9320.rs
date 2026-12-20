//! #9320: a `.` stage in a `with` body ended the body, so `with(.a; . | .b = 2)` wrote nothing and
//! an error after the `.` was not raised. yq passes the node on.
//!
//! Every row is yq v4.53.3's answer.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// Each filter raises an error that holds the text beside it.
fn check_errors(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, error) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(stderr.contains(error), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn a_write_after_an_identity_stage_is_made_9320() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.a; . | .b = 2)", r#"{"a":{"b":2,"c":1},"k":0}"#),
        ("with(.a; (. | .b = 2))", r#"{"a":{"b":2,"c":1},"k":0}"#),
        ("with(.a; (.) | .b = 2)", r#"{"a":{"b":2,"c":1},"k":0}"#),
        ("with(.a; . | . | .b = 2)", r#"{"a":{"b":2,"c":1},"k":0}"#),
        ("with(.a; .b = 2 | . | .c = 3)", r#"{"a":{"b":2,"c":3},"k":0}"#),
        ("with(.a; . | del(.b))", r#"{"a":{"c":1},"k":0}"#),
        ("with(.a; . | .b |= . + 1)", r#"{"a":{"b":2,"c":1},"k":0}"#),
        ("with(.a; . | .b += 1)", r#"{"a":{"b":2,"c":1},"k":0}"#),
        ("with(.a; . | (.b = 2, .c = 3))", r#"{"a":{"b":2,"c":3},"k":0}"#),
        ("with(.a; .b | . | . = 5)", r#"{"a":{"b":5,"c":1},"k":0}"#),
        ("with(.a; . | .b | . = 5)", r#"{"a":{"b":5,"c":1},"k":0}"#),
        ("with(.a; . | . = 4)", r#"{"a":4,"k":0}"#),
        (r#"with(.a; . | setpath(["b"]; 8))"#, r#"{"a":{"b":8,"c":1},"k":0}"#),
        ("with(.a; . | with(.b; . | . = 3))", r#"{"a":{"b":3,"c":1},"k":0}"#),
        ("with(.a; . | .b as $v | .c = $v + 1)", r#"{"a":{"b":1,"c":2},"k":0}"#),
        ("with(.; . | .k = 2)", r#"{"a":{"b":1,"c":1},"k":2}"#),
    ];
    check("a: {b: 1, c: 1}\nk: 0\n", rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.a[]; . | .b = 5)", r#"{"a":[{"b":5},{"b":5}],"k":0}"#),
        ("with(.a; .[] | . | .b += 1)", r#"{"a":[{"b":2},{"b":3}],"k":0}"#),
    ];
    check("a: [{b: 1}, {b: 2}]\nk: 0\n", rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.a; . | .b = 2)", r#"{"x":{"b":2},"a":{"b":2},"z":{"b":2}}"#),
    ];
    check("x: &x {b: 1}\na: *x\nz: *x\n", rows)?;
    Ok(())
}

#[test]
fn an_identity_stage_keeps_what_a_select_or_a_value_decides_9320() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.a; select(.b == 1) | . | .b = 2)", r#"{"a":{"b":2,"c":1},"k":0}"#),
        ("with(.a; . | select(.b == 1) | .b = 2)", r#"{"a":{"b":2,"c":1},"k":0}"#),
        ("with(.a; . | select(.b == 9) | .b = 2)", r#"{"a":{"b":1,"c":1},"k":0}"#),
        ("with(.a; . | 5 | .b = 2)", r#"{"a":{"b":1,"c":1},"k":0}"#),
        ("with(.a; 5 | . | .b = 2)", r#"{"a":{"b":1,"c":1},"k":0}"#),
        ("with(.a; .)", r#"{"a":{"b":1,"c":1},"k":0}"#),
        ("with(.a; . | .)", r#"{"a":{"b":1,"c":1},"k":0}"#),
        ("with(.a; .b = 2 | .)", r#"{"a":{"b":2,"c":1},"k":0}"#),
        ("with(.a; .b = 2 | . | .c)", r#"{"a":{"b":2,"c":1},"k":0}"#),
    ];
    check("a: {b: 1, c: 1}\nk: 0\n", rows)?;
    Ok(())
}

#[test]
fn a_value_after_a_write_leaves_the_write_on_the_anchor_9320() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.a; .b = 2 | .b)", r#"{"x":{"b":2,"l":[1,2]},"a":{"b":2,"l":[1,2]},"m":{"e":{"b":2,"l":[1,2]},"n":4},"z":{"b":2,"l":[1,2]}}"#),
        ("with(.a; .b = 2 | . | .b)", r#"{"x":{"b":2,"l":[1,2]},"a":{"b":2,"l":[1,2]},"m":{"e":{"b":2,"l":[1,2]},"n":4},"z":{"b":2,"l":[1,2]}}"#),
        ("with(.a; . | .b = 2 | .b + 1)", r#"{"x":{"b":2,"l":[1,2]},"a":{"b":2,"l":[1,2]},"m":{"e":{"b":2,"l":[1,2]},"n":4},"z":{"b":2,"l":[1,2]}}"#),
        ("with(.m; .e.b = 2 | .n)", r#"{"x":{"b":2,"l":[1,2]},"a":{"b":2,"l":[1,2]},"m":{"e":{"b":2,"l":[1,2]},"n":4},"z":{"b":2,"l":[1,2]}}"#),
        ("with(.m; .e.b = 2 | .n | . + 1)", r#"{"x":{"b":2,"l":[1,2]},"a":{"b":2,"l":[1,2]},"m":{"e":{"b":2,"l":[1,2]},"n":4},"z":{"b":2,"l":[1,2]}}"#),
        ("with(.m; .e.b = 2 | .e.l[])", r#"{"x":{"b":2,"l":[1,2]},"a":{"b":2,"l":[1,2]},"m":{"e":{"b":2,"l":[1,2]},"n":4},"z":{"b":2,"l":[1,2]}}"#),
        ("with(.m.e; .b = 2 | .b)", r#"{"x":{"b":2,"l":[1,2]},"a":{"b":2,"l":[1,2]},"m":{"e":{"b":2,"l":[1,2]},"n":4},"z":{"b":2,"l":[1,2]}}"#),
        ("with(.a; .b = 2 | .l | .[0] = 7)", r#"{"x":{"b":2,"l":[7,2]},"a":{"b":2,"l":[7,2]},"m":{"e":{"b":2,"l":[7,2]},"n":4},"z":{"b":2,"l":[7,2]}}"#),
        ("with(.m; select(.n == 4) | .e.b = 2 | .n)", r#"{"x":{"b":2,"l":[1,2]},"a":{"b":2,"l":[1,2]},"m":{"e":{"b":2,"l":[1,2]},"n":4},"z":{"b":2,"l":[1,2]}}"#),
    ];
    check(
        "x: &x {b: 1, l: [1, 2]}\na: *x\nm: {e: *x, n: 4}\nz: *x\n",
        rows,
    )?;
    Ok(())
}

#[test]
fn an_error_after_an_identity_stage_is_raised_9320() -> Result<()> {
    for filter in [
        r#"with(.a; . | error("r"))"#,
        r#"with(.a; . | .b = error("r"))"#,
    ] {
        let (stdout, code) = run_yq_stdin(filter, "a: {b: 1, c: 1}\nk: 0\n", &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

#[test]
fn an_error_in_a_value_after_a_write_is_raised_9320() -> Result<()> {
    for filter in [
        r#"with(.m; .e.b = 2 | error("r"))"#,
        "with(.a; .b = 2 | .b + {})",
    ] {
        let (stdout, code) = run_yq_stdin(
            filter,
            "x: &x {b: 1, l: [1, 2]}\na: *x\nm: {e: *x, n: 4}\nz: *x\n",
            &["-o=json", "-I=0"],
        )?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

/// A slice of an alias is empty in yq, in a stage that is only evaluated for its error too.
#[test]
fn a_slice_of_an_alias_after_or_in_an_unused_stage_is_empty_9320() -> Result<()> {
    let doc = "x: &s [1, 2, 3]\na: *s\nk: 1\n";
    for filter in [
        "with(.a; . | .[1:][-1] = 9)",
        "with(.a; [.[1:] | .[-1]] | .[0] = 1)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(
            stderr.contains("index [-1] out of range, array size is 0"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

/// What `.` is on an alias node also decides in a `select` and in an unused stage: its slice is
/// empty, `pick` refuses it and `omit` leaves it empty. A body with a write lost that (#9311).
#[test]
fn an_alias_target_is_read_as_the_alias_node_9320() -> Result<()> {
    let doc = "x: &x [{q: 1}, {q: 2}]\nm: &m {p: [1, 2], n: 3, o: {r: 5}}\na: *x\nb: *m\nc: {e: *m, l: *x}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#"with(.b; .n = 9 | omit(["p"]))"#, r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":9,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":9,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":9,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        ("with(.b; .n = 9 | length)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":9,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":9,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":9,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        ("with(.b; .n = 9 | tag)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":9,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":9,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":9,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        (r#"with(.b; .n = 9 | has("o"))"#, r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":9,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":9,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":9,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        ("with(.b; .n = 9 | map(.))", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":9,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":9,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":9,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        (r#"with(.b; select((omit(["p"]) | length) == 2) | .n = 9)"#, r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        (r#"with(.b; select((omit(["p"]) | length) == 2) | .o.r = 9)"#, r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        (r#"with(.b; select((omit(["p"]) | length) == 2) | del(.p))"#, r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        ("with(.a; .[0].q = 9 | .[1:])", r#"{"x":[{"q":9},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":9},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":9},{"q":2}]}}"#),
        ("with(.a; .[0].q = 9 | omit([0]))", r#"{"x":[{"q":9},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":9},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":9},{"q":2}]}}"#),
        ("with(.a; .[0].q = 9 | .[1:] | length)", r#"{"x":[{"q":9},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":9},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":9},{"q":2}]}}"#),
        ("with(.a; .[0].q = 9 | has(0))", r#"{"x":[{"q":9},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":9},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":9},{"q":2}]}}"#),
        ("with(.a; select((.[1:] | length) == 0) | .[0].q = 9)", r#"{"x":[{"q":9},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":9},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":9},{"q":2}]}}"#),
        ("with(.a; select((.[1:] | length) == 0) | del(.[1]))", r#"{"x":[{"q":1}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":1}]}}"#),
        ("with(.a; select((.[1:] | length) == 0) | .[1].q += 1)", r#"{"x":[{"q":1},{"q":3}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":3}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":1},{"q":3}]}}"#),
        ("with(.a; select((.[1:] | length) == 1) | .[0].q = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        ("with(.a; select((.[1:] | length) == 1) | del(.[1]))", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
        ("with(.a; select((.[1:] | length) == 1) | .[1].q += 1)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}},"c":{"e":{"p":[1,2],"n":3,"o":{"r":5}},"l":[{"q":1},{"q":2}]}}"#),
    ];
    check(doc, rows)?;
    for filter in [
        r#"with(.b; select((pick(["o"]) | length) == 1) | .n = 9)"#,
        r#"with(.b; select((pick(["o"]) | length) == 1) | .o.r = 9)"#,
        r#"with(.b; select((pick(["o"]) | length) == 1) | del(.p))"#,
        "with(.a; select((pick([0]) | length) == 1) | .[0].q = 9)",
        "with(.a; select((pick([0]) | length) == 1) | del(.[1]))",
        "with(.a; select((pick([0]) | length) == 1) | .[1].q += 1)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(stderr.contains("pick"), "{filter}: {stderr}");
    }
    Ok(())
}

/// yq reads `key` and `path` where the alias stands, and writes to the anchor's node.
#[test]
fn a_condition_reads_the_position_of_an_alias_target_9320() -> Result<()> {
    let doc = "tmpl: &t {n: 1, l: [1, 2]}\nsvcs: {web: *t, db: *t, own: {n: 5, l: [3]}}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#"with(.svcs[]; select(key == "web") | .n = 9)"#, r#"{"tmpl":{"n":9,"l":[1,2]},"svcs":{"web":{"n":9,"l":[1,2]},"db":{"n":9,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        (r#"with(.svcs[]; select(path | .[1] == "db") | .n = 9)"#, r#"{"tmpl":{"n":9,"l":[1,2]},"svcs":{"web":{"n":9,"l":[1,2]},"db":{"n":9,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        (r#"with(.svcs[]; select(key == "web") | .n = 9 | .n)"#, r#"{"tmpl":{"n":9,"l":[1,2]},"svcs":{"web":{"n":9,"l":[1,2]},"db":{"n":9,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        (r#"with(.svcs[]; select(key == "tmpl") | .n = 9)"#, r#"{"tmpl":{"n":1,"l":[1,2]},"svcs":{"web":{"n":1,"l":[1,2]},"db":{"n":1,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        (r#".svcs[] |= (select(key == "db") | .n = 9)"#, r#"{"tmpl":{"n":9,"l":[1,2]},"svcs":{"web":{"n":9,"l":[1,2]},"db":{"n":9,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        (r#"with(.svcs.web; .n = 9 | select(key == "web") | .l[0] = 8)"#, r#"{"tmpl":{"n":9,"l":[8,2]},"svcs":{"web":{"n":9,"l":[8,2]},"db":{"n":9,"l":[8,2]},"own":{"n":5,"l":[3]}}}"#),
        ("with(.svcs.web; .n = key)", r#"{"tmpl":{"n":"web","l":[1,2]},"svcs":{"web":{"n":"web","l":[1,2]},"db":{"n":"web","l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        ("with(.svcs.web; .k = path)", r#"{"tmpl":{"n":1,"l":[1,2],"k":["svcs","web"]},"svcs":{"web":{"n":1,"l":[1,2],"k":["svcs","web"]},"db":{"n":1,"l":[1,2],"k":["svcs","web"]},"own":{"n":5,"l":[3]}}}"#),
    ];
    check(doc, rows)?;
    let doc = "u: &u {k: &i {n: 1}}\nv: *u\nw: {s: *i}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#"with(.w.s; select(key == "s") | .n = 9)"#, r#"{"u":{"k":{"n":9}},"v":{"k":{"n":9}},"w":{"s":{"n":9}}}"#),
        (r#"with(.v.k; select(key == "k") | .n = 9)"#, r#"{"u":{"k":{"n":9}},"v":{"k":{"n":9}},"w":{"s":{"n":9}}}"#),
    ];
    check(doc, rows)?;
    let (stdout, code) = run_yq_stdin(
        r#"with(.svcs[]; select(key == "web") | .n = 9 | error("e"))"#,
        "tmpl: &t {n: 1, l: [1, 2]}\nsvcs: {web: *t, db: *t, own: {n: 5, l: [3]}}\n",
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}

/// A group at the head of a pipe is its own stages.
#[test]
fn an_identity_stage_in_a_group_passes_its_node_on_9320() -> Result<()> {
    let doc = "tmpl: &t {n: 1, l: [1, 2]}\nsvcs: {web: *t, db: *t, own: {n: 5, l: [3]}}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.svcs.web; (. | .) | .n = .l[1])", r#"{"tmpl":{"n":2,"l":[1,2]},"svcs":{"web":{"n":2,"l":[1,2]},"db":{"n":2,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        ("with(.svcs.web; (. | .n = 2) | .l[0] = 8)", r#"{"tmpl":{"n":2,"l":[8,2]},"svcs":{"web":{"n":2,"l":[8,2]},"db":{"n":2,"l":[8,2]},"own":{"n":5,"l":[3]}}}"#),
        ("with(.svcs.web; ((.) | .) | .n = 5)", r#"{"tmpl":{"n":5,"l":[1,2]},"svcs":{"web":{"n":5,"l":[1,2]},"db":{"n":5,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        ("with(.svcs.web; (.n = 2 | .) | .l[0] = 8)", r#"{"tmpl":{"n":2,"l":[8,2]},"svcs":{"web":{"n":2,"l":[8,2]},"db":{"n":2,"l":[8,2]},"own":{"n":5,"l":[3]}}}"#),
        ("with(.svcs.web; (select(true) | .) | .n = 8)", r#"{"tmpl":{"n":8,"l":[1,2]},"svcs":{"web":{"n":8,"l":[1,2]},"db":{"n":8,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        ("with(.svcs.web; (select(false) | .) | .n = 8)", r#"{"tmpl":{"n":1,"l":[1,2]},"svcs":{"web":{"n":1,"l":[1,2]},"db":{"n":1,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
        ("with(.svcs.web; .n = 9 | (. | .l) | .[0] = 4)", r#"{"tmpl":{"n":9,"l":[4,2]},"svcs":{"web":{"n":9,"l":[4,2]},"db":{"n":9,"l":[4,2]},"own":{"n":5,"l":[3]}}}"#),
        (r#"with(.svcs.own; (. | del(.l)) | (.) | "s")"#, r#"{"tmpl":{"n":1,"l":[1,2]},"svcs":{"web":{"n":1,"l":[1,2]},"db":{"n":1,"l":[1,2]},"own":{"n":5}}}"#),
        ("with(.svcs.own; (.l | .) | .[0] = 8)", r#"{"tmpl":{"n":1,"l":[1,2]},"svcs":{"web":{"n":1,"l":[1,2]},"db":{"n":1,"l":[1,2]},"own":{"n":5,"l":[8]}}}"#),
        ("with(.svcs.own; (. | 5) | .n = 8)", r#"{"tmpl":{"n":1,"l":[1,2]},"svcs":{"web":{"n":1,"l":[1,2]},"db":{"n":1,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#),
    ];
    check(doc, rows)?;
    Ok(())
}

/// A group raises what its stages raise, after a stage that made a value and where one of them reads
/// that value's position too.
#[test]
fn an_error_in_a_group_is_raised_9320() -> Result<()> {
    let doc = "tmpl: &t {n: 1, l: [1, 2], o: {r: 5}}\nweb: *t\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.tmpl; (key | error(.)) | .n = 9)", "tmpl"),
        ("with(.tmpl; (.o | key | error(.)) | .n = 9)", "o"),
        (r#"with(.tmpl; (key | path | error("p")) | .n = 9)"#, "p"),
        (r#"with(.tmpl; (.o | length | path | error("p")) | .n = 9)"#, "p"),
        ("with(.tmpl; (select(.n == 1) | key | error(.)) | .n = 9)", "tmpl"),
        (r#"with(.tmpl; (.o? | .l[] | error("g")) | . = 4)"#, "g"),
        (r#"with(.tmpl; 5 | error("x") | .n = 9)"#, "x"),
        ("with(.tmpl; ((key | error(.)) | .x) | .n = 9)", "tmpl"),
        ("with(.tmpl; (.. | .l) | .new = 1)", "annot index array with"),
        ("with(.tmpl; (. as $v | .new = $v.n | .l) | .o |= (.r = 2))", "annot index array with"),
        ("with(.tmpl; (.o | key | path) | .n = 9)", "annot index array with"),
        ("with(.web; (key | error(.)) | .n = 9)", "web"),
        ("with(.web; (.o | key | error(.)) | .n = 9)", "o"),
        (r#"with(.web; (key | path | error("p")) | .n = 9)"#, "p"),
        (r#"with(.web; (.o | length | path | error("p")) | .n = 9)"#, "p"),
        ("with(.web; (select(.n == 1) | key | error(.)) | .n = 9)", "web"),
        ("with(.web; (.n = 2 | key | error(.)) | .n = 9)", "web"),
        (r#"with(.web; (.o? | .l[] | error("g")) | . = 4)"#, "g"),
        (r#"with(.web; 5 | error("x") | .n = 9)"#, "x"),
        ("with(.web; ((key | error(.)) | .x) | .n = 9)", "web"),
        ("with(.web; (.. | .l) | .new = 1)", "annot index array with"),
        ("with(.web; (. as $v | .new = $v.n | .l) | .o |= (.r = 2))", "annot index array with"),
        ("with(.web; (.o | key | path) | .n = 9)", "annot index array with"),
        ("with(.tmpl.l; (key | error(.)) | .n = 9)", "l"),
        ("with(.tmpl.l; (.o | key | error(.)) | .n = 9)", "annot index array with"),
        (r#"with(.tmpl.l; (key | path | error("p")) | .n = 9)"#, "p"),
        (r#"with(.tmpl.l; (.o | length | path | error("p")) | .n = 9)"#, "annot index array with"),
        ("with(.tmpl.l; (select(.n == 1) | key | error(.)) | .n = 9)", "annot index array with"),
        ("with(.tmpl.l; (.n = 2 | key | error(.)) | .n = 9)", "annot index array with"),
        (r#"with(.tmpl.l; (.o? | .l[] | error("g")) | . = 4)"#, "g"),
        (r#"with(.tmpl.l; 5 | error("x") | .n = 9)"#, "x"),
        ("with(.tmpl.l; ((key | error(.)) | .x) | .n = 9)", "l"),
        ("with(.tmpl.l; (.. | .l) | .new = 1)", "annot index array with"),
        ("with(.tmpl.l; (. as $v | .new = $v.n | .l) | .o |= (.r = 2))", "annot index array with"),
        ("with(.tmpl.l; (.o | key | path) | .n = 9)", "annot index array with"),
    ];
    check_errors(doc, rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.tmpl; (key | length) | .n = 9)", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5}},"web":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.web; (key | length) | .n = 9)", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5}},"web":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.tmpl.l; (key | length) | .n = 9)", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5}},"web":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
    ];
    check(doc, rows)
}

/// yq's `error` raises after a stage that answered nothing too, and a group that ends in a value
/// still creates the keys it reads.
#[test]
fn an_error_after_an_empty_stage_is_raised_9320() -> Result<()> {
    let doc = "tmpl: &t {n: 1, l: [1, 2], o: {r: 5}, e: []}\nweb: *t\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#"with(.tmpl; .e[] | error("g"))"#, "g"),
        (r#"with(.tmpl; select(.n == 2) | error("g"))"#, "g"),
        (r#"with(.tmpl; .l[] | select(. == 5) | error("g"))"#, "g"),
        (r#"with(.tmpl; .e[] | .x = 2 | error("g"))"#, "g"),
        (r#"with(.tmpl; (.e[] | error("g")) | .r = 9)"#, "g"),
        (r#"with(.tmpl; (.e[] | error("g")) | length)"#, "g"),
        (r#"with(.tmpl; (.n = 2 | .e[] | error("g")) | .r = 9)"#, "g"),
        (r#"with(.tmpl; (select(.n == 2) | error("g")) | . = 4)"#, "g"),
        (r#"with(.tmpl; .n = 2 | .e[] | error("g") | .r = 9)"#, "g"),
        (r#"with(.tmpl; .o | (key | path | error("p")) | .n = 9)"#, "p"),
        (r#"with(.web; .e[] | error("g"))"#, "g"),
        (r#"with(.web; select(.n == 2) | error("g"))"#, "g"),
        (r#"with(.web; .l[] | select(. == 5) | error("g"))"#, "g"),
        (r#"with(.web; .e[] | .x = 2 | error("g"))"#, "g"),
        (r#"with(.web; (.e[] | error("g")) | .r = 9)"#, "g"),
        (r#"with(.web; (.e[] | error("g")) | length)"#, "g"),
        (r#"with(.web; (.n = 2 | .e[] | error("g")) | .r = 9)"#, "g"),
        (r#"with(.web; (select(.n == 2) | error("g")) | . = 4)"#, "g"),
        (r#"with(.web; .n = 2 | .e[] | error("g") | .r = 9)"#, "g"),
        (r#"with(.web; .o | (key | path | error("p")) | .n = 9)"#, "p"),
    ];
    check_errors(doc, rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.tmpl; (.zz.y | 5) | .n = 3)", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5},"e":[],"zz":{"y":null}},"web":{"n":1,"l":[1,2],"o":{"r":5},"e":[],"zz":{"y":null}}}"#),
        ("with(.tmpl; (.zz | length) | .n = 3)", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5},"e":[],"zz":null},"web":{"n":1,"l":[1,2],"o":{"r":5},"e":[],"zz":null}}"#),
        ("with(.tmpl; (.n = 2 | .l | length) | .n = 3)", r#"{"tmpl":{"n":2,"l":[1,2],"o":{"r":5},"e":[]},"web":{"n":2,"l":[1,2],"o":{"r":5},"e":[]}}"#),
        ("with(.tmpl; .e[] | length | .n = 3)", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5},"e":[]},"web":{"n":1,"l":[1,2],"o":{"r":5},"e":[]}}"#),
        ("with(.tmpl; (.l | path) | .[0])", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5},"e":[]},"web":{"n":1,"l":[1,2],"o":{"r":5},"e":[]}}"#),
        ("with(.web; (.zz.y | 5) | .n = 3)", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5},"e":[],"zz":{"y":null}},"web":{"n":1,"l":[1,2],"o":{"r":5},"e":[],"zz":{"y":null}}}"#),
        ("with(.web; (.zz | length) | .n = 3)", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5},"e":[],"zz":null},"web":{"n":1,"l":[1,2],"o":{"r":5},"e":[],"zz":null}}"#),
        ("with(.web; (.n = 2 | .l | length) | .n = 3)", r#"{"tmpl":{"n":2,"l":[1,2],"o":{"r":5},"e":[]},"web":{"n":2,"l":[1,2],"o":{"r":5},"e":[]}}"#),
        ("with(.web; .e[] | length | .n = 3)", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5},"e":[]},"web":{"n":1,"l":[1,2],"o":{"r":5},"e":[]}}"#),
        ("with(.web; (.l | path) | .[0])", r#"{"tmpl":{"n":1,"l":[1,2],"o":{"r":5},"e":[]},"web":{"n":1,"l":[1,2],"o":{"r":5},"e":[]}}"#),
    ];
    check(doc, rows)
}

/// A write or a condition in a group reads its position as it does outside one. On a target that is
/// not an alias, a second stage that reads one loses both (#9335).
#[test]
fn a_write_in_a_group_reads_its_position_9320() -> Result<()> {
    let doc = "a: {n: 1, l: [1, 2], o: {r: 5}}\nt: &t {n: 1, l: [1, 2], o: {r: 5}}\nw: *t\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.a; (.k = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5},"k":"a","z":1},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.a; (.k |= path) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5},"k":["a","k"],"z":1},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.a; (.k = path) | length)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5},"k":["a"]},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.a; (.k = key | .n) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5},"k":"a"},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.a; (.o.r = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":"a"},"z":1},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        (r#"with(.a; (select(key == "a") | .k = 1) | .z = 1)"#, r#"{"a":{"n":1,"l":[1,2],"o":{"r":5},"k":1,"z":1},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        (r#"with(.a; (select(key == "w") | .k = 1) | .z = 1)"#, r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.a; (.o | .k = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5,"k":"o","z":1}},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        (r#"with(.a; (.o | select(key == "o") | .r = 1) | .z = 1)"#, r#"{"a":{"n":1,"l":[1,2],"o":{"r":1,"z":1}},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.w; (.k = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5},"k":"w","z":1},"w":{"n":1,"l":[1,2],"o":{"r":5},"k":"w","z":1}}"#),
        ("with(.w; (.k |= path) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5},"k":["t","k"],"z":1},"w":{"n":1,"l":[1,2],"o":{"r":5},"k":["t","k"],"z":1}}"#),
        ("with(.w; (.k = path) | length)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5},"k":["w"]},"w":{"n":1,"l":[1,2],"o":{"r":5},"k":["w"]}}"#),
        ("with(.w; (.k = key | .n) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5},"k":"w"},"w":{"n":1,"l":[1,2],"o":{"r":5},"k":"w"}}"#),
        ("with(.w; (.k = key | .m = path) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5},"k":"w","m":["w"],"z":1},"w":{"n":1,"l":[1,2],"o":{"r":5},"k":"w","m":["w"],"z":1}}"#),
        ("with(.w; (.o.r = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":"w"},"z":1},"w":{"n":1,"l":[1,2],"o":{"r":"w"},"z":1}}"#),
        (r#"with(.w; (select(key == "a") | .k = 1) | .z = 1)"#, r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        (r#"with(.w; (select(key == "w") | .k = 1) | .z = 1)"#, r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5},"k":1,"z":1},"w":{"n":1,"l":[1,2],"o":{"r":5},"k":1,"z":1}}"#),
        ("with(.w; (.o | .k = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5,"k":"o","z":1}},"w":{"n":1,"l":[1,2],"o":{"r":5,"k":"o","z":1}}}"#),
        (r#"with(.w; (.o | select(key == "o") | .r = 1) | .z = 1)"#, r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":1,"z":1}},"w":{"n":1,"l":[1,2],"o":{"r":1,"z":1}}}"#),
        ("with(.a; (select(.n == 1) | .k = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5},"k":"a","z":1},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.a; (select(.n == 2) | .k = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
        ("with(.w; (select(.n == 1) | .k = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5},"k":"w","z":1},"w":{"n":1,"l":[1,2],"o":{"r":5},"k":"w","z":1}}"#),
        ("with(.w; (select(.n == 2) | .k = key) | .z = 1)", r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}},"t":{"n":1,"l":[1,2],"o":{"r":5}},"w":{"n":1,"l":[1,2],"o":{"r":5}}}"#),
    ];
    check(doc, rows)
}
