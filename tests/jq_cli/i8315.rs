//! #8315: the library runs a recursive program on the call machine and never switches to the
//! materialized document, since its route is not pinned. The CLI's route is pinned, so a CLI run
//! still switches, also with every document read through its index
//! (`SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES=0`). A run used to count as unpinned when that
//! setting was `0`, so the CLI under it never switched, and the tests and fuzzers that set it
//! stopped exercising the switch. The expected answer was captured from `/usr/bin/jq` (1.7.1, macOS
//! arm64) with the same program and input.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const NODES: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";
const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// `(stdout, document log lines)` of `succinctly jq -c <program> <file>` with the switch unset and
/// `NODES` set to `nodes`, or unset.
fn run_logged(
    program: &str,
    file: &Path,
    nodes: Option<&str>,
    dir: &Path,
) -> Result<(String, Vec<String>)> {
    let log = dir.join("document.log");
    let (output, _) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-c", program])
                .arg(file)
                .env("LC_ALL", "C")
                .env(DOCUMENT_LOG, &log)
                .env_remove(SWITCH)
                .env_remove(NODES);
            if let Some(nodes) = nodes {
                command.env(NODES, nodes);
            }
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

/// A CLI run that materializes more than 64 subtrees (70 records through `tojson`) switches to the
/// materialized document, with `NODES=0` as without it: the CLI's route is pinned whatever the
/// setting.
#[test]
fn a_pinned_run_switches_with_every_document_read_through_its_index_8315() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("big.json");
    let records: Vec<String> = (0..3000)
        .map(|k| format!(r#"{{"a":[{k},{{"b":{k}}}],"id":{k}}}"#))
        .collect();
    std::fs::write(&file, format!("[{}]", records.join(",")))?;
    let program = r#"def f: if type=="array" then .[]|f else . end; [limit(70; .[]) | tojson] as $x | .[1].a | f"#;
    for nodes in [Some("0"), None] {
        let (out, log) = run_logged(program, &file, nodes, dir.path())?;
        assert_eq!(out, "1\n{\"b\":1}\n", "NODES={nodes:?}");
        assert_eq!(
            log.first().map(String::as_str),
            Some("document"),
            "NODES={nodes:?}"
        );
        assert!(
            log.iter().any(|l| l == "switched"),
            "NODES={nodes:?}: {log:?}"
        );
    }
    Ok(())
}
