//! #9438: `explode` inside subexpressions, navigated subtrees, and merge layouts (live yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const A: &str = "common: &c {X: 1}\nsvcs: {a: {env: *c}, b: {env: *c}}\n";
const A_ARR: &str = "common: &c {X: 1}\nxs: [0, 0]\nsvcs: {a: {env: *c}, b: {env: *c}}\n";
const A_STR: &str = "common: &c {X: \"a\"}\nsvcs: {a: {env: *c}, b: {env: *c}}\n";
const B: &str = "common: &c {X: 1}\nsvcs: {a: {env: {<<: *c, Y: 2}}, b: {env: *c}}\n";
const B3: &str =
    "common: &c {X: 1}\nsvcs: {a: {env: {<<: *c, Y: 2}}, b: {env: *c}, d: {env: *c}}\n";
const B2M: &str = "common: &c {X: 1}\nsvcs: {a: {env: {<<: *c, Y: 2}}, b: {env: {<<: *c, Z: 3}}}\n";
const B3M: &str = "common: &c {X: 1}\nsvcs: {a: {env: {<<: *c, Y: 2}}, b: {env: {<<: *c, Z: 3}}, d: {env: {<<: *c, W: 4}}}\n";
const BM: &str = "c1: &c1 {X: 1}\nc2: &c2 {X: 2}\nsvcs: {a: {env: {<<: [*c1, *c2], Y: 3}}, b: {env: *c1}, d: {env: *c2}}\n";
const C: &str = "i: &i {X: 1}\ncommon: &c {o: *i}\nsvcs: {a: {env: *c}, b: {env: *c}}\n";
const C2: &str = "i: &i {X: 1}\ncommon: &c {o: *i}\nsvcs: {a: {env: *c}, z: *i}\n";
const C3: &str =
    "i: &i {X: 1}\nmid: &m {o: *i}\ncommon: &c {p: *m}\nsvcs: {a: {env: *c}, b: {env: *c}}\n";
const D: &str = "svcs: {a: {env: &c {X: 1}}, b: {env: *c}}\n";
const M_SEL: &str = "common: &c {X: 1}\na: {env: *c}\nm: {n: 1, z: *c}\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn explode_in_subexpr_and_writes_after_explode_match_yq_9438() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (A, "(.svcs.a | explode(.)) as $e | . | .svcs.a.env.X = 9", r#"{"common":{"X":1},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":1}}}}"#),
        (A, "(.svcs.a | explode(.)) as $e | . | .svcs.b.env.X = 9", r#"{"common":{"X":9},"svcs":{"a":{"env":{"X":1}},"b":{"env":{"X":9}}}}"#),
        (A, "(.svcs.a | explode(.)) as $e | . | .svcs.a.env.X = 9 | .k = $e", r#"{"common":{"X":1},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":1}}},"k":{"env":{"X":1}}}"#),
        (A, "select(explode(.svcs.a)) | .svcs.a.env.X = 9", r#"{"common":{"X":1},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":1}}}}"#),
        (A, "select(false or explode(.svcs.a)) | .svcs.a.env.X = 9", r#"{"common":{"X":1},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":1}}}}"#),
        (A, "select(true or explode(.svcs.a)) | .svcs.a.env.X = 9", r#"{"common":{"X":9},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}}"#),
        (A, "(explode(.svcs.a) | select(false)) // . | .svcs.a.env.X = 9", r#"{"common":{"X":1},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":1}}}}"#),
        (A, "(select(false) | explode(.svcs.a)) // . | .svcs.a.env.X = 9", r#"{"common":{"X":9},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}}"#),
        (A, ".k2 += (explode(.) | .svcs.a.env.X) | .svcs.a.env.X += 1", r#"{"common":{"X":1},"svcs":{"a":{"env":{"X":2}},"b":{"env":{"X":1}}},"k2":1}"#),
        (A, ".k2 += (explode(.svcs.a) | .svcs.a.env.X) | .svcs.b.env.X += 1", r#"{"common":{"X":2},"svcs":{"a":{"env":{"X":1}},"b":{"env":{"X":2}}},"k2":1}"#),
        (A, ".k2 = (.svcs.a | explode(.) | .env.X) | .svcs.a.env.X += 1", r#"{"common":{"X":1},"svcs":{"a":{"env":{"X":2}},"b":{"env":{"X":1}}},"k2":1}"#),
        (A, ".k2 = [explode(.svcs.a) | .svcs.a.env.X] | .svcs.a.env.X = 9", r#"{"common":{"X":1},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":1}}},"k2":[1]}"#),
        (A_ARR, ".xs[] = (explode(.svcs.a) | .svcs.a.env.X) | .svcs.a.env.X = 9", r#"{"common":{"X":1},"xs":[1,1],"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":1}}}}"#),
        (A, ".svcs | (.a | explode(.)) as $e | . | .a.env.X = 9", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":1}}}"#),
        (A, ".svcs | select(false or explode(.a)) | .a.env.X = 9", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":1}}}"#),
        (A, ".svcs | .k2 += (explode(.) | .a.env.X) | .a.env.X += 1", r#"{"a":{"env":{"X":2}},"b":{"env":{"X":1}},"k2":1}"#),
        (M_SEL, ".m |= (select(false or explode(.a)) | .z.X = 9) | .a.env.X = 5", r#"{"common":{"X":5},"a":{"env":{"X":5}},"m":{"n":1,"z":{"X":5}}}"#),
        (A_STR, r#"explode(.svcs.a) | .svcs.b.env.X = "b""#, r#"{"common":{"X":"b"},"svcs":{"a":{"env":{"X":"a"}},"b":{"env":{"X":"b"}}}}"#),
        (B, "explode(.svcs.a) | .svcs.a.env.X = 9", r#"{"common":{"X":1},"svcs":{"a":{"env":{"X":9,"Y":2}},"b":{"env":{"X":1}}}}"#),
        (B, "explode(.svcs.a) | .svcs.b.env.X = 9", r#"{"common":{"X":9},"svcs":{"a":{"env":{"X":1,"Y":2}},"b":{"env":{"X":9}}}}"#),
        (B, "explode(.svcs.a) | .common.Z = 3", r#"{"common":{"X":1,"Z":3},"svcs":{"a":{"env":{"X":1,"Y":2}},"b":{"env":{"X":1,"Z":3}}}}"#),
        (B, "explode(.svcs.a) | del(.svcs.b.env.X)", r#"{"common":{},"svcs":{"a":{"env":{"X":1,"Y":2}},"b":{"env":{}}}}"#),
        (B, ".svcs | .a.env.X = 7 | explode(.a)", r#"{"a":{"env":{"X":7,"Y":2}},"b":{"env":{"X":7}}}"#),
        (B, ".n = 1 | .svcs | .a.env.X = 7 | explode(.a)", r#"{"a":{"env":{"X":7,"Y":2}},"b":{"env":{"X":7}}}"#),
        (B, ".svcs | .b.env.Z = 3", r#"{"a":{"env":{"X":1,"Z":3,"Y":2}},"b":{"env":{"X":1,"Z":3}}}"#),
        (B, ".svcs | explode(.a) | .b.env.Z = 3", r#"{"a":{"env":{"X":1,"Y":2}},"b":{"env":{"X":1,"Z":3}}}"#),
        (B, ".svcs | explode(.b) | .a.env.X = 7", r#"{"a":{"env":{"X":7,"Y":2}},"b":{"env":{"X":1}}}"#),
        (B3, ".svcs | explode(.b) | .a.env.X = 7", r#"{"a":{"env":{"X":7,"Y":2}},"b":{"env":{"X":1}},"d":{"env":{"X":7}}}"#),
        (B2M, "explode(.svcs.a) | explode(.svcs.b) | .common.X = 9", r#"{"common":{"X":9},"svcs":{"a":{"env":{"X":1,"Y":2}},"b":{"env":{"X":1,"Z":3}}}}"#),
        (B2M, ".svcs | .a.env.X = 7 | explode(.a) | .a.env.X = 9", r#"{"a":{"env":{"X":9,"Y":2}},"b":{"env":{"X":7,"Z":3}}}"#),
        (B3M, ".svcs | explode(.a) | .b.env.X = 7", r#"{"a":{"env":{"X":1,"Y":2}},"b":{"env":{"X":7,"Z":3}},"d":{"env":{"X":7,"W":4}}}"#),
        (BM, ".svcs | explode(.d) | .b.env.X = 9", r#"{"a":{"env":{"X":9,"Y":3}},"b":{"env":{"X":9}},"d":{"env":{"X":2}}}"#),
        (C, ".svcs | explode(.a) | .a.env.o.X = 4", r#"{"a":{"env":{"o":{"X":4}}},"b":{"env":{"o":{"X":4}}}}"#),
        (C, ".svcs | explode(.) | .a.env.o.X = 4", r#"{"a":{"env":{"o":{"X":4}}},"b":{"env":{"o":{"X":4}}}}"#),
        (C2, ".svcs | explode(.a) | .a.env.o.X = 4", r#"{"a":{"env":{"o":{"X":4}}},"z":{"X":4}}"#),
        (C2, ".svcs | explode(.) | .a.env.o.X = 4", r#"{"a":{"env":{"o":{"X":4}}},"z":{"X":1}}"#),
        (C3, ".svcs | explode(.a) | .a.env.p.o.X = 4", r#"{"a":{"env":{"p":{"o":{"X":4}}}},"b":{"env":{"p":{"o":{"X":4}}}}}"#),
    ];
    assert_rows(rows)
}

/// Permitted rule-4(a)/(b) divergences: yq drops `del` on exploded merges and cycles on self-alias.
#[test]
fn explode_merge_del_and_self_alias_keep_writes_9438() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (B, "explode(.svcs.a) | del(.svcs.a.env.X)", r#"{"common":{"X":1},"svcs":{"a":{"env":{"Y":2}},"b":{"env":{"X":1}}}}"#),
        (D, "explode(.svcs.a) | .svcs.a.env = .svcs.b.env | .svcs.a.env.X = 8", r#"{"svcs":{"a":{"env":{"X":8}},"b":{"env":{"X":8}}}}"#),
    ];
    assert_rows(rows)
}
