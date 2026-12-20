//! #9352, #9364: an update whose target is an alias. yq reads the alias's own position at the target
//! itself and the anchor's anywhere below it: `.b |= path` is `["b"]` and `.b |= (.n | path)` is
//! `["a", "n"]`. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: &a {n: 1, k: [2]}\nb: *a\nl: [5, *a]\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    // A read at the alias itself gives its own position.
    (".b |= path", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":[\"b\"],\"l\":[5,{\"n\":1,\"k\":[2]}]}\n"),
    (".b |= (parent | keys)", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":[\"a\",\"b\",\"l\"],\"l\":[5,{\"n\":1,\"k\":[2]}]}\n"),
    (".l[1] |= (parent | path)", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":{\"n\":1,\"k\":[2]},\"l\":[5,[\"l\"]]}\n"),
    ("with(.b; .m = (parent | keys))", "{\"a\":{\"n\":1,\"k\":[2],\"m\":[\"a\",\"b\",\"l\"]},\"b\":{\"n\":1,\"k\":[2],\"m\":[\"a\",\"b\",\"l\"]},\"l\":[5,{\"n\":1,\"k\":[2],\"m\":[\"a\",\"b\",\"l\"]}]}\n"),
    ("with(.l[1]; .n = 7 | .m = (parent | key))", "{\"a\":{\"n\":7,\"k\":[2],\"m\":\"l\"},\"b\":{\"n\":7,\"k\":[2],\"m\":\"l\"},\"l\":[5,{\"n\":7,\"k\":[2],\"m\":\"l\"}]}\n"),
    (".l[] |= (parent(0) | key)", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":{\"n\":1,\"k\":[2]},\"l\":[0,1]}\n"),
    // Below the alias a read gives the anchor's.
    (".b |= (.n | path)", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":[\"a\",\"n\"],\"l\":[5,{\"n\":1,\"k\":[2]}]}\n"),
    (".b |= (.k | parent | path)", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":[\"a\"],\"l\":[5,{\"n\":1,\"k\":[2]}]}\n"),
    (".l[1] |= (.k[0] | [parent | parent | key, path])", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":{\"n\":1,\"k\":[2]},\"l\":[5,[\"a\",[\"a\",\"k\",0]]]}\n"),
    ("with(.b; .m = (.n | parent | key))", "{\"a\":{\"n\":1,\"k\":[2],\"m\":\"a\"},\"b\":{\"n\":1,\"k\":[2],\"m\":\"a\"},\"l\":[5,{\"n\":1,\"k\":[2],\"m\":\"a\"}]}\n"),
    (".b |= (.k |= (.[0] | path))", "{\"a\":{\"n\":1,\"k\":[\"a\",\"k\",0]},\"b\":{\"n\":1,\"k\":[\"a\",\"k\",0]},\"l\":[5,{\"n\":1,\"k\":[\"a\",\"k\",0]}]}\n"),
    // Both in one body, and over several targets.
    (".b |= [path, (.n | path)]", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":[[\"b\"],[\"a\",\"n\"]],\"l\":[5,{\"n\":1,\"k\":[2]}]}\n"),
    ("(.b, .l[1]) |= (.n | path)", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":[\"a\",\"n\"],\"l\":[5,[\"a\",\"n\"]]}\n"),
    (".l[] |= [path, (.n? | path)]", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":{\"n\":1,\"k\":[2]},\"l\":[[[\"l\",0]],[[\"l\",1],[\"a\",\"n\"]]]}\n"),
    // An update nested in the body, and a condition asked below the alias.
    ("with(.b; (.m |= path) | .z = 1)", "{\"a\":{\"n\":1,\"k\":[2],\"m\":[\"a\",\"m\"],\"z\":1},\"b\":{\"n\":1,\"k\":[2],\"m\":[\"a\",\"m\"],\"z\":1},\"l\":[5,{\"n\":1,\"k\":[2],\"m\":[\"a\",\"m\"],\"z\":1}]}\n"),
    ("with(.b; (.k[0] |= path) | .m = (.n | path))", "{\"a\":{\"n\":1,\"k\":[[\"a\",\"k\",0]],\"m\":[\"a\",\"n\"]},\"b\":{\"n\":1,\"k\":[[\"a\",\"k\",0]],\"m\":[\"a\",\"n\"]},\"l\":[5,{\"n\":1,\"k\":[[\"a\",\"k\",0]],\"m\":[\"a\",\"n\"]}]}\n"),
    (".b |= (. |= path)", "{\"a\":{\"n\":1,\"k\":[2]},\"b\":[\"b\"],\"l\":[5,{\"n\":1,\"k\":[2]}]}\n"),
    ("with(.b; select((.n | parent | key) == \"a\") | .n = 9)", "{\"a\":{\"n\":9,\"k\":[2]},\"b\":{\"n\":9,\"k\":[2]},\"l\":[5,{\"n\":9,\"k\":[2]}]}\n"),
    ("with(.b; .n = 7 | select((.n | parent | key) == \"b\") | .n = 9)", "{\"a\":{\"n\":7,\"k\":[2]},\"b\":{\"n\":7,\"k\":[2]},\"l\":[5,{\"n\":7,\"k\":[2]}]}\n"),
    ("with(.b; .n = 7 | select((.n | parent | key) == \"a\") | .n = 9)", "{\"a\":{\"n\":9,\"k\":[2]},\"b\":{\"n\":9,\"k\":[2]},\"l\":[5,{\"n\":9,\"k\":[2]}]}\n"),
];

#[test]
fn an_alias_target_reads_its_own_position_and_the_anchors_below_it_9352() -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
