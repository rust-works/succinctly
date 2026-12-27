//! #5431: comment-dropping `map` builtins (`upcase`, `downcase`, `trim`, `sub`), multi-step
//! `map(select(..) | ..)` stages, and multi-target `del(.arr[0], .arr[1])` beside array rewrites
//! (live-verified on yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "arr:\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\n";
const DUP: &str = "arr:\n  - \"a\" # c1\n  - a # c2\n  - 'b' # c3\n";
const FLOW: &str = "arr: [\"a\", 'b', c] # carr\n";
const ANCH: &str = "arr:\n  - &p a # ca\n  - !t b # cb\n  - &q \"c\" # cc\n";
const HEADS: &str = "arr: # k\n  # h1\n  - a # ca\n  # h2\n  - 'b' # cb\n  # h3\n  - \"c\" # cc\n";
const MAPS: &str = "arr:\n  - k: b # c1\n    v: 1 # v1\n  - k: a # c2\n    v: 2 # v2\n  # h3\n  - k: a # c3\n    v: 3 # v3\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn map_comment_dropping_builtins_5431() -> Result<()> {
    let up = "arr:\n  - A # ca\n  - 'B' # cb\n  - \"C\" # cc\n";
    let trim = "arr:\n  - \" a \" # ca\n  - ' b ' # cb\n  - \"c \" # cc\n";
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r".arr |= map(upcase)", "arr:\n  - A\n  - 'B'\n  - \"C\"\n"),
        (up, r".arr |= map(downcase)", "arr:\n  - a\n  - 'b'\n  - \"c\"\n"),
        (trim, r".arr |= map(trim)", "arr:\n  - \"a\"\n  - 'b'\n  - \"c\"\n"),
        (SEQ, r#".arr |= map(sub("a", "z"))"#, "arr:\n  - z\n  - b\n  - c\n"),
        (SEQ, r".arr |= map(upcase) | .arr |= reverse", "arr:\n  - \"C\"\n  - 'B'\n  - A\n"),
        (SEQ, r#".arr[0] = "z" | .arr |= map(upcase) | .arr |= reverse"#, "arr:\n  - \"C\"\n  - 'B'\n  - Z\n"),
        (SEQ, r#".arr |= map(sub("a", "z")) | .arr |= reverse"#, "arr:\n  - c\n  - b\n  - z\n"),
        (SEQ, r#".arr[0] = "z" | .arr |= map(sub("a", "z")) | .arr |= reverse"#, "arr:\n  - c\n  - b\n  - z\n"),
        (trim, r".arr |= map(trim) | .arr |= reverse", "arr:\n  - \"c\"\n  - 'b'\n  - \"a\"\n"),
        (SEQ, r#".arr |= map(upcase) | .arr[0] = "z""#, "arr:\n  - z\n  - 'B'\n  - \"C\"\n"),
        (SEQ, r#".arr |= map(sub("a", "x")) | .arr[0] = "z""#, "arr:\n  - z\n  - b\n  - c\n"),
        (SEQ, r".arr = (.arr | map(upcase)) | .arr |= reverse", "arr:\n  - \"C\"\n  - 'B'\n  - A\n"),
        (SEQ, r#".arr = (.arr | map(sub("a", "z"))) | .arr |= reverse"#, "arr:\n  - c\n  - b\n  - z\n"),
        (SEQ, r"with(.arr; . |= map(upcase))", "arr:\n  - A\n  - 'B'\n  - \"C\"\n"),
        (SEQ, r".arr |= (map(upcase) | reverse)", "arr:\n  - \"C\"\n  - 'B'\n  - A\n"),
        (DUP, r".arr |= map(upcase) | .arr |= reverse", "arr:\n  - 'B'\n  - A\n  - \"A\"\n"),
        (FLOW, r".arr |= map(upcase) | .arr |= reverse", "arr: [C, 'B', \"A\"] # carr\n"),
        (FLOW, r#".arr |= map(sub("a", "z")) | .arr |= reverse"#, "arr: [c, b, z] # carr\n"),
        (ANCH, r".arr |= map(upcase) | .arr |= reverse", "arr:\n  - \"C\"\n  - !t B\n  - A\n"),
        (ANCH, r#".arr |= map(sub("a", "z")) | .arr |= reverse"#, "arr:\n  - c\n  - b\n  - z\n"),
        (HEADS, r".arr |= map(upcase) | .arr |= reverse", "arr: # k\n  - \"C\"\n  - 'B'\n  - A\n"),
        ("arr:\n  - !!str 5 # c5\n  - 'b' # cb\n", r".arr |= map(upcase) | .arr |= reverse", "arr:\n  - 'B'\n  - !!str 5\n"),
        ("arr: [] # k\n", r".arr |= map(upcase)", "arr: [] # k\n"),
        ("arr:\n  - - \"a\" # ca\n    - 'b' # cb\n  - - c # cc\n", r".arr[0] |= map(upcase) | .arr |= reverse", "arr:\n  - - c # cc\n  - - \"A\"\n    - 'B'\n"),
    ];
    assert_rows(rows)?;
    let (out, code) = run_yq_stdin(
        r".arr |= map(upcase) | .arr |= reverse",
        SEQ,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((out.as_str(), code), ("{\"arr\":[\"C\",\"B\",\"A\"]}\n", 0));
    Ok(())
}

#[test]
fn map_select_and_mutate_in_one_step_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr |= map(select(. != "a") | . + "q")"#, "arr:\n  - 'bq' # cb\n  - \"cq\" # cc\n"),
        (SEQ, r#".arr |= map(select(. != "a") | . + "q") | .arr |= reverse"#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n"),
        (SEQ, r#".arr |= reverse | .arr |= map(select(. != "a") | . + "q")"#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n"),
        (SEQ, r#".arr = (.arr | map(select(. != "a") | . + "q")) | .arr |= reverse"#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n"),
        (SEQ, r#".arr |= (map(select(. != "a") | . + "q") | reverse)"#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n"),
        (SEQ, r#"with(.arr; . |= map(select(. != "a") | . + "q") | . |= reverse)"#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n"),
        (SEQ, r#".arr |= map(select(. != "a") | upcase) | .arr |= reverse"#, "arr:\n  - \"C\"\n  - 'B'\n"),
        (SEQ, r#".arr |= map(select(. != "a") | sub("b", "z")) | .arr |= reverse"#, "arr:\n  - c\n  - z\n"),
        (SEQ, r#".arr |= map(select(. != "a") | . |= upcase) | .arr |= reverse"#, "arr:\n  - \"C\" # cc\n  - 'B' # cb\n"),
        (SEQ, r#".arr |= map(. + "q" | upcase) | .arr |= reverse"#, "arr:\n  - \"CQ\"\n  - 'BQ'\n  - AQ\n"),
        (SEQ, r#".arr |= map(upcase | . + "q") | .arr |= reverse"#, "arr:\n  - \"Cq\"\n  - 'Bq'\n  - Aq\n"),
        (SEQ, r#".arr |= map(. + "q" | select(. != "aq")) | .arr |= reverse"#, "arr:\n  - \"cq\" # cc\n  - 'bq' # cb\n"),
        (SEQ, r#".arr |= map(select(. != "a") | select(. != "b") | . + "q")"#, "arr:\n  - \"cq\" # cc\n"),
        (DUP, r#".arr |= map(select(. != "b") | . + "q") | .arr |= reverse"#, "arr:\n  - aq # c2\n  - \"aq\" # c1\n"),
        (FLOW, r#".arr |= map(select(. != "a") | . + "q") | .arr |= reverse"#, "arr: [cq, 'bq'] # carr\n"),
        ("arr: [a, 'b'] # k\n", r#".arr |= (map(select(false) | . + "q") | . + ["n"])"#, "arr: [n] # k\n"),
        ("arr: [a, 'b'] # k\n", r#".arr |= map(select(false) | . + "q")"#, "arr: [] # k\n"),
        (ANCH, r#".arr |= map(select(. != "a") | . + "q") | .arr |= reverse"#, "arr:\n  - &q \"cq\" # cc\n  - !t bq # cb\n"),
        (HEADS, r#".arr |= map(select(. != "a") | . + "q")"#, "arr: # k\n  # h2\n  - 'bq' # cb\n  # h3\n  - \"cq\" # cc\n"),
        (MAPS, r#".arr |= map(select(.k == "a") | .v += 1) | .arr |= reverse"#, "arr:\n  # h3\n  - k: a # c3\n    v: 4 # v3\n  - k: a # c2\n    v: 3 # v2\n"),
        (MAPS, r#".arr |= map(select(.k == "a") | .v = 9 | .w = 2) | .arr |= reverse"#, "arr:\n  # h3\n  - k: a # c3\n    v: 9 # v3\n    w: 2\n  - k: a # c2\n    v: 9 # v2\n    w: 2\n"),
        (MAPS, r#".arr |= map(select(.k == "a") | del(.v)) | .arr |= reverse"#, "arr:\n  # h3\n  - k: a # c3\n  - k: a # c2\n"),
        (MAPS, r#".arr |= map(select(.k == "a") | .k |= upcase) | .arr |= reverse"#, "arr:\n  # h3\n  - k: A # c3\n    v: 3 # v3\n  - k: A # c2\n    v: 2 # v2\n"),
        ("arr:\n  x: a\n  y: b\nz: 1 # cz\n", r#".arr |= map(select(. != "a") | . + "q")"#, "arr:\n  - bq\nz: 1 # cz\n"),
    ];
    assert_rows(rows)?;
    let (out, code) = run_yq_stdin(
        r#".arr |= map(select(. != "a") | . + "q") | .arr |= reverse"#,
        SEQ,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((out.as_str(), code), ("{\"arr\":[\"cq\",\"bq\"]}\n", 0));
    Ok(())
}

#[test]
fn multi_index_del_beside_array_rewrites_5431() -> Result<()> {
    let four = "arr:\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\n  - d # cd\n";
    let ints = "arr:\n  - 1: a # c1\n    x: 2 # cx\n  - y: b # c2\n  - z: c # c3\n";
    let same = "arr: [a, a, a]\nk: arr # K\n";
    let guard = "arr:\n  - k: a\n    v: 1\n  - k: a\n    v: 1\nk: arr\n";
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r".arr |= reverse | del(.arr[0], .arr[1])", "arr:\n  - a # ca\n"),
        (SEQ, r".arr |= reverse | del(.arr[0], .arr[2])", "arr:\n  - 'b' # cb\n"),
        (SEQ, r".arr |= reverse | del(.arr[0], .arr[0])", "arr:\n  - a # ca\n"),
        (SEQ, r".arr |= reverse | del(.arr[-1], .arr[-2])", "arr:\n  - \"c\" # cc\n"),
        (four, r".arr |= reverse | del(.arr[0, 2])", "arr:\n  - \"c\" # cc\n  - a # ca\n"),
        (four, r"del(.arr[0], .arr[1]) | .arr |= reverse", "arr:\n  - d # cd\n  - \"c\" # cc\n"),
        ("arr:\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\nz: 1 # cz\n", r".arr |= reverse | del(.arr[0], .arr[1], .z)", "arr:\n  - a # ca\n"),
        (SEQ, r".arr |= reverse | with(.arr; del(.[0], .[1]))", "arr:\n  - a # ca\n"),
        ("arr:\n  - a # ca\n  - 'b' # cb\n  - \"c\" # cc\nk: arr\n", r".arr |= reverse | del(.[.k][0], .[.k][1])", "arr:\n  - a # ca\nk: arr\n"),
        (FLOW, r".arr |= reverse | del(.arr[0], .arr[1])", "arr: [\"a\"] # carr\n"),
        ("arr: [a, 'b'] # carr\n", r#".arr |= reverse | del(.arr[0], .arr[1]) | .arr += ["n"]"#, "arr:\n  - n\n"),
        (MAPS, r".arr |= reverse | del(.arr[0].v, .arr[1].v)", "arr:\n  # h3\n  - k: a # c3\n  - k: a # c2\n  - k: b # c1\n    v: 1 # v1\n"),
        (ints, r".arr |= reverse | del(.arr[0], .arr[1])", "arr:\n  - 1: a # c1\n    x: 2 # cx\n"),
        (same, r".arr |= reverse | del(.arr[1:])", "k: arr # K\n"),
        (same, r".arr |= reverse | del(.)", ""),
        (guard, r".arr |= reverse | del(.arr[0], .arr[0].v)", "arr:\n  - k: a\n    v: 1\nk: arr\n"),
        (guard, r".arr |= reverse | del(.arr[0], .arr[1].v)", "arr:\n  - k: a\nk: arr\n"),
        (guard, r".arr |= reverse | del(.[.k][0], .[.k][0].v)", "arr:\n  - k: a\n    v: 1\nk: arr\n"),
    ];
    assert_rows(rows)?;
    let (out, code) = run_yq_stdin(
        r".arr |= reverse | del(.arr[0], .arr[1])",
        SEQ,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((out.as_str(), code), ("{\"arr\":[\"a\"]}\n", 0));
    Ok(())
}
