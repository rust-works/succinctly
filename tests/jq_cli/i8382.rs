//! #8382: the call machine keeps one run-wide walk charge across every `path(f)` and walking
//! `paths` leaf in a run, rather than one per `PATH_BEGIN` slot, so a walk with no end made of
//! many `path(f)` calls (`def g(p): path(p), g(p|.x); [g(.)|[.]]`) is refused at the bound with
//! `memory limit exceeded` (exit 5, uncatchable), just as a single walk is. Walks past the bound
//! that hold none of their path arrays (`[limit(n; g(.)) | length]`) still answer as jq 1.7.1
//! does, and `[g(0) | tostring]` holds strings rather than path arrays and stays bounded by the
//! memory limit alone. Expected answers were captured from `/usr/bin/jq` (1.7.1, macOS arm64).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const COLLECTED: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_COLLECTED_ENTRIES";
const MEMORY_LIMIT: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT";

const G_CLOSURE: &str = "def g(p): path(p), g(p|.x); ";
const G_INDEX: &str = r#"def r: if false then r else . end; def g($n): path(r | getpath([range($n)|"x"])), g($n+1); "#;
const NEST: &str = r#"def r: if false then r else . end; def nest($n): path((path(r | getpath([range($n)|"x"])) as $inner | r | getpath([range($n)|"x"]))), nest($n+1); "#;

/// `(stdout, stderr, exit, decisions)` of `succinctly jq <args>` on the machine, with the
/// collected bound at `collected` entries and a memory limit of 2 GiB.
fn run(
    args: &[&str],
    stdin: Option<&[u8]>,
    collected: &str,
    dir: &Path,
) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq"])
                .args(args)
                .env("LC_ALL", "C")
                .env(LOG, &log)
                .env(MEMORY_LIMIT, (2_u64 << 30).to_string())
                .env(COLLECTED, collected)
                .env_remove(SWITCH);
            command
        },
        stdin,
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

/// A walk with no end made of many `path(f)` calls that holds its path arrays is refused at the
/// collected bound with `memory limit exceeded`, exit 5, uncatchably (a `try` around it still
/// exits 5).
#[test]
fn many_path_calls_holding_paths_are_refused_uncatchably_8382() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for walk in [
        format!("{G_CLOSURE}[g(.) | [.]] | length"),
        format!("{G_CLOSURE}[g(.) | [.]]"),
        format!("{G_CLOSURE}[g(.) as $p | $p] | length"),
        format!("{G_CLOSURE}[g(.) as $p | $p]"),
        format!("{G_INDEX}[g(0) | [.]] | length"),
        format!("{G_INDEX}[g(0) as $p | $p] | length"),
        format!("{NEST}[nest(0) | [.]] | length"),
    ] {
        for program in [walk.clone(), format!(r#"try ({walk}) catch "caught""#)] {
            let (out, err, code, decisions) = run(&["-nc", &program], None, "10000", dir.path())?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                ("", "jq: error (at <unknown>): memory limit exceeded\n", 5),
                "{program}"
            );
            assert_eq!(decisions, "taken\n", "{program}");
        }
    }
    Ok(())
}

/// Finite multi-`path(f)` walks held within the bound, and walks past the bound that drop their
/// path arrays (or build strings from them), answer as `/usr/bin/jq` 1.7.1 does.
#[test]
fn many_path_calls_within_bound_or_unheld_answer_as_jq_8382() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (program, want) in [
        // Held within the bound (200 paths = 9180 keys past the 64th <= 10000).
        (
            format!("{G_CLOSURE}[limit(200; g(.)) | [.]] | length"),
            "200\n",
        ),
        (
            format!("{G_CLOSURE}[limit(200; g(.)) as $p | $p] | length"),
            "200\n",
        ),
        (
            format!("{G_INDEX}[limit(200; g(0)) | [.]] | length"),
            "200\n",
        ),
        (
            format!("{NEST}[limit(200; nest(0)) | [.]] | length"),
            "200\n",
        ),
        // Past the bound, holding none of the path arrays (or only the last).
        (
            format!("{G_CLOSURE}[limit(500; g(.)) | length] | add"),
            "124750\n",
        ),
        (
            format!("{G_INDEX}[limit(600; g(0)) | length] | add"),
            "179700\n",
        ),
        (
            format!("{G_INDEX}reduce limit(600; g(0)) as $p (null; $p) | length"),
            "599\n",
        ),
        (
            format!(r#"{G_INDEX}[limit(600; g(0)) | "y" * (5000 + length)] | length"#),
            "600\n",
        ),
        (
            format!("{NEST}[limit(500; nest(0)) | length] | add"),
            "124750\n",
        ),
        // Stays out of the walk charge: holds strings, not path arrays.
        (
            format!("{G_INDEX}[limit(600; g(0)) | tostring] | map(length) | add"),
            "719401\n",
        ),
    ] {
        let (out, err, code, decisions) = run(&["-nc", &program], None, "10000", dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }
    Ok(())
}

/// Each document in a multi-document run starts a fresh `Vm` and fresh walk charge: 150 paths
/// hold 85 * 86 / 2 = 3655 keys past the 64th, so two documents together would pass 4000 if the
/// charge carried over in `Spare`, yet both answer as jq 1.7.1 does.
#[test]
fn multi_document_runs_start_a_fresh_walk_charge_8382() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let program = format!("{G_INDEX}[limit(150; g(0)) | [.]] | length");
    let (out, err, code, decisions) =
        run(&["-c", &program], Some(b"null\nnull\n"), "4000", dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("150\n150\n", "", 0));
    assert_eq!(decisions, "taken\n");
    Ok(())
}

/// A file input with multiple walking `paths` leaves (#8357) charges all `paths` walks in the run
/// together under `SUCCINCTLY_DEBUG_CALL_MACHINE_COLLECTED_ENTRIES`: a 150-level nested array
/// gives 86 * 87 / 2 = 3741 keys past the 64th per walk (18705 across 5 walks), so holding all 5
/// is refused uncatchably at 10000 and answers `750` at 20000, while dropping the paths answers
/// `56625` at 10000 (captured from `/usr/bin/jq` 1.7.1). Note: bare `paths` sets `Code::paths`,
/// so `Compiled::reads_documents()` is false in jq mode and the file materializes before `vm::run`.
#[test]
fn file_input_walking_paths_respects_collected_bound_8382() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input_path = dir.path().join("deep.json");
    let deep = format!("{}0{}", "[".repeat(150), "]".repeat(150));
    std::fs::write(&input_path, &deep)?;
    let input_file = input_path.to_string_lossy().into_owned();

    const R: &str = "def r: if false then r else . end; ";
    let held = format!("{R}[range(5) as $i | paths | [.]] | length");
    for program in [held.clone(), format!(r#"try ({held}) catch "caught""#)] {
        let (out, err, code, decisions) =
            run(&["-c", &program, &input_file], None, "10000", dir.path())?;
        assert_eq!(out, "", "{program}");
        assert_eq!(code, 5, "{program}");
        assert!(
            err.contains("memory limit exceeded"),
            "{program}: stderr={err:?}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }

    let (out, err, code, decisions) = run(&["-c", &held, &input_file], None, "20000", dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("750\n", "", 0));
    assert_eq!(decisions, "taken\n");

    let unheld = format!("{R}[range(5) as $i | paths | length] | add");
    let (out, err, code, decisions) =
        run(&["-c", &unheld, &input_file], None, "10000", dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("56625\n", "", 0));
    assert_eq!(decisions, "taken\n");
    Ok(())
}
