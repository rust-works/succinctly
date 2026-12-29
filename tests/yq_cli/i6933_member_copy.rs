//! #6933: a mapping or sequence that `omit` or `del` leaves of another node and `=` writes elsewhere
//! keeps the presentation yq's copy of the node brings: the source's flow style, comment and tag, and
//! the quoting, style and comments of every member left.
//!
//! Every expected output in `ROWS` was captured live from pinned yq v4.53.3. `DIFFERS` pins the
//! recorded differences (docs/compliance/yq/limitations.md).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const FLOW: &str = "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\n";
const BLOCK: &str =
    "b: # bc\n  # hx\n  x: \"1\" # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\nk: 1\n";
const NEST: &str = "o:\n  x: 1 # xc\n  # hw\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\n";
const TAGGED: &str =
    "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: !!map {a: 1, b: 'c'}\nk: {old: 1} # kc\n";
const FOOT: &str = "f:\n  # h1\n  a: 1\n  b: \"2\"\n  # foot\nk: 1\n";
const TYPED: &str =
    "m: {1: \"a\", x: 3, true: 't'} # mc\nd: {x: 3, s: {1: \"a\", \"1\": 'b'}} # dc\n";
const ANCHOR: &str = "m: &x {x: 1, y: \"two\"} # mc\na: *x\nn: {x: 1, y: &q \"two\"} # nc\nr: *q\n";
const SAME: &str = "o: {x: 1, y: &q \"two\", z: 'z'} # oc\nr: *q\n";
const ITEMS: &str = "s: [\"b\", 'a'] # sc\nm: {x: 1, y: \"two\"} # mc\nz: [{q: 1, r: 2}]\n";

/// Document, filter and whole output.
type Row = (&'static str, &'static str, &'static str);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (FLOW, ".n = (.m | omit([\"x\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | del(.x))", "m: {y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".k = (.m | omit([\"x\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".k = (.m | del(.x))", "m: {y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".s = (.m | omit([\"x\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: {y: \"two\", z: '3'} # mc\nk: old # kc\n"),
    (FLOW, ".n = (.m | omit([\"x\"]) | omit([\"y\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {z: '3'} # mc\n"),
    (FLOW, ".n = (.m | del(.x) | del(.y))", "m: {z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {z: '3'} # mc\n"),
    (FLOW, ".n = (.m | omit([\"x\"]) | del(.y))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {z: '3'} # mc\n"),
    (FLOW, ".n = (.m | pick([\"x\", \"y\"]) | omit([\"x\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {y: \"two\"} # mc\n"),
    (FLOW, ".n = (.m | omit([\"x\", \"y\", \"z\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {} # mc\n"),
    (FLOW, ".n = (.m | omit([\"zz\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {x: 1, y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | del(.zz))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {x: 1, y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | omit([]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {x: 1, y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.s | omit([0]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: [2, 3] # sc\n"),
    (FLOW, ".n = (.s | omit([(length - 1)]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: [1, 2] # sc\n"),
    (FLOW, ".n = (.s | del(.[0]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [2, 3] # sc\nk: old # kc\nn: [2, 3] # sc\n"),
    (FLOW, "(.n, .k) = (.m | omit([\"x\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: {y: \"two\", z: '3'} # mc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n.deep = (.m | omit([\"x\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn:\n  deep: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | omit([\"x\"])) | .k = .n", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: {y: \"two\", z: '3'} # mc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | del(.x)) | .k = .n", "m: {y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: {y: \"two\", z: '3'} # mc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | del(.x)) | .k = .m", "m: {y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: {y: \"two\", z: '3'} # mc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | omit([\"x\"])) | .m.y = 9", "m: {x: 1, y: 9, z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | del(.x)) | .m.y = 9", "m: {y: 9, z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".q = 1 | .n = (.m | omit([\"x\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nq: 1\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".q = 1 | .n = (.m | del(.x))", "m: {y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nq: 1\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | omit([\"x\"])) | .q = 1", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {y: \"two\", z: '3'} # mc\nq: 1\n"),
    (FLOW, ".n = (.m | omit([\"x\"])) | del(.n) | .n.y = \"two\" | .n.z = \"3\"", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn:\n  y: two\n  z: \"3\"\n"),
    (FLOW, ".m = (.m | omit([\"x\"])) | .n = (.m | omit([\"zz\"]))", "m: {y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".m = (.m | omit([\"x\"]))", "m: {y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\n"),
    (FLOW, ".n = (.m | omit([\"x\"])) | .m.x += 1", "m: {x: 2, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: {y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | omit([\"x\"])) | del(.s)", "m: {x: 1, y: \"two\", z: '3'} # mc\nk: old # kc\nn: {y: \"two\", z: '3'} # mc\n"),
    (BLOCK, ".n = (.b | omit([\"x\"]))", "b: # bc\n  # hx\n  x: \"1\" # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\nk: 1\nn:\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n"),
    (BLOCK, ".n = (.b | del(.x))", "b: # bc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\nk: 1\nn:\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\n"),
    (BLOCK, ".k = (.b | omit([\"y\"]))", "b: # bc\n  # hx\n  x: \"1\" # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\nk:\n  # hx\n  x: \"1\" # xc\n  s: [1, \"a\"] # sc\n"),
    (BLOCK, ".k = (.b | del(.y))", "b: # bc\n  # hx\n  x: \"1\" # xc\n  s: [1, \"a\"] # sc\nk:\n  # hx\n  x: \"1\" # xc\n  s: [1, \"a\"] # sc\n"),
    (BLOCK, ".n = (.b | omit([\"x\", \"y\", \"s\"]))", "b: # bc\n  # hx\n  x: \"1\" # xc\n  # hy\n  y: 'q' # yc\n  s: [1, \"a\"] # sc\nk: 1\nn: {}\n"),
    (NEST, ".n = (.o | omit([\"x\"]))", "o:\n  x: 1 # xc\n  # hw\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\nn:\n  # hw\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n"),
    (NEST, ".n = (.o | del(.x))", "o:\n  # hw\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\nn:\n  # hw\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n"),
    (NEST, ".n = (.o | del(.w.p))", "o:\n  x: 1 # xc\n  # hw\n  w: {q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\nn:\n  x: 1 # xc\n  # hw\n  w: {q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n"),
    (NEST, ".z = (.o.w | omit([\"p\"]))", "o:\n  x: 1 # xc\n  # hw\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: {q: 'z'} # wc\n"),
    (NEST, ".o.n = (.o.w | del(.p))", "o:\n  x: 1 # xc\n  # hw\n  w: {q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n  n: {q: 'z'} # wc\nz: 1\n"),
    (NEST, ".n = (.o | pick([\"x\", \"w\"]) | del(.x))", "o:\n  x: 1 # xc\n  # hw\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\nn:\n  # hw\n  w: {p: \"1\", q: 'z'} # wc\n"),
    (TAGGED, ".n = (.m | omit([\"x\"]))", "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: !!map {a: 1, b: 'c'}\nk: {old: 1} # kc\nn: !foo {\"y\": !!str 2, 'w': ~} # mc\n"),
    (TAGGED, ".n = (.m | del(.x))", "m: !foo {\"y\": !!str 2, 'w': ~} # mc\nt: !!map {a: 1, b: 'c'}\nk: {old: 1} # kc\nn: !foo {\"y\": !!str 2, 'w': ~} # mc\n"),
    (TAGGED, ".k = (.m | omit([\"x\"]))", "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: !!map {a: 1, b: 'c'}\nk: !foo {\"y\": !!str 2, 'w': ~} # mc\n"),
    (TAGGED, ".k = (.t | omit([\"a\"]))", "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: !!map {a: 1, b: 'c'}\nk: {b: 'c'} # kc\n"),
    (TAGGED, ".k = (.t | del(.a))", "m: !foo {x: 1, \"y\": !!str 2, 'w': ~} # mc\nt: !!map {b: 'c'}\nk: {b: 'c'} # kc\n"),
    (FOOT, ".n = (.f | omit([\"a\"]))", "f:\n  # h1\n  a: 1\n  b: \"2\"\n  # foot\nk: 1\nn:\n  b: \"2\"\n  # foot\n"),
    (FOOT, ".n = (.f | del(.a))", "f:\n  b: \"2\"\n  # foot\nk: 1\nn:\n  b: \"2\"\n  # foot\n"),
    (FOOT, ".n = (.f | omit([\"b\"]))", "f:\n  # h1\n  a: 1\n  b: \"2\"\n  # foot\nk: 1\nn:\n  # h1\n  a: 1\n"),
    (TYPED, ".n = (.m | omit([\"x\"]))", "m: {1: \"a\", x: 3, true: 't'} # mc\nd: {x: 3, s: {1: \"a\", \"1\": 'b'}} # dc\nn: {1: \"a\", true: 't'} # mc\n"),
    (TYPED, ".n = (.m | del(.x))", "m: {1: \"a\", true: 't'} # mc\nd: {x: 3, s: {1: \"a\", \"1\": 'b'}} # dc\nn: {1: \"a\", true: 't'} # mc\n"),
    (TYPED, ".n = (.m | omit([1]))", "m: {1: \"a\", x: 3, true: 't'} # mc\nd: {x: 3, s: {1: \"a\", \"1\": 'b'}} # dc\nn: {x: 3, true: 't'} # mc\n"),
    (TYPED, ".n = (.m | omit([\"1\"]))", "m: {1: \"a\", x: 3, true: 't'} # mc\nd: {x: 3, s: {1: \"a\", \"1\": 'b'}} # dc\nn: {1: \"a\", x: 3, true: 't'} # mc\n"),
    (TYPED, ".n = (.d | omit([\"x\"]))", "m: {1: \"a\", x: 3, true: 't'} # mc\nd: {x: 3, s: {1: \"a\", \"1\": 'b'}} # dc\nn: {s: {1: \"a\", \"1\": 'b'}} # dc\n"),
    (ANCHOR, ".k = (.m | omit([\"x\"]))", "m: &x {x: 1, y: \"two\"} # mc\na: *x\nn: {x: 1, y: &q \"two\"} # nc\nr: *q\nk: {y: \"two\"} # mc\n"),
    (ANCHOR, ".k = (.n | omit([\"y\"]))", "m: &x {x: 1, y: \"two\"} # mc\na: *x\nn: {x: 1, y: &q \"two\"} # nc\nr: *q\nk: {x: 1} # nc\n"),
    (SAME, ".o = (.o | omit([\"x\"]))", "o: {y: &q \"two\", z: 'z'} # oc\nr: *q\n"),
    (ITEMS, ".k = (.s | sort) | del(.z[-1].q)", "s: [\"b\", 'a'] # sc\nm: {x: 1, y: \"two\"} # mc\nz: [{r: 2}]\nk: ['a', \"b\"] # sc\n"),
    (ITEMS, ".k = (.m | omit([\"x\"])) | del(.z[-1].q)", "s: [\"b\", 'a'] # sc\nm: {x: 1, y: \"two\"} # mc\nz: [{r: 2}]\nk: {y: \"two\"} # mc\n"),
];

/// A read through an alias, an anchor inside the copy, a literal written over the copy, a copy into the
/// node it reads, and a scalar source.
#[rustfmt::skip]
const DIFFERS: &[Row] = &[
    (FLOW, ".n = (.k | del(.x))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn: old\n"),
    (ANCHOR, ".k = (.a | omit([\"x\"]))", "m: &x {x: 1, y: \"two\"} # mc\na: *x\nn: {x: 1, y: &q \"two\"} # nc\nr: *q\nk:\n  y: two\n"),
    (ANCHOR, ".k = (.n | omit([\"x\"]))", "m: &x {x: 1, y: \"two\"} # mc\na: *x\nn: {x: 1, y: &q \"two\"} # nc\nr: *q\nk: {y: \"two\"} # nc\n"),
    (FLOW, ".n = (.m | omit([\"x\"])) | .n = {\"y\": \"two\", \"z\": \"3\"}", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [1, 2, 3] # sc\nk: old # kc\nn:\n  y: two\n  z: \"3\"\n"),
    (FLOW, ".m.n = (.m | omit([\"x\"]))", "m: {x: 1, y: \"two\", z: '3', n: {y: two, z: \"3\", n: null}} # mc\ns: [1, 2, 3] # sc\nk: old # kc\n"),
];

#[test]
fn what_omit_or_del_leaves_keeps_presentation_when_written_elsewhere_6933() -> Result<()> {
    check(ROWS)
}

#[test]
fn what_the_member_copy_does_not_follow_6933() -> Result<()> {
    check(DIFFERS)
}

fn check(rows: &[Row]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter} over {doc:?}\n  expected: {expected:?}\n  ours:     {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
