//! #10072: a `del` of several indexes of each sequence that `[]` gave (`del(.l[].a[0,1])`) printed the items
//! that stay with the comments, quotes, anchors and tags of the slots they moved into. Every row was captured
//! from yq v4.53.3.
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const ISSUE: &str = "a:\n  - !inc a\n  - x # rx\n  - !inc c # inc c\n  - !inc d\n";
const SEQ: &str = "a: # ca\n  # h0\n  - !inc a # aa\n  - x # rx\n  # h2\n  - &k !inc c # inc c\n  - \"d\" # dd\nb:\n  - !p p # pp\n  - \"q\" # qq\n  - 't' # tt\n";
const DEEP: &str = "l:\n  - a: [!x 1, 2, !y 3, \"4\"]\n    n: 1 # n1\n  - a:\n      - !x p # p\n      - q # q\n      - !z r # r\n      - 's' # s\n    n: 2 # n2\nz: 0 # z\n";
const ROOT: &str = "- [!x a, \"b\", c] # 1\n- - 'p' # p\n  - &k q # q\n  - !t r # r\n";
const TAG: &str = "l: [{v: [!!null a, null, !!null b]}, {v: [!!bool c, 'd', !!null e]}]\n";

#[test]
fn a_del_of_several_indexes_behind_a_fan_out_keeps_presentation_10072() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (ISSUE, "del(.[][0,1])", "a:\n  - !inc c # inc c\n  - !inc d\n"),
        (ISSUE, "del(.[][-1,0])", "a:\n  - x # rx\n  - !inc c # inc c\n"),
        (ISSUE, "del(.[] | .[0,1])", "a:\n  - !inc c # inc c\n  - !inc d\n"),
        (SEQ, "del(.[][0,1])", "a: # ca\n  # h2\n  - &k !inc c # inc c\n  - \"d\" # dd\nb:\n  - 't' # tt\n"),
        (SEQ, "del(.[][1,0])", "a: # ca\n  # h2\n  - &k !inc c # inc c\n  - \"d\" # dd\nb:\n  - 't' # tt\n"),
        (SEQ, "del(.[][0,-1])", "a: # ca\n  - x # rx\n  # h2\n  - &k !inc c # inc c\nb:\n  - \"q\" # qq\n"),
        (SEQ, "del(.[] | .[-1,0])", "a: # ca\n  - x # rx\n  # h2\n  - &k !inc c # inc c\nb:\n  - \"q\" # qq\n"),
        (SEQ, "del(.[][0,0])", "a: # ca\n  # h2\n  - &k !inc c # inc c\n  - \"d\" # dd\nb:\n  - 't' # tt\n"),
        (SEQ, "del(.[][-3,0])", "a: # ca\n  # h2\n  - &k !inc c # inc c\n  - \"d\" # dd\nb:\n  - 't' # tt\n"),
        (SEQ, "del(.[][1,0,1])", "a: # ca\n  # h2\n  - &k !inc c # inc c\nb:\n  - 't' # tt\n"),
        (SEQ, "del(.[][(0,1),2])", "a: # ca\n  - \"d\" # dd\nb: []\n"),
        (SEQ, "del(.[][0x0,1])", "a: # ca\n  # h2\n  - &k !inc c # inc c\n  - \"d\" # dd\nb:\n  - 't' # tt\n"),
        (SEQ, "del(.[][0,1]?)", "a: # ca\n  # h2\n  - &k !inc c # inc c\n  - \"d\" # dd\nb:\n  - 't' # tt\n"),
        (SEQ, "del(.[] | select(length == 4) | .[0,1])", "a: # ca\n  # h2\n  - &k !inc c # inc c\n  - \"d\" # dd\nb:\n  - !p p # pp\n  - \"q\" # qq\n  - 't' # tt\n"),
        (DEEP, "del(.l[].a[0,1])", "l:\n  - a: [!y 3, \"4\"]\n    n: 1 # n1\n  - a:\n      - !z r # r\n      - 's' # s\n    n: 2 # n2\nz: 0 # z\n"),
        (DEEP, "del(.l[] | .a[0,2])", "l:\n  - a: [2, \"4\"]\n    n: 1 # n1\n  - a:\n      - q # q\n      - 's' # s\n    n: 2 # n2\nz: 0 # z\n"),
        (DEEP, "del(.l[] | .a | .[0,-1])", "l:\n  - a: [2, !y 3]\n    n: 1 # n1\n  - a:\n      - q # q\n      - !z r # r\n    n: 2 # n2\nz: 0 # z\n"),
        (DEEP, "del(.l[].a[0,1], .z)", "l:\n  - a: [!y 3, \"4\"]\n    n: 1 # n1\n  - a:\n      - !z r # r\n      - 's' # s\n    n: 2 # n2\n"),
        (DEEP, "del(.l[].a[0,1], .l[1].a[0])", "l:\n  - a: [!y 3, \"4\"]\n    n: 1 # n1\n  - a:\n      - 's' # s\n    n: 2 # n2\nz: 0 # z\n"),
        (DEEP, "del(.l[] | select(.n == 2) | .a[0,1])", "l:\n  - a: [!x 1, 2, !y 3, \"4\"]\n    n: 1 # n1\n  - a:\n      - !z r # r\n      - 's' # s\n    n: 2 # n2\nz: 0 # z\n"),
        (DEEP, ".z = 1 | del(.l[].a[0,1])", "l:\n  - a: [!y 3, \"4\"]\n    n: 1 # n1\n  - a:\n      - !z r # r\n      - 's' # s\n    n: 2 # n2\nz: 1 # z\n"),
        (DEEP, "del(.l[].a[0,1]) | .l[0].n = 5", "l:\n  - a: [!y 3, \"4\"]\n    n: 5 # n1\n  - a:\n      - !z r # r\n      - 's' # s\n    n: 2 # n2\nz: 0 # z\n"),
        (ROOT, "del(.[][0,1])", "- [c] # 1\n- - !t r # r\n"),
        (ROOT, "del(.[][2,0])", "- [\"b\"] # 1\n- - &k q # q\n"),
        (ROOT, "del(.[][0,1,2])", "- [] # 1\n- []\n"),
        (TAG, "del(.l[].v[0,1])", "l: [{v: [!!null b]}, {v: [!!null e]}]\n"),
        (TAG, "del(.l[].v[-1,0])", "l: [{v: [null]}, {v: ['d']}]\n"),
    ];
    let mut wrong = Vec::new();
    for &(doc, filter, expected) in rows {
        let res = run_yq_stdin_with_stderr(filter, doc, &[])?;
        if res != (expected.into(), String::new(), 0) {
            wrong.push(format!("{filter}\n  got {res:?}\n  yq  {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
