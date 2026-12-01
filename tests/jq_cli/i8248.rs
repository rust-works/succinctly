//! #8248: since #8236 a program with a recursive `def` ran its path builtins on the call machine
//! through jq's own definitions, 2-6x slower than the shipped route. The machine now runs `walk`,
//! `map_values`, `to_entries`, `from_entries`, `with_entries`, `pick`, `del`, and (where every
//! output is taken) `paths`, `paths(f)` and `tostream` as native leaves when their closures call
//! no `def`, keeps native regex leaves in a program whose path targets are all static, and
//! compiles such a program's `|=` in place. Each row is the issue's program, or a shape the
//! differential fuzz checked, on a small document; every expected answer was captured from
//! `/usr/bin/jq` (1.7.1, macOS arm64) with the same arguments and input, and each row is checked
//! with the switch unset (taken by the machine, per the decision log) and with it `0`.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `(stdout, stderr, exit, routes)` of `succinctly jq <args>` run in `dir` on `stdin`, with the
/// switch unset (`off: false`) or `=0`. `routes` holds the decision log's routing lines.
fn run(args: &[&str], stdin: &str, off: bool, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .arg("jq")
                .args(args)
                .current_dir(dir)
                .env("LC_ALL", "C")
                .env(LOG, &log);
            if off {
                command.env(SWITCH, "0");
            } else {
                command.env_remove(SWITCH);
            }
            command
        },
        Some(stdin.as_bytes()),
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

/// One row: the program, standard input, and jq's stdout, stderr and exit status.
type Row<'a> = (&'a str, &'a str, &'a str, &'a str, i32);

/// Check each row on the machine (it must be taken) and with the switch `0`, both against jq.
fn check(rows: &[Row<'_>]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    for &(program, stdin, want_out, want_err, want_code) in rows {
        let want = (want_out, want_err, want_code);
        let args = ["-c", program];
        let (out, err, code, decisions) = run(&args, stdin, false, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "{program}");
        assert_eq!(decisions, "taken\n", "{program}");
        let (out, err, code, _) = run(&args, stdin, true, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "off: {program}");
    }
    Ok(())
}

const USERS: &str = r#"{"users":[{"id":1,"name":"Ann","email":"a@example.com","score":600},{"id":2,"name":"Bo","email":"b@example.com","score":20}]}"#;

/// The issue's programs (its `s8ab` set, without the closing `| .users | length`): the slow
/// shapes and the controls.
#[test]
fn the_issues_programs_answer_as_jq_on_the_machine_8248() -> Result<()> {
    check(&[
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; walk(if type == "number" then . + 1 else . end)"#,
            USERS,
            "{\"users\":[{\"id\":2,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":601},{\"id\":3,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":21}]}\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [tostream] | length",
            USERS,
            "12\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; [paths] | length",
            USERS,
            "11\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; .users[].score |= d(1) + 1",
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":601},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":21}]}\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; del(.users[] | select(.score > 500))",
            USERS,
            "{\"users\":[{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":20}]}\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; pick(.users[].id)",
            USERS,
            "{\"users\":[{\"id\":1},{\"id\":2}]}\n",
            "",
            0,
        ),
        (
            "def d($n): if $n <= 0 then . else d($n - 1) end; .users |= map(map_values(d(0)))",
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":600},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":20}]}\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; reduce paths(type == "number") as $p (.; setpath($p; 1))"#,
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":1},{\"id\":1,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":1}]}\n",
            "",
            0,
        ),
        (
            r#"def d($n): if $n <= 0 then . else d($n - 1) end; .users[].email |= (sub("@example"; "@d") | d(0)) | [.users[].email | select(test("@d\\.com$"))] | length"#,
            USERS,
            "2\n",
            "",
            0,
        ),
    ])
}

/// What the work on #8248 broke on the way, and the differential fuzz checks: a static `|=` or
/// `+=` that runs as a leaf on `Interp`, which asks the identities of what it navigates, so the
/// document is promoted for it although the code tracks nothing; a native leaf's output under
/// such a leaf; a closure that reads the input queue, which runs on the machine, at the point
/// jq reads; and `getpath`'s error inside a `|=` compiled in place.
#[test]
fn shapes_the_fuzz_checked_answer_as_jq_8248() -> Result<()> {
    const R: &str = "def r: if false then r else . end; ";
    let rows = [
        (
            format!("{R}.[] += 1, (walk(.) | .[0] |= tostring)"),
            "[1,2]",
            "[2,3]\n[\"1\",2]\n",
            "",
            0,
        ),
        (
            format!(r#"{R}walk(if type == "number" then input else . end)"#),
            "[1,2] 10 20 30 40",
            "[10,20]\n40\n",
            "",
            0,
        ),
        (
            format!("{R}.a |= r"),
            "1",
            "",
            "jq: error (at <stdin>:0): Cannot index number with string \"a\"\n",
            5,
        ),
    ];
    let rows: Vec<Row<'_>> = rows
        .iter()
        .map(|(p, i, o, e, c)| (p.as_str(), *i, *o, *e, *c))
        .collect();
    check(&rows)
}

/// The review of #8248: a native leaf runs its closure to its end before its first output is
/// used, so a closure with a side effect (`debug(msg)`, `halt_error/0`, the prelude's) or one
/// that answers more than once where the consumer can stop (`walk(., g)` under `first`) runs
/// the prelude body instead; and a native leaf enters none of the labels jq's definitions do,
/// so a program that can see jq's label numbering (`try (break $f) catch .`) runs no native
/// leaf and the prelude's own `sub`, whose `+=` enters one per edit.
#[test]
fn effects_and_label_numbers_answer_as_jq_8248() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    let rows = [
        (format!(r#"{D}first(walk(., debug("m")))"#), "1", "1\n", "", 0),
        (
            format!(r#"{D}walk(., debug("m")) | debug("c") | empty"#),
            "1",
            "",
            "[\"DEBUG:\",\"c\"]\n[\"DEBUG:\",\"m\"]\n[\"DEBUG:\",\"c\"]\n",
            0,
        ),
        (
            format!(r#"{D}reduce paths(debug("m")) as $p (0; debug("u") | .+1)"#),
            r#"{"a":1,"b":2}"#,
            "2\n",
            "[\"DEBUG:\",\"m\"]\n[\"DEBUG:\",\"m\"]\n[\"DEBUG:\",\"u\"]\n[\"DEBUG:\",\"m\"]\n[\"DEBUG:\",\"u\"]\n",
            0,
        ),
        (
            format!(r#"{D}first(walk(., ("bye\n" | halt_error)))"#),
            "1",
            "1\n",
            "",
            0,
        ),
        (format!("{D}first(walk(., range(1e9)))"), "1", "1\n", "", 0),
        (
            format!("{D}map_values(.) | label $f | try (break $f) catch ."),
            r#"{"a":1,"b":2}"#,
            "{\"__jq\":2}\n",
            "",
            0,
        ),
        (
            format!(r#"{D}sub("a"; "b") as $v | label $f | try (break $f) catch ."#),
            r#""aa""#,
            "{\"__jq\":1}\n",
            "",
            0,
        ),
        (
            format!("{D}[paths(first(., 1))] | label $f | try (break $f) catch ."),
            r#"{"a":[1,2]}"#,
            "{\"__jq\":4}\n",
            "",
            0,
        ),
    ];
    let rows: Vec<Row<'_>> = rows
        .iter()
        .map(|(p, i, o, e, c)| (p.as_str(), *i, *o, *e, *c))
        .collect();
    check(&rows)
}
