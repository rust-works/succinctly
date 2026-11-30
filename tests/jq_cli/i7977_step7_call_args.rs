//! #7977 step 7: the call machine takes a recursive call inside an object constructor (a value or
//! a computed key), a string interpolation, an index or a slice, and a C builtin's argument, and
//! answers each as jq 1.7.1 does. The shipped evaluators refuse each tree recursion below at
//! depth 16 (`SUCCINCTLY_CALL_MACHINE=0`), where the machine, on by default, answers it. Every
//! expected output, error and exit status was captured from `/usr/bin/jq` (1.7.1, macOS arm64)
//! with `jq -nc` and the same program.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `succinctly jq -nc <program>` with the switch unset (`None`) or set: its stdout, stderr, exit
/// status and the machine's routing decisions.
fn run(program: &str, switch: Option<&str>, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", program])
                .env("LC_ALL", "C")
                .env(LOG, &log);
            match switch {
                Some(on) => command.env(SWITCH, on),
                None => command.env_remove(SWITCH),
            };
            command
        },
        None,
    )?;
    let decisions = std::fs::read_to_string(&log).unwrap_or_default();
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        decisions,
    ))
}

/// A leaf that answers once from a filtered generator, which the shipped evaluators' settle rule
/// does not read (#7787), so they nest at every call.
const ONE: &str = "((1, 2) | select(. == 1))";
const ZERO: &str = "((0, 1) | select(. == 0))";

/// A tree recursion at depth 16 (65,536 leaves) through each kind of node, with jq's output.
fn tree_rows() -> Vec<(String, &'static str)> {
    vec![
        // An object constructor's values.
        (
            format!(
                "def t($n): if $n <= 0 then {ONE} else {{a: t($n-1), b: t($n-1)}} | .a + .b end; \
                 0 | t(16)"
            ),
            "65536\n",
        ),
        // A computed key and its value.
        (
            format!(
                "def t($n): if $n <= 0 then {ONE} else {{(t($n-1) | tostring): t($n-1)}} \
                 | length end; 0 | t(16)"
            ),
            "1\n",
        ),
        // The walk of the issue: an object rebuilt from the walk of its children.
        (
            format!(
                "def mk($n): if $n <= 0 then 1 else {{l: mk($n-1), r: mk($n-1)}} end; \
                 def t: if type == \"object\" then {{l: (.l | t), r: (.r | t)}} else {ONE} end; \
                 mk(16) | t | [.. | numbers] | add"
            ),
            "65536\n",
        ),
        // A string interpolation.
        (
            format!(
                "def t($n): if $n <= 0 then {ONE} else \"\\(t($n-1))\\(t($n-1))\" | length end; \
                 0 | t(16)"
            ),
            "2\n",
        ),
        // An index.
        (
            format!(
                "def t($n): if $n <= 0 then {ZERO} else [0, 1] | .[t($n-1)] + .[t($n-1)] end; \
                 0 | t(16)"
            ),
            "0\n",
        ),
        // A slice.
        (
            format!(
                "def t($n): if $n <= 0 then {ZERO} else [0, 1] | .[t($n-1):t($n-1)] | length \
                 end; 0 | t(16)"
            ),
            "0\n",
        ),
        // A C builtin's argument.
        (
            format!(
                "def t($n): if $n <= 0 then {ONE} else \"1\" | ltrimstr(\"\\(t($n-1))\") + \
                 ltrimstr(\"\\(t($n-1))\") | length + 1 end; 0 | t(16)"
            ),
            "1\n",
        ),
    ]
}

#[test]
fn a_tree_recursion_through_each_node_answers_at_depth_16_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (program, want) in tree_rows() {
        let (out, err, code, decisions) = run(&program, None, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert!(
            decisions.lines().any(|line| line == "taken"),
            "the machine did not take it ({decisions:?}): {program}"
        );
        let (out, err, code, _) = run(&program, Some("0"), dir.path())?;
        assert!(
            out.is_empty() && code != 0 && err.contains("exceeded maximum recursion depth"),
            "the shipped evaluators answered ({out:?}, {err:?}, {code}): {program}"
        );
    }
    Ok(())
}

/// Two recursive definitions, one answering twice, one raising.
const DEFS: &str = "def k: if . > 0 then . - 1 | k else (1, 2) end; \
                    def e: if . > 0 then . - 1 | e else error(\"boom\") end; ";

/// jq's order of a product of operands, its errors, `empty`, `?`, `first` and `limit` around
/// each kind of node: `(program, stdout, stderr, exit status)`.
const SEMANTICS: &[(&str, &str, &str, i32)] = &[
    // Object entries in order, each key before its value, the earlier the outer loop.
    (
        "{a: (1 | k), b: (2 | k | . + 2)}",
        "{\"a\":1,\"b\":3}\n{\"a\":1,\"b\":4}\n{\"a\":2,\"b\":3}\n{\"a\":2,\"b\":4}\n",
        "",
        0,
    ),
    (
        "{(1 | k | tostring): (1 | k)}",
        "{\"1\":1}\n{\"1\":2}\n{\"2\":1}\n{\"2\":2}\n",
        "",
        0,
    ),
    // A key that is not a string is refused as it is inserted, before the next entry runs.
    (
        "1 | {(.): (1 | k), b: (1 | e)}",
        "",
        "jq: error (at <unknown>): Cannot use number (1) as object key\n",
        5,
    ),
    (
        "{a: (1 | k), b: (1 | e)}",
        "",
        "jq: error (at <unknown>): boom\n",
        5,
    ),
    (
        "[limit(3; {a: (1 | k), b: (1 | k)})]",
        "[{\"a\":1,\"b\":1},{\"a\":1,\"b\":2},{\"a\":2,\"b\":1}]\n",
        "",
        0,
    ),
    // The last slot of an interpolation is the outer loop, and runs first.
    (
        "\"\\(1 | k)-\\(1 | k | . + 2)\"",
        "\"1-3\"\n\"2-3\"\n\"1-4\"\n\"2-4\"\n",
        "",
        0,
    ),
    ("@base64 \"\\(1 | k)\"", "\"MQ==\"\n\"Mg==\"\n", "", 0),
    (
        "\"\\(1 | e)\\(1 | k)\"",
        "",
        "jq: error (at <unknown>): boom\n",
        5,
    ),
    // An index's key is the outer loop, its target the inner.
    (
        "[[1, 2], [3, 4]] | .[1 | k | . - 1][1 | k | . - 1]",
        "1\n3\n2\n4\n",
        "",
        0,
    ),
    // `.[k]?` drops the get's own error, not one its key raises.
    (
        "[10, 20] | [.[1 | e]?]",
        "",
        "jq: error (at <unknown>): boom\n",
        5,
    ),
    ("[10, 20] | [.[1 | k | tostring]?]", "[]\n", "", 0),
    // A slice's start is the outer loop.
    (
        "[10, 20, 30] | .[1 | k:1 | k | . + 1]",
        "[20]\n[20,30]\n[]\n[30]\n",
        "",
        0,
    ),
    (
        "\"abc\" | [ltrimstr(\"\\(1 | k | if . == 1 then \"a\" else \"ab\" end)\")]",
        "[\"bc\",\"c\"]\n",
        "",
        0,
    ),
    ("[1] | [contains([1 | k])]", "[false]\n", "", 0),
    (
        "[first({a: (1 | k)}), first(\"\\(1 | k)\"), first([5, 6] | .[1 | k | . - 1])]",
        "[{\"a\":1},\"1\",5]\n",
        "",
        0,
    ),
    // An effect in an operand fires once per output it makes, where jq's does, and not past a
    // consumer that stops.
    (
        "first({a: ((1 | k) | debug)})",
        "{\"a\":1}\n",
        "[\"DEBUG:\",1]\n",
        0,
    ),
    ("\"\\((1 | k) | stderr)\"", "\"1\"\n\"2\"\n", "12", 0),
    (
        "[5, 6] | .[(1 | k | . - 1) | debug]",
        "5\n6\n",
        "[\"DEBUG:\",0]\n[\"DEBUG:\",1]\n",
        0,
    ),
    (
        "[{a: (1, 2) | debug, b: (3, 4) | stderr}]",
        "[{\"a\":1,\"b\":3},{\"a\":1,\"b\":4},{\"a\":2,\"b\":3},{\"a\":2,\"b\":4}]\n",
        "[\"DEBUG:\",1]\n34[\"DEBUG:\",2]\n34",
        0,
    ),
    (
        "first({a: (1, (\"bye\\n\" | halt_error(1)))})",
        "{\"a\":1}\n",
        "",
        0,
    ),
    (
        "{a: (1 | k)}?, ({b: (1 | e)}?), \"z\"",
        "{\"a\":1}\n{\"a\":2}\n\"z\"\n",
        "",
        0,
    ),
];

#[test]
fn calls_inside_these_nodes_answer_in_jqs_order_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (body, out, err, code) in SEMANTICS {
        let program = format!("{DEFS}{body}");
        let got = run(&program, None, dir.path())?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*out, *err, *code),
            "{body}"
        );
        assert!(
            got.3.lines().any(|line| line == "taken"),
            "the machine did not take it ({:?}): {body}",
            got.3
        );
    }
    Ok(())
}

/// The programs whose shipped refusals `jq_cli_tests.rs` pins with `SUCCINCTLY_CALL_MACHINE=0`
/// (#2135's wide object and wide interpolation, #3471's computed slice): the machine takes them
/// by default and answers as jq 1.7.1 does.
#[test]
fn the_pinned_refusals_answer_as_jq_by_default_2135_3471_7977() -> Result<()> {
    let entries = (0..200)
        .map(|i| format!(r#""k{i}":1"#))
        .collect::<Vec<_>>()
        .join(",");
    let slots = "\\(1)".repeat(200);
    let rows = [
        (
            format!(
                r#"def deep(m): if m == 0 then . else (({{{entries},"r":deep(m-1)}}) | .r) end; null | deep(1500)"#
            ),
            "null\n",
        ),
        (
            format!(
                r#"def deep(m): if m == 0 then "done" else "\(deep(m-1)){slots}" end; deep(1500) | length"#
            ),
            "300004\n",
        ),
        (
            "def r($n): if $n == 0 then 0 else (.[(r($n-1)):] | length) end; \
             [10, 20, 30] | [first(r(100000)), 9]"
                .to_string(),
            "[0,9]\n",
        ),
    ];
    let dir = tempfile::tempdir()?;
    for (program, want) in rows {
        let (out, err, code, decisions) = run(&program, None, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert!(
            decisions.lines().any(|line| line == "taken"),
            "the machine did not take it ({decisions:?}): {program}"
        );
    }
    Ok(())
}
