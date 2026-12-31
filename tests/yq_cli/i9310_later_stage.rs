//! #9310: a `del` of a mapping's `<<` gives back the mapping's own value also after a write that
//! cannot reach the mapping, and before `sort_keys` or `select`.
//!
//! Captured from the pinned `yq` v4.53.3, except in `not_given_back_yet_9310`, which says how.

use anyhow::Result;

use crate::run_yq_stdin;

const FLOW: &str = "a: &x {p: 1, q: 2}\nm: {p: 9, <<: *x, z: 3}\nb: 0\n";
const SHARED: &str = "b: &v 5\na: &x {p: *v, q: 2}\nm: {p: 9, w: *v, <<: *x}\ns: *v\nn: *x\n";
const ROOT: &str = "a: &x {b: 1}\nb: 9\nc: 0\n<<: *x\n";

/// Each line of `rows` is a filter, ` => `, and its output with a space for each line break.
fn check(doc: &str, rows: &str) -> Result<()> {
    for row in rows.trim().lines() {
        let (filter, want) = row.trim().split_once(" => ").expect("a row");
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        let out = out.trim_end().replace('\n', " ");
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc}");
    }
    Ok(())
}

/// A literal written to a scalar or a new key of the document, also a scalar the merge source
/// shares.
#[test]
fn after_a_write_beside_the_mapping_9310() -> Result<()> {
    check(
        FLOW,
        r#"
        .b = 1 | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3},"b":1}
        .b = 1 | del(.m["<<"]) | .m => {"p":9,"z":3}
        .c = "<<" | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3},"b":0,"c":"<<"}
        .b += 1 | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3},"b":1}
        .b |= 5 | .m |= del(.["<<"]) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3},"b":5}
        (.b = 1) | (del(.m["<<"])) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3},"b":1}
        .b = 1 | select(.b == 1) | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3},"b":1}
        .b = 1 | del(.a) | .c = 2 | del(.m["<<"]) => {"m":{"p":9,"z":3},"b":1,"c":2}
        del(.m["<<"]) | .b = 1 | del(.b) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3}}
        "#,
    )?;
    check(
        SHARED,
        r#"
        .b = 6 | del(.m["<<"]) => {"b":6,"a":{"p":6,"q":2},"m":{"p":9,"w":6},"s":6,"n":{"p":6,"q":2}}
        .s = 6 | del(.m["<<"]) => {"b":5,"a":{"p":5,"q":2},"m":{"p":9,"w":5},"s":6,"n":{"p":5,"q":2}}
        "#,
    )
}

#[test]
fn before_sort_keys_and_select_9310() -> Result<()> {
    check(
        FLOW,
        r#"
        del(.m["<<"]) | sort_keys(.) => {"a":{"p":1,"q":2},"b":0,"m":{"p":9,"z":3}}
        del(.m["<<"]) | sort_keys(.) | .m => {"p":9,"z":3}
        del(.m["<<"]) | sort_keys(..) => {"a":{"p":1,"q":2},"b":0,"m":{"p":9,"z":3}}
        del(.m["<<"]) | sort_keys(.m) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3},"b":0}
        del(.m["<<"]) | .m | sort_keys(.) => {"p":9,"z":3}
        .b = 1 | del(.m["<<"]) | sort_keys(.) | .m => {"p":9,"z":3}
        del(.m["<<"]) | .[] | select(.z == 3) => {"p":9,"z":3}
        del(.m["<<"]) | .m | .. => {"p":9,"z":3} 9 3
        del(.m["<<"]) | (.. | select(. == 1)) = 5 => {"a":{"p":5,"q":2},"m":{"p":9,"z":3},"b":0}
        "#,
    )
}

/// A write that reaches the mapping still stands, whatever was written before it.
#[test]
fn a_write_to_the_mapping_is_not_undone_9310() -> Result<()> {
    check(
        FLOW,
        r#"
        .b = 1 | .m += {"p": 1} | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":1,"z":3},"b":1}
        .b = 1 | explode(.) | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":1,"q":2,"z":3},"b":1}
        "#,
    )
}

/// The own values that yq shows are 9: a write that is not to a scalar of the document, one below a
/// navigation, and any write where the document itself merges.
#[test]
fn not_given_back_yet_9310() -> Result<()> {
    check(
        FLOW,
        r#"
        .b = {"p": 1} | del(.m["<<"]) | .m => {"p":1,"z":3}
        .a = 5 | del(.m["<<"]) | .m => {"p":1,"z":3}
        .m | .p = 1 | del(.["<<"]) => {"p":1,"z":3}
        "#,
    )?;
    check(
        ROOT,
        r#".b = 2 | del(.["<<"]) => {"a":{"b":2},"b":2,"c":0}"#,
    )
}

/// The member's own comments and quoting come back too where the filter ends in its last `del`.
#[test]
fn own_comments_after_a_write_9310() -> Result<()> {
    let doc = "a: &x\n  p: 1 # src\nm:\n  # head\n  p: \"9\" # own\n  <<: *x\n  z: 3\n";
    let want = "a: &x\n  p: 1 # src\nm:\n  # head\n  p: \"9\" # own\n  z: 3\nc: 1\n";
    let out = run_yq_stdin(r#".c = 1 | del(.m["<<"])"#, doc, &[])?;
    assert_eq!(out, (want.to_string(), 0));
    Ok(())
}
