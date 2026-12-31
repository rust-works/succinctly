//! #10073: an update that builds a mapping or sequence around its node, or around each item, leaves
//! the tag, comment and quoting on the node inside, not on what is built (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "s:\n  - a # s0\n  - !secret b # s1\n  - 'c'\nz: 1 # z0\n";
const MAPS: &str = "# top\ns:\n  # h0\n  - k: 1 # k0\n    # hl\n    l: \"x\"\n  # h1\n  - !T # t1\n    k: 2\nz: 1\n";
const MAPPING: &str = "s:\n  p: a # c0\n  # h\n  q: !u 'b' # c1\nz: 1\n";
const FLOW: &str = "s:\n  - [1, 2] # i0\n  - {k: 1} # i1\nz: 1\n";
const EMPTY: &str = "s: [] # e\nz: 1\n";

/// Runs each filter on its document and expects yq's output, which has to read back.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
        let (_, code) = run_yq_stdin(".", &out, &["-o=json"])?;
        assert_eq!(code, 0, "{filter}: read back");
    }
    Ok(())
}

#[test]
fn an_update_around_each_item() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (DOC, r#".s |= map({"v": .})"#, "s:\n  - v: a # s0\n  - v: !secret b # s1\n  - v: 'c'\nz: 1 # z0\n"),
        (DOC, ".s |= map([.])", "s:\n  - - a # s0\n  - - !secret b # s1\n  - - 'c'\nz: 1 # z0\n"),
        (DOC, r#".s |= map({"w": 1, "v": .})"#, "s:\n  - w: 1\n    v: a # s0\n  - w: 1\n    v: !secret b # s1\n  - w: 1\n    v: 'c'\nz: 1 # z0\n"),
        (DOC, ".s |= map([[.]])", "s:\n  - - - a # s0\n  - - - !secret b # s1\n  - - - 'c'\nz: 1 # z0\n"),
        (DOC, ".s |= to_entries", "s:\n  - key: 0\n    value: a # s0\n  - key: 1\n    value: !secret b # s1\n  - key: 2\n    value: 'c'\nz: 1 # z0\n"),
        (DOC, r#"(.s |= map({"v": [.]}))"#, "s:\n  - v:\n      - a # s0\n  - v:\n      - !secret b # s1\n  - v:\n      - 'c'\nz: 1 # z0\n"),
        (MAPS, r#".s |= map({"v": .})"#, "# top\ns:\n  - v:\n      # h0\n      k: 1 # k0\n      # hl\n      l: \"x\"\n  - v: !T\n      # h1\n      k: 2 # t1\nz: 1\n"),
        (MAPS, ".s |= map([.])", "# top\ns:\n  - # h0\n    - k: 1 # k0\n      # hl\n      l: \"x\"\n  - - !T\n      # h1\n      k: 2 # t1\nz: 1\n"),
        (MAPS, ".s |= to_entries", "# top\ns:\n  - key: 0\n    value:\n      # h0\n      k: 1 # k0\n      # hl\n      l: \"x\"\n  - key: 1\n    value: !T\n      # h1\n      k: 2 # t1\nz: 1\n"),
        (MAPPING, r#".s |= map({"v": .})"#, "s:\n  - v: a # c0\n  - v: !u 'b' # c1\nz: 1\n"),
        (MAPPING, ".s |= to_entries", "s:\n  - key: p\n    value: a # c0\n  - key: q\n    # h\n    value: !u 'b' # c1\nz: 1\n"),
        (FLOW, r#".s |= map({"v": .})"#, "s:\n  - v: [1, 2] # i0\n  - v: {k: 1} # i1\nz: 1\n"),
        (FLOW, ".s |= map([.])", "s:\n  - - [1, 2] # i0\n  - - {k: 1} # i1\nz: 1\n"),
    ];
    check(rows)
}

#[test]
fn an_update_around_the_node_itself() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (DOC, r#".s |= {"v": .}"#, "s:\n  v:\n    - a # s0\n    - !secret b # s1\n    - 'c'\nz: 1 # z0\n"),
        (DOC, ".s |= [.]", "s:\n  - - a # s0\n    - !secret b # s1\n    - 'c'\nz: 1 # z0\n"),
        (DOC, r#".s[1] |= {"v": .}"#, "s:\n  - a # s0\n  - !secret\n    v: !secret b # s1\n  - 'c' # s1\nz: 1 # z0\n"),
        (DOC, ".s[1] |= [1, .]", "s:\n  - a # s0\n  - !secret\n    - 1\n    - !secret b # s1\n  - 'c' # s1\nz: 1 # z0\n"),
        (DOC, ".z |= [.]", "s:\n  - a # s0\n  - !secret b # s1\n  - 'c'\nz:\n  - 1 # z0\n"),
        (DOC, r#".z |= {"v": {"u": .}, "w": [1, 2]}"#, "s:\n  - a # s0\n  - !secret b # s1\n  - 'c'\nz:\n  v:\n    u: 1 # z0\n  w:\n    - 1\n    - 2\n"),
        (MAPPING, r#".s |= {"v": .}"#, "s:\n  v:\n    p: a # c0\n    # h\n    q: !u 'b' # c1\nz: 1\n"),
    ];
    check(rows)
}

#[test]
fn writes_elsewhere_after_it() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (DOC, r#".s |= map({"v": .}) | .z = 2"#, "s:\n  - v: a # s0\n  - v: !secret b # s1\n  - v: 'c'\nz: 2 # z0\n"),
        (DOC, r#".s |= map({"v": .}) | .n = 1"#, "s:\n  - v: a # s0\n  - v: !secret b # s1\n  - v: 'c'\nz: 1 # z0\nn: 1\n"),
        (DOC, ".s |= map([.]) | .n = .s", "s:\n  - - a # s0\n  - - !secret b # s1\n  - - 'c'\nz: 1 # z0\nn:\n  - - a # s0\n  - - !secret b # s1\n  - - 'c'\n"),
        (DOC, ".s |= [.] | del(.z)", "s:\n  - - a # s0\n    - !secret b # s1\n    - 'c'\n"),
        (DOC, r#".s |= {"v": .} | .z += 1"#, "s:\n  v:\n    - a # s0\n    - !secret b # s1\n    - 'c'\nz: 2 # z0\n"),
    ];
    check(rows)
}

/// A node keeps its own tag and comment where the write changes its kind, or gives each item back.
#[test]
fn other_writes_keep_the_comment_and_tag_of_the_node() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (DOC, r#".s[1] = {"v": 1}"#, "s:\n  - a # s0\n  - !secret\n    v: 1\n  - 'c' # s1\nz: 1 # z0\n"),
        (DOC, ".s[] = [1]", "s:\n  - - 1\n  - !secret # s0\n    - 1\n  - # s1\n    - 1\nz: 1 # z0\n"),
        (DOC, r#".s |= map({"v": 1})"#, "s:\n  - v: 1\n  - v: 1\n  - v: 1\nz: 1 # z0\n"),
        (DOC, r#".s |= map(. + "x")"#, "s:\n  - ax # s0\n  - !secret bx # s1\n  - 'cx'\nz: 1 # z0\n"),
        (DOC, ".s |= map(.)", "s:\n  - a # s0\n  - !secret b # s1\n  - 'c'\nz: 1 # z0\n"),
        (DOC, r#".s |= map(select(. != "a"))"#, "s:\n  - !secret b # s1\n  - 'c'\nz: 1 # z0\n"),
        (EMPTY, r#".s |= map([.]) | .s += ["n"]"#, "s:\n  - n\nz: 1 # e\n"),
        (EMPTY, r#".s |= map({"v": .})"#, "s: [] # e\nz: 1\n"),
    ];
    check(rows)
}
