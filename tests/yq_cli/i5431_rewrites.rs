//! #5431: an array written through its `[]`, or whole, and then rewritten whole. Each item keeps its
//! own comment and quotes, where they used to stay at the slot the item had left.
//! Every row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "arr:\n  - a # ca\n  - b # cb\n  - c # cc\n";
const DUP: &str = "arr:\n  - \"a\" # c1\n  - a # c2\n  - 'b' # c3\n";
const FLOW: &str = "arr: [\"a\", 'b', c] # carr\nother:\n  - x # ox\n";
const MAPS: &str = "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\n";
const ROOT: &str = "- a # ca\n- b # cb\n";
const EMPTY: &str = "arr:\n  - a # ca\n  - b # cb\nother: [] # oo\n";
const ANCH: &str = "arr:\n  - &p a # ca\n  - !t b # cb\n  - &q \"c\" # cc\n";
const NEST: &str = "arr:\n  - - 5 # five\n    - 4 # four\n  - - 3 # three\n    - 2 # two\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_fan_out_write_before_an_array_rewrite_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr[] |= . + "q" | .arr |= reverse"#, "arr:\n  - cq # cc\n  - bq # cb\n  - aq # ca\n"),
        (SEQ, r#".arr[] += "q" | .arr = (.arr | reverse)"#, "arr:\n  - cq # cc\n  - bq # cb\n  - aq # ca\n"),
        (SEQ, r#"(.arr[] | select(. != "b")) |= . + "q" | .arr |= reverse"#, "arr:\n  - cq # cc\n  - b # cb\n  - aq # ca\n"),
        (SEQ, r#".arr[] |= . + "q" | .arr |= .[1:]"#, "arr:\n  - bq # cb\n  - cq # cc\n"),
        (DUP, r#".arr[] |= . + "q" | .arr |= reverse"#, "arr:\n  - 'bq' # c3\n  - aq # c2\n  - \"aq\" # c1\n"),
        (MAPS, r#".arr[].v += 1 | .arr |= reverse"#, "arr:\n  # h3\n  - k: a # c3\n    v: 4\n  - k: a # c2\n    v: 3\n  - k: b # c1\n    v: 2 # v1\n"),
        (MAPS, r#".arr[].v |= . * 2 | .arr |= sort_by(.k)"#, "arr:\n  - k: a # c2\n    v: 4\n  # h3\n  - k: a # c3\n    v: 6\n  - k: b # c1\n    v: 2 # v1\n"),
        (MAPS, r#".arr[].z += 1 | .arr |= reverse"#, "arr:\n  # h3\n  - k: a # c3\n    v: 3\n    z: 1\n  - k: a # c2\n    v: 2\n    z: 1\n  - k: b # c1\n    v: 1 # v1\n    z: 1\n"),
        (NEST, r#".arr[][] |= . + 1 | .arr |= reverse"#, "arr:\n  - - 4 # three\n    - 3 # two\n  - - 6 # five\n    - 5 # four\n"),
        (NEST, r#".arr[0][] |= . + 1 | .arr[0] |= reverse"#, "arr:\n  - - 5 # four\n    - 6 # five\n  - - 3 # three\n    - 2 # two\n"),
        (ROOT, r#".[] |= . + "q" | . |= reverse"#, "- bq # cb\n- aq # ca\n"),
        (ANCH, r#".arr[] |= . + "q" | .arr |= reverse"#, "arr:\n  - &q \"cq\" # cc\n  - !t bq # cb\n  - &p aq # ca\n"),
    ];
    assert_rows(rows)
}

#[test]
fn two_whole_writes_of_an_array_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr |= map(. + "q") | .arr |= reverse"#, "arr:\n  - cq # cc\n  - bq # cb\n  - aq # ca\n"),
        (SEQ, r#".arr |= map(. + "q") | .arr = (.arr | reverse)"#, "arr:\n  - cq # cc\n  - bq # cb\n  - aq # ca\n"),
        (SEQ, r#".arr |= map(. + "q") | .arr = ["n"] + .arr"#, "arr:\n  - n\n  - aq # ca\n  - bq # cb\n  - cq # cc\n"),
        (SEQ, r#".arr |= map(. + "q") | .arr |= .[1:]"#, "arr:\n  - bq # cb\n  - cq # cc\n"),
        (SEQ, r#".arr |= map(. + "q") | .arr = .arr[1:]"#, "arr:\n  - bq # cb\n  - cq # cc\n"),
        (SEQ, r#".arr += ["a"] | .arr |= reverse"#, "arr:\n  - a\n  - c # cc\n  - b # cb\n  - a # ca\n"),
        (SEQ, r#".arr += ["a"] | .arr = (.arr | reverse)"#, "arr:\n  - a\n  - c # cc\n  - b # cb\n  - a # ca\n"),
        (SEQ, r#".arr |= . + ["a"] | .arr |= .[1:]"#, "arr:\n  - b # cb\n  - c # cc\n  - a\n"),
        (SEQ, r#".arr |= reverse | .arr |= map(. + "q")"#, "arr:\n  - cq # cc\n  - bq # cb\n  - aq # ca\n"),
        (SEQ, r#".arr |= reverse | .arr = ["a"] + .arr"#, "arr:\n  - a\n  - c # cc\n  - b # cb\n  - a # ca\n"),
        (SEQ, r#".arr = .arr + ["a"] | .arr |= reverse"#, "arr:\n  - a\n  - c # cc\n  - b # cb\n  - a # ca\n"),
        (SEQ, r#".arr |= map(. + "q") | .arr |= reverse | del(.arr[0])"#, "arr:\n  - bq # cb\n  - aq # ca\n"),
        (SEQ, r#".arr += "a" | .arr |= reverse | .arr[0] = "z""#, "arr:\n  - z\n  - c # cc\n  - b # cb\n  - a # ca\n"),
        (DUP, r#".arr |= map(. + "q") | .arr |= reverse"#, "arr:\n  - 'bq' # c3\n  - aq # c2\n  - \"aq\" # c1\n"),
        (FLOW, r#".arr |= map(. + "q") | .arr |= reverse"#, "arr: [cq, 'bq', \"aq\"] # carr\nother:\n  - x # ox\n"),
        (ANCH, r#".arr |= map(. + "q") | .arr |= reverse"#, "arr:\n  - &q \"cq\" # cc\n  - !t bq # cb\n  - &p aq # ca\n"),
        (MAPS, r#".arr |= ["n"] + . | .arr |= reverse"#, "arr:\n  # h3\n  - k: a # c3\n    v: 3\n  - k: a # c2\n    v: 2\n  - k: b # c1\n    v: 1 # v1\n  - n\n"),
        (MAPS, r#".arr += [{"k": "a"}] | .arr |= sort_by(.k)"#, "arr:\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\n  - k: a\n  - k: b # c1\n    v: 1 # v1\n"),
    ];
    assert_rows(rows)
}

/// A pipe with a stage that wraps, unwraps or copies the items is matched at once, by value: a stage
/// alone would lose the comments, quotes and anchors that the last one brings back.
#[test]
fn items_wrapped_or_copied_keep_their_presentation_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (MAPS, r#".arr |= map({"n": .}) | .arr |= reverse | .arr |= map(.n)"#, "arr:\n  # h3\n  - k: a # c3\n    v: 3\n  - k: a # c2\n    v: 2\n  - k: b # c1\n    v: 1 # v1\n"),
        (MAPS, r#".arr |= map({"n": .}) | .arr |= map(.n) | .arr |= . + ["m"]"#, "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\n  - m\n"),
        (MAPS, r#".arr |= map({"n": .}) | .arr |= map(.n) | .arr += ["m"]"#, "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\n  - m\n"),
        (MAPS, r#".arr |= map([.]) | .arr |= flatten"#, "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 2\n  # h3\n  - k: a # c3\n    v: 3\n"),
        (DUP, r#".arr |= [.] | .arr |= flatten"#, "arr:\n  - \"a\" # c1\n  - a # c2\n  - 'b' # c3\n"),
        (DUP, r#".arr |= {"x": .} | .arr |= .x"#, "arr:\n  - \"a\" # c1\n  - a # c2\n  - 'b' # c3\n"),
        (DUP, r#".arr |= {"x": .} | .arr |= .x | .arr |= map(. + "q")"#, "arr:\n  - \"aq\" # c1\n  - aq # c2\n  - 'bq' # c3\n"),
        (SEQ, r#".arr |= map([.]) | .arr |= reverse | .arr |= map(.[0])"#, "arr:\n  - c # cc\n  - b # cb\n  - a # ca\n"),
        (SEQ, r#".arr[] |= [.] | .arr |= flatten"#, "arr:\n  - a # ca\n  - b # cb\n  - c # cc\n"),
        (ANCH, r#".arr = [.arr[0]] | .arr |= reverse"#, "arr:\n  - &p a # ca\n"),
        (ANCH, r#".arr = [.arr[1], .arr[0]] | .arr |= sort"#, "arr:\n  - &p a # ca\n  - !t b # cb\n"),
        (ANCH, r#".arr |= reverse | .arr = [.arr[1], .arr[0]]"#, "arr:\n  - !t b # cb\n  - &q \"c\" # cc\n"),
        (ANCH, r#".arr += ["a"] | .arr = [.arr[0]]"#, "arr:\n  - &p a # ca\n"),
        (ANCH, r#".arr = [.arr[0]] | .arr = ["n"] + .arr"#, "arr:\n  - n\n  - &p a # ca\n"),
        (EMPTY, r#".arr |= reverse | .arr = .other + .arr"#, "arr:\n  - b # cb\n  - a # ca\nother: [] # oo\n"),
    ];
    assert_rows(rows)
}
