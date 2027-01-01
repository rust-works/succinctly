//! #10145: `.a += .b` and `.a = .a + .b` wrote the entries taken from `b` without their quoting,
//! tags, styles and comments, so `"no"` became `no`. Every expected value was captured from yq
//! v4.53.3, but for the one comment that is left out of a flow mapping.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Runs each filter over `{a}b:{b}` and expects `{want}b:{b}`.
fn check(rows: &[(&str, &str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, a, b, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, &format!("{a}b:{b}"), &[])?;
        let want = format!("{want}b:{b}");
        if (code, &out) != (0, &want) {
            wrong.push(format!("{filter}:\n{out}expected:\n{want}{err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Runs each filter over `doc` and expects `want`.
fn check_whole(rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, doc, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        if (code, out.as_str()) != (0, *want) {
            wrong.push(format!("{filter}:\n{out}expected:\n{want}{err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

const NODES: &str = "
  t: !!str 2
  s: !x
    - 1
  m: !y {q: 1}
  f: >-
    a b
  l: |
    c
    d
  n: ~
";

const COMMENTED: &str = "
  # h
  n: [1, \"2\"] # c
  # f

  m:
    # in
    - \"x\" # y
  k: # on
    z: 'no'
";

const KEYS: &str = "
  \"1\": 'no'
  !x q: 1
  'yes': 2
";

#[test]
#[rustfmt::skip]
fn new_entries_keep_their_presentation_10145() -> Result<()> {
    check(&[
        (".a += .b", "a:\n  i: 1\n", " {TZ: \"no\", R: !Ref X}\n", "a:\n  i: 1\n  TZ: \"no\"\n  R: !Ref X\n"),
        (".a += .b", "a: {}\n", " {n: \"no\", m: !x 4}\n", "a:\n  n: \"no\"\n  m: !x 4\n"),
        (".a += .b", "a:\n  i: 1\n", NODES, format!("a:\n  i: 1{NODES}").as_str()),
        (".a += .b", "a:\n  i: 1\n", COMMENTED, format!("a:\n  i: 1{COMMENTED}").as_str()),
        (".a += .b", "a:\n  i: 1\n", KEYS, format!("a:\n  i: 1{KEYS}").as_str()),
    ])
}

#[test]
#[rustfmt::skip]
fn a_replaced_entry_keeps_its_key_and_takes_the_new_node_10145() -> Result<()> {
    let a = "a:\n  # above k\n  \"k\": 1 # one\n  # below k\n\n  t: !x 1\n  m: {p: 1}\n";
    let b = "\n  # bk\n  k: \"3\"\n  t: no\n  m:\n    q: \"no\" # c\n";
    let want = "a:\n  # above k\n  \"k\": \"3\"\n  # below k\n\n  t: no\n  m:\n    q: \"no\" # c\n";
    check(&[
        (".a += .b", a, b, want),
        (".a = .a + .b", a, b, want),
        (".a += .b", "a:\n  j: [1] # old\n", "\n  j:\n    - \"x\"\n", "a:\n  j:\n    - \"x\"\n"),
        (".a += .b", "a:\n  j:\n    - 1\n", "\n  j: [\"x\"] # new\n", "a:\n  j: [\"x\"] # new\n"),
        // The comment on the line of a key goes on to the next entry when the new node has its own.
        (".a += .b", "a:\n  k: # kc\n    x: 1\n  z: 1\n", "\n  k: \"3\" # bc\n", "a:\n  k: \"3\" # bc\n  z: 1 # kc\n"),
        (".a += .b", "a:\n  k: # kc\n    x: 1\n  z: 1\n", "\n  k: # bc\n    y: \"3\"\n", "a:\n  k: # kc\n    y: \"3\"\n  z: 1\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn a_date_and_a_date_in_quotes_keep_their_types_10145() -> Result<()> {
    check(&[(
        ".a += .b",
        "a:\n  i: \"x\"\n  d: old\n",
        "\n  i: 2025-01-01\n  e: 2025-01-02\n  f: \"2025-01-02\"\n  d: \"2025-01-02\"\n",
        "a:\n  i: 2025-01-01\n  d: \"2025-01-02\"\n  e: 2025-01-02\n  f: \"2025-01-02\"\n",
    )])
}

#[test]
#[rustfmt::skip]
fn a_flow_target_takes_the_quoting_and_tags_10145() -> Result<()> {
    check(&[
        (".a += .b", "a: {i: 1}\n", "\n  n: \"3\"\n  m:\n    k: \"z\"\n  l:\n    - \"q\"\n", "a: {i: 1, n: \"3\", m: {k: \"z\"}, l: [\"q\"]}\n"),
        // yq writes `a: {k: 1, n: "4", # four` and the closing brace on the next line.
        (".a += .b", "a: {k: 1}\n", "\n  n: \"4\" # four\n", "a: {k: 1, n: \"4\"}\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn each_target_takes_the_nodes_10145() -> Result<()> {
    let x = "x:\n  - m: 1\n  - m: 2\n";
    let b = "\n  n: \"no\" # c\n";
    let both = "x:\n  - m: 1\n    n: \"no\" # c\n  - m: 2\n    n: \"no\" # c\n";
    let last = "x:\n  - m: 1\n  - m: 2\n    n: \"no\" # c\n";
    check(&[
        (".x[] += .b", x, b, both),
        ("(.x[0], .x[1]) += .b", x, b, both),
        (".x[0] += .b | .x[1] += .b", x, b, both),
        ("(.x[] | select(.m == 2)) += .b", x, b, last),
        (".x[-1] += .b", x, b, last),
    ])
}

#[test]
#[rustfmt::skip]
fn a_stage_beside_the_addition_leaves_the_nodes_10145() -> Result<()> {
    let doc = "a:\n  i: 1\nb:\n  n: \"no\" # c\n";
    check_whole(&[
        (".z = 1 | .a += .b", doc, "a:\n  i: 1\n  n: \"no\" # c\nb:\n  n: \"no\" # c\nz: 1\n"),
        (".a += .b | .z = 1", doc, "a:\n  i: 1\n  n: \"no\" # c\nb:\n  n: \"no\" # c\nz: 1\n"),
        (".a += .b | del(.b)", doc, "a:\n  i: 1\n  n: \"no\" # c\n"),
        (".a += .b | .b.n = \"x\"", doc, "a:\n  i: 1\n  n: \"no\" # c\nb:\n  n: \"x\" # c\n"),
        (".a += .b | .c = .a", doc, "a:\n  i: 1\n  n: \"no\" # c\nb:\n  n: \"no\" # c\nc:\n  i: 1\n  n: \"no\" # c\n"),
        (
            ".a += .b | .a += .c",
            "a:\n  i: 1\nb:\n  n: \"no\" # c\nc:\n  i: \"9\" # nn\n",
            "a:\n  i: \"9\" # nn\n  n: \"no\" # c\nb:\n  n: \"no\" # c\nc:\n  i: \"9\" # nn\n",
        ),
        (". += .b", "i: 1\nb:\n  j: \"2\" # c\n", "i: 1\nb:\n  j: \"2\" # c\nj: \"2\" # c\n"),
        (
            ".d.a += .d",
            "d:\n  i: 1\n  a:\n    i: \"2\" # q\n    j: \"no\"\n",
            "d:\n  i: 1\n  a:\n    i: 1\n    j: \"no\"\n    a:\n      i: \"2\" # q\n      j: \"no\"\n",
        ),
    ])
}
