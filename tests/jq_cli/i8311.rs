//! #8311: the call machine (#7977, ADR-0032) declined every program that reached `sort_by`,
//! `group_by`, `unique`, `unique_by`, `max_by`, `min_by`, `indices`, `index` or `rindex`: jq defines
//! them over C helpers (`_sort_by_impl`, `_group_by_impl`, `_min_by_impl`, `_max_by_impl`,
//! `_strindices`) that the machine's compiler had no instruction for, so such a program ran on the
//! shipped route even with a recursive `def`. The machine now runs each as a native leaf when its
//! closure holds nothing only the machine runs (`sort_by` and `group_by` as a leaf for their keys
//! and the helper), and otherwise computes the closure's keys itself (`map([f])`, in element order)
//! and runs the helper as one instruction (`Insn::Hook`).
//!
//! Each row runs with the switch unset (taken by the machine, per the decision log), again with
//! every document read through its index (`SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES=0`, for a
//! row with an input), and with the switch `0`. Every expected answer was captured from
//! `/usr/bin/jq` (1.7.1, macOS arm64) with the same program and input (`-n` where the row has
//! none).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const NODES: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";

/// How a run is switched: the machine (the switch unset), the machine reading every document
/// through its index however small (`NODES=0`, as a document of 4,096 nodes or more is read), or
/// the shipped route (`0`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Arm {
    Machine,
    Nodes,
    Off,
}

/// `(stdout, stderr, exit, routes)` of `succinctly jq -c <program>` in `dir`, with `-n` when
/// `stdin` is empty, switched as `arm` says. `routes` holds the decision log's routing lines.
fn run(program: &str, stdin: &str, arm: Arm, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command.args(["jq", "-c"]);
            if stdin.is_empty() {
                command.arg("-n");
            }
            command.arg(program).current_dir(dir).env(LOG, &log);
            command.env_remove(SWITCH).env_remove(NODES);
            match arm {
                Arm::Machine => {}
                Arm::Nodes => {
                    command.env(NODES, "0");
                }
                Arm::Off => {
                    command.env(SWITCH, "0");
                }
            }
            command
        },
        (!stdin.is_empty()).then_some(stdin.as_bytes()),
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "compiled")
            .map(|line| format!("{line}\n"))
            .collect(),
    ))
}

/// One row: the program, standard input (empty: `-n`), and jq's stdout, stderr and exit status.
type Row<'a> = (&'a str, &'a str, &'a str, &'a str, i32);

/// Check each row on the machine (it must be taken), on the machine over a document read through
/// its index (a row with an input), and with the switch `0`, each against jq.
fn check(rows: &[Row<'_>]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    for &(program, stdin, want_out, want_err, want_code) in rows {
        let want = (want_out, want_err, want_code);
        for arm in [Arm::Machine, Arm::Nodes, Arm::Off] {
            if arm == Arm::Nodes && stdin.is_empty() {
                continue;
            }
            let (out, err, code, routes) = run(program, stdin, arm, dir.path())?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                want,
                "{arm:?}: {program}"
            );
            if arm != Arm::Off {
                assert_eq!(routes, "taken\n", "{arm:?}: {program}");
            }
        }
    }
    Ok(())
}

/// `sort_by`: call-free closures (native leaves) and closures that call a `def` (the machine computes
/// `map([f])` and runs `_sort_by_impl` as `Insn::Hook`), several and no keys per element, mixed
/// types, ties kept in input order, and the errors of an input that is not an array.
#[test]
fn sort_by_answers_as_jq_on_the_machine_8311() -> Result<()> {
    check(&[
        (
            "def r: if false then r else . end; [3,1,2] | sort_by(.)",
            "",
            "[1,2,3]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [3,1,2] | sort_by(r)",
            "",
            "[1,2,3]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(.a)",
            "[{\"a\":2,\"b\":1},{\"a\":1,\"b\":2},{\"a\":2,\"b\":0}]\n",
            "[{\"a\":1,\"b\":2},{\"a\":2,\"b\":1},{\"a\":2,\"b\":0}]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(d(2) | .a)",
            "[{\"a\":2,\"b\":1},{\"a\":1,\"b\":2},{\"a\":2,\"b\":0}]\n",
            "[{\"a\":1,\"b\":2},{\"a\":2,\"b\":1},{\"a\":2,\"b\":0}]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(.a, -.b)",
            "[{\"a\":2,\"b\":1},{\"a\":1,\"b\":2},{\"a\":2,\"b\":0}]\n",
            "[{\"a\":1,\"b\":2},{\"a\":2,\"b\":1},{\"a\":2,\"b\":0}]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(d(1) | .a, -.b)",
            "[{\"a\":2,\"b\":1},{\"a\":1,\"b\":2},{\"a\":2,\"b\":0}]\n",
            "[{\"a\":1,\"b\":2},{\"a\":2,\"b\":1},{\"a\":2,\"b\":0}]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(empty)",
            "[3,1,2]\n",
            "[3,1,2]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(d(1) | empty)",
            "[3,1,2]\n",
            "[3,1,2]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(d(1) | .[]?)",
            "[[1,2],[1],[0,5],3]\n",
            "[3,[0,5],[1],[1,2]]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(d(0))",
            "[1,[1],null,{},\"a\",true,false,-1,\"A\",[0],{\"a\":1}]\n",
            "[null,false,true,-1,1,\"A\",\"a\",[0],[1],{},{\"a\":1}]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(d(0))",
            "[]\n",
            "[]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try sort_by(d(0)) catch .",
            "null\n",
            "\"Cannot iterate over null (null)\"\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try sort_by(d(0)) catch .",
            "{\"a\":1}\n",
            "\"object ({\\\"a\\\":1}) and array ([[1]]) cannot be sorted, as they are not both arrays\"\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try sort_by(d(0)) catch .",
            "\"abc\"\n",
            "\"Cannot iterate over string (\\\"abc\\\")\"\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try sort_by(d(0)) catch .",
            "5\n",
            "\"Cannot iterate over number (5)\"\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(d(0))",
            "[3,1,2]\n",
            "[1,2,3]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [sort_by(d(0))[] | . * 10]",
            "[3,1,2]\n",
            "[10,20,30]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; first(sort_by(d(0), 1)[])",
            "[3,1,2]\n",
            "1\n",
            "",
            0,
        ),
    ])
}

/// `group_by`, its groups in key order and each in input order.
#[test]
fn group_by_answers_as_jq_on_the_machine_8311() -> Result<()> {
    check(&[
        (
            "def r: if false then r else . end; [1,2,1,3,2] | group_by(.)",
            "",
            "[[1,1],[2,2],[3]]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [1,2,1,3,2] | group_by(r % 2)",
            "",
            "[[2,2],[1,1,3]]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; group_by(.a)",
            "[{\"a\":2,\"b\":1},{\"a\":1,\"b\":2},{\"a\":2,\"b\":0}]\n",
            "[[{\"a\":1,\"b\":2}],[{\"a\":2,\"b\":1},{\"a\":2,\"b\":0}]]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; group_by(d(1) | .a) | map(map(.b))",
            "[{\"a\":2,\"b\":1},{\"a\":1,\"b\":2},{\"a\":2,\"b\":0}]\n",
            "[[2],[1,0]]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; group_by(d(1) | empty)",
            "[3,1,2]\n",
            "[[3,1,2]]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; group_by(d(1))",
            "[]\n",
            "[]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try group_by(d(1)) catch .",
            "null\n",
            "\"Cannot iterate over null (null)\"\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try group_by(d(1)) catch .",
            "{\"a\":[1]}\n",
            "\"object ({\\\"a\\\":[1]}) and array ([[[1]]]) cannot be sorted, as they are not both arrays\"\n",
            "",
            0,
        ),
    ])
}

/// `unique` (always a native leaf: jq defines it as `group_by(.) | map(.[0])`) and `unique_by`,
/// whose first element of each group is kept.
#[test]
fn unique_and_unique_by_answer_as_jq_on_the_machine_8311() -> Result<()> {
    check(&[
        (
            "def r: if false then r else . end; [3,1,2,1,3] | unique",
            "",
            "[1,2,3]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [1.0, 1, 1.00, 2] | unique",
            "",
            "[1.0,2]\n",
            "",
            0,
        ),
        (
            r#"def r: if false then r else . end; [{"b":1,"a":2},{"a":2,"b":1},[],null,false] | unique"#,
            "",
            "[null,false,[],{\"b\":1,\"a\":2}]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [] | unique",
            "",
            "[]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; try (null | unique) catch .",
            "",
            "\"Cannot iterate over null (null)\"\n",
            "",
            0,
        ),
        (
            r#"def r: if false then r else . end; try ("ab" | unique) catch ."#,
            "",
            "\"Cannot iterate over string (\\\"ab\\\")\"\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; unique_by(.a)",
            "[{\"a\":2,\"b\":1},{\"a\":1,\"b\":2},{\"a\":2,\"b\":0}]\n",
            "[{\"a\":1,\"b\":2},{\"a\":2,\"b\":1}]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; unique_by(d(1) | .a)",
            "[{\"a\":2,\"b\":1},{\"a\":1,\"b\":2},{\"a\":2,\"b\":0}]\n",
            "[{\"a\":1,\"b\":2},{\"a\":2,\"b\":1}]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; unique_by(d(1) | length)",
            "[\"ab\",\"c\",\"de\",\"f\",\"\"]\n",
            "[\"\",\"c\",\"ab\"]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; unique_by(d(1) | empty)",
            "[3,1,2]\n",
            "[3]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try unique_by(d(1)) catch .",
            "{\"a\":1}\n",
            "\"object ({\\\"a\\\":1}) and array ([[1]]) cannot be sorted, as they are not both arrays\"\n",
            "",
            0,
        ),
    ])
}

/// `min_by` keeps the first of the least keys and `max_by` the last of the greatest; both answer
/// `null` on an empty array.
#[test]
fn min_by_and_max_by_answer_as_jq_on_the_machine_8311() -> Result<()> {
    check(&[
        (
            "def r: if false then r else . end; [3,1,2] | [min_by(.), max_by(.)]",
            "",
            "[1,3]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [3,1,2] | [min_by(-r), max_by(-r)]",
            "",
            "[3,1]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [min_by(.a), max_by(.a)]",
            "[{\"a\":1,\"i\":0},{\"a\":1,\"i\":1},{\"a\":0,\"i\":2},{\"a\":0,\"i\":3}]\n",
            "[{\"a\":0,\"i\":2},{\"a\":1,\"i\":1}]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [min_by(d(1) | .a), max_by(d(1) | .a)]",
            "[{\"a\":1,\"i\":0},{\"a\":1,\"i\":1},{\"a\":0,\"i\":2},{\"a\":0,\"i\":3}]\n",
            "[{\"a\":0,\"i\":2},{\"a\":1,\"i\":1}]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [min_by(d(1)), max_by(d(1))]",
            "[]\n",
            "[null,null]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [min_by(d(1) | empty), max_by(d(1) | empty)]",
            "[3,1,2]\n",
            "[3,2]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [min_by(d(1) | .[]?), max_by(d(1) | .[]?)]",
            "[[1,2],[1],[0,5]]\n",
            "[[0,5],[1,2]]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try min_by(d(1)) catch .",
            "null\n",
            "\"Cannot iterate over null (null)\"\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try max_by(d(1)) catch .",
            "{\"a\":1}\n",
            "\"object ({\\\"a\\\":1}) and array ([[1]]) cannot be iterated over\"\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try max_by(d(1)) catch .",
            "\"ab\"\n",
            "\"Cannot iterate over string (\\\"ab\\\")\"\n",
            "",
            0,
        ),
    ])
}

/// `indices`, `index` and `rindex` on strings (byte offsets, as jq 1.7.1's `_strindices`), arrays
/// (an element or a subarray) and `null`, empty patterns, a `$` argument with several outputs
/// (one answer per output, cut short by `first`) and the type errors.
#[test]
fn indices_index_and_rindex_answer_as_jq_on_the_machine_8311() -> Result<()> {
    check(&[
        (
            r#"def r: if false then r else . end; "a,b, cd, efg" | [indices(", "), index(", "), rindex(", ")]"#,
            "",
            "[[3,7],3,7]\n",
            "",
            0,
        ),
        (
            r#"def r: if false then r else . end; "a,b, cd, efg" | [indices(r | ", "), index(r | ", "), rindex(r | ", ")]"#,
            "",
            "[[3,7],3,7]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [indices(1), index(1), rindex(1)]",
            "[0,1,2,1,3,1,2]\n",
            "[[1,3,5],1,5]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [indices(d(1) | 1), index(d(1) | 1), rindex(d(1) | 1)]",
            "[0,1,2,1,3,1,2]\n",
            "[[1,3,5],1,5]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [indices([1,2]), indices(d(1) | [1,2]), index([1,2]), rindex(d(0) | [1,2])]",
            "[0,1,2,1,3,1,2]\n",
            "[[1,5],[1,5],1,5]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [indices([]), indices(d(0) | []), index(d(0) | []), rindex([])]",
            "[0,1,2]\n",
            "[[],[],null,null]\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; [indices(""), indices(d(0) | ""), index(d(0) | ""), rindex("")]"#,
            "\"abc\"\n",
            "[[],[],null,null]\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; [indices("aa"), indices(d(0) | "aa")]"#,
            "\"aaaa\"\n",
            "[[0,1,2],[0,1,2]]\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; [indices("a"), indices(d(0) | "a"), rindex(d(0) | "a")]"#,
            "\"aéaé a\"\n",
            "[[0,3,7],[0,3,7],7]\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; [indices(1), index(d(0) | "a"), rindex(d(0) | [1])]"#,
            "null\n",
            "",
            "jq: error (at <stdin>:1): Cannot index null with array\n",
            5,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; [indices(d(0) | "a"), index("a")]"#,
            "{}\n",
            "[null,null]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [index(1, 2)], [index(d(0) | 1, 2)], [rindex(d(0) | 1, 2)]",
            "[1,2,1]\n",
            "[0,1]\n[0,1]\n[2,1]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [indices(d(0) | 1, [2])]",
            "[1,2,1]\n",
            "[[0,2],[1]]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; first(index(d(0) | 2, 1))",
            "[1,2,1]\n",
            "1\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try indices(d(0) | 1) catch .",
            "\"x\"\n",
            "\"Cannot index string with number\"\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; try index(d(0) | "a") catch ."#,
            "1\n",
            "\"Cannot index number with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; try rindex(d(0) | {}) catch .",
            "[1]\n",
            "null\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; .s | [indices(d(0) | .[0:1]), index(d(1) | "b")]"#,
            "{\"s\":\"abcb\"}\n",
            "[[0],1]\n",
            "",
            0,
        ),
    ])
}

/// `inside(xs)`, which the parser binds as `xs as $v | inside($v)`: an `xs` that calls a `def` was
/// declined as well, found by the roster test once it called the `def` in every argument.
#[test]
fn inside_with_a_closure_that_calls_answers_as_jq_on_the_machine_8311() -> Result<()> {
    check(&[
        (
            r#"def r: if false then r else . end; "a" | [inside(r | "abc"), inside("x", "ab"), (try inside(1) catch .)]"#,
            "",
            "[true,false,true,\"number (1) and string (\\\"a\\\") cannot have their containment checked\"]\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; inside(d(1) | {"a":1,"b":2})"#,
            "{\"a\":1}\n",
            "true\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; first(inside("x", "abc" | d(1)))"#,
            "\"a\"\n",
            "false\n",
            "",
            0,
        ),
    ])
}

/// A closure with an effect (`debug`, `stderr`, `input`, `halt_error`) or an error runs on the
/// machine, every key computed in element order before the sort, so the effects come in jq's order
/// and an error stops the keys after it; a `break` out of the closure leaves nothing.
#[test]
fn effects_run_in_jqs_order_on_the_machine_8311() -> Result<()> {
    check(&[
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(debug)",
            "[3,1,2]\n",
            "[1,2,3]\n",
            "[\"DEBUG:\",3]\n[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(d(0) | debug("k"))"#,
            "[3,1,2]\n",
            "[1,2,3]\n",
            "[\"DEBUG:\",\"k\"]\n[\"DEBUG:\",\"k\"]\n[\"DEBUG:\",\"k\"]\n",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; min_by(stderr | -.)",
            "[3,1,2]\n",
            "3\n",
            "312",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; max_by(d(1) | stderr)",
            "[3,1,2]\n",
            "3\n",
            "312",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; unique_by(debug | . % 2)",
            "[3,1,2]\n",
            "[2,3]\n",
            "[\"DEBUG:\",3]\n[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; group_by(if . == 1 then error("one") else debug end)"#,
            "[3,1,2]\n",
            "",
            "[\"DEBUG:\",3]\njq: error (at <stdin>:1): one\n",
            5,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; try group_by(if . == 1 then error("one") else debug end) catch ."#,
            "[3,1,2]\n",
            "\"one\"\n",
            "[\"DEBUG:\",3]\n",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; try sort_by(d(1) | if . == 1 then error({"k":.}) else . end) catch .k"#,
            "[3,1,2]\n",
            "1\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; indices("b" | debug)"#,
            "\"abcb\"\n",
            "[1,3]\n",
            "[\"DEBUG:\",\"b\"]\n",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; [index(d(0) | "b", "c" | debug), rindex("b" | stderr)]"#,
            "\"abcb\"\n",
            "[1,2,3]\n",
            "[\"DEBUG:\",\"b\"]\n[\"DEBUG:\",\"c\"]\nb",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [.[] as $x | [3,1] | sort_by(debug, $x)]",
            "[1,2]\n",
            "[[1,3],[1,3]]\n",
            "[\"DEBUG:\",3]\n[\"DEBUG:\",1]\n[\"DEBUG:\",3]\n[\"DEBUG:\",1]\n",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; sort_by(input)",
            "[2,1] 6 5\n",
            "[1,2]\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [label $f | sort_by(break $f)], [label $f | min_by(d(0), break $f)]",
            "[1,2]\n",
            "[]\n[]\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; sort_by("x\n" | halt_error(1))"#,
            "[1]\n",
            "",
            "x\n",
            1,
        ),
        (
            "def r: if false then r else . end; [3,1,2] | sort_by(r | if . == 2 then error else . end)",
            "",
            "",
            "jq: error (at <unknown>) (not a string): 2\n",
            5,
        ),
    ])
}

/// A sort chain (`sort_by` or `group_by` with the call-free stages after it that answer at most
/// once, one native leaf): over a document node, over a value the program built, with the later
/// stages reading a variable, raising, answering nothing, or holding a prelude builtin.
#[test]
fn sort_chains_answer_as_jq_on_the_machine_8311() -> Result<()> {
    check(&[
        (
            "def r: if false then r else . end; .users | sort_by(.age) | .[0].id",
            "{\"users\":[{\"id\":1,\"age\":3},{\"id\":2,\"age\":1},{\"id\":3,\"age\":1}]}\n",
            "2\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .users | group_by(.age) | length",
            "{\"users\":[{\"id\":1,\"age\":3},{\"id\":2,\"age\":1},{\"id\":3,\"age\":1}]}\n",
            "2\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .users | group_by(.age) | map(length)",
            "{\"users\":[{\"id\":1,\"age\":3},{\"id\":2,\"age\":1},{\"id\":3,\"age\":1}]}\n",
            "[2,1]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .users | sort_by(.age) | .[0].x.y",
            "{\"users\":[{\"id\":1,\"age\":3},{\"id\":2,\"age\":1}]}\n",
            "null\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .users | sort_by(.age) | .[5] | .id",
            "{\"users\":[{\"id\":1,\"age\":3},{\"id\":2,\"age\":1}]}\n",
            "null\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .users | sort_by(.age) | .[0] | error",
            "{\"users\":[{\"id\":1,\"age\":3},{\"id\":2,\"age\":1}]}\n",
            "",
            "jq: error (at <stdin>:1) (not a string): {\"id\":2,\"age\":1}\n",
            5,
        ),
        (
            "def r: if false then r else . end; try (.users | sort_by(.age) | .[0] | error) catch .id",
            "{\"users\":[{\"id\":1,\"age\":3},{\"id\":2,\"age\":1}]}\n",
            "2\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .users | sort_by(.age) | .[0].id | . + 1",
            "{\"users\":[{\"id\":1,\"age\":3},{\"id\":2,\"age\":1}]}\n",
            "3\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; first(.users | sort_by(.age) | .[0].id, 5)",
            "{\"users\":[{\"id\":1,\"age\":3},{\"id\":2,\"age\":1}]}\n",
            "2\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .u | sort_by(.) | .[1:] | length",
            "{\"u\":[3,1,2]}\n",
            "2\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.u | sort_by(.) | .[0], .[1]]",
            "{\"u\":[3,1,2]}\n",
            "[1,2]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .u | sort_by(.) | .[0] | r",
            "{\"u\":[3,1,2]}\n",
            "1\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .u | sort_by(.) | del(.[0])",
            "{\"u\":[3,1,2]}\n",
            "[2,3]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; . as $d | $d.u | sort_by(.) | .[0] + $d.u[0]",
            "{\"u\":[3,1,2]}\n",
            "4\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .u | sort_by(-.) | map(. * 2) | add",
            "{\"u\":[3,1,2]}\n",
            "12\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .u | try sort_by(.) catch . | length",
            "{\"u\":{\"a\":1}}\n",
            "80\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .u | sort_by(.) | .[0] | debug",
            "{\"u\":[3,1,2]}\n",
            "1\n",
            "[\"DEBUG:\",1]\n",
            0,
        ),
        (
            "def r: if false then r else . end; [.u[]] | sort_by(.) | .[0]",
            "{\"u\":[3,1,2]}\n",
            "1\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.u[]] | group_by(. % 2) | length",
            "{\"u\":[3,1,2]}\n",
            "2\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.u[]] | sort_by(-.) | .[5]",
            "{\"u\":[3,1,2]}\n",
            "null\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.u[]] | sort_by(.) | .[0] | error",
            "{\"u\":[3,1,2]}\n",
            "",
            "jq: error (at <stdin>:1) (not a string): 1\n",
            5,
        ),
        (
            "def r: if false then r else . end; [.u[]] | sort_by(.) | .[0] | . as $x | $x * 2",
            "{\"u\":[3,1,2]}\n",
            "2\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.u[]] | sort_by(.) | map(. + 1)",
            "{\"u\":[3,1,2]}\n",
            "[2,3,4]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.u[]] | sort_by(.) | empty",
            "{\"u\":[3,1,2]}\n",
            "",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; . as $o | [.u[]] | sort_by(.) | .[0] + $o.u[0]",
            "{\"u\":[3,1,2]}\n",
            "4\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.u[]] | sort_by(.a?) | .[0]",
            "{\"u\":[3,1,2]}\n",
            "3\n",
            "",
            0,
        ),
        (
            r#"def r: if false then r else . end; [.u[]] | try (sort_by(error("k")) | .[0]) catch ."#,
            "{\"u\":[3,1,2]}\n",
            "\"k\"\n",
            "",
            0,
        ),
        (
            r#"def r: if false then r else . end; {"a":1} | sort_by(.) | .[0]"#,
            "",
            "",
            "jq: error (at <unknown>): object ({\"a\":1}) and array ([[1]]) cannot be sorted, as they are not both arrays\n",
            5,
        ),
    ])
}

/// A sort builtin's output where the code tracks a path or reads one: the outputs of a native sort
/// leaf get identities of their own there, as other native leaves' do (#8248).
#[test]
fn sort_outputs_under_path_expressions_answer_as_jq_on_the_machine_8311() -> Result<()> {
    check(&[
        (
            "def r: if false then r else . end; .a | sort_by(.) | path(.[0])",
            "{\"a\":[2,1]}\n",
            "[0]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .a | sort_by(.b) | [paths]",
            "{\"a\":[{\"b\":2},{\"b\":1}]}\n",
            "[[0],[0,\"b\"],[1],[1,\"b\"]]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .a | sort_by(.b) | .[0] | path(.b)",
            "{\"a\":[{\"b\":2},{\"b\":1}]}\n",
            "[\"b\"]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.a[]] | sort_by(.b) | .[0] | path(.b)",
            "{\"a\":[{\"b\":2},{\"b\":1}]}\n",
            "[\"b\"]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.a[]] | sort_by(.b) | .[0].b |= . + 1",
            "{\"a\":[{\"b\":2},{\"b\":1}]}\n",
            "[{\"b\":2},{\"b\":2}]\n",
            "",
            0,
        ),
        (
            r#"def r: if false then r else . end; [.a[]] | unique_by(.b) | .[0] | getpath(["b"])"#,
            "{\"a\":[{\"b\":2},{\"b\":1}]}\n",
            "1\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .a | min_by(.b) | path(..)",
            "{\"a\":[{\"b\":2},{\"b\":1}]}\n",
            "[]\n[\"b\"]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.a[]] | min_by(.b) | path(..)",
            "{\"a\":[{\"b\":2},{\"b\":1}]}\n",
            "[]\n[\"b\"]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; [.a[] | .b] | unique | path(.[0])",
            "{\"a\":[{\"b\":2},{\"b\":1}]}\n",
            "[0]\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .a |= sort_by(.b)",
            "{\"a\":[{\"b\":2},{\"b\":1}]}\n",
            "{\"a\":[{\"b\":1},{\"b\":2}]}\n",
            "",
            0,
        ),
        (
            "def r: if false then r else . end; .a[] |= (sort_by(.)? // .)",
            "{\"a\":[[2,1],3]}\n",
            "{\"a\":[[1,2],3]}\n",
            "",
            0,
        ),
    ])
}

/// A closure that recurses deep, which the machine runs on its own stacks: jq 1.7.1 answers
/// `[[1,2,3],3]`, and so does the machine. With the switch `0` the shipped route either answers the
/// same or refuses with its recursion-depth refusal, which names the definition or not depending
/// on where the native stack runs out, so any of those is accepted there.
#[test]
fn a_closure_recursing_deep_answers_on_the_machine_8311() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let program = "def f($n): if $n == 0 then 0 else f($n - 1) + 1 end; \
                   [3,1,2] | sort_by(f(20000 * .)) | [., max_by(f(30000))]";
    let (out, err, code, routes) = run(program, "", Arm::Machine, dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("[[1,2,3],3]\n", "", 0));
    assert_eq!(routes, "taken\n");
    let (out, err, code, _) = run(program, "", Arm::Off, dir.path())?;
    let answered = (out.as_str(), err.as_str(), code) == ("[[1,2,3],3]\n", "", 0);
    let refused = [
        "jq: error (at <unknown>): f/1 exceeded maximum recursion depth\n",
        "jq: error (at <unknown>): exceeded maximum recursion depth\n",
    ]
    .contains(&err.as_str())
        && out.is_empty()
        && code == 5;
    assert!(answered || refused, "off: {out:?} {err:?} {code}");
    Ok(())
}
