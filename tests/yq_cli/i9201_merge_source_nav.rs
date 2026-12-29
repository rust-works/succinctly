//! #9201: a variable bound to a node with a `<<` merge follows a write made after the filter has
//! stepped into the merge source, or a part of the document that holds it. Every expected output
//! was captured live from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "base: &b {img: x, env: {A: 1}}\nweb: {<<: *b, port: 80}\nz: 0\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((code, out.as_str()), (0, want), "{filter} over {doc}");
    }
    Ok(())
}

#[test]
fn test_9201_a_write_in_the_merge_source_shows_in_the_variable() -> Result<()> {
    check(
        DOC,
        &[
            (r#".web as $v | .base | .img = "n" | $v.img"#, "\"n\"\n"),
            (
                r#".web as $v | .base | .img = "n" | $v"#,
                "{\"img\":\"n\",\"env\":{\"A\":1},\"port\":80}\n",
            ),
            (".web as $v | .base | .env.A = 7 | $v.env.A", "7\n"),
            (
                ".web as $v | .base | del(.img) | $v",
                "{\"env\":{\"A\":1},\"port\":80}\n",
            ),
            (
                r#".web as $v | .base | . = {"img": "q"} | $v"#,
                "{\"img\":\"q\",\"port\":80}\n",
            ),
            (
                r#".web as $v | .base | .img = "n" | .img = "k" | $v.img"#,
                "\"k\"\n",
            ),
            (
                r#".web as $v | .base.img = "n" | .base | .img = "k" | $v.img"#,
                "\"k\"\n",
            ),
            (r#". as $v | .base | .img = "n" | $v.web.img"#, "\"n\"\n"),
            // What the write does not reach, and a variable that is the source itself.
            (r#".web as $v | .base | .img = "n" | $v.port"#, "80\n"),
            (".web as $v | .z | . = 1 | $v.img", "\"x\"\n"),
            (r#".base as $v | .base | .img = "n" | $v.img"#, "\"x\"\n"),
        ],
    )?;
    let (out, code) = run_yq_stdin(r#".web as $v | .base | .img = "n" | $v.img"#, DOC, &[])?;
    assert_eq!((code, out.as_str()), (0, "n\n"));
    Ok(())
}

#[test]
fn test_9201_a_source_below_the_stage_and_several_sources() -> Result<()> {
    check(
        "l:\n  - &i {p: 1}\n  - {<<: *i, q: 2}\n",
        &[
            (".l[1] as $v | .l[0] | .p = 7 | $v", "{\"p\":7,\"q\":2}\n"),
            (".l[1] as $v | .l | .[0].p = 7 | $v.p", "7\n"),
            (".l[1] as $v | .l | del(.[0].p) | $v", "{\"q\":2}\n"),
        ],
    )?;
    check(
        "a: &a {p: 1, q: 2}\nb: &b {r: 3}\nd: {<<: [*a, *b], q: 9}\n",
        &[
            (".d as $v | .a | .p = 7 | $v", "{\"r\":3,\"p\":7,\"q\":9}\n"),
            (".d as $v | .b | .r = 7 | $v", "{\"r\":7,\"p\":1,\"q\":9}\n"),
            (".d as $v | .a | .q = 7 | $v", "{\"r\":3,\"p\":1,\"q\":9}\n"),
        ],
    )
}

/// A key in both sources reads the first one's, so a write to the second does not show.
#[test]
fn test_9201_a_key_in_several_sources_keeps_the_first_one() -> Result<()> {
    check(
        "a: &a {p: 1, q: 2}\nb: &b {p: 5, r: 3}\nd: {<<: [*a, *b], q: 9}\n",
        &[
            (".d as $v | .b | .p = 7 | $v", "{\"p\":1,\"r\":3,\"q\":9}\n"),
            (".d as $v | .b | del(.p) | $v.p", "1\n"),
            (".d as $v | .a | .q = 7 | $v", "{\"p\":1,\"r\":3,\"q\":9}\n"),
        ],
    )
}

/// `.svcs` holds a `base` of its own, which is not the `base` that `.w` merges.
#[test]
fn test_9201_a_source_of_the_same_name_in_the_stage_is_another_node() -> Result<()> {
    check(
        "base: &o {p: 0}\nw: {<<: *o}\nsvcs: {base: &i {p: 1}, web: {<<: *i, q: 2}}\n",
        &[
            (".svcs.web as $v | .svcs | .base.p = 7 | $v.p", "7\n"),
            (".svcs.web as $v | .svcs | .base | .p = 7 | $v.p", "7\n"),
            (".svcs.web as $v | .svcs | del(.base.p) | $v", "{\"q\":2}\n"),
            (".w as $v | .svcs | .base.p = 7 | $v.p", "0\n"),
            (".svcs.web as $v | .base | .p = 7 | $v.p", "1\n"),
            (
                ".svcs.web as $v | .w as $u | .svcs | .base.p = 7 | [$v.p, $u.p]",
                "[7,0]\n",
            ),
        ],
    )?;
    // A plain alias in the stage too.
    check(
        "base: &o {p: 0}\nw: {<<: *o}\nsvcs: {base: &i {p: 1}, web: {<<: *i}, api: *i}\n",
        &[
            (".w as $v | .svcs | .base.p = 7 | $v.p", "0\n"),
            (".svcs.web as $v | .svcs | .api.p = 7 | $v.p", "7\n"),
        ],
    )
}
