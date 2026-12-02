//! #8213: jq 1.7.1 gives every variable a `?//` chain binds one slot (`bind_alternation_matchers`),
//! set to `null` before the first pattern and in scope in every pattern's computed keys. A key
//! that reads one of the chain's names therefore reads that slot, never an outer binding of the
//! name; a key generator that resumes reads the stores made since it first ran; and a key may name
//! a variable that only the chain binds. The shipped evaluators bind by substitution and have no
//! slot, so such a program now runs on the call machine, which has it, recursive `def` or not
//! (ADR-0032's #8213 amendment), and the resolver checks the chain's keys with its names in scope.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64), with `-nc` and with
//! `-c` over [`DOC`].

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// A recursive `def`, so that the machine takes a program for its first reason too.
const R: &str = "def r: if false then r else . end; r | ";

/// The one document the input file and standard input hold.
const DOC: &str = "{\"a\":\"b\",\"b\":2,\"z\":3}\n";

/// What a run answered, and the routing decisions it made (`taken`, `declined`), one per line.
struct Got {
    stdout: String,
    stderr: String,
    exit: i32,
    routes: String,
}

/// How a run reads its input: `-n`, the file [`DOC`] is in, or standard input holding it.
#[derive(Clone, Copy, Debug)]
enum Shape {
    Null,
    File,
    Stdin,
}

const SHAPES: [Shape; 3] = [Shape::Null, Shape::File, Shape::Stdin];

/// `succinctly jq -c <filter>` in `shape`, with the switch set to `switch` (`None`: removed, the
/// default) and the decision log in `dir`.
fn run(filter: &str, shape: Shape, switch: Option<&str>, dir: &Path) -> Result<Got> {
    let log = dir.join("decisions.log");
    let doc = dir.join("doc.json");
    std::fs::write(&doc, DOC)?;
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command.args(["jq", "-c"]).env(LOG, &log);
            match shape {
                Shape::Null => command.args(["-n", filter]),
                Shape::File => command.arg(filter).arg(&doc),
                Shape::Stdin => command.arg(filter),
            };
            match switch {
                Some(value) => command.env(SWITCH, value),
                None => command.env_remove(SWITCH),
            };
            command
        },
        matches!(shape, Shape::Stdin).then_some(DOC.as_bytes()),
    )?;
    Ok(Got {
        stdout: String::from_utf8(output.stdout)?,
        stderr: String::from_utf8(output.stderr)?,
        exit,
        routes: std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "compiled")
            .map(|line| format!("{line}\n"))
            .collect(),
    })
}

/// `(filter, jq -nc's answer, jq -c's answer over DOC)`.
const ROWS: &[(&str, &str, &str)] = &[
    // #8213's three rows: a key reads the slot, not the outer `$x`; a key generator that resumes
    // reads the store made since it first ran; a key names a variable only the chain binds.
    (
        r#""z" as $x | {"a":"b","b":2,"z":3} as {($x): $y, a: $x} ?// $x | [$x,$y]"#,
        "[{\"a\":\"b\",\"b\":2,\"z\":3},null]\n",
        "[{\"a\":\"b\",\"b\":2,\"z\":3},null]\n",
    ),
    (
        r#""o" as $y | {"a":1,"b":2} as [$q] ?// {(("a","b") | if $y == null then . else "zz" end): $x, b: $y} | [$x,$y]"#,
        "[1,2]\n[null,2]\n",
        "[1,2]\n[null,2]\n",
    ),
    (
        r#"{"a":"b","b":2} as {($x): $y, a: $x} ?// $x | [$x,$y]"#,
        "[{\"a\":\"b\",\"b\":2},null]\n",
        "[{\"a\":\"b\",\"b\":2},null]\n",
    ),
    // A key reads the store the pattern made before it.
    (
        r#""o" as $x | {"a":"b","b":2} as {a: $x, ($x): $v} ?// $z | [$x,$v,$z]"#,
        "[\"b\",2,null]\n",
        "[\"b\",2,null]\n",
    ),
    // The same shapes over the input.
    (
        r#""z" as $x | . as {($x): $y, a: $x} ?// $x | [$x,$y]"#,
        "[null,null]\n",
        "[{\"a\":\"b\",\"b\":2,\"z\":3},null]\n",
    ),
    (
        r". as {($x): $y, a: $x} ?// $x | [$x,$y]",
        "[null,null]\n",
        "[{\"a\":\"b\",\"b\":2,\"z\":3},null]\n",
    ),
    (
        r#""o" as $x | . as {a: $x, ($x): $v} ?// $z | [$x,$v,$z]"#,
        "[null,null,null]\n",
        "[\"b\",2,null]\n",
    ),
    // `reduce` and `foreach` bind their chains the same way.
    (
        r#""o" as $x | reduce (., {"a":"a"}) as {a: $x, ($x): $v} ?// $z ([]; . + [[$x,$v,$z]])"#,
        "[[null,null,null],[\"a\",\"a\",null]]\n",
        "[[\"b\",2,null],[\"a\",\"a\",null]]\n",
    ),
    (
        r#""o" as $x | [foreach (., [7]) as {a: $x, ($x): $v} ?// [$z] (0; . + 1; [., $x, $v, $z])]"#,
        "[[1,null,null,null],[2,null,null,7]]\n",
        "[[1,\"b\",2,null],[2,null,null,7]]\n",
    ),
    // An interpolated key, a `{$name}` binding read by a key, and a key in a later alternative
    // that an earlier one's error reaches.
    (
        r#""o" as $x | . as {a: $x, "\($x)": $v} ?// $z | [$x,$v,$z]"#,
        "[null,null,null]\n",
        "[\"b\",2,null]\n",
    ),
    (
        r#""q" as $a | . as [$v] ?// {$a, ($a): $v} | [$a,$v]"#,
        "[null,null]\n",
        "[\"b\",2]\n",
    ),
    (
        r#""o" as $x | . as [$q] ?// [$w] ?// {a: $x, ($x): $v} | [$q,$w,$x,$v]"#,
        "[null,null,null,null]\n",
        "[null,null,\"b\",2]\n",
    ),
];

/// Every row answers as jq 1.7.1 does, on `-n`, an input file and standard input, as written and
/// under a recursive `def`, and the run decides once that the machine takes it.
#[test]
fn a_key_reading_the_alternation_slot_answers_as_jq_8213() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut wrong = Vec::new();
    for &(filter, null, doc) in ROWS {
        for wrap in ["", R] {
            let filter = format!("{wrap}{filter}");
            for shape in SHAPES {
                let want = match shape {
                    Shape::Null => null,
                    Shape::File | Shape::Stdin => doc,
                };
                let got = run(&filter, shape, None, dir.path())?;
                if (
                    got.stdout.as_str(),
                    got.stderr.as_str(),
                    got.exit,
                    got.routes.as_str(),
                ) != (want, "", 0, "taken\n")
                {
                    wrong.push(format!(
                        "{filter} ({shape:?}): want {want:?}, got {:?} {:?} {} {:?}",
                        got.stdout, got.stderr, got.exit, got.routes
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Neighbours that keep their route and answer: a plain `?//`, a chain whose key reads a variable
/// it does not bind, and a lone pattern. Without a recursive `def` the machine is asked and
/// declines them; with one it takes them for that reason.
#[test]
fn a_chain_whose_keys_read_no_name_of_its_own_keeps_its_route_8213() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (filter, want) in [
        (
            r"[[1], 2, {a: 3}] | [.[] as [$x] ?// {a: $x} ?// $x | $x]",
            "[1,2,3]\n",
        ),
        (
            r#""b" as $k | {"a":1,"b":2} as {($k): $v} ?// [$v] | $v"#,
            "2\n",
        ),
        (r#""b" as $k | {"a":1,"b":2} as {($k): $v} | $v"#, "2\n"),
    ] {
        for (wrap, route) in [("", "declined\n"), (R, "taken\n")] {
            let filter = format!("{wrap}{filter}");
            for shape in SHAPES {
                let got = run(&filter, shape, None, dir.path())?;
                assert_eq!(
                    (got.stdout.as_str(), got.stderr.as_str(), got.exit),
                    (want, "", 0),
                    "{filter} ({shape:?})"
                );
                assert_eq!(got.routes, route, "{filter} ({shape:?})");
            }
        }
    }
    Ok(())
}

/// jq's compile error for `filter`, which leaves `pad` spaces after the program's line.
fn not_defined(name: &str, filter: &str, pad: usize) -> String {
    format!(
        "jq: error: ${name} is not defined at <top-level>, line 1:\n{filter}{}\njq: 1 compile error\n",
        " ".repeat(pad)
    )
}

/// A lone pattern's key still may not name the pattern's own variable, as jq rejects it, and a
/// chain's key may name only the chain's variables: the resolver adds the chain's names to the
/// scope of its keys and nothing more. The program is rejected before any route is decided.
#[test]
fn a_key_naming_a_variable_no_chain_binds_is_a_compile_error_8213() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (name, filter, pad, wrapped_pad) in [
        ("x", r#"{"a":"b"} as {($x): $y, a: $x} | 1"#, 15, 54),
        (
            "x",
            r#"reduce {"a":"b"} as {($x): $y, a: $x} (0; 1)"#,
            22,
            61,
        ),
        ("w", r#"{"a":"b"} as {($w): $y} ?// $x | 1"#, 15, 54),
    ] {
        for (wrap, pad) in [("", pad), (R, wrapped_pad)] {
            let filter = format!("{wrap}{filter}");
            for shape in SHAPES {
                let got = run(&filter, shape, None, dir.path())?;
                assert_eq!(
                    (got.stdout.as_str(), got.stderr, got.exit),
                    ("", not_defined(name, &filter, pad), 3),
                    "{filter} ({shape:?})"
                );
                assert_eq!(got.routes, "", "{filter} ({shape:?})");
            }
        }
    }
    Ok(())
}

/// `SUCCINCTLY_CALL_MACHINE=0`, a debug switch, never asks the machine, so the shipped evaluators'
/// substitution answers the rows as before #8213 (ADR-0032's #8213 amendment). Row 3 compiles,
/// since the resolver's scope is not the switch's, and its key reads an unbound `$x`.
#[test]
fn the_switch_at_0_keeps_the_shipped_answers_8213() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (row, want) in [
        (0, "[\"b\",3]\n"),
        (1, "[null,2]\n[null,2]\n"),
        (2, "[{\"a\":\"b\",\"b\":2},null]\n"),
        (3, "[\"b\",null,null]\n"),
    ] {
        let filter = ROWS[row].0;
        let got = run(filter, Shape::Null, Some("0"), dir.path())?;
        assert_eq!(
            (got.stdout.as_str(), got.stderr.as_str(), got.exit),
            (want, "", 0),
            "{filter}"
        );
        assert_eq!(got.routes, "", "{filter}");
    }
    Ok(())
}

/// A program of this shape that the machine declines (`sort_by` reaches a C helper with a closure
/// argument) keeps the shipped route, which answers without the slot: the recorded divergence in
/// `docs/compliance/jq/limitations.md`. jq 1.7.1 answers `[null,2,"b"]`; `sort`, which the
/// machine runs, does.
#[test]
fn a_program_the_machine_declines_keeps_the_shipped_answer_8213() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = r#""o" as $x | {"a":"b","b":2} as {a: $x, ($x): $v} ?// $z | [$x,$v,$z]"#;
    let declined = run(
        &format!("{base} | sort_by(.)"),
        Shape::Null,
        None,
        dir.path(),
    )?;
    assert_eq!(
        (
            declined.stdout.as_str(),
            declined.stderr.as_str(),
            declined.exit
        ),
        ("[null,null,\"b\"]\n", "", 0)
    );
    assert_eq!(declined.routes, "declined\n");
    let taken = run(&format!("{base} | sort"), Shape::Null, None, dir.path())?;
    assert_eq!(
        (taken.stdout.as_str(), taken.stderr.as_str(), taken.exit),
        ("[null,2,\"b\"]\n", "", 0)
    );
    assert_eq!(taken.routes, "taken\n");
    Ok(())
}
