//! #8381: the call machine runs a collector, a `reduce` or a `foreach` whose body may run as one
//! leaf on `Interp::eval` to its end in that one evaluation, and before the leaf's meter nothing
//! read the memory limit until the leaf ended, so `[range(1e9) | [range(100)]]` in a program the
//! machine takes grew past the limit until the system stopped it. Each program below is refused
//! with the memory bound's wording and exit status, before any output, and a `try` does not
//! catch it. `SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT` sets the limit at 128 MiB, and each
//! program is sized to build at most about 500 MB without the meter, so a regression answers
//! (and fails) rather than filling the runner. Expected answers were captured from `/usr/bin/jq`
//! (1.7.1, macOS arm64) with `-nc`.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const MEMORY_LIMIT: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT";

/// A recursive `def`, so that the machine takes each program.
const R: &str = "def r: if false then r else . end; ";

/// `(stdout, stderr, exit, decisions)` of `succinctly jq -nc <filter>` with a memory limit of
/// 128 MiB.
fn run(filter: &str, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", filter])
                .env("LC_ALL", "C")
                .env(LOG, &log)
                .env(MEMORY_LIMIT, (128_u64 << 20).to_string());
            command
        },
        None,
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

#[test]
fn a_leaf_that_builds_past_the_memory_limit_is_refused_8381() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for body in [
        "[range(1e6) | [range(16)]]",
        "[range(6000) as $n | [range($n)]]",
        "[range(4e6) | {a: .}]",
        "[foreach range(4e6) as $i (0; .+1; [.])]",
        "reduce range(15000) as $i ([]; . + [[range(1000)]])",
        r#"[range(6000) as $n | path(getpath([range($n)|"x"]))]"#,
    ] {
        for program in [
            format!("{R}{body} | length"),
            format!(r#"{R}try ({body} | length) catch "caught""#),
            format!("{R}({body})? | length"),
        ] {
            let (out, err, code, decisions) = run(&program, dir.path())?;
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

/// The same leaves within the limit answer as jq 1.7.1 does.
#[test]
fn a_leaf_within_the_memory_limit_answers_as_jq_8381() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (body, want) in [
        ("[range(100000) | [range(4)]] | length", "100000\n"),
        ("[range(400) as $n | [range($n)]] | length", "400\n"),
        ("[range(100000) | {a: .}] | length", "100000\n"),
        (
            "[foreach range(100000) as $i (0; .+1; [.])] | length",
            "100000\n",
        ),
        (
            "reduce range(100000) as $i ([]; . + [[$i]]) | length",
            "100000\n",
        ),
        (
            r#"[range(300) as $n | path(getpath([range($n)|"x"]))] | length"#,
            "300\n",
        ),
    ] {
        let program = format!("{R}{body}");
        let (out, err, code, decisions) = run(&program, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }
    Ok(())
}

/// `(stderr, exit, peak resident bytes)` of `succinctly jq -nc <filter>` with a memory limit of
/// `limit` bytes, the peak as the system counted it for the child (`wait4`'s `ru_maxrss`: KiB on
/// Linux, bytes on macOS).
#[cfg(unix)]
#[allow(unsafe_code)] // `wait4`, the one call that reaps a child with its own `rusage`: `std::process` has none.
fn run_peak(filter: &str, limit: u64) -> Result<(String, i32, u64)> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = Command::new(succinctly_bin())
        .args(["jq", "-nc", filter])
        .env("LC_ALL", "C")
        .env(MEMORY_LIMIT, limit.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut err = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        stderr.read_to_string(&mut err)?;
    }
    let pid = libc::pid_t::try_from(child.id())?;
    let mut status = 0;
    // SAFETY: a zeroed `rusage` is a valid value, and `wait4` writes one into it.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: `pid` is this test's own unreaped child; `status` and `usage` are valid for
        // writes.
        let reaped = unsafe { libc::wait4(pid, &mut status, 0, &mut usage) };
        if reaped == pid {
            break;
        }
        let error = std::io::Error::last_os_error();
        anyhow::ensure!(
            error.kind() == std::io::ErrorKind::Interrupted,
            "wait4: {error}"
        );
    }
    let code = if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else {
        -libc::WTERMSIG(status)
    };
    let max_rss = u64::try_from(usage.ru_maxrss)?;
    let peak = if cfg!(target_os = "linux") {
        max_rss * 1024
    } else {
        max_rss
    };
    Ok((err, code, peak))
}

/// With the real probe, a leaf that collects large values or whose fold allocates 10 MB a step is
/// refused near the limit (#8381): a collector's every growth from 64 values samples the process
/// once a millisecond has passed, whatever its slots weigh, so it takes at most as many values
/// again as it held at its last sample, and a fold samples every 8th step once a millisecond has
/// passed. At a 128 MiB limit each is refused below 320 MiB; without the meter's growth sample the
/// collectors held 25,000 values of 20 KB, 500 MB, before their slots reached the 1 MiB that
/// forces one, and a fold sampled only every 512th step answered after 50.
#[test]
#[cfg(unix)]
fn a_leaf_of_large_values_is_refused_near_the_limit_8381() -> Result<()> {
    const LIMIT: u64 = 128 << 20;
    for body in [
        "[range(25000) | tostring * 20000] | length",
        "[range(25000) | {a: (tostring * 20000)}] | length",
        r#"reduce range(50) as $i ([]; . + ["x" * 10000000 + ($i|tostring)]) | length"#,
        r#"[foreach range(50) as $i (""; "x" * 10000000 + ($i|tostring))] | length"#,
    ] {
        let program = format!("{R}{body}");
        let (err, code, peak) = run_peak(&program, LIMIT)?;
        assert_eq!(
            (err.as_str(), code),
            ("jq: error (at <unknown>): memory limit exceeded\n", 5),
            "{program}"
        );
        assert!(
            peak < 320 << 20,
            "{program}: peak {} MiB against a limit of 128",
            peak >> 20
        );
    }
    Ok(())
}
