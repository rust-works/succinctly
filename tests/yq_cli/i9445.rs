//! #9445 (Part 1): writes into copied, collected, assigned, and piped-bound alias nodes (yq v4.53.3).
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const BASE: &str = "x: &x {env: {X: 1}}\nsvcs: {a: *x, b: *x}\n";
const MERGE: &str = "x: &x {X: 1}\nsvcs: {a: {<<: *x, Y: 2}, b: *x}\n";
const MERGE_ONLY: &str = "x: &x {X: 1}\nsvcs: {a: {<<: *x, Y: 2}, b: {<<: *x, Z: 3}}\n";
const DEEP: &str = "a: &a {v: 1}\nb: &b {inner: *a}\nsvcs: {p: *b, q: *a}\n";

#[test]
fn copied_collected_assigned_and_bound_alias_writes_match_yq_9445() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (BASE, r#"{"k": .svcs} | .k.a.env.X = 9"#, r#"{"k":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}}"#),
        (BASE, "[.svcs] | .[0].a.env.X = 9", r#"[{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}]"#),
        (BASE, ".svcs as $s | $s | .a.env.X = 9", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}"#),
        (BASE, ".new = .svcs | .new.a.env.X = 9", r#"{"x":{"env":{"X":9}},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}},"new":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}}"#),
        (BASE, r#"{"p": .svcs.a, "q": .svcs.b} | .p.env.X = 9"#, r#"{"p":{"env":{"X":9}},"q":{"env":{"X":9}}}"#),
        (BASE, r#"{"p": .x, "q": .svcs} | .p.env.X = 9"#, r#"{"p":{"env":{"X":9}},"q":{"a":{"env":{"X":1}},"b":{"env":{"X":1}}}}"#),
        (BASE, r#"{"outer": [1, .svcs]} | .outer[1].a.env.X = 9"#, r#"{"outer":[1,{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}]}"#),
        (BASE, "[(1 + 1), .svcs] | .[0] = 5", r#"[5,{"a":{"env":{"X":1}},"b":{"env":{"X":1}}}]"#),
        (BASE, r#"{"k": .svcs, "n": 1} | .k | .a.env.X += 1"#, r#"{"a":{"env":{"X":2}},"b":{"env":{"X":2}}}"#),
        (BASE, r#"{"k": .svcs} | .new = .k | .new.a.env.X = 9"#, r#"{"k":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}},"new":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}}"#),
        (BASE, r#".new = {"k": .svcs} | del(.new.k.a.env.X)"#, r#"{"x":{"env":{}},"svcs":{"a":{"env":{}},"b":{"env":{}}},"new":{"k":{"a":{"env":{}},"b":{"env":{}}}}}"#),
        (BASE, r#"{"k": .svcs} | .k |= explode(.) | .k.a.env.X = 9"#, r#"{"k":{"a":{"env":{"X":9}},"b":{"env":{"X":1}}}}"#),
        (BASE, r#".svcs.a as $a | {"p": $a, "q": .svcs.b} | .p.env.X = 9"#, r#"{"p":{"env":{"X":9}},"q":{"env":{"X":9}}}"#),
        (BASE, r#".svcs as $s | {"k": $s} | .k.a.env.X = 9"#, r#"{"k":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}}"#),
        (BASE, ".svcs as $s | .new = $s | .new.a.env.X = 9", r#"{"x":{"env":{"X":9}},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}},"new":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}}"#),
        (BASE, ".svcs as $s | .x.env.X = 2 | .new = $s | .new.a.env.X = 9", r#"{"x":{"env":{"X":9}},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}},"new":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}}"#),
        (BASE, ".svcs as $s | .new |= $s | .new.a.env.X = 9", r#"{"x":{"env":{"X":9}},"svcs":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}},"new":{"a":{"env":{"X":9}},"b":{"env":{"X":9}}}}"#),
        (MERGE, r#"{"k": .svcs} | .k.a.X = 9"#, r#"{"k":{"a":{"X":9,"Y":2},"b":{"X":9}}}"#),
        (MERGE, "[.svcs] | .[0].a.X = 9", r#"[{"a":{"X":9,"Y":2},"b":{"X":9}}]"#),
        (MERGE, ".svcs as $s | $s | .a.X = 9", r#"{"a":{"X":9,"Y":2},"b":{"X":9}}"#),
        (MERGE, ".new = .svcs | .new.a.X = 9", r#"{"x":{"X":9},"svcs":{"a":{"X":9,"Y":2},"b":{"X":9}},"new":{"a":{"X":9,"Y":2},"b":{"X":9}}}"#),
        (MERGE, r#"{"k": .svcs} | del(.k.a.Y) | .k.a.X = 9"#, r#"{"k":{"a":{"X":9},"b":{"X":9}}}"#),
        (MERGE, r#".new = .svcs | .new = {"a": {"X": 1, "Y": 2}, "b": {"X": 1}} | .new.a.X = 9"#, r#"{"x":{"X":1},"svcs":{"a":{"X":1,"Y":2},"b":{"X":1}},"new":{"a":{"X":9,"Y":2},"b":{"X":1}}}"#),
        (MERGE_ONLY, r#"{"k": .svcs} | .k.a.X = 9"#, r#"{"k":{"a":{"X":9,"Y":2},"b":{"X":9,"Z":3}}}"#),
        (MERGE_ONLY, r#"{"k": .svcs} | .k.b.X = 9"#, r#"{"k":{"a":{"X":9,"Y":2},"b":{"X":9,"Z":3}}}"#),
        (MERGE_ONLY, "[.svcs] | .[0].a.X = 9", r#"[{"a":{"X":9,"Y":2},"b":{"X":9,"Z":3}}]"#),
        (MERGE_ONLY, ".svcs as $s | $s | .a.X = 9", r#"{"a":{"X":9,"Y":2},"b":{"X":9,"Z":3}}"#),
        (MERGE_ONLY, ".new = .svcs | .new.a.X = 9", r#"{"x":{"X":9},"svcs":{"a":{"X":9,"Y":2},"b":{"X":9,"Z":3}},"new":{"a":{"X":9,"Y":2},"b":{"X":9,"Z":3}}}"#),
        (DEEP, r#"{"k": .svcs} | .k.p.inner.v = 9"#, r#"{"k":{"p":{"inner":{"v":9}},"q":{"v":9}}}"#),
        (DEEP, r#"{"p": .svcs.p.inner, "q": .svcs.q} | .p.v = 9"#, r#"{"p":{"v":9},"q":{"v":9}}"#),
        ("y: &y {Y: 1}\nx: &x {inner: *y, Z: 2}\nsvcs: {a: *x, b: *x}\n", ".new = .x | .new.inner.Y = 9", r#"{"y":{"Y":9},"x":{"inner":{"Y":9},"Z":2},"svcs":{"a":{"inner":{"Y":9},"Z":2},"b":{"inner":{"Y":9},"Z":2}},"new":{"inner":{"Y":9},"Z":2}}"#),
        ("a: &a {v: 1}\nsvcs: {a: &a2 {v: 2}, b: {p: *a}, c: *a2}\n", r#".svcs.b as $s | .svcs | .out = $s | .out.p.v = 9 | {"a": .a.v, "c": .c.v, "out": .out.p.v}"#, r#"{"a":2,"c":2,"out":9}"#),
    ];
    for (doc, filter, expected) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim(), err.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
