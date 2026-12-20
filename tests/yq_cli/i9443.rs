//! #9443: a value computed in an `as` source stands where the node it was made from stood, also when
//! the `as` starts a pipe or stands alone in a collect, an object or one branch of a comma.
//! `(.b + 1) as $v | $v | path` printed nothing.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: {n: 5, k: [1, 2]}\ne: ~\nb: 3\ns: hi\nl: [3, 4]\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("(.b + 1) as $v | $v | path", "[\"b\"]\n"),
    ("(.b + 1) as $v | [$v, ($v | key)]", "[4,\"b\"]\n"),
    ("(.b == 3) as $v | ($v | key) + \"x\"", "\"bx\"\n"),
    ("(.b | . + 1) as $v | $v | parent | .b", "3\n"),
    ("(.b | not) as $v | {\"v\": $v, \"p\": ($v | path)}", "{\"v\":false,\"p\":[\"b\"]}\n"),
    ("(.a.n + .b) as $v | [$v, ($v | key)]", "[8,\"n\"]\n"),
    ("(.a.n and .b) as $v | [$v | path]", "[[\"a\",\"n\"]]\n"),
    ("(.a | length) as $v | .a | ($v | path)", "[\"a\"]\n"),
    ("(.a | .n |= . + 1) as $v | .x = 1 | [$v, ($v | key)]", "[{\"n\":6,\"k\":[1,2]},\"a\"]\n"),
    ("(.a | to_entries) as $v | (.l[] as $q | $v | parent | keys)", "[\"a\",\"e\",\"b\",\"s\",\"l\"]\n[\"a\",\"e\",\"b\",\"s\",\"l\"]\n"),
    ("(.a | select(.n) | .n + 1) as $v | $v | parent | .b", "null\n"),
    ("(.l | .[0] + 1) as $v | (.l | .[0] + 1) as $u | $v | key", "0\n"),
    ("(.s | split(\"i\")) as $v | $v | select(path | length == 1)", "[\"h\",\"\"]\n"),
    ("[(.l | reverse) as $v | $v | parent | .b]", "[3]\n"),
    ("{\"o\": ((.a * {\"z\": 1}) as $v | $v | path)}", "{\"o\":[\"a\"]}\n"),
    ("((.b + 1) as $v | .l | ($v | key)), 7", "\"b\"\n7\n"),
    ("(.a | to_entries) as $v | .p = ($v | path | length)", "{\"a\":{\"n\":5,\"k\":[1,2]},\"e\":null,\"b\":3,\"s\":\"hi\",\"l\":[3,4],\"p\":1}\n"),
    ("(.b | key) as $v | $v, ($v | path)", "\"b\"\n"),
];

#[test]
fn a_bound_computed_value_stands_where_its_node_stood_9443() -> Result<()> {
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
