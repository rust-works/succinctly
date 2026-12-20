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
        assert!(
            stderr.contains("cannot pick indices from type"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
