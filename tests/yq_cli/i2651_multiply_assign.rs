//! #2651: an entry a `*=` merge writes keeps what its node carries (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

/// Runs each filter on `doc` and expects `doc` with one text replaced, which has to read back.
fn check(doc: &str, rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, old, new) in rows {
        assert!(doc.contains(old), "{filter}");
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out, code), (doc.replacen(old, new, 1), 0), "{filter}");
        let read = run_yq_stdin(".", &doc.replacen(old, new, 1), &["-o=json"])?;
        assert_eq!(read.1, 0, "{filter}");
    }
    Ok(())
}

#[test]
fn an_entry_a_merge_writes_takes_its_node_2651() -> Result<()> {
    let doc = r#"d: "s" # dc
f: {x: "p"} # fc
g:
  # kh
  k: 'q' # kc
  m: # mc
    z: 1 # zc
  w: {a: 1} # wc
"#;
    check(
        doc,
        &[
            (
                ".g *= {\"n\": .d}",
                "  w: {a: 1} # wc\n",
                "  w: {a: 1} # wc\n  n: \"s\" # dc\n",
            ),
            (
                ".g = .g * {\"n\": .d}",
                "  w: {a: 1} # wc\n",
                "  w: {a: 1} # wc\n  n: \"s\" # dc\n",
            ),
            (
                ".g |= . * {\"n\": .k}",
                "  w: {a: 1} # wc\n",
                "  w: {a: 1} # wc\n  n: 'q' # kc\n",
            ),
            (
                ". *= {\"g\": {\"n\": .d}}",
                "  w: {a: 1} # wc\n",
                "  w: {a: 1} # wc\n  n: \"s\" # dc\n",
            ),
            (
                ".g *= {\"n\": {\"z\": .d}, \"o\": [.d, .f]}",
                "  w: {a: 1} # wc\n",
                "  w: {a: 1} # wc\n  n:\n    z: \"s\" # dc\n  o:\n    - \"s\" # dc\n    - {x: \"p\"} # fc\n",
            ),
            (".g *= {\"k\": .d}", "k: 'q' # kc\n", "k: 's' # dc\n"),
            (
                ".g *=? {\"k\": .d, \"n\": .d}",
                "k: 'q' # kc\n",
                "k: 's' # dc\n",
            ),
            (".g *= {\"k\": \"lit\"}", "k: 'q' # kc\n", "k: 'lit' # kc\n"),
            (
                ".g *= {\"m\": .d}",
                "m: # mc\n    z: 1 # zc\n",
                "m: \"s\" # dc\n",
            ),
            (
                ".g *= {\"m\": {\"z\": .d}}",
                "z: 1 # zc\n",
                "z: \"s\" # dc\n",
            ),
            (".g *= {\"w\": .f}", "{a: 1} # wc", "{a: 1, x: \"p\"} # fc"),
            (
                ".g *= {\"n\": .d} | .q = 1",
                "  w: {a: 1} # wc\n",
                "  w: {a: 1} # wc\n  n: \"s\" # dc\nq: 1\n",
            ),
        ],
    )
}

#[test]
fn a_merged_mapping_brings_its_nodes_2651() -> Result<()> {
    let doc = r#"a:
  # kh
  k: 'q' # kc
  m: # mc
    z: 1 # zc
  o: x
  t: 1
b: # bc
  # nh
  n: "s" # nc
  # bkh
  k: "t" # bkc
  m:
    z: !!str 2
    # yh
    y: 0x10 # yc
  l: # lc
    - "i" # ic
"#;
    let old = r"a:
  # kh
  k: 'q' # kc
  m: # mc
    z: 1 # zc
  o: x
  t: 1
";
    let new = r#"a:
  # bkh
  k: 't' # bkc
  m: # mc
    z: !!str 2 # zc
    # yh
    y: 0x10 # yc
  o: x
  t: 1
  # nh
  n: "s" # nc
  l: # lc
    - "i" # ic
"#;
    check(
        doc,
        &[
            (
                ".a *= .b.m",
                "  t: 1\n",
                "  t: 1\n  z: !!str 2\n  # yh\n  y: 0x10 # yc\n",
            ),
            (
                ".a *= {\"m\": .b.m}",
                "    z: 1 # zc\n",
                "    z: !!str 2 # zc\n    # yh\n    y: 0x10 # yc\n",
            ),
            (
                ".a *= {\"l\": .b.l}",
                "  t: 1\n",
                "  t: 1\n  l:\n    - \"i\" # ic\n",
            ),
            (".a *= .b", old, new),
        ],
    )
}

#[test]
fn a_merged_flow_mapping_is_written_in_block_style_2651() -> Result<()> {
    let doc = r#"w: {p: 'v', q: {r: "x"}} # wc
l: ["h"] # lc
b:
  - "y"
a:
  k: 1 # kc
  s: # sc
    - 1
  u: {i: 1} # uc
  o: 2
q: 3
"#;
    check(
        doc,
        &[
            (
                ".a *= {\"n\": .w}",
                "  o: 2\nq: 3\n",
                "  o: 2\n  n:\n    p: 'v'\n    q:\n      r: \"x\"\nq: 3 # wc\n",
            ),
            (
                ".a *= {\"o\": .w}",
                "  o: 2\nq: 3\n",
                "  o:\n    p: 'v'\n    q:\n      r: \"x\"\nq: 3 # wc\n",
            ),
            (
                ".a *= {\"u\": .w}",
                "{i: 1} # uc",
                "{i: 1, p: 'v', q: {r: \"x\"}} # wc",
            ),
            (".a *= {\"k\": .l}", "k: 1 # kc", "k: [\"h\"] # lc"),
            (".a *= {\"s\": .b}", "- 1\n", "- \"y\"\n"),
        ],
    )
}

#[test]
fn a_flow_target_stays_flow_2651() -> Result<()> {
    let doc = r#"d: "s" # dc
w: {p: 'v'} # wc
a: {k: 2, m: {z: 1}} # ac
"#;
    check(
        doc,
        &[(".a *= .w", "m: {z: 1}} # ac", "m: {z: 1}, p: 'v'} # wc")],
    )
}

#[test]
fn a_key_of_the_same_text_is_one_entry_2651() -> Result<()> {
    let doc = r#"d: "s" # dc
m:
  1: a # c
  b: 2
"#;
    check(
        doc,
        &[
            (".m *= {\"1\": .d}", "1: a # c", "\"1\": \"s\" # dc"),
            (".m *= {\"b\": .d}", "b: 2", "b: \"s\" # dc"),
        ],
    )
}
