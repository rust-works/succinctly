//! #9967: an entry that a `*=n` merge adds keeps what its node carries (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const DEF: &str = r#"def:
  image: "nginx" # ic
  "port": 80 # pc
  env: # ec
    # ah
    A: '1' # ac
  args: ["-x"] # xc
"#;

/// Runs `filter` on `doc` and expects `want`, which has to read back.
fn check(filter: &str, doc: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    let json = run_yq_stdin(filter, doc, &["-o=json"])?;
    assert_eq!(
        run_yq_stdin(".", want, &["-o=json"])?,
        json,
        "{filter}: read back"
    );
    Ok(())
}

/// The list of services, with `first` and `second` added to its items.
fn services(first: &str, second: &str) -> String {
    format!(
        "svc:\n  - name: a # na\n    port: 1 # pa\n{first}  - name: b\n    env:\n      A: 2\n      B: 3 # bb\n{second}"
    )
}

#[test]
fn an_entry_a_default_adds_keeps_its_node_9967() -> Result<()> {
    let doc = format!("{DEF}{}", services("", ""));
    let a = "    image: \"nginx\" # ic\n    env:\n      A: '1' # ac\n    args: [\"-x\"] # xc\n";
    let b = "    image: \"nginx\" # ic\n    port: 80 # pc\n    args: [\"-x\"] # xc\n";
    let built = "    c: \"nginx\" # ic\n    l:\n      - [\"-x\"] # xc\n    m:\n      z: '1' # ac\n";
    for (filter, first, second) in [
        (".svc[] *=n .def", a, b),
        (".svc[] *=+n .def", a, b),
        (".def as $d | .svc[] *=n $d", a, b),
        (".svc[0] *=n .def", a, ""),
        (".svc[0] = .svc[0] *n .def", a, ""),
        ("(.svc[] | select(.port)) *=n .def", a, ""),
        (
            ".svc[] *=n {\"c\": .def.image, \"l\": [.def.args], \"m\": {\"z\": .def.env.A}}",
            built,
            built,
        ),
        (
            ".svc[] |= . *n {\"n\": .name}",
            "    n: a # na\n",
            "    n: b\n",
        ),
        (".svc[] *=n {\"x\": 1}", "    x: 1\n", "    x: 1\n"),
    ] {
        check(filter, &doc, &format!("{DEF}{}", services(first, second)))?;
    }
    check(
        ".def as $d | .svc[] *=n $d | del(.def)",
        &doc,
        &services(a, b),
    )
}

/// yq creates the keys and mappings anew, and leaves what the target holds alone.
#[test]
fn a_new_entry_takes_no_key_presentation_9967() -> Result<()> {
    for (doc, added) in [
        (
            "def:\n  x: ~ # xc\n  y: # yc\n  w: null # wc\ng:\n  a: 1\n",
            "  x: ~ # xc\n  y:\n  w: null # wc\n",
        ),
        (
            "def:\n  \"a b\": 1\n  # above\n  'on': 2\n  \"1\": 3\n  !!str 2: 4\n  !foo k: 5\n  m: # mc\n    \"in\": 6 # in\ng:\n  a: 1\n",
            "  a b: 1\n  on: 2\n  \"1\": 3\n  \"2\": 4\n  k: 5\n  m:\n    in: 6 # in\n",
        ),
    ] {
        check(".g *=n .def", doc, &format!("{doc}{added}"))?;
    }
    check(
        ".g *=n .def",
        "def:\n  m:\n    p: \"1\" # p\n    n: '2' # n\n  k: \"3\" # k\ng:\n  # mh\n  m: # mc\n    p: 5 # own\n  k: 4\n",
        "def:\n  m:\n    p: \"1\" # p\n    n: '2' # n\n  k: \"3\" # k\ng:\n  # mh\n  m: # mc\n    p: 5 # own\n    n: '2' # n\n  k: 4\n",
    )
}

#[test]
fn a_new_flow_mapping_turns_block_9967() -> Result<()> {
    check(
        ".g *=n .def",
        "def:\n  s: {a: \"b\"} # sc\n  e: {}\n  l: [\"p\", {q: 'r'}]\ng:\n  a: 1\nz: 1\n",
        "def:\n  s: {a: \"b\"} # sc\n  e: {}\n  l: [\"p\", {q: 'r'}]\ng:\n  a: 1\n  s:\n    a: \"b\"\n  e: {}\n  l: [\"p\", {q: 'r'}]\nz: 1 # sc\n",
    )?;
    check(
        ".g *=n .def",
        "def: {x: \"s\", y: {k: \"v\"}} # dc\ng: {}\n",
        "def: {x: \"s\", y: {k: \"v\"}} # dc\ng:\n  x: \"s\"\n  y:\n    k: \"v\"\n",
    )
}

/// yq creates a mapping with members without its `!!map`. Other tags stay, as does all a sequence
/// holds.
#[test]
fn a_new_mapping_takes_no_map_tag_9967() -> Result<()> {
    let head = "def:\n  m: !!map\n    a: 1\n    n: !!map {b: !!str 2}\n  e: !!map {}\n  l: !!seq\n    - !!map\n      q: 1\n    - !!map {r: 1}\n  c: !bar\n    d: !!map\n      z: 1\ng:\n  a: 1\n";
    let added = "  m:\n    a: 1\n    n:\n      b: !!str 2\n  e: !!map {}\n  l: !!seq\n    - !!map\n      q: 1\n    - !!map {r: 1}\n  c: !bar\n    d:\n      z: 1\n";
    let want = format!("{head}{added}");
    check(".g *=n .def", head, &want)?;
    check(".def as $d | .g *=n $d", head, &want)?;
    let built = "  p:\n    a: 1\n    n:\n      b: !!str 2\n  q:\n    - !!map\n      a: 1\n      n: !!map {b: !!str 2}\n";
    check(
        ".g *=n {\"p\": .def.m, \"q\": [.def.m]}",
        head,
        &format!("{head}{built}"),
    )
}

#[test]
fn a_new_entry_beside_an_anchor_or_in_with_9967() -> Result<()> {
    check(
        ".g *=n .def",
        "def: {p: \"x\"}\ng: &g\n  a: 1\nh: *g\n",
        "def: {p: \"x\"}\ng: &g\n  a: 1\n  p: \"x\"\nh: *g\n",
    )?;
    check(
        "with(.g; . *=n .def)",
        "g:\n  def:\n    x: \"s\" # c\n  a: 1\n",
        "g:\n  def:\n    x: \"s\" # c\n  a: 1\n  x: \"s\" # c\n",
    )
}

/// Shapes that still print plain, where yq keeps the quoting and comments (`limitations.md`).
#[test]
fn a_new_entry_that_still_prints_plain_9967() -> Result<()> {
    check(
        ".g *=n .def",
        "def:\n  p: \"x\" # c\ng: {a: 1}\n",
        "def:\n  p: \"x\" # c\ng: {a: 1, p: x}\n",
    )?;
    // Only the anchored node is left out.
    check(
        ".g *=n .def",
        "def:\n  p: &p \"x\" # c\n  q: \"y\" # d\ng:\n  a: 1\n",
        "def:\n  p: &p \"x\" # c\n  q: \"y\" # d\ng:\n  a: 1\n  p: x\n  q: \"y\" # d\n",
    )
}
