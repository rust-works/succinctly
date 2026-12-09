//! #8358: the call machine held 1.27-1.49x the shipped route's peak memory over a users document
//! on `[paths] | length` and on a `|=` whose target iterates mid-chain (`.users[].score`).
//!
//! `[paths]` (and `[paths(f)]`, `[leaf_paths]`) now runs over the document's node, as the shipped
//! route runs it, instead of over the materialized document written out again for the bridge;
//! the document log shows the run read the document through its index. The `|=` makes its paths
//! one element at a time (`ChainEach`) instead of tracking them, so nothing promotes the
//! document. Each row's
//! answer, error and input-queue effect is jq 1.7.1's (`/usr/bin/jq`, 1.7.1-apple), the error
//! of a trailing step coming at its element after the earlier elements' updates.

use std::process::{Command, Stdio};

use anyhow::Result;

use crate::succinctly_bin;

/// A recursive `def` that routes the program onto the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// Run `succinctly jq -c <program> <file>` with `text` as the file, a `small` document read through
/// its index too when the program allows it: `(stdout, stderr, exit, document log)`.
fn run_over_file(program: &str, text: &str, small: bool) -> Result<(String, String, i32, String)> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.json");
    let log = dir.path().join("documents.log");
    std::fs::write(&file, text)?;
    let mut command = Command::new(succinctly_bin());
    command
        .args(["jq", "-c", program])
        .arg(&file)
        .env("LC_ALL", "C")
        .env(DOCUMENT_LOG, &log)
        .stdin(Stdio::null());
    if small {
        command.env("SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES", "0");
    }
    let output = command.output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
        std::fs::read_to_string(&log).unwrap_or_default(),
    ))
}

const USERS: &str = r#"{"users":[{"id":1,"name":"a","email":"a@example.com","score":10},{"id":2,"name":"b","email":"b@example.com","score":20}]}"#;

/// A document of `n` users past the machine's 4,096-node floor, so the CLI's own route reads it
/// through its index.
fn users(n: usize) -> String {
    let users: Vec<String> = (0..n)
        .map(|i| {
            format!(
                r#"{{"id":{i},"name":"u{i}","email":"u{i}@example.com","score":{}}}"#,
                i * 10
            )
        })
        .collect();
    format!(r#"{{"users":[{}]}}"#, users.join(","))
}

/// A collected path generator runs over the document read through its index, to the end of the
/// run (the document is never materialized), with jq's answer.
#[test]
fn a_collected_paths_runs_over_the_document_8358() -> Result<()> {
    let text = users(1000);
    for (program, want) in [
        ("[paths] | length", "5001\n"),
        ("[paths(type == \"number\")] | length", "2000\n"),
    ] {
        let program = format!("{DEF}{program}");
        let (stdout, stderr, code, log) = run_over_file(&program, &text, false)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{program}: {stderr}");
        assert_eq!(
            log, "document\n",
            "{program} read its document through the index"
        );
    }
    // A small document read through its index all the same answers the paths themselves.
    let program = format!("{DEF}[paths]");
    let (stdout, stderr, code, log) = run_over_file(&program, USERS, true)?;
    assert_eq!(
        (stdout.as_str(), code),
        (
            "[[\"users\"],[\"users\",0],[\"users\",0,\"id\"],[\"users\",0,\"name\"],[\"users\",0,\"email\"],[\"users\",0,\"score\"],[\"users\",1],[\"users\",1,\"id\"],[\"users\",1,\"name\"],[\"users\",1,\"email\"],[\"users\",1,\"score\"]]\n",
            0
        ),
        "{program}: {stderr}"
    );
    assert!(log.starts_with("document\n"), "{program}: {log:?}");
    Ok(())
}

/// A collected `paths` over a document holding a malformed literal answers as the shipped route
/// does, since both read it through the index and neither decodes the literal: the users document
/// with `,"bad":tru` in its 501st record, which jq 1.7.1 rejects with `Invalid literal at line 1,
/// column 32143` and exit 5. Before #8358 the machine materialized the document and rejected it
/// too; the divergence is the shipped route's "caught when it is read" one (limitations.md).
#[test]
fn a_collected_paths_over_a_malformed_literal_answers_as_the_shipped_route_8358() -> Result<()> {
    let text = users(1000).replacen(r#""score":5000}"#, r#""score":5000,"bad":tru}"#, 1);
    assert!(text.contains("tru}"), "the literal is in the document");
    let machine = run_over_file(&format!("{DEF}[paths] | length"), &text, false)?;
    let shipped = run_over_file("[paths] | length", &text, false)?;
    assert_eq!(
        (machine.0.as_str(), machine.2),
        ("5002\n", 0),
        "{}",
        machine.1
    );
    assert_eq!(
        (shipped.0.as_str(), shipped.2),
        ("5002\n", 0),
        "{}",
        shipped.1
    );
    assert_eq!(
        machine.3, "document\n",
        "the machine read the document through its index"
    );
    Ok(())
}

/// The issue's update rows over a file, and a mid-chain `|=` whose trailing step raises at the
/// first, a middle and the last element, with `f`'s effects (`input`, `debug`) before the error
/// as jq has them.
#[test]
fn a_mid_chain_update_over_a_file_answers_as_jq_8358() -> Result<()> {
    let rows: &[(&str, &str, &str, &str, i32)] = &[
        (
            ".users[].score |= d(1) + 1 | [.users[].score]",
            USERS,
            "[11,21]\n",
            "",
            0,
        ),
        (
            r#".users[].email |= (sub("@example"; "@d") | d(0)) | [.users[].email | select(test("@d\\.com$"))] | length"#,
            USERS,
            "2\n",
            "",
            0,
        ),
        (
            ".a[].b |= d(0) + 1",
            r#"{"a":[5,{"b":1},{"b":2}]}"#,
            "",
            "jq: error (at <unknown>): Cannot index number with string \"b\"\n",
            5,
        ),
        (
            ".a[].b |= d(0) + 1",
            r#"{"a":[{"b":1},"s",{"b":2}]}"#,
            "",
            "jq: error (at <unknown>): Cannot index string with string \"b\"\n",
            5,
        ),
        (
            ".a[].b |= (d(0) | debug)",
            r#"{"a":[{"b":1},{"b":2},7]}"#,
            "",
            "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\njq: error (at <unknown>): Cannot index number with string \"b\"\n",
            5,
        ),
        (
            ".a[].b |= (d(0) | input)",
            "{\"a\":[{\"b\":1},{\"b\":2}]} 10 20 30",
            "{\"a\":[{\"b\":10},{\"b\":20}]}\n",
            "jq: error (at <unknown>): Cannot index number with string \"a\"\n",
            5,
        ),
        (
            ".a[].b |= (d(0) | input)",
            "{\"a\":[{\"b\":1},5]} 10 20",
            "",
            "jq: error (at <unknown>): Cannot index number with string \"b\"\njq: error (at <unknown>): Cannot index number with string \"a\"\n",
            5,
        ),
    ];
    for (program, input, want, want_err, want_code) in rows {
        let program = format!("{DEF}{program}");
        let (stdout, stderr, code, _) = run_over_file(&program, input, true)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, *want_code),
            "{program} over {input}: {stderr}"
        );
        // The location differs by route; the messages and their order are jq's.
        let strip = |s: &str| {
            s.lines()
                .map(|line| match line.split_once("): ") {
                    Some((head, tail)) if head.starts_with("jq: error (at ") => {
                        format!("jq: error: {tail}")
                    }
                    _ => line.to_string(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(strip(&stderr), strip(want_err), "{program} over {input}");
    }
    Ok(())
}
