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

/// The same over computed values, in a write's right side and as a fold's source.
#[rustfmt::skip]
const COMPUTED: &[(&str, &str)] = &[
    ("[.m.aa, .m.ab] | .[][(\"n\", \"a1\")]", "1\n2\n3\n4\n"),
    ("[.m.aa, .m.ab] | (.[])[(\"a1\", \"n\")] | . + 1", "3\n2\n5\n4\n"),
    ("[.m.aa, .m.ab] | [.[][(\"n\", \"a1\")]?]", "[1,2,3,4]\n"),
    ("[.m.aa, .m.ab] | .[][(\"zz\", \"n\")]", "null\n1\nnull\n3\n"),
    ("[.m.aa, .m.ab] | .[][(select(false), \"n\")]", "1\n3\n"),
    ("[.m.aa, .m.ab] | .[][(.[0] | keys | .[])]", "1\n2\n3\n4\n"),
    ("{\"c\": .m.aa, \"d\": .m.ab, \"k\": .k} | (.c, .d)[.k[]]", "1\n2\n3\n4\n"),
    ("{\"c\": .m.aa, \"d\": .m.ab, \"k\": .k} | (.c, .d)[(.k[0], .k[1])]", "1\n2\n3\n4\n"),
    (".l + [] | .[][(1, 0)]", "2\n1\n4\n3\n"),
    (".m.aa * {} | [., .] | (.[0], .[1])[(\"n\", \"a1\")]", "1\n2\nnull\nnull\n"),
    (".k = [(.m.aa, .m.ab)[(\"n\", \"a1\")]] | .k", "[1,2,3,4]\n"),
    (".k = ([.m.aa, .m.ab] | [.[][(\"n\", \"a1\")]]) | .k", "[1,2,3,4]\n"),
    (".k |= ([\"n\", \"a1\"] as $k | [{\"n\": 1, \"a1\": 2}, {\"n\": 3, \"a1\": 4}] | [.[][$k[]]]) | .k", "[1,2,3,4]\n"),
    ("(.l[][(0, 1)]) as $x ireduce (0; . * 10 + $x)", "0\n"),
    ("([.l[0], .l[1]] | .[][(0, 1)]) as $x ireduce (0; . * 10 + $x)", "0\n"),
    (".m[][(\"n\", \"a1\")] // 9", "1\n2\n3\n4\n"),
    ("[.m[][(\"n\", \"a1\")] | select(. > 1)]", "[2,3,4]\n"),
    ("(.zz, .m.aa)[(\"n\", \"a1\")]", "null\nnull\n1\n2\n"),
    (".m | (.aa, .ab)[(.aa | keys | .[])]", "1\n2\n3\n4\n"),
];

/// Writes reach every target, whatever the order.
#[rustfmt::skip]
const WRITES: &[(&str, &str)] = &[
    (".m[][(\"n\", \"a1\")] |= . + 1", "{\"m\":{\"aa\":{\"n\":2,\"a1\":3},\"ab\":{\"n\":4,\"a1\":5}},\"l\":[[1,2],[3,4]],\"k\":[\"n\",\"a1\"],\"i\":[0,1],\"p\":\"a*\"}\n"),
    ("del(.m[][(\"n\", \"a1\")])", "{\"m\":{\"aa\":{},\"ab\":{}},\"l\":[[1,2],[3,4]],\"k\":[\"n\",\"a1\"],\"i\":[0,1],\"p\":\"a*\"}\n"),
    (".m[][(select(false), \"n\")] = 9", "{\"m\":{\"aa\":{\"n\":9,\"a1\":2},\"ab\":{\"n\":9,\"a1\":4}},\"l\":[[1,2],[3,4]],\"k\":[\"n\",\"a1\"],\"i\":[0,1],\"p\":\"a*\"}\n"),
];

/// The containers stand below a slice.
#[rustfmt::skip]
const SLICED: &[(&str, &str)] = &[
    (".l[0:][][(1, 0)]", "2\n1\n4\n3\n"),
    ("[.l[0:][][(1, 0)]]", "[2,1,4,3]\n"),
    (".l[0:][][(1, 0)] | [., path]", "[2,[\"l\",0,1]]\n[1,[\"l\",0,0]]\n[4,[\"l\",1,1]]\n[3,[\"l\",1,0]]\n"),
    (".l[0:][][.zz]", "1\n2\n3\n4\n"),
    (".l[0:][][(select(false), 1)]", "2\n4\n"),
    (".l[0:][][(1, 5)]", "2\nnull\n4\nnull\n"),
    (".l[0:][][.i[]]", "1\n2\n3\n4\n"),
    ("(.l[0:][] + [7])[(2, 0)]", "7\n1\n7\n3\n"),
    (".l[0:][][(1, 0)] as $x | [$x]", "[2]\n[1]\n[4]\n[3]\n"),
    ("[.l[0:][][(1, 0)] | select(. > 1)]", "[2,4,3]\n"),
    (".l[0:][][(1, 0)]?", "2\n1\n4\n3\n"),
    ("[.l[0], .l[1]] | .[0:][][(1, 0)]", "2\n1\n4\n3\n"),
];

/// Below a slice, in a filter that reads which document or file a value is from: these run on the
/// streaming evaluator's own route (`yq_each_index_expr_generic`).
#[rustfmt::skip]
const STREAMED: &[(&str, &str)] = &[
    (".l[0:][][(.l[0:][][(1, 0)] - 1)] | [., fi]", "[2,0]\n[1,0]\n[null,0]\n[null,0]\n[4,0]\n[3,0]\n[null,0]\n[null,0]\n"),
    (".l[0:][][(1, 0)] | [., di]", "[2,0]\n[1,0]\n[4,0]\n[3,0]\n"),
    (".l[0:][][(1, 0)]? | [., di]", "[2,0]\n[1,0]\n[4,0]\n[3,0]\n"),
    (".l[0:][][(1, 5)] | [., di]", "[2,0]\n[null,0]\n[4,0]\n[null,0]\n"),
    (".l[0:][][(select(false), 1)] | [., di]", "[2,0]\n[4,0]\n"),
    (".l[0:][][(.l[][(1, 0)] - 1)] | [., di]", "[2,0]\n[1,0]\n[null,0]\n[null,0]\n[4,0]\n[3,0]\n[null,0]\n[null,0]\n"),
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
fn a_container_below_a_slice_is_read_in_the_same_order_9358() -> Result<()> {
    check(DOC, SLICED)?;
    check(DOC, STREAMED)
}

#[test]
fn writes_reach_every_key_of_every_container_9358() -> Result<()> {
    check(DOC, WRITES)
}

#[test]
fn an_alias_is_a_container_like_any_other_9358() -> Result<()> {
    check(ALIASED, ALIASED_ROWS)
}

#[test]
fn a_computed_container_is_read_in_the_same_order_9358() -> Result<()> {
    check(DOC, COMPUTED)
}

/// An error in the key list discards the keys before it, as in yq.
#[test]
fn an_error_in_the_key_list_prints_nothing_9358() -> Result<()> {
    for filter in [
        ".m[][(\"n\", error(\"boom\"))]",
        "[.m.aa, .m.ab] | .[][(\"n\", error(\"boom\"))]",
        ".l[0:][][(1, error(\"boom\"))]",
        ".l[0:][][(1, error(\"boom\"))] | [., di]",
        "(.m[][(\"n\", error(\"boom\"))]) as $x ireduce (0; . + $x)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: boom", 1),
            "{filter}"
        );
    }
    Ok(())
}

/// `halt` is not in yq. The keys before it are still read, of every container.
#[test]
fn a_halt_in_the_key_list_keeps_the_keys_before_it_9358() -> Result<()> {
    for (filter, expected) in [
        (".m[][(\"n\", halt)]", "1\n3\n"),
        ("[.m.aa, .m.ab] | .[][(\"n\", halt)]", "1\n3\n"),
        (".l[0:][][(1, halt)]", "2\n4\n"),
        (".l[0:][][(1, halt)] | [., di]", "[2,0]\n[4,0]\n"),
        (".l[0:][][(halt, 1)] | [., di]", ""),
        (".m[][(halt, \"n\")]", ""),
        ("(.m[][(\"n\", halt)]) as $x ireduce (0; . + $x)", ""),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DOC, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}\n{stderr}");
    }
    Ok(())
}
