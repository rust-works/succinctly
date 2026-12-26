//! #5431: `.nan` element alignment, pure `map(select(..))`/`filter(..)` and `[] |=` scalar
//! transforms beside array rewrites, and mid-update emptied arrays (live-verified on yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin;

const NAN: &str = "arr:\n  - .nan # cn\n  - a # ca\n";
const SEQ: &str = "arr:\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\n";
const MAPS: &str = "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 2 # v2\n  # h3\n  - k: a # c3\n    v: 3 # v3\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn nan_elements_keep_their_comments_5431() -> Result<()> {
    let dup = "arr:\n  - .nan # c1\n  - a # ca\n  - .nan # c2\n";
    let maps = "arr:\n  - k: 2 # c2\n    v: .nan # vn\n  - k: 1 # c1\n    v: 3 # v3\n";
    #[rustfmt::skip]
    let rows = &[
        (NAN, r".arr |= reverse", "arr:\n  - a # ca\n  - .nan # cn\n"),
        ("arr:\n  - a # ca\n  - .nan # cn\n", r".arr |= sort", "arr:\n  - .nan # cn\n  - a # ca\n"),
        (NAN, r#".arr |= reverse | .arr[0] = "z""#, "arr:\n  - z # ca\n  - .nan # cn\n"),
        (NAN, r#".arr |= ["n"] + . | .arr |= reverse"#, "arr:\n  - a # ca\n  - .nan # cn\n  - n\n"),
        ("arr:\n  - a # ca\n  - .nan # cn\n  - b # cb\n", r".arr |= .[1:]", "arr:\n  - .nan # cn\n  - b # cb\n"),
        ("arr:\n  - [.nan, 1] # c0\n  - [2, 3] # c1\n", r".arr |= reverse", "arr:\n  - [2, 3] # c1\n  - [.nan, 1] # c0\n"),
        (dup, r".arr |= reverse", "arr:\n  - .nan # c2\n  - a # ca\n  - .nan # c1\n"),
        (dup, r".arr |= unique", "arr:\n  - .nan # c1\n  - a # ca\n"),
        (maps, r".arr |= sort_by(.k)", "arr:\n  - k: 1 # c1\n    v: 3 # v3\n  - k: 2 # c2\n    v: .nan # vn\n"),
        (maps, r".arr |= unique_by(.k)", "arr:\n  - k: 2 # c2\n    v: .nan # vn\n  - k: 1 # c1\n    v: 3 # v3\n"),
    ];
    assert_rows(rows)
}

#[test]
fn map_select_and_scalar_updates_beside_rewrites_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr |= map(select(. != "a")) | .arr |= map(. + "q")"#, "arr:\n  - 'bq' # cb\n  - \"cq\" # cc\n"),
        (SEQ, r#".arr |= map(select(. != "a")) | .arr |= reverse"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n"),
        (SEQ, r#".arr |= map(select(. != "a")) | .arr[0] = "z""#, "arr:\n  - 'z' # cb\n  - \"c\" # cc\n"),
        (SEQ, r#".arr |= filter(. != "a") | .arr |= reverse"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n"),
        (SEQ, r#".arr[] |= sub("a", "z") | .arr |= reverse"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\n"),
        (SEQ, r#".arr[] |= (. + "!" | upcase) | .arr |= reverse"#, "arr:\n  - \"C!\" # cc\n  - 'B!' # cb\n  - A! # ca\n"),
        (SEQ, r#".arr[] |= sub("a", "z") | .arr |= map(select(. != "b"))"#, "arr:\n  - z # ca\n  - \"c\" # cc\n"),
        (SEQ, r#"(.arr[] | select(. != "b")) |= sub("a", "z") | .arr |= reverse"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\n"),
        (SEQ, r".arr |= map(. |= upcase) | .arr |= reverse", "arr:\n  - \"C\" # cc\n  - 'B' # cb\n  - A # ca\n"),
        (SEQ, r#".arr[0] |= sub("a", "z") | .arr |= reverse"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\n"),
        (SEQ, r#"with(.arr; .[] |= sub("a", "z") | . |= reverse)"#, "arr:\n  - \"c\" # cc\n  - 'b' # cb\n  - z # ca\n"),
        ("arr: [a, 'b', \"c\"] # carr\n", r#".arr[] |= sub("a", "z") | .arr |= reverse"#, "arr: [\"c\", 'b', z] # carr\n"),
        ("arr:\n  - &p a # ca\n  - !t b # cb\n  - &q \"c\" # cc\n", r#".arr |= map(select(. != "a")) | .arr |= map(. + "q")"#, "arr:\n  - !t bq # cb\n  - &q \"cq\" # cc\n"),
        ("arr:\n  - \"a\" # c1\n  - b # c2\n  - 'a' # c3\n", r#".arr |= map(select(. != "b")) | .arr |= map(. + "q")"#, "arr:\n  - \"aq\" # c1\n  - 'aq' # c3\n"),
        (MAPS, r#".arr |= map(select(.k == "a")) | .arr |= reverse"#, "arr:\n  # h3\n  - k: a # c3\n    v: 3 # v3\n  - k: a # c2\n    v: 2 # v2\n"),
        (MAPS, r".arr |= map(.k |= upcase) | .arr |= reverse", "arr:\n  # h3\n  - k: A # c3\n    v: 3 # v3\n  - k: A # c2\n    v: 2 # v2\n  - k: B # c1\n    v: 1 # v1\n"),
        (MAPS, r".arr |= map(.v += 1) | .arr |= sort_by(.k)", "arr:\n  - k: a # c2\n    v: 3 # v2\n  # h3\n  - k: a # c3\n    v: 4 # v3\n  - k: b # c1\n    v: 2 # v1\n"),
        (MAPS, r".arr |= map(del(.v)) | .arr |= reverse", "arr:\n  # h3\n  - k: a # c3\n  - k: a # c2\n  - k: b # c1\n"),
        ("r: &x 1 # cx\nu: *x\narr:\n  - a\n  - a\n", r#".arr[] |= sub("a", "z") | .arr |= reverse"#, "r: &x 1 # cx\nu: *x\narr:\n  - z\n  - z\n"),
    ];
    assert_rows(rows)
}

#[test]
fn update_emptying_array_midway_drops_item_metadata_5431() -> Result<()> {
    let one_block = "arr:\n  - a # ca\n";
    let one_flow = "arr: [\"a\"] # k\nz: 1\n";
    #[rustfmt::skip]
    let rows = &[
        (one_block, r#".arr |= (.[1:] | .[0] = "n")"#, "arr:\n  - n\n"),
        (one_block, r#".arr |= (reverse | del(.[0]) | . += ["n"])"#, "arr:\n  - n\n"),
        (one_block, r#".arr |= (map(select(. != "a")) | .[0] = "n")"#, "arr:\n  - n\n"),
        (one_flow, r#".arr |= (.[1:] | .[0] = "n")"#, "arr: [n] # k\nz: 1\n"),
        (one_flow, r#".arr |= (.[1:] | ["n"] + .)"#, "arr: [n] # k\nz: 1\n"),
        (one_flow, r#".arr |= (map(select(. != "a")) | .[0] = "n")"#, "arr: [n] # k\nz: 1\n"),
        (one_flow, r#".arr |= (.[1:] | .[0] = "n") | .arr |= .[1:] | .arr[0] = "m""#, "arr:\n  - m\nz: 1 # k\n"),
        (one_flow, r#".arr |= (del(.[0]) | .[0] = "n" | reverse)"#, "arr:\n  - n\nz: 1 # k\n"),
        (one_flow, r#".arr |= (del(.[0]) | reverse | .[0] = "n")"#, "arr:\n  - n\nz: 1 # k\n"),
        ("arr: [\"a\", \"b\"] # k\nz: 1\n", r#".arr |= (del(.[0]) | .[1:] | .[0] = "n")"#, "arr: [n] # k\nz: 1\n"),
        ("arr: [a # ca\n] # k\n", r#".arr |= (.[1:] | .[0] = "n")"#, "arr: [n] # k\n"),
        ("arr: [] # k\nz: 1\n", r#".arr |= (.[1:] | .[0] = "n")"#, "arr:\n  - n\nz: 1 # k\n"),
        ("arr:\n  - [\"a\"] # x\n  - [\"b\", \"c\"] # y\n", r#".arr[] |= (.[1:] | . + ["n"])"#, "arr:\n  - [n] # x\n  - [\"c\", n] # y\n"),
        ("[\"a\"] # k\n", r#". |= (.[1:] | .[0] = "n")"#, "[n] # k\n"),
    ];
    assert_rows(rows)
}
