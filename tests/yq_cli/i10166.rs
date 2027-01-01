//! #10166: `with_entries(select(.value | tag == "!Ref"))` printed the entries it kept without their
//! tags, quotes, comments and flow style. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "# head\nm: # top\n  a: !Ref q # c\n  # above b\n  b: \"2024-01-01\"\n  t: 2024-01-01 # when\n  ts: !!timestamp 2024-01-01\n  d: 3\n  f: 1.50\n  s: 'x' # s\n  z: ~\n  y: True\n  l: [1, \"2\"] # list\n  n: {x: !foo 1, y: \"k\"}\n  c: !obj {p: 1}\n  lit: |\n    hi\nr: 1\n";
const SPELLED: &str = "a: ! 1 # n\nb: !<tag:yaml.org,2002:str> 5 # v\nc: !<!foo> z # w\ne: !!set {k: ~}\no: !x%21 1\ng: 0x1F\ni: 1_000\n";
const FIELDS: &str =
    "a: {x: !foo 1, y: \"k\"} # A\nb: {y: \"k\"} # B\nc: {x: \"s\"}\nd: ~\ne: \"s\" # E\n";
const ALIASED: &str = "m: # M\n  i: &i !foo 5 # ii\n  s: \"q\"\n  d: 3\n  j: *i # jj\nr: 1\n";
const REPEATED: &str = "a: {k: 1} # one\na: !x {k: 2} # two\nb: {k: 3}\n";
const LIST: &str = "- !x 1 # a\n- !y 1 # b\n- \"1\" # c\n";
const KEYS: &str = "1: \"a\" # q\n\"2\": !foo b\ntrue: [x] # t\n~: \"n\"\nk: 2020-01-01 # K\n";

/// (filter, stdin, yq's stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (".m | with_entries(select(.value | tag != \"!!int\"))", DOC, "a: !Ref q # c\n# above b\nb: \"2024-01-01\"\nt: 2024-01-01 # when\nts: !!timestamp 2024-01-01\nf: 1.50\ns: 'x' # s\nz: ~\ny: True\nl: [1, \"2\"] # list\nn: {x: !foo 1, y: \"k\"}\nc: !obj {p: 1}\nlit: |\n  hi\n"),
    (".m | with_entries(select(.value | type != \"!!int\"))", DOC, "a: !Ref q # c\n# above b\nb: \"2024-01-01\"\nt: 2024-01-01 # when\nts: !!timestamp 2024-01-01\nf: 1.50\ns: 'x' # s\nz: ~\ny: True\nl: [1, \"2\"] # list\nn: {x: !foo 1, y: \"k\"}\nc: !obj {p: 1}\nlit: |\n  hi\n"),
    (".m | with_entries(select(.value | kind == \"scalar\"))", DOC, "a: !Ref q # c\n# above b\nb: \"2024-01-01\"\nt: 2024-01-01 # when\nts: !!timestamp 2024-01-01\nd: 3\nf: 1.50\ns: 'x' # s\nz: ~\ny: True\nlit: |\n  hi\n"),
    (".m | with_entries(select(.value | kind != \"scalar\"))", DOC, "l: [1, \"2\"] # list\nn: {x: !foo 1, y: \"k\"}\nc: !obj {p: 1}\n"),
    (".m | with_entries(select(.value | tag == \"!!timestamp\"))", DOC, "t: 2024-01-01 # when\nts: !!timestamp 2024-01-01\n"),
    (".m | with_entries(select((.value | tag) == \"!obj\"))", DOC, "c: !obj {p: 1}\n"),
    (".m | with_entries(select(.value | tag | test(\"^!!\") | not))", DOC, "a: !Ref q # c\nc: !obj {p: 1}\n"),
    (".m | with_entries(select((.value | tag == \"!!str\") and .key != \"b\"))", DOC, "s: 'x' # s\nlit: |\n  hi\n"),
    (".m | with_entries(select(.value | tag == \"!!str\" or tag == \"!Ref\"))", DOC, "# above b\nb: \"2024-01-01\"\ns: 'x' # s\nlit: |\n  hi\n"),
    (".m | with_entries(select(tag == \"!!map\"))", DOC, "a: !Ref q # c\n# above b\nb: \"2024-01-01\"\nt: 2024-01-01 # when\nts: !!timestamp 2024-01-01\nd: 3\nf: 1.50\ns: 'x' # s\nz: ~\ny: True\nl: [1, \"2\"] # list\nn: {x: !foo 1, y: \"k\"}\nc: !obj {p: 1}\nlit: |\n  hi\n"),
    (".m.n | with_entries(select(.value | tag == \"!foo\"))", DOC, "x: !foo 1\n"),
    ("with_entries(select(.value | tag == \"!!map\"))", DOC, "# head\nm: # top\n  a: !Ref q # c\n  # above b\n  b: \"2024-01-01\"\n  t: 2024-01-01 # when\n  ts: !!timestamp 2024-01-01\n  d: 3\n  f: 1.50\n  s: 'x' # s\n  z: ~\n  y: True\n  l: [1, \"2\"] # list\n  n: {x: !foo 1, y: \"k\"}\n  c: !obj {p: 1}\n  lit: |\n    hi\n"),
    (".m | to_entries | map(select(.value | tag == \"!!str\")) | from_entries", DOC, "# above b\nb: \"2024-01-01\"\ns: 'x' # s\nlit: |\n  hi\n"),
    (".m | to_entries | map(select(.value | kind == \"map\"))", DOC, "- key: n\n  value: {x: !foo 1, y: \"k\"}\n- key: c\n  value: !obj {p: 1}\n"),
    (".m | with_entries(select(.value | tag != \"!!int\")) | .n", DOC, "{x: !foo 1, y: \"k\"}\n"),
    ("with_entries(select(.value | tag == \"!!int\"))", SPELLED, "a: 1 # n\ng: 0x1F\ni: 1_000\n"),
    ("with_entries(select(.value | tag == \"!!str\"))", SPELLED, "b: !!str 5 # v\n"),
    ("with_entries(select(.value | tag == \"!foo\"))", SPELLED, "c: !foo z # w\n"),
    ("with_entries(select(.value | tag == \"!!set\"))", SPELLED, "e: !!set {k: ~}\n"),
    ("with_entries(select(.value | tag == \"!x!\"))", SPELLED, "o: !x%21 1\n"),
    ("with_entries(select(.value.x | tag == \"!foo\"))", FIELDS, "a: {x: !foo 1, y: \"k\"} # A\n"),
    ("with_entries(select(.value.x | tag != \"!foo\"))", FIELDS, "c: {x: \"s\"}\n"),
    ("with_entries(select((.value.x | tag) != \"!foo\"))", FIELDS, "b: {y: \"k\"} # B\nc: {x: \"s\"}\nd: ~\ne: \"s\" # E\n"),
    ("with_entries(select((.value.x | tag == \"!foo\") or .key == \"b\"))", FIELDS, "a: {x: !foo 1, y: \"k\"} # A\nb: {y: \"k\"} # B\n"),
    ("with_entries(select(.value.x | kind == \"scalar\"))", FIELDS, "a: {x: !foo 1, y: \"k\"} # A\nc: {x: \"s\"}\n"),
    (".m | with_entries(select(.value | tag != \"!!int\"))", ALIASED, "i: &i !foo 5 # ii\ns: \"q\"\nj: *i # jj\n"),
    (".m | with_entries(select(.value | kind == \"scalar\"))", ALIASED, "i: &i !foo 5 # ii\ns: \"q\"\nd: 3\n"),
    (".m | with_entries(select((.value | tag == \"\") or .key == \"i\"))", ALIASED, "i: &i !foo 5 # ii\nj: *i # jj\n"),
    ("with_entries(select(.value | tag == \"!x\"))", REPEATED, "a: !x {k: 2} # two\n"),
    ("with_entries(select(.value | tag == \"!!map\"))", REPEATED, "a: {k: 1} # one\nb: {k: 3}\n"),
    ("with_entries(select(.value | tag == \"!y\"))", LIST, "1: !y 1 # b\n"),
    ("with_entries(select(.value | tag == \"!!str\"))", LIST, "2: \"1\" # c\n"),
    ("with_entries(select(.value | tag == \"!!str\"))", KEYS, "1: \"a\" # q\n~: \"n\"\n"),
    ("with_entries(select(.value | tag != \"!!str\"))", KEYS, "\"2\": !foo b\ntrue: [x] # t\nk: 2020-01-01 # K\n"),
];

/// Filters the replay does not follow, with the output of `succinctly yq`: yq prints the same values
/// with their tags, quotes, comments and style. They read the tag of a key, a field behind an alias,
/// and the values of a document with a number `succinctly` holds as a string.
#[rustfmt::skip]
const PLAIN: &[(&str, &str, &str)] = &[
    ("with_entries(select(.key | tag == \"!!str\"))", "d: \"s\" # dd\n", "d: s\n"),
    ("with_entries(select(.value.x | tag == \"!!int\"))", "d: &x {x: \"s\"} # dd\ne: *x # al\nf: {x: 1} # ff\n", "f:\n  x: 1\n"),
    ("with_entries(select(.value | tag == \"!!timestamp\"))", "d: 0b11\ne: 2024-01-01 # when\n", "e: 2024-01-01\n"),
];

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, stdin, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, stdin, &[])?;
        assert_eq!(
            (code, out.as_str()),
            (0, *want),
            "{filter} over {stdin:?}: {err}"
        );
    }
    Ok(())
}

#[test]
fn entries_kept_by_their_type_keep_their_presentation_10166() -> Result<()> {
    check(ROWS)
}

#[test]
fn a_type_the_replay_does_not_follow_keeps_the_right_entries_10166() -> Result<()> {
    check(PLAIN)
}

#[test]
fn entries_kept_by_their_type_keep_their_comments_in_props_10166() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(
        "with_entries(select(.value | tag != \"!!int\"))",
        "a: \"q\" # c\n# up\nb: 2020-01-01 # d\nd: 3\n",
        &["-o=props"],
    )?;
    let want = "# c\na = q\n\n# up d\nb = 2020-01-01\n";
    assert_eq!((code, out.as_str()), (0, want), "{err}");
    Ok(())
}
