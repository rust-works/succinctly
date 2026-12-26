//! #9201: a variable bound to an alias is the alias, so reading into it or building a value from it
//! after a write reads its anchor as the write left it. Every expected output was captured from yq
//! v4.53.3, except those of the last test, which pin recorded limitations.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str =
    "a: &x [1, 2]\nc: *x\ne: &m {p: 1, q: [4]}\nf: *m\nl: [*x, *m]\ns: &s 1\nt: *s\nz: 0\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9201_a_step_into_the_variable_reads_the_written_anchor() -> Result<()> {
    check(
        DOC,
        &[
            (".c as $v | .a[0] = 7 | $v", "[7,2]\n"),
            (".c as $v | .a[0] = 7 | $v[0]", "7\n"),
            (".c as $v | .a[0] = 7 | $v[]", "7\n2\n"),
            (".c as $v | .a[0] = 7 | $v | .[0]", "7\n"),
            (".c as $v | .c[0] = 7 | $v[0]", "7\n"),
            (".c as $v | .a[0] = 7 | .a[1] = 8 | $v[]", "7\n8\n"),
            (".f as $v | .e.p = 7 | $v.p", "7\n"),
            (".f as $v | .e.q[0] = 7 | $v.q[0]", "7\n"),
            (".c as $v | .a = {\"p\": 1} | $v.p", "1\n"),
            (".c as $v | .a += [3] | $v[2]", "3\n"),
        ],
    )
}

#[test]
fn test_9201_a_value_built_from_the_variable_holds_the_written_anchor() -> Result<()> {
    check(
        DOC,
        &[
            (".c as $v | .a[0] = 7 | [$v]", "[[7,2]]\n"),
            (".c as $v | .a[0] = 7 | {\"k\": $v}", "{\"k\":[7,2]}\n"),
            (".c as $v | .a[0] = 7 | [$v[]]", "[7,2]\n"),
            (".t as $v | .s = 5 | [$v]", "[5]\n"),
            (".c as $v | .a[0] = 7 | $v // 5", "[7,2]\n"),
        ],
    )
}

#[test]
fn test_9201_the_binding_may_come_from_any_alias_node() -> Result<()> {
    check(
        DOC,
        &[
            (".l[0] as $v | .a[0] = 7 | $v[0]", "7\n"),
            (
                ".l[] as $v | .a[0] = 7 | [$v]",
                "[[7,2]]\n[{\"p\":1,\"q\":[4]}]\n",
            ),
            ("(.c | select(true)) as $v | .a[0] = 7 | $v[0]", "7\n"),
            (".c as $v | $v as $w | .a[0] = 7 | $w[0]", "7\n"),
        ],
    )
}

#[test]
fn test_9201_the_link_outlives_a_deletion_and_a_rebound_position() -> Result<()> {
    check(
        DOC,
        &[
            (".f as $v | del(.e.p) | $v.p", "null\n"),
            (".f as $v | del(.s) | .e.p = 5 | $v.p", "5\n"),
            (".c as $v | .c = \"k\" | .a[0] = 7 | $v[0]", "7\n"),
        ],
    )
}

#[test]
fn test_9201_a_variable_that_is_no_alias_keeps_the_bound_value() -> Result<()> {
    check(
        DOC,
        &[
            (".c as $v | $v[0]", "1\n"),
            (".c as $v | .z = 1 | $v[0]", "1\n"),
            (".a as $v | .a[0] = 7 | [$v]", "[[1,2]]\n"),
            (".a as $v | .c[0] = 7 | $v[0]", "1\n"),
            // Computed from the alias, so no alias itself.
            (".c as $v | ($v | length) as $n | .a[0] = 7 | [$n]", "[0]\n"),
        ],
    )
}

#[test]
fn test_9201_a_scope_with_aliases_of_its_own_does_not_answer_for_the_variable() -> Result<()> {
    check(
        "a: &x [1, 2]\nc: *x\ny: &y [5]\nd: {a: *y, b: *y}\n",
        &[
            (".c as $v | .a[0] = 7 | .d | $v", "[7,2]\n"),
            (".c as $v | .a[0] = 7 | .d | [$v]", "[[7,2]]\n"),
            (".c as $v | .a[0] = 7 | .d | $v[0]", "7\n"),
        ],
    )
}

#[test]
fn test_9201_update_body_and_post_navigation_reads_follow_the_written_anchor() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".c as $v | .a[0] = 7 | .z |= $v[0]",
                "{\"a\":[7,2],\"c\":[7,2],\"e\":{\"p\":1,\"q\":[4]},\"f\":{\"p\":1,\"q\":[4]},\"l\":[[7,2],{\"p\":1,\"q\":[4]}],\"s\":1,\"t\":1,\"z\":7}\n",
            ),
            (
                ".c as $v | .a[0] = 7 | .z |= $v",
                "{\"a\":[7,2],\"c\":[7,2],\"e\":{\"p\":1,\"q\":[4]},\"f\":{\"p\":1,\"q\":[4]},\"l\":[[7,2],{\"p\":1,\"q\":[4]}],\"s\":1,\"t\":1,\"z\":[7,2]}\n",
            ),
            (
                ".c as $v | .a[0] = 7 | .z |= ($v | .[0])",
                "{\"a\":[7,2],\"c\":[7,2],\"e\":{\"p\":1,\"q\":[4]},\"f\":{\"p\":1,\"q\":[4]},\"l\":[[7,2],{\"p\":1,\"q\":[4]}],\"s\":1,\"t\":1,\"z\":7}\n",
            ),
            (
                ".c as $v | .a[0] = 7 | .z |= [$v]",
                "{\"a\":[7,2],\"c\":[7,2],\"e\":{\"p\":1,\"q\":[4]},\"f\":{\"p\":1,\"q\":[4]},\"l\":[[7,2],{\"p\":1,\"q\":[4]}],\"s\":1,\"t\":1,\"z\":[[7,2]]}\n",
            ),
            (
                ".c as $v | .a[0] = 7 | .z = $v[0]",
                "{\"a\":[7,2],\"c\":[7,2],\"e\":{\"p\":1,\"q\":[4]},\"f\":{\"p\":1,\"q\":[4]},\"l\":[[7,2],{\"p\":1,\"q\":[4]}],\"s\":1,\"t\":1,\"z\":7}\n",
            ),
            (
                ".c as $v | .a[0] = 7 | with(.z; . = $v[0])",
                "{\"a\":[7,2],\"c\":[7,2],\"e\":{\"p\":1,\"q\":[4]},\"f\":{\"p\":1,\"q\":[4]},\"l\":[[7,2],{\"p\":1,\"q\":[4]}],\"s\":1,\"t\":1,\"z\":7}\n",
            ),
            (".c as $v | .a[0] = 7 | .z | [$v]", "[[7,2]]\n"),
            (".c as $v | .a[0] = 7 | .z | $v", "[7,2]\n"),
            (".c as $v | .a[0] = 7 | .z | $v[0]", "7\n"),
            (".c as $v | .a[0] = 7 | .z | {\"k\": $v}", "{\"k\":[7,2]}\n"),
            (".c as $v | .a[0] = 7 | [1] | [$v]", "[[7,2]]\n"),
            (".c as $v | .a[0] = 7 | [1] | $v", "[7,2]\n"),
            (
                ".c as $v | .a[0] = 7 | .z | $v | [., alias, line, path]",
                "[[7,2],\"x\",2,[\"c\"]]\n",
            ),
            // Mutating the anchor inside its own update body is seen by `$v` in that same body.
            (
                ".c as $v | .a[0] = 7 | .a |= (.[0] = 9 | $v[0])",
                "{\"a\":9,\"c\":9,\"e\":{\"p\":1,\"q\":[4]},\"f\":{\"p\":1,\"q\":[4]},\"l\":[9,{\"p\":1,\"q\":[4]}],\"s\":1,\"t\":1,\"z\":0}\n",
            ),
            // Bound to the anchor itself: stays snapshot `1`.
            (
                ".a as $v | .a[0] = 7 | .z |= $v[0]",
                "{\"a\":[7,2],\"c\":[7,2],\"e\":{\"p\":1,\"q\":[4]},\"f\":{\"p\":1,\"q\":[4]},\"l\":[[7,2],{\"p\":1,\"q\":[4]}],\"s\":1,\"t\":1,\"z\":1}\n",
            ),
            // Anchor deleted before any write: reads bound value `1`.
            (
                ".c as $v | del(.a) | .z |= $v[0]",
                "{\"c\":[1,2],\"e\":{\"p\":1,\"q\":[4]},\"f\":{\"p\":1,\"q\":[4]},\"l\":[[1,2],{\"p\":1,\"q\":[4]}],\"s\":1,\"t\":1,\"z\":1}\n",
            ),
        ],
    )?;
    // Mutating an unrelated nested `.z.a` inside `.z |= (...)` does not disturb `$v[0]`.
    check(
        "a: &x [1, 2]\nc: *x\nz: {a: [3, 4]}\n",
        &[(
            ".c as $v | .a[0] = 7 | .z |= (.a[0] = 9 | $v[0])",
            "{\"a\":[7,2],\"c\":[7,2],\"z\":7}\n",
        )],
    )?;
    // Metadata (`alias`, `line`, `path`) stays intact alongside the written anchor value (#9172).
    check(
        "x: &v 1\na:\n  - 0\n  - &one {p: 1} # line of one\n  - \"dq\"\n  - *v\nb: *v\nc: 1\n",
        &[
            (
                ".b as $s | .x = 9 | $s | [., alias, line, path]",
                "[9,\"v\",7,[\"b\"]]\n",
            ),
            (
                ".b as $s | .c = 9 | $s | [., alias, line, path]",
                "[1,\"v\",7,[\"b\"]]\n",
            ),
        ],
    )
}

#[test]
fn test_9201_stages_run_again_over_an_empty_context_read_what_they_did_before() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".c as $v | select($v[0] == 1) | .a[0] = 7 | .z | select(false) | {\"k\": 5}",
                "{\"k\":5}\n",
            ),
            (
                ".c as $v | .z = 5 | (select($v[0] == 1) | .a[0] = 7 | [.z] | select(.[0] == null)) \
                 as $i ireduce (0; . + 1)",
                "0\n",
            ),
            (
                ".c as $v | .a[0] = 7 | [.z | select($v[0] == 1) | 3]",
                "[3]\n",
            ),
            (
                ".c as $v | .a[0] = 7 | [.z | select($v[0] == 7) | 3]",
                "[3]\n",
            ),
            (
                ".c as $v | .a[0] = 7 | [select($v[0] == 1) | .z = 5 | [3]]",
                "[[]]\n",
            ),
            (". as $v | .a[0] = 7 | $v.c[0]", "7\n"),
        ],
    )
}

#[test]
#[rustfmt::skip]
fn test_9201_anchor_deleted_exploded_or_last_alias_removed() -> Result<()> {
    check(
        DOC,
        &[
            (".c as $v | .a[0] = 7 | del(.a) | $v[0]", "7\n"),
            (".c as $v | .a[0] = 7 | del(.a) | .a = 99 | $v", "[7,2]\n"),
            (".c as $v | .a[0] = 7 | explode(.) | $v[0]", "7\n"),
            (".c as $v | explode(.) | .a[0] = 7 | $v", "[7,2]\n"),
            (".c as $v | .c | explode(.) | .[0] = 8 | $v", "[1,2]\n"),
            (".c as $v | .a[0] = 7 | .c | explode(.) | .[0] = 8 | $v", "[7,2]\n"),
        ],
    )?;
    check(
        "a: &x [1, 2]\nc: *x\nz: 0\n",
        &[
            (".c as $v | .a[0] = 7 | del(.a) | .c[0] = 8 | $v", "[8,2]\n"),
            (".c as $v | .a[0] = 7 | del(.a) | .c = 99 | $v", "[7,2]\n"),
            (".c as $v | del(.a) | .c[0] = 7 | $v", "[7,2]\n"),
            (".c as $v | .a[0] = 7 | del(.a) | del(.c) | .z = 5 | $v", "[7,2]\n"),
            (".c as $v | .a[0] = 7 | .c = 9 | .a[0] = 8 | $v", "[8,2]\n"),
            (".c as $v | del(.c) | .a[0] = 8 | $v", "[8,2]\n"),
            (".c as $v | .a[0] = 7 | explode(.) | .a[0] = 8 | $v", "[8,2]\n"),
            (".c as $v | .a[0] = 7 | del(.a) | explode(.) | .c[0] = 8 | $v", "[7,2]\n"),
        ],
    )?;
    check(
        "a: &x [1, 2]\nl: [*x]\n",
        &[(".l[0] as $v | .l |= map(select(false)) | .a[0] = 8 | $v", "[8,2]\n")],
    )
}

#[test]
#[rustfmt::skip]
fn test_9201_write_below_navigated_stage_and_nested_alias_bindings() -> Result<()> {
    check(
        DOC,
        &[
            (".c as $v | .a | .[0] = 7 | $v[0]", "7\n"),
            (".c as $v | .c | .[0] = 7 | $v[0]", "7\n"),
            (".c as $v | .a | . = 99 | $v", "99\n"),
            (".c as $v | .c | . = 99 | $v", "[1,2]\n"),
            (".c as $v | .l | .[0][0] = 7 | $v[0]", "7\n"),
            (".c as $v | .l | .[0] = 99 | $v", "[1,2]\n"),
            (".c as $v | with(.c; .[0] = 7) | $v[0]", "7\n"),
            (".f as $v | .e | .p = 7 | $v.p", "7\n"),
        ],
    )?;
    check(
        "a: &x [1, 2]\nc: *x\nd: {p: *x, q: [3, *x]}\nr: [*x, {k: *x}]\nz: 0\n",
        &[
            (".d as $v | .a[0] = 7 | $v.p", "[7,2]\n"),
            (".d as $v | .a[0] = 7 | $v", "{\"p\":[7,2],\"q\":[3,[7,2]]}\n"),
            (".d as $v | .a = 5 | $v.p", "5\n"),
            (".r as $v | .a[0] = 7 | $v[1].k[0]", "7\n"),
            (".d as $v | .d.q[0] = 9 | $v.q[0]", "3\n"),
            (".d as $v | .d.p = 9 | $v.p", "[1,2]\n"),
            (".d as $v | .a[0] = 7 | .z |= $v.p[0]", "{\"a\":[7,2],\"c\":[7,2],\"d\":{\"p\":[7,2],\"q\":[3,[7,2]]},\"r\":[[7,2],{\"k\":[7,2]}],\"z\":7}\n"),
            (".d as $v | .a[0] = 7 | .z | $v.p[0]", "7\n"),
            (".d as $v | .a[0] = 7 | del(.a) | $v.p", "[7,2]\n"),
            (".d as $v | .a | .[0] = 7 | $v.p", "[7,2]\n"),
            (".d as $v | .d | .p[0] = 7 | $v.p[0]", "7\n"),
            (".d as $v | .d | .p = 9 | $v.p", "[1,2]\n"),
            (".d as $v | .a[0] = 1 | .z = ($v as $u | select($u.p[0] == 1) | .a[0] = 7 | .z | select(false) | {\"k\": 5}) | .z", "{\"k\":5}\n"),
        ],
    )?;
    check(
        "m: &m {p: 1, q: 2}\nd: {<<: *m, r: 3}\nz: 0\n",
        &[
            (".d as $v | .m.p = 7 | .z | $v.p", "7\n"),
            (".d as $v | del(.m.p) | $v", "{\"q\":2,\"r\":3}\n"),
        ],
    )
}

#[test]
fn test_9201_recorded_limitations() -> Result<()> {
    check(
        DOC,
        &[
            // yq: `7`. Write made after stepping strictly below the anchor.
            (".f as $v | .e.q | .[0] = 7 | $v.q[0]", "4\n"),
            // The variable is read ahead of the write.
            (".c as $v | select($v[0] == 1) | .a[0] = 7 | $v[0]", "1\n"),
            (
                ".c as $v | with(select($v[0] == 1); .a[0] = 7) | $v[0]",
                "1\n",
            ),
        ],
    )?;
    // yq: `[7,2]`. The variable is read ahead of the write, and `.d` has an alias of its own.
    check(
        "a: &x [1, 2]\nc: *x\ny: &y [5]\nd: {a: *y, b: *y}\n",
        &[(".c as $v | .z = $v[1] | .a[0] = 7 | .d | $v", "[5]\n")],
    )
}
