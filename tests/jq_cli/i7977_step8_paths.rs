//! #7977 step 8: the call machine carries jq's path register (`path`, `value_at_path`,
//! `subexp_nest`) in every fork point, so it runs the path forms (`path(f)`, `paths`, `getpath`,
//! `del`, `pick`, `tostream`) through calls, where it declined every program holding one. Such a
//! program ran on the shipped evaluators, which refuse a deep tree recursion. Expected outputs
//! were captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-nc`. Each row is checked with the
//! switch unset, against the decision log, and with it off.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `(stdout, stderr, exit, decisions)` of `succinctly jq -nc <filter>`, with the switch unset
/// (`off: false`) or `=0`. `decisions` holds the decision log's routing lines.
fn run(filter: &str, off: bool, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", filter])
                .env("LC_ALL", "C")
                .env(LOG, &log);
            if off {
                command.env(SWITCH, "0");
            } else {
                command.env_remove(SWITCH);
            }
            command
        },
        None,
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

/// The form's tree-recursion rows at D = 16, 65,536 leaves, each a path form or an assignment
/// under a filter that keeps one of its outputs (#7787's shape): with the switch off the shipped
/// evaluators refuse them at their native-stack floor; the machine takes them and answers as jq
/// 1.7.1 does. Before step 8 the machine declined them, for their path form, so the default
/// refused too.
#[test]
fn a_tree_recursion_through_a_path_form_answers_at_depth_16_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (program, want) in [
        (
            r#"def t($n): if $n <= 0 then (paths | select(length == 1) | length) else t($n-1) + t($n-1) end; {"a":[1,2]} | t(16)"#,
            "65536\n",
        ),
        (
            r#"def t($n): if $n <= 0 then (path(.a[]) | select(.[1] == 0) | 1) else t($n-1) + t($n-1) end; {"a":[1,2]} | t(16)"#,
            "65536\n",
        ),
        (
            r#"def t($n): if $n <= 0 then ((.a[] |= . + 1) | .a[] | select(. == 2)) else t($n-1) + t($n-1) end; {"a":[1]} | t(16)"#,
            "131072\n",
        ),
    ] {
        let (out, err, code, decisions) = run(program, false, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
        // Which definition the shipped floor names depends on where the native stack runs out,
        // which differs by platform (CI's x86_64 runner named none where the Mac names `t/1`),
        // so either refusal passes.
        let (out, err, code, _) = run(program, true, dir.path())?;
        assert_eq!((out.as_str(), code), ("", 5), "off: {program}");
        assert!(
            [
                "jq: error (at <unknown>): t/1 exceeded maximum recursion depth\n",
                "jq: error (at <unknown>): exceeded maximum recursion depth\n",
            ]
            .contains(&err.as_str()),
            "off: {program}: expected a recursion-depth refusal, got {err:?}"
        );
    }
    Ok(())
}

/// The path forms through calls of a recursive definition: a path expression that calls, through
/// each kind of subexpression (a binding, a condition, an index's key); the builtins jq defines
/// over `path(f)`; `getpath` with a call in its argument; and jq's three `path_intact` errors, at
/// `INDEX`, `EACH` (under `?` too) and `PATH_END`. The machine takes each, and answers as the
/// shipped evaluators do.
#[test]
fn the_path_forms_run_through_calls_as_jq_does_7977() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    let dir = tempfile::tempdir()?;
    let rows: &[(&str, &str, &str, i32)] = &[
        (
            r#"{"a":{"b":[1,2]},"c":[3]} | [path(d(1) | .a.b, .c[0])]"#,
            "[[\"a\",\"b\"],[\"c\",0]]\n",
            "",
            0,
        ),
        (
            r#"{"a":{"b":1}} | [path(d(0) as $x | .a), path(if d(0) | .a then .a.b else .c end), path(.[d(0) | "a"])]"#,
            "[[\"a\"],[\"a\",\"b\"],[\"a\"]]\n",
            "",
            0,
        ),
        (
            r#"{"a":[1,{"b":2}]} | [paths], [paths(type == "number")], del(.a[] | d(1) | select(type == "number")), [tostream], pick(.a[1].b | d(2))"#,
            "[[\"a\"],[\"a\",0],[\"a\",1],[\"a\",1,\"b\"]]\n[[\"a\",0],[\"a\",1,\"b\"]]\n{\"a\":[{\"b\":2}]}\n[[[\"a\",0],1],[[\"a\",1,\"b\"],2],[[\"a\",1,\"b\"]],[[\"a\",1]],[[\"a\"]]]\n{\"a\":[null,{\"b\":2}]}\n",
            "",
            0,
        ),
        (
            r#"{"a":[1,{"b":2}]} | getpath(["a"] | d(1)), [getpath(["a", 1] | d(1)) | path(.b)], [path(d(0) | getpath(["a", 1, "b"]))]"#,
            "[1,{\"b\":2}]\n[[\"b\"]]\n[[\"a\",1,\"b\"]]\n",
            "",
            0,
        ),
        (
            r#"def r: (.[]? | r), .; {"a":[1,{"b":2}]} | [path(r)]"#,
            "[[\"a\",0],[\"a\",1,\"b\"],[\"a\",1],[\"a\"],[]]\n",
            "",
            0,
        ),
        (
            r#"{"a":{"b":1}} | try path(d(0) | tojson | .[d(0) | "a"]?) catch ."#,
            "\"Invalid path expression near attempt to access element \\\"a\\\" of \\\"{\\\\\\\"a\\\\\\\":{\\\\\\\"b\\\\\\\":1}}\\\"\"\n",
            "",
            0,
        ),
        (
            r#"{"a":{"b":1}} | try path(d(0) | tojson | .[]?) catch ."#,
            "\"Invalid path expression near attempt to iterate through \\\"{\\\\\\\"a\\\\\\\":{\\\\\\\"b\\\\\\\":1}}\\\"\"\n",
            "",
            0,
        ),
        (
            r#"{"a":{"b":1}} | [path(1 + (d(0) | .a.b) | .)]"#,
            "",
            "jq: error (at <unknown>): Invalid path expression with result 2\n",
            5,
        ),
    ];
    for (program, want_out, want_err, want_code) in rows {
        let program = format!("{D}{program}");
        let want = (*want_out, *want_err, *want_code);
        let (out, err, code, decisions) = run(&program, false, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "{program}");
        assert_eq!(decisions, "taken\n", "{program}");
        let (out, err, code, _) = run(&program, true, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "off: {program}");
    }
    Ok(())
}

/// The assignments through calls of a recursive definition: `|=`, `=`, an arithmetic
/// update-assignment and `//=` with a call in the update, the value or the path; an update with
/// no output (the path is deleted); a value with two outputs; `map_values`, `walk`, `with_entries`
/// and `INDEX`, which jq defines with assignments; and an assignment inside a path expression,
/// which `_modify`'s own `path_intact` refuses. The machine runs each through the prelude's
/// `_modify` and `_assign`, and answers as the shipped evaluators do.
#[test]
fn the_assignments_run_through_calls_as_jq_does_7977() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    let dir = tempfile::tempdir()?;
    let rows: &[(&str, &str, &str, i32)] = &[
        (
            r#"{"a":[1,2],"b":{"c":3}} | (.a[] |= d(1) + 1), (.b.c = (d(0) | 9)), (.a[0] += (d(0) | 10)), (.x //= d(0))"#,
            "{\"a\":[2,3],\"b\":{\"c\":3}}\n{\"a\":[1,2],\"b\":{\"c\":9}}\n{\"a\":[11,2],\"b\":{\"c\":3}}\n{\"a\":[1,2],\"b\":{\"c\":3},\"x\":{\"a\":[1,2],\"b\":{\"c\":3}}}\n",
            "",
            0,
        ),
        (
            r#"{"a":[1,2,3]} | ((.a[] | select(d(0) > 1)) |= . * 10), ((.a[] | select(. != 2)) |= (d(0) | empty))"#,
            "{\"a\":[1,20,30]}\n{\"a\":[2]}\n",
            "",
            0,
        ),
        (
            r#"{"a":1} | [.a = (1, 2) | .a], [.a += (d(0) | 1, 2) | .a]"#,
            "[1,2]\n[2,3]\n",
            "",
            0,
        ),
        (
            r#"def r: if type == "object" then map_values(r) elif type == "array" then map(r) elif type == "number" then . + 1 else . end; {"a":[1,{"b":2}]} | r, walk(if type == "number" then d(1) * 2 else . end)"#,
            "{\"a\":[2,{\"b\":3}]}\n{\"a\":[2,{\"b\":4}]}\n",
            "",
            0,
        ),
        (
            r#"{"a":1,"b":2} | with_entries(.value |= d(1) + 1), INDEX(.[] | d(0); tostring)"#,
            "{\"a\":2,\"b\":3}\n{\"1\":1,\"2\":2}\n",
            "",
            0,
        ),
        (
            r#"{"a":{"b":1}} | (try path(.a |= d(0)) catch .), (try (.a.b.c = d(0)) catch .)"#,
            "\"Invalid path expression near attempt to access element 0 of [{\\\"a\\\":{\\\"b\\\":1}},[]]\"\n\"Cannot index number with string \\\"c\\\"\"\n",
            "",
            0,
        ),
    ];
    for (program, want_out, want_err, want_code) in rows {
        let program = format!("{D}{program}");
        let want = (*want_out, *want_err, *want_code);
        let (out, err, code, decisions) = run(&program, false, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "{program}");
        assert_eq!(decisions, "taken\n", "{program}");
        let (out, err, code, _) = run(&program, true, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "off: {program}");
    }
    Ok(())
}

/// `range/3`'s first output is its `$from` itself (`$init | while(...)`), so a start that
/// navigated to an integer keeps its identity while a path is tracked: the machine had made it a
/// computed number, as the shipped `range` emits it outside a path, and `PATH_END` then refused
/// it (`first(.b | range(.; 9; 2)) |= 5` raised `Invalid path expression with result 1`). Each row
/// answers as jq 1.7.1 and the shipped evaluators do.
#[test]
fn range3_hands_out_its_start_itself_in_a_path_7977() -> Result<()> {
    const R: &str = "def r: if false then r else . end; ";
    let dir = tempfile::tempdir()?;
    let rows: &[(&str, &str, &str, i32)] = &[
        (
            r#"{"b":1} | first(.b | range(.; 9; 2)) |= 5"#,
            "{\"b\":5}\n",
            "",
            0,
        ),
        (
            r#"{"b":0} | [path(.b | range(.; 3; 1))]"#,
            "",
            "jq: error (at <unknown>): Invalid path expression with result 1\n",
            5,
        ),
        (
            r#"{"a":3,"b":0} | del(first(.b | range(.;3;1)))"#,
            "{\"a\":3}\n",
            "",
            0,
        ),
        (
            r#"{"b":2} | [path(.b | r | range(.; 9; 3) | select(. == 2))], [limit(1; path(.b | range(.; 5; 2)))]"#,
            "[[\"b\"]]\n[[\"b\"]]\n",
            "",
            0,
        ),
    ];
    for (program, want_out, want_err, want_code) in rows {
        let program = format!("{R}{program}");
        let want = (*want_out, *want_err, *want_code);
        let (out, err, code, decisions) = run(&program, false, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "{program}");
        assert_eq!(decisions, "taken\n", "{program}");
        let (out, err, code, _) = run(&program, true, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "off: {program}");
    }
    Ok(())
}

/// A path expression with no end under a collector is refused at the machine's memory limit
/// (#8064), which `SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT` lowers to 512 MiB here: its paths
/// grow by a key per level, so the collector the byte budget does not count reaches the limit
/// before the machine's control state reaches its budget, and before the bound on what a
/// path-tracking program collects (#8241, about 2.2 GB; `i8241.rs`). The shipped evaluators
/// refuse the same walks at their `recurse` node cap; jq 1.7.1 runs until its allocation fails.
/// Recorded in `docs/compliance/jq/limitations.md` ("The call machine's bounds").
#[test]
fn a_path_walk_with_no_end_is_refused_at_the_memory_limit_7977() -> Result<()> {
    const R: &str = "def r: if false then r else . end; ";
    for program in [
        r#"[path(recurse(.["x"]))] | length"#,
        "[path(recurse(.[1:]))] | length",
        "def g(f): f; [path(g(recurse(.b)))] | length",
    ] {
        let program = format!("{R}{program}");
        let (output, exit) = spawn_with_signal_retry(
            || {
                let mut command = Command::new(succinctly_bin());
                command
                    .args(["jq", "-nc", &program])
                    .env("LC_ALL", "C")
                    .env_remove(SWITCH)
                    .env("SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT", "536870912");
                command
            },
            None,
        )?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.as_str(),
                String::from_utf8(output.stderr)?.as_str(),
                exit
            ),
            ("", "jq: error (at <unknown>): memory limit exceeded\n", 5),
            "{program}"
        );
    }
    Ok(())
}
