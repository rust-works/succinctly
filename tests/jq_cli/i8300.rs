//! #8300: on the call machine, `null | delpaths([[K, ...]])` answered `null` for a first key `K`
//! that is `null`, a boolean or an array, where jq 1.7.1 raises `Cannot index null with <kind>`.
//! The machine's leaves read `c_builtin_identity::kept`, which said such a call hands its input
//! back unchanged without running it; `delpaths_sorted` reads the key with `jv_get`, which answers
//! `null` on a `null` input only for a string, number or object key.
//!
//! Every row runs as written (the shipped route), under a recursive `def` (the machine, checked by
//! its routing decision), and under that `def` with `SUCCINCTLY_CALL_MACHINE=0`. Every expected
//! answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-nc`.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// A recursive `def`, so that the machine takes each program.
const R: &str = "def r: if false then r else . end; r | ";

/// `(stdout, stderr, exit, routing decisions)` of `succinctly jq -nc <filter>`, with the switch
/// at `switch` (`None`: removed, the default).
fn run(filter: &str, switch: Option<&str>, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command.args(["jq", "-nc", filter]).env(LOG, &log);
            match switch {
                Some(value) => command.env(SWITCH, value),
                None => command.env_remove(SWITCH),
            };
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

/// jq's uncaught error for `message`.
fn error(message: &str) -> String {
    format!("jq: error (at <unknown>): {message}\n")
}

/// `filter` answers `(stdout, stderr, exit)` on the shipped route, on the machine and with the
/// machine switched off.
fn check(rows: &[(&str, &str, String, i32)]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut wrong = Vec::new();
    for (filter, out, err, exit) in rows {
        let want = (*out, err.as_str(), *exit);
        for (label, program, switch, route) in [
            ("shipped", (*filter).to_string(), None, "declined\n"),
            ("machine", format!("{R}{filter}"), None, "taken\n"),
            ("machine off", format!("{R}{filter}"), Some("0"), ""),
        ] {
            let (stdout, stderr, code, routes) = run(&program, switch, dir.path())?;
            if (stdout.as_str(), stderr.as_str(), code) != want || routes != route {
                wrong.push(format!(
                    "{label}: {program}: want {want:?} {route:?}, got {:?} {routes:?}",
                    (&stdout, &stderr, code)
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A first key `jv_get` cannot read on `null` raises jq's error, first in jq's sorted order when
/// there are several, and a `try` catches it.
#[test]
fn delpaths_on_null_raises_for_a_key_null_cannot_be_indexed_with_8300() -> Result<()> {
    check(&[
        (
            r#"null | delpaths([[null,"x"]])"#,
            "",
            error("Cannot index null with null"),
            5,
        ),
        (
            "null | delpaths([[true,0]])",
            "",
            error("Cannot index null with boolean"),
            5,
        ),
        (
            r#"null | delpaths([[false,"x"]])"#,
            "",
            error("Cannot index null with boolean"),
            5,
        ),
        (
            "null | delpaths([[[],null]])",
            "",
            error("Cannot index null with array"),
            5,
        ),
        (
            "null | delpaths([[[1],0]])",
            "",
            error("Cannot index null with array"),
            5,
        ),
        (
            r#"null | delpaths([["a","x"], [[],0]])"#,
            "",
            error("Cannot index null with array"),
            5,
        ),
        (
            r#"null | delpaths([[{},"x"], [null, 0]])"#,
            "",
            error("Cannot index null with null"),
            5,
        ),
        (
            "null | try delpaths([[[],null]]) catch .",
            "\"Cannot index null with array\"\n",
            String::new(),
            0,
        ),
        // The issue's program: `tostream` on `null` is `[[],null]`.
        (
            "null | reduce (tostream) as $p (null; delpaths([$p]))",
            "",
            error("Cannot index null with array"),
            5,
        ),
    ])
}

/// What still hands `null` back: a string, number or object first key, which `jv_get` reads as
/// `null` on `null`, and a one-key path, which `jv_dels` ignores on `null`. A non-null input
/// raises as before.
#[test]
fn delpaths_keeps_null_where_jq_does_8300() -> Result<()> {
    check(&[
        (
            r#"null | delpaths([["a","x"]])"#,
            "null\n",
            String::new(),
            0,
        ),
        (r#"null | delpaths([[0,"x"]])"#, "null\n", String::new(), 0),
        ("null | delpaths([[1.5,0]])", "null\n", String::new(), 0),
        (
            r#"null | delpaths([[{"start":1},0]])"#,
            "null\n",
            String::new(),
            0,
        ),
        ("null | delpaths([[null]])", "null\n", String::new(), 0),
        ("null | delpaths([[[]]])", "null\n", String::new(), 0),
        (
            r#"{"a":null} | delpaths([["a",[]]])"#,
            "{\"a\":null}\n",
            String::new(),
            0,
        ),
        (
            r#"[1,2,3] | delpaths([[null,"x"]])"#,
            "",
            error("Cannot index array with null"),
            5,
        ),
        (
            r#"{"a":1} | delpaths([[[],"x"]])"#,
            "",
            error("Cannot index object with array"),
            5,
        ),
    ])
}
