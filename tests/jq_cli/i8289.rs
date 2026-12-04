//! #8289: a collect of every level of a deep chain deepest first, over a document the call machine
//! reads through its index, retired 1.74x the instructions of the materializing machine: each level
//! it collected was a climb from the registered whole to the level, a slot scan of every level on
//! the way and of its wide members, quadratic in the depth, and the run then freed the tree it had
//! registered, which the materializing run leaves to the process's end. Climbs are kept and
//! resumed, and the run leaves what it registered to the caller to forget.
//!
//! The outputs below were captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c` over
//! [`chain`]'s text. Each run is also checked against the document log
//! (`SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG`): one run over the document, which stayed lazy to
//! the end (no `switched`), so that the route under test is the one the issue measured.
//!
//! The instruction counts are in the pull request; a test cannot pin them, and the climbs are
//! pinned by `levels_of_a_chain_climb_once_8289` in `src/jq/eval_generic.rs`.

use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// 40 levels, each `{"p":[<level>,1,2,...,1999],"a":<next level>}`, the last `"a":null`: 160,000
/// nodes in 350 KB, where the program reads about three nodes per level.
fn chain() -> String {
    let mut doc = String::from("null");
    for level in (0..40).rev() {
        let numbers: Vec<String> = (1..2000).map(|n| n.to_string()).collect();
        doc = format!(r#"{{"p":[{level},{}],"a":{doc}}}"#, numbers.join(","));
    }
    doc + "\n"
}

/// `(stdout, stderr, exit, lines of the document log)` of `succinctly jq -c <filter> <file>`.
fn run(
    filter: &str,
    file: &std::path::Path,
    log: &std::path::Path,
) -> Result<(String, String, i32, Vec<String>)> {
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(log);
            let mut command = Command::new(succinctly_bin());
            command
                .arg("jq")
                .arg("-c")
                .arg(filter)
                .arg(file)
                .env("LC_ALL", "C")
                .env(DOCUMENT_LOG, log);
            command
        },
        None,
    )?;
    let lines = std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        lines,
    ))
}

/// Deepest first, parents first, and every level read twice: each answers as jq does, over the
/// document through its index to the end.
#[test]
fn levels_collected_in_either_order_answer_as_jq_over_the_index_8289() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("chain.json");
    let log = dir.path().join("documents.log");
    std::fs::write(&file, chain())?;
    let down = (0..40).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
    let up = (0..40)
        .rev()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let rows = [
        (
            "def w: (.a | select(. != null) | w), .; [w | .p[0]]".to_owned(),
            format!("[{up}]\n"),
        ),
        (
            "def w: ., (.a | select(. != null) | w); [w | .p[0]]".to_owned(),
            format!("[{down}]\n"),
        ),
        (
            "def w: (.a | select(. != null) | w), .; [w | .p | length] | unique".to_owned(),
            "[2000]\n".to_owned(),
        ),
        (
            "def w: (.a | select(. != null) | w), .; [w] | length".to_owned(),
            "40\n".to_owned(),
        ),
    ];
    for (filter, want) in rows {
        let (out, err, code, lines) = run(&filter, &file, &log)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want.as_str(), "", 0),
            "{filter}"
        );
        assert_eq!(lines, ["document"], "the route: {filter}");
    }
    Ok(())
}
