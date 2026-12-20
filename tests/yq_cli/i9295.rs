//! #9295: in a pipe that writes through an alias and then reads (`.l[].X = 9 | [.i.X, .l[].X]`), the
//! reads saw the anchor and its other aliases as they were before the write, unless the write was at
//! one fixed path. yq has one node there, so they see the new value. The same goes for a wildcard
//! (`del(.n.a*)`) and for an update body (`.s |= (.X = 9)`, `with(.s; .X = 9)`).
//!
//! Every row is yq v4.53.3's answer.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_fan_out_write_is_seen_by_the_stages_after_it_9295() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".svcs[].env.X = 9 | (.common.X, .svcs[0].env.X, .z.X)", "9\n9\n9"),
        (".svcs[].env.X += 1 | (.common.X, .svcs[0].env.X, .z.X)", "3\n3\n3"),
        (".svcs[].env.X |= . + 1 | (.common.X, .svcs[0].env.X, .z.X)", "3\n3\n3"),
        ("(.svcs[0], .svcs[1]).env.X = 9 | (.common.X, .svcs[0].env.X, .z.X)", "9\n9\n9"),
        (".svcs[].env.l[0] = 9 | (.common.X, .svcs[0].env.X, .z.X)", "1\n1\n1"),
        (r#"(.svcs[] | select(.n == "two")).env.X = 9 | (.common.X, .svcs[0].env.X, .z.X)"#, "9\n9\n9"),
        (".svcs[0].env.X = 9 | (.common.X, .svcs[0].env.X, .z.X)", "9\n9\n9"),
    ];
    check(JSON, "common: &c {X: 1, l: [1, 2, 3]}\nsvcs:\n  - n: one\n    env: *c\n  - n: two\n    env: *c\n  - n: three\n    env: {X: 5, l: [7, 8]}\nz: *c\n", rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".l[].X = 9 | [.i.X, .l[].X]", "[9,9,9,9]"),
        (".l[].X += 1 | [.z[].X]", "[4,2]"),
        (".z[].X = 9 | (.i, .l[1])", "{\"X\":9}\n{\"X\":9}"),
        (".l[].X |= . * 2 | .l | map(.X)", "[2,8,8]"),
        (r#"with(.z[]; .X += 1) | {"i": .i, "z": .z}"#, r#"{"i":{"X":2},"z":[{"X":3},{"X":2}]}"#),
    ];
    check(
        JSON,
        "i: &i {X: 1}\nl: [*i, &j {X: 2}, *j]\nz: [*j, *i]\n",
        rows,
    )?;
    Ok(())
}

#[test]
fn an_update_body_is_seen_by_the_stages_after_it_9295() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.svcs[]; .env.X = 9) | (.common.X, .svcs[0].env.X, .z.X)", "9\n9\n9"),
        (".svcs[0].env |= (.X = 9) | (.common.X, .svcs[0].env.X, .z.X)", "9\n9\n9"),
        (".svcs[] |= (.env.X += 1) | (.common.X, .svcs[0].env.X, .z.X)", "3\n3\n3"),
        (".svcs[] |= (.env.X = 9 | .env.X += 1) | (.common.X, .svcs[0].env.X, .z.X)", "10\n10\n10"),
        (r#".svcs[] |= (select(.n == "two") | .env.X = 9) | (.common.X, .svcs[0].env.X, .z.X)"#, "9\n9\n9"),
        (".svcs[] |= (.env.X = .n) | (.common.X, .svcs[0].env.X, .z.X)", "\"one\"\n\"one\"\n\"one\""),
        (".svcs[0].env |= (.X = 9) | .z.X += 1 | (.common.X, .svcs[0].env.X, .z.X)", "10\n10\n10"),
    ];
    check(JSON, "common: &c {X: 1, l: [1, 2, 3]}\nsvcs:\n  - n: one\n    env: *c\n  - n: two\n    env: *c\n  - n: three\n    env: {X: 5, l: [7, 8]}\nz: *c\n", rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".f |= (.e = 4) | (.c, .f)", "{\"d\":1,\"e\":4}\n{\"d\":1,\"e\":4}"),
        (r#".f |= (.e = 4) | {"c": .c}"#, r#"{"c":{"d":1,"e":4}}"#),
    ];
    check(JSON, "a: &x 1\nb: *x\nc: &y {d: *x, e: 2}\nf: *y\n", rows)?;
    Ok(())
}

#[test]
fn a_wildcard_write_is_seen_by_the_stages_after_it_9295() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.n.a*) | .m | length", "1"),
        ("del(.n.a*) | [.m]", r#"[{"b":3}]"#),
        ("del(.n[]) | (.m, .k)", "{}\n{}"),
        (r#".n.* = 7 | {"m": .m, "k": .k}"#, r#"{"m":{"a":7,"ab":7,"b":7},"k":{"a":7,"ab":7,"b":7}}"#),
        (".n[] += 1 | [.k.b, .m.ab]", "[4,3]"),
        (".n |= del(.a) | .m | length", "2"),
        (r#".n["a", "b"] = 7 | [.m, .k]"#, r#"[{"a":7,"ab":2,"b":7},{"a":7,"ab":2,"b":7}]"#),
        (r#"del(.n["a", "b"]) | [.m, .k]"#, r#"[{"ab":2},{"ab":2}]"#),
    ];
    check(JSON, "m: &x {a: 1, ab: 2, b: 3}\nn: *x\nk: *x\n", rows)?;
    Ok(())
}

#[test]
fn a_deleted_list_item_is_gone_for_the_stages_after_it_9295() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.l[0]) | .z[0].X = 5 | [.i.X, .l[].X]", "[1,5,5]"),
        ("del(.l[0]) | .z[0].X = 5 | .l | map(.X)", "[5,5]"),
    ];
    check(
        JSON,
        "i: &i {X: 1}\nl: [*i, &j {X: 2}, *j]\nz: [*j, *i]\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".svcs[].env.X = 4 | del(.svcs[0].env.l[0]) | [.common.X, .z.X]", "[4,4]"),
        ("del(.svcs[0].env.l[0]) | [.common.l, .z.l]", "[[2,3],[2,3]]"),
    ];
    check(JSON, "common: &c {X: 1, l: [1, 2, 3]}\nsvcs:\n  - n: one\n    env: *c\n  - n: two\n    env: *c\n  - n: three\n    env: {X: 5, l: [7, 8]}\nz: *c\n", rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.svcs[0].env.l[0]) | [.common, .z]", "- &c {X: 1, l: [2, 3]}\n- *c"),
    ];
    check(&[], "common: &c {X: 1, l: [1, 2, 3]}\nsvcs:\n  - n: one\n    env: *c\n  - n: two\n    env: *c\n  - n: three\n    env: {X: 5, l: [7, 8]}\nz: *c\n", rows)?;
    Ok(())
}

#[test]
fn each_kind_of_read_sees_the_write_9295() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".svcs[].env.X = 9 | [.common.X, .z.X]", "[9,9]"),
        (".svcs[].env.X = 9 | [.svcs[].env.X]", "[9,9,9]"),
        (r#".svcs[].env.X = 9 | {"a": .common, "b": .z}"#, r#"{"a":{"X":9,"l":[1,2,3]},"b":{"X":9,"l":[1,2,3]}}"#),
        (".svcs[].env.X = 9 | .common.X + .z.X", "18"),
        (".svcs[].env.X = 9 | [.common, .z]", r#"[{"X":9,"l":[1,2,3]},{"X":9,"l":[1,2,3]}]"#),
        (".svcs[].env.X = 9 | .svcs | map(.env.X)", "[9,9,9]"),
        (".svcs[].env.X = 9 | (.common, .svcs[2]) | .X", "9\nnull"),
        (".svcs[].env.X = 9 | .common.X as $x | [$x, .z.X]", "[9,9]"),
        (".svcs[].env.X = 9 | .common.X", "9"),
    ];
    check(JSON, "common: &c {X: 1, l: [1, 2, 3]}\nsvcs:\n  - n: one\n    env: *c\n  - n: two\n    env: *c\n  - n: three\n    env: {X: 5, l: [7, 8]}\nz: *c\n", rows)?;
    Ok(())
}

#[test]
fn yaml_output_sees_the_write_too_9295() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".svcs[].env.X = 9 | [.common.X, .z.X]", "- 9\n- 9"),
        ("with(.svcs[]; .env.X = 9) | (.common.X, .svcs[0].env.X, .z.X)", "9\n9\n9"),
        (".svcs[] |= (.env.X += 1) | [.svcs[].env.X]", "- 3\n- 3\n- 6"),
    ];
    check(&[], "common: &c {X: 1, l: [1, 2, 3]}\nsvcs:\n  - n: one\n    env: *c\n  - n: two\n    env: *c\n  - n: three\n    env: {X: 5, l: [7, 8]}\nz: *c\n", rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".l[].X += 1 | [.z[].X]", "- 4\n- 2"),
    ];
    check(
        &[],
        "i: &i {X: 1}\nl: [*i, &j {X: 2}, *j]\nz: [*j, *i]\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.n.a*) | [.k.b, .m.ab]", "- 3\n- null"),
    ];
    check(&[], "m: &x {a: 1, ab: 2, b: 3}\nn: *x\nk: *x\n", rows)?;
    Ok(())
}
