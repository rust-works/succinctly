//! #8371: jq runs `|=` through `_modify`, whose `label $out` wraps both branches of the per-path
//! step (`reduce path(paths) as $p ([., []]; . as $dot | null | label $out | ($dot[0] |
//! getpath($p)) as $v | ((... update ...), (... delete ...))) | . as $dot | $dot[0] |
//! delpaths($dot[1])`). An update that raises an error equal to that label's value (`{"__jq":N}`,
//! jq equality so `0`, `0.0`, and `-0.0` all match) is caught by `_modify`'s `label $out`: the
//! `reduce` step yields nothing, resetting the fold state `[doc, deletions]` to `null`, so a later
//! step sees `null` and the closing `delpaths` raises `Paths must be specified as an array` unless
//! a later step deletes a path and turns the deletions slot back into an array.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64): over one document
//! on stdin, over the same document twice (labels count on across documents), and through `-n`
//! with `input`. Each row runs as written and with a recursive `def` in scope (which hands the
//! program to the call machine), plus key rows on `run_jq_shipped` (call machine off) and
//! `--argjson`.

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// A recursive `def` the program never calls: its presence hands the program to the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(stdout, stderr, exit)`.
type Answer = (&'static str, &'static str, i32);

struct Row {
    input: &'static str,
    program: &'static str,
    /// Over `input` once on stdin.
    one: Answer,
    /// Over `input` twice on stdin.
    two: Answer,
    /// `-n` with `input | program`.
    n_input: Answer,
}

const ROWS: &[Row] = &[
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#".a |= error({"__jq":0})"#,
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2,"e":{"__jq":0}}"#,
        program: r".e as $e | .a |= error($e)",
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2,"e":{"__jq":0.0}}"#,
        program: r".e as $e | .a |= error($e)",
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0.0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2,"e":{"__jq":-0.0}}"#,
        program: r".e as $e | .a |= error($e)",
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":-0.0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":{"__jq":0}}"#,
        program: r".a |= error(.)",
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#".a |= error({("__" + "jq"): 0})"#,
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"(.a, .b) |= error({"__jq":0})"#,
        one: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#".a |= error({"__jq":1})"#,
        one: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":1}\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":1}\njq: error (at <stdin>:1): Paths must be specified as an array\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":1}\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#".a |= error({"__jq":0,"x":1})"#,
        one: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0,\"x\":1}\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":0,\"x\":1}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0,\"x\":1}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0,\"x\":1}\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"try (.a |= error({"__jq":0})) catch ."#,
        one: ("\"Paths must be specified as an array\"\n", "", 0),
        two: (
            "\"Paths must be specified as an array\"\n{\"__jq\":0}\n",
            "",
            0,
        ),
        n_input: ("\"Paths must be specified as an array\"\n", "", 0),
    },
    Row {
        input: r#"{"a":{"__jq":0}}"#,
        program: r"try (.a |= error(.)) catch .",
        one: ("\"Paths must be specified as an array\"\n", "", 0),
        two: (
            "\"Paths must be specified as an array\"\n{\"__jq\":0}\n",
            "",
            0,
        ),
        n_input: ("\"Paths must be specified as an array\"\n", "", 0),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"label $x | .a |= error({"__jq":0})"#,
        one: ("", "", 0),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: ("", "", 0),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"label $x | .a |= error({"__jq":1})"#,
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":1}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"label $x | try (.a |= error({"__jq":1})) catch ."#,
        one: ("\"Paths must be specified as an array\"\n", "", 0),
        two: (
            "\"Paths must be specified as an array\"\n{\"__jq\":1}\n",
            "",
            0,
        ),
        n_input: ("\"Paths must be specified as an array\"\n", "", 0),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"label $x | try (.a |= error({"__jq":0})) catch ."#,
        one: ("{\"__jq\":0}\n", "", 0),
        two: ("{\"__jq\":0}\n{\"__jq\":0}\n", "", 0),
        n_input: ("{\"__jq\":0}\n", "", 0),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"(.a, .b) |= if . == 2 then error({"__jq":0}) else . + 1 end"#,
        one: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"(.a, .b) |= if . == 2 then error({"__jq":1}) else . + 1 end"#,
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":1}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"(.a, .b) |= if . == 1 then error({"__jq":0}) else . + 1 end"#,
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"(.a, .b) |= if . == 1 then error({"__jq":0}) else empty end"#,
        one: ("null\n", "", 0),
        two: (
            "null\n",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: ("null\n", "", 0),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"(.a, .b) |= if . == 1 then error({"__jq":0}) else error({"seen": .}) end"#,
        one: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"seen\":null}\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): {\"seen\":null}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"seen\":null}\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2,"c":3}"#,
        program: r#"(.a, .b, .c) |= (label $k | (try break $k catch .).__jq as $n | if $n == 1 then error({"__jq":0}) elif $n == 3 then empty else 42 end)"#,
        one: ("{\"c\":42}\n", "", 0),
        two: ("{\"c\":42}\n{\"a\":42,\"b\":42,\"c\":42}\n", "", 0),
        n_input: ("{\"c\":42}\n", "", 0),
    },
    Row {
        input: r"[1,2,3,4]",
        program: r#"(.[0], .[1], .[2], .[3]) |= (label $k | (try break $k catch .).__jq as $n | if $n == 1 then empty elif $n == 3 then error({"__jq":2}) elif $n == 5 then empty else 42 end)"#,
        one: ("[null,null,42]\n", "", 0),
        two: ("[null,null,42]\n[42,42,42,42]\n", "", 0),
        n_input: ("[null,null,42]\n", "", 0),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#".a += error({"__jq":0})"#,
        one: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":null,"b":2}"#,
        program: r#".a //= error({"__jq":0})"#,
        one: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#".a = error({"__jq":0})"#,
        one: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1}"#,
        program: r#"try (.a += 1 | .a |= error({"__jq":1})) catch ."#,
        one: ("\"Paths must be specified as an array\"\n", "", 0),
        two: (
            "\"Paths must be specified as an array\"\n{\"__jq\":1}\n",
            "",
            0,
        ),
        n_input: ("\"Paths must be specified as an array\"\n", "", 0),
    },
    Row {
        input: r#"{"a":null}"#,
        program: r#"try (.a //= 1 | .a |= error({"__jq":1})) catch ."#,
        one: ("\"Paths must be specified as an array\"\n", "", 0),
        two: (
            "\"Paths must be specified as an array\"\n{\"__jq\":1}\n",
            "",
            0,
        ),
        n_input: ("\"Paths must be specified as an array\"\n", "", 0),
    },
    Row {
        input: r#"{"a":1}"#,
        program: r#"try (.a = 2 | .a |= error({"__jq":0})) catch ."#,
        one: ("\"Paths must be specified as an array\"\n", "", 0),
        two: (
            "\"Paths must be specified as an array\"\n{\"__jq\":0}\n",
            "",
            0,
        ),
        n_input: ("\"Paths must be specified as an array\"\n", "", 0),
    },
    Row {
        input: r#"{"a":{"__jq":0}}"#,
        program: r"map_values(error(.))",
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":{"__jq":0},"b":{"__jq":1}}"#,
        program: r"map_values(error(.))",
        one: ("", "jq: error (at <stdin>:0) (not a string): null\n", 5),
        two: (
            "",
            "jq: error (at <stdin>:1) (not a string): null\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): null\n", 5),
    },
    Row {
        input: r#"{"a":{"__jq":0}}"#,
        program: r#"walk(if type == "object" and has("__jq") then error(.) else . end)"#,
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":{"b":1}}"#,
        program: r#".a |= (.b |= error({"__jq":0}))"#,
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":{"b":1}}"#,
        program: r#".a |= (.b |= error({"__jq":1}))"#,
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":1}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#".a |= (label $in | error({"__jq":0}))"#,
        one: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
        two: (
            "",
            "jq: error (at <stdin>:1): Paths must be specified as an array\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n",
            5,
        ),
        n_input: (
            "",
            "jq: error (at <stdin>:0): Paths must be specified as an array\n",
            5,
        ),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#".a |= (label $in | error({"__jq":1}))"#,
        one: ("{\"b\":2}\n", "", 0),
        two: (
            "{\"b\":2}\n",
            "jq: error (at <stdin>:1) (not a string): {\"__jq\":1}\n",
            5,
        ),
        n_input: ("{\"b\":2}\n", "", 0),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#".a |= (10, error({"__jq":0}))"#,
        one: ("{\"a\":10,\"b\":2}\n", "", 0),
        two: ("{\"a\":10,\"b\":2}\n{\"a\":10,\"b\":2}\n", "", 0),
        n_input: ("{\"a\":10,\"b\":2}\n", "", 0),
    },
    Row {
        input: r#"{"a":{"b":1}}"#,
        program: r"try ((.a, .a.b) |= 1) catch (label $x | try break $x catch .)",
        one: ("{\"__jq\":2}\n", "", 0),
        two: ("{\"__jq\":2}\n{\"__jq\":5}\n", "", 0),
        n_input: ("{\"__jq\":2}\n", "", 0),
    },
];

fn check(args: &[&str], input: &str, answer: Answer) -> Result<()> {
    let (out, err, code) = run_jq_full(args, Some(input))?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        answer,
        "{args:?} over {input:?}"
    );
    Ok(())
}

#[test]
fn update_raising_own_modify_label_stops_as_jq_8371() -> Result<()> {
    for row in ROWS {
        let twice = format!("{}\n{}", row.input, row.input);
        for program in [row.program.to_string(), format!("{DEF}{}", row.program)] {
            check(&["-c", &program], row.input, row.one)?;
            check(&["-c", &program], &twice, row.two)?;
            check(
                &["-nc", &format!("input | {program}")],
                row.input,
                row.n_input,
            )?;
        }
    }
    Ok(())
}

/// Sentinel supplied via `--argjson` (both leaf and non-leaf `|=`, with and without a recursive
/// `def`).
#[test]
fn update_raising_argjson_label_value_8371() -> Result<()> {
    let input = r#"{"a":1,"b":2}"#;
    let want: Answer = (
        "",
        "jq: error (at <stdin>:0): Paths must be specified as an array\n",
        5,
    );
    for base in [r".a |= error($e)", r"def id: .; .a |= (id | error($e))"] {
        for program in [base.to_string(), format!("{DEF}{base}")] {
            check(
                &["-c", "--argjson", "e", r#"{"__jq":0}"#, &program],
                input,
                want,
            )?;
        }
    }
    Ok(())
}

/// Key rows with the call machine off (`run_jq_shipped`), verifying the interpreter route directly.
#[test]
fn update_raising_own_modify_label_shipped_8371() -> Result<()> {
    for (input, program, want) in [
        (
            r#"{"a":1,"b":2}"#,
            r#".a |= error({"__jq":0})"#,
            (
                "",
                "jq: error (at <stdin>:0): Paths must be specified as an array\n",
                5,
            ),
        ),
        (
            r#"{"a":1,"b":2,"e":{"__jq":0.0}}"#,
            r".e as $e | .a |= error($e)",
            (
                "",
                "jq: error (at <stdin>:0): Paths must be specified as an array\n",
                5,
            ),
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"try (.a |= error({"__jq":0})) catch ."#,
            ("\"Paths must be specified as an array\"\n", "", 0),
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"(.a, .b) |= if . == 1 then error({"__jq":0}) else empty end"#,
            ("null\n", "", 0),
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"(.a, .b) |= if . == 2 then error({"__jq":1}) else . + 1 end"#,
            (
                "",
                "jq: error (at <stdin>:0): Paths must be specified as an array\n",
                5,
            ),
        ),
        (
            r#"{"a":{"__jq":0}}"#,
            r#"walk(if type == "object" and has("__jq") then error(.) else . end)"#,
            (
                "",
                "jq: error (at <stdin>:0): Paths must be specified as an array\n",
                5,
            ),
        ),
        (
            r#"{"a":{"__jq":0}}"#,
            r"map_values(error(.))",
            (
                "",
                "jq: error (at <stdin>:0): Paths must be specified as an array\n",
                5,
            ),
        ),
        (
            "[1,2,3,4]",
            r#"(.[0], .[1], .[2], .[3]) |= (label $k | (try break $k catch .).__jq as $n | if $n == 1 then empty elif $n == 3 then error({"__jq":2}) elif $n == 5 then empty else 42 end)"#,
            ("[null,null,42]\n", "", 0),
        ),
    ] {
        let (out, err, code) = run_jq_shipped(&["-c", program], Some(input))?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            want,
            "shipped {program} over {input:?}"
        );
    }
    Ok(())
}
