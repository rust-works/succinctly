//! #9354: remaining reads after a write through an alias:
//! 1. Negative-index list-item deletions (`del(.common.l[-1]) | [.common, .z]`).
//! 2. Alias-node `length`, `keys`, and `tag` after a write (`.s[].env.X = 9 | .z | length`,
//!    `.s[].env.X = 9 | .z | keys`, `.b.p = 2 | .d | tag`, `del(.d[0]) | .b.p = 2 | .d | tag`).
//! 3. YAML output preserving anchors and flow style (`.l[].X = 9 | (.i, .l[1])`), while keeping
//!    ADR-0018 rule 4(a) sound expansion for a lone alias (`.l[].X = 9 | .l[2]`).
//! 4. Recursive-descent writes (`..`) followed by reads, updating shared nodes once across aliases
//!    and `<<` merge sources.
//!
//! Every expected output is live-verified against pinned `yq` v4.53.3 (except rule 4(a) sound
//! expansion of dangling aliases).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
const DOC_COMMON: &str = "common: &c {X: 1, l: [1, 2, 3]}\ns: [{env: *c}, {env: *c}]\nz: *c\n";
const DOC_TAG: &str = "c: &c [1, 2]\nd: *c\nb: {p: 1}\n";
const DOC_FLOW: &str = "i: &i {X: 1}\nl: [*i, &j {X: 2}, *j]\n";
const DOC_DESCEND: &str = "c: &c {X: 1}\ns: [{e: *c}, {e: *c}]\nz: *c\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.trim_end(), code),
            (*expected, 0),
            "{filter} ({flags:?}) on {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn part1_negative_index_list_item_deletion_updates_aliases_9354() -> Result<()> {
    #[rustfmt::skip]
    let json_rows: &[(&str, &str)] = &[
        ("del(.common.l[-1]) | [.common, .z]", r#"[{"X":1,"l":[1,2]},{"X":1,"l":[1,2]}]"#),
        ("del(.s[0].env.l[-1]) | [.common, .z]", r#"[{"X":1,"l":[1,2]},{"X":1,"l":[1,2]}]"#),
        ("del(.s[].env.l[-1]) | [.common, .z]", r#"[{"X":1,"l":[1,2]},{"X":1,"l":[1,2]}]"#),
        ("del(.common.l[-1]) | .z | length", "0"),
        ("del(.common.l[-1]) | .z | tag", r#""""#),
    ];
    check(JSON, DOC_COMMON, json_rows)?;
    check(
        &[],
        DOC_COMMON,
        &[(
            "del(.common.l[-1]) | [.common, .z]",
            "- &c {X: 1, l: [1, 2]}\n- *c",
        )],
    )
}

#[test]
fn part2_alias_length_keys_and_tag_after_write_9354() -> Result<()> {
    #[rustfmt::skip]
    let common_rows: &[(&str, &str)] = &[
        (".s[].env.X = 9 | .z | length", "0"),
        (".s[].env.X = 9 | .common | length", "2"),
        (".s[].env.X = 9 | .common | keys", r#"["X","l"]"#),
        (".s[].env.X = 9 | .z | tag", r#""""#),
        (".s[].env.X = 9 | .z | alias", r#""c""#),
        (".s[].env.X = 9 | .common | anchor", r#""c""#),
        (".s[].env.X = 9 | select(.z | length == 0) | .common.X", "9"),
        (".s[].env.X = 9 | . | [.common.X, .z.X]", "[9,9]"),
    ];
    check(JSON, DOC_COMMON, common_rows)?;

    let (out, err, code) =
        run_yq_stdin_with_stderr(".s[].env.X = 9 | .z | keys", DOC_COMMON, JSON)?;
    assert_eq!((out.as_str(), code), ("", 1));
    assert!(
        err.contains("cannot get keys of "),
        "expected keys error on alias node, got: {err:?}"
    );

    #[rustfmt::skip]
    let tag_rows: &[(&str, &str)] = &[
        (".b.p = 2 | .d | tag", r#""""#),
        ("del(.d[0]) | .b.p = 2 | .d | tag", r#""""#),
        (".b.p = 2 | .c | tag", r#""!!seq""#),
        (r#".b.p = 2 | select(.d | tag == "") | .d"#, "[1,2]"),
        ("del(.d[0]) | .b.p = 2 | .d | length", "0"),
    ];
    check(JSON, DOC_TAG, tag_rows)?;

    // Stream-context tails stay off the single-document re-index path so `document_index` is kept.
    let mdoc =
        "common: &c {X: 1}\ns: [{env: *c}]\nz: *c\n---\ncommon: &c {X: 2}\ns: [{env: *c}]\nz: *c\n";
    #[rustfmt::skip]
    let stream_rows: &[(&str, &str)] = &[
        (".s[].env.X = 9 | [document_index, .common.X, .z.X]", "[0,9,9]\n[1,9,9]"),
        (".s[].env.X = 9 | select(document_index == 1) | [.common.X, .z.X]", "[]\n[9,9]"),
        (".s[].env.X = 9 | select(document_index == 1) | .common.X", "9"),
    ];
    check(JSON, mdoc, stream_rows)?;

    // Deleting the last key of a merge source drops its empty own `<<` in default-mode JSON.
    let seq_merge = "base: &b {k: 1}\nm: {<<: [*b], z: 3}\n";
    check(
        JSON,
        seq_merge,
        &[(
            "del(.base.k) | (., .m)",
            "{\"base\":{},\"m\":{\"z\":3}}\n{\"z\":3}",
        )],
    )?;

    // Empty-stream prefixes fall back so `[...]` still collects `[]` and side effects run once.
    #[rustfmt::skip]
    let empty_rows: &[(&str, &str)] = &[
        ("select(false) | .s[].env.X = 9 | [.common.X, .z.X]", "[]"),
        ("select(false) | .s[].env.X = 9 | .common.X", ""),
        (r#"select(false) | .s[].env.X = 9 | {"a": .common.X}"#, ""),
        ("del(.) | [.common.X, .z.X]", "[]"),
    ];
    check(JSON, DOC_COMMON, empty_rows)?;

    let (out, err, code) = run_yq_stdin_with_stderr(
        ".s[].env.X = (debug | 9) | [.common.X, .z.X]",
        DOC_COMMON,
        &["--jq-extensions", "-o=json", "-I=0"],
    )?;
    assert_eq!((out.trim_end(), code), ("[9,9]", 0));
    assert_eq!(err.matches("DEBUG:").count(), 1, "stderr: {err:?}");
    Ok(())
}

#[test]
fn part3_yaml_output_keeps_anchors_and_flow_style_9354() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".l[].X = 9 | (.i, .l[1])", "&i {X: 9}\n&j {X: 9}"),
        (".l[].X = 9 | [.i, .l[1], .l[2]]", "- &i {X: 9}\n- &j {X: 9}\n- *j"),
        // ADR-0018 rule 4(a): lone alias expands soundly rather than emitting a dangling `*j`.
        (".l[].X = 9 | .l[2]", "{X: 9}"),
    ];
    check(&[], DOC_FLOW, rows)?;
    check(
        &[],
        DOC_COMMON,
        &[(
            ".s[].env.X = 9 | [.common, .z]",
            "- &c {X: 9, l: [1, 2, 3]}\n- *c",
        )],
    )
}

#[test]
fn part4_recursive_descent_writes_update_shared_nodes_once_9354() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#"(.c | .. | select(tag == "!!int")) = 9 | [.c.X, .z.X]"#, "[9,9]"),
        (r#"(.c | .. | select(tag == "!!int")) += 1 | [.c.X, .z.X]"#, "[2,2]"),
        (r#"(.. | select(tag == "!!int")) += 1 | [.c.X, .z.X]"#, "[2,2]"),
        (r#"(.. | select(tag == "!!int")) = 9 | [.c.X, .z.X]"#, "[9,9]"),
        (r#"(.s | .. | select(tag == "!!int")) += 1 | [.c.X, .z.X]"#, "[1,1]"),
        (r#"(.z | .. | select(tag == "!!int")) += 1 | [.c.X, .z.X]"#, "[1,1]"),
        (r#"(.. | select(tag == "!!int")) |= . + 1 | [.c.X, .z.X]"#, "[2,2]"),
    ];
    check(JSON, DOC_DESCEND, rows)?;
    check(
        &[],
        DOC_DESCEND,
        &[(
            r#"(.c | .. | select(tag == "!!int")) += 1 | [.c, .z]"#,
            "- &c {X: 2}\n- *c",
        )],
    )?;

    // Nested alias inside an anchored mapping: `..` stops at `*a`.
    let nested = "a: &a {n: 1}\nc: &c {X: 1, p: *a}\nz: *c\n";
    check(
        JSON,
        nested,
        &[
            (
                r#"(.c | .. | select(tag == "!!int")) += 1 | [.a.n, .c.X, .z.X, .z.p.n]"#,
                "[1,2,2,1]",
            ),
            (
                r#"(.. | select(tag == "!!int")) += 1 | [.a.n, .c.X, .z.X, .z.p.n]"#,
                "[2,2,2,2]",
            ),
        ],
    )?;

    // Merge keys (`<<`): `..` skips merged members so shared sources update once across
    // single/multi-source, nested, inline, and local-key-before/after merge shapes.
    let merged = "a: &a {k: 2}\nb: {<<: *a, z: 10}\n";
    #[rustfmt::skip]
    let merged_rows: &[(&str, &str)] = &[
        (r#"(.. | select(tag == "!!int")) += 1 | [.a.k, .b.k, .b.z]"#, "[3,3,11]"),
        (r#"(.b | .. | select(tag == "!!int")) += 1 | [.a.k, .b.k, .b.z]"#, "[2,2,11]"),
        (r#"(.a | .. | select(tag == "!!int")) += 1 | [.a.k, .b.k, .b.z]"#, "[3,3,10]"),
        (r#"(.. | select(tag == "!!int")) |= . + 1 | [.a.k, .b.k, .b.z]"#, "[3,3,11]"),
    ];
    check(JSON, merged, merged_rows)?;

    let spec = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];
    let multi = "a: &a {k: 2, p: 3}\nb: &b {k: 20, q: 4}\nc: {<<: [*a, *b], z: 10}\n";
    let multi_q = r#"(.. | select(tag == "!!int")) += 1 | [.a.k, .b.k, .a.p, .c.k, .c.p, .c.z]"#;
    check(JSON, multi, &[(multi_q, "[3,21,4,21,4,11]")])?;
    check(spec, multi, &[(multi_q, "[3,21,4,3,4,11]")])?;

    let local_before = "a: &a {k: 2}\nb: {k: 10, <<: *a}\n";
    let local_q = r#"(.. | select(tag == "!!int")) += 1 | [.a.k, .b.k]"#;
    check(JSON, local_before, &[(local_q, "[3,3]")])?;
    check(spec, local_before, &[(local_q, "[3,11]")])?;

    let local_after = "a: &a {k: 2}\nb: {<<: *a, k: 10}\n";
    #[rustfmt::skip]
    let after_rows: &[(&str, &str)] = &[
        (local_q, "[3,11]"),
        (r#"(.b | .. | select(tag == "!!int")) += 1 | [.a.k, .b.k]"#, "[2,11]"),
    ];
    check(JSON, local_after, after_rows)?;

    let inline_merge = "x: &x 1\ny: *x\nb: {<<: {k: 2}, z: 10}\n";
    check(
        JSON,
        inline_merge,
        &[(
            r#"(.. | select(tag == "!!int")) += 1 | [.b.k, .b.z]"#,
            "[3,11]",
        )],
    )?;

    let nested_merge = "a: &a {k: 2}\nm: &m {<<: *a, p: 5}\nb: {<<: *m, z: 10}\n";
    check(
        JSON,
        nested_merge,
        &[(
            r#"(.. | select(tag == "!!int")) += 1 | [.a.k, .m.k, .m.p, .b.k, .b.p, .b.z]"#,
            "[3,3,6,3,6,11]",
        )],
    )?;

    // Explicit step through an alias into a merging mapping still skips its merged keys.
    let aliased_merge = "a: &a {k: 2}\nb: &b {m: {<<: *a, z: 10}}\nc: *b\n";
    check(
        JSON,
        aliased_merge,
        &[(
            r#"(.c.m | .. | select(tag == "!!int")) += 1 | [.a.k, .b.m.k, .b.m.z, .c.m.z]"#,
            "[2,2,11,11]",
        )],
    )
}
