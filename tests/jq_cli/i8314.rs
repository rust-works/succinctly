//! #8314 / #8611 (Decision D2-b): a jq-mode program with a recursive `def` that also reads one of
//! succinctly's position or metadata extensions (`key`, `parent`, `parent(n)`, bare `path`,
//! `line`, `column`, `document_index`, `file_index`, `filename`, the YAML metadata builtins,
//! `at_offset`, `at_position`) runs directly on the call machine (#7977, ADR-0032).
//!
//! Under Decision D2-b (#8611), BOTH the call machine (`DocVal::Pos` + `Insn::Ext`) and the
//! shipped route enforce one unified position rule in jq mode:
//! - A document node answers its own `key`, `path`, `parent`, `line`, `column`, and metadata.
//! - A step of navigation extends its input's position (whether from the document or a value the
//!   program built).
//! - A value-preserving stage (`select`, type filters, `if`, `try` body, `?`, `,`, `//`, `first`,
//!   `last`, `limit`, `nth`, `skip`, `debug`, `stderr`, variable reads, `def` calls, fold/loop
//!   state threading) hands its input's position on unchanged.
//! - Anything that computes a value starts a new root (`key` and `parent` empty, `path` `[]`,
//!   `line` `0`, `column` `0`, `at_offset`/`at_position` raising `"requires document cursor
//!   context"`).
//!
//! With this unified rule, every row below runs on the call machine with zero give-backs (the
//! only remaining extension decline is a program that also uses a path-form builtin `path(f)` /
//! `del(...)` / assignment, where the machine materializes the document). Each non-deep row is
//! checked across `Arm::Machine`, `Arm::Nodes` (`NODES=0`), and `Arm::Shipped` (call machine off),
//! pinning exact parity between the call machine and the shipped route.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{run_jq_shipped, spawn_with_signal_retry, succinctly_bin};

const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const DOCUMENTS: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";
const NODES: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";

/// How a run is switched: the machine as it is, the machine reading every document through its
/// index however small (`NODES=0`), or the shipped route with the call machine turned off via
/// [`run_jq_shipped`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum Arm {
    Machine,
    Nodes,
    Shipped,
}

/// Where the machine arm's answer comes from: the machine itself (with zero give-backs) or the
/// shipped route after the compiler declined the program.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    Machine,
    Declined,
}

/// What one run printed: `(stdout, stderr, exit, decisions, documents)`, the last two the decision
/// log's and the document log's lines.
type Ran = (String, String, i32, Vec<String>, Vec<String>);

/// `succinctly jq -c <options> <program> <files>` in `dir`, `args` holding both (an option starts
/// with `-`), with `stdin` (none when empty), switched as `arm` says.
fn run(args: &[&str], program: &str, stdin: &str, arm: Arm, dir: &Path) -> Result<Ran> {
    if arm == Arm::Shipped {
        let mut owned_args: Vec<String> = vec!["-c".to_string()];
        let (options, files): (Vec<&str>, Vec<&str>) =
            args.iter().partition(|arg| arg.starts_with('-'));
        owned_args.extend(options.into_iter().map(String::from));
        owned_args.push(program.to_string());
        owned_args.extend(
            files
                .into_iter()
                .map(|file| dir.join(file).to_string_lossy().into_owned()),
        );
        let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
        let (out, err, code) = run_jq_shipped(&arg_refs, (!stdin.is_empty()).then_some(stdin))?;
        return Ok((out, err, code, Vec::new(), Vec::new()));
    }
    let log = dir.join("decisions.log");
    let documents = dir.join("documents.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let _ = std::fs::remove_file(&documents);
            let mut command = Command::new(succinctly_bin());
            // Options before the program, file names after it.
            let (options, files): (Vec<&str>, Vec<&str>) =
                args.iter().partition(|arg| arg.starts_with('-'));
            command
                .args(["jq", "-c"])
                .args(options)
                .arg(program)
                .args(files);
            command
                .current_dir(dir)
                .env(LOG, &log)
                .env(DOCUMENTS, &documents);
            command.env_remove(NODES);
            if arm == Arm::Nodes {
                command.env(NODES, "0");
            }
            command
        },
        (!stdin.is_empty()).then_some(stdin.as_bytes()),
    )?;
    let lines = |path: &Path| -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "compiled")
            .map(String::from)
            .collect()
    };
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        lines(&log),
        lines(&documents),
    ))
}

/// One row: the arguments before the program, the program, standard input (empty: none), and the
/// shipped route's stdout, stderr and exit status, with where the machine arm answers.
type Row<'a> = (
    &'a [&'a str],
    &'a str,
    &'a str,
    &'a str,
    &'a str,
    i32,
    Route,
);

/// Two input files, `a.json` (two records) and `b.json` (one, after a blank line), in `dir`, for
/// a row that names them.
fn write_files(dir: &Path) -> Result<()> {
    std::fs::write(dir.join("a.json"), "{\"a\":{\"b\":1}}\n[2]\n")?;
    std::fs::write(dir.join("b.json"), "\n  {\"c\":[3]}\n")?;
    Ok(())
}

/// Check each row on `Machine`, `Nodes`, and `Shipped` against the Decision D2-b answer, pinning
/// exact parity between the call machine and the shipped route and verifying zero give-backs.
fn check(rows: &[Row<'_>]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    write_files(dir.path())?;
    for &(args, program, stdin, want_out, want_err, want_code, route) in rows {
        let shipped_supported = args.iter().all(|arg| *arg == "-n");
        for arm in [Arm::Machine, Arm::Nodes, Arm::Shipped] {
            if arm == Arm::Shipped && !shipped_supported {
                continue;
            }
            let (out, err, code, decisions, documents) =
                run(args, program, stdin, arm, dir.path())?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                (want_out, want_err, want_code),
                "{arm:?}: {program}"
            );
            if arm == Arm::Shipped {
                continue;
            }
            if route == Route::Declined {
                assert_eq!(decisions, ["declined"], "{arm:?}: {program}");
                assert!(documents.is_empty(), "{arm:?}: {program}: {documents:?}");
                continue;
            }
            assert_eq!(decisions, ["taken"], "{arm:?}: {program}");
            assert!(
                !documents.is_empty() && documents.iter().all(|d| d != "switched"),
                "{arm:?}: {program}: every document read through its index: {documents:?}"
            );
            assert!(
                documents.iter().all(|d| d != "given-back"),
                "{arm:?}: unexpected give-back for {program}: {documents:?}"
            );
        }
    }
    Ok(())
}

/// Each extension, read on a node a recursive `def` hands on: the shipped evaluator answers it
/// over the node, on the machine. A call-free `select`, `first(f)` or `last(f)` hands on its nodes
/// there; a type filter (`objects`) does not, and its document goes back to the shipped route.
#[test]
fn each_extension_reads_the_node_it_is_handed_on_the_machine_8314() -> Result<()> {
    check(&[
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | at_offset(9) | [line, column]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[1,7]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | at_position(1; 32) | [line, column]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[1,31]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | [document_index, line]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[0,1]\n", "", 0, Route::Machine),
        (&[], "def w: if type == \"object\" or type == \"array\" then .[] | w else [line, column] end; w", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[1,21]\n[1,31]\n[1,34]\n[1,37]\n", "", 0, Route::Machine),
        (&[], "def w: if type == \"object\" or type == \"array\" then .[] | w else [path, key] end; w", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[[\"a\",\"b\",\"b\",\"c\"],\"c\"]\n[[\"x\",0],0]\n[[\"x\",1,0],0]\n[[\"x\",1,1,0],0]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .. | objects | select(has(\"c\")) | r(1) | [key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"b\",[\"a\",\"b\",\"b\"]]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | first(.[]), last(.[]) | r(1) | [key, path, line]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[0,[\"x\",0],1]\n[1,[\"x\",1],1]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b | r(2) | key", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "\"b\"\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x[1][1] | r(2) | key", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "1\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b | r(2) | parent", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "{\"b\":{\"b\":{\"c\":3}}}\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b.b | r(2) | parent(2)", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "{\"b\":{\"b\":{\"c\":3}}}\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b.b.c | r(2) | path", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"a\",\"b\",\"b\",\"c\"]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .p.q[1] | r(2) | [line, column]", "{\n  \"p\": {\n    \"q\": [\n      10,\n      20\n    ]\n  },\n  \"r\": \"t\"\n}", "[5,7]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | [document_index, file_index]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[0,0]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | [anchor, style, line_comment, head_comment, foot_comment]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"\",\"\",\"\",\"\",\"\"]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | at_offset(9) | path", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"a\",\"b\"]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | at_position(1; 32) | path", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"x\",0]\n", "", 0, Route::Machine),
        (&[], "def w: if type == \"object\" or type == \"array\" then .[] | w else [path, key, line] end; w", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[[\"a\",\"b\",\"b\",\"c\"],\"c\",1]\n[[\"x\",0],0,1]\n[[\"x\",1,0],0,1]\n[[\"x\",1,1,0],0,1]\n", "", 0, Route::Machine),
        (&[], "def w: (.[]? | w), [key, (parent | type)]; [w]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[[\"c\",\"object\"],[\"b\",\"object\"],[\"b\",\"object\"],[\"a\",\"object\"],[0,\"array\"],[0,\"array\"],[0,\"array\"],[1,\"array\"],[1,\"array\"],[\"x\",\"object\"],[]]\n", "", 0, Route::Machine),
        (&[], "def f($n): if $n <= 0 then [key, path] else .b | f($n - 1) end; .a | f(2)", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"b\",[\"a\",\"b\",\"b\"]]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x[] | r(1) | try parent(5) catch .", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; try (.a | r(1) | at_offset(1000)) catch .", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "\"no node at offset 1000\"\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | at_offset(1000)?", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "", "", 0, Route::Machine),
    ])
}

/// `-n`'s `null`, NDJSON records, `--seq` records and `-s`'s array are each a document the machine
/// reads through its index, every node of it where the shipped route puts it (`//` hands on its
/// outputs as values there, so the NDJSON row goes back to the shipped route).
#[test]
fn every_kind_of_input_is_read_through_its_index_8314() -> Result<()> {
    check(&[
        (&["-n"], "def r(n): if n <= 0 then . else r(n - 1) end; r(2) | [line, column, document_index]", "", "[1,1,0]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | [line, column, document_index]", "{\"a\":{\"b\":1}}\n[1,2]\n\"s\"\n", "[1,1,0]\n[1,1,0]\n[1,1,0]\n", "", 0, Route::Machine),
        (&["--seq"], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | [line, column]", "\u{1e}{\"a\":1}\n\u{1e}[2]\n", "\u{1e}[1,1]\n\u{1e}[1,1]\n", "", 0, Route::Machine),
        (&["-s"], "def r(n): if n <= 0 then . else r(n - 1) end; .[1] | r(1) | [line, column]", "{\"a\":1}\n[2]\n", "[1,10]\n", "", 0, Route::Machine),
        (&["-n"], "def r(n): if n <= 0 then . else r(n - 1) end; r(2) | [key, path, line, column, document_index]", "", "[[],1,1,0]\n", "", 0, Route::Machine),
        (&["-n"], "def r(n): if n <= 0 then . else r(n - 1) end; r(2) | [parent]", "", "[]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a? // . | r(1) | [path, key, line, column, document_index]", "{\"a\":{\"b\":1}}\n[1,2]\n\"s\"\n", "[[\"a\"],\"a\",1,6,0]\n[[],1,1,0]\n[[],1,1,0]\n", "", 0, Route::Machine),
        (&["--seq"], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | [path, line, column]", "\u{1e}{\"a\":1}\n\u{1e}[2]\n", "\u{1e}[[],1,1]\n\u{1e}[[],1,1]\n", "", 0, Route::Machine),
        (&["-s"], "def r(n): if n <= 0 then . else r(n - 1) end; .[1] | r(1) | [path, key, line]", "{\"a\":1}\n[2]\n", "[[1],1,1]\n", "", 0, Route::Machine),
        (
            &["a.json", "b.json"],
            "def r(n): if n <= 0 then . else r(n - 1) end; .[]? | r(1) | [path, key, file_index]",
            "",
            "[[\"a\"],\"a\",0]\n[[0],0,0]\n[[\"c\"],\"c\",0]\n",
            "",
            0,
            Route::Machine,
        ),
        (
            &["a.json", "b.json"],
            "def r(n): if n <= 0 then . else r(n - 1) end; .[]? | r(1) | [line, column, document_index]",
            "",
            "[1,6,0]\n[1,2,0]\n[1,6,0]\n",
            "",
            0,
            Route::Machine,
        ),
    ])
}

/// Under #8611 Decision D2-b, built values (`{a: {b: 1}}`, `[.x[]]`, `[1, [2]]`, `tojson`) start
/// a new built-value root (`line` `0`, `path` `[]`), navigation extends that root (`DocVal::Pos`),
/// and `recurse(f; cond)` threads document node positions: every row runs on the call machine with
/// zero give-backs and matches the shipped route.
#[test]
fn a_position_the_machine_does_not_carry_goes_back_to_the_shipped_route_8314() -> Result<()> {
    check(&[
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; {a: {b: 1}} | .a | r(1) | .b | [key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"b\",[\"a\",\"b\"]]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b | tojson | r(1) | [key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[[]]\n", "", 0, Route::Machine),
        // D2-b: `[.x[]]` starts a new built-value root, so `.[1]` has path `[1]` and `line` 0 (was `["x",1]`, line 1).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; [.x[]] | .[1] | r(1) | [key, path, line]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[1,[1],0]\n", "", 0, Route::Machine),
        // D2-b: `[1, [2]]` starts a new built-value root, so `line` is 0 (was 1 from `-n`'s null).
        (&["-n"], "def r(n): if n <= 0 then . else r(n - 1) end; [1, [2]] | r(1) | .[1] | [key, path, line]", "", "[1,[1],0]\n", "", 0, Route::Machine),
        // D2-b: `recurse(.b?; . != null)` extends each document node's position (was `[1,[]]` x3).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | recurse(.b?; . != null) | r(0) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[1,\"a\",[\"a\"]]\n[1,\"b\",[\"a\",\"b\"]]\n[1,\"b\",[\"a\",\"b\",\"b\"]]\n", "", 0, Route::Machine),
    ])
}

/// Under #8611 Decision D2-b, variable reads, `recurse`, `reduce`, and `at_offset` over built
/// values all run on the call machine with zero declines and match the shipped route.
#[test]
fn a_leaf_that_would_give_every_document_back_is_declined_8314() -> Result<()> {
    check(&[
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a as $v | r(1) | $v | [key, path, line]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"a\",[\"a\"],1]\n", "", 0, Route::Machine),
        // D2-b: `recurse(.b? | r(0); . != null)` keeps each stepped document node's real line/key/path (was `[0,"a",["a"]]` x3).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | recurse(.b? | r(0); . != null) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[1,\"a\",[\"a\"]]\n[1,\"b\",[\"a\",\"b\"]]\n[1,\"b\",[\"a\",\"b\",\"b\"]]\n", "", 0, Route::Machine),
        // D2-b: `reduce` threading `.` preserves the document node's real `line` 1 (was 0).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | reduce 1 as $i (.; r(1)) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[1,\"a\",[\"a\"]]\n", "", 0, Route::Machine),
        (&["-n"], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | {a: 1} | .a | at_offset(0)", "", "", "jq: error (at <unknown>): at_offset requires document cursor context\n", 5, Route::Machine),
    ])
}

/// Under #8611 Decision D2-b, value-preserving stages (`objects`, `first`, `last`, `nth(0; .[])`,
/// `min_by(.k)`, `//`, `. as $v`, `.. | numbers`) hand document nodes through unchanged even
/// across a recursive `def` call, so `line`, `column`, and `at_offset` answer from the document
/// node rather than zeroing out (`0` / cursor error). All 9 rows run on the call machine.
#[test]
fn a_value_at_its_nodes_position_after_a_call_goes_to_the_shipped_route_8314() -> Result<()> {
    check(&[
        // D2-b: document node survives `r(1) | objects` -> line 1 (was 0).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | objects | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[1,\"a\",[\"a\"]]\n", "", 0, Route::Machine),
        // D2-b: document node survives `r(1) | first` -> line 1 (was 0).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | first | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[1,0,[\"x\",0]]\n", "", 0, Route::Machine),
        // D2-b: document node survives `r(1) | last` -> column 33 (was 0).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | last | [column, (parent | type)]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[33,\"array\"]\n", "", 0, Route::Machine),
        // D2-b: document node survives `r(1) | nth(0; .[])` -> line 1 (was 0).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | nth(0; .[]) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[1,0,[\"x\",0]]\n", "", 0, Route::Machine),
        // D2-b: `min_by(.k)` computes an extremum value -> new built-value root `[0,[]]` (was `[0,1,["u",1]]`).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .u | r(1) | min_by(.k) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[0,[]]\n", "", 0, Route::Machine),
        // D2-b: `//` passes `.a` through -> line 1 (was 0).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | (.a // .x) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[1,\"a\",[\"a\"]]\n", "", 0, Route::Machine),
        // D2-b: `. as $v` passes `.a` through -> line 1 (was 0).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | . as $v | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[1,\"a\",[\"a\"]]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | objects | try at_offset(0) catch .", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}\n", "", 0, Route::Machine),
        // D2-b: `.. | numbers` preserves document nodes, so `at_offset(0)` succeeds for all 6 numbers (was exit 5).
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; [r(2) | .. | numbers | [parent(1), (at_offset(0) // \"none\")]] | length", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "6\n", "", 0, Route::Machine),
    ])
}

/// Under #8611 Decision D2-b, mixing `key`/`path`/`parent` with `line`/`column` no longer zeroes
/// `line`/`column`, and interpolation slots (`"\(E)"`, `@json "\(E)"`, `@base64 "\(E)"`) and
/// `delpaths(E)` arguments receive the current document node unchanged (rather than detaching to a
/// local root). All 35 rows run on the call machine with zero declines and zero give-backs.
#[test]
fn a_slot_an_argument_and_a_mixed_comma_answer_as_the_shipped_route_8314() -> Result<()> {
    check(&[
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, [line])", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n[1]\n1\n[1]\n2\n[1]\n3\n[1]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, line + 0)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n1\n1\n1\n2\n1\n3\n1\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, {l: line})", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n{\"l\":1}\n1\n{\"l\":1}\n2\n{\"l\":1}\n3\n{\"l\":1}\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, -line)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n-1\n1\n-1\n2\n-1\n3\n-1\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, (line as $l | $l))", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n1\n1\n1\n2\n1\n3\n1\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | ([key], [line])", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[0]\n[1]\n[1]\n[1]\n[2]\n[1]\n[3]\n[1]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | ({a: key}, {b: line})", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "{\"a\":0}\n{\"b\":1}\n{\"a\":1}\n{\"b\":1}\n{\"a\":2}\n{\"b\":1}\n{\"a\":3}\n{\"b\":1}\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | try [key, line] catch 1", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[1,1]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | [key, line]?", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[1,1]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | first([key, line])", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[1,1]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | [key, line][]", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "1\n1\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | key + line, 1", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "2\n1\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; def g: [key, line]; .[1] | g", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[1,1]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; def h(a; b): [a, b]; .[] | r(0) | h(key; line)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[0,1]\n[1,1]\n[2,1]\n[3,1]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; def g(f): (f, line); .[] | r(0) | g(key)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n1\n1\n1\n2\n1\n3\n1\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (select(key != null), 5) | select(type != \"number\") | line", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "1\n1\n1\n1\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[]?[]? | r(1) | r(0) | if key != null then . else 5 end | line", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "1\n1\n1\n1\n", "", 0, Route::Machine),
        // D2-b: document element has line 1, literal `5` has line 0.
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (select(key != null), 5) | line", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "1\n0\n1\n0\n1\n0\n1\n0\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (., 5) | [line, key]", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[1,0]\n[0]\n[1,1]\n[0]\n[1,2]\n[0]\n[1,3]\n[0]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a.b[1] | r(0) | (.c, 5) | [line, key]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[2,\"c\"]\n[0]\n", "", 0, Route::Machine),
        // D2-b: interpolation slot keeps `.a`'s document node -> `["a","b"]` (was `["b"]`).
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | @base64 \"\\(.b | r(1) | path)\"", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "\"WyJhIiwiYiJd\"\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | [r(1) | ([path], line)]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[[[\"a\",\"b\",1]],2]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | \"\\(.b | r(1) | path)\"", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "\"[\\\"a\\\",\\\"b\\\"]\"\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; [.f[] | \"\\(r(1) | key):\\(r(1) | line):\\(r(1) | column)\"]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[\"0:3:9\",\"1:3:19\"]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | @json \"\\(.b | r(1) | path)\"", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "\"[\\\"a\\\",\\\"b\\\"]\"\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | \"\\(.b | r(1) | at_position(1; 2))\"", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "\"{\\\"a\\\":{\\\"b\\\":[1,{\\\"c\\\":\\\"x\\\",\\\"d\\\":[true,null]},3],\\\"e\\\":\\\"s\\\"},\\\"f\\\":[{\\\"g\\\":1},{\\\"g\\\":2,\\\"h\\\":[[0],{\\\"i\\\":\\\"j\\\"}]}],\\\"h\\\":null,\\\"k\\\":\\\"v\\\",\\\"n\\\":12.5}\"\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, line)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n1\n1\n1\n2\n1\n3\n1\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a.b[1] | r(0) | (key, column)", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "1\n18\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | [r(1) | (path, line)]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[[\"a\",\"b\",1],2]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .e | [r(1) | path, line]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[[\"a\",\"e\"],2]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | reduce (r(1) | (path, line)) as $x ([]; . + [$x])", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[[\"a\",\"b\",1],2]\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | first(r(1) | (path, line) | numbers)", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "2\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | if key then line else 0 end", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "1\n1\n1\n1\n", "", 0, Route::Machine),
        // D2-b: `delpaths` argument sees `.a`'s document node, so `.b | path` is `["a","b"]` (not `["b"]`).
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | delpaths([.b | r(1) | path])", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "{\"b\":[1,{\"c\":\"x\",\"d\":[true,null]},3],\"e\":\"s\"}\n", "", 0, Route::Machine),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | delpaths([.c | r(1) | path])", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "{\"c\":\"x\",\"d\":[true,null]}\n", "", 0, Route::Machine),
    ])
}

/// Recursion past the shipped route's ceiling, with an extension at its base: the machine
/// answers, where the shipped route refuses (`run_jq_shipped` pins the refusal).
#[test]
fn an_extension_at_the_base_of_a_deep_recursion_answers_on_the_machine_8314() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (program, want) in [
        (
            "def f($n): if $n == 0 then [key, path] else f($n - 1) end; .a.b | f(100000)",
            "[\"b\",[\"a\",\"b\"]]\n",
        ),
        (
            "def f($n): if $n == 0 then [line, column] else f($n - 1) end; .a.b | f(100000)",
            "[1,11]\n",
        ),
        (
            "def f(n): if n == 0 then (.b | [key, path, parent]) else f(n - 1 | select(true)) end; .a | f(3000)",
            "[\"b\",[\"a\",\"b\"],{\"b\":1}]\n",
        ),
    ] {
        let stdin = "{\"a\":{\"b\":1}}\n";
        for arm in [Arm::Machine, Arm::Nodes] {
            let (out, err, code, decisions, documents) = run(&[], program, stdin, arm, dir.path())?;
            assert_eq!((out.as_str(), err.as_str(), code), (want, "", 0), "{arm:?}: {program}");
            assert_eq!(decisions, ["taken"], "{arm:?}: {program}");
            assert_eq!(documents, ["document"], "{arm:?}: {program}");
        }
    }
    Ok(())
}

/// Under #8611 Decision D2-b, `tojson | f(1) | key` runs directly on the call machine without
/// giving back: the first branch (`f(100000) | key`) answers `0` past the shipped route's
/// recursion ceiling, and the second branch (`tojson | f(1) | key`) yields nothing cleanly,
/// finishing with exit 0 instead of giving back and hitting the shipped route's refusal.
#[test]
fn a_formerly_given_back_deep_row_now_answers_on_the_machine_8314() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let program = "def f($n): if $n == 0 then . else f($n - 1) end; \
                   (.[1][1][0] | f(100000) | key), (.[0] | tojson | f(1) | key)";
    let stdin = "[{\"a\":1},[2,[3]]]\n";
    for arm in [Arm::Machine, Arm::Nodes] {
        let (out, err, code, decisions, documents) = run(&[], program, stdin, arm, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("0\n", "", 0),
            "{arm:?}"
        );
        assert_eq!(decisions, ["taken"], "{arm:?}");
        assert_eq!(documents, ["document"], "{arm:?}");
    }
    Ok(())
}

/// Under #8611 Decision D2-b, the call machine never gives a document back, so an extension beside
/// an effect (`debug`, `input_line_number`) or label numbering runs directly on the call machine
/// (and matches the shipped route). Only a program that combines an extension with a path form
/// that materializes the document (`path(f)`, `del(...)`, assignment) is still declined.
#[test]
fn an_extension_beside_an_effect_or_label_numbering_runs_on_the_machine_8314() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let stdin = "{\"a\":{\"b\":1}}\n";
    for (program, want_machine, want_shipped, want_err) in [
        (
            "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | debug | key",
            "\"a\"\n",
            "\"a\"\n",
            "[\"DEBUG:\",{\"b\":1}]\n",
        ),
        (
            "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | input_line_number as $n | key",
            "\"a\"\n",
            "\"a\"\n",
            "",
        ),
        // The call machine numbers labels as jq 1.7.1 does (`{"__jq":0}`), matching non-extension
        // call-machine programs; the shipped route does not expose jq's internal label token.
        (
            "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | (label $f | try (break $f) catch .) as $l | [key, $l]",
            "[\"a\",{\"__jq\":0}]\n",
            "[\"a\",null]\n",
            "",
        ),
    ] {
        for arm in [Arm::Machine, Arm::Nodes, Arm::Shipped] {
            let (out, err, code, decisions, documents) = run(&[], program, stdin, arm, dir.path())?;
            let want_out = if arm == Arm::Shipped {
                want_shipped
            } else {
                want_machine
            };
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                (want_out, want_err, 0),
                "{arm:?}: {program}"
            );
            if arm != Arm::Shipped {
                assert_eq!(decisions, ["taken"], "{arm:?}: {program}");
                assert!(
                    documents.iter().all(|d| d != "given-back"),
                    "{arm:?}: {program}: {documents:?}"
                );
            }
        }
    }
    // The one remaining extension decline: a path form that materializes the document beside an
    // extension (`code.extensions && code.paths`).
    check(&[(
        &[],
        "def r(n): if n <= 0 then . else r(n - 1) end; [path(.a.b), (.a.b | r(1) | [key, path])]",
        stdin,
        "[[\"a\",\"b\"],[\"b\",[\"a\",\"b\"]]]\n",
        "",
        0,
        Route::Declined,
    )])
}

/// #8611 review regressions with stderr verification across machine, nodes, and shipped arms:
/// - `at_position(line; col)` validates `line` before evaluating `col` (so `debug` in `col` does
///   not emit to stderr when `line` is invalid).
/// - `debug(line)` after a bound-variable read (`(.a) as $x | $x | debug(line)`) reports the
///   bound node's line on stderr without re-entering prefetch recursion.
#[test]
fn at_position_validates_line_first_and_debug_line_matches_8611() -> Result<()> {
    check(&[
        (
            &[],
            r#"def r($n): if $n == 0 then . else r($n - 1) end; r(1) | try at_position("bad"; debug | 1) catch ."#,
            "{\"a\":1}\n",
            "\"at_position requires positive integers for line\"\n",
            "",
            0,
            Route::Machine,
        ),
        (
            &[],
            "def r($n): if $n == 0 then . else r($n - 1) end; (.a) as $x | $x | r(1) | debug(line)",
            "{\n  \"a\": 42\n}\n",
            "42\n",
            "[\"DEBUG:\",2]\n",
            0,
            Route::Machine,
        ),
    ])
}

/// The deep rows on the shipped route alone (`run_jq_shipped`, the machine off), which runs a
/// program the machine declines or gives back: the recursion is refused at the shipped route's
/// ceiling, before any output, whichever of its bounds meets it first (a coverage build meets the
/// native-stack floor, whose wording names no definition).
#[test]
fn the_deep_rows_are_refused_on_the_shipped_route_8314() -> Result<()> {
    for (program, stdin) in [
        (
            "def f($n): if $n == 0 then [key, path] else f($n - 1) end; .a.b | f(100000)",
            "{\"a\":{\"b\":1}}\n",
        ),
        (
            "def f($n): if $n == 0 then [line, column] else f($n - 1) end; .a.b | f(100000)",
            "{\"a\":{\"b\":1}}\n",
        ),
        (
            "def f(n): if n == 0 then (.b | [key, path, parent]) else f(n - 1 | select(true)) end; .a | f(3000)",
            "{\"a\":{\"b\":1}}\n",
        ),
        (
            "def f($n): if $n == 0 then . else f($n - 1) end; \
             (.[1][1][0] | f(100000) | key), (.[0] | tojson | f(1) | key)",
            "[{\"a\":1},[2,[3]]]\n",
        ),
    ] {
        let (out, err, code) = run_jq_shipped(&["-c", program], Some(stdin))?;
        assert_eq!((out.as_str(), code), ("", 5), "{program}: {err}");
        assert!(
            err.starts_with("jq: error (at <stdin>:1): ")
                && err.ends_with("exceeded maximum recursion depth\n"),
            "{program}: {err}"
        );
    }
    Ok(())
}
