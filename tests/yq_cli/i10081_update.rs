//! #10081: an update that replaces a node by one of its own members (`.a |= .x`, `with(.a; . = .x)`)
//! keeps the member's tag, quoting, style and comments, as `.a = .a.x` does (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const REF: &str = "a:\n  x: !Ref y # c\n  k: 1\nb: \"s\" # bc\n";
const LIST: &str = "l:\n- [!Ref a, \"yes\"]\n- !Sub b\n";
const NEST: &str = "m:\n  a:\n    x:\n      # h\n      p: !t 1\n      q: \"2\" # q\n  n: 3\n";
const TWO: &str = "a:\n  x: !Ref y # c\nb:\n  x: [1, 'v'] # bv\n  k: 2\nz: 1 # z\n";
const SEQ: &str = "s:\n  - x: !t a # c0\n  - x: \"b\" # c1\n";
const ROOT: &str = "# top\nm:\n  a: !t 1 # c\n  b: \"2\"\nz: 1\n";

/// Runs each filter on its document and expects yq's output.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc}");
    }
    Ok(())
}

#[test]
fn an_update_by_a_member_keeps_the_members_presentation() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (REF, ".a |= .x", "a: !Ref y # c\nb: \"s\" # bc\n"),
        (LIST, ".l |= .[0]", "l: [!Ref a, \"yes\"]\n"),
        ("l:\n- - a\n  - b\n- !Sub z\n", ".l |= .[0]", "l:\n  - a\n  - b\n"),
        ("d: {r: !GetAtt X.Y, s: 1}\n", ".d |= .r", "d: !GetAtt X.Y\n"),
        ("a: {x: \"q\"} # ac\n", ".a |= .x", "a: \"q\" # ac\n"),
        ("a:\n  x: {p: 'q', r: !t 1} # xc\n", ".a |= (.x)", "a: {p: 'q', r: !t 1} # xc\n"),
        ("a: !T\n  x: !U\n    p: \"q\"\n", ".a |= .x", "a: !T\n  p: \"q\"\n"),
        ("a:\n  x: !!str 5\n", ".a |= .x", "a: !!str 5\n"),
        (NEST, ".m.a |= .x", "m:\n  a:\n    # h\n    p: !t 1\n    q: \"2\" # q\n  n: 3\n"),
        (NEST, ".m |= .a.x", "m:\n  # h\n  p: !t 1\n  q: \"2\" # q\n"),
        (NEST, ".m.a |= (.x | .q)", "m:\n  a: \"2\" # q\n  n: 3\n"),
        (SEQ, ".s[0] |= .x", "s:\n  - !t a # c0\n  - x: \"b\" # c1\n"),
        (SEQ, ".s |= .[1].x", "s: \"b\" # c1\n"),
        (ROOT, ". |= .m", "# top\na: !t 1 # c\nb: \"2\"\n"),
    ];
    check(rows)
}

#[test]
fn a_with_that_replaces_its_node_by_a_member_does_too() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (REF, "with(.a; . = .x)", "a: !Ref y # c\nb: \"s\" # bc\n"),
        (LIST, "with(.l; . = .[0])", "l: [!Ref a, \"yes\"]\n"),
        (NEST, "with(.m.a; . = .x)", "m:\n  a:\n    # h\n    p: !t 1\n    q: \"2\" # q\n  n: 3\n"),
        (NEST, "with(.m; .a = .a.x)", "m:\n  a:\n    # h\n    p: !t 1\n    q: \"2\" # q\n  n: 3\n"),
    ];
    check(rows)
}

#[test]
fn a_literal_added_to_or_merged_into_the_member() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (NEST, ".m.a |= .x * {\"z\": 1}", "m:\n  a:\n    # h\n    p: !t 1\n    q: \"2\" # q\n    z: 1\n  n: 3\n"),
        (NEST, ".m.a |= (.x + {\"z\": \"k\"})", "m:\n  a:\n    # h\n    p: !t 1\n    q: \"2\" # q\n    z: k\n  n: 3\n"),
        (REF, ".a |= .x + \"s\"", "a: !Ref ys # c\nb: \"s\" # bc\n"),
        ("a:\n  x: [1, \"b\"] # c\n", ".a |= .x + [3]", "a: [1, \"b\", 3] # c\n"),
    ];
    check(rows)
}

#[test]
fn beside_other_writes() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (REF, ".a |= .x | .b = 2", "a: !Ref y # c\nb: 2 # bc\n"),
        (REF, ".b = 2 | .a |= .x", "a: !Ref y # c\nb: 2 # bc\n"),
        (REF, ".b = 2 | .a = .a.x", "a: !Ref y # c\nb: 2 # bc\n"),
        (TWO, ".a |= .x | .b |= .x", "a: !Ref y # c\nb: [1, 'v'] # bv\nz: 1 # z\n"),
        (TWO, ".a = .a.x | .b = .b.x | .z = 3", "a: !Ref y # c\nb: [1, 'v'] # bv\nz: 3 # z\n"),
        (TWO, ".z += 1 | .b |= .x", "a:\n  x: !Ref y # c\nb: [1, 'v'] # bv\nz: 2 # z\n"),
        (REF, "del(.b) | .a |= .x", "a: !Ref y # c\n"),
        (REF, ".a.x = \"n\" | .a |= .x", "a: !Ref n # c\nb: \"s\" # bc\n"),
        (REF, ".a |= .x | .c = .a", "a: !Ref y # c\nb: \"s\" # bc\nc: !Ref y # c\n"),
        (REF, ".c = .a | .a |= .x", "a: !Ref y # c\nb: \"s\" # bc\nc:\n  x: !Ref y # c\n  k: 1\n"),
        (NEST, ".m.a |= .x | .m.a.q = 5", "m:\n  a:\n    # h\n    p: !t 1\n    q: 5 # q\n  n: 3\n"),
        (REF, ".b as $v | .a |= .x | .d = $v", "a: !Ref y # c\nb: \"s\" # bc\nd: \"s\" # bc\n"),
        ("s:\n  - x: !t a # c0\n  - x: \"b\" # c1\na:\n  x: !Ref y # c\n", ".s |= map([.]) | .a |= .x", "s:\n  - - x: !t a # c0\n  - - x: \"b\" # c1\na: !Ref y # c\n"),
    ];
    check(rows)
}

#[test]
fn a_member_that_is_not_there_leaves_a_null() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        ("a:\n  y: \"1\" # c\n", ".a |= .x", "a: null\n"),
        (SEQ, ".s[0] |= .y", "s:\n  - null\n  - x: \"b\" # c1\n"),
        ("a:\n  x: ~\nb: 1\n", ".a.x |= .p", "a:\n  x: null\nb: 1\n"),
    ];
    check(rows)
}
