//! #9424: a yq sum whose left operand reads a key that is not there is the right operand's own
//! node, so it stands where that node stands, or nowhere for a literal. It stood at the absent key.
//! An explicit `null` and a missing index are nodes, and keep their place.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: {n: 5, k: [1, 2]}\ne: ~\nb: 3\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (".zz.n + 1 | path", "[]\n"),
    (".a.q + .a.n | path", "[\"a\",\"n\"]\n"),
    (".a.q + 1 | parent | key", ""),
    (".a.q + .b | key", "\"b\"\n"),
    (".a.q + .b | line", "3\n"),
    (".a.q + .b | parent | keys", "[\"a\",\"e\",\"b\"]\n"),
    (".e + 1 | path", "[\"e\"]\n"),
    (".a.k[5] + 1 | path", "[\"a\",\"k\",5]\n"),
    (".a.k[5].z + .b | path", "[\"b\"]\n"),
    (".e.x + .b | path", "[\"b\"]\n"),
    (".a[5] + .b | path", "[\"b\"]\n"),
    (".a.q? + .b | path", "[\"b\"]\n"),
    (".a[\"q\"] + .b | path", "[\"b\"]\n"),
    (".a.q[0] + .b | path", "[\"b\"]\n"),
    ("(.a.q | .) + .b | path", "[\"b\"]\n"),
    (".a.q + .e | [., path]", "[null,[\"e\"]]\n"),
    (".a.q + .zz2 | path", ""),
    (".a.q + .zz2 + 1 | [., path]", "[1,[]]\n"),
    (".a.q + .b + 1 | [., path]", "[4,[\"b\"]]\n"),
    (".a.q + (1, 2) | [., path]", "[1,[]]\n[2,[]]\n"),
    (".a.q + .a.k[] | [., path]", "[1,[\"a\",\"k\",0]]\n[2,[\"a\",\"k\",1]]\n"),
    (".a.q + [.b] | [., path]", "[[3],[]]\n"),
    (".a.q + (.a.n + 0) | [., path]", "[5,[\"a\",\"n\"]]\n"),
    (".a.q + {\"z\": .b} | path", "[]\n"),
    (".a | .q + .n | [., path]", "[5,[\"a\",\"n\"]]\n"),
    (".a | .q + (.n, .k) | [., path]", "[5,[\"a\",\"n\"]]\n[[1,2],[\"a\",\"k\"]]\n"),
    ("[.a | .q + .n | key]", "[\"n\"]\n"),
    (".a | select(.q + .n | key == \"n\") | keys", "[\"n\",\"k\"]\n"),
    (".a | with_entries(select(.zz + .value | key == \"value\")) | keys", "[\"n\",\"k\"]\n"),
    (".a | to_entries | .[] | .zz + .key | path", "[\"a\",0,\"key\"]\n[\"a\",1,\"key\"]\n"),
    (".a | to_entries | .[0] | (.zz + .value) | key", "\"value\"\n"),
    ("(.a.q + .b) as $v | $v | path", "[\"b\"]\n"),
    (".a |= (.q + .n | path)", "{\"a\":[\"a\",\"n\"],\"e\":null,\"b\":3}\n"),
    (".a.n |= (parent | .q + .n | path)", "{\"a\":{\"n\":[\"a\",\"n\"],\"k\":[1,2]},\"e\":null,\"b\":3}\n"),
    (".b |= (parent | .zz + .b | key)", "{\"a\":{\"n\":5,\"k\":[1,2]},\"e\":null,\"b\":\"b\"}\n"),
    (".a.n + .a.q | [., path]", "[5,[\"a\",\"n\"]]\n"),
    (".b + .a.n | [., path]", "[8,[\"b\"]]\n"),
];

#[test]
fn a_sum_with_an_absent_key_stands_at_its_other_operand_9424() -> Result<()> {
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
