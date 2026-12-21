//! #9498: writes in a `|=` body and post-write reads over mappings holding `<<` (#9394 remainder).
//! Every expected output was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: &x {p: 1}\nm: {n: 3, e: {<<: *x, q: 1}}\nz: *x\n";
const LIST: &str = "x: &x {p: 1}\ny: &y {p: 2, r: 3}\nm: {n: 3, e: {<<: [*x, *y], q: 1}}\nz: *x\n";
const LIST_ARR: &str =
    "x: &x {p: 1}\ny: &y {p: 2, r: 3}\nl:\n  - {e: {<<: [*x, *y], q: 1}}\nz: *x\n";
const FAN_KEYS: &str =
    "x: &x {p: 1}\nl:\n  - {e: {<<: *x}}\n  - {e: {<<: *x}}\nm: {e: {<<: *x}}\nz: *x\n";

/// `(document, filter, args, expected stdout)` captured from yq v4.53.3.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    // 1. *=? after another write in a |= / with body leaves the anchor alone.
    (DOC, r#".m |= (.n = 4 | .e *=? {"p": 5})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"n\":4,\"e\":{\"p\":1,\"q\":1}},\"z\":{\"p\":1}}\n"),
    (DOC, r#".m |= (.n = 4 | .e *=? {"p": 5})"#, &[], "x: &x {p: 1}\nm: {n: 4, e: {!!merge <<: *x, q: 1}}\nz: *x\n"),
    (DOC, r#"with(.m; .n = 4 | .e *=? {"p": 5})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"n\":4,\"e\":{\"p\":1,\"q\":1}},\"z\":{\"p\":1}}\n"),
    (DOC, r#".m |= (.e *= {"p": 5} | .e *=? {"p": 9})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":9}},\"z\":{\"p\":1}}\n"),
    (DOC, r#".m |= (.e.p = 4 | .e *=? {"p": 5})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":4},\"m\":{\"n\":3,\"e\":{\"p\":4,\"q\":1}},\"z\":{\"p\":4}}\n"),
    (DOC, r#".m |= (.e = {"p": 2} | .e *=? {"p": 5})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"p\":5}},\"z\":{\"p\":1}}\n"),
    // 2 & 3. Replacing a merging mapping inside |= clears its `<<` record; self-assigns and merges keep it.
    (DOC, r#"(.m |= (.e = {"p": 5})) | [.. | path]"#, &["-o=json", "-I=0"], "[[],[\"x\"],[\"x\",\"p\"],[\"m\"],[\"m\",\"n\"],[\"m\",\"e\"],[\"m\",\"e\",\"p\"],[\"z\"]]\n"),
    (DOC, r#"(.m |= (.e |= {"p": 5})) | [.. | path]"#, &["-o=json", "-I=0"], "[[],[\"x\"],[\"x\",\"p\"],[\"m\"],[\"m\",\"n\"],[\"m\",\"e\"],[\"m\",\"e\",\"p\"],[\"z\"]]\n"),
    (DOC, r#"(.m |= (.e = {"p": 1})) | [.. | path]"#, &["-o=json", "-I=0"], "[[],[\"x\"],[\"x\",\"p\"],[\"m\"],[\"m\",\"n\"],[\"m\",\"e\"],[\"m\",\"e\",\"p\"],[\"z\"]]\n"),
    (DOC, "(.m |= (.e = .n + 1)) | [.. | path]", &["-o=json", "-I=0"], "[[],[\"x\"],[\"x\",\"p\"],[\"m\"],[\"m\",\"n\"],[\"m\",\"e\"],[\"z\"]]\n"),
    (DOC, "(.m |= (.e = (.n | tostring))) | [.. | path]", &["-o=json", "-I=0"], "[[],[\"x\"],[\"x\",\"p\"],[\"m\"],[\"m\",\"n\"],[\"m\",\"e\"],[\"z\"]]\n"),
    (DOC, ".m.n as $v | (.m |= (.e |= $v)) | [.. | path]", &["-o=json", "-I=0"], "[[],[\"x\"],[\"x\",\"p\"],[\"m\"],[\"m\",\"n\"],[\"m\",\"e\"],[\"z\"]]\n"),
    (DOC, r#".m |= (.e = {"p": 5})"#, &[], "x: &x {p: 1}\nm: {n: 3, e: {p: 5}}\nz: *x\n"),
    (DOC, r#"(.m |= (.e *= {"p": 5})) | [.. | path]"#, &["-o=json", "-I=0"], "[[],[\"x\"],[\"x\",\"p\"],[\"m\"],[\"m\",\"n\"],[\"m\",\"e\"],[\"m\",\"e\",\"<<\"],[\"m\",\"e\",\"q\"],[\"m\",\"e\",\"p\"],[\"z\"]]\n"),
    (DOC, r#"(.m |= (.e = .e * {"p": 5})) | [.. | path]"#, &["-o=json", "-I=0"], "[[],[\"x\"],[\"x\",\"p\"],[\"m\"],[\"m\",\"n\"],[\"m\",\"e\"],[\"m\",\"e\",\"<<\"],[\"m\",\"e\",\"q\"],[\"m\",\"e\",\"p\"],[\"z\"]]\n"),
    (DOC, ". = . | .m.e.p = 9", &["-o=json", "-I=0"], "{\"x\":{\"p\":9},\"m\":{\"n\":3,\"e\":{\"p\":9,\"q\":1}},\"z\":{\"p\":9}}\n"),
    (DOC, ".m = .m | .m.e.p = 9", &["-o=json", "-I=0"], "{\"x\":{\"p\":9},\"m\":{\"n\":3,\"e\":{\"p\":9,\"q\":1}},\"z\":{\"p\":9}}\n"),
    (DOC, r#".m = .m + {"n": 4} | .m.e.p = 9"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":9},\"m\":{\"n\":4,\"e\":{\"p\":9,\"q\":1}},\"z\":{\"p\":9}}\n"),
    (DOC, r#".m = .m * {"n": 4} | .m.e.p = 9"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":9},\"m\":{\"n\":4,\"e\":{\"p\":9,\"q\":1}},\"z\":{\"p\":9}}\n"),
    (DOC, r#"(.m |= (.e = {"p": 5})) | [.. | anchor]"#, &["-o=json", "-I=0"], "[\"\",\"x\",\"\",\"\",\"\",\"\",\"\",\"\"]\n"),
    (DOC, r#"(.m |= (.e |= {"p": 5})) | [.. | anchor]"#, &["-o=json", "-I=0"], "[\"\",\"x\",\"\",\"\",\"\",\"\",\"\",\"\"]\n"),
    // 4. `keys` after a fan-out or mapping update lists `<<` on untouched merges and not on replaced ones.
    (FAN_KEYS, r#"(.l[] |= (.e |= {"p": 5})) | .m.e | keys"#, &["-o=json", "-I=0"], "[\"<<\"]\n"),
    (FAN_KEYS, r#"(.l[] |= (.e |= {"p": 5})) | .l[0].e | keys"#, &["-o=json", "-I=0"], "[\"p\"]\n"),
    (FAN_KEYS, r#"(.l[] |= (.e = {"p": 5})) | .m.e | keys"#, &["-o=json", "-I=0"], "[\"<<\"]\n"),
    (DOC, "(.m.n = 4) | .m.e | keys", &["-o=json", "-I=0"], "[\"<<\",\"q\"]\n"),
    (DOC, r#"(.m |= (.e = {"p": 5})) | .m.e | keys"#, &["-o=json", "-I=0"], "[\"p\"]\n"),
    // 5. Merge list (`<<: [*x, *y]`): traversal reads the last source's written value; rendering keeps the first.
    (LIST, ".m.e.p = 6 | .m.e.p", &["-o=json", "-I=0"], "6\n"),
    (LIST, ".m.e.p = 6 | .m.e | .p", &["-o=json", "-I=0"], "6\n"),
    (LIST, "(.m.e.p = 6 | .m.e.p), .x.p", &["-o=json", "-I=0"], "6\n1\n"),
    (LIST_ARR, ".l[0].e.p = 6 | .l[0].e.p", &["-o=json", "-I=0"], "6\n"),
    (LIST, ".m.e.p = 6 | [.x.p, .y.p, .m.e.p, .z.p]", &["-o=json", "-I=0"], "[1,6,6,1]\n"),
    (LIST, ".m.e.p = 6 | .m.e", &["-o=json", "-I=0"], "{\"p\":1,\"r\":3,\"q\":1}\n"),
    (LIST, r#"(.m |= (.n = 4 | .e *=? {"p": 5} | .e.p = 6)) | [.x.p, .y.p, .m.e.p, .z.p]"#, &["-o=json", "-I=0"], "[1,6,6,1]\n"),
    (LIST, r#".m.e *=? {"p": 5} | .m.e.p"#, &["-o=json", "-I=0"], "2\n"),
    (LIST, r#".m.e *= {"p": 5} | .m.e.p"#, &["-o=json", "-I=0"], "5\n"),
    (LIST, ".m.e.p = 6 | [.x.p, .y.p, .m.e.p, .z.p]", &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"], "[6,2,6,6]\n"),
];

#[test]
fn update_body_and_reads_over_merge_keys_match_yq_9498() -> Result<()> {
    for &(doc, filter, args, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} ({args:?}): {stderr}"
        );
    }
    Ok(())
}

/// 6. Fan-outs wider than 16 targets whose body reads the target still leave the anchor alone.
#[test]
fn wide_fan_out_reading_target_leaves_anchor_alone_9498() -> Result<()> {
    let scalar_doc = format!(
        "x: &x {{p: 1}}\nl:\n{}z: *x\n",
        (0..20)
            .map(|i| format!("  - {{n: {i}, e: {{<<: *x, q: 1}}}}\n"))
            .collect::<String>()
    );
    let obj_doc = format!(
        "x: &x {{p: 1}}\nl:\n{}z: *x\n",
        (0..20)
            .map(|i| format!("  - {{n: {{p: {i}}}, e: {{<<: *x, q: 1}}}}\n"))
            .collect::<String>()
    );
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (&scalar_doc, "(.l[] |= (.e = .n)) | [.x.p, .z.p, .l[0].e, .l[19].e]", "[1,1,0,19]\n"),
        (&obj_doc, "(.l[] |= (.e = .n)) | [.x.p, .z.p, .l[0].e.p, .l[19].e.p]", "[1,1,0,19]\n"),
        (&scalar_doc, r#"(.l[] |= (.e = {"p": .n})) | [.x.p, .z.p, .l[0].e.p, .l[19].e.p]"#, "[1,1,0,19]\n"),
        (&scalar_doc, r#"(.l[] |= (.e *= {"p": .n})) | [.x.p, .z.p, .l[0].e.p, .l[19].e.p]"#, "[1,1,0,19]\n"),
        (&scalar_doc, r#"(.l[] |= (.e *=? {"p": .n})) | [.x.p, .z.p, .l[0].e.p, .l[19].e.p]"#, "[1,1,1,1]\n"),
        (&scalar_doc, "(.l[] |= (.e.p = .n)) | [.x.p, .z.p, .l[0].e.p, .l[19].e.p]", "[0,0,0,0]\n"),
    ];
    for &(doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    Ok(())
}
