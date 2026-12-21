//! #9462: a yq sum with an absent left key inside an update (`|=`) body stands at its right
//! operand's document position, including variables bound outside the update (live yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: {n: 1}\ne: {f: 2}\n";
const SLICE_YAML: &str = "a:\n  - 10\n  - 20\n  - 30\ne:\n  f: 2\n";
const YAML: &str = "a:\n  m: 0\n  n: 1\ne:\n  f: 99\n";
const MULTI: &str = "a:\n  m: 0\n  n: 1\ne:\n  f: 99\n---\na:\n  n: 3\ne:\n  f: 88\n";
const Y2J: &[&str] = &["-o=json", "-I=0"];
const J2J: &[&str] = &["-p=json", "-o=json", "-I=0"];
const EA: &[&str] = &["--eval-all", "-o=json", "-I=0"];

#[rustfmt::skip]
const CASES: &[(&str, &[&str], &str, &str)] = &[
    // All six repro rows from #9462.
    (DOC, Y2J, ".zz |= (.zz + [1] | path)", r#"{"a":{"n":1},"e":{"f":2},"zz":["zz"]}"#),
    (DOC, Y2J, ".zz |= (.zz + 1 | path)", r#"{"a":{"n":1},"e":{"f":2},"zz":[]}"#),
    (DOC, Y2J, ".a |= (.zz + .n | path)", r#"{"a":["a","n"],"e":{"f":2}}"#),
    (DOC, Y2J, ".e |= (.e + [1] | key)", r#"{"a":{"n":1},"e":"e"}"#),
    (DOC, Y2J, ".a.n as $x | .e |= (.a.zz + $x | parent | key)", r#"{"a":{"n":1},"e":"a"}"#),
    (DOC, Y2J, ".a.n as $x | .e |= (.zz + $x | path)", r#"{"a":{"n":1},"e":["a","n"]}"#),
    // Built objects, multi-target, alias, memo hit, non-matching TrackedVar, `$x.zz`, all `as` routes.
    (DOC, Y2J, ".a |= (.zz + {\"k\": 1} | path)", r#"{"a":[],"e":{"f":2}}"#),
    ("l: [{n: 1}, {n: 2}]\ne: {f: 2}\n", Y2J, ".l[] |= (.zz + .n | path)", r#"{"l":[["l",0,"n"],["l",1,"n"]],"e":{"f":2}}"#),
    ("t: &t\n  k: 1\nu: *t\ne: {f: 2}\n", Y2J, ".u.k as $x | .e |= (.zz + $x | path)", r#"{"t":{"k":1},"u":{"k":1},"e":["t","k"]}"#),
    (DOC, Y2J, ".a.n as $x | .e |= ([(.zz + $x | path), (.zz + $x | parent | key)])", r#"{"a":{"n":1},"e":[["a","n"],"a"]}"#),
    (DOC, Y2J, "[1] as $y | .a.n as $x | .e |= ([$y, (.zz + $x | path)])", r#"{"a":{"n":1},"e":[[1],["a","n"]]}"#),
    (DOC, Y2J, ".a as $x | .e |= ($x.zz + .f | path)", r#"{"a":{"n":1},"e":["e","f"]}"#),
    (DOC, Y2J, ".a.n as $x | with(.e; . |= (.a.zz + $x | parent | key))", r#"{"a":{"n":1},"e":"a"}"#),
    (DOC, Y2J, ".a.n as $x | .e |= (.m = (.zz + $x | path))", r#"{"a":{"n":1},"e":{"f":2,"m":["a","n"]}}"#),
    (DOC, Y2J, ".a.n as $x | ({} + .) | .e |= (.zz + $x | path)", r#"{"a":{"n":1},"e":["a","n"]}"#),
    (DOC, Y2J, "(.a.n + 0) as $x | .e |= (.zz + $x | parent | key)", r#"{"a":{"n":1},"e":"a"}"#),
    (DOC, Y2J, "(.a.n | key) as $k | .e |= ($k | [path, is_key])", r#"{"a":{"n":1},"e":[["a","n"],true]}"#),
    (DOC, Y2J, "(.a.n | (., . + 1)) as $x | .e |= ($x | path)", "{\"a\":{\"n\":1},\"e\":[\"a\",\"n\"]}\n{\"a\":{\"n\":1},\"e\":[\"a\",\"n\"]}"),
    (DOC, Y2J, "(.a + {}) | .n as $x | . |= (.zz + $x | path)", r#"["a","n"]"#),
    (DOC, Y2J, ".a.n as $x | (.e |= (.zz + $x | path)) | del($x)", r#"{"a":{},"e":["a","n"]}"#),
    ("a:\n  n: \"1\"\ne:\n  f: 2\n", Y2J, ".a.n as $x | (.e |= (.zz + $x | path)) | $x | style", "\"double\""),
    // `omit([$x])` with custom tag, alias, and computed value alongside `line`; nested non-placeable.
    ("a: !!custom \"k\"\ne:\n  k: 1\n", Y2J, ".a as $x | .e |= (omit([$x]) | .m = line)", r#"{"a":"k","e":{"k":1,"m":3}}"#),
    ("t: &t k\na: *t\ne:\n  k: 1\n", Y2J, ".a as $x | .e |= (omit([$x]) | .m = line)", r#"{"t":"k","a":"k","e":{"k":1,"m":4}}"#),
    ("a: {n: 1}\ne:\n  \"2\": 1\n", Y2J, "(.a.n + 1) as $x | .e |= (omit([$x]) | .m = line)", r#"{"a":{"n":1},"e":{"2":1,"m":3}}"#),
    (YAML, Y2J, ".a.n as $x | .e |= (select(style == \"\") | .f |= (.zz + $x | path))", r#"{"a":{"m":0,"n":1},"e":{"f":["a","n"]}}"#),
    // Slice and slice-element positions + `line`/`column` (YAML and JSON).
    (SLICE_YAML, Y2J, ".a[1:] as $s | .e |= (.zz + $s | [path, line])", r#"{"a":[10,20,30],"e":[["a"],0]}"#),
    (SLICE_YAML, Y2J, ".a[1:] as $s | .e |= (.zz + $s[0] | [path, line, column])", r#"{"a":[10,20,30],"e":[["a",0],3,5]}"#),
    (SLICE_YAML, Y2J, ".a[1:][0] as $x | .e |= (.zz + $x | [path, line, column])", r#"{"a":[10,20,30],"e":[["a",0],3,5]}"#),
    (SLICE_YAML, Y2J, ".a[1:][0] as $x | .e |= (.zz + $x | parent | [key, line])", r#"{"a":[10,20,30],"e":["a",0]}"#),
    (SLICE_YAML, Y2J, ".a[1:][1] as $x | .e |= (.zz + $x | line)", r#"{"a":[10,20,30],"e":4}"#),
    ("1000000000:\n  - 10\n  - 20\ne:\n  f: 2\n", Y2J, ".[1000000000][1:][0] as $x | .e |= (.zz + $x | line)", r#"{"1000000000":[10,20],"e":3}"#),
    ("-1:\n  - 10\n  - 20\ne:\n  f: 2\n", Y2J, ".[-1][1:][0] as $x | .e |= (.zz + $x | line)", r#"{"-1":[10,20],"e":3}"#),
    (r#"{"a":[10,20,30],"e":{"f":2}}"#, J2J, ".a[1:] as $s | .e |= (.zz + $s | [path, line])", r#"{"a":[10,20,30],"e":[["a"],0]}"#),
    // YAML vs JSON `line`/`column` (direct, parent, post-write, computed, key node).
    (YAML, Y2J, ".a.n as $x | .e |= (.zz + $x | [path, line, column])", r#"{"a":{"m":0,"n":1},"e":[["a","n"],3,6]}"#),
    (YAML, Y2J, ".a.n as $x | .e |= (.zz + $x | parent | line)", r#"{"a":{"m":0,"n":1},"e":2}"#),
    (YAML, Y2J, ".a.n as $x | .b = 9 | .e |= (.zz + $x | line)", r#"{"a":{"m":0,"n":1},"e":3,"b":9}"#),
    (YAML, Y2J, "(.a.n + 0) as $x | .e |= (.zz + $x | [line, column])", r#"{"a":{"m":0,"n":1},"e":[3,6]}"#),
    (YAML, Y2J, "(.a.n | key) as $k | .e |= (.zz + $k | [line, column])", r#"{"a":{"m":0,"n":1},"e":[3,3]}"#),
    (r#"{"a":{"n":1},"e":{"f":2}}"#, J2J, ".a.n as $x | .e |= (.zz + $x | [path, line])", r#"{"a":{"n":1},"e":[["a","n"],0]}"#),
    // Cross-document `--eval-all` path, parent, `line`/`column`, and computed `OwnedWithId` binds.
    (MULTI, EA, "(.a.n | select(di == 0)) as $x | .e |= (.zz + $x | [path, line, column])", "{\"a\":{\"m\":0,\"n\":1},\"e\":[[\"a\",\"n\"],3,6]}\n{\"a\":{\"n\":3},\"e\":[[\"a\",\"n\"],3,6]}"),
    (MULTI, EA, "(.a.n | select(di == 0)) as $x | .e |= (.zz + $x | parent | [key, .m, line])", "{\"a\":{\"m\":0,\"n\":1},\"e\":[\"a\",0,2]}\n{\"a\":{\"n\":3},\"e\":[\"a\",0,2]}"),
    (MULTI, EA, "(.a.n | select(di == 0) | . + 0) as $x | .e |= (.zz + $x | [path, line])", "{\"a\":{\"m\":0,\"n\":1},\"e\":[[\"a\",\"n\"],3]}\n{\"a\":{\"n\":3},\"e\":[[\"a\",\"n\"],3]}"),
];

#[test]
fn sum_with_absent_left_key_stands_at_right_operand_in_update_body_9462() -> Result<()> {
    let mut wrong = Vec::new();
    for &(doc, flags, filter, expected) in CASES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.trim_end(), code) != (expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
