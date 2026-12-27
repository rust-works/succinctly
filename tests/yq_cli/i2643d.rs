//! #2643: vivifying an absent prefix before a variable-rooted write target in yq mode
//! (`(.a as $y | .c | $y.b) = 5` creates `c: null`), plus collection transforms after `$x` in
//! `del(...)` and re-bound `$x | <transform>` slots (`.a as $x | del($x | reverse)`,
//! `.a as $x | ($x | reverse) as $y | del($y)`).
//!
//! Every expectation below was captured live from pinned `yq` v4.53.3 (`-o=json -I=0`, plus
//! default YAML for comments/aliases) and `/usr/bin/jq` 1.7.1 for jq mode.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const DOC: &str = "a: {b: 1}\n";
const DOC_C: &str = r#"{"a":{"b":1},"c":null}"#;
const DOC_CD: &str = r#"{"a":{"b":1},"c":{"d":null}}"#;
const DOC_C_D5: &str = r#"{"a":{"b":1},"c":{"d":5}}"#;
const DOC_ARR: &str = "a: [1, 2]\n";
const DOC_ARR_C: &str = r#"{"a":[1,2],"c":null}"#;
const DOC_ARR3: &str = "a: [3, 1, 2]\nc: 9\n";
const NO_A: &str = r#"{"c":9}"#;
const JSON: &[&str] = &["-o=json", "-I=0"];
const JQ_EXT: &[&str] = &["-o=json", "-I=0", "--jq-extensions"];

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
fn var_write_vivifies_absent_prefix_2643() -> Result<()> {
    let a = r#"{"a":{"b":1}}"#;
    let ax = r#"{"a":{"b":1,"x":null}}"#;
    let am = r#"{"a":{"b":1,"missing":null}}"#;
    let am_a = r#"{"a":{"b":1,"missing":[]}}"#;
    let c2 = r#"{"a":{"b":1},"c":[null,null]}"#;
    let c_dn = r#"{"a":{"b":1},"c":null,"d":null}"#;
    let c_d5 = r#"{"a":{"b":1},"c":null,"d":5}"#;
    let d5_c = r#"{"a":{"b":1},"d":5,"c":null}"#;
    let mx = r#"{"a":{"b":1},"missing":{"x":[]}}"#;
    let mn = r#"{"a":{"b":1},"missing":null}"#;
    let p_cd = r#"{"a":{"b":1},"p":{"c":null,"d":null}}"#;
    let pc = r#"{"a":{"b":1},"p":{"c":null}}"#;
    let pn = r#"{"a":{"b":1},"p":null}"#;
    let dn = r#"{"a":{"b":1},"d":null}"#;
    let f_seq = "(.a as $y | (.missing | select(false)) // ($y | select(false))) = error(\"boom\")";
    let f_add = "(.a as $y | .a.missing[] | ($y.missing | select(. != null))) += error(\"boom\")";
    let f_sadd = "(.a as $y | (.a.missing | select(false)) // ($y.missing | select(. != null))) += error(\"boom\")";
    check(
        DOC,
        &[
            ("(.a as $y | .c | $y.b) = 5", DOC_C),
            ("(.a as $y | .c | $y.b) |= 5", DOC_C),
            ("(.a as $y | .c | $y.b) += 5", DOC_C),
            ("(.a as $y | .c | $y.b) -= 1", DOC_C),
            ("(.a as $y | .c | $y.b) *= 2", DOC_C),
            ("(.a as $y | .c | $y.b) = .c", DOC_C),
            ("(.a as $y | .c.d | $y.b) = 5", DOC_CD),
            ("(.a as $y | .c | $y) = 5", DOC_C),
            (".a as $y | (.c | $y.b) = 5", DOC_C),
            (".a as $y | (select(false) as $y | .c | $y.b) = 5", DOC_C),
            ("(.a as $y | .c[1] | $y.b) = 5", c2),
            ("(.a as $y | (.c, .d) | $y.b) = 5", c_dn),
            ("(.a as $y | .c | select(false) | $y.b) = 5", DOC_C),
            ("(.a as $y | .c[] | $y.b) = 5", r#"{"a":{"b":1},"c":[]}"#),
            ("(.a as $y | .missing | .x[] | $y.b) = 5", mx),
            ("(.a as $y | .p | ((.c, .d) | $y.b)) = 5", p_cd),
            ("(.a as $y | .p | ((1 | select(false)) | $y.b)) = 5", pn),
            ("(.a as $y | .p | ([1, 2] | .[0]) | $y.b) = 5", pn),
            ("(.a as $y | .c | 1 | $y.b) = 5", DOC_C),
            ("(.a as $y | .c | length | $y.b) = 5", DOC_C),
            ("(.a as $y | (.c | 1, .d) | $y.b) = 5", c_dn),
            ("(.a as $y | (.c | 1) | ($y.b, $y.b)) = 5", DOC_C),
            ("(.a as $y | .c | 1 | $y.missing) = error(\"boom\")", DOC_C),
            ("(.a as $y | .c | $y | select(false) | parent) = 5", DOC_C),
            ("(.a as $y | (.a.b | parent) | $y.b) = 5", a),
            ("(.a as $y | .a | ((.b | parent), .x) | $y.b) = 5", ax),
            ("(.a as $y | (.p.c | parent) | $y.b) = 5", pc),
            ("(.a as $y | (.p.c | parent(2)) | $y.b) = 5", pc),
            ("(.a as $y | ([1, 2] | .[0]) | $y.b) = 5", a),
            ("((.a as $y | .c | $y.b), .d) = 5", c_d5),
            ("(.d, (.a as $y | .c | $y.b)) = 5", d5_c),
            ("(.a as $y | .c | ($y, .d)) = 5", DOC_C_D5),
            ("(.a as $y | .c | ($y.b // .d)) = 5", DOC_C),
            ("(.a as $y | .c | ($y.missing // .d)) = 5", DOC_C_D5),
            ("((.a as $y | .c | $y.b), (.d | select(true))) = 5", c_d5),
            ("((.a as $y | .c | $y.b) // (.d | select(true))) = 5", DOC_C),
            ("(.a as $y | .c | $y.missing) = error(\"boom\")", DOC_C),
            (f_seq, mn),
            (f_add, am_a),
            (f_sadd, am),
            ("del(.a as $y | .c | $y.b)", a),
            ("sort_keys(.a as $y | .c | $y.b)", a),
            ("(.a as $y | .c as $z | .d | $y.b) = 5", dn),
        ],
    )?;
    let ap = r#"{"a":{"b":1},"arr":[0,null,null]}"#;
    let kd5 = r#"{"a":{"b":1},"k":"b","c":{"d":5}}"#;
    let da0 = "a: {b: 1}\narr: [0]\n";
    let dk = "a: {b: 1}\nk: b\n";
    let da = DOC_ARR;
    let dc = DOC_ARR_C;
    for (doc, f, exp) in [
        (da0, "(.a as $y | .arr[2] | $y.b) = 5", ap),
        (da0, "(.a as $y | .arr[2] | $y.b) |= 5", ap),
        (da, "(.a as $y | .c | $y[0]) = 5", dc),
        (da, "(.a as $y | .c | $y[1:]) = 5", dc),
        (da, "(.a as $y | (.c | select(false)) | $y[-5]) = 5", dc),
        (dk, "(.a as $y | .c | ($y[.k], .d)) = 5", kd5),
        (
            "a: {b: 1}\nc: 2\n",
            "(.a as $y | .c.d | $y.b) = 5",
            r#"{"a":{"b":1},"c":2}"#,
        ),
        (
            "a: [1, 2]\nc: 2\n",
            "(.a as $y | .c.d | $y[-5]) = 5",
            r#"{"a":[1,2],"c":2}"#,
        ),
    ] {
        check(doc, &[(f, exp)])?;
    }
    let (out, err, code) = run_yq_stdin_with_stderr("(.a as $y | .c | $y.b) //= 5", DOC, JQ_EXT)?;
    assert_eq!((code, out.trim_end(), err.as_str()), (0, DOC_C, ""));
    Ok(())
}

#[test]
fn var_write_vivify_errors_comments_aliases_2643() -> Result<()> {
    let boom = "Error: boom\n";
    let oob = "Error: index [-5] out of range, array size is 2\n";
    let e_arr = "(.a as $y | (.c | error(\"boom\")) | $y[-5]) = 5";
    let e_untr = "(.a as $y | ([1, 2] | .[0] | error(\"boom\")) | $y.b) = 5";
    let e_pass2 = "(.a as $y | .a.missing | $y.missing) = error(\"boom\")";
    let e_alt2 = "(.a as $y | (.a.missing | select(false)) // $y.missing) = error(\"boom\")";
    for (filter, doc, expected_err) in [
        ("(.a as $y | .c | $y.b) = error(\"boom\")", DOC, boom),
        ("(.a as $y | .c | $y.b) |= error(\"boom\")", DOC, boom),
        ("(.a as $y | (.c, .d) | $y.b) |= error(\"boom\")", DOC, boom),
        ("(.a as $y | (.c | error(\"boom\")) | $y.b) = 5", DOC, boom),
        (e_arr, DOC_ARR, boom),
        (e_untr, DOC, boom),
        (e_pass2, DOC, boom),
        (e_alt2, DOC, boom),
        ("(.a as $y | .c | $y[-5]) = 5", DOC_ARR, oob),
    ] {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (1, "", expected_err),
            "{filter}"
        );
    }
    let (out, err, code) = run("(.a as $y | .c | $y.b) -= \"bad\"", DOC)?;
    assert_eq!((code, out.as_str()), (1, ""));
    assert_ne!(err, "");

    let (out, err, code) =
        run_yq_stdin_with_stderr("(.a as $y | .c | $y.b) = 5", "# top\na: {b: 1} # a\n", &[])?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "# top\na: {b: 1} # a\nc: null\n", "")
    );

    let anc = "a: &anc {b: 1}\nd: *anc\n";
    let exp = r#"{"a":{"b":1,"x":null},"d":{"b":1,"x":null}}"#;
    check(
        anc,
        &[
            ("(.a as $y | .d.x | $y.b) = 5", exp),
            ("(.a as $y | .d.x | $y.b) |= 5", exp),
        ],
    )?;
    let (yaml, yerr, ycode) = run_yq_stdin_with_stderr("(.a as $y | .d.x | $y.b) = 5", anc, &[])?;
    assert_eq!((ycode, yerr.as_str()), (0, ""));
    let (rt, rerr, rcode) = run(".", &yaml)?;
    assert_eq!((rcode, rt.trim_end(), rerr.as_str()), (0, exp, ""));
    Ok(())
}

#[test]
fn del_bound_var_collection_transforms_and_jq_controls_2643() -> Result<()> {
    let sa = r#"{"a":[3,1,2],"c":9}"#;
    let sm = r#"{"a":{"b":1,"d":2},"c":9}"#;
    let dm = "a: {b: 1, d: 2}\nc: 9\n";
    let dao = "a: [{k: 2}, {k: 1}]\nc: 9\n";
    let de = "a: [{key: x, value: 1}]\nc: 9\n";
    let da = DOC_ARR3;
    for (doc, f, exp) in [
        (da, ".a as $x | del($x | reverse)", NO_A),
        (da, ".a as $x | del($x | sort)", NO_A),
        (da, ".a as $x | del($x | unique)", NO_A),
        (da, ".a as $x | del($x | reverse | .[0])", sa),
        (da, ".a as $x | del($x | reverse | .[0] | parent)", NO_A),
        (da, ".a as $x | del($x | keys)", sa),
        (da, "(.a | reverse) as $x | del($x)", NO_A),
        (da, "(.a[1:] | reverse) as $y | del($y)", NO_A),
        (da, ".a as $x | ($x | reverse) as $y | del($y)", NO_A),
        (da, ".a as $x | ($x | keys) as $y | del($y)", sa),
        (da, ".a as $x | ($x | reverse | .[0]) as $y | del($y)", sa),
        (dm, ".a as $x | del($x | to_entries)", NO_A),
        (dm, ".a as $x | del($x | pick([\"b\"]))", NO_A),
        (dm, ".a as $x | del($x | omit([\"b\"]))", NO_A),
        (dm, ".a as $x | del($x | with_entries(.value += 1))", sm),
        (dm, ".a as $x | ($x | to_entries) as $y | del($y)", NO_A),
        (dao, ".a as $x | del($x | sort_by(.k))", NO_A),
        (dao, ".a as $x | del($x | unique_by(.k))", NO_A),
        (dao, ".a as $x | del($x | group_by(.k))", NO_A),
        (dao, ".a as $x | ($x | sort_by(.k)) as $y | del($y)", NO_A),
        (de, ".a as $x | del($x | from_entries)", NO_A),
    ] {
        check(doc, &[(f, exp)])?;
    }
    let (out, err, code) = run(".a as $x | del($x[0] | reverse)", DOC_ARR3)?;
    assert_eq!((code, out.as_str()), (1, ""));
    assert_ne!(err, "");
    for filter in [
        "(.a as $y | .c | $y.b) = 5",
        ".a as $x | del($x | reverse)",
        ".a as $x | ($x | reverse) as $y | del($y)",
        "(.a | reverse) as $x | del($x)",
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, sa, &["-c"])?;
        assert_eq!((code, out.as_str()), (5, ""), "{filter}: {err}");
        assert!(err.contains("Invalid path expression"), "{filter}: {err}");
    }
    Ok(())
}
