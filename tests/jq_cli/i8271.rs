//! #8271: jq's label stops on any error equal to its own value, `{"__jq":N}`, `N` read from one
//! counter that every label jq enters advances (its own, and those of `first`, `limit`, `isempty`,
//! `_modify` and the rest of `builtin.jq`). Since #7719/#7880 a program that spells `__jq`, or
//! whose argument or environment does, ran where labels are numbered as jq numbers them; one that
//! raised such an object read from its input, or built from pieces that never spell `__jq`, did
//! not, and raised the object (exit 5) where jq treats it as a `break`. A program that raises with
//! `error` a value it computes or reads and that may be an object, where a label may stop it (in a
//! label's body, a label-entering builtin's argument, a `def`'s body or a call's argument), now
//! runs there too.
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
        program: r".e as $e | map_values(.) | [first(error($e))]",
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
        program: r"[label $f | 1, error(.e), 2]",
        one: ("[1]\n", "", 0),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[1]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":1}}"#,
        program: r"[label $f | 1, error(.e), 2]",
        one: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":1}\n", 5),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":1}\n", 0),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":1}\n", 5),
    },
    Row {
        input: r#"{"e":{"__jq":0.0}}"#,
        program: r"[label $f | 1, error(.e), 2]",
        one: ("[1]\n", "", 0),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0.0}\n", 5),
        n_input: ("[1]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0,"x":1}}"#,
        program: r"[label $f | 1, error(.e), 2]",
        one: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0,\"x\":1}\n", 5),
        two: ("", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0,\"x\":1}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0,\"x\":1}\n", 5),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0,\"x\":1}\n", 5),
    },
    Row {
        input: r#"{"e":{"__jq":0}}"#,
        program: r"[limit(3; 1, error(.e), 2)]",
        one: ("[1]\n", "", 0),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[1]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0}}"#,
        program: r"[.e | isempty(error)]",
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":1}}"#,
        program: r"[label $f | label $g | 1, error(.e), 2]",
        one: ("[1]\n", "", 0),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":1}\n", 5),
        n_input: ("[1]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0}}"#,
        program: r"try error(.e) catch .",
        one: ("{\"__jq\":0}\n", "", 0),
        two: ("{\"__jq\":0}\n{\"__jq\":0}\n", "", 0),
        n_input: ("{\"__jq\":0}\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0}}"#,
        program: r"error(.e)",
        one: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n", 5),
        two: ("", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n", 5),
    },
    Row {
        input: r#"{"e":{"__jq":0},"xs":[1,2]}"#,
        program: r".e as $e | [all(.xs[]; error($e))]",
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0},"xs":[1,2]}"#,
        program: r".e as $e | [any(error($e))]",
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":0},"xs":[1,2]}"#,
        program: r".e as $e | [IN(.xs[]; error($e))]",
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"{"e":{"__jq":1},"xs":[1,2]}"#,
        program: r".e as $e | [IN(.xs[]; error($e))]",
        one: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":1}\n", 5),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":1}\n", 0),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":1}\n", 5),
    },
    Row {
        input: r#"{"e":{"__jq":0},"a":1}"#,
        program: r".e as $e | with_entries(error($e))",
        one: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n", 5),
        two: ("", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n", 5),
    },
    Row {
        input: r#"{"e":{"__jq":0},"s":"aa"}"#,
        program: r#".e as $e | [.s | gsub("a"; error($e))]"#,
        one: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n", 5),
        two: ("", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\njq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("", "jq: error (at <stdin>:0) (not a string): {\"__jq\":0}\n", 5),
    },
    Row {
        input: r#"{"__jq":0}"#,
        program: r"[label $f | 1, error(.), 2]",
        one: ("[1]\n", "", 0),
        two: ("[1]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[1]\n", "", 0),
    },
    // A helper that raises a computed value, called inside a label (directly or as a closure).
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r"def die: error(.); [first(.[] | die)]",
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r"def assert(c; $m): if c then . else error($m) end; [first(.[] | assert(false; .))]",
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r"def g(h): [first(h)]; def f: error(.); g(.[] | f)",
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    // A parameter's name bound again in the body (`as`, `reduce`/`foreach`, a destructuring
    // alternative, a nested `def`): the raised value is not the parameter the call passes.
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"def f($m): . as $m | error($m); [first(.[] | f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"def f(m): . as $m | error($m); [first(.[] | f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"def f($m): reduce . as $m (0; error($m)); [first(.[] | f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"def f($m): foreach . as $m (0; .; error($m)); [first(.[] | f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"def f($m): . as [$m] ?// $m | error($m); [first(.[] | f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"def f($m): . as {a: $m} ?// $m | error($m); [first(.[] | f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"def f(m): def m: .; error(m); [first(.[] | f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"def f($m): [.[] as $m | error($m)]; [first(f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    // A `$m` under a bare parameter `m` is not the parameter: a bare parameter binds no `$m`, so
    // the `$m` raised comes from outside the def.
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#".[0] as $m | def f(m): error($m); [first(.[] | f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[[{"__jq":0}]]"#,
        program: r#".[] as [$m] | def f(m): error($m); [first(f("x"))]"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"def outer($m): def f(m): error($m); [first(f("x"))]; outer(.[0])"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
    },
    Row {
        input: r#"[{"__jq":0}]"#,
        program: r#"reduce .[] as $m (null; def f(m): error($m); [first(f("x"))])"#,
        one: ("[]\n", "", 0),
        two: ("[]\n", "jq: error (at <stdin>:1) (not a string): {\"__jq\":0}\n", 5),
        n_input: ("[]\n", "", 0),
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

/// A sentinel built from pieces with no input (`-n`): moved here from `i7719.rs`'s recorded
/// divergences, where it raised the object (exit 5).
#[test]
fn a_label_value_built_under_null_input_is_a_break_8271() -> Result<()> {
    for program in [
        r#"[label $f | {("__" + "jq"): 0} | error, 1]"#.to_string(),
        format!(r#"{DEF}[label $f | {{("__" + "jq"): 0}} | error, 1]"#),
    ] {
        check(&["-nc", &program], "", ("[]\n", "", 0))?;
    }
    Ok(())
}

/// A program that reads a succinctly extension (`line`), has a recursive `def` and raises a
/// sentinel read from its input into a label stays on the call machine, which numbers labels as
/// jq does: the extension gate reads only a spelled sentinel. jq has no `line`; the answers are
/// the label's, as in jq, and the base's before #8271.
#[test]
fn an_extension_program_with_a_def_keeps_the_call_machine_8271() -> Result<()> {
    let input = r#"{"e":{"__jq":0},"x":[1,2]}"#;
    check(
        &["-c", &format!("{DEF}[.x[] | line], [first(error(.e))]")],
        input,
        ("[1,1]\n[]\n", "", 0),
    )?;
    check(
        &[
            "-c",
            &format!("{DEF}(.e | line) as $l | [label $f | 1, error(.e), 2]"),
        ],
        input,
        ("[1]\n", "", 0),
    )?;
    Ok(())
}
