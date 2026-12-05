//! #8310: two path builtins answered non-key path elements differently from jq 1.7.1, on every
//! route.
//!
//! - `delpaths` dropped every path holding a NaN before it deleted anything, so
//!   `true | delpaths([[nan,0]])` printed `true`. jq keeps the path, sorts it before every other
//!   number, and reads a NaN it has more path under with `jv_get`, which refuses it on anything
//!   but an array or a `null` (`Cannot index boolean with number`). A NaN that ends its path, and
//!   one met on an array or a `null`, never return in jq (it groups paths by equality and a NaN
//!   equals nothing), so no row here has one.
//! - `setpath` checked a slice descriptor on a `null` before the rest of the path. jq's `jv_get`
//!   reads a `null` through any object key as `null` without looking at it, so the rest is
//!   written first and its refusal wins: `null | setpath([{},null]; 9)` is
//!   `Cannot index null with null`. The descriptor is checked by the `jv_set` that splices the
//!   answer back, after it.
//!
//! Each row runs on the call machine (a recursive `def` in front, which it must take), again with
//! every document read through its index (`SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES=0`, for a
//! row with an input), on the plain CLI route without the `def`, and on the shipped evaluators
//! (`run_jq_shipped`, the machine off). Every expected answer was captured from `/usr/bin/jq`
//! (1.7.1, macOS arm64) with the same program and input (`-n` where the row has none).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{run_jq_shipped, spawn_with_signal_retry, succinctly_bin};

const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const NODES: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";

/// A recursive `def`, which sends the program to the call machine.
const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// How a run is switched.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Arm {
    /// The program behind [`D`], on the machine.
    Machine,
    /// As `Machine`, with every document read through its index however small.
    Nodes,
    /// The program as written: no `def`, so the shipped route.
    Plain,
}

/// `(stdout, stderr, exit, routes)` of `succinctly jq -c <program>` in `dir`, with `-n` when
/// `stdin` is empty, switched as `arm` says. `routes` holds the decision log's routing lines.
fn run(program: &str, stdin: &str, arm: Arm, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let program = match arm {
        Arm::Plain => program.to_string(),
        Arm::Machine | Arm::Nodes => format!("{D}{program}"),
    };
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command.args(["jq", "-c"]);
            if stdin.is_empty() {
                command.arg("-n");
            }
            command.arg(&program).current_dir(dir).env(LOG, &log);
            command.env_remove(NODES);
            if arm == Arm::Nodes {
                command.env(NODES, "0");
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

/// Check each row on every arm and on the shipped evaluators, each against jq.
fn check(rows: &[Row<'_>]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    for &(program, stdin, want_out, want_err, want_code) in rows {
        let want = (want_out, want_err, want_code);
        for arm in [Arm::Machine, Arm::Nodes, Arm::Plain] {
            if arm == Arm::Nodes && stdin.is_empty() {
                continue;
            }
            let (out, err, code, routes) = run(program, stdin, arm, dir.path())?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                want,
                "{arm:?}: {program}"
            );
            if arm != Arm::Plain {
                assert_eq!(routes, "taken\n", "{arm:?}: {program}");
            }
        }
        let flags = if stdin.is_empty() { "-nc" } else { "-c" };
        let program = format!("{D}{program}");
        let (out, err, code) =
            run_jq_shipped(&[flags, &program], (!stdin.is_empty()).then_some(stdin))?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            want,
            "shipped: {program}"
        );
    }
    Ok(())
}

/// A NaN with more path under it is read like any other key: refused on a boolean, a number, a
/// string or an object, at the root or deeper, and in jq's sorted order, which puts it before
/// every other number and so ahead of a path written first.
#[test]
fn delpaths_reads_a_nan_key_as_jq_does_8310() -> Result<()> {
    const BOOLEAN: &str = "jq: error (at <unknown>): Cannot index boolean with number\n";
    const NUMBER: &str = "jq: error (at <unknown>): Cannot index number with number\n";
    check(&[
        ("true | delpaths([[nan,0]])", "", "", BOOLEAN, 5),
        (
            r#""a" | delpaths([[nan,0]])"#,
            "",
            "",
            "jq: error (at <unknown>): Cannot index string with number\n",
            5,
        ),
        ("1 | delpaths([[nan,0]])", "", "", NUMBER, 5),
        (
            r#"{"a":1} | delpaths([[nan,0]])"#,
            "",
            "",
            "jq: error (at <unknown>): Cannot index object with number\n",
            5,
        ),
        (
            r#"{"a":true} | delpaths([["a",nan,0]])"#,
            "",
            "",
            BOOLEAN,
            5,
        ),
        // `["a",nan,0]` sorts first whichever way the list is written, so `.a` (a number) is
        // indexed before `.b` (a boolean) is deleted from.
        (
            r#"{"a":1,"b":true} | delpaths([["b",0],["a",nan,0]])"#,
            "",
            "",
            NUMBER,
            5,
        ),
        (
            r#"{"a":1,"b":true} | delpaths([["a",nan,0],["b",0]])"#,
            "",
            "",
            NUMBER,
            5,
        ),
        (
            r#"{"a":true} | delpaths([["a",0],["a",nan,"x"]])"#,
            "",
            "",
            BOOLEAN,
            5,
        ),
        (
            r#""ab" | try delpaths([[nan,"x"]]) catch ."#,
            "",
            "\"Cannot index string with number\"\n",
            "",
            0,
        ),
        (
            r#"{"a":1} | try delpaths([["a"],[nan,0]]) catch ."#,
            "",
            "\"Cannot index object with number\"\n",
            "",
            0,
        ),
        // A NaN under a key that names nothing is never reached.
        (
            r#"{"a":{"b":1}} | delpaths([["a","b"],["c",nan,0]])"#,
            "",
            "{\"a\":{}}\n",
            "",
            0,
        ),
        // The same over a document read from standard input.
        (
            "delpaths([[nan,0]])",
            "true\n",
            "",
            "jq: error (at <stdin>:1): Cannot index boolean with number\n",
            5,
        ),
        (
            r#"delpaths([["a",nan,0],["b",0]])"#,
            "{\"a\":1,\"b\":true}\n",
            "",
            "jq: error (at <stdin>:1): Cannot index number with number\n",
            5,
        ),
        (
            r#"try delpaths([["a"],[nan,0]]) catch ."#,
            "{\"a\":1}\n",
            "\"Cannot index object with number\"\n",
            "",
            0,
        ),
    ])
}

/// On a `null`, the path after a slice descriptor is written before the descriptor is checked, so
/// its refusal wins; the descriptor's own refusal, and the array check after it, stay where the
/// rest writes cleanly. An array or a string still has its descriptor checked first.
#[test]
fn setpath_writes_past_a_slice_on_null_before_checking_it_8310() -> Result<()> {
    const SLICE: &str = "\"Array/string slice indices must be integers\"\n";
    check(&[
        (
            "null | setpath([{},null]; 9)",
            "",
            "",
            "jq: error (at <unknown>): Cannot index null with null\n",
            5,
        ),
        (
            "null | try setpath([{},null]; 9) catch .",
            "",
            "\"Cannot index null with null\"\n",
            "",
            0,
        ),
        (
            r#"null | try setpath([{"start":"x"},true]; 9) catch ."#,
            "",
            "\"Cannot index null with boolean\"\n",
            "",
            0,
        ),
        (
            r#"null | try setpath([{"foo":1},[1]]; 9) catch ."#,
            "",
            "\"Cannot index null with array\"\n",
            "",
            0,
        ),
        (
            "null | try setpath([{}, -1]; 9) catch .",
            "",
            "\"Out of bounds negative array index\"\n",
            "",
            0,
        ),
        (
            "null | try setpath([{}, nan]; 9) catch .",
            "",
            "\"Cannot set array element at NaN index\"\n",
            "",
            0,
        ),
        (
            r#"null | try setpath([{}, "a", false]; 9) catch ."#,
            "",
            "\"Cannot index null with boolean\"\n",
            "",
            0,
        ),
        (
            "null | try setpath([{}, {}, null]; 9) catch .",
            "",
            "\"Cannot index null with null\"\n",
            "",
            0,
        ),
        // The rest writes cleanly: the descriptor, then the array check, decide.
        ("null | try setpath([{}]; 9) catch .", "", SLICE, "", 0),
        (
            r#"null | try setpath([{}, "a"]; 9) catch ."#,
            "",
            SLICE,
            "",
            0,
        ),
        (
            r#"null | try setpath([{"start":null,"end":null},"a"]; 9) catch ."#,
            "",
            "\"A slice of an array can only be assigned another array\"\n",
            "",
            0,
        ),
        (
            r#"null | setpath([{"start":0,"end":null}]; [9])"#,
            "",
            "[9]\n",
            "",
            0,
        ),
        (
            r#"null | setpath([{"start":1,"end":2},0]; 7)"#,
            "",
            "[7]\n",
            "",
            0,
        ),
        // An array or a string: the descriptor first.
        (
            r#"[1,2] | try setpath([{"start":"x"},null]; 9) catch ."#,
            "",
            SLICE,
            "",
            0,
        ),
        (
            r#""ab" | try setpath([{},null]; 9) catch ."#,
            "",
            SLICE,
            "",
            0,
        ),
        // `getpath` and an update through it already read the rest first.
        (
            "null | try getpath([{},null]) catch .",
            "",
            "\"Cannot index null with null\"\n",
            "",
            0,
        ),
        (
            "null | try (getpath([{},null]) |= 9) catch .",
            "",
            "\"Cannot index null with null\"\n",
            "",
            0,
        ),
        // The same over a document read from standard input.
        (
            "setpath([{},null]; 9)",
            "null\n",
            "",
            "jq: error (at <stdin>:1): Cannot index null with null\n",
            5,
        ),
        (
            "try setpath([{}, nan]; 9) catch .",
            "null\n",
            "\"Cannot set array element at NaN index\"\n",
            "",
            0,
        ),
    ])
}

/// Writing the rest first on a `null` still answers a new array, as jq's `jv_set` builds one
/// element by element: the array written is not the result, so a NaN in it makes the two
/// unequal, nested slices or not, while the elements inside are the same handles (#5761).
#[test]
fn setpath_on_null_through_a_slice_builds_a_new_array_8310() -> Result<()> {
    check(&[
        (
            r#"[nan] as $a | null | setpath([{"start":0,"end":null}]; $a) == $a"#,
            "",
            "false\n",
            "",
            0,
        ),
        (
            r#"[nan] as $a | null | setpath([{"start":null,"end":null},{"start":null,"end":null}]; $a) == $a"#,
            "",
            "false\n",
            "",
            0,
        ),
        (
            r#"[[nan]] as $a | null | setpath([{"start":0,"end":null}]; $a) | .[0] == $a[0]"#,
            "",
            "true\n",
            "",
            0,
        ),
    ])
}
