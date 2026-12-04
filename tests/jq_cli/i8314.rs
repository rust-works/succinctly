//! #8314: a jq-mode program with a recursive `def` that also reads one of succinctly's extensions
//! (`key`, `parent`, `parent(n)`, bare `path`, `line`, `column`, `document_index`, `file_index`,
//! the YAML metadata builtins, `at_offset`, `at_position`) ran on the shipped route, with its
//! recursion ceiling: the call machine (#7977, ADR-0032) declined every such program. It now takes
//! it, runs it over its document read through the index, and runs each leaf that reads an extension
//! on the shipped evaluator over the node it is handed, which answers from where the node stands in
//! the document. Where the shipped route would hold a value at a position the machine does not
//! carry (a value the program built, a variable, the state of a fold, a builtin the shipped route
//! runs natively), the machine gives the document back to the shipped route, which runs it again
//! and skips the outputs the machine already handed on.
//!
//! These are succinctly's own builtins, so jq has no answer for them: the reference is the shipped
//! route (ADR-0018 rule 5). Every expected answer below was captured from it, with
//! `SUCCINCTLY_CALL_MACHINE=0`, before #7977 step 11 retired that switch in jq mode. Each row runs
//! on the machine (taken, per the decision log, and either answered on it or given back, per the
//! document log), and again with every document read through its index
//! (`SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES=0`). The shipped route's refusals of the deep
//! rows are pinned with the machine off (`run_jq_shipped`).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{run_jq_shipped, spawn_with_signal_retry, succinctly_bin};

const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const DOCUMENTS: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";
const NODES: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";

/// How a run is switched: the machine as it is, or the machine reading every document through its
/// index however small (`NODES=0`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Arm {
    Machine,
    Nodes,
}

/// Where the machine arm's answer comes from: the machine itself, the shipped route, the document
/// given back to it, or the shipped route, the program declined.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    Machine,
    GivenBack,
    Declined,
}

/// What one run printed: `(stdout, stderr, exit, decisions, documents)`, the last two the decision
/// log's and the document log's lines.
type Ran = (String, String, i32, Vec<String>, Vec<String>);

/// `succinctly jq -c <options> <program> <files>` in `dir`, `args` holding both (an option starts
/// with `-`), with `stdin` (none when empty), switched as `arm` says.
fn run(args: &[&str], program: &str, stdin: &str, arm: Arm, dir: &Path) -> Result<Ran> {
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

/// Check each row on both arms against the shipped route's answer, the machine arms taken
/// (each document read through the index, and given back or not as the row says) or declined.
fn check(rows: &[Row<'_>]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    write_files(dir.path())?;
    for &(args, program, stdin, want_out, want_err, want_code, route) in rows {
        for arm in [Arm::Machine, Arm::Nodes] {
            let (out, err, code, decisions, documents) =
                run(args, program, stdin, arm, dir.path())?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                (want_out, want_err, want_code),
                "{arm:?}: {program}"
            );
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
            assert_eq!(
                documents.iter().any(|d| d == "given-back"),
                route == Route::GivenBack,
                "{arm:?}: {program}: {documents:?}"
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
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .. | objects | select(has(\"c\")) | r(1) | [key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"b\",[\"a\",\"b\",\"b\"]]\n", "", 0, Route::GivenBack),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | first(.[]), last(.[]) | r(1) | [key, path, line]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[0,[\"x\",0],1]\n[1,[\"x\",1],1]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b | r(2) | key", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "\"b\"\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x[1][1] | r(2) | key", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "1\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b | r(2) | parent", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "{\"b\":{\"b\":{\"c\":3}}}\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b.b | r(2) | parent(2)", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "{\"b\":{\"b\":{\"c\":3}}}\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b.b.c | r(2) | path", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"a\",\"b\",\"b\",\"c\"]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .p.q[1] | r(2) | [line, column]", "{\n  \"p\": {\n    \"q\": [\n      10,\n      20\n    ]\n  },\n  \"r\": \"t\"\n}", "[5,7]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | [document_index, file_index]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[0,0]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | [anchor, style, line_comment, head_comment, foot_comment]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"\",\"\",\"\",\"\",\"\"]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | at_offset(9) | path", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"a\",\"b\"]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | at_position(1; 32) | path", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"x\",0]\n", "", 0, Route::Declined),
        (&[], "def w: if type == \"object\" or type == \"array\" then .[] | w else [path, key, line] end; w", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[[\"a\",\"b\",\"b\",\"c\"],\"c\",1]\n[[\"x\",0],0,1]\n[[\"x\",1,0],0,1]\n[[\"x\",1,1,0],0,1]\n", "", 0, Route::Declined),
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
        (&["-n"], "def r(n): if n <= 0 then . else r(n - 1) end; r(2) | [key, path, line, column, document_index]", "", "[[],1,1,0]\n", "", 0, Route::Declined),
        (&["-n"], "def r(n): if n <= 0 then . else r(n - 1) end; r(2) | [parent]", "", "[]\n", "", 0, Route::Machine),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a? // . | r(1) | [path, key, line, column, document_index]", "{\"a\":{\"b\":1}}\n[1,2]\n\"s\"\n", "[[\"a\"],\"a\",1,6,0]\n[[],1,1,0]\n[[],1,1,0]\n", "", 0, Route::Declined),
        (&["--seq"], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | [path, line, column]", "\u{1e}{\"a\":1}\n\u{1e}[2]\n", "\u{1e}[[],1,1]\n\u{1e}[[],1,1]\n", "", 0, Route::Declined),
        (&["-s"], "def r(n): if n <= 0 then . else r(n - 1) end; .[1] | r(1) | [path, key, line]", "{\"a\":1}\n[2]\n", "[[1],1,1]\n", "", 0, Route::Declined),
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

/// A value the program built that a call of a recursive `def` hands on, and a builtin the shipped
/// route runs natively (`recurse(f; cond)`, which hands on each output at a root of its own there),
/// hold their positions there otherwise than the nodes the machine holds: the machine gives the
/// document back once a leaf reads an extension over such a value, and the shipped route answers.
#[test]
fn a_position_the_machine_does_not_carry_goes_back_to_the_shipped_route_8314() -> Result<()> {
    check(&[
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; {a: {b: 1}} | .a | r(1) | .b | [key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"b\",[\"a\",\"b\"]]\n", "", 0, Route::GivenBack),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a.b | tojson | r(1) | [key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[[]]\n", "", 0, Route::GivenBack),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; [.x[]] | .[1] | r(1) | [key, path, line]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[1,[\"x\",1],1]\n", "", 0, Route::Declined),
        (&["-n"], "def r(n): if n <= 0 then . else r(n - 1) end; [1, [2]] | r(1) | .[1] | [key, path, line]", "", "[1,[1],1]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | recurse(.b?; . != null) | r(0) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[1,[]]\n[1,[]]\n[1,[]]\n", "", 0, Route::Declined),
    ])
}

/// A program that hands a leaf reading an extension a value the code just built (a constructor, a
/// literal, a fold's state, a prelude loop's output, a variable), or that reads a variable's
/// position, would give every document back once it reached that leaf: the machine declines it,
/// and the shipped route runs it from the start, with no work done twice.
#[test]
fn a_leaf_that_would_give_every_document_back_is_declined_8314() -> Result<()> {
    check(&[
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a as $v | r(1) | $v | [key, path, line]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[\"a\",[\"a\"],1]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | recurse(.b? | r(0); . != null) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[0,\"a\",[\"a\"]]\n[0,\"a\",[\"a\"]]\n[0,\"a\",[\"a\"]]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | reduce 1 as $i (.; r(1)) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]]}", "[0,\"a\",[\"a\"]]\n", "", 0, Route::Declined),
        (&["-n"], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | {a: 1} | .a | at_offset(0)", "", "", "jq: error (at <unknown>): at_offset requires document cursor context\n", 5, Route::Declined),
    ])
}

/// After a call of a recursive `def`, the shipped route hands on the output of a type filter,
/// `first`, `last`, `nth(n; f)`, `min_by` and `//`, and the input of an `as` body, as a value at its
/// node's position (`line` and `column` read `0`, `at_offset` has no document), where the machine
/// would hold the node: the differential fuzz's three diffs on 139222105. The machine detaches
/// those values, and declines a program whose leaf reads an extension over one, or gives the
/// document back where the read comes later.
#[test]
fn a_value_at_its_nodes_position_after_a_call_goes_to_the_shipped_route_8314() -> Result<()> {
    check(&[
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | objects | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[0,\"a\",[\"a\"]]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | first | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[0,0,[\"x\",0]]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | last | [column, (parent | type)]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[0,\"array\"]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .x | r(1) | nth(0; .[]) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[0,0,[\"x\",0]]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .u | r(1) | min_by(.k) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[0,1,[\"u\",1]]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; r(1) | (.a // .x) | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[0,\"a\",[\"a\"]]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | . as $v | [line, key, path]", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "[0,\"a\",[\"a\"]]\n", "", 0, Route::Declined),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | objects | try at_offset(0) catch .", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}\n", "", 0, Route::GivenBack),
        (&[], "def r(n): if n <= 0 then . else r(n - 1) end; [r(2) | .. | numbers | [parent(1), (at_offset(0) // \"none\")]] | length", "{\"a\":{\"b\":{\"b\":{\"c\":3}}},\"x\":[1,[2,[3]]],\"u\":[{\"k\":2},{\"k\":1}]}", "", "jq: error (at <stdin>:0): at_offset requires document cursor context\n", 5, Route::Declined),
    ])
}

/// The review of #8319's three regressions: the shipped route runs an interpolation's slot
/// (`"\(E)"`, `@json "\(E)"`) and a C builtin's argument (`delpaths(E)`) over the value of the
/// input, at its root, so `.a | "\(.b | f(1) | path)"` is `["b"]` there and `delpaths` deletes a
/// relative path; and it reads `line` and `column` as `0` wherever a stage that reads `key`,
/// `path` or `parent` gives the value its position: in a comma (`.[] | f(0) | (key, line)`), inside
/// a constructor, an operator, a `try`, `first` or a call beside one (`(key, [line])`, `h(key;
/// line)`), and in a later stage after one that can hand on a value (`(select(key != null), 5) |
/// line`). The machine detaches a slot's and an argument's input, and declines a program that reads
/// both kinds of extension anywhere; the re-review's targeted fuzz found the later-stage class.
#[test]
fn a_slot_an_argument_and_a_mixed_comma_answer_as_the_shipped_route_8314() -> Result<()> {
    check(&[
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, [line])", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n[0]\n1\n[0]\n2\n[0]\n3\n[0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, line + 0)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n0\n1\n0\n2\n0\n3\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, {l: line})", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n{\"l\":0}\n1\n{\"l\":0}\n2\n{\"l\":0}\n3\n{\"l\":0}\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, -line)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n-0\n1\n-0\n2\n-0\n3\n-0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, (line as $l | $l))", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n0\n1\n0\n2\n0\n3\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | ([key], [line])", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[0]\n[0]\n[1]\n[0]\n[2]\n[0]\n[3]\n[0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | ({a: key}, {b: line})", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "{\"a\":0}\n{\"b\":0}\n{\"a\":1}\n{\"b\":0}\n{\"a\":2}\n{\"b\":0}\n{\"a\":3}\n{\"b\":0}\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | try [key, line] catch 1", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[1,0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | [key, line]?", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[1,0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | first([key, line])", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[1,0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | [key, line][]", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "1\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[1] | r(0) | key + line, 1", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "1\n1\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; def g: [key, line]; .[1] | g", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[1,0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; def h(a; b): [a, b]; .[] | r(0) | h(key; line)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[0,0]\n[1,0]\n[2,0]\n[3,0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; def g(f): (f, line); .[] | r(0) | g(key)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n0\n1\n0\n2\n0\n3\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (select(key != null), 5) | select(type != \"number\") | line", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n0\n0\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[]?[]? | r(1) | r(0) | if key != null then . else 5 end | line", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n0\n0\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (select(key != null), 5) | line", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n0\n0\n0\n0\n0\n0\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (., 5) | [line, key]", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "[0,0]\n[0]\n[0,1]\n[0]\n[0,2]\n[0]\n[0,3]\n[0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a.b[1] | r(0) | (.c, 5) | [line, key]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[0,\"c\"]\n[0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | @base64 \"\\(.b | r(1) | path)\"", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "\"WyJiIl0=\"\n", "", 0, Route::GivenBack),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | [r(1) | ([path], line)]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[[[\"a\",\"b\",1]],0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | \"\\(.b | r(1) | path)\"", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "\"[\\\"b\\\"]\"\n", "", 0, Route::GivenBack),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; [.f[] | \"\\(r(1) | key):\\(r(1) | line):\\(r(1) | column)\"]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | @json \"\\(.b | r(1) | path)\"", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "\"[\\\"b\\\"]\"\n", "", 0, Route::GivenBack),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | \"\\(.b | r(1) | at_position(1; 2))\"", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "", "jq: error (at <stdin>:7): at_position requires document cursor context\n", 5, Route::GivenBack),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | (key, line)", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n0\n1\n0\n2\n0\n3\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a.b[1] | r(0) | (key, column)", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "1\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | [r(1) | (path, line)]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[[\"a\",\"b\",1],0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .e | [r(1) | path, line]", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[[\"a\",\"e\"],0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | reduce (r(1) | (path, line)) as $x ([]; . + [$x])", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "[[\"a\",\"b\",1],0]\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | first(r(1) | (path, line) | numbers)", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .[] | r(0) | if key then line else 0 end", "[{\"a\":1},[2,[3]],\"z\",{\"b\":{\"c\":[4]}}]\n", "0\n0\n0\n0\n", "", 0, Route::Declined),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | delpaths([.b | r(1) | path])", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "{\"e\":\"s\"}\n", "", 0, Route::GivenBack),
        (&[], "def r($n): if $n <= 0 then . else r($n - 1) end; .a | .b[1] | delpaths([.c | r(1) | path])", "{\n  \"a\": {\"b\": [1, {\"c\": \"x\", \"d\": [true, null]}, 3], \"e\": \"s\"},\n  \"f\": [{\"g\": 1}, {\"g\": 2, \"h\": [[0], {\"i\": \"j\"}]}],\n  \"h\": null,\n  \"k\": \"v\",\n  \"n\": 12.5\n}\n", "{\"d\":[true,null]}\n", "", 0, Route::GivenBack),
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

/// A program that hands on an output from past the shipped route's recursion ceiling and then gives
/// its document back ends with the shipped route's refusal after the machine's output, where the
/// shipped route alone refuses before any (`run_jq_shipped`): the rerun meets the ceiling before it
/// reaches the outputs to skip. ADR-0032's #8314 amendment records this under "What remains"; the
/// pin makes a change to it deliberate.
#[test]
fn a_give_back_after_an_answer_past_the_ceiling_ends_with_the_refusal_8314() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let program = "def f($n): if $n == 0 then . else f($n - 1) end; \
                   (.[1][1][0] | f(100000) | key), (.[0] | tojson | f(1) | key)";
    let stdin = "[{\"a\":1},[2,[3]]]\n";
    let refused = |err: &str| {
        err.starts_with("jq: error (at <stdin>:1): ")
            && err.ends_with("exceeded maximum recursion depth\n")
    };
    for arm in [Arm::Machine, Arm::Nodes] {
        let (out, err, code, decisions, documents) = run(&[], program, stdin, arm, dir.path())?;
        assert_eq!((out.as_str(), code), ("0\n", 5), "{arm:?}: {err}");
        assert!(refused(&err), "{arm:?}: {err}");
        assert_eq!(decisions, ["taken"], "{arm:?}");
        assert_eq!(documents, ["document", "given-back"], "{arm:?}");
    }
    Ok(())
}

/// A program that reads an extension and has an effect a second run would repeat (`debug`,
/// `input_line_number`), or can see jq's label numbering, cannot be given back, and is declined:
/// it runs on the shipped route as before.
#[test]
fn an_extension_beside_an_effect_or_label_numbering_is_declined_8314() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let stdin = "{\"a\":{\"b\":1}}\n";
    for (program, want_out, want_err) in [
        (
            "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | debug | key",
            "\"a\"\n",
            "[\"DEBUG:\",{\"b\":1}]\n",
        ),
        (
            "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | input_line_number as $n | key",
            "\"a\"\n",
            "",
        ),
        (
            "def r(n): if n <= 0 then . else r(n - 1) end; .a | r(1) | (label $f | try (break $f) catch .) as $l | [key, $l]",
            "[\"a\",null]\n",
            "",
        ),
    ] {
        let (out, err, code, decisions, _) = run(&[], program, stdin, Arm::Machine, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want_out, want_err, 0),
            "{program}"
        );
        assert_eq!(decisions, ["declined"], "{program}");
    }
    Ok(())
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
