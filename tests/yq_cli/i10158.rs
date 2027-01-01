//! #10158: a member that `<<` merges in, read through a variable on the right of a write that adds its
//! target, or bound to a second variable (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "c: &c {i: 1, m: {p: 2}}\nw:\n  <<: *c\n  o: 3\nj: {z: 0}\n";

/// What each filter, followed by `then`, prints for [`DOC`].
fn check(then: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let filter = format!("{filter}{then}");
        let out = run_yq_stdin(&filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(out, (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_merged_member_read_through_a_variable_is_written() -> Result<()> {
    check(
        " | .j",
        &[
            (".w as $w | .j.k = $w.i", r#"{"z":0,"k":1}"#),
            (".w as $w | .j.k = $w.m", r#"{"z":0,"k":{"p":2}}"#),
            (".w as $w | .j.k = $w.m.p", r#"{"z":0,"k":2}"#),
            (r#".w as $w | .j.k = $w["i"]"#, r#"{"z":0,"k":1}"#),
            (
                r#""i" as $n | .w as $w | .j.k = $w[$n]"#,
                r#"{"z":0,"k":1}"#,
            ),
            (".w as $w | .j.k += $w.i", r#"{"z":0,"k":1}"#),
            (".w as $w | .j.k = [$w.i, $w.o]", r#"{"z":0,"k":[1,3]}"#),
            (".w as $w | .j.k = [$w[]]", r#"{"z":0,"k":[1,{"p":2},3]}"#),
            (".w as $w | .j.k = ($w.o, $w.i)", r#"{"z":0,"k":1}"#),
            (
                ".w as $w | .j.k = ($w | .)",
                r#"{"z":0,"k":{"i":1,"m":{"p":2},"o":3}}"#,
            ),
            (
                ".w as $w | .j.k = ($w | select(.i == 1) | .o)",
                r#"{"z":0,"k":3}"#,
            ),
            (".w as $w | (.j.z, .j.k) = $w.i", r#"{"z":1,"k":1}"#),
            (
                ". as $d | .j.k = [$d.w.i, $d.w.m.p]",
                r#"{"z":0,"k":[1,2]}"#,
            ),
            (r#"{"a": .w} as $d | .j.k = $d.a.i"#, r#"{"z":0,"k":1}"#),
            (".w as $w | .j.z = 7 | .j.k = $w.i", r#"{"z":7,"k":1}"#),
            (".w as $w | with(.j; .k = $w.i)", r#"{"z":0,"k":1}"#),
            (".w as $w | .j.k = $w.zz", r#"{"z":0,"k":null}"#),
            (".w as $w | .j.z = $w.zz", r#"{"z":0}"#),
            (".w as $w | .j.k = [$w.zz, $w.o]", r#"{"z":0,"k":[3]}"#),
            (
                "5 as $v | .w as $w | $w.zz as $v | .j.k = $v",
                r#"{"z":0,"k":5}"#,
            ),
            (".w as $w | del(.c.i) | .j.k = $w.i", r#"{"z":0,"k":null}"#),
            (
                ".w as $w | del(.c.i) | .j.k = [$w.i, $w.o]",
                r#"{"z":0,"k":[3]}"#,
            ),
            (".w as $w | .c.i = 9 | .j.k = $w.i", r#"{"z":0,"k":9}"#),
            (".w as $w | .w = 7 | .j.k = $w.i", r#"{"z":0,"k":1}"#),
            (".w as $w | .w.q = 7 | .j.k = $w.i", r#"{"z":0,"k":1}"#),
        ],
    )
}

/// yq binds the member as it is then, not the source that holds it.
#[test]
fn a_merged_member_bound_to_a_second_variable_is_that_member() -> Result<()> {
    check(
        " | .j",
        &[
            (".w as $w | $w.i as $u | .j.k = $u", r#"{"z":0,"k":1}"#),
            (".w as $w | $w.i as $u | .j.z = $u", r#"{"z":1}"#),
            (".w as $w | $w.i as $u | .j.k += $u", r#"{"z":0,"k":1}"#),
            (
                ".w as $w | $w.m as $u | .j.k = $u",
                r#"{"z":0,"k":{"p":2}}"#,
            ),
            (".w as $w | $w.m as $u | .j.k = $u.p", r#"{"z":0,"k":2}"#),
            (".w as $w | $w.m as $u | .j.z = [$u]", r#"{"z":[{"p":2}]}"#),
            (". as $d | $d.w.i as $u | .j.k = $u", r#"{"z":0,"k":1}"#),
        ],
    )?;
    check(
        "",
        &[
            (".w as $w | $w.i as $u | .j.z = 5 | $u", "1"),
            (".w as $w | $w.i as $u | .c.i = 9 | $u", "1"),
            (".w as $w | $w.m as $u | .c.m.p = 9 | $u", r#"{"p":2}"#),
        ],
    )
}

#[test]
fn a_merged_member_reaches_yaml_output() -> Result<()> {
    let head = "x-c: &c\n  image: app:1\nservices:\n  web:\n    <<: *c\n    ports: [80]\n  job:\n    cmd: run\n";
    let want = head.replace("<<", "!!merge <<") + "    image: app:1\n";
    for filter in [
        ".services.web as $w | .services.job.image = $w.image",
        ". as $d | .services.job.image = $d.services.web.image",
        ".services.web as $w | $w.image as $i | .services.job.image = $i",
    ] {
        let out = run_yq_stdin(filter, head, &[])?;
        assert_eq!(out, (want.clone(), 0), "{filter}");
    }
    Ok(())
}
