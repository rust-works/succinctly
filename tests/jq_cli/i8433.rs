//! #8433: `path(f)` and `getpath(P)` inside a construction (`[path(.[0][1])]`,
//! `{p: path(f), v: getpath(P)}`) over a computed value had no owned door: the construct door read
//! literals, static paths and slices only, so the construction went through the re-index bridge,
//! which wrote the value out as text. Over a value whose subtrees share storage that is its full
//! size: `reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]]) | [path(.[0][1])]` was killed at a
//! 3 GB cap on `succinctly jq`'s default route, where jq 1.7.1 answers `[[0,1]]` at once. The
//! construct door now reads a `getpath` of a closed path and resolves a `path(f)` over the tree,
//! and an `. as $x | BODY` whose `BODY` never reads `$x` is answered as `BODY`.
//!
//! The rows run on every route [`super::i8310::check`] does, and again behind a path-mode binding
//! (`([1] | .[null:2] = []) as $qq |`). Every expected answer was captured from `/usr/bin/jq` (1.7.1,
//! macOS arm64) with the same program and input.

use std::process::Command;

use anyhow::Result;

use super::i8310::{check, Row};
use crate::{spawn_with_signal_retry, succinctly_bin};

/// A path-mode binding in front, which sends the program down the path-mode route.
const P: &str = "([1] | .[null:2] = []) as $qq | ";

/// Each row through [`check`], then on `succinctly jq` behind [`P`] (`-n` where the row has no
/// input).
fn check_all(rows: &[Row<'_>]) -> Result<()> {
    check(rows)?;
    for &(program, stdin, want_out, want_err, want_code) in rows {
        let form = format!("{P}{program}");
        let (output, code) = spawn_with_signal_retry(
            || {
                let mut command = Command::new(succinctly_bin());
                command.args(["jq", "-c"]);
                if stdin.is_empty() {
                    command.arg("-n");
                }
                command.arg(&form);
                command
            },
            (!stdin.is_empty()).then_some(stdin.as_bytes()),
        )?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.as_str(),
                String::from_utf8(output.stderr)?.as_str(),
                code
            ),
            (want_out, want_err, want_code),
            "{form}"
        );
    }
    Ok(())
}

/// The state every row at depth reads: a fold whose step shares its subtrees, so its text doubles
/// every step while its tree grows by two nodes.
const FOLD: &str = "reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]])";

/// The issue's rows and their spellings at N = 30: a path or a `getpath` inside an array or an
/// object, several paths of one `path(f)`, and the same behind `. as $x`.
#[test]
fn a_path_inside_a_construction_answers_at_depth_8433() -> Result<()> {
    let rows = [
        ("[path(.[0][1])]", "[[0,1]]\n"),
        (". as $x | [path(.[0][1])]", "[[0,1]]\n"),
        ("[path(.[0][0][1])]", "[[0,0,1]]\n"),
        ("[path(first(.[]))]", "[[0]]\n"),
        ("[path(.[0][1]?)]", "[[0,1]]\n"),
        (
            "[path(.[1:][0][0])]",
            "[[{\"start\":1,\"end\":null},0,0]]\n",
        ),
        ("[path(.[0][]), 5]", "[[0,0],[0,1],5]\n"),
        ("[getpath([0,1])]", "[1]\n"),
        (
            "{p: path(.[1][0]), v: getpath([0,1])}",
            "{\"p\":[1,0],\"v\":1}\n",
        ),
        (". as $x | length", "2\n"),
    ]
    .map(|(tail, want)| (format!("{FOLD} | {tail}"), want));
    let rows: Vec<Row<'_>> = rows
        .iter()
        .map(|(program, want)| (program.as_str(), "", *want, "", 0))
        .collect();
    check_all(&rows)
}

/// A path or a `getpath` inside a construction answers as jq's over an owned input (a literal, and
/// a fold's state) and over standard input: every path of a generator, none, a refusal and its `?`
/// and `try`, a slice's path, `..`, an effect that runs once, and a bound variable, which the door
/// leaves to the evaluator.
#[test]
fn a_path_inside_a_construction_reads_as_jq_8433() -> Result<()> {
    const ROWS: &[(&str, &str, &str, &str, i32)] = &[
        (
            r#"{"a":[1,2]}"#,
            "[path(.a[])]",
            "[[\"a\",0],[\"a\",1]]\n",
            "",
            0,
        ),
        ("null", "[path(empty)]", "[]\n", "", 0),
        (r#"{"a":1}"#, "{p: path(.a)}", "{\"p\":[\"a\"]}\n", "", 0),
        (
            r#"{"a":1}"#,
            "[{p: path(.a, .b)}]",
            "[{\"p\":[\"a\"]},{\"p\":[\"b\"]}]\n",
            "",
            0,
        ),
        ("[1,2]", "[path(.[] | select(. > 1))]", "[[1]]\n", "", 0),
        (
            "null",
            "[path(1)]",
            "",
            "jq: error (at <unknown>): Invalid path expression with result 1\n",
            5,
        ),
        (
            "[1]",
            "try [path(.[0] | . + 1)] catch .",
            "\"Invalid path expression with result 2\"\n",
            "",
            0,
        ),
        ("1", "[path(.a?)]", "[]\n", "", 0),
        (
            "1",
            "[path(.a)]",
            "",
            "jq: error (at <unknown>): Cannot index number with string \"a\"\n",
            5,
        ),
        ("1", "[path(.a)?]", "[]\n", "", 0),
        (
            r#"{"a":{"b":1}}"#,
            r#"[getpath(["a","b"]), getpath(["x","y"])]"#,
            "[1,null]\n",
            "",
            0,
        ),
        ("[1,[2]]", "[getpath([1,0])]", "[2]\n", "", 0),
        (
            r#"{"a":1}"#,
            r#"try [getpath(["a","b"])] catch ."#,
            "\"Cannot index number with string \\\"b\\\"\"\n",
            "",
            0,
        ),
        ("null", ". as $x | [path($x)]", "[[]]\n", "", 0),
        (
            "[1,2]",
            "[path(.[1:])]",
            "[[{\"start\":1,\"end\":null}]]\n",
            "",
            0,
        ),
        (
            r#"{"a":[1]}"#,
            "[path(..)]",
            "[[],[\"a\"],[\"a\",0]]\n",
            "",
            0,
        ),
        (
            r#"{"a":1}"#,
            "[path(.a), path(.b)]",
            "[[\"a\"],[\"b\"]]\n",
            "",
            0,
        ),
        (
            "[1]",
            "[path(.[0] | debug)]",
            "[[0]]\n",
            "[\"DEBUG:\",1]\n",
            0,
        ),
        (
            r#"{"a":1}"#,
            r#"[path(getpath(["a"]))]"#,
            "[[\"a\"]]\n",
            "",
            0,
        ),
        ("[1,2]", "[path(limit(1; .[]))]", "[[0]]\n", "", 0),
        (r#"{"b":1}"#, "[path(.a // .b)]", "[[\"b\"]]\n", "", 0),
        ("null", "try [path(error(\"x\"))] catch .", "\"x\"\n", "", 0),
        (
            r#"{"a":[1,2]}"#,
            "{a: path(.a[0]), b: [path(.a[])]}",
            "{\"a\":[\"a\",0],\"b\":[[\"a\",0],[\"a\",1]]}\n",
            "",
            0,
        ),
        ("[1,2]", "[path(.[0]), path(.[5])]", "[[0],[5]]\n", "", 0),
        (
            r#"{"a":1}"#,
            "[path(.a | . as $v | .)]",
            "[[\"a\"]]\n",
            "",
            0,
        ),
        ("[nan]", "[path(.[0])]", "[[0]]\n", "", 0),
    ];
    check_over_inputs(ROWS)
}

/// Each `(input, program, stdout, stderr, exit)` row through [`check_all`] over an owned literal
/// (`INPUT | PROGRAM`), over a fold's owned state, and over standard input.
fn check_over_inputs(rows: &[(&str, &str, &str, &str, i32)]) -> Result<()> {
    let mut programs = Vec::new();
    for &(input, program, out, err, code) in rows {
        // An owned literal, a fold's owned state, and the document itself.
        programs.push((
            format!("{input} | {program}"),
            String::new(),
            out,
            err,
            code,
        ));
        programs.push((
            format!("reduce range(2) as $_ ({input}; .) | {program}"),
            String::new(),
            out,
            err,
            code,
        ));
        // Over standard input an error names `<stdin>:1` where `-n` names `<unknown>`, and the
        // shipped evaluators' child reads strict JSON, which refuses `nan`.
        if input != "[nan]" && !err.starts_with("jq: error") {
            programs.push((program.to_string(), input.to_string(), out, err, code));
        }
    }
    let rows: Vec<Row<'_>> = programs
        .iter()
        .map(|(program, stdin, out, err, code)| {
            (program.as_str(), stdin.as_str(), *out, *err, *code)
        })
        .collect();
    check_all(&rows)
}

/// #8433: `. as $x | BODY` is answered as `BODY` only where `BODY` never reads `$x`. A read inside a
/// nested `def`, a closure argument, a string interpolation, a computed key or a `?//` alternative
/// counts, and so does the name shadowed inside the body (the check is not scope-aware, so it
/// declines there); `$__loc__` and `$ENV` are not `$x`. A destructuring bind is no plain `$name`
/// and keeps its refusal on an input of the wrong kind.
#[test]
fn an_unread_bind_is_answered_as_its_body_8433() -> Result<()> {
    check_over_inputs(&[
        (
            r#"{"a":1}"#,
            ". as $x | def f: $x; [f]",
            "[{\"a\":1}]\n",
            "",
            0,
        ),
        (
            r#"{"a":1}"#,
            ". as $x | def g(h): h; [g($x)]",
            "[{\"a\":1}]\n",
            "",
            0,
        ),
        (
            r#"{"a":1}"#,
            r#". as $x | ["v\($x.a)"]"#,
            "[\"v1\"]\n",
            "",
            0,
        ),
        (
            r#"{"a":1}"#,
            ". as $x | {($x|tojson): 1}",
            "{\"{\\\"a\\\":1}\":1}\n",
            "",
            0,
        ),
        (
            r#"{"a":1}"#,
            ". as $x | [(.a as [$p] ?// $p | $x.a)]",
            "[1]\n",
            "",
            0,
        ),
        (
            r#"{"a":1}"#,
            ". as $x | [$__loc__]",
            "[{\"file\":\"<top-level>\",\"line\":1}]\n",
            "",
            0,
        ),
        (
            r#"{"a":1}"#,
            ". as $x | [$ENV | type]",
            "[\"object\"]\n",
            "",
            0,
        ),
        (r#"{"a":1}"#, ". as $x | (1 as $x | [$x])", "[1]\n", "", 0),
        (r#"{"a":1}"#, ". as $x | [.a, length]", "[1,1]\n", "", 0),
        (
            r#"{"a":1}"#,
            ". as $x | {k: keys}",
            "{\"k\":[\"a\"]}\n",
            "",
            0,
        ),
        (
            r#"{"a":1}"#,
            ". as [$x] | 1",
            "",
            "jq: error (at <unknown>): Cannot index object with number\n",
            5,
        ),
        (r#"{"a":1}"#, ". as {a:$x} | [$x]", "[1]\n", "", 0),
        (
            "[1,2]",
            ". as {a:$x} | 1",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        ("[1,2]", ". as [$x] | [$x]", "[1]\n", "", 0),
    ])
}

/// #8433: `$__prog_args` is no variable jq 1.7.1 defines, so behind an unread bind it is still a
/// compile error (exit 3), never answered as a body that reads nothing. On the plain route only:
/// the error echoes the program, so the routes [`check`] adds a `def` to would change its text.
#[test]
fn an_undefined_special_variable_behind_a_bind_is_a_compile_error_8433() -> Result<()> {
    let rows: &[Row<'_>] = &[
        (
            ". as $x | [$__prog_args]",
            "{\"a\":1}",
            "",
            "jq: error: $__prog_args is not defined at <top-level>, line 1:\n. as $x | [$__prog_args]           \njq: 1 compile error\n",
            3,
        ),
        (
            "{\"a\":1} | . as $x | [$__prog_args]",
            "",
            "",
            "jq: error: $__prog_args is not defined at <top-level>, line 1:\n{\"a\":1} | . as $x | [$__prog_args]                     \njq: 1 compile error\n",
            3,
        ),
    ];
    for &(program, stdin, want_out, want_err, want_code) in rows {
        let (output, code) = spawn_with_signal_retry(
            || {
                let mut command = Command::new(succinctly_bin());
                command.args(["jq", "-c"]);
                if stdin.is_empty() {
                    command.arg("-n");
                }
                command.arg(program);
                command
            },
            (!stdin.is_empty()).then_some(stdin.as_bytes()),
        )?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.as_str(),
                String::from_utf8(output.stderr)?.as_str(),
                code
            ),
            (want_out, want_err, want_code),
            "{program}"
        );
    }
    Ok(())
}

/// A one-operand array the construct door builds is held at its size (#8433's review). The door
/// built it from `Vec::new()` and one push, a 4-slot buffer the array keeps for its life, so a
/// million `[.[0]]` over computed one-element arrays peaked above a million two-element `[., .]`.
/// Built at its size it peaks below them, 26-27 MB under, where the regressed arm peaked 46-94 MB
/// above (debug builds): on Linux 152 MB against 178 MB (regressed 224 MB), and 153 MB against
/// 180 MB under `cargo llvm-cov` (regressed 226 MB); on macOS 143 MB against 170 MB (regressed
/// 266 MB).
///
/// The first version of this pin compared `[.a]` and `[.a, .a]` over `{"a": .}` records, and failed
/// in CI's x86_64 coverage shard at 240 MB against 239 MB. On glibc the million records set that
/// peak (`{"a": .} | 1` alone peaks at 228 MB in a debug build) and the arrays fit under it, so the
/// fixed arm (228 MB), the regressed arm (233 MB) and `[.a, .a]` (232 MB) all sat on one plateau.
/// `[.]` builds no record, and the door does not build `[.]` itself (147 MB on both arms), so the
/// pin reads `[.[0]]` of it. The capacity itself is pinned exactly by the unit test
/// `construct_door_builds_each_array_at_its_size_8433` in `src/jq/eval.rs`.
#[cfg(unix)]
#[test]
fn a_one_operand_array_is_built_at_its_size_8433() -> Result<()> {
    let peak = |program: &str| -> Result<u64> {
        let (stderr, code, peak) = super::i8381::run_peak(program, 8 << 30)?;
        assert_eq!((code, stderr.as_str()), (0, ""), "{program}");
        Ok(peak)
    };
    let one = peak("[range(1000000) | [.] | [.[0]]] | length")?;
    let two = peak("[range(1000000) | [., .]] | length")?;
    assert!(
        one < two,
        "a million [.[0]] peaked at {} MB, [., .] at {} MB: a one-element array holds spare slots",
        one >> 20,
        two >> 20
    );
    Ok(())
}
