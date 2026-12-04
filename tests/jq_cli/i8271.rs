//! #8271: jq's label stops on any error equal to its own value, `{"__jq":N}`, `N` read from one
//! counter that every label jq enters advances (its own, and those of `first`, `limit`, `isempty`,
//! `_modify` and the rest of `builtin.jq`). Since #7719/#7880 a program that spells `__jq`, or
//! whose argument or environment does, ran where labels are numbered as jq numbers them; one that
//! raised such an object read from its input, or built from pieces that never spell `__jq`, did
//! not, and raised the object (exit 5) where jq treats it as a `break`. A program that raises with
//! `error` a value it computes or reads, and enters a label, now runs there too.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64): the program over
//! one document on stdin, over the same document twice (the second document's labels count on
//! from the first's, so a sentinel that stopped a label of the first raises in the second), and
//! through `-n` with `input`. Each row runs as written and with a recursive `def` in scope, which
//! hands the program to the call machine; jq answers both the same.

use anyhow::Result;

use crate::run_jq_full;

/// A recursive `def` the program never calls: its presence is what hands the program to the
/// call machine.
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
        input: r#"{"a":1,"b":2,"e":{"__jq":3}}"#,
        program: r#".e as $e | map_values(.) | [first(error($e))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":3}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"{"a":1,"b":2,"k":"__"}"#,
        program: r#".k as $k | map_values(.) | [first(error({($k + "jq"): 3}))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":3}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"{"a":1,"b":2}"#,
        program: r#"map_values(.) | [first(error({"x":2} | with_entries(.key = "__" + "jq")))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":2}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0}}"#,
        program: r#"[label $f | 1, error(.e), 2]"#,
        one: ("[1]\n", "", 0),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[1]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":1}}"#,
        program: r#"[label $f | 1, error(.e), 2]"#,
        one: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":1}\n", 5),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":1}\n", 0),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":1}\n", 5),
    },
    Row {
        input: r#"{"e":{"__jq":0.0}}"#,
        program: r#"[label $f | 1, error(.e), 2]"#,
        one: ("[1]\n", "", 0),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0.0}\n", 5),
        n_input: ("[1]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0,"x":1}}"#,
        program: r#"[label $f | 1, error(.e), 2]"#,
        one: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0,\"x\":1}\n", 5),
        two: ("", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0,\"x\":1}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0,\"x\":1}\n", 5),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0,\"x\":1}\n", 5),
    },
    Row {
        input: r#"{"e":{"__jq":0}}"#,
        program: r#"[limit(3; 1, error(.e), 2)]"#,
        one: ("[1]\n", "", 0),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[1]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0}}"#,
        program: r#"[.e | isempty(error)]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":1}}"#,
        program: r#"[label $f | label $g | 1, error(.e), 2]"#,
        one: ("[1]\n", "", 0),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":1}\n", 5),
        n_input: ("[1]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0}}"#,
        program: r#"try error(.e) catch ."#,
        one: ("{\"__jq\":0}\n", "", 0),
        two: ("{\"__jq\":0}\n{\"__jq\":0}\n", "", 0),
        n_input: ("{\"__jq\":0}\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0}}"#,
        program: r#"error(.e)"#,
        one: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n", 5),
        two: ("", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n", 5),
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
fn a_label_value_read_or_built_at_run_time_is_a_break_8271() -> Result<()> {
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
