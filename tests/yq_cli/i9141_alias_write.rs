//! #9141: bound slices and nodes preserve element metadata and live anchor/merge paths across
//! writes to aliased anchors, unrelated anchors, and `<<` merge sources (captured from yq v4.53.3).

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn bound_slice_after_aliased_anchor_write_9141() -> Result<()> {
    check("k: 1\na:\n  - 0\n  - &one {p: 1} # line of one\n  - !!str 7\n  - \"dq\"\n  - *one # line of alias\nc: x\n", JSON, &[
        (".a[1:] as $s | .a[1] = 99 | $s[3].p | path", ""), (".a[1:] as $s | .a[1] = 99 | $s | .[0].p | path", "[\"a\",0,\"p\"]\n"), (".a[1:] as $s | .a[1] = 99 | $s | map(line)", "[4,5,6,7]\n"), (".a[1:] as $s | .a[1] = 99 | $s[3] | [., path, line, column, alias, anchor, tag, kind, style, line_comment]", "[99,[\"a\",3],7,5,\"one\",\"\",\"\",\"alias\",\"\",\"line of alias\"]\n"), (".a[1:] as $s | .a[1] = 99 | $s[0] | [., path, line, column, alias, anchor, tag, kind, style, line_comment]", "[{\"p\":1},[\"a\",0],4,5,\"\",\"one\",\"!!map\",\"map\",\"flow\",\"line of one\"]\n"), (".a[1:] as $s | .a[1] = 99 | $s[1] | [., path, line, tag, style]", "[\"7\",[\"a\",1],5,\"!!str\",\"tagged\"]\n"),
        (".a[1:] as $s | .a[1] = 99 | $s[2] | [., path, line, style]", "[\"dq\",[\"a\",2],6,\"double\"]\n"), (".a[1:] as $s | .a[1] = 99 | $s[1:] | .[2] | [., path, line, alias]", "[99,[\"a\",2],7,\"one\"]\n"), (".a[1:] as $s | .a[1] = 99 | $s[3] | parent | [., path, line]", "[[{\"p\":1},\"7\",\"dq\",99],[\"a\"],0]\n"), (".a[1:] as $s | .a[1] = null | $s[3].p | [., path, line]", "[null,[\"a\",1,\"p\"],0]\n"), (".a[1:] as $s | .a[1].p = 99 | $s[3].p | path", "[\"a\",1,\"p\"]\n"), (".a[1:] as $s | .a[1].p = 99 | $s[3].p | [., path, line, (parent | [., path, line, anchor, style])]", "[99,[\"a\",1,\"p\"],4,[{\"p\":99},[\"a\",1],4,\"one\",\"flow\"]]\n"),
        (".a[1:] as $s | .a[1].p = \"hi\" | $s[3].p | [., path, line, alias, tag, kind]", "[\"hi\",[\"a\",1,\"p\"],4,\"hi\",\"!!str\",\"scalar\"]\n"), (".a[1:] as $s | .a[1].p = {\"k\": 1} | $s[3].p.k | [., path, line]", "[1,[\"a\",1,\"p\",\"k\"],0]\n"), (".a[1:] as $s | .a[1].q = 2 | $s[3].q | [., path, line]", "[2,[\"a\",1,\"q\"],0]\n"), (".a[1:] as $s | .c = 1 | .a[1] = {\"p\": 99} | $s[3].p | [., path, line]", "[99,[\"a\",1,\"p\"],0]\n"), (".a[1:] as $s | .a[1] = {\"p\": 99} | $s[3].p | [., path, line, (parent | [path, line])]", "[99,[\"a\",1,\"p\"],0,[[\"a\",1],4]]\n"), (".a[1:] as $s | del(.a[1].p) | $s[3].p | [., path, line, (parent | [path, line])]", "[null,[\"a\",1,\"p\"],0,[[\"a\",1],4]]\n"),
        (".a[1:] as $s | del(.a[0]) | $s[3].p | [., path, line, (parent | [path, line])]", "[1,[\"a\",0,\"p\"],4,[[\"a\",0],4]]\n"), (".a[1:] as $s | del(.a[1]) | $s[3].p | [., path, line]", "[1,[\"a\",1,\"p\"],4]\n"), (".a[1:] as $s | del(.a[1]) | .a[3].p = 99 | $s[3].p | [., path, line, (parent | line)]", "[99,[\"a\",1,\"p\"],4,4]\n"), (".a[1:] as $s | .a = 5 | $s[3].p | [., path, line]", "[1,[\"a\",1,\"p\"],4]\n"), (".a[1:] as $s | .a[4].p = 99 | $s[3].p | [., path, line]", "[99,[\"a\",1,\"p\"],4]\n"), (".a[1:] as $s | .a[1] = 99 | .k | $s[3] | [., path, line, alias, kind]", "[99,[\"a\",3],7,\"one\",\"alias\"]\n"),
        (".a[1:] as $s | .a[1] = 99 | ($s[3], $s[0]) | [., path, line, alias, anchor]", "[99,[\"a\",3],7,\"one\",\"\"]\n[{\"p\":1},[\"a\",0],4,\"\",\"one\"]\n"), (".a as $s | .a[1] = 99 | $s[4] | [., path, line, alias, kind]", "[99,[\"a\",4],7,\"one\",\"alias\"]\n"), (".a as $s | .a[1] = 99 | $s[1] | [., path, line, anchor]", "[{\"p\":1},[\"a\",1],4,\"one\"]\n"), (".a[4] as $s | .a[1] = 99 | $s | [., path, line, alias, kind]", "[99,[\"a\",4],7,\"one\",\"alias\"]\n"), (".a[4] as $s | .a[1] = 99 | .k | $s | [., path, line, alias, kind]", "[99,[\"a\",4],7,\"one\",\"alias\"]\n"), (".a[4] as $s | .a[1].p = 99 | $s.p | [., path, line]", "[99,[\"a\",1,\"p\"],4]\n"),
    ])?;
    check("a:\n  - 0\n  - &seq\n    - 10\n    - 20\n  - *seq\n", JSON, &[(".a[1:] as $s | .a[1][0] = 99 | $s[1][0] | [., path, line]", "[99,[\"a\",1,0],4]\n"), (".a[1:] as $s | del(.a[1][1]) | $s[1][1] | [., path, line]", "[null,[\"a\",1,1],0]\n")])?;
    check("k: 1\na:\n  - 0\n  - &one\n    p: &pv 1 # p comment\n  - *one\nc: x\n", JSON, &[(".a[1:] as $s | .a[1].p = 99 | $s[1].p | [., path, line, anchor, line_comment]", "[99,[\"a\",1,\"p\"],5,\"pv\",\"p comment\"]\n"), (".a[1:] as $s | .a[1] = {\"p\": 99} | $s[1].p | [anchor, line_comment]", "[\"\",\"\"]\n"), (".a[1:] as $s | .c = 1 | .a[1] = {\"p\": 99} | $s[1].p | [anchor, line_comment]", "[\"\",\"\"]\n"), (".a[1:] as $s | .a[1] += {\"p\": 99} | $s[1].p | [., path, line, anchor, line_comment]", "[99,[\"a\",1,\"p\"],0,\"\",\"\"]\n"), (".a[1:] as $s | .a[1] = {\"p\": 99} | .k | $s[1].p | [., path, line, anchor, line_comment]", "[99,[\"a\",1,\"p\"],0,\"\",\"\"]\n"), (".a[1:] as $s | .a[1] = {\"p\": 99} | $s[1].p | parent | $s[1].p | [., path, line, anchor, line_comment]", "[99,[\"a\",1,\"p\"],0,\"\",\"\"]\n"), (".a[1:] as $s | .a[1] = {\"p\": 99} | .a = 5 | $s[1].p | [., path, line, anchor, line_comment]", "[99,[\"a\",1,\"p\"],0,\"\",\"\"]\n"), (".a[2] as $s | .a[1] = {\"p\": 99} | .a = 5 | $s.p | [., path, line, anchor, line_comment]", "[99,[\"a\",1,\"p\"],0,\"\",\"\"]\n"), (".a[1:] as $s | .a = 5 | $s[1].p | [., path, line, anchor, line_comment]", "[1,[\"a\",1,\"p\"],5,\"pv\",\"p comment\"]\n")])?;
    check("a:\n  - 0\n  - &one\n    p:\n      k: &kv 1 # k comment\n  - *one\n", JSON, &[(".a[1:] as $s | .a[1].p = {\"k\": 99} | $s[1].p.k | [., path, line, anchor, line_comment]", "[99,[\"a\",1,\"p\",\"k\"],0,\"\",\"\"]\n"), (".a[1:] as $s | .a[1].p.k = 99 | $s[1].p.k | [., path, line, anchor, line_comment]", "[99,[\"a\",1,\"p\",\"k\"],5,\"kv\",\"k comment\"]\n")])
}

#[test]
#[rustfmt::skip]
fn bound_slice_unrelated_anchor_transitive_and_merge_writes_9141() -> Result<()> {
    let doc2 = "x: &v 1\na:\n  - 0\n  - &one {p: 1} # line of one\n  - *one # line of alias\nb: *v\n";
    check(doc2, JSON, &[(".a[1:] as $s | .x = 2 | $s[1].p | [., path, line]", "[1,[\"a\",1,\"p\"],4]\n"), (".a[1:] as $s | del(.x) | $s[1].p | [., path, line]", "[1,[\"a\",1,\"p\"],4]\n"), (".a[1:] as $s | .b = 2 | $s[1].p | [., path, line]", "[1,[\"a\",1,\"p\"],4]\n")])?;
    check(doc2, &[], &[(".a[1:] as $s | .x = 2 | $s[0]", "&one {p: 1} # line of one\n")])?;
    check("base: &base\n  p: 1\n  q: 2\na:\n  - 0\n  - <<: *base\n    r: 3\nc: x\n", JSON, &[(".a[1:] as $s | .c = 1 | $s[0].p | [., path, line]", "[1,[\"base\",\"p\"],2]\n"), (".a[1:] as $s | .c = 1 | $s[0].r | [., path, line]", "[3,[\"a\",0,\"r\"],7]\n"), (".a[1:] as $s | .a[1].r = 99 | $s[0].r | [., path, line]", "[3,[\"a\",0,\"r\"],7]\n"), (".a[1:] as $s | .base.p = 99 | $s[0].p | [., path, line, (parent | [., path, line, anchor])]", "[99,[\"base\",\"p\"],2,[{\"p\":99,\"q\":2},[\"base\"],1,\"base\"]]\n"), (".a[1:] as $s | .base.p = \"hi\" | $s[0].p | [., path, line, alias, tag, kind]", "[\"hi\",[\"base\",\"p\"],2,\"hi\",\"!!str\",\"scalar\"]\n"), (".a[1:] as $s | .base = {\"p\": 99} | $s[0].p | [., path, line, (parent | [path, line])]", "[99,[\"base\",\"p\"],0,[[\"base\"],1]]\n"), (".a[1:] as $s | del(.base.p) | $s[0].p | [., path, line]", "[null,[\"a\",0,\"p\"],0]\n"), (".a[1:] as $s | .base = 99 | $s[0].p | [., path, line]", "[null,[\"a\",0,\"p\"],0]\n"), (".a[1:] as $s | del(.base) | $s[0].p | [., path, line]", "[1,[\"base\",\"p\"],2]\n")])?;
    check("items:\n  - 0\n  - &base\n    p: 1\n    q: 2\na:\n  - 0\n  - <<: *base\n    r: 3\n", JSON, &[(".a[1:] as $s | del(.items[0]) | $s[0].p | [., path, line]", "[1,[\"items\",0,\"p\"],4]\n"), (".a[1:] as $s | del(.items[0]) | .items[0].p = 99 | $s[0].p | [., path, line]", "[99,[\"items\",0,\"p\"],4]\n")])?;
    check("base: &base\n  p: 1\nml: &ml\n  - *base\na:\n  - 0\n  - <<: *ml\n    r: 3\n  - *base\nother:\n  <<: *base\nc: x\n", JSON, &[(".a[1:] as $s | .c = 1 | $s[0].p | [., path, line]", "[1,[\"base\",\"p\"],2]\n"), (".a[1:] as $s | .base.p = 99 | $s[0].p | [., path, line]", "[99,[\"base\",\"p\"],2]\n"), (".a[1:] as $s | .base.p = 99 | $s[0] | keys", "[\"<<\",\"r\"]\n"), (".a[1:] as $s | del(.base.p) | $s[0].p | [., path, line]", "[null,[\"a\",0,\"p\"],0]\n")])?;
    check("inner: &in\n  k: 1\nouter: &out\n  ref: *in\na:\n  - 0\n  - *out\nc: x\n", JSON, &[(".a[1:] as $s | .c = 1 | $s[0].ref.k | [., path, line]", "[1,[\"inner\",\"k\"],2]\n"), (".a[1:] as $s | .inner.k = 99 | $s[0].ref.k | [., path, line]", "[99,[\"inner\",\"k\"],2]\n"), (".a[1:] as $s | .inner = {\"k\": 99} | $s[0].ref.k | [., path, line]", "[99,[\"inner\",\"k\"],0]\n")])
}
