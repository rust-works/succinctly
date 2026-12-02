//! #8296: with a recursive `def` in scope, `walk`, `[tostream]`, `pick` and a `setpath` fold over
//! `paths(f)` ran 12-35% slower on the call machine than on the shipped route. A native path leaf
//! (#8248) ran on the machine's materialized document, which the existing evaluator wrote out and
//! indexed again before running the builtin on a cursor. A program whose path forms are all native
//! leaves that build from their input (`walk`, `tostream`, `pick`, `map_values`, the `*_entries`)
//! now reads its document through the index (#7977 step 9), and each such leaf runs on the shipped
//! evaluator over the node, as `SUCCINCTLY_CALL_MACHINE=0` runs it; a `reduce` over `paths(f)`
//! whose body calls no `def` is one such leaf, folding each path as it is produced. `[paths]` and
//! `del` keep the materialized document, where the machine was already the faster.
//!
//! Each row's expected output was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c` over
//! [`document`]'s text. Each is checked with the switch unset (one run over the document in the
//! document log, `SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG`, where a row the machine
//! materializes for has none) and with it `0`.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// `{"users": [...400 records...], "meta": {...}}`: 4,404 paths, over the 4,096 nodes a run over
/// a document needs, with number spellings a materialized copy keeps (`1.0`, `1e2`, a literal
/// past a double's precision).
fn document() -> String {
    let users: Vec<String> = (0..400)
        .map(|i| {
            let flag = ["true", "null", "false"][i % 3];
            format!(
                r#"{{"id":{i},"name":"u{i}","score":{},"flag":{flag},"n":1.0,"big":100000000000000000001,"e":1e2,"tags":["a","b{}"]}}"#,
                (i * 37) % 1000,
                i % 5
            )
        })
        .collect();
    format!(
        r#"{{"users":[{}],"meta":{{"k":"v","w":"x"}}}}"#,
        users.join(",")
    ) + "\n"
}

/// `(stdout, stderr, exit, runs over a document)` of `succinctly jq -c <filter> <file>`, with the
/// switch unset (`off: false`) or `=0`.
fn run(filter: &str, file: &Path, off: bool, dir: &Path) -> Result<(String, String, i32, usize)> {
    let log = dir.join("documents.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .arg("jq")
                .arg("-c")
                .arg(filter)
                .arg(file)
                .env("LC_ALL", "C")
                .env(DOCUMENT_LOG, &log);
            if off {
                command.env(SWITCH, "0");
            } else {
                command.env_remove(SWITCH);
            }
            command
        },
        None,
    )?;
    let runs = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == "document")
        .count();
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        runs,
    ))
}

const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// Check each `(program, jq's stdout, runs over the document)` with the switch unset and `0`.
fn check(rows: &[(&str, &str, usize)]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("users.json");
    std::fs::write(&file, document())?;
    for &(body, want, over) in rows {
        let filter = format!("{D}{body}");
        let (out, err, code, runs) = run(&filter, &file, false, dir.path())?;
        assert_eq!((out.as_str(), err.as_str(), code), (want, "", 0), "{body}");
        assert_eq!(runs, over, "runs over the document: {body}");
        let (out, err, code, _) = run(&filter, &file, true, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "off: {body}"
        );
    }
    Ok(())
}

/// The issue's programs (the `s8ab` set), and the native path builtins over the root and over
/// nodes inside it: every one reads the document through its index and answers as jq 1.7.1 does,
/// its number spellings kept. A `reduce` over `paths(f)` does too.
#[test]
fn native_path_builtins_read_the_document_through_its_index_8296() -> Result<()> {
    check(&[
        (
            r#"walk(if type == "number" then . + 1 else . end) | .users | length"#,
            "400\n",
            1,
        ),
        (
            "walk(.) | .users[1]",
            "{\"id\":1,\"name\":\"u1\",\"score\":37,\"flag\":null,\"n\":1.0,\"big\":100000000000000000001,\"e\":1E+2,\"tags\":[\"a\",\"b1\"]}\n",
            1,
        ),
        (
            r#"walk(if type == "number" then . + 1 else . end) | .users[2]"#,
            "{\"id\":3,\"name\":\"u2\",\"score\":75,\"flag\":false,\"n\":2,\"big\":1e+20,\"e\":101,\"tags\":[\"a\",\"b2\"]}\n",
            1,
        ),
        ("[tostream] | length", "4405\n", 1),
        (
            "[tostream] | .[0:3]",
            "[[[\"users\",0,\"id\"],0],[[\"users\",0,\"name\"],\"u0\"],[[\"users\",0,\"score\"],0]]\n",
            1,
        ),
        // A path generator alone and `del` keep the materialized document: their bridge beat the
        // shipped route.
        ("[paths] | length", "4404\n", 0),
        (
            r#"[paths(type == "number")] | .[0:2]"#,
            "[[\"users\",0,\"id\"],[\"users\",0,\"score\"]]\n",
            0,
        ),
        ("pick(.users[].id) | .users | length", "400\n", 1),
        (
            "pick(.users[1].tags[1])",
            "{\"users\":[null,{\"tags\":[null,\"b1\"]}]}\n",
            1,
        ),
        (
            "del(.users[] | select(.score > 500)) | .users | length",
            "196\n",
            0,
        ),
        (
            r#"reduce paths(type == "number") as $p (.; setpath($p; 1)) | .users[0]"#,
            "{\"id\":1,\"name\":\"u0\",\"score\":1,\"flag\":true,\"n\":1,\"big\":1,\"e\":1,\"tags\":[\"a\",\"b0\"]}\n",
            1,
        ),
        (
            ".users[0] | to_entries | .[0:2]",
            "[{\"key\":\"id\",\"value\":0},{\"key\":\"name\",\"value\":\"u0\"}]\n",
            1,
        ),
        (
            ".meta | with_entries(.value |= ascii_upcase)",
            "{\"k\":\"V\",\"w\":\"X\"}\n",
            1,
        ),
        ("[.users[] | walk(.)] | length", "400\n", 1),
        ("[.users[0:3][] | [tostream] | length]", "[11,11,11]\n", 1),
        // A path form the machine runs itself (an `|=` whose update calls a `def`): the document
        // is materialized, as before.
        (
            ".users |= map(map_values(d(0))) | .users[3]",
            "{\"id\":3,\"name\":\"u3\",\"score\":111,\"flag\":true,\"n\":1.0,\"big\":100000000000000000001,\"e\":1E+2,\"tags\":[\"a\",\"b3\"]}\n",
            0,
        ),
    ])
}

/// #8296's review: a `reduce` over a path generator is one native leaf only where the rest of it
/// is what a leaf may hold. A `?//` in its init has its alternatives retried by an error raised
/// after the fold's output (here the `error("x")` that follows), which a leaf, run to its end
/// first, cannot; and a generator in its init that a consumer outside stops (`limit`, `first`)
/// would be run to its end by a leaf, a billion arrays of ten thousand numbers. Each row answers
/// as jq 1.7.1 does, small and quickly, with the switch unset and `0`.
#[test]
fn a_fold_holding_what_no_leaf_may_runs_on_the_machine_8296() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("small.json");
    std::fs::write(
        &file,
        "{\"a\":1,\"b\":[1,{\"c\":2},[]],\"e\":{},\"f\":null,\"g\":\"s\"}\n",
    )?;
    for (body, want) in [
        (
            r#"(reduce paths as $p ((.b as [$a] ?// $a | $a); .)) | if type=="number" then error("x") else . end"#,
            "[1,{\"c\":2},[]]\n",
        ),
        (
            r#"(reduce paths(type=="number") as $p ((.b as [$a] ?// $a | $a); .)) | if type=="number" then error("x") else . end"#,
            "[1,{\"c\":2},[]]\n",
        ),
        (
            r#"try ((reduce paths as $p ((.b as [$a] ?// $a | $a); .)) | if type=="number" then error("x") else . end) catch ."#,
            "[1,{\"c\":2},[]]\n",
        ),
        (
            "[limit(2; reduce paths as $p (range(1e9) | [range(10000)]; .)) | length]",
            "[10000,10000]\n",
        ),
        (
            "first(reduce paths as $p (range(1;infinite) | [range(1000)]; .)) | length",
            "1000\n",
        ),
    ] {
        let filter = format!("{D}{body}");
        for off in [false, true] {
            let (out, err, code, _) = run(&filter, &file, off, dir.path())?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                (want, "", 0),
                "off={off}: {body}"
            );
        }
    }
    Ok(())
}
