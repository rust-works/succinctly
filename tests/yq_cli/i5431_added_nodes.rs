//! #5431: an array whose items are moved in a pipe that also adds nodes of the document (`P += P2`,
//! `P += [P2]`, `P = P + P2`, `P = [P2] + P`). Each item keeps its own comment and quotes, and so do
//! the added nodes. Every row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "arr:\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n";
const MAPS: &str = "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\no:\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\nm: {p: 'q'} # cm\n";
const FLOW: &str = "arr: [\"a\", 'b', c] # carr\no: ['d', e] # co\nk: arr\n";
const INTS: &str = "arr:\n  - 1: b # c1\n  - 1: a # c2\no:\n  - 1: z # cz\nk: q # ck\n";
const PLAIN: &str = "arr:\n  - a # ca\n  - 'b' # cb\no: [1, 2]\np: {q: 1, r: 2}\nj: 'x' # cj\n";
const NULL_SEQ: &str = "arr:\n  - z\n  - b # cb\no:\n  - 'd' # cd\nk: null\n";
const NULL_MAP: &str = "arr:\n  - z\n  - b # cb\no: {p: 'd'}\nk: null\n";
const NULL_KEY: &str = "arr:\n  - z\n  - b # cb\nk:\n";
const MIXED: &str = "arr:\n  - x\n  - a: 2\n    v: 1\n  - a: 1\n    v: 9 # v\n";
const COPIED: &str = "arr:\n  - 1\n  - 2\no:\n  v: 9 # v\np:\n  v: 2\n";
const SLICED: &str = "arr:\n  - 3\n  - 2\n  - 1\n  - v: 9 # v\n  - v: 1\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn an_array_added_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r".arr += .o | .arr |= reverse", "arr:\n  - 'e' # ce\n  - d # cd\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".arr |= reverse | .arr += .o", "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\n  - d # cd\n  - 'e' # ce\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".arr = .arr + .o | .arr |= sort", "arr:\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\n  - d # cd\n  - 'e' # ce\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr |= reverse | .arr = .arr + .o | .arr[0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\n  - d # cd\n  - 'e' # ce\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr[0] = "z" | .arr += .o | .arr |= .[1:]"#, "arr:\n  - 'b' # cb\n  - \"c\" # cc\n  - d # cd\n  - 'e' # ce\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr -= ["b"] | .arr += .o"#, "arr:\n  - a # ca\n  - \"c\" # cc\n  - d # cd\n  - 'e' # ce\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr |= map(select(. != "a")) | .arr += .o"#, "arr:\n  - 'b' # cb\n  - \"c\" # cc\n  - d # cd\n  - 'e' # ce\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".arr |= .[1:] | .arr += .arr", "arr:\n  - 'b' # cb\n  - \"c\" # cc\n  - 'b' # cb\n  - \"c\" # cc\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".arr |= reverse | .o += .arr", "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\no:\n  - d # cd\n  - 'e' # ce\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".o |= reverse | .arr += .o | del(.arr[0])", "arr:\n  - 'b' # cb\n  - \"c\" # cc\n  - 'e' # ce\n  - d # cd\no:\n  - 'e' # ce\n  - d # cd\nk: 1 # ck\nj: 'x' # cj\n"),
        (MAPS, r".arr += .o | .arr |= sort_by(.k)", "arr:\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\n  - k: 'aa' # co\n  - k: b # c1\n    v: 1 # v1\n  - {k: z, v: 0} # cz\no:\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\nm: {p: 'q'} # cm\n"),
        (MAPS, r".arr |= sort_by(.k) | .arr += .o", "arr:\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\n  - k: b # c1\n    v: 1 # v1\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\no:\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\nm: {p: 'q'} # cm\n"),
        (MAPS, r".arr |= sort_by(.k) | .arr += .o | .arr[0].v = 9", "arr:\n  - k: a # c2\n    v: 9\n  # h3\n  - k: a # c3\n    v: 3\n  - k: b # c1\n    v: 1 # v1\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\no:\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\nm: {p: 'q'} # cm\n"),
        (FLOW, r".arr |= reverse | .arr += .o", "arr: [c, 'b', \"a\", 'd', e] # carr\no: ['d', e] # co\nk: arr\n"),
        (FLOW, r#".arr += .o | .arr |= sort | .[.k][0] = "z""#, "arr: [\"z\", 'b', c, 'd', e] # carr\no: ['d', e] # co\nk: arr\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_list_of_nodes_added_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r".arr |= reverse | .arr += [.k]", "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\n  - 1 # ck\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr += [.j, "n"] | .arr |= reverse"#, "arr:\n  - n\n  - 'x' # cj\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".arr |= .[1:] | .arr = .arr + [.arr[0]]", "arr:\n  - 'b' # cb\n  - \"c\" # cc\n  - 'b' # cb\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".arr = [.j] + .arr | .arr |= reverse", "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\n  - 'x' # cj\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr |= sort | .arr = [.k, "n", .j] + .arr | .arr[1] = "z""#, "arr:\n  - 1 # ck\n  - z\n  - 'x' # cj\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".arr |= reverse | .arr += [.nope]", "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (MAPS, r".arr |= sort_by(.k) | .arr += [.o[0]]", "arr:\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\n  - k: b # c1\n    v: 1 # v1\n  - {k: z, v: 0} # cz\no:\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\nm: {p: 'q'} # cm\n"),
        (MAPS, r".arr += [.m] | .arr |= reverse", "arr:\n  - {p: 'q'} # cm\n  # h3\n  - k: a # c3\n    v: 3\n  - k: a # c2\n    v: 2\n  - k: b # c1\n    v: 1 # v1\no:\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\nm: {p: 'q'} # cm\n"),
        (FLOW, r".arr |= .[1:] | .arr += [.o[1]]", "arr: ['b', c, e] # carr\no: ['d', e] # co\nk: arr\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_node_added_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r".arr |= reverse | .arr[0] += .j", "arr:\n  - \"cx\" # cc\n  - 'b' # cb\n  - a # ca\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".arr |= reverse | .k += .k", "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - a # ca\no:\n  - d # cd\n  - 'e' # ce\nk: 2 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr |= reverse | .n += .o | .arr[0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\no:\n  - d # cd\n  - 'e' # ce\nk: 1 # ck\nj: 'x' # cj\nn:\n  - d # cd\n  - 'e' # ce\n"),
        (MAPS, r".arr |= sort_by(.k) | .arr[0].v += .arr[1].v", "arr:\n  - k: a # c2\n    v: 5\n  # h3\n  - k: a # c3\n    v: 3\n  - k: b # c1\n    v: 1 # v1\no:\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\nm: {p: 'q'} # cm\n"),
        (MAPS, r".arr |= reverse | .m += .o[0]", "arr:\n  # h3\n  - k: a # c3\n    v: 3\n  - k: a # c2\n    v: 2\n  - k: b # c1\n    v: 1 # v1\no:\n  - {k: z, v: 0} # cz\n  - k: 'aa' # co\nm: {p: 'q', k: z, v: 0} # cm\n"),
    ];
    assert_rows(rows)
}

#[test]
fn adds_with_an_integer_key_or_a_plain_node_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (INTS, r".arr |= sort | .arr += .o", "arr:\n  - 1: b # c1\n  - 1: a # c2\n  - 1: z # cz\no:\n  - 1: z # cz\nk: q # ck\n"),
        (INTS, r#".arr += .o | .arr |= reverse | .k = "w""#, "arr:\n  - 1: z # cz\n  - 1: a # c2\n  - 1: b # c1\no:\n  - 1: z # cz\nk: w # ck\n"),
        (PLAIN, r".arr |= reverse | .arr += [.j, .p.r, .o[1]]", "arr:\n  - 'b' # cb\n  - a # ca\n  - 'x' # cj\n  - 2\n  - 2\no: [1, 2]\np: {q: 1, r: 2}\nj: 'x' # cj\n"),
    ];
    assert_rows(rows)
}

#[test]
fn adds_that_are_matched_at_once_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (NULL_SEQ, r".k = .k + .o | .arr |= reverse", "arr:\n  - b # cb\n  - z\no:\n  - 'd' # cd\nk:\n  - 'd' # cd\n"),
        (NULL_MAP, r".k = .k + .o | .arr |= reverse", "arr:\n  - b # cb\n  - z\no: {p: 'd'}\nk: {p: 'd'}\n"),
        (NULL_KEY, r".k = .k + .arr | .arr |= reverse", "arr:\n  - b # cb\n  - z\nk:\n  - z\n  - b # cb\n"),
        (MIXED, r".arr |= reverse | .arr[0] += .arr[1]", "arr:\n  - a: 2\n    v: 1\n  - a: 2\n    v: 1\n  - x\n"),
        (MIXED, r".arr |= .[1:] | .arr[1] += .arr[0]", "arr:\n  - a: 2\n    v: 1\n  - a: 2\n    v: 1\n"),
        (MIXED, r#".arr -= ["x"] | .arr[1] += .arr[0]"#, "arr:\n  - a: 2\n    v: 1\n  - a: 2\n    v: 1\n"),
        (COPIED, r".arr |= reverse | .arr += [.o, .p] | .arr[2] += .arr[3]", "arr:\n  - 2\n  - 1\n  - v: 2\n  - v: 2\no:\n  v: 9 # v\np:\n  v: 2\n"),
        (COPIED, r".arr |= reverse | .arr += [.o] | .arr[2] += .p", "arr:\n  - 2\n  - 1\n  - v: 2\no:\n  v: 9 # v\np:\n  v: 2\n"),
        (SLICED, r".arr |= .[3:] | .arr[0] += .arr[1]", "arr:\n  - v: 1\n  - v: 1\n"),
    ];
    assert_rows(rows)
}
