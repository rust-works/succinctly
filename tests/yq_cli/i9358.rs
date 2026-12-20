//! #9358: a computed key with several values over several containers (`.m[][("n", "a1")]`) took the
//! first key of every container before the second key, as jq does. yq takes every key of one
//! container, then the next. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "m: {aa: {n: 1, a1: 2}, ab: {n: 3, a1: 4}}\nl: [[1, 2], [3, 4]]\nk: [n, a1]\ni: [0, 1]\np: \"a*\"\n";

/// (filter, stdout).
#[rustfmt::skip]
const READS: &[(&str, &str)] = &[
    ("(.m.aa, .m.ab)[(\"n\", \"a1\")]", "1\n2\n3\n4\n"),
    (".m[][(\"n\", \"a1\")]", "1\n2\n3\n4\n"),
    (".m[][(\"a1\", \"n\")]", "2\n1\n4\n3\n"),
    (".m.*[(\"n\", \"a1\")]", "1\n2\n3\n4\n"),
    (".m[][.k[]]", "1\n2\n3\n4\n"),
    (".k as $k | .m[][$k[]]", "1\n2\n3\n4\n"),
    ("(.l[0], .l[1])[(1, 0)]", "2\n1\n4\n3\n"),
    (".l[][.i[]]", "1\n2\n3\n4\n"),
    (".m[\"aa\", \"ab\"][(\"n\", \"a1\")]", "1\n2\n3\n4\n"),
    ("((.m.aa, .m.ab) as $x | $x)[(\"n\", \"a1\")]", "1\n2\n3\n4\n"),
    ("({\"n\": 1, \"a1\": 2}, {\"n\": 3, \"a1\": 4})[(\"n\", \"a1\")]", "1\n2\n3\n4\n"),
    (".m[][(select(false), \"n\")]", "1\n3\n"),
    (".m[][(.zz, .yy)]", "1\n2\n3\n4\n"),
    (".m[][(\"n\", \"zz\")]", "1\nnull\n3\nnull\n"),
    ("(.m[] + {\"q\": 7})[(\"n\", \"zz\", \"q\")]", "1\n7\n3\n7\n"),
    (".m[][(\"a*\", \"n\")]", "2\n1\n4\n3\n"),
    (".m[][(.p, \"n\")]", "2\n1\n4\n3\n"),
    (".m[][(\"n\", \"a1\")]?", "1\n2\n3\n4\n"),
    ("(.m.aa, .m.ab)[(\"n\", \"a1\")] | path", "[\"m\",\"aa\",\"n\"]\n[\"m\",\"aa\",\"a1\"]\n[\"m\",\"ab\",\"n\"]\n[\"m\",\"ab\",\"a1\"]\n"),
    (".m[][(\"n\", \"a1\")] | key", "\"n\"\n\"a1\"\n\"n\"\n\"a1\"\n"),
    (".m[][(\"n\", \"a1\")] | [parent | .n, .]", "[1,1]\n[1,2]\n[3,3]\n[3,4]\n"),
    ("[.l[][(0, 1)] | path]", "[[\"l\",0,0],[\"l\",0,1],[\"l\",1,0],[\"l\",1,1]]\n"),
    ("[.m[][(\"n\", \"a1\")]]", "[1,2,3,4]\n"),
    (".m[][(\"n\", \"a1\")] as $x | [$x]", "[1]\n[2]\n[3]\n[4]\n"),
    (".l[][(0, 1)] as $x ireduce (0; . * 10 + $x)", "0\n"),
    (".l[1:][(0, 1)]", "[3,4]\nnull\n"),
];

/// Writes reach every target, whatever the order.
#[rustfmt::skip]
const WRITES: &[(&str, &str)] = &[
    (".m[][(\"n\", \"a1\")] |= . + 1", "{\"m\":{\"aa\":{\"n\":2,\"a1\":3},\"ab\":{\"n\":4,\"a1\":5}},\"l\":[[1,2],[3,4]],\"k\":[\"n\",\"a1\"],\"i\":[0,1],\"p\":\"a*\"}\n"),
    ("del(.m[][(\"n\", \"a1\")])", "{\"m\":{\"aa\":{},\"ab\":{}},\"l\":[[1,2],[3,4]],\"k\":[\"n\",\"a1\"],\"i\":[0,1],\"p\":\"a*\"}\n"),
    (".m[][(select(false), \"n\")] = 9", "{\"m\":{\"aa\":{\"n\":9,\"a1\":2},\"ab\":{\"n\":9,\"a1\":4}},\"l\":[[1,2],[3,4]],\"k\":[\"n\",\"a1\"],\"i\":[0,1],\"p\":\"a*\"}\n"),
];

/// `m.aa` is an alias of `b`.
const ALIASED: &str = "b: &b {n: 1, a1: 2}\nm: {aa: *b, ab: {n: 3, a1: 4}}\n";

#[rustfmt::skip]
const ALIASED_ROWS: &[(&str, &str)] = &[
    (".m[][(\"n\", \"a1\")]", "1\n2\n3\n4\n"),
    (".m[][(\"n\", \"a1\")] | path", "[\"b\",\"n\"]\n[\"b\",\"a1\"]\n[\"m\",\"ab\",\"n\"]\n[\"m\",\"ab\",\"a1\"]\n"),
    ("[.m[][(\"n\", \"a1\")] | key]", "[\"n\",\"a1\",\"n\",\"a1\"]\n"),
];

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn every_key_of_one_container_comes_before_the_next_9358() -> Result<()> {
    check(DOC, READS)
}

#[test]
fn writes_reach_every_key_of_every_container_9358() -> Result<()> {
    check(DOC, WRITES)
}

#[test]
fn an_alias_is_a_container_like_any_other_9358() -> Result<()> {
    check(ALIASED, ALIASED_ROWS)
}
