//! #7977 step 9: a program the call machine runs reads a large document through its semi-index,
//! where it materialized the whole document first. A leaf over a node runs on the shipped
//! evaluator, and a node is materialized only where an operator, a constructor, a write or an
//! `Interp` leaf reads it. A program that reaches a path form, and a document under 4,096 nodes,
//! are materialized as before.
//!
//! Each row's expected output was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c` over
//! [`document`]'s text. Each is checked with the switch unset, against the document log
//! (`SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG`, one `document` line per run over a document),
//! and with it off.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// `{"users": [...400 records...], "meta": {...}}`: 7,607 nodes, over the 4,096 a run over a
/// document needs. Each record holds the number spellings a materialized copy would have to keep
/// (`1.0`, `1e2`, a literal past a double's precision), a flag that is `true`, `null` or `false`,
/// and a two-element array.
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
    format!(r#"{{"users":[{}],"meta":{{"k":"v"}}}}"#, users.join(",")) + "\n"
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

const F: &str = "def f($n): if $n <= 0 then . else f($n - 1) end; ";
const S: &str = r#"def s: if type == "object" then (.id // 0) elif type == "array" then (map(s) | add) else 0 end; "#;

/// Every row reads the document through its index on the machine, answers as jq 1.7.1 does, and
/// answers the same with the switch off. Between them the rows hand the machine's own
/// instructions a node: a jump (`select(.flag)`), a destructuring index, an object constructor,
/// an operator, an error payload, `setpath`'s input, a computed index and its optional form, an
/// accumulator, `.[]?` over scalars, a leaf reading a variable that holds a node, a regex leaf,
/// a leaf that never reads its input, and a program output that is a node.
#[test]
fn a_routed_program_reads_a_large_document_through_its_index_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("users.json");
    std::fs::write(&file, document())?;
    let rows: &[(String, &str)] = &[
        // The old draft's read-only walk (#7957), which materialized the document: the root is
        // an object, so it reads one member.
        (format!("{S}s"), "0\n"),
        (format!("{S}.users | s"), "79800\n"),
        (
            format!("{F}[.users[] | f(1) | select(.flag) | .id] | length"),
            "134\n",
        ),
        (
            format!("{F}.users[1] | f(2)"),
            "{\"id\":1,\"name\":\"u1\",\"score\":37,\"flag\":null,\"n\":1.0,\"big\":100000000000000000001,\"e\":1E+2,\"tags\":[\"a\",\"b1\"]}\n",
        ),
        (
            format!("{F}[.users[] | f(0) as {{id: $i, tags: [$a, $b]}} | [$i, $b]] | .[0:3]"),
            "[[0,\"b0\"],[1,\"b1\"],[2,\"b2\"]]\n",
        ),
        (
            format!("{F}.users[] | f(0) | {{i: .id, s: (.score | f(1))}} | select(.i == 5)"),
            "{\"i\":5,\"s\":185}\n",
        ),
        (
            format!("{F}[.users[] | (.score | f(0)) + .id] | add"),
            "281400\n",
        ),
        (
            format!("{F}try error(.users[2] | f(0)) catch .name"),
            "\"u2\"\n",
        ),
        (
            format!("{F}.users[3] | f(0) | setpath([\"id\"]; 9 | f(0)) | [.id, .name]"),
            "[9,\"u3\"]\n",
        ),
        (
            format!("{F}[.users[0:4][] as $u | f(0) | .users[$u.id].name]"),
            "[\"u0\",\"u1\",\"u2\",\"u3\"]\n",
        ),
        (
            format!("{F}[.users[] | .name | f(0) | test(\"1$\")] | map(select(.)) | length"),
            "40\n",
        ),
        (format!("{F}[.users[] | f(0) | .tags] | length"), "400\n"),
        (format!("{F}.users[0] | f(0) | 1 + 2"), "3\n"),
        (format!("{F}[.users[0][] | f(0) | .[]?] | length"), "2\n"),
        (
            format!("{F}.users[0] | .[(\"na\" + \"me\") | f(0)]"),
            "\"u0\"\n",
        ),
        (
            format!("{F}[.users[] | .tags | .[1 | f(0)]?] | length"),
            "400\n",
        ),
        (
            format!("{F}first(.users[] | f(0) | select(.score > 900)) | .id"),
            "25\n",
        ),
    ];
    for (program, want) in rows {
        let (out, err, code, runs) = run(program, &file, false, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*want, "", 0),
            "{program}"
        );
        assert_eq!(runs, 1, "not run over the document: {program}");
        let (out, err, code, runs) = run(program, &file, true, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*want, "", 0),
            "off: {program}"
        );
        assert_eq!(runs, 0, "off: {program}");
    }
    Ok(())
}

/// What still materializes its document: a program that reaches a path form (one can ask a value's
/// identity, which a node does not have as jq's one tree does), and a document under 4,096 nodes.
/// Both answer as jq 1.7.1 does.
#[test]
fn a_path_form_or_a_small_document_is_materialized_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("users.json");
    std::fs::write(&file, document())?;
    let small = dir.path().join("small.json");
    std::fs::write(&small, "{\"users\":[{\"id\":1},{\"id\":2}]}\n")?;
    for (program, file, want) in [
        (format!("{F}[paths] | length"), &file, "4403\n"),
        // A native path leaf (#8248) is a path form too: its paths name the value it is handed.
        (format!("{F}[path(..)] | length"), &file, "4404\n"),
        (
            format!("{F}del(.users[0]) | .users | length"),
            &file,
            "399\n",
        ),
        (format!("{S}.users | s"), &small, "3\n"),
    ] {
        let (out, err, code, runs) = run(&program, file, false, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert_eq!(runs, 0, "{program}");
    }
    Ok(())
}

/// `.[]?` over a scalar the semi-index holds but cannot decode raises the parse error, as the
/// shipped `.[]?` does and as jq rejects the document, rather than answering nothing: the machine
/// asks the scalar to decode before it drops the iteration's own error.
#[test]
fn an_optional_iterate_over_an_undecodable_scalar_raises_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("bad.json");
    let doc = document().replacen("\"n\":1.0", "\"n\":[tru]", 1);
    std::fs::write(&file, doc)?;
    let program = format!("{F}[.users[0][] | f(0) | .[]? | .[]?] | length");
    let on = run(&program, &file, false, dir.path())?;
    let off = run(&program, &file, true, dir.path())?;
    assert_eq!(on.2, 5, "{on:?}");
    assert!(on.1.contains("Invalid literal"), "{on:?}");
    assert_eq!(
        (on.0.as_str(), on.1.as_str(), on.2),
        (off.0.as_str(), off.1.as_str(), off.2)
    );
    assert_eq!(on.3, 1);
    Ok(())
}

/// `(stdout, stderr, exit)` of `succinctly jq -c <filter> <file>` with the machine's memory limit
/// set to `limit` bytes (the switch unset).
fn run_limited(filter: &str, file: &Path, limit: &str) -> Result<(String, String, i32)> {
    let (output, exit) = spawn_with_signal_retry(
        || {
            let mut command = Command::new(succinctly_bin());
            command
                .arg("jq")
                .arg("-c")
                .arg(filter)
                .arg(file)
                .env("LC_ALL", "C")
                .env("SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT", limit)
                .env_remove(SWITCH);
            command
        },
        None,
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
    ))
}

/// A node the run reads many times is promoted once and shared (#8251 review): collecting one
/// 2,000-member object 3,000 times, alone or inside an object a leaf builds, holds it once. Before
/// the fix each read copied it, about 1.3 GB and 0.7 GB, and under a 100 MB memory limit both were
/// refused where jq 1.7.1, `SUCCINCTLY_CALL_MACHINE=0` (the first) and the materializing machine
/// answer `3000`.
#[test]
fn a_node_read_many_times_is_held_once_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("settings.json");
    let users: Vec<String> = (0..3000).map(|i| format!(r#"{{"id":{i}}}"#)).collect();
    let settings: Vec<String> = (0..2000).map(|i| format!(r#""k{i}":{i}"#)).collect();
    std::fs::write(
        &file,
        format!(
            r#"{{"users":[{}],"settings":{{{}}}}}"#,
            users.join(","),
            settings.join(",")
        ) + "\n",
    )?;
    let d = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    for program in [
        format!("{d}[.users[] as $u | .settings | d(0)] | length"),
        format!("{d}[.users[] as $u | {{id: $u.id, settings: .settings}} | d(0)] | length"),
    ] {
        let (out, err, code) = run_limited(&program, &file, "100000000")?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("3000\n", "", 0),
            "{program}"
        );
        let (.., runs) = run(&program, &file, false, dir.path())?;
        assert_eq!(runs, 1, "not run over the document: {program}");
    }
    Ok(())
}

/// What a run over a document promotes it decodes whole, as materializing does: a malformed
/// element an accumulator collects is rejected as jq 1.7.1 rejects the document, where
/// `SUCCINCTLY_CALL_MACHINE=0`, which never decodes it, answers `5002`.
#[test]
fn a_promoted_malformed_value_is_rejected_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("mal.json");
    let numbers: Vec<String> = (0..5000).map(|i| i.to_string()).collect();
    std::fs::write(&file, format!("[{},[1 2],3]\n", numbers.join(",")))?;
    let program = "def d($n): if $n <= 0 then . else d($n - 1) end; [.[] | d(0)] | length";
    let (out, err, code, runs) = run(program, &file, false, dir.path())?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        (
            "",
            "jq: parse error: Expected separator between values at line 1, column 23896\n",
            5
        )
    );
    assert_eq!(runs, 1);
    let (out, _, code, _) = run(program, &file, true, dir.path())?;
    assert_eq!((out.as_str(), code), ("5002\n", 0));
    Ok(())
}

/// Every level of a chain collected holds the document once (#8251's review): a node read after
/// the node holding it, or before it, is shared with that node's one copy. Collecting each of 120
/// levels, each holding a 500-number array, held about 300 MB when each read copied its subtree,
/// and is refused under a 100 MB memory limit then, where jq 1.7.1 and the materializing machine
/// answer in about 10 MB. Both orders: the parent read first, and the deepest level first.
#[test]
fn a_chain_collected_level_by_level_is_held_once_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("chain.json");
    let p: Vec<String> = (0..500).map(|i| i.to_string()).collect();
    let mut doc = String::from("null");
    for _ in 0..120 {
        doc = format!(r#"{{"p":[{}],"a":{doc}}}"#, p.join(","));
    }
    std::fs::write(&file, doc + "\n")?;
    for program in [
        "def w: ., (.a | select(. != null) | w); [w] | length",
        "def w: (.a | select(. != null) | w), .; [w] | length",
    ] {
        let (out, err, code) = run_limited(program, &file, "100000000")?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("120\n", "", 0),
            "{program}"
        );
        let (.., runs) = run(program, &file, false, dir.path())?;
        assert_eq!(runs, 1, "not run over the document: {program}");
    }
    Ok(())
}

/// A slice of a node is a view of the node's promoted array, as an owned slice is (#8251 review):
/// slicing 4,999 of 5,000 numbers 3,000 times holds the array once. Taken on the shipped evaluator
/// over the node, each slice decoded its range into an array of its own, about 0.5 GB, refused
/// under a 100 MB memory limit where jq 1.7.1 and `SUCCINCTLY_CALL_MACHINE=0` answer `14997000`.
#[test]
fn a_slice_of_a_node_shares_its_elements_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("numbers.json");
    let c: Vec<String> = (0..5000).map(|i| i.to_string()).collect();
    std::fs::write(&file, format!("{{\"a\":1,\"c\":[{}]}}\n", c.join(",")))?;
    let program = "def d($n): if $n <= 0 then . else d($n - 1) end; \
                   [range(3000) as $i | .c[1:5000] | d(0)] | map(length) | add";
    let (out, err, code) = run_limited(program, &file, "100000000")?;
    assert_eq!((out.as_str(), err.as_str(), code), ("14997000\n", "", 0));
    let (.., runs) = run(program, &file, false, dir.path())?;
    assert_eq!(runs, 1, "not run over the document");
    Ok(())
}

/// A run that materializes more of the document than the document holds materializes the whole
/// of it once, and reads every node as its value from then on (#8251's review): a loop reversing
/// the same 5,000-number array is answered as before. Over a document that also holds a malformed
/// value elsewhere the switch finds the root does not decode and the run stays lazy, so one pass
/// and five answer as `SUCCINCTLY_CALL_MACHINE=0` does: whether a run rejects never depends on how
/// many times it loops.
#[test]
fn a_part_read_again_and_again_materializes_the_document_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let numbers: Vec<String> = (0..5000).map(|i| i.to_string()).collect();
    let good = dir.path().join("good.json");
    std::fs::write(
        &good,
        format!("{{\"a\":[1,2],\"c\":[{}]}}\n", numbers.join(",")),
    )?;
    let bad = dir.path().join("bad.json");
    std::fs::write(
        &bad,
        format!("{{\"a\":[1 2],\"c\":[{}]}}\n", numbers.join(",")),
    )?;
    let loop5 = "def d($n): if $n <= 0 then . else d($n - 1) end; \
                 [range(5) as $i | .c | reverse | d(0)] | map(.[0]) | add";
    let once = "def d($n): if $n <= 0 then . else d($n - 1) end; \
                [range(1) as $i | .c | reverse | d(0)] | map(.[0]) | add";
    let (out, err, code, runs) = run(loop5, &good, false, dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("24995\n", "", 0));
    assert_eq!(runs, 1, "not run over the document");
    for (program, want) in [(loop5, "24995\n"), (once, "4999\n")] {
        let on = run(program, &bad, false, dir.path())?;
        let off = run(program, &bad, true, dir.path())?;
        assert_eq!(
            (on.0.as_str(), on.1.as_str(), on.2),
            (want, "", 0),
            "{program}"
        );
        assert_eq!((on.0, on.1, on.2), (off.0, off.1, off.2), "{program}");
    }
    Ok(())
}

/// `succinctly jq -c <args...>` (stdout, stderr, exit), with the switch unset or `=0`.
fn run_args(args: &[&str], off: bool) -> Result<(String, String, i32)> {
    let (output, exit) = spawn_with_signal_retry(
        || {
            let mut command = Command::new(succinctly_bin());
            command.arg("jq").arg("-c").args(args).env("LC_ALL", "C");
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
    ))
}

/// The switch never raises (#8251's review): over a document with a malformed value the program
/// never reads, a run that passes the budget printed part of its answer and then the parse error
/// (64 of 3,000 ids; 20,000 of 30,000 numbers; 12,000 of 18,000 over `--slurp`), depending on how
/// far it got. It now answers in full, as `SUCCINCTLY_CALL_MACHINE=0` does. jq 1.7.1 rejects each
/// document before running (`docs/compliance/jq/limitations.md`).
#[test]
fn the_switch_over_a_malformed_document_never_raises_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let d = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    let users: Vec<String> = (0..3000)
        .map(|i| format!("{{\"id\":{i},\"t\":[1,2]}}"))
        .collect();
    let sw4 = dir.path().join("sw4.json");
    std::fs::write(
        &sw4,
        format!(
            "{{\"users\":[{}],\"bad\":{{\"x\":tru}}}}\n",
            users.join(",")
        ),
    )?;
    let numbers: Vec<String> = (0..10000).map(|i| i.to_string()).collect();
    let sw1 = dir.path().join("sw1.json");
    std::fs::write(
        &sw1,
        format!("{{\"a\":[{}],\"bad\":[1 2]}}\n", numbers.join(",")),
    )?;
    let big = dir.path().join("s_big.json");
    std::fs::write(&big, format!("[{}]\n", numbers[..6000].join(", ")))?;
    let bad = dir.path().join("s_bad.json");
    std::fs::write(&bad, "[1 2]\n")?;
    let ids: String = (0..3000).map(|i| format!("{i}\n")).collect();
    let a: String = (0..10000).map(|i| format!("{i}\n")).collect();
    let thrice = a.repeat(3);
    let slurped: String = (0..6000)
        .map(|i| format!("{i}\n"))
        .collect::<String>()
        .repeat(3);
    let p_sw4 = format!("{d}.users[] | d(0) | select(.t == [1,2]) | .id");
    let p_sw1 = format!("{d}range(3) as $r | .a[] | d(0)");
    let p_slurp = format!("{d}range(3) as $r | .[0][] | d(0)");
    let (sw4, sw1, big, bad) = (
        sw4.to_str().unwrap_or_default(),
        sw1.to_str().unwrap_or_default(),
        big.to_str().unwrap_or_default(),
        bad.to_str().unwrap_or_default(),
    );
    for (args, want) in [
        (vec![p_sw4.as_str(), sw4], ids),
        (vec![p_sw1.as_str(), sw1], thrice),
        (vec!["--slurp", p_slurp.as_str(), big, bad], slurped),
    ] {
        let on = run_args(&args, false)?;
        assert_eq!(
            (on.0.as_str(), on.1.as_str(), on.2),
            (want.as_str(), "", 0),
            "{args:?}"
        );
        let off = run_args(&args, true)?;
        assert_eq!((on.0, on.1, on.2), (off.0, off.1, off.2), "{args:?}");
    }
    Ok(())
}

/// A run that stays lazy on a document that does not decode copies what it reads as the shipped
/// route does (#8251's review): over 20,000 records and a malformed member the program never
/// reads, copying each record answers as `SUCCINCTLY_CALL_MACHINE=0` does. The memo kept
/// registering every record before, scanned per copy: 8.2G instructions, 4x per doubling, where
/// `=0` takes 0.3G.
#[test]
fn a_lazy_run_over_a_malformed_document_copies_as_the_shipped_route_8251() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("q_bad.json");
    let records: Vec<String> = (0..20000)
        .map(|i| format!("{{\"id\":{i},\"t\":[1,2]}}"))
        .collect();
    std::fs::write(
        &file,
        format!(
            "{{\"users\":[{}],\"bad\":{{\"x\":tru}}}}\n",
            records.join(",")
        ),
    )?;
    let program =
        "def d($n): if $n <= 0 then . else d($n - 1) end; [.users[] | d(0) | . + {}] | length";
    let (out, err, code, runs) = run(program, &file, false, dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("20000\n", "", 0));
    assert_eq!(runs, 1, "not run over the document");
    let off = run(program, &file, true, dir.path())?;
    assert_eq!((off.0.as_str(), off.2), ("20000\n", 0));
    Ok(())
}

/// The lines of the document log a run with the switch unset wrote (`document`, `switched`),
/// with its stdout.
fn run_logged(filter: &str, file: &Path, dir: &Path) -> Result<(String, Vec<String>)> {
    let log = dir.join("switch.log");
    let (output, _) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .arg("jq")
                .arg("-c")
                .arg(filter)
                .arg(file)
                .env("LC_ALL", "C")
                .env(DOCUMENT_LOG, &log)
                .env_remove(SWITCH);
            command
        },
        None,
    )?;
    let lines = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect();
    Ok((String::from_utf8(output.stdout)?, lines))
}

/// A run that reads a share of the document through its index materializes it and runs as the
/// materializing machine does (#8251's review, `READ_PERMILLE`): a walk of every node switches
/// (the document log says `switched`), and the acceptance walk, which reads two nodes, and a
/// `first` down the records, which reads a few, do not. Each answers as
/// `SUCCINCTLY_CALL_MACHINE=0` does.
#[test]
fn a_walk_of_every_node_switches_and_a_sparse_one_does_not_8251() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("users.json");
    std::fs::write(&file, document())?;
    for (program, switches) in [
        (
            r#"def s: if type == "object" or type == "array" then ([.[] | s] | add) // 0 elif type == "number" then . else 1 end; s"#,
            true,
        ),
        (
            r#"def s: if type == "object" then (.id // 0) elif type == "array" then (map(s) | add) else 0 end; .users | s"#,
            true,
        ),
        (
            r#"def s: if type == "object" then (.id // 0) elif type == "array" then (map(s) | add) else 0 end; s"#,
            false,
        ),
        (
            r#"def f: if type == "array" then first(.[] | f) elif type == "object" then (.users // .) | (if type == "array" then f else . end) else . end; f | .id"#,
            false,
        ),
    ] {
        let (out, log) = run_logged(program, &file, dir.path())?;
        assert_eq!(
            log.first().map(String::as_str),
            Some("document"),
            "{program}"
        );
        assert_eq!(log.iter().any(|l| l == "switched"), switches, "{program}");
        let off = run(program, &file, true, dir.path())?;
        assert_eq!(out, off.0, "{program}");
    }
    Ok(())
}
