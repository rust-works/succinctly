//! #9294: yq grows a list while it resolves an index past its end, also in a `del`. Where the list's
//! `&anchor` is gone, the growth has to reach every position that still shares it, or the `del` that
//! follows leaves a `null` in some of them.
//!
//! Every row is yq v4.53.3's answer.

use anyhow::Result;

use crate::run_yq_stdin;

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_pad_reaches_every_position_of_a_detached_list_9294() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.b[4])", r#"{"b":[1,5,null,null],"c":[1,5,null,null],"d":{"h":[1,5,null,null]}}"#),
        ("del(.a) | del(.b[2].x)", r#"{"b":[1,5,null],"c":[1,5,null],"d":{"h":[1,5,null]}}"#),
        ("del(.a) | del(.b[3]) | .d.h[0] = 9", r#"{"b":[9,5,null],"c":[9,5,null],"d":{"h":[9,5,null]}}"#),
        ("del(.a) | del(.b[2], .b[0])", r#"{"b":[5],"c":[5],"d":{"h":[5]}}"#),
        ("del(.a) | del(.c[2])", r#"{"b":[1,5],"c":[1,5],"d":{"h":[1,5]}}"#),
        ("del(.a) | del(.c[4])", r#"{"b":[1,5,null,null],"c":[1,5,null,null],"d":{"h":[1,5,null,null]}}"#),
        ("del(.a) | del(.c[2].x)", r#"{"b":[1,5,null],"c":[1,5,null],"d":{"h":[1,5,null]}}"#),
        ("del(.a) | del(.c[3]) | .d.h[0] = 9", r#"{"b":[9,5,null],"c":[9,5,null],"d":{"h":[9,5,null]}}"#),
        ("del(.a) | del(.c[2], .b[0])", r#"{"b":[5],"c":[5],"d":{"h":[5]}}"#),
        ("del(.a) | del(.d.h[2])", r#"{"b":[1,5],"c":[1,5],"d":{"h":[1,5]}}"#),
        ("del(.a) | del(.d.h[4])", r#"{"b":[1,5,null,null],"c":[1,5,null,null],"d":{"h":[1,5,null,null]}}"#),
        ("del(.a) | del(.d.h[2].x)", r#"{"b":[1,5,null],"c":[1,5,null],"d":{"h":[1,5,null]}}"#),
        ("del(.a) | del(.d.h[3]) | .d.h[0] = 9", r#"{"b":[9,5,null],"c":[9,5,null],"d":{"h":[9,5,null]}}"#),
        ("del(.a) | del(.d.h[2], .b[0])", r#"{"b":[5],"c":[5],"d":{"h":[5]}}"#),
    ];
    check("a: &n [1, 5]\nb: *n\nc: *n\nd: {h: *n}\n", rows)
}

#[test]
fn a_list_inside_a_detached_mapping_9294() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.b.l[4])", r#"{"b":{"l":[1,5,null,null],"k":1},"c":{"l":[1,5,null,null],"k":1}}"#),
        ("del(.a) | del(.b.l[2].x)", r#"{"b":{"l":[1,5,null],"k":1},"c":{"l":[1,5,null],"k":1}}"#),
        ("del(.a) | del(.b.l[3]) | .c.l[0] = 9", r#"{"b":{"l":[9,5,null],"k":1},"c":{"l":[9,5,null],"k":1}}"#),
        ("del(.a) | del(.b.l[2], .b.l[0])", r#"{"b":{"l":[5],"k":1},"c":{"l":[5],"k":1}}"#),
        ("del(.a) | del(.c.l[2])", r#"{"b":{"l":[1,5],"k":1},"c":{"l":[1,5],"k":1}}"#),
        ("del(.a) | del(.c.l[4])", r#"{"b":{"l":[1,5,null,null],"k":1},"c":{"l":[1,5,null,null],"k":1}}"#),
        ("del(.a) | del(.c.l[2].x)", r#"{"b":{"l":[1,5,null],"k":1},"c":{"l":[1,5,null],"k":1}}"#),
        ("del(.a) | del(.c.l[3]) | .c.l[0] = 9", r#"{"b":{"l":[9,5,null],"k":1},"c":{"l":[9,5,null],"k":1}}"#),
        ("del(.a) | del(.c.l[2], .b.l[0])", r#"{"b":{"l":[5],"k":1},"c":{"l":[5],"k":1}}"#),
    ];
    check("a: &n {l: [1, 5], k: 1}\nb: *n\nc: *n\n", rows)
}

#[test]
fn an_anchor_inside_the_detached_node_9294() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.b.l[2])", r#"{"b":{"l":[1,null],"q":[1,null]},"c":{"l":[1,null],"q":[1,null]},"d":[1,null]}"#),
        ("del(.a) | del(.b.l[4])", r#"{"b":{"l":[1,null,null,null],"q":[1,null,null,null]},"c":{"l":[1,null,null,null],"q":[1,null,null,null]},"d":[1,null,null,null]}"#),
        ("del(.a) | del(.b.l[2].x)", r#"{"b":{"l":[1,null,null],"q":[1,null,null]},"c":{"l":[1,null,null],"q":[1,null,null]},"d":[1,null,null]}"#),
        ("del(.a) | del(.b.l[3]) | .d[0] = 9", r#"{"b":{"l":[9,null,null],"q":[9,null,null]},"c":{"l":[9,null,null],"q":[9,null,null]},"d":[9,null,null]}"#),
        ("del(.a) | del(.b.l[2], .b.l[0])", r#"{"b":{"l":[null],"q":[null]},"c":{"l":[null],"q":[null]},"d":[null]}"#),
        ("del(.a) | del(.b.q[2])", r#"{"b":{"l":[1,null],"q":[1,null]},"c":{"l":[1,null],"q":[1,null]},"d":[1,null]}"#),
        ("del(.a) | del(.b.q[4])", r#"{"b":{"l":[1,null,null,null],"q":[1,null,null,null]},"c":{"l":[1,null,null,null],"q":[1,null,null,null]},"d":[1,null,null,null]}"#),
        ("del(.a) | del(.b.q[2].x)", r#"{"b":{"l":[1,null,null],"q":[1,null,null]},"c":{"l":[1,null,null],"q":[1,null,null]},"d":[1,null,null]}"#),
        ("del(.a) | del(.b.q[3]) | .d[0] = 9", r#"{"b":{"l":[9,null,null],"q":[9,null,null]},"c":{"l":[9,null,null],"q":[9,null,null]},"d":[9,null,null]}"#),
        ("del(.a) | del(.b.q[2], .b.l[0])", r#"{"b":{"l":[null],"q":[null]},"c":{"l":[null],"q":[null]},"d":[null]}"#),
        ("del(.a) | del(.c.q[2])", r#"{"b":{"l":[1,null],"q":[1,null]},"c":{"l":[1,null],"q":[1,null]},"d":[1,null]}"#),
        ("del(.a) | del(.c.q[4])", r#"{"b":{"l":[1,null,null,null],"q":[1,null,null,null]},"c":{"l":[1,null,null,null],"q":[1,null,null,null]},"d":[1,null,null,null]}"#),
        ("del(.a) | del(.c.q[2].x)", r#"{"b":{"l":[1,null,null],"q":[1,null,null]},"c":{"l":[1,null,null],"q":[1,null,null]},"d":[1,null,null]}"#),
        ("del(.a) | del(.c.q[3]) | .d[0] = 9", r#"{"b":{"l":[9,null,null],"q":[9,null,null]},"c":{"l":[9,null,null],"q":[9,null,null]},"d":[9,null,null]}"#),
        ("del(.a) | del(.c.q[2], .b.l[0])", r#"{"b":{"l":[null],"q":[null]},"c":{"l":[null],"q":[null]},"d":[null]}"#),
        ("del(.a) | del(.d[2])", r#"{"b":{"l":[1,null],"q":[1,null]},"c":{"l":[1,null],"q":[1,null]},"d":[1,null]}"#),
        ("del(.a) | del(.d[4])", r#"{"b":{"l":[1,null,null,null],"q":[1,null,null,null]},"c":{"l":[1,null,null,null],"q":[1,null,null,null]},"d":[1,null,null,null]}"#),
        ("del(.a) | del(.d[2].x)", r#"{"b":{"l":[1,null,null],"q":[1,null,null]},"c":{"l":[1,null,null],"q":[1,null,null]},"d":[1,null,null]}"#),
        ("del(.a) | del(.d[3]) | .d[0] = 9", r#"{"b":{"l":[9,null,null],"q":[9,null,null]},"c":{"l":[9,null,null],"q":[9,null,null]},"d":[9,null,null]}"#),
        ("del(.a) | del(.d[2], .b.l[0])", r#"{"b":{"l":[null],"q":[null]},"c":{"l":[null],"q":[null]},"d":[null]}"#),
    ];
    check("a: &n {l: &i [1], q: *i}\nb: *n\nc: *n\nd: *i\n", rows)
}

#[test]
fn a_removed_sequence_item_9294() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.s[0]) | del(.s[0][4])", r#"{"s":[[1,5,null,null],[1,5,null,null]],"z":[1,5,null,null]}"#),
        ("del(.s[0]) | del(.s[0][2].x)", r#"{"s":[[1,5,null],[1,5,null]],"z":[1,5,null]}"#),
        ("del(.s[0]) | del(.s[0][3]) | .z[0] = 9", r#"{"s":[[9,5,null],[9,5,null]],"z":[9,5,null]}"#),
        ("del(.s[0]) | del(.s[0][2], .s[0][0])", r#"{"s":[[5],[5]],"z":[5]}"#),
        ("del(.s[0]) | del(.s[1][2])", r#"{"s":[[1,5],[1,5]],"z":[1,5]}"#),
        ("del(.s[0]) | del(.s[1][4])", r#"{"s":[[1,5,null,null],[1,5,null,null]],"z":[1,5,null,null]}"#),
        ("del(.s[0]) | del(.s[1][2].x)", r#"{"s":[[1,5,null],[1,5,null]],"z":[1,5,null]}"#),
        ("del(.s[0]) | del(.s[1][3]) | .z[0] = 9", r#"{"s":[[9,5,null],[9,5,null]],"z":[9,5,null]}"#),
        ("del(.s[0]) | del(.s[1][2], .s[0][0])", r#"{"s":[[5],[5]],"z":[5]}"#),
        ("del(.s[0]) | del(.z[2])", r#"{"s":[[1,5],[1,5]],"z":[1,5]}"#),
        ("del(.s[0]) | del(.z[4])", r#"{"s":[[1,5,null,null],[1,5,null,null]],"z":[1,5,null,null]}"#),
        ("del(.s[0]) | del(.z[2].x)", r#"{"s":[[1,5,null],[1,5,null]],"z":[1,5,null]}"#),
        ("del(.s[0]) | del(.z[3]) | .z[0] = 9", r#"{"s":[[9,5,null],[9,5,null]],"z":[9,5,null]}"#),
        ("del(.s[0]) | del(.z[2], .s[0][0])", r#"{"s":[[5],[5]],"z":[5]}"#),
    ];
    check("s: [&n [1, 5], *n, *n]\nz: *n\n", rows)
}

#[test]
fn an_alias_inside_the_detached_node_9294() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.m[2])", r#"{"m":[1,null],"b":{"q":[1,null]},"c":{"q":[1,null]}}"#),
        ("del(.a) | del(.m[4])", r#"{"m":[1,null,null,null],"b":{"q":[1,null,null,null]},"c":{"q":[1,null,null,null]}}"#),
        ("del(.a) | del(.m[2].x)", r#"{"m":[1,null,null],"b":{"q":[1,null,null]},"c":{"q":[1,null,null]}}"#),
        ("del(.a) | del(.m[3]) | .c.q[0] = 9", r#"{"m":[9,null,null],"b":{"q":[9,null,null]},"c":{"q":[9,null,null]}}"#),
        ("del(.a) | del(.m[2], .m[0])", r#"{"m":[null],"b":{"q":[null]},"c":{"q":[null]}}"#),
        ("del(.a) | del(.b.q[2])", r#"{"m":[1,null],"b":{"q":[1,null]},"c":{"q":[1,null]}}"#),
        ("del(.a) | del(.b.q[4])", r#"{"m":[1,null,null,null],"b":{"q":[1,null,null,null]},"c":{"q":[1,null,null,null]}}"#),
        ("del(.a) | del(.b.q[2].x)", r#"{"m":[1,null,null],"b":{"q":[1,null,null]},"c":{"q":[1,null,null]}}"#),
        ("del(.a) | del(.b.q[3]) | .c.q[0] = 9", r#"{"m":[9,null,null],"b":{"q":[9,null,null]},"c":{"q":[9,null,null]}}"#),
        ("del(.a) | del(.b.q[2], .m[0])", r#"{"m":[null],"b":{"q":[null]},"c":{"q":[null]}}"#),
        ("del(.a) | del(.c.q[2])", r#"{"m":[1,null],"b":{"q":[1,null]},"c":{"q":[1,null]}}"#),
        ("del(.a) | del(.c.q[4])", r#"{"m":[1,null,null,null],"b":{"q":[1,null,null,null]},"c":{"q":[1,null,null,null]}}"#),
        ("del(.a) | del(.c.q[2].x)", r#"{"m":[1,null,null],"b":{"q":[1,null,null]},"c":{"q":[1,null,null]}}"#),
        ("del(.a) | del(.c.q[3]) | .c.q[0] = 9", r#"{"m":[9,null,null],"b":{"q":[9,null,null]},"c":{"q":[9,null,null]}}"#),
        ("del(.a) | del(.c.q[2], .m[0])", r#"{"m":[null],"b":{"q":[null]},"c":{"q":[null]}}"#),
    ];
    check("m: &m [1]\na: &n {q: *m}\nb: *n\nc: *n\n", rows)
}

#[test]
fn a_detached_null_9294() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.b[2])", r#"{"b":[null,null],"c":[null,null]}"#),
        ("del(.a) | del(.b[4])", r#"{"b":[null,null,null,null],"c":[null,null,null,null]}"#),
        ("del(.a) | del(.b[2].x)", r#"{"b":[null,null,null],"c":[null,null,null]}"#),
        ("del(.a) | del(.b[3]) | .c[0] = 9", r#"{"b":[9,null,null],"c":[9,null,null]}"#),
        ("del(.a) | del(.b[2], .b[0])", r#"{"b":[null],"c":[null]}"#),
        ("del(.a) | del(.c[2])", r#"{"b":[null,null],"c":[null,null]}"#),
        ("del(.a) | del(.c[4])", r#"{"b":[null,null,null,null],"c":[null,null,null,null]}"#),
        ("del(.a) | del(.c[2].x)", r#"{"b":[null,null,null],"c":[null,null,null]}"#),
        ("del(.a) | del(.c[3]) | .c[0] = 9", r#"{"b":[9,null,null],"c":[9,null,null]}"#),
        ("del(.a) | del(.c[2], .b[0])", r#"{"b":[null],"c":[null]}"#),
    ];
    check("a: &n\nb: *n\nc: *n\n", rows)
}
