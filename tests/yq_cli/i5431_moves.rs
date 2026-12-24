//! #5431: an array whose items were moved (`reverse`, a sort, a slice, a prepend) and then written
//! inside. Each item keeps its own comment and quotes, where they used to stay at the slot the item
//! had left. Every row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "arr:\n  - a # ca\n  - b # cb\n  - c # cc\n";
const DUP: &str = "arr:\n  - \"a\" # c1\n  - a # c2\n  - 'b' # c3\n";
const FLOW: &str = "arr: [\"a\", 'b', c] # carr\nother:\n  - x # ox\n";
const MAPS: &str = "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\n";
const ROOT: &str = "- a # ca\n- b # cb\n";
const ANCH: &str = "arr:\n  - &p a # ca\n  - !t b # cb\n  - &q \"c\" # cc\n";
const NEST: &str = "arr:\n  - - 5 # five\n    - 4 # four\n  - - 3 # three\n    - 2 # two\n";
const HEADS: &str = "arr: # k\n  # h1\n  - a # ca\n  # h2\n  - b # cb\n";
const INTS: &str = "arr:\n  - 1: a # c1\n    x: 2 # cx\n  - y: b # c2\n";
const INTF: &str = "arr: [{1: a, x: 2}, {y: b}]\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_write_after_items_moved_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr |= reverse | .arr[0] = "z""#, "arr:\n  - z # cc\n  - b # cb\n  - a # ca\n"),
        (SEQ, r#".arr = (.arr | reverse) | .arr[1] = "z""#, "arr:\n  - c # cc\n  - z # cb\n  - a # ca\n"),
        (SEQ, r#".arr |= reverse | .arr[-1] |= . + "q""#, "arr:\n  - c # cc\n  - b # cb\n  - aq # ca\n"),
        (SEQ, r#".arr |= reverse | .arr[0] += "q""#, "arr:\n  - cq # cc\n  - b # cb\n  - a # ca\n"),
        (SEQ, r#".arr |= reverse | .arr[] |= . + "q""#, "arr:\n  - cq # cc\n  - bq # cb\n  - aq # ca\n"),
        (SEQ, r#".arr |= reverse | .arr[4] = "z""#, "arr:\n  - c # cc\n  - b # cb\n  - a # ca\n  - null\n  - z\n"),
        (SEQ, r#".arr |= .[1:] | .arr[0] = "z""#, "arr:\n  - z # cb\n  - c # cc\n"),
        (SEQ, r#".arr = .arr[1:] | .arr[0] = "z""#, "arr:\n  - z # cb\n  - c # cc\n"),
        (SEQ, r#".arr = ["n"] + .arr | .arr[1] = "z""#, "arr:\n  - n\n  - z # ca\n  - b # cb\n  - c # cc\n"),
        (SEQ, r#".arr |= ["n"] + . | del(.arr[1])"#, "arr:\n  - n\n  - b # cb\n  - c # cc\n"),
        (SEQ, r#".x = 1 | .arr |= reverse | .arr[0] = "z""#, "arr:\n  - z # cc\n  - b # cb\n  - a # ca\nx: 1\n"),
        (SEQ, r#".arr |= reverse | .x = 1 | .arr[0] = "z""#, "arr:\n  - z # cc\n  - b # cb\n  - a # ca\nx: 1\n"),
        (SEQ, r#".arr |= reverse | .arr[0] = "z" | .arr[1] = "y""#, "arr:\n  - z # cc\n  - y # cb\n  - a # ca\n"),
        (SEQ, r#".arr |= . + ["m"] | .arr[0] = "z""#, "arr:\n  - z # ca\n  - b # cb\n  - c # cc\n  - m\n"),
        (SEQ, r#".arr |= map(. + "q") | .arr[0] = "z""#, "arr:\n  - z # ca\n  - bq # cb\n  - cq # cc\n"),
        (DUP, r#".arr |= reverse | .arr[0] = "z""#, "arr:\n  - 'z' # c3\n  - a # c2\n  - \"a\" # c1\n"),
        (DUP, r#".arr |= reverse | .arr[1] = "z""#, "arr:\n  - 'b' # c3\n  - z # c2\n  - \"a\" # c1\n"),
        (DUP, r".arr |= reverse | del(.arr[1])", "arr:\n  - 'b' # c3\n  - \"a\" # c1\n"),
        (DUP, r#".arr |= unique | .arr[0] = "z""#, "arr:\n  - \"z\" # c1\n  - 'b' # c3\n"),
        (DUP, r".arr |= sort | del(.arr[0])", "arr:\n  - a # c2\n  - 'b' # c3\n"),
        (FLOW, r#".arr |= reverse | .arr[0] = "z""#, "arr: [z, 'b', \"a\"] # carr\nother:\n  - x # ox\n"),
        (ROOT, r#". |= reverse | .[0] = "z""#, "- z # cb\n- a # ca\n"),
        (ROOT, r". |= reverse | del(.[0])", "- a # ca\n"),
        (ANCH, r#".arr |= reverse | .arr[0] = "z""#, "arr:\n  - &q \"z\" # cc\n  - !t b # cb\n  - &p a # ca\n"),
        (ANCH, r#".arr |= reverse | .arr[1] = "z""#, "arr:\n  - &q \"c\" # cc\n  - !t z # cb\n  - &p a # ca\n"),
        (HEADS, r#".arr |= reverse | .arr[0] = "z""#, "arr: # k\n  # h2\n  - z # cb\n  # h1\n  - a # ca\n"),
        (HEADS, r".arr |= reverse | del(.arr[0])", "arr: # k\n  # h1\n  - a # ca\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_write_inside_a_moved_item_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (MAPS, r".arr |= reverse | .arr[0].v = 9", "arr:\n  # h3\n  - k: a # c3\n    v: 9\n  - k: a # c2\n    v: 2\n  - k: b # c1\n    v: 1 # v1\n"),
        (MAPS, r".arr |= sort_by(.k) | .arr[0].v += 1", "arr:\n  - k: a # c2\n    v: 3\n  # h3\n  - k: a # c3\n    v: 3\n  - k: b # c1\n    v: 1 # v1\n"),
        (MAPS, r".arr |= unique_by(.k) | .arr[1].v = 9", "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 9\n"),
        (MAPS, r".arr |= sort_by(.k) | del(.arr[0].v)", "arr:\n  - k: a # c2\n  # h3\n  - k: a # c3\n    v: 3\n  - k: b # c1\n    v: 1 # v1\n"),
        (MAPS, r".arr |= reverse | .arr[].v += 1", "arr:\n  # h3\n  - k: a # c3\n    v: 4\n  - k: a # c2\n    v: 3\n  - k: b # c1\n    v: 2 # v1\n"),
        (MAPS, r#".arr |= reverse | .arr[0].w = "z""#, "arr:\n  # h3\n  - k: a # c3\n    v: 3\n    w: z\n  - k: a # c2\n    v: 2\n  - k: b # c1\n    v: 1 # v1\n"),
        (NEST, r".arr[1] |= reverse | .arr[1][0] = 7", "arr:\n  - - 5 # five\n    - 4 # four\n  - - 7 # two\n    - 3 # three\n"),
        (NEST, r".arr |= reverse | .arr[1][0] = 7", "arr:\n  - - 3 # three\n    - 2 # two\n  - - 7 # five\n    - 4 # four\n"),
        (NEST, r".arr |= reverse | .arr[0] |= reverse | .arr[0][0] = 7", "arr:\n  - - 7 # two\n    - 3 # three\n  - - 5 # five\n    - 4 # four\n"),
        (INTS, r".arr |= reverse | .arr[0].y = 9", "arr:\n  - y: 9 # c2\n  - 1: a # c1\n    x: 2 # cx\n"),
        (INTS, r#".arr |= reverse | .arr[1]["1"] = 5"#, "arr:\n  - y: b # c2\n  - 1: 5 # c1\n    x: 2 # cx\n"),
        (INTS, r#".arr |= reverse | .arr[0]["true"] = 5"#, "arr:\n  - y: b # c2\n    \"true\": 5\n  - 1: a # c1\n    x: 2 # cx\n"),
        (INTF, r".arr |= reverse | del(.arr[1].x)", "arr: [{y: b}, {1: a}]\n"),
    ];
    assert_rows(rows)
}
