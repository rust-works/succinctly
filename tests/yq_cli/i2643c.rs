//! #2643: `del($y)` inside `P |= ...` or `with(P; ...)` when `$y`'s live slot lies outside `P`.
//! Every expectation was captured live from pinned yq v4.53.3 and `/usr/bin/jq` 1.7.1.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const MAP: &str = "a: {b: 1}\nc: {b: 2}\n";
const MAP_J: &str = r#"{"a":{"b":1},"c":{"b":2}}"#;
const DEL_A: &str = r#"{"c":{"b":2}}"#;
const ARR: &str = "a: [1, 2, 3]\nc: 4\n";
const ARR4: &str = "a: [1, 2, 3, 4]\nc: 9\n";
const ANC: &str = "a: &anc {b: 1}\nd: *anc\nc: {b: 2}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(f: &str, d: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(f, d, JSON)
}

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.trim_end(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn del_bound_var_outside_update_target_2643() -> Result<()> {
    let c1 = r#"{"a":{"b":1},"c":1}"#;
    let miss = r#"{"c":{"b":2},"missing":null}"#;
    check(
        MAP,
        &[
            (".a as $y | .c |= del($y)", DEL_A),
            (".a as $y | .c |= (del($y))", DEL_A),
            (".a.b as $y | .c |= del($y)", r#"{"a":{},"c":{"b":2}}"#),
            (".a as $y | .a.b |= (del($y) | . = 9)", DEL_A),
            (".a as $y | .c |= (del($y) | .b = 9)", r#"{"c":{"b":9}}"#),
            (".a as $y | .c |= (del($y) | select(false))", DEL_A),
            (".a as $y | .c |= (select(false) | del($y))", DEL_A),
            (".a as $y | .c |= (del($y) | $y)", r#"{"c":{"b":1}}"#),
            (".a as $y | .c |= del($y, $y)", DEL_A),
            (".a as $y | .c |= (.b |= del($y))", DEL_A),
            (".a as $y | .c |= (del($y) | .b |= del($y))", DEL_A),
            (".a as $y | .c |= (select(false) | .b |= del($y))", MAP_J),
            (".a as $y | .c |= (. = 1 | .b |= del($y))", c1),
            (".a as $y | .c |= del($y, 1)", MAP_J),
            (".a as $y | .c |= del(1, $y)", DEL_A),
            (". as $r | .a as $y | .c |= del($y, $r)", MAP_J),
            (". as $r | .a as $y | .c |= del($r, $y)", DEL_A),
            (".a as $y | .missing |= del($y)", miss),
            (".a as $y | (.c, .a) |= del($y)", DEL_A),
            (".a as $y | del($y) | .a = 3 | .c |= del($y)", DEL_A),
            (".a as $y | with(.c; del($y))", DEL_A),
            (".a as $y | .c |= del($y.b)", MAP_J),
        ],
    )?;
    let de = r#"{"c":{"d":3,"e":4}}"#;
    check(
        "a: {b: 1}\nc: {b: 2, d: 3, e: 4}\n",
        &[
            (".a as $y | .c |= del($y, .b)", de),
            (".a as $y | .c |= del(.b, $y)", de),
            (".a as $y | .c |= del($y, .b, .d)", r#"{"c":{"e":4}}"#),
            (".a as $y | .c |= (del($y) | del(.b))", de),
        ],
    )?;
    check(
        "a: 1\nc: 2\n",
        &[
            (".a as $y | .c |= (.b |= del($y))", r#"{"a":1,"c":2}"#),
            (".a as $y | .c |= (.[0] |= del($y))", r#"{"a":1,"c":2}"#),
        ],
    )?;
    check(
        "a: 1\nc: null\n",
        &[(".a as $y | .c |= (.b |= del($y))", r#"{"c":{"b":null}}"#)],
    )?;
    check(
        "a: 1\nc: [10, 20]\n",
        &[
            (".a as $y | .c[0:1] |= [$y]", r#"{"a":1,"c":[10,20]}"#),
            (".a as $y | .c |= (.[0] |= del($y))", r#"{"c":[10,20]}"#),
        ],
    )?;
    check(
        "a: 1\nc: 2\nd: 3\n",
        &[
            (".a as $y | .c as $z | .c |= del($y, $z)", r#"{"d":3}"#),
            (".a as $y | .c as $z | .c |= del($z, $y)", r#"{"d":3}"#),
        ],
    )?;
    check(
        "a: {b: 1}\nc: 2\n",
        &[(
            ".a.b as $y | .a = [1, 2] | .c |= del($y)",
            r#"{"a":[1,2],"c":2}"#,
        )],
    )?;
    for f in [
        ".a as $y | .c |= (del($y) | error(\"boom\"))",
        ".a as $y | .c |= (error(\"boom\") | del($y))",
    ] {
        let (out, err, code) = run(f, MAP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (1, "", "Error: boom\n"),
            "{f}"
        );
    }
    Ok(())
}

#[test]
fn del_bound_var_outside_update_target_arrays_2643() -> Result<()> {
    let a9 = r#"{"a":[9,3],"c":4}"#;
    let a3 = r#"{"a":[3],"c":4}"#;
    let a13 = r#"{"a":[13],"c":14}"#;
    let a0 = r#"{"a":[],"c":4}"#;
    let a34 = r#"{"a":[3,4],"c":9}"#;
    let a24 = r#"{"a":[2,4],"c":9}"#;
    check(
        ARR,
        &[
            (".a[0] as $y | .a[1] |= (del($y) | . = 9)", a9),
            (".a[1] as $y | .a[0] |= (del($y) | . = 9)", a9),
            (".a[0] as $y | (.c, .a[1]) |= del($y)", a3),
            (".a[0] as $y | (.c, .a[2]) |= (del($y) | . = . + 10)", a13),
            (".a[0] as $y | del(.a[0]) | del(.a[0]) | .c |= del($y)", a0),
        ],
    )?;
    check(
        ARR4,
        &[
            (".a[0] as $y | .c |= del($y, $y)", r#"{"a":[2,3,4],"c":9}"#),
            (".a[0] as $y | .a[1] as $z | .c |= del($y, $z)", a34),
            (".a[0] as $y | .a[2] as $z | .c |= del($y, $z)", a24),
            (".a[0] as $y | .c |= (del($y) | del($y))", a34),
        ],
    )
}

fn rt(f: &str, doc: &str, exp: &str) -> Result<()> {
    let (out, err, code) = run(f, doc)?;
    assert_eq!((code, out.trim_end(), err.as_str()), (0, exp, ""), "{f}");
    let (yaml, yerr, ycode) = run_yq_stdin_with_stderr(f, doc, &[])?;
    assert_eq!((ycode, yerr.as_str()), (0, ""), "YAML {f}");
    if doc == ANC && f == ".a as $y | .c |= del($y)" {
        assert!(!yaml.contains("*anc"), "ADR-0018 rule 4(a): {yaml:?}");
    }
    let (got, rerr, rcode) = run(".", &yaml)?;
    assert_eq!((rcode, got.trim_end(), rerr.as_str()), (0, exp, ""), "{f}");
    Ok(())
}

#[test]
fn del_bound_var_outside_update_target_anchors_comments_jq_2643() -> Result<()> {
    let p0 = ".a as $y | .c |= del($y)";
    let p1 = ".a as $y | .c |= (del($y) | .b = 9)";
    let p2 = ".a as $y | .d |= (del($y) | . = 9) | .c.b = 99";
    let p3 = ".a[0] as $y | .a[1] as $z | .c |= del($y, $z)";
    let ad = "a: {b: 1}\nc: &anc {b: 2}\nd: *anc\n";
    let mg = "a: {z: 1}\nm: &m {b: 2}\nc: {<<: *m, x: 3}\n";
    let aa = "a: &anc [1, 2, 3, 4]\nd: *anc\nc: 9\n";
    let ac = "a: &anc {b: 1}\nc: *anc\n";
    let ys = "a:\n  - 1 # one\n  - 2 # two\nc: 3 # c\n";
    rt(p0, ANC, r#"{"d":{"b":1},"c":{"b":2}}"#)?;
    rt(
        ".a.b as $y | .c |= del($y)",
        ANC,
        r#"{"a":{},"d":{},"c":{"b":2}}"#,
    )?;
    rt(
        ".d as $y | .c |= del($y)",
        ANC,
        r#"{"a":{"b":1},"c":{"b":2}}"#,
    )?;
    rt(p1, ac, r#"{"c":{"b":9}}"#)?;
    rt(p2, ad, r#"{"c":{"b":99},"d":9}"#)?;
    rt(p1, mg, r#"{"m":{"b":9},"c":{"b":9,"x":3}}"#)?;
    rt(p3, aa, r#"{"a":[3,4],"d":[3,4],"c":9}"#)?;
    let (o, e, c) = run_yq_stdin_with_stderr(p0, "a: 1 # a\nc: 2 # c\n", &[])?;
    assert_eq!((c, o.as_str(), e.as_str()), (0, "c: 2 # c\n", ""));
    let (o, e, c) = run_yq_stdin_with_stderr(".a[0] as $y | .c |= del($y)", ys, &[])?;
    assert_eq!(
        (c, o.as_str(), e.as_str()),
        (0, "a:\n  - 2 # two\nc: 3 # c\n", "")
    );
    for f in [p0, ".a.b as $y | .c |= del($y)", p1] {
        let (out, err, code) = run_jq_stdin_with_stderr(f, MAP_J, &["-c"])?;
        assert_eq!((code, out.as_str()), (5, ""), "{f}: {err}");
        assert!(err.contains("Invalid path expression"), "{f}: {err}");
    }
    Ok(())
}
