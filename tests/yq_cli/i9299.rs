//! #9299: merge writes (`*=`, `.a = .a * .b`, `. *= {"a": .b}`, `|=`/`with`), plain typed right
//! keys over string keys, chained merges (`.a * (.b * .a)`), and literal string keys in writes.
//! Every expected output was verified against yq v4.53.3.

use crate::run_yq_stdin;

#[rustfmt::skip]
const CASES: &[(&str, &str, &str)] = &[
    // Flags, nesting, arrays, update/with, multi-target, anchors, and multi-stage pipe safety.
    (".a *=n .b", "a:\n  k: x\nb:\n  \"k\": y\n", "a:\n  k: x\nb:\n  \"k\": y\n"),
    (".a *= .b", "a:\n  m:\n    k: x\nb:\n  m:\n    \"k\": y\n", "a:\n  m:\n    \"k\": y\nb:\n  m:\n    \"k\": y\n"),
    (r#". *= {"a": {"m": .b}}"#, "a:\n  m:\n    k: x\nb:\n  \"k\": y\n", "a:\n  m:\n    \"k\": y\nb:\n  \"k\": y\n"),
    (".a *=d .b", "a:\n  - k: x\nb:\n  - \"k\": y\n", "a:\n  - \"k\": y\nb:\n  - \"k\": y\n"),
    (".a *=d .b", "a:\n  - k: x\nb:\n  - k: y\n", "a:\n  - k: y\nb:\n  - k: y\n"),
    (".a *= .b", "a:\n  k: x\nb:\n  k: y\n", "a:\n  k: y\nb:\n  k: y\n"),
    (".a *= .b.m", "a:\n  \"1\": x\nb:\n  m:\n    1: y\n", "a:\n  1: y\nb:\n  m:\n    1: y\n"),
    (".a |= . * .sub", "a:\n  k: x\n  sub:\n    \"k\": y\n", "a:\n  \"k\": y\n  sub:\n    \"k\": y\n"),
    ("with(.a; . *= .sub)", "a:\n  k: x\n  sub:\n    \"k\": y\n", "a:\n  \"k\": y\n  sub:\n    \"k\": y\n"),
    (r#"with(.a; . *= {"1": 4})"#, "a:\n  !!int 1: x\n", "a:\n  \"1\": 4\n"),
    ("with(.a; . *=c .b)", "a:\n  k: x\n  b:\n    k: y\n", "a:\n  k: y\n  b:\n    k: y\n"),
    ("with(.a; . *= (.b | del(.z)))", "a:\n  k: x\n  b:\n    k: y\n    z: 1\n", "a:\n  k: y\n  b:\n    k: y\n    z: 1\n"),
    ("(.a, .c) *= .b", "a:\n  k: x\nc:\n  k: w\nb:\n  \"k\": y\n", "a:\n  \"k\": y\nc:\n  \"k\": y\nb:\n  \"k\": y\n"),
    (".a *= .b | .c = 1", "a:\n  k: x\nb:\n  \"k\": y\n", "a:\n  \"k\": y\nb:\n  \"k\": y\nc: 1\n"),
    (".c = 1 | .a *= .b", "a:\n  k: x\nb:\n  \"k\": y\n", "a:\n  \"k\": y\nb:\n  \"k\": y\nc: 1\n"),
    (r#".c = 1 | .a *= {"1": 4}"#, "a:\n  !!int 1: x\n", "a:\n  \"1\": 4\nc: 1\n"),
    (r#".b = {"k": "y"} | .a *= .b"#, "a:\n  k: x\nb:\n  \"k\": y\n", "a:\n  k: y\nb:\n  k: y\n"),
    (".b = .c | .a = .a * .b", "a:\n  k: x\nb:\n  \"k\": y\nc:\n  k: y\n", "a:\n  k: y\nb:\n  k: y\nc:\n  k: y\n"),
    ("del(.a) | .a *= .b", "a:\n  \"k\": x\nb:\n  k: y\n", "b:\n  k: y\na:\n  k: y\n"),
    (".a *= .b | .a = .c", "a:\n  k: x\nb:\n  \"k\": y\nc:\n  k: y\n", "a:\n  k: y\nb:\n  \"k\": y\nc:\n  k: y\n"),
    (".a[0] *= .b | del(.a[0])", "a:\n  - k: x\n  - k: y\nb:\n  \"k\": y\n", "a:\n  - k: y\nb:\n  \"k\": y\n"),
    (".a = .a * .b", "a: &anc\n  k: x\n  keep: &keep z\nc: *keep\nb:\n  \"k\": y\n", "a: &anc\n  \"k\": y\n  keep: &keep z\nc: *keep\nb:\n  \"k\": y\n"),
    // Comment 1 (with_entries strings stay quoted) & Comment 2 (chained merges & value_absent).
    (r#".a * (.b | with_entries(.key = "1"))"#, "a: {\"1\": x}\nb: {z: y}\n", "{\"1\": y}\n"),
    (r#".a * (.b | with_entries(.key = "1"))"#, "a: {1: x}\nb: {z: y}\n", "{\"1\": y}\n"),
    (".a * (.b | with_entries(.key = 1))", "a: {\"1\": x}\nb: {z: y}\n", "{1: y}\n"),
    (r#".a * (.b | with_entries(.key = "true"))"#, "a: {\"true\": x}\nb: {z: y}\n", "{\"true\": y}\n"),
    (".a * .b", "a:\n  k: # left\nb:\n  k: null\n", "k: null # left\n"),
    (".a *n .b", "a:\n  k: # left\nb:\n  k: null\n", "k: null # left\n"),
    (".a *n .b", "a:\n  k: # left\nb:\n  j: 1\n", "k: # left\nj: 1\n"),
    // Comment 3: literal string keys in writes, expr keys, and duplicate-key fallback.
    (r#".a = .a * {"1": 4}"#, "a:\n  k: x\n", "a:\n  k: x\n  \"1\": 4\n"),
    (r#".a = .a * {"1": 4}"#, "a:\n  !!int 1: x\n", "a:\n  \"1\": 4\n"),
    (r#".a = .a * {"1": 4}"#, "a:\n  &p 1: x\n", "a:\n  \"1\": 4\n"),
    (r#".a *= {"1": .a.k}"#, "a:\n  k: x\n", "a:\n  k: x\n  \"1\": x\n"),
    (r#".a *= {"1": .a.k}"#, "a:\n  !!int 1: x\n  k: y\n", "a:\n  \"1\": y\n  k: y\n"),
    (r#".a *= {"k": .b.k, "k": .c.k}"#, "a:\n  k: x\nb:\n  k: y\nc:\n  k: z\n", "a:\n  k: z\nb:\n  k: y\nc:\n  k: z\n"),
    (".a *= {1: .a.k}", "a:\n  \"1\": x\n  k: y\n", "a:\n  1: y\n  k: y\n"),
    (".a *= {1: .a.k}", "a:\n  !!str 1: x\n  k: y\n", "a:\n  1: y\n  k: y\n"),
    (r#".a.n = {"1": .a.k}"#, "a:\n  k: x\n", "a:\n  k: x\n  n:\n    \"1\": x\n"),
    (r#".a = {"b": [{"1": 4}]}"#, "a:\n  k: x\n", "a:\n  b:\n    - \"1\": 4\n"),
];

#[test]
fn merge_writes_and_key_presentation_9299() {
    let check = |f: &str, i: &str, w: &str| {
        assert_eq!(run_yq_stdin(f, i, &[]).unwrap(), (w.to_string(), 0), "{f}");
    };
    #[rustfmt::skip]
    let pairs = [
        ("k", r#""k""#, r#""k": y"#), ("k", "'k'", "'k': y"), ("k", "!x k", "!x k: y"), ("k", "&q k", "&q k: y"),
        ("&p k", "k", "k: y"), (r#""k""#, "k", r#""k": y"#), (r#""k""#, "!x k", r#"!x "k": y"#), ("!x k", r#""k""#, "!x k: y"),
        ("!!int 1", r#""1""#, r#""1": y"#), (r#""1""#, "1", "1: y"), ("!!str 1", "1", "1: y"), ("null", r#""null""#, r#""null": y"#),
        (r#""null""#, "null", "null: y"),
    ];
    let doc = |l, r| format!("a:\n  {l}: x\nb:\n  {r}: y\n");
    #[rustfmt::skip]
    let forms = [".a *= .b", ".a = .a * .b", r#". *= {"a": .b}"#, ".a *=+ .b", ".a *=? .b", ".a *=d .b"];
    for f in forms {
        for (l, r, e) in pairs {
            check(f, &doc(l, r), &format!("a:\n  {e}\nb:\n  {r}: y\n"));
        }
    }
    #[rustfmt::skip]
    let reads = [(r#""1""#, "1", "1"), ("!!str 1", "1", "1"), (r#""1""#, "&q 1", "&q 1"), (r#""true""#, "true", "true"), (r#""null""#, "null", "null")];
    for (l, r, e) in reads {
        check(".a * .b", &doc(l, r), &format!("{e}: y\n"));
    }
    for f in [".a * (.b * .a)", ".b * .a", "(.a * .b) * .a"] {
        check(f, "a:\n  &l1 null: 1\nb:\n  'null': 2\n", "&l1 null: 1\n");
    }
    for &(f, i, w) in CASES {
        check(f, i, w);
    }
}
