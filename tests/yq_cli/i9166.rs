//! #9166: a fold that writes its loop variable into the node an update works on (`.k |= (.x[] as $v
//! ireduce (.; .z += [$v]))`) copies the variable's node, quoting, tag and comments included. The
//! fold's state is an owned value, which holds none of them, so the copies printed plain.
//!
//! The rows are yq v4.53.3's answers, except where a test says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

/// (stdin, filter, yq's stdout).
type Row = (&'static str, &'static str, &'static str);

const PLAIN: &str = "k:\n  x: [\"s\", 't']\n  z: [0]\n";
const MARKED: &str = "k:\n  b:\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  m: {p: 'pp', q: \"qq\"}\n  r:\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  q: 'old' # qc\n  z:\n    - 0 # zc\n  e: []\n  s: str\nn: 1 # nc\n";
const ALIASED: &str = "a: &a \"s\"\nl: &l [0]\nk:\n  x: [*a, \"t\"]\n  z: [0]\n  w: *l\n";
const ANCHORED: &str = "k:\n  l: &l 'q' # q\n  x: [\"p\", *l]\n  y: *l\nend: *l\n";
const ABOVE: &str = "k:\n  l: &l {m: 'q'}\n  y: *l\nend: *l\n";

/// Folds and bindings whose write copies the bound node.
#[rustfmt::skip]
const COPIES: &[Row] = &[
    (PLAIN, ".k |= (.x[] as $v ireduce (.; .z += [$v]))", "k:\n  x: [\"s\", 't']\n  z: [0, \"s\", 't']\n"),
    (PLAIN, ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))", "k:\n  x: [\"s\", 't']\n  z: [0, \"s\", 't']\n"),
    (PLAIN, ".k |= (.x[] as $v ireduce (.; .y = $v))", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: \"t\"\n"),
    (PLAIN, ". |= (.k.x[] as $v ireduce (.; .k.z += [$v]))", "k:\n  x: [\"s\", 't']\n  z: [0, \"s\", 't']\n"),
    (PLAIN, ".k |= (.x[-1] as $v ireduce (.; .z += [$v]))", "k:\n  x: [\"s\", 't']\n  z: [0, 't']\n"),
    (PLAIN, ".k |= (.x[0] as $v | .y = $v)", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: \"s\"\n"),
    (PLAIN, ".k |= (.x[] as $v | .z += [$v])", "k:\n  x: [\"s\", 't']\n  z: [0, \"s\", 't']\n"),
    (PLAIN, "with(.k; .x[] as $v | .y = $v)", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: \"t\"\n"),
    (PLAIN, ".k |= (.x[] as $v ireduce (.; .new += [$v]))", "k:\n  x: [\"s\", 't']\n  z: [0]\n  new:\n    - \"s\"\n    - 't'\n"),
    (MARKED, ".k |= (.b[] as $v ireduce (.; .z |= . + [$v]))", "k:\n  b:\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  m: {p: 'pp', q: \"qq\"}\n  r:\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  q: 'old' # qc\n  z:\n    - 0 # zc\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  e: []\n  s: str\nn: 1 # nc\n"),
    (MARKED, ".k |= (.b[] as $v ireduce (.; .q = $v))", "k:\n  b:\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  m: {p: 'pp', q: \"qq\"}\n  r:\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  q: '6' # c6\n  z:\n    - 0 # zc\n  e: []\n  s: str\nn: 1 # nc\n"),
    (MARKED, ".k |= (.m[] as $v ireduce (.; .e += [$v]))", "k:\n  b:\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  m: {p: 'pp', q: \"qq\"}\n  r:\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  q: 'old' # qc\n  z:\n    - 0 # zc\n  e:\n    - 'pp'\n    - \"qq\"\n  s: str\nn: 1 # nc\n"),
    (MARKED, ".k |= (.r[] as $v ireduce (.; .z += [$v]))", "k:\n  b:\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  m: {p: 'pp', q: \"qq\"}\n  r:\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  q: 'old' # qc\n  z:\n    - 0 # zc\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  e: []\n  s: str\nn: 1 # nc\n"),
    (MARKED, ".k |= (.r[] as $v ireduce (.; .z += [$v.n]))", "k:\n  b:\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  m: {p: 'pp', q: \"qq\"}\n  r:\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  q: 'old' # qc\n  z:\n    - 0 # zc\n    - 'n1' # r1\n    - \"n2\"\n  e: []\n  s: str\nn: 1 # nc\n"),
    (MARKED, ".k |= (.m[] as $v ireduce (.; .b[1] = $v))", "k:\n  b:\n    - 'one' # c1\n    - 'qq' # c2\n    - \"three\"\n    - !!str 6 # c6\n  m: {p: 'pp', q: \"qq\"}\n  r:\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  q: 'old' # qc\n  z:\n    - 0 # zc\n  e: []\n  s: str\nn: 1 # nc\n"),
    (MARKED, "with(.k; .b[] as $v | .z += [$v])", "k:\n  b:\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  m: {p: 'pp', q: \"qq\"}\n  r:\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  q: 'old' # qc\n  z:\n    - 0 # zc\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  e: []\n  s: str\nn: 1 # nc\n"),
    (ALIASED, ".k |= (.x[] as $v ireduce (.; .z += [$v]))", "a: &a \"s\"\nl: &l [0]\nk:\n  x: [*a, \"t\"]\n  z: [0, *a, \"t\"]\n  w: *l\n"),
    (ALIASED, ".k |= (.x[0] as $v | .y = $v)", "a: &a \"s\"\nl: &l [0]\nk:\n  x: [*a, \"t\"]\n  z: [0]\n  w: *l\n  y: *a\n"),
];

/// Writes that are no such copy, or whose copy no path names: each keeps its own answer.
#[rustfmt::skip]
const OTHERS: &[Row] = &[
    (PLAIN, ".k |= (.x[] as $v ireduce (.; .y = ($v | key)))", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: 1\n"),
    (PLAIN, ".k |= (.x[] as $v ireduce ({}; .y = 1))", "k:\n  y: 1\n"),
    (PLAIN, ".k |= (.x as $v ireduce (.; 1 as $w | .y = $w))", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: 1\n"),
    (PLAIN, ".k |= (.x[] as $v ireduce (.; 1 as $w | .y = $w))", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: 1\n"),
    (PLAIN, ".k |= (([.x[]] | .[]) as $v ireduce (.; 1 as $w | .y = $w))", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: 1\n"),
    (PLAIN, ".k |= (.x[] as $v ireduce (.; .z[0] |= 5))", "k:\n  x: [\"s\", 't']\n  z: [5]\n"),
    (PLAIN, ".k |= (.x[] as $v ireduce (.; del(.z[0])))", "k:\n  x: [\"s\", 't']\n  z: []\n"),
    (PLAIN, ".k |= (.x[] as $v ireduce (.; .z += 1))", "k:\n  x: [\"s\", 't']\n  z: [0, 1, 1]\n"),
    (PLAIN, ".k |= (.z[] | select(. == 0) as $v ireduce (.; .))", "k: 0\n"),
    (PLAIN, ".k |= ((.z[] | select(. == 0)) as $v ireduce (.; .y = $v))", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: 0\n"),
    (PLAIN, ".k |= (.z[] as $v ireduce (.; .z[0] = $v))", "k:\n  x: [\"s\", 't']\n  z: [0]\n"),
    (PLAIN, ".k |= (.z[] as $v ireduce (.; .z[-1] = $v))", "k:\n  x: [\"s\", 't']\n  z: [0]\n"),
    (PLAIN, ".k |= (.z[] as $v ireduce (.; .z[0x0] = $v))", "k:\n  x: [\"s\", 't']\n  z: [0]\n"),
    (PLAIN, "(.k | select(.z)) |= (.z[] as $v ireduce (.; .y = $v))", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: 0\n"),
    (PLAIN, ".k |= (.z[].nope as $v ireduce (.; .y = 1))", "k:\n  x: [\"s\", 't']\n  z: [0]\n"),
    (PLAIN, ".k |= (.z[].nope as $v ireduce (.; .y = $v))", "k:\n  x: [\"s\", 't']\n  z: [0]\n"),
    (PLAIN, ".k |= (.z[] as $v ireduce (.; . |= . + {\"y\": 2}))", "k:\n  x: [\"s\", 't']\n  z: [0]\n  y: 2\n"),
    (MARKED, ".k |= (.e[] as $v ireduce (.; .z += [$v]))", "k:\n  b:\n    - 'one' # c1\n    - two # c2\n    - \"three\"\n    - !!str 6 # c6\n  m: {p: 'pp', q: \"qq\"}\n  r:\n    - n: 'n1' # r1\n      o: 1\n    - n: \"n2\"\n      o: [1, \"z\"]\n  q: 'old' # qc\n  z:\n    - 0 # zc\n  e: []\n  s: str\nn: 1 # nc\n"),
    (ALIASED, ".k |= (.z[] as $v ireduce (.; .w[0] = $v))", "a: &a \"s\"\nl: &l [0]\nk:\n  x: [*a, \"t\"]\n  z: [0]\n  w: *l\n"),
];

/// Assignments that meet an alias and stay as they were: yq writes the alias over its own anchor
/// (`l: *l`), which it cannot read back. (stdin, filter, succinctly's stdout.)
#[rustfmt::skip]
const ALIAS_READS: &[Row] = &[
    (ANCHORED, "with(.k; .x[] as $v | .l = $v)", "k:\n  l: &l 'q' # q\n  x: [\"p\", *l]\n  y: *l\nend: *l\n"),
    (ANCHORED, ".k |= (.x[] as $v ireduce (.; .l = $v))", "k:\n  l: &l 'q' # q\n  x: [\"p\", *l]\n  y: *l\nend: *l\n"),
    (ANCHORED, ".k |= (.y as $v | .l = $v)", "k:\n  l: &l 'q' # q\n  x: [\"p\", *l]\n  y: *l\nend: *l\n"),
    (ABOVE, ".k |= (.y as $v | .l.m = $v)", "k:\n  l: &l {m: {m: q}}\n  y: *l\nend: *l\n"),
    (ALIASED, ".k |= (.x[] as $v ireduce (.; .y = $v))", "a: &a \"s\"\nl: &l [0]\nk:\n  x: [*a, \"t\"]\n  z: [0]\n  w: *l\n  y: t\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    for (input, filter, expected) in rows {
        let (stdout, status) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), status),
            (*expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_fold_writing_its_loop_variable_copies_the_node_9166() -> Result<()> {
    check(COPIES)
}

#[test]
fn a_fold_writing_anything_else_is_unchanged_9166() -> Result<()> {
    check(OTHERS)
}

#[test]
fn a_fold_assigning_an_alias_keeps_the_anchor_9166() -> Result<()> {
    check(ALIAS_READS)
}

/// yq raises here too: a sequence is not appended to a string.
#[test]
fn a_fold_appending_to_a_string_raises_9166() -> Result<()> {
    let (stdout, status) = run_yq_stdin(".k |= (.z[] as $v ireduce (.; .s += [$v]))", MARKED, &[])?;
    assert_eq!((stdout.as_str(), status), ("", 1));
    Ok(())
}
