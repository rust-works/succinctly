//! #5431: an array whose items are moved beside a write of a mapping or sequence, a copy of one
//! node, or the `-` of an array. Each item keeps its own comment and quotes, where they used to stay
//! at the slot the item had left. Every row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "arr:\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\nk: 1 # ck\nj: 'x' # cj\n";
const MAPS: &str = "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\nm: {p: 'q'} # cm\n";
const DUP: &str = "arr:\n  - \"a\" # c1\n  - a # c2\n  - 'b' # c3\n  - a # c4\n";
const SAME: &str = "arr:\n  - 1: a # c\n  - 1: a # c\nk: b\n";
const FLOW: &str = "arr: [\"a\", 'b', c] # carr\nk: arr\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_mapping_or_sequence_written_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr |= reverse | .k = {"a": 1} | .arr[0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk:\n  a: 1\nj: 'x' # cj\n"),
        (SEQ, r#".m = [1, "b"] | .arr |= reverse | .arr[0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: 1 # ck\nj: 'x' # cj\nm:\n  - 1\n  - b\n"),
        (SEQ, r#".arr |= reverse | .arr[0] = {"a": 1}"#, "arr:\n  - a: 1\n  - 'b' # cb\n  - a # ca\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr |= .[1:] | .arr[1] = ["n"]"#, "arr:\n  - 'b' # cb\n  - - n\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr = ["n"] + .arr | .arr[1] = []"#, "arr:\n  - n\n  - [] # ca\n  - 'b' # cb\n  - \"c\" # cc\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr[0] = "z" | .k = {} | .arr[] |= . + "q" | .arr |= reverse"#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n  - zq # ca\nk: {} # ck\nj: 'x' # cj\n"),
        (MAPS, r".arr |= sort_by(.k) | .arr[0].v = [7]", "arr:\n  - k: a # c2\n    v:\n      - 7\n  # h3\n  - k: a # c3\n    v: 3\n  - k: b # c1\n    v: 1 # v1\nm: {p: 'q'} # cm\n"),
        (FLOW, r#".arr |= reverse | .arr[] = {"a": 1}"#, "arr: [{a: 1}, {a: 1}, {a: 1}] # carr\nk: arr\n"),
        (FLOW, r#".arr |= reverse | .[.k][0] = ["n"]"#, "arr: [[n], 'b', \"a\"] # carr\nk: arr\n"),
        (SEQ, r#"with(.arr; . |= reverse | .[0] = ["n"])"#, "arr:\n  - - n\n  - 'b' # cb\n  - a # ca\nk: 1 # ck\nj: 'x' # cj\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_node_copied_beside_a_move_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r".arr |= reverse | .arr[0] = .j", "arr:\n  - \"x\" # cj\n  - 'b' # cb\n  - a # ca\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".n = .k | .arr |= reverse | .arr[0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: 1 # ck\nj: 'x' # cj\nn: 1 # ck\n"),
        (SEQ, r#".arr |= reverse | .arr[0] = "z" | .n = .k"#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: 1 # ck\nj: 'x' # cj\nn: 1 # ck\n"),
        (SEQ, r#".arr |= reverse | .n = .arr[0] | .arr[0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: 1 # ck\nj: 'x' # cj\nn: \"c\" # cc\n"),
        (SEQ, r".arr |= .[1:] | .arr[0] = .arr[1]", "arr:\n  - 'c' # cc\n  - \"c\" # cc\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r".arr |= sort | .arr[-1] = .k | del(.arr[0])", "arr:\n  - 'b' # cb\n  - 1 # ck\nk: 1 # ck\nj: 'x' # cj\n"),
        (MAPS, r".arr |= reverse | .arr[0].v = .m", "arr:\n  # h3\n  - k: a # c3\n    v: {p: 'q'} # cm\n  - k: a # c2\n    v: 2\n  - k: b # c1\n    v: 1 # v1\nm: {p: 'q'} # cm\n"),
        (MAPS, r".m = .arr[0] | .arr |= sort_by(.k) | .arr[0].v = 9", "arr:\n  - k: a # c2\n    v: 9\n  # h3\n  - k: a # c3\n    v: 3\n  - k: b # c1\n    v: 1 # v1\nm: {k: b, # c1\n  v: 1, # v1\n} # cm\n"),
        (SEQ, r".arr |= map(upcase) | .k = .j", "arr:\n  - A\n  - 'B'\n  - \"C\"\nk: 'x' # cj\nj: 'x' # cj\n"),
    ];
    assert_rows(rows)
}

#[test]
fn items_taken_out_beside_another_write_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr[0] = "z" | .arr -= ["b"]"#, "arr:\n  - z # ca\n  - \"c\" # cc\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr -= ["a"] | .arr[0] = "z""#, "arr:\n  - 'z' # cb\n  - \"c\" # cc\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr |= . - ["a"] | .arr[0] = "z""#, "arr:\n  - 'z' # cb\n  - \"c\" # cc\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr = .arr - ["a"] | .arr[0] = "z""#, "arr:\n  - 'z' # cb\n  - \"c\" # cc\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr -= ["a"] | .arr += ["n"]"#, "arr:\n  - 'b' # cb\n  - \"c\" # cc\n  - n\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr |= .[1:] | .arr += ["n"]"#, "arr:\n  - 'b' # cb\n  - \"c\" # cc\n  - n\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr -= ["zz"] | .arr |= reverse | .arr[0] = "z""#, "arr:\n  - \"z\" # cc\n  - 'b' # cb\n  - a # ca\nk: 1 # ck\nj: 'x' # cj\n"),
        (SEQ, r#".arr[] |= . + "q" | .arr -= ["aq"]"#, "arr:\n  - 'bq' # cb\n  - \"cq\" # cc\nk: 1 # ck\nj: 'x' # cj\n"),
        (DUP, r#".arr -= ["b"] | .arr[1] = "z""#, "arr:\n  - \"a\" # c1\n  - z # c2\n  - a # c4\n"),
        (DUP, r#".arr -= ["a"] | .arr += ["n"]"#, "arr:\n  - 'b' # c3\n  - n\n"),
        (MAPS, r#".arr -= [{"k": "b", "v": 1}] | .arr[0].v = 9"#, "arr:\n  - k: a # c2\n    v: 9\n  # h3\n  - k: a # c3\n    v: 3\nm: {p: 'q'} # cm\n"),
        (FLOW, r#".arr -= ["a"] | .[.k][0] = "z""#, "arr: ['z', c] # carr\nk: arr\n"),
        (FLOW, r#".arr -= ["a", "b", "c"] | .arr += ["n"]"#, "arr:\n  - n\nk: arr # carr\n"),
    ];
    assert_rows(rows)
}

#[test]
fn writes_beside_a_move_that_are_matched_at_once_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SAME, r#".arr |= reverse | .arr[0].x = 5 | .n = .arr[0] | del(.n["1"])"#, "arr:\n  - 1: a # c\n    x: 5\n  - 1: a # c\nk: b\nn:\n  1: a # c\n  x: 5\n"),
        (SAME, r".arr |= reverse | (.n, .o) = .k", "arr:\n  - 1: a # c\n  - 1: a # c\nk: b\nn: b\no: b\n"),
    ];
    assert_rows(rows)
}
