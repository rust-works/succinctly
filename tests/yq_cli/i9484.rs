//! #9484: in yq, `line`/`column` after a fold in a navigating update body answered `1` from
//! throwaway reindexed documents instead of `0` on JSON input or the node's source line/column on
//! YAML input. Every expected output was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON_DOC: &str = r#"{"m":{"a":1,"b":2},"l":[1,2]}"#;
const YAML_LIST: &str = "a: 1\nl:\n  - 1\n  - 2\n";
const YAML_BLOCK: &str = "a: 1\nm:\n  a: 1\n  b: 2\nl:\n  - 1\n  - 2\n";
const YAML_FLOW: &str = "a: 1\nm: {a: 1, b: 2}\nl: [1, 2]\n";
const YAML_NESTED: &str = "x:\n  b:\n    c: 1\n  d: 2\n";
const JSON_FLAGS: &[&str] = &["-p=json", "-o=json", "-I0"];
const YAML_TO_JSON: &[&str] = &["-o=json", "-I0"];

#[test]
fn line_and_column_after_fold_in_update_body_9484() -> Result<()> {
    #[rustfmt::skip]
    let cases: &[(&str, &[&str], &str, &str)] = &[
        (JSON_DOC, JSON_FLAGS, ".m |= (.[] | select(false) as $v ireduce (.; $v) | line)", r#"{"m":0,"l":[1,2]}"#),
        (JSON_DOC, JSON_FLAGS, ".m |= (.[] | select(false) as $v ireduce (.; $v) | column)", r#"{"m":0,"l":[1,2]}"#),
        (JSON_DOC, JSON_FLAGS, ".l |= (.[] | .[]? as $v ireduce (0; $v) | line)", r#"{"m":{"a":1,"b":2},"l":0}"#),
        (JSON_DOC, JSON_FLAGS, ".x |= (.d // 3 | select(false) as $v ireduce (.; . + 1) | line)", r#"{"m":{"a":1,"b":2},"l":[1,2],"x":0}"#),
        (JSON_DOC, JSON_FLAGS, ".m |= (.[] as $v ireduce (.; $v) | line)", r#"{"m":0,"l":[1,2]}"#),
        (YAML_LIST, YAML_TO_JSON, ".l |= (.[] | select(false) as $v ireduce (.; .) | line)", r#"{"a":1,"l":3}"#),
        (YAML_LIST, YAML_TO_JSON, ".l |= (.[] | select(false) as $v ireduce (.; .) | column)", r#"{"a":1,"l":5}"#),
        (YAML_LIST, YAML_TO_JSON, ".l |= (.[] as $v ireduce (0; $v | parent) | line)", r#"{"a":1,"l":3}"#),
        (YAML_LIST, YAML_TO_JSON, ".l |= (.[] as $v ireduce (0; $v | parent) | column)", r#"{"a":1,"l":3}"#),
        (YAML_LIST, YAML_TO_JSON, ".l |= (.[] | select(false) as $v ireduce (0; $v) | line)", r#"{"a":1,"l":0}"#),
        (YAML_LIST, YAML_TO_JSON, ".l |= (.[] as $v ireduce (0; $v) | line)", r#"{"a":1,"l":4}"#),
        (YAML_LIST, YAML_TO_JSON, ".l |= (.[] as $v ireduce (0; $v | tostring) | line)", r#"{"a":1,"l":0}"#),
        (YAML_LIST, YAML_TO_JSON, ".x |= (.d // 3 | select(false) as $v ireduce (.; . + 1) | line)", r#"{"a":1,"l":[1,2],"x":0}"#),
        (YAML_LIST, YAML_TO_JSON, ".a = 9 | .l |= (.[] | select(false) as $v ireduce (.; .) | line)", r#"{"a":9,"l":3}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".m |= ((.[] | select(false)) as $v ireduce (.b; $v) | line)", r#"{"a":1,"m":4,"l":[1,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".m |= ((.[] | select(false)) as $v ireduce (.zz; $v) | line)", r#"{"a":1,"m":0,"l":[1,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, "with(.l; . |= (.[] | select(false) as $v ireduce (.; .) | line))", r#"{"a":1,"m":{"a":1,"b":2},"l":6}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".[] |= (.[]? | select(false) as $v ireduce (.; $v) | line)", r#"{"a":1,"m":3,"l":6}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".m |= (key | line)", r#"{"a":1,"m":2,"l":[1,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".m |= (.a | key | column)", r#"{"a":1,"m":3,"l":[1,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".l[0] |= (key | line)", r#"{"a":1,"m":{"a":1,"b":2},"l":[0,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".m |= (.a = 9 | .a | line)", r#"{"a":1,"m":3,"l":[1,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".m |= (.a = line)", r#"{"a":1,"m":{"a":3,"b":2},"l":[1,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".m |= (.b |= (parent | line))", r#"{"a":1,"m":{"a":1,"b":3},"l":[1,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".m |= ({\"a\": 1} | .a |= line)", r#"{"a":1,"m":{"a":0},"l":[1,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".m |= (tostring | . |= line)", r#"{"a":1,"m":0,"l":[1,2]}"#),
        (YAML_BLOCK, YAML_TO_JSON, ".l |= (.[0] | tostring | parent | line)", r#"{"a":1,"m":{"a":1,"b":2},"l":6}"#),
        (YAML_BLOCK, YAML_TO_JSON, ". |= (.m | .a | line)", "3"),
        (YAML_BLOCK, YAML_TO_JSON, ".m | (.a = 9 | .b |= line)", r#"{"a":9,"b":4}"#),
        (YAML_FLOW, YAML_TO_JSON, ".m |= (.[] | select(false) as $v ireduce (.; $v) | column)", r#"{"a":1,"m":8,"l":[1,2]}"#),
        (YAML_NESTED, YAML_TO_JSON, ".x |= (.b |= (.[] | select(false) as $v ireduce (.; $v) | line))", r#"{"x":{"b":3,"d":2}}"#),
        (YAML_NESTED, YAML_TO_JSON, ".x |= (.b |= (.c | select(line > 0) | . |= path))", r#"{"x":{"b":["x","b","c"],"d":2}}"#),
        (r#"{"x":{"b":{"c":1},"d":2}}"#, JSON_FLAGS, ".x |= (.b |= (.c | select(line > 0) | . |= path))", r#"{"x":{"b":{"c":1},"d":2}}"#),
        ("t: &t\n  k: 1\nu: *t\n", YAML_TO_JSON, ".u |= (.[] | select(false) as $v ireduce (.; $v) | line)", r#"{"t":{"k":1},"u":2}"#),
        ("c: 0\nb: 1\na0: &a0 [1, 1]\na1: &a1 [*a0, *a0]\na2: &a2 [*a1, *a1]\na3: &a3 [*a2, *a2]\na4: &a4 [*a3, *a3]\na5: &a5 [*a4, *a4]\na6: &a6 [*a5, *a5]\na7: &a7 [*a6, *a6]\na8: &a8 [*a7, *a7]\na9: &a9 [*a8, *a8]\na10: &a10 [*a9, *a9]\na11: &a11 [*a10, *a10]\na12: &a12 [*a11, *a11]\na13: &a13 [*a12, *a12]\na14: &a14 [*a13, *a13]\na15: &a15 [*a14, *a14]\na16: &a16 [*a15, *a15]\n", YAML_TO_JSON, ".b | (. = 2 | . |= line)", "2"),
        ("m:\n  0: 10\n  1: 20\n", YAML_TO_JSON, ".m |= (.[0] | line)", r#"{"m":2}"#),
        ("a: null\n", YAML_TO_JSON, ".a |= (.k | line)", r#"{"a":0}"#),
        ("a: 1\ne: []\n", YAML_TO_JSON, ".e |= (.[] as $v ireduce (.; $v) | line)", r#"{"a":1,"e":2}"#),
        ("a: 1\nl:\n  - 1\n  - 2\n---\na: 2\nl:\n  - 3\n  - 4\n", YAML_TO_JSON, ".l |= (.[] | select(false) as $v ireduce (.; .) | line)", "{\"a\":1,\"l\":3}\n{\"a\":2,\"l\":8}"),
        ("a: 1\nl:\n  - 1\n  - 2\n---\na: 2\nl:\n  - 3\n  - 4\n", &["--eval-all", "-o=json", "-I0"], ".l |= (.[] | select(false) as $v ireduce (.; .) | line)", "{\"a\":1,\"l\":3}\n{\"a\":2,\"l\":8}"),
    ];
    for &(doc, flags, filter, expected) in cases {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!(code, 0, "{filter}: stderr={stderr:?}");
        assert_eq!(stdout.trim_end(), expected, "{filter}");
    }
    Ok(())
}
