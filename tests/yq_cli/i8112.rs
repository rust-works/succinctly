//! #8112: after a stage that matched nothing, yq still reads a variable bound before it, as its
//! value whatever the context holds: `[1,2] as $v | select(false) | {"k": $v}` is `{"k":[1,2]}`
//! and `.a as $v | select(false) | error($v)` raises `1`. The empty-stage rewrite (#6943) read a
//! container bound that way as a collect over the empty context (`{"k":[]}`), and a value bound
//! from a node as unbound. Every row is captured from yq v4.53.3 with `-o json -I0`.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

/// Over `a: 1`, `l: [1, 2]`, `m: {p: 1}`.
const INPUT: &str = "a: 1\nl: [1, 2]\nm: {p: 1}\n";

/// `(filter, output)` over [`INPUT`].
const ROWS: &[(&str, &str)] = &[
    (
        "[1,2] as $v | select(false) | \"a\\($v)\"",
        "\"a- 1\\n- 2\"",
    ),
    ("[1,2] as $v | select(false) | {\"k\": $v}", "{\"k\":[1,2]}"),
    (".a as $v | select(false) | \"a\\($v)\"", "\"a1\""),
    ("[1,2] as $v | select(false) | $v", "[1,2]"),
    (".a as $v | select(false) | {\"k\": $v}", "{\"k\":1}"),
    (".a as $v | select(false) | ($v + 1)", "2"),
    (".l as $v | select(false) | {\"k\": $v}", "{\"k\":[1,2]}"),
    (". as $v | select(false) | {\"k\": $v.a}", "{\"k\":1}"),
    (
        "[.a, 2] as $v | select(false) | {\"k\": $v}",
        "{\"k\":[1,2]}",
    ),
    (
        "{\"x\": [1]} as $v | select(false) | {\"k\": $v}",
        "{\"k\":{\"x\":[1]}}",
    ),
    ("[] as $v | select(false) | {\"k\": $v}", "{\"k\":[]}"),
    (
        "(.l | map(. + 1)) as $v | select(false) | {\"k\": $v}",
        "{\"k\":[2,3]}",
    ),
    (
        "(.a, 5) as $v | select(false) | {\"k\": $v}",
        "{\"k\":1}\n{\"k\":5}",
    ),
    (
        "1 as $v | 2 as $v | select(false) | {\"k\": $v}",
        "{\"k\":2}",
    ),
    (
        "1 as $v | [2] as $v | select(false) | {\"k\": $v}",
        "{\"k\":[2]}",
    ),
    (
        "[1] as $v | select(false) | ([2] as $v | {\"k\": $v})",
        "{\"k\":[]}",
    ),
    (
        "[1] as $__loc__ | select(false) | {\"k\": $__loc__}",
        "{\"k\":[1]}",
    ),
    ("[1,2] as $v | select(false) | ($v | length)", "2"),
    ("[1,2] as $v | select(false) | ($v, 3)", "[1,2]\n3"),
    ("[1,2] as $v | select(false) | ($v // 3)", "[1,2]"),
    ("[1,2] as $v | select(false) | {\"k\": $v} | .k[0]", "1"),
    (
        "[1,2] as $v | select(false) | {\"k\": {\"j\": $v}}",
        "{\"k\":{\"j\":[1,2]}}",
    ),
    ("\"x\" as $v | select(false) | {($v): $v}", "{\"x\":\"x\"}"),
    (
        ".l as $v | select(false) | {\"k\": ($v | path)}",
        "{\"k\":[\"l\"]}",
    ),
    (
        "[1,2] as $v | select(false) | (. as $y | {\"k\": $v})",
        "{\"k\":[1,2]}",
    ),
    ("[1,2] as $v | select(false) | [$v]", "[]"),
    ("select(false) | [1, 2]", "[]"),
    (
        "[1,2] as $v | .l[] | select(false) | {\"k\": $v}",
        "{\"k\":[1,2]}",
    ),
    ("[1,2] as $v | .zz[] | {\"k\": $v}", "{\"k\":[1,2]}"),
    (
        "[1,2] as $v | [.l[] | select(false) | {\"k\": $v}]",
        "[{\"k\":[1,2]}]",
    ),
    (
        ".l as $v | (.l[] as $x ireduce (0; select(false) | {\"k\": $v}))",
        "{\"k\":[1,2]}",
    ),
    (
        "[1,2] as $v | select(false) | (.[] as $x ireduce ($v; .))",
        "[1,2]",
    ),
    (
        "[1,2] as $v | select(false) | with_dtf(\"2006\"; {\"k\": $v})",
        "{\"k\":[1,2]}",
    ),
    (
        ".b = ([1,2] as $v | select(false) | {\"k\": $v})",
        "{\"a\":1,\"l\":[1,2],\"m\":{\"p\":1},\"b\":{\"k\":[1,2]}}",
    ),
    (
        ".a as $v | .b |= (select(false) | {\"k\": $v})",
        "{\"a\":1,\"l\":[1,2],\"m\":{\"p\":1},\"b\":{\"k\":1}}",
    ),
    (
        "[1,2] as $v | .b = (.zz[] | \"a\\($v)\")",
        "{\"a\":1,\"l\":[1,2],\"m\":{\"p\":1},\"b\":\"a- 1\\n- 2\"}",
    ),
];

#[test]
fn an_outer_variable_after_an_empty_stage_is_its_value_8112() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, INPUT, &["-o", "json", "-I0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// An `error` message from an outer variable raises its value, on a write's right side too.
#[test]
fn an_outer_variable_as_an_error_message_after_an_empty_stage_8112() -> Result<()> {
    for (filter, expected) in [
        (".a as $v | select(false) | error($v)", "Error: 1"),
        (".a as $v | select(false) | error(\"m\\($v)\")", "Error: m1"),
        (".a as $v | .b = (select(false) | error($v))", "Error: 1"),
        (
            ".l as $v | .l[] | select(false) | error($v | length)",
            "Error: 2",
        ),
        // A container message is printed as its JSON text here and as an empty message in yq
        // (`Error: `), as it is over a node (`[1,2] as $v | error($v)`): recorded.
        ("[1,2] as $v | select(false) | error($v)", "Error: [1,2]"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", expected, 1),
            "{filter}"
        );
    }
    Ok(())
}

/// Each document binds its own value, with and without `--eval-all`.
#[test]
fn an_outer_variable_after_an_empty_stage_over_documents_8112() -> Result<()> {
    for flags in [
        &["-o", "json", "-I0"][..],
        &["--eval-all", "-o", "json", "-I0"],
    ] {
        for (filter, expected) in [
            (
                ".a as $v | select(false) | {\"k\": $v}",
                "{\"k\":1}\n{\"k\":2}\n",
            ),
            (".a as $v | select(false) | \"a\\($v)\"", "\"a1\"\n\"a2\"\n"),
        ] {
            let (stdout, stderr, code) =
                run_yq_stdin_with_stderr(filter, "a: 1\n---\na: 2\n", flags)?;
            assert_eq!(
                (stdout.as_str(), stderr.as_str(), code),
                (expected, "", 0),
                "{filter} {flags:?}"
            );
        }
    }
    Ok(())
}

/// jq mode is unchanged (jq 1.7.1): its pipe loops zero times over an empty stage.
#[test]
fn jq_outer_variable_after_an_empty_stage_is_unchanged_8112() -> Result<()> {
    for (filter, expected) in [
        ("[1,2] as $v | [.[] | select(false) | {\"k\": $v}]", "[]"),
        ("[1,2] as $v | {\"k\": $v}", "{\"k\":[1,2]}"),
        (".a as $v | [.[] | select(false) | error($v)]", "[]"),
        (".a as $v | [.[] | select(false) | \"a\\($v)\"]", "[]"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, "{\"a\":1}\n", &["-c"])?;
        assert_eq!((stdout.trim_end(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
