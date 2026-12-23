//! #4712: nested node-metadata getters (`line`, `column`, `style`, `anchor`, `alias`,
//! `line_comment`, `head_comment`, `foot_comment`) on a kept value after an allow-listed stage
//! (`stage_keeps_node_metadata`). Every yq row is captured live from yq v4.53.3.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const DOC_MAP: &str = "x: 1\n\na:\n  b: 1\n  c: [1, 2]\n";
const DOC_EMPTY: &str = "x: 1\n\na: {}\n";
const DOC_ARR_BLOCK: &str = "x: 1\n\na:\n  - 3\n  - 1\n  - 2\n";
const DOC_ARR_FLOW: &str = "x: 1\n\na: [3, 1, 2]\n";
const DOC_FLOW_META: &str =
    "x: 1\n\n# head\na: &anc {b: 1, c: [1, 2]}  # trailing\n# foot\nz: *anc\n";
const DOC_SEQ_META: &str = "a:\n  # h\n  - {y: 1, x: 1}  # lc\n  # f\n";
const DOC_ARR_META: &str = "x: 1\n\n# head\na: &s [3, 1, 2]  # trailing\n# foot\nz: *s\n";
const DOC_SCALAR_ALIAS: &str = "x: 1\n\na: &n 5  # sev\nb: *n\n";
const DOC_FANOUT: &str = "u:\n  - {b: 1, c: 2}\n  - {b: 3, c: 4}\n";

/// Full 5-prefix x nested-shape sweep on [`DOC_MAP`]: the four stages that keep the mapping's node
/// (`del(.b)`, `.b = 3`, `sort_keys(.)`, `. + {}`) answer `(4, 3)` across every nested shape, while
/// `map(.)` over a non-empty mapping detaches and answers `(0, 0)`. Captured from yq v4.53.3.
#[test]
fn test_nested_position_getters_five_prefix_sweep_4712() -> Result<()> {
    let kept_prefixes: &[(&str, &str)] = &[
        ("del(.b)", "{\"c\":[1,2]}\n"),
        (".b = 3", "{\"b\":3,\"c\":[1,2]}\n"),
        ("sort_keys(.)", "{\"b\":1,\"c\":[1,2]}\n"),
        (". + {}", "{\"b\":1,\"c\":[1,2]}\n"),
    ];
    let kept_shapes: &[(&str, &str)] = &[
        ("(line, column)", "4\n3\n"),
        ("[line]", "[4]\n"),
        ("[line, column]", "[4,3]\n"),
        ("{\"l\": line, \"c\": column}", "{\"l\":4,\"c\":3}\n"),
        ("line + 1", "5\n"),
        ("1 + line", "5\n"),
        ("\"\\(line)\"", "\"4\"\n"),
        ("\"\\(line):\\(column)\"", "\"4:3\"\n"),
        ("select(line == 0)", ""),
        ("(line // 9)", "4\n"),
        ("(select(false) // line)", "4\n"),
        ("(line | . + 1)", "5\n"),
        ("line as $l | $l", "4\n"),
        ("line as $l | [$l, column]", "[4,3]\n"),
        ("line as $l | ($l, line, ($l | line))", "4\n4\n0\n"),
        (". as $a | ($a | line, line)", "4\n4\n"),
        (". as $a | [$a | line, $a | column]", "[4,3]\n"),
        ("line == 4", "true\n"),
        ("line > 0 and column > 0", "true\n"),
        ("line == 0 or column > 0", "true\n"),
        ("(line | line)", "0\n"),
        ("line + 1 | line", "0\n"),
        ("select(line == 4) | (line, column)", "4\n3\n"),
        ("(del(.c) | [line, column])", "[4,3]\n"),
        ("(tostring | [line, column])", "[0,0]\n"),
        ("[(line | . + 1)]", "[5]\n"),
        ("[line, (line | line)]", "[4,0]\n"),
        ("[line, (tostring | line)]", "[4,0]\n"),
        ("[line, (key | line)]", "[4,3]\n"),
        ("[line, (parent | line)]", "[4,1]\n"),
        ("(line | . + 1, column | . + 1)", "5\n4\n"),
        ("((line, column) | . + 10)", "14\n13\n"),
        ("(1, 2) as $x | line + $x", "5\n6\n"),
        ("(.x = line) | line", "4\n"),
        ("{(line | tostring): column}", "{\"4\":3}\n"),
    ];
    for &(prefix, selected_out) in kept_prefixes {
        for &(shape, expected) in kept_shapes {
            let filter = format!(".a | {prefix} | {shape}");
            let (stdout, stderr, code) =
                run_yq_stdin_with_stderr(&filter, DOC_MAP, &["-o=json", "-I=0"])?;
            assert_eq!(
                (code, stdout.as_str()),
                (0, expected),
                "`{filter}`: {stderr:?}"
            );
        }
        let sel = format!(".a | {prefix} | select(line > 0)");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(&sel, DOC_MAP, &["-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str()),
            (0, selected_out),
            "`{sel}`: {stderr:?}"
        );
    }

    // Prefix-specific map-field shapes where `.b` varies by prefix.
    let map_field_rows: &[(&str, &str)] = &[
        (".a | del(.b) | (.b, line)", "null\n4\n"),
        (".a | del(.b) | (line, .b)", "4\nnull\n"),
        (".a | del(.b) | .x = line", "{\"c\":[1,2],\"x\":4}\n"),
        (".a | .b = 3 | (.b, line)", "3\n4\n"),
        (".a | .b = 3 | (line, .b)", "4\n3\n"),
        (".a | .b = 3 | .x = line", "{\"b\":3,\"c\":[1,2],\"x\":4}\n"),
        (".a | sort_keys(.) | (.b, line)", "1\n4\n"),
        (".a | sort_keys(.) | (line, .b)", "4\n1\n"),
        (
            ".a | sort_keys(.) | .x = line",
            "{\"b\":1,\"c\":[1,2],\"x\":4}\n",
        ),
        (".a | . + {} | (.b, line)", "1\n4\n"),
        (".a | . + {} | (line, .b)", "4\n1\n"),
        (".a | . + {} | .x = line", "{\"b\":1,\"c\":[1,2],\"x\":4}\n"),
    ];
    for &(filter, expected) in map_field_rows {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DOC_MAP, &["-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str()),
            (0, expected),
            "`{filter}`: {stderr:?}"
        );
    }

    // `map(.)` over a non-empty mapping detaches: every nested read answers `0` (and `key`/`parent`
    // emit nothing).
    let detached_map_shapes: &[(&str, &str)] = &[
        ("(line, column)", "0\n0\n"),
        ("[line]", "[0]\n"),
        ("[line, column]", "[0,0]\n"),
        ("{\"l\": line, \"c\": column}", "{\"l\":0,\"c\":0}\n"),
        ("line + 1", "1\n"),
        ("1 + line", "1\n"),
        ("\"\\(line)\"", "\"0\"\n"),
        ("\"\\(line):\\(column)\"", "\"0:0\"\n"),
        ("select(line > 0)", ""),
        ("select(line == 0)", "[1,[1,2]]\n"),
        ("(line // 9)", "0\n"),
        ("(select(false) // line)", "0\n"),
        ("(line | . + 1)", "1\n"),
        ("line as $l | $l", "0\n"),
        ("line as $l | [$l, column]", "[0,0]\n"),
        ("line as $l | ($l, line, ($l | line))", "0\n0\n0\n"),
        (". as $a | ($a | line, line)", "0\n0\n"),
        (". as $a | [$a | line, $a | column]", "[0,0]\n"),
        ("line == 4", "false\n"),
        ("line > 0 and column > 0", "false\n"),
        ("line == 0 or column > 0", "true\n"),
        ("(line | line)", "0\n"),
        ("line + 1 | line", "0\n"),
        ("select(line == 4) | (line, column)", ""),
        ("(tostring | [line, column])", "[0,0]\n"),
        ("[(line | . + 1)]", "[1]\n"),
        ("[line, (line | line)]", "[0,0]\n"),
        ("[line, (tostring | line)]", "[0,0]\n"),
        ("[line, (key | line)]", "[0]\n"),
        ("[line, (parent | line)]", "[0]\n"),
        ("(line | . + 1, column | . + 1)", "1\n1\n"),
        ("((line, column) | . + 10)", "10\n10\n"),
        ("(1, 2) as $x | line + $x", "1\n2\n"),
    ];
    for &(shape, expected) in detached_map_shapes {
        let filter = format!(".a | map(.) | {shape}");
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(&filter, DOC_MAP, &["-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str()),
            (0, expected),
            "`{filter}`: {stderr:?}"
        );
    }
    Ok(())
}

/// `map(.)` over an empty container or scalar keeps the node, plus other allow-listed stages,
/// branch-major fan-out unions, key-node regression guards, non-keeping stages, and JSON input.
/// Captured from yq v4.53.3.
#[test]
fn test_nested_position_getters_empty_containers_prefixes_and_guards_4712() -> Result<()> {
    let rows: &[(&str, &str, &[&str], &str)] = &[
        // Direct examples from #4712.
        (
            DOC_EMPTY,
            ".a | map(.) | (line, column)",
            &["-o=json", "-I=0"],
            "3\n4\n",
        ),
        (
            "x: 1\n\na:\n  b: 1\n",
            ".a | del(.c) | line + 1",
            &["-o=json", "-I=0"],
            "5\n",
        ),
        // `map(.)` on empty `{}` across nested shapes.
        (
            DOC_EMPTY,
            ".a | map(.) | [line, column]",
            &["-o=json", "-I=0"],
            "[3,4]\n",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | {\"l\": line, \"c\": column}",
            &["-o=json", "-I=0"],
            "{\"l\":3,\"c\":4}\n",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | line + 1",
            &["-o=json", "-I=0"],
            "4\n",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | \"\\(line)\"",
            &["-o=json", "-I=0"],
            "\"3\"\n",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | select(line > 0)",
            &["-o=json", "-I=0"],
            "{}\n",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | select(line == 0)",
            &["-o=json", "-I=0"],
            "",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | (line // 9)",
            &["-o=json", "-I=0"],
            "3\n",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | map(line)",
            &["-o=json", "-I=0"],
            "{}\n",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | (line | . + 1)",
            &["-o=json", "-I=0"],
            "4\n",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | line as $l | $l",
            &["-o=json", "-I=0"],
            "3\n",
        ),
        (
            DOC_EMPTY,
            ".a | map(.) | (.b, line)",
            &["-o=json", "-I=0"],
            "null\n3\n",
        ),
        // Other allow-listed stages.
        (
            DOC_MAP,
            ".a | .b |= 5 | (line, column)",
            &["-o=json", "-I=0"],
            "4\n3\n",
        ),
        (
            DOC_MAP,
            ".a | . * {} | (line, column)",
            &["-o=json", "-I=0"],
            "4\n3\n",
        ),
        (
            DOC_MAP,
            ".a | map_values(.) | (line, column)",
            &["-o=json", "-I=0"],
            "4\n3\n",
        ),
        (
            DOC_MAP,
            ".a | pick([\"b\"]) | [line, column]",
            &["-o=json", "-I=0"],
            "[4,3]\n",
        ),
        (
            DOC_MAP,
            ".a | omit([\"b\"]) | [line, column]",
            &["-o=json", "-I=0"],
            "[4,3]\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | sort | (line, column)",
            &["-o=json", "-I=0"],
            "3\n4\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | sort_by(.) | [line, column]",
            &["-o=json", "-I=0"],
            "[3,4]\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | flatten | [line, column]",
            &["-o=json", "-I=0"],
            "[3,4]\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | flatten(1) | [line, column]",
            &["-o=json", "-I=0"],
            "[3,4]\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | del(.[0]) | (line, column)",
            &["-o=json", "-I=0"],
            "3\n4\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | . + [] | [line, column]",
            &["-o=json", "-I=0"],
            "[3,4]\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | sort | select(line == 3) | column",
            &["-o=json", "-I=0"],
            "4\n",
        ),
        (
            DOC_ARR_BLOCK,
            ".a | sort | select(line == 4) | column",
            &["-o=json", "-I=0"],
            "3\n",
        ),
        (
            "x: 1\n\na: 7\n",
            ".a | to_number | [line, column]",
            &["-o=json", "-I=0"],
            "[3,4]\n",
        ),
        (
            "x: 1\n\na: 7\n",
            ".a | map(.) | (line, column)",
            &["-o=json", "-I=0"],
            "3\n4\n",
        ),
        (
            "x: 1\n\na: []\n",
            ".a | map(.) | (line, column)",
            &["-o=json", "-I=0"],
            "3\n4\n",
        ),
        (
            "x: 1\n\na: &x {}\nb: *x\n",
            ".b | map(.) | (line, column)",
            &["-o=json", "-I=0"],
            "4\n4\n",
        ),
        // Fan-out union stays branch-major while preserving each item's kept node identity.
        (
            DOC_FANOUT,
            ".u[] | del(.b) | (line, column)",
            &["-o=json", "-I=0"],
            "2\n3\n5\n5\n",
        ),
        (
            DOC_FANOUT,
            ".u[] | del(.b) | [line, column]",
            &["-o=json", "-I=0"],
            "[2,5]\n[3,5]\n",
        ),
        (
            DOC_FANOUT,
            "del(.u) | (line, column)",
            &["-o=json", "-I=0"],
            "1\n1\n",
        ),
        (
            DOC_MAP,
            ".a | del(.b) | (key, line)",
            &["-o=json", "-I=0"],
            "\"a\"\n4\n",
        ),
        // Mapping-field fan-out after a write resolves each surviving original field's line and
        // answers `0` for newly created fields.
        (
            "a: 1\nc: 2\n",
            ".c = 3 | [.[] | line]",
            &["-o=json", "-I=0"],
            "[1,2]\n",
        ),
        (
            "a: 1\nc: 2\n",
            ".d = 3 | [.[] | line]",
            &["-o=json", "-I=0"],
            "[1,2,0]\n",
        ),
        (
            "a: 1\nc: 2\n",
            "del(.a) | [.[] | line]",
            &["-o=json", "-I=0"],
            "[2]\n",
        ),
        // Cursor-returning non-key stages (`min`, `max`) keep their live element cursors across
        // a union rather than being materialized into an owned container identity.
        (
            DOC_ARR_FLOW,
            ".a | min | (line, column)",
            &["-o=json", "-I=0"],
            "3\n8\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | max | (line, column)",
            &["-o=json", "-I=0"],
            "3\n5\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | (min, max) | line",
            &["-o=json", "-I=0"],
            "3\n3\n",
        ),
        (
            DOC_ARR_FLOW,
            ".a | min | (., line)",
            &["-o=json", "-I=0"],
            "1\n3\n",
        ),
        (
            DOC_ARR_BLOCK,
            ".a | min | (line, column)",
            &["-o=json", "-I=0"],
            "5\n5\n",
        ),
        (
            DOC_ARR_BLOCK,
            ".a | max | (line, column)",
            &["-o=json", "-I=0"],
            "4\n5\n",
        ),
        (
            DOC_ARR_BLOCK,
            ".a | (min, max) | line",
            &["-o=json", "-I=0"],
            "5\n4\n",
        ),
        (
            DOC_ARR_BLOCK,
            ".a | min | (., line)",
            &["-o=json", "-I=0"],
            "1\n5\n",
        ),
        // Key-node regression guards: `.a | tostring | key | line` and nested variants must read
        // the key node (and `0` for an array index key).
        (
            "x: 1\n\na: 1\n",
            ".a | tostring | key | line",
            &["-o=json", "-I=0"],
            "3\n",
        ),
        (
            "x: 1\n\na: 1\n",
            ".a | tostring | key | (line, column)",
            &["-o=json", "-I=0"],
            "3\n1\n",
        ),
        (
            "x: 1\n\na: 1\n",
            ".a | tostring | key | [line, column]",
            &["-o=json", "-I=0"],
            "[3,1]\n",
        ),
        (
            "x: 1\n\na: [10, 20]\n",
            ".a[0] | tostring | key | line",
            &["-o=json", "-I=0"],
            "0\n",
        ),
        (
            "x: 1\n\na: [10, 20]\n",
            ".a[0] | tostring | key | (line, column)",
            &["-o=json", "-I=0"],
            "0\n0\n",
        ),
        (
            "x: 1\n\na: [10, 20]\n",
            ".a[0] | tostring | key | [line, column]",
            &["-o=json", "-I=0"],
            "[0,0]\n",
        ),
        // Non-keeping stages and JSON input stay `0`.
        (
            DOC_MAP,
            ".a | tostring | [line, column]",
            &["-o=json", "-I=0"],
            "[0,0]\n",
        ),
        (
            DOC_MAP,
            ".a | length | [line, column]",
            &["-o=json", "-I=0"],
            "[0,0]\n",
        ),
        (
            DOC_MAP,
            ".a | [.] | [line, column]",
            &["-o=json", "-I=0"],
            "[0,0]\n",
        ),
        (
            DOC_MAP,
            ".a | del(.b) | path | [line, column]",
            &["-o=json", "-I=0"],
            "[0,0]\n",
        ),
        (
            "{\"c\":{}}",
            ".c | map(.) | (line, column)",
            &["-p=json", "-o=json", "-I=0"],
            "0\n0\n",
        ),
        (
            "{\"c\":{\"b\":1}}",
            ".c | del(.b) | [line, column]",
            &["-p=json", "-o=json", "-I=0"],
            "[0,0]\n",
        ),
    ];
    for &(doc, filter, args, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (code, stdout.as_str()),
            (0, expected),
            "`{filter}` on {doc:?}: {stderr:?}"
        );
    }
    Ok(())
}

/// Nested reads of `style`, `anchor`, `alias`, `line_comment`, `head_comment` and `foot_comment`
/// follow the same per-getter keep/reset rules as top-level reads (#4711, #8560): partial stages
/// (`unique`, `reverse`, `to_entries`), `*` dropping the mapping anchor, empty-flow writes
/// clearing flow style, and `alias` answering the rebuilt scalar text unless the node is an alias.
/// Captured from yq v4.53.3.
#[test]
fn test_nested_style_anchor_alias_and_comment_getters_4712() -> Result<()> {
    let rows: &[(&str, &str, &str)] = &[
        (
            DOC_FLOW_META,
            ".a | del(.b) | (line, column, style, anchor, line_comment, head_comment, foot_comment)",
            "4\n4\n\"flow\"\n\"anc\"\n\"trailing\"\n\"\"\n\"\"\n",
        ),
        (
            DOC_FLOW_META,
            ".a | del(.b) | [line, column, style, anchor, line_comment, head_comment, foot_comment]",
            "[4,4,\"flow\",\"anc\",\"trailing\",\"\",\"\"]\n",
        ),
        (
            DOC_FLOW_META,
            ".a | del(.b) | {\"l\": line, \"c\": column, \"s\": style, \"a\": anchor, \"lc\": line_comment}",
            "{\"l\":4,\"c\":4,\"s\":\"flow\",\"a\":\"anc\",\"lc\":\"trailing\"}\n",
        ),
        (
            DOC_FLOW_META,
            ".a | del(.b) | \"\\(line):\\(column):\\(style):\\(anchor):\\(line_comment)\"",
            "\"4:4:flow:anc:trailing\"\n",
        ),
        (
            DOC_FLOW_META,
            ".a | . * {} | [line, column, style, anchor, line_comment]",
            "[4,4,\"flow\",\"\",\"trailing\"]\n",
        ),
        (
            DOC_FLOW_META,
            ".a | . * {} | (line, anchor)",
            "4\n\"\"\n",
        ),
        (
            DOC_FLOW_META,
            ".a | del(.b) | select(anchor == \"anc\") | style",
            "\"flow\"\n",
        ),
        (
            DOC_FLOW_META,
            ".a | del(.b) | (anchor + \"!\")",
            "\"anc!\"\n",
        ),
        (
            DOC_FLOW_META,
            ".a | del(.b) | anchor as $a | [$a, line, style, line_comment]",
            "[\"anc\",4,\"flow\",\"trailing\"]\n",
        ),
        (
            DOC_FLOW_META,
            ".a | del(.b) | (. * {} | [line, anchor])",
            "[4,\"\"]\n",
        ),
        (
            DOC_SEQ_META,
            ".a[0] | del(.y) | [line, column, style, line_comment, head_comment, foot_comment]",
            "[3,5,\"flow\",\"lc\",\"h\",\"f\"]\n",
        ),
        (
            DOC_SEQ_META,
            ".a[0] | del(.y) | (head_comment, foot_comment, line_comment)",
            "\"h\"\n\"f\"\n\"lc\"\n",
        ),
        (
            DOC_SEQ_META,
            ".a[0] | del(.y) | select(head_comment == \"h\" and foot_comment == \"f\") | line",
            "3\n",
        ),
        (
            DOC_ARR_META,
            ".a | sort | [line, column, style, anchor, line_comment]",
            "[4,4,\"flow\",\"s\",\"trailing\"]\n",
        ),
        (
            DOC_ARR_META,
            ".a | unique | [line, column, style, anchor, line_comment]",
            "[0,0,\"flow\",\"\",\"trailing\"]\n",
        ),
        (
            DOC_ARR_META,
            ".a | reverse | [line, column, style, anchor, line_comment]",
            "[0,0,\"flow\",\"\",\"trailing\"]\n",
        ),
        (
            DOC_ARR_META,
            ".a | to_entries | [line, column, style, anchor, line_comment]",
            "[0,0,\"\",\"\",\"trailing\"]\n",
        ),
        (
            DOC_ARR_META,
            ".a | unique | (style, line_comment)",
            "\"flow\"\n\"trailing\"\n",
        ),
        (
            DOC_ARR_META,
            ".a | reverse | (style, line_comment)",
            "\"flow\"\n\"trailing\"\n",
        ),
        (
            DOC_ARR_META,
            ".a | to_entries | (style, line_comment)",
            "\"\"\n\"trailing\"\n",
        ),
        (
            "x: 1\n\na: {}  # e2\n",
            ".a | map(.) | [line, column, style, line_comment]",
            "[3,4,\"flow\",\"e2\"]\n",
        ),
        (
            "x: 1\n\na: {}  # e2\n",
            ".a | .b = 3 | [line, column, style, line_comment]",
            "[3,4,\"\",\"e2\"]\n",
        ),
        (
            "x: 1\n\na: {}  # e2\n",
            ".a | del(.b) | [line, column, style, line_comment]",
            "[3,4,\"flow\",\"e2\"]\n",
        ),
        (
            DOC_SCALAR_ALIAS,
            ".a | . + 1 | [line, column, style, anchor, alias, line_comment]",
            "[3,4,\"\",\"n\",\"6\",\"sev\"]\n",
        ),
        (
            DOC_SCALAR_ALIAS,
            ".b | . + 1 | [line, column, anchor, alias]",
            "[4,4,\"\",\"n\"]\n",
        ),
        (
            DOC_SCALAR_ALIAS,
            ".b | map(.) | [line, column, anchor, alias]",
            "[4,4,\"\",\"n\"]\n",
        ),
    ];
    for &(doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str()),
            (0, expected),
            "`{filter}` on {doc:?}: {stderr:?}"
        );
    }
    Ok(())
}

/// `--jq-extensions` nested shapes (`if`, `limit`, `last`, `try`/`catch`, `def`) read the kept
/// node's metadata too, while `map(line)` does not mis-rewrite `line` to the enclosing container's
/// line, and `succinctly jq` remains untouched.
#[test]
fn test_nested_metadata_jq_extensions_and_jq_mode_untouched_4712() -> Result<()> {
    let ext_rows: &[(&str, &str)] = &[
        (".a | del(.b) | if line > 0 then column else -1 end", "3\n"),
        (
            ".a | del(.b) | if line == 0 then column else -1 end",
            "-1\n",
        ),
        (".a | del(.b) | limit(1; line, column)", "4\n"),
        (".a | del(.b) | last(line, column)", "3\n"),
        (".a | del(.b) | try error(line) catch .", "4\n"),
        (".a | del(.b) | (try error(\"boom\") catch line)", "0\n"),
        (".a | del(.b) | [try error(\"boom\") catch line]", "[0]\n"),
        (".a | del(.b) | (try error(\"boom\") catch .) | line", "0\n"),
        (".a | del(.b) | def f: line; f", "4\n"),
        (".a | del(.b) | def f(x): x + 1; f(line)", "5\n"),
        // Live yq v4.53.3 returns `[4,[5]]` (each element's line; children of a written value are
        // still out of scope on #4712). `[4,[0]]` pins that `line` inside `map(...)` is NOT
        // mis-rewritten to `.a`'s `4`.
        (".a | del(.b) | [line, map(line)]", "[4,[0]]\n"),
    ];
    for &(filter, expected) in ext_rows {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DOC_MAP, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str()),
            (0, expected),
            "`{filter}`: {stderr:?}"
        );
    }

    // `succinctly jq` keeps its existing `0`/`""` defaults for metadata after a write.
    for (filter, expected) in [
        (".a | del(.b) | [line, column]", "[0,0]\n"),
        (".a | del(.b) | (line, column)", "0\n0\n"),
        (
            ".a | del(.b) | [style, anchor, line_comment]",
            "[\"\",\"\",\"\"]\n",
        ),
    ] {
        let (stdout, code) = run_jq_stdin(filter, "{\"a\":{\"b\":1}}", &["-c"])?;
        assert_eq!(
            (code, stdout.as_str()),
            (0, expected),
            "`{filter}` in jq mode"
        );
    }
    Ok(())
}

/// Regression guard: a comma branch that navigates to an absent field and reads `path`/`key`
/// (`[., path]`, `[., key]`) before a downstream node-metadata reader (`line`) must not split at
/// the leaving stage and drop the absent node's path/key. Captured live from yq v4.53.3.
#[test]
fn test_ea_absent_path_and_key_inside_comma_with_downstream_line_4712() -> Result<()> {
    let doc = "a:\n  b: 1\n  c: 2\n";
    let rows: &[(&str, &str)] = &[
        (
            "(select(false), (.missing | [., path])) | [., line]",
            "[[null,[\"missing\"]],0]\n",
        ),
        (
            "(select(false), (.a.missing | [., path])) | [., line]",
            "[[null,[\"a\",\"missing\"]],0]\n",
        ),
        (
            "(select(false), (.a.missing | [., key])) | [., line]",
            "[[null,\"missing\"],0]\n",
        ),
        (
            "(select(false), (.a.missing | [., path])) | select(line == 0)",
            "[null,[\"a\",\"missing\"]]\n",
        ),
        (
            "((.a | del(.b)), (.missing | [., path])) | [., line]",
            "[{\"c\":2},2]\n[[null,[\"missing\"]],0]\n",
        ),
        (
            "((.a | del(.b)), (.missing | [., key])) | [., line]",
            "[{\"c\":2},2]\n[[null,\"missing\"],0]\n",
        ),
        (
            "((.a | del(.b)), (.a.missing | [., path])) | [., line] | select(.[0] | kind == \"seq\")",
            "[[null,[\"a\",\"missing\"]],0]\n",
        ),
        (
            "((.a | del(.b)), (.a.missing | [., key])) | [., line] | select(.[0] | kind == \"seq\")",
            "[[null,\"missing\"],0]\n",
        ),
    ];
    for &(filter, expected) in rows {
        for args in [&["-o=json", "-I=0"][..], &["ea", "-o=json", "-I=0"][..]] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
            assert_eq!(
                (code, stdout.as_str()),
                (0, expected),
                "`{filter}` ({args:?}): {stderr:?}"
            );
        }
    }
    Ok(())
}

/// #4712: `parent` / `parent(n)` in a binding source preserves metadata getters (`line`, `column`,
/// `style`, `anchor`, `key`, `line_comment`, `head_comment`, `foot_comment`) in both default and
/// `ea` modes, including after an earlier `del`. Captured live from yq v4.53.3.
#[test]
fn test_parent_in_binding_source_keeps_metadata_4712() -> Result<()> {
    let doc = "m: {a: {k: [a1, n], a1: 1}, b: {k: [a1, n], a1: 3}}\n";
    let marked = "# hm\nm: {a: &aa {k: 1}  # lca\n}\n";
    let rows: &[(&str, &str, &str)] = &[
        (doc, "(.m.a | parent | .a | line) as $x | $x", "1\n"),
        (doc, "(.m.a | parent | .a | column) as $x | $x", "8\n"),
        (doc, "(.m.a | parent | .a | key) as $x | $x", "\"a\"\n"),
        (doc, "(.m.a | parent(2) | .m | line) as $x | $x", "1\n"),
        (doc, "(.m.a | parent | .b | line) as $x | $x", "1\n"),
        (doc, "(.m.a | parent | line) as $x | $x", "1\n"),
        (doc, "(.m.a | parent | .a) as $x | ($x | line)", "1\n"),
        (doc, "(.m.a | parent | .a) as $x | ($x | column)", "8\n"),
        (doc, "(.m.a | parent | .a) as $x | ($x | key)", "\"a\"\n"),
        (doc, "(.m.a | parent | .a | .a1 | line) as $x | $x", "1\n"),
        (doc, "(.m.a | parent | .a[\"a1\"] | line) as $x | $x", "1\n"),
        (doc, "(.m.a[\"a1\"] | line) as $x | $x", "1\n"),
        (
            doc,
            "del(.m.b) | (.m.a | parent | .a | line) as $x | $x",
            "1\n",
        ),
        (
            doc,
            "del(.m.b) | (.m.a | parent | .a.a1 | line) as $x | $x",
            "1\n",
        ),
        (
            doc,
            "del(.m.b) | (.m.a | parent | .b | line) as $x | $x",
            "",
        ),
        (
            marked,
            "(.m.a | parent | [line, column, key]) as $x | $x",
            "[1,4,\"m\"]\n",
        ),
    ];
    for &(input, filter, expected) in rows {
        for args in [&["-o=json", "-I=0"][..], &["ea", "-o=json", "-I=0"][..]] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
            assert_eq!(
                (code, stdout.as_str()),
                (0, expected),
                "`{filter}` ({args:?}): {stderr:?}"
            );
        }
    }

    // `ea` reindexes through JSON (`ReindexedDoc`), which keeps `line`/`column`/aliases via
    // `source_positions` but not `style`/`anchor`/comments; pin those on the default route.
    let meta_rows: &[(&str, &str, &str)] = &[
        (doc, "(.m.a | parent | .a | style) as $x | $x", "\"flow\"\n"),
        (doc, "(.m.a | parent | .a | anchor) as $x | $x", "\"\"\n"),
        (
            doc,
            "(.m.a | parent | .a | line_comment) as $x | $x",
            "\"\"\n",
        ),
        (
            doc,
            "(.m.a | parent | .a | head_comment) as $x | $x",
            "\"\"\n",
        ),
        (
            doc,
            "(.m.a | parent | .a | foot_comment) as $x | $x",
            "\"\"\n",
        ),
        (
            marked,
            "(.m.a | parent | .a | [line, column, style, anchor, key, line_comment]) as $x | $x",
            "[1,8,\"flow\",\"aa\",\"a\",\"lca\"]\n",
        ),
    ];
    for &(input, filter, expected) in meta_rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str()),
            (0, expected),
            "`{filter}`: {stderr:?}"
        );
    }
    Ok(())
}

/// #4712: computed write target paths reading node metadata after an earlier write or `del`
/// resolve against the pre-write position tree instead of falling back to `0` and overwriting
/// element `0`, while deleted/created/overwritten children never misreport stale positions.
/// Captured live from yq v4.53.3.
#[test]
fn test_write_target_metadata_and_child_positions_after_writes_4712() -> Result<()> {
    let doc = "a: [1, [2, 3], {b: 4}]\nn: 0\nk: b\n";
    let nested = "a:\n  b: &bx 1 # bc\n  c: 2\n  d:\n    e: 3\n";
    let rows: &[(&str, &str, &str)] = &[
        (
            doc,
            "del(.n) | .a[.k | line] = 5",
            "{\"a\":[1,[2,3],{\"b\":4},5],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[(.k | line) - 1] = 5",
            "{\"a\":[1,[2,3],5],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | (.a[] | select(line >= 0)) = 99",
            "{\"a\":[99,99,99],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[(.k | line) - 1].b = 9",
            "{\"a\":[1,[2,3],{\"b\":9}],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[(.k | line) - 1][\"b\"] = 9",
            "{\"a\":[1,[2,3],{\"b\":9}],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.k) | .a[.k | line] = 5",
            "{\"a\":[5,5,5],\"n\":0}\n",
        ),
        (
            doc,
            "del(.n) | .a[(.k | line) - 2] += [9]",
            "{\"a\":[1,[2,3,9],{\"b\":4}],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[(.k | line) - 2]? = 9",
            "{\"a\":[1,9,{\"b\":4}],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | (.a[(.k | line) - 1]) = 9",
            "{\"a\":[1,[2,3],9],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | (.a[(.k | line) - 2], .a[0]) = 9",
            "{\"a\":[9,9,{\"b\":4}],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[0] = (.k | line)",
            "{\"a\":[3,[2,3],{\"b\":4}],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[.n] = (.k | line)",
            "{\"a\":[3,3,3],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[.k | column] = 5",
            "{\"a\":[1,[2,3],{\"b\":4},null,5],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[(.k | line) - 1][.k] = 9",
            "{\"a\":[1,[2,3],{\"b\":9}],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | (.a[(.k | line) - 2], .a[.n]) = 9",
            "{\"a\":[9,9,9],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[.k | line] |= 5",
            "{\"a\":[1,[2,3],{\"b\":4},5],\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | del(.a[(.k | line) - 1])",
            "{\"a\":[1,[2,3]],\"k\":\"b\"}\n",
        ),
        (
            doc,
            ".n = 9 | .a[.k | line] = 5",
            "{\"a\":[1,[2,3],{\"b\":4},5],\"n\":9,\"k\":\"b\"}\n",
        ),
        (
            doc,
            "del(.n) | .a[.k | line] = (.k | line)",
            "{\"a\":[1,[2,3],{\"b\":4},3],\"k\":\"b\"}\n",
        ),
        (doc, "del(.n) | .a[.k | line] = 5 | .a[0] | line", "1\n"),
        (doc, "del(.n) | .a[.k | line] = 5 | .a[3] | line", "0\n"),
        (doc, "del(.n) | .a[.k | line] = 5 | .k | line", "3\n"),
        (
            doc,
            "del(.n) | .a[(.k | line) - 2] = 5 | .a[1] | line",
            "1\n",
        ),
        (
            doc,
            "del(.n) | .a[(.k | line) - 2] = 5 | .a[1][0] | line",
            "",
        ),
        (
            doc,
            "del(.n) | .a[(.k | line) - 2] = 5 | .a[2].b | line",
            "1\n",
        ),
        (doc, "del(.n) | .k | line", "3\n"),
        (doc, "del(.n) | .k | column", "4\n"),
        (
            doc,
            "del(.n) | .k | [line, column, style, line_comment]",
            "[3,4,\"\",\"\"]\n",
        ),
        (doc, "del(.n) | .n | line", "0\n"),
        (doc, ".n = 9 | .k | line", "3\n"),
        (doc, ".n = 9 | .n | line", "2\n"),
        (doc, ".n = 9 | .missing | line", "0\n"),
        (
            doc,
            "del(.n) | .x = (.x | line)",
            "{\"a\":[1,[2,3],{\"b\":4}],\"k\":\"b\",\"x\":0}\n",
        ),
        (
            doc,
            "del(.n) | .k = (.k | line)",
            "{\"a\":[1,[2,3],{\"b\":4}],\"k\":3}\n",
        ),
        (
            doc,
            "del(.n) | .n = (.n | line)",
            "{\"a\":[1,[2,3],{\"b\":4}],\"k\":\"b\",\"n\":0}\n",
        ),
        (nested, ".a | del(.b) | .c | line", "3\n"),
        (nested, ".a | del(.b) | .b | line", "0\n"),
        (nested, ".a | (.b = 3 | .b) | line", "2\n"),
        (nested, ".a | (.b = 3 | .c) | line", "3\n"),
        (nested, ".a | .d = {\"e\": 9} | .d | line", "5\n"),
        (nested, ".a | .d = {\"e\": 9} | .d.e | line", "0\n"),
        (nested, ".a | . + {\"b\": 9} | .b | line", "0\n"),
    ];
    for &(input, filter, expected) in rows {
        for args in [&["-o=json", "-I=0"][..], &["ea", "-o=json", "-I=0"][..]] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
            assert_eq!(
                (code, stdout.as_str()),
                (0, expected),
                "`{filter}` ({args:?}): {stderr:?}"
            );
        }
    }

    let (_, stderr, code) =
        run_yq_stdin_with_stderr("del(.n) | .a[.k | style] = 5", doc, &["-o=json", "-I=0"])?;
    assert_eq!(code, 1, "expected error for string index: {stderr:?}");
    let (_, stderr, code) = run_yq_stdin_with_stderr(
        "del(.n) | .a[(.k | line) | error(\"boom\")] = 5",
        doc,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(code, 1, "expected error from key escape: {stderr:?}");
    assert!(stderr.contains("boom"), "{stderr:?}");
    Ok(())
}
