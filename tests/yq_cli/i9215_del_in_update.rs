//! #9215: a `del` inside `with` or an update (`with(.m; del(.a[0]))`, `.m |= del(.a[0])`), or of one item of
//! each of several sequences (`del(.a[].v[0])`), printed the items after the deleted one with the comments,
//! quotes, anchors and tags of the slots they moved into. Every row was captured from yq v4.53.3.
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n";
const FLOW: &str = "one: [\"a\"] # k\ntwo: [\"a\", 'b'] # k2\nz: 1\n";
const TAG: &str = "n: 0\nd: [!!null a, null, !!null b, !!bool c]\nm: {v: [!!null a, null, !!null b], t: !!bool t1}\nl: [{v: [!!null a, !!null b]}, {v: [!!null c, !!null d]}]\n";
const MOVE: &str = "m:\n  a: [\"a\", 'b', c] # f\nl:\n  - v: # v\n      - \"a\" # 1\n      # h\n      - 'a' # 2\n  - v:\n      - q # 3\n      - \"q\" # 4\nn: 1 # n\n";

#[test]
fn a_del_inside_an_update_keeps_each_items_presentation_9215() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, "with(.m; del(.a[0]))", "i: 1 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, ".m |= del(.a[0])", "i: 1 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m; del(.a[] | select(.k == \"x\")))", "i: 1 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m; del(.a[0], .a[2], .b))", "i: 1 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m; del(.a[0]) | .b = 1)", "i: 1 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 1 # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m; .b = 1 | del(.a[0]) | .a[0].k = \"n\")", "i: 1 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'n' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 1 # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m; del(.a[0]) | .a[].k |= upcase)", "i: 1 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'Y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"Z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m; with(.a; del(.[0])))", "i: 1 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, ".m |= (del(.a[0]) | .b |= . + \"s\")", "i: 1 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'ws' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m; del(.a[0]) | del(.a[0]))", "i: 1 # ci\nm: # cm\n  a:\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, ".i = 2 | with(.m; del(.a[0])) | del(.s[0])", "i: 2 # ci\nm: # cm\n  a:\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, ".i as $i | with(.m; del(.a[$i]))", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m.a[-1]; del(.v[0]))", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: ['2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.s; del(.[0]))", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, ".s |= del(.[1])", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.s; del(.[0]) | .[0] = \"n\")", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - \"n\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.s; del(.[0]) | .[4] = \"n\")", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - \"a\" # sb\n  - 'a' # sc\n  - null\n  - null\n  - n\nnul: ~ # cn\n"),
        (DOC, "del(.m.a[].v[0])", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [\"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: ['2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, ".i = 2 | del(.m.a[].v[0])", "i: 2 # ci\nm: # cm\n  a:\n    # h0\n    - v: [\"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: ['2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "del(.m.a[] | select(.k == \"y\") | .v[0])", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "del(.m.a[].v[-1])", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - &q !t p # p0\n      k: 'y' # k1\n    - v: [\"2\", '2']\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "del(.m.a[] | (.v[0], .k))", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [\"1\"] # v0\n    # h1\n    - v: # cv\n        - \"p\" # p1\n    - v: ['2', 0x2]\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m.a[]; del(.v[0]))", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [\"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: ['2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, ".m.a[] |= del(.v[0])", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [\"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: ['2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, ".m.a |= map(del(.v[0]))", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [\"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: ['2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.m.a[]; del(.v[0]) | .k = 5)", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [\"1\"] # v0\n      k: 5 # k0\n    # h1\n    - v: # cv\n        - \"p\" # p1\n      k: 5 # k1\n    - v: ['2', 0x2]\n      k: 5 # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "(.m.a[] | select(.k == \"y\")) |= del(.v[0])", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (DOC, "with(.nul; del(.a[0]))", "i: 1 # ci\nm: # cm\n  a:\n    # h0\n    - v: [1, \"1\"] # v0\n      k: x # k0\n    # h1\n    - v: # cv\n        - &q !t p # p0\n        - \"p\" # p1\n      k: 'y' # k1\n    - v: [\"2\", '2', 0x2]\n      k: \"z\" # k2\n  b: 'w' # cb\ns:\n  - a # sa\n  - \"a\" # sb\n  - 'a' # sc\nnul: ~ # cn\n"),
        (FLOW, "with(.one; del(.[0]) | .[0] = \"n\")", "one:\n  - n\ntwo: [\"a\", 'b'] # k2\nz: 1 # k\n"),
        (FLOW, "with(.two; del(.[0]) | . += [\"n\"])", "one: [\"a\"] # k\ntwo: ['b', n] # k2\nz: 1\n"),
        (FLOW, ".two |= del(.[0])", "one: [\"a\"] # k\ntwo: ['b'] # k2\nz: 1\n"),
        (TAG, "with(.d; del(.[0]))", "n: 0\nd: [null, !!null b, !!bool c]\nm: {v: [!!null a, null, !!null b], t: !!bool t1}\nl: [{v: [!!null a, !!null b]}, {v: [!!null c, !!null d]}]\n"),
        (TAG, ".m |= del(.v[0])", "n: 0\nd: [!!null a, null, !!null b, !!bool c]\nm: {v: [null, !!null b], t: !!bool t1}\nl: [{v: [!!null a, !!null b]}, {v: [!!null c, !!null d]}]\n"),
        (TAG, "with(.d; .[2] = null | del(.[0]))", "n: 0\nd: [null, !!null null, !!bool c]\nm: {v: [!!null a, null, !!null b], t: !!bool t1}\nl: [{v: [!!null a, !!null b]}, {v: [!!null c, !!null d]}]\n"),
        (TAG, "del(.l[].v[0])", "n: 0\nd: [!!null a, null, !!null b, !!bool c]\nm: {v: [!!null a, null, !!null b], t: !!bool t1}\nl: [{v: [!!null b]}, {v: [!!null d]}]\n"),
        (MOVE, "with(.m; del(.a[0])) | .x = .m", "m:\n  a: ['b', c] # f\nl:\n  - v: # v\n      - \"a\" # 1\n      # h\n      - 'a' # 2\n  - v:\n      - q # 3\n      - \"q\" # 4\nn: 1 # n\nx:\n  a: ['b', c] # f\n"),
        (MOVE, ".x = .m | with(.x; del(.a[0]))", "m:\n  a: [\"a\", 'b', c] # f\nl:\n  - v: # v\n      - \"a\" # 1\n      # h\n      - 'a' # 2\n  - v:\n      - q # 3\n      - \"q\" # 4\nn: 1 # n\nx:\n  a: ['b', c] # f\n"),
        (MOVE, ".m.a |= reverse | with(.m; del(.a[0])) | .x = .m", "m:\n  a: ['b', \"a\"] # f\nl:\n  - v: # v\n      - \"a\" # 1\n      # h\n      - 'a' # 2\n  - v:\n      - q # 3\n      - \"q\" # 4\nn: 1 # n\nx:\n  a: ['b', \"a\"] # f\n"),
        (MOVE, ".m.a |= reverse | with(.m; del(.a[0])) | .x = .m.a", "m:\n  a: ['b', \"a\"] # f\nl:\n  - v: # v\n      - \"a\" # 1\n      # h\n      - 'a' # 2\n  - v:\n      - q # 3\n      - \"q\" # 4\nn: 1 # n\nx: ['b', \"a\"] # f\n"),
        (MOVE, ".m.a |= sort | with(.m; del(.a[0])) | .x = .m", "m:\n  a: ['b', c] # f\nl:\n  - v: # v\n      - \"a\" # 1\n      # h\n      - 'a' # 2\n  - v:\n      - q # 3\n      - \"q\" # 4\nn: 1 # n\nx:\n  a: ['b', c] # f\n"),
        (MOVE, ".m.a |= reverse | with(.m; del(.a[] | select(. == \"a\"))) | .x = .m", "m:\n  a: [c, 'b'] # f\nl:\n  - v: # v\n      - \"a\" # 1\n      # h\n      - 'a' # 2\n  - v:\n      - q # 3\n      - \"q\" # 4\nn: 1 # n\nx:\n  a: [c, 'b'] # f\n"),
        (MOVE, ".m.a |= .[1:] | with(.m; del(.a[0])) | .x = .m", "m:\n  a: [c] # f\nl:\n  - v: # v\n      - \"a\" # 1\n      # h\n      - 'a' # 2\n  - v:\n      - q # 3\n      - \"q\" # 4\nn: 1 # n\nx:\n  a: [c] # f\n"),
        (MOVE, ".m.a |= del(.[0]) | .n += 1 | .x = .m", "m:\n  a: ['b', c] # f\nl:\n  - v: # v\n      - \"a\" # 1\n      # h\n      - 'a' # 2\n  - v:\n      - q # 3\n      - \"q\" # 4\nn: 2 # n\nx:\n  a: ['b', c] # f\n"),
        (MOVE, ".l[].v |= reverse | del(.l[].v[0])", "m:\n  a: [\"a\", 'b', c] # f\nl:\n  - v: # v\n      - \"a\" # 1\n  - v:\n      - q # 3\nn: 1 # n\n"),
        (MOVE, ".x = .m | .l[].v |= reverse | with(.l[]; del(.v[0]))", "m:\n  a: [\"a\", 'b', c] # f\nl:\n  - v: # v\n      - \"a\" # 1\n  - v:\n      - q # 3\nn: 1 # n\nx:\n  a: [\"a\", 'b', c] # f\n"),
    ];
    for &(doc, filter, expected) in rows {
        let res = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            res,
            (expected.into(), String::new(), 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}
