//! #9996: yq reads both operands of `!=` read-only, where a key that finds nothing is no node; `==` and the
//! orderings read it as `null`. `--eval-all` answered so since #7179 and a plain run did not, so
//! `([.yy] | length) != 1` over a document without `yy` was `false`.
//!
//! Every row was captured from yq v4.53.3 with `-o=json -I=0`.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = r#"a: 1
n: null
q: "null"
l: [1, 2]
m: {p: 1}
r: [{x: 1}, {y: 2}]
"#;

/// (filter, yq's stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    // The rows of the issue, on either side of the operator, and other reads of the absent key.
    ("([.yy] | length) != 1", "true\n"),
    ("1 != ([.yy] | length)", "true\n"),
    (r#"(.yy | tag) != "!!null""#, "true\n"),
    (r#""!!null" != (.yy | tag)"#, "true\n"),
    ("(.yy | length) != 0", "true\n"),
    (r#"(.yy | key) != "yy""#, "true\n"),
    (r#"(.m.q.r | tag) != "!!null""#, "true\n"),
    (r#"(.["yy"] | tag) != "!!null""#, "true\n"),
    ("(.yy | not) != true", "true\n"),
    (r#"("null" == .yy) != true"#, "true\n"),
    (r#""null" != .yy"#, "true\n"),
    (".q != .yy", "true\n"),
    (r#".m | (.q | key) != "q""#, "true\n"),
    ("(.yy | key) != (.zz | key)", "false\n"),
    // An absent key is no output of a stream, and one that yields nothing answers once.
    ("[(.a, .yy) != 1]", "[false]\n"),
    ("[1 != (.a, .yy)]", "[false]\n"),
    ("[.a != (.yy, .zz)]", "[true]\n"),
    ("[(.yy, .zz) != (.yy, .zz)]", "[false]\n"),
    ("[.yy[] != 1]", "[true]\n"),
    // What was answered as yq does before.
    (".yy != null", "false\n"),
    ("null != .yy", "false\n"),
    (".yy != .zz", "false\n"),
    (".yy != 1", "true\n"),
    (".n != null", "false\n"),
    (r#""null" != .n"#, "false\n"),
    (r#"(.n | tag) != "!!null""#, "false\n"),
    (r#"(.l[9] | tag) != "!!null""#, "false\n"),
    ("[.yy] != [null]", "true\n"),
    // A stage that reads nothing of its input answers after an absent key, as it does in `+`.
    ("(.yy | 1) != 1", "false\n"),
    ("2 != (.yy | 1)", "true\n"),
    ("(.yy | (1, 2)) != 1", "false\ntrue\n"),
    ("(.yy // 5) != 5", "false\n"),
    ("(.yy | [.] | length) != 0", "false\n"),
    // `==` and the orderings still read the key as `null`, and so does what follows a `!=`.
    (r#"(.yy | tag) == "!!null""#, "true\n"),
    (r#"(.yy | key) == "yy""#, "true\n"),
    ("([.yy] | length) <= 1", "true\n"),
    (r#"[(.yy | tag) != "!!null", (.yy | tag) == "!!null"]"#, "[true,true]\n"),
    ("([.yy] | length) != 1 | [., .yy]", "[true]\n"),
    (r#"((.yy | tag) != "!!null") | not"#, "false\n"),
    // Over values that are no document node: `map`, `|=`, constructions, a fold.
    (r#"[.m] | map((.yy | tag) != "!!null")"#, "[true]\n"),
    (r#"[.m] | map((.yy | type) != "!!null")"#, "[true]\n"),
    (r#"[.m] | map("null" != .yy)"#, "[true]\n"),
    ("[.m] | map((.yy | not) != true)", "[true]\n"),
    (r#".r | map((.x | key) != "x")"#, "[false,true]\n"),
    (r#".r | map(((.x | key) == "x") != true)"#, "[false,true]\n"),
    (".r | map((.x | path | length) != 3)", "[false,true]\n"),
    (r#".r[] | (.x | key) != "x""#, "false\ntrue\n"),
    (r#".m |= ((.yy | tag) != "!!null")"#, "{\"a\":1,\"n\":null,\"q\":\"null\",\"l\":[1,2],\"m\":true,\"r\":[{\"x\":1},{\"y\":2}]}\n"),
    (r#".m |= ("null" != .yy)"#, "{\"a\":1,\"n\":null,\"q\":\"null\",\"l\":[1,2],\"m\":true,\"r\":[{\"x\":1},{\"y\":2}]}\n"),
    (r#".m.p |= (parent | (.yy | tag) != "!!null")"#, "{\"a\":1,\"n\":null,\"q\":\"null\",\"l\":[1,2],\"m\":{\"p\":true},\"r\":[{\"x\":1},{\"y\":2}]}\n"),
    (r#"{"r": ([.yy] | length) != 1}"#, "{\"r\":true}\n"),
    (".r[] as $i ireduce (0; . + ((([$i.x] | length) != 1) | length))", "9\n"),
    // A write in an operand.
    ("(.yy |= . | .yy | tag) != (.zz | tag)", "false\n"),
    ("(.a = 5 | .a) != 5", "false\n"),
    (r#"(del(.a) | .a | tag) != "!!null""#, "true\n"),
];

#[test]
fn not_equal_reads_an_absent_key_as_no_node_9996() -> Result<()> {
    for &(filter, expected) in ROWS {
        let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
