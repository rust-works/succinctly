//! #8309: a `//`, `reduce` or `foreach` in a computed key of a `?//` alternative but the last
//! answered as the manual says, where jq 1.7.1 answers what its own fork handling makes of it.
//! `gen_destructure_alt` rewrites every `STOREV` in the block of such a pattern to `STOREVN`, a
//! store a backtrack undoes by setting the variable back to `null`. That reaches the `found` flag
//! `//` compiles (`{"a":1,"b":2} as {(("b" // "a")): $v} ?// [$v] | $v` is `2` `1`: the right side
//! runs after every output of the left), a `reduce`'s accumulator (its answer is `null`) and a
//! `foreach`'s state (every item after the first starts from `null`). The rewrite does not reach
//! an operand of an operator, a string interpolation, or a call's argument (`first`, `last`,
//! `limit`), which jq parses as closures: those answer as before.
//!
//! The shipped evaluators have no such stores, so a chain with such a key goes to the call machine
//! (`vm::forks_in_alternative_key`), which compiles them as jq does.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64), with `-nc` for the
//! literal and `-c` for `.` over [`DOC`].

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// A recursive `def`, so that the machine takes a program for its first reason too.
const R: &str = "def r: if false then r else . end; r | ";

/// The one document the input file and standard input hold, and the literal a row starts from.
const DOC: &str = "{\"a\":1,\"b\":2}\n";
const LITERAL: &str = "{\"a\":1,\"b\":2} as ";

/// How a run reads its input.
#[derive(Clone, Copy, Debug)]
enum Shape {
    Null,
    File,
    Stdin,
}

/// `(stdout, stderr, exit, routing decisions)` of `succinctly jq -c <filter>` in `shape`.
fn run(filter: &str, shape: Shape, dir: &Path) -> Result<(String, String, i32, String)> {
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
            command
        },
        matches!(shape, Shape::Stdin).then_some(DOC.as_bytes()),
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

/// `(filter after `{"a":1,"b":2} as `, jq 1.7.1's stdout, whether it raised)`. A row that raised
/// answered `Cannot index object with number` (exit 5), the last alternative's own error.
const ROWS: &[(&str, &str, bool)] = &[
    // The issue's three rows.
    (r#"{(("b" // "a")): $v} ?// [$v] | $v"#, "2\n1\n", false),
    (
        r#"{(("b","a") // "z"): $v} ?// [$v] | $v"#,
        "2\n1\nnull\n",
        false,
    ),
    (
        r#"{(reduce ("a","b") as $k (""; $k)): $v} ?// [$v] | $v"#,
        "",
        true,
    ),
    // `foreach`: the state is `null` after the first item.
    (
        r#"{(foreach ("b","a") as $k (""; $k; .)): $v} ?// [$v] | $v"#,
        "2\n1\n",
        false,
    ),
    (
        r#"{(foreach ("a","b") as $k ("z"; $k; $k)): $v} ?// [$v] | $v"#,
        "1\n2\n",
        false,
    ),
    // Two alternatives before the last, and a falsy left side.
    (
        r#"{(("b" // "a")): $v} ?// {(("a" // "b")): $v} ?// [$v] | $v"#,
        "2\n1\n",
        false,
    ),
    (r#"{((null // "a")): $v} ?// [$v] | $v"#, "1\n", false),
    // An error after the binding resumes at the next alternative, whose own error is the answer.
    (
        r#"{(("b" // "a")): $v} ?// [$v] | if $v == 2 then error("e") else $v end"#,
        "",
        true,
    ),
    // A nested chain in the key: its last alternative stores as `STOREVN` too.
    (
        r#"{(({"x":1} as {x: $p} ?// [$p] | ("b" // "a"))): $v} ?// [$v] | $v"#,
        "2\n1\n",
        false,
    ),
    // Not reached by the rewrite: the last alternative, a lone pattern, and what jq parses as a
    // closure (an operand, an interpolation part, an argument).
    (r#"[$v] ?// {(("b" // "a")): $v} | $v"#, "2\n", false),
    (r#"{(("b" // "a")): $v} | $v"#, "2\n", false),
    (r#"{(first("b","a")): $v} ?// [$v] | $v"#, "2\n", false),
    (r#"{((last("b" // "a"))): $v} ?// [$v] | $v"#, "2\n", false),
    (r#"{(("b" // "a") + ""): $v} ?// [$v] | $v"#, "2\n", false),
    (r#"{("\(("b" // "a"))"): $v} ?// [$v] | $v"#, "2\n", false),
    (
        r#"{(if ("b" // "a") == "b" then "a" else "b" end): $v} ?// [$v] | $v"#,
        "1\n",
        false,
    ),
    // In the block too: the text after a `def`, the value of `+=` and `//=`, and the stages after
    // a `sort_by`. The path of `=` is a closure.
    (
        r#"{(def f: 1; ("b" // "a")): $v} ?// [$v] | $v"#,
        "2\n1\n",
        false,
    ),
    (
        r#"{(({} | .k += ("b" // "a") | .k)): $v} ?// [$v] | $v"#,
        "2\n1\n",
        false,
    ),
    (
        r#"{((null | . //= ("b" // "a"))): $v} ?// [$v] | $v"#,
        "2\n1\n",
        false,
    ),
    (
        r#"{((["a","b"] | sort_by(.) | .[1] // "a")): $v} ?// [$v] | $v"#,
        "2\n1\n",
        false,
    ),
    (
        r#"{(({} | .k = ("b" // "a") | .k)): $v} ?// [$v] | $v"#,
        "2\n",
        false,
    ),
    // A `[...]` is the same block: its `//` is rewritten, but the collector's own store is not
    // read after a backtrack.
    (
        r#"{(([("b" // "a")] | .[0])): $v} ?// [$v] | $v"#,
        "2\n",
        false,
    ),
];

/// Rows that read their own source: `(whole filter, jq 1.7.1's stdout)`.
const OWN: &[(&str, &str)] = &[
    (
        r#"({"a":1,"b":2},[3,4]) as {(("b" // "a")): $v} ?// [$v] | [$v]"#,
        "[2]\n[1]\n[3]\n",
    ),
    (
        r#"[foreach ({"a":1,"b":2},[3]) as {(("b" // "a")): $v} ?// [$v] (0; .+1; [$v,.])]"#,
        "[[2,1],[1,2],[3,3]]\n",
    ),
    (
        r#"reduce ({"a":1,"b":2},[3]) as {(("b" // "a")): $v} ?// [$v] (0; . + $v)"#,
        "6\n",
    ),
];

/// Every row answers as jq 1.7.1 does, on `-n`, an input file and standard input, as written and
/// under a recursive `def`; a row with such a key is decided to go to the machine.
#[test]
fn a_fork_in_a_key_of_an_alternative_answers_as_jq_8309() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut wrong = Vec::new();
    for &(body, want, raised) in ROWS {
        for wrap in ["", R] {
            for shape in [Shape::Null, Shape::File, Shape::Stdin] {
                let filter = match shape {
                    Shape::Null => format!("{wrap}{LITERAL}{body}"),
                    Shape::File | Shape::Stdin => format!("{wrap}. as {body}"),
                };
                let (stdout, stderr, exit, _) = run(&filter, shape, dir.path())?;
                let ok = stdout == want
                    && if raised {
                        exit == 5 && stderr.contains("Cannot index object with number")
                    } else {
                        exit == 0 && stderr.is_empty()
                    };
                if !ok {
                    wrong.push(format!(
                        "{filter} ({shape:?}): want {want:?} (raised: {raised}), got {stdout:?} {stderr:?} {exit}"
                    ));
                }
            }
        }
    }
    for &(filter, want) in OWN {
        for wrap in ["", R] {
            let filter = format!("{wrap}{filter}");
            let (stdout, stderr, exit, _) = run(&filter, Shape::Null, dir.path())?;
            if (stdout.as_str(), stderr.as_str(), exit) != (want, "", 0) {
                wrong.push(format!(
                    "{filter}: want {want:?}, got {stdout:?} {stderr:?} {exit}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The router takes a chain with a `//`, `reduce` or `foreach` in a key of an alternative but the
/// last, and leaves the neighbours (the last alternative, a lone pattern) on their route.
#[test]
fn only_a_fork_in_a_key_before_the_last_alternative_takes_the_machine_8309() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (body, route) in [
        (r#"{(("b" // "a")): $v} ?// [$v] | $v"#, "taken\n"),
        (
            r#"{(reduce ("a","b") as $k (""; $k)): $v} ?// [$v] | $v"#,
            "taken\n",
        ),
        (
            r#"{(foreach ("b","a") as $k (""; $k; .)): $v} ?// [$v] | $v"#,
            "taken\n",
        ),
        (r#"[$v] ?// {(("b" // "a")): $v} | $v"#, "declined\n"),
        (r#"{(("b" // "a")): $v} | $v"#, "declined\n"),
        (r#"{(first("b","a")): $v} ?// [$v] | $v"#, "declined\n"),
    ] {
        let filter = format!("{LITERAL}{body}");
        let (_, _, _, routes) = run(&filter, Shape::Null, dir.path())?;
        assert_eq!(routes, route, "{filter}");
    }
    Ok(())
}
