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

/// Where [`peak_child_8381`] finds its request: the file it writes its answer to, beside which
/// `filter` and `limit` are given in [`PEAK_FILTER_ENV`] and [`PEAK_LIMIT_ENV`], and the file
/// the program reads as its standard input, if any, in [`PEAK_INPUT_ENV`] (#8432).
const PEAK_ANSWER_ENV: &str = "SUCCINCTLY_TEST_PEAK_ANSWER_8381";
const PEAK_FILTER_ENV: &str = "SUCCINCTLY_TEST_PEAK_FILTER_8381";
const PEAK_LIMIT_ENV: &str = "SUCCINCTLY_TEST_PEAK_LIMIT_8381";
const PEAK_INPUT_ENV: &str = "SUCCINCTLY_TEST_PEAK_INPUT_8381";

/// A run that has not ended by then is killed, and the test fails on its exit status.
const PEAK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// `(stderr, exit, peak resident bytes)` of `succinctly jq -nc <filter>` with a memory limit of
/// `limit` bytes, the peak as the system counted it for that process alone.
///
/// The process is not this one's child but its grandchild: this test binary runs again as
/// [`peak_child_8381`], a process of a few MB, which starts `succinctly` and reaps it with
/// `wait4`. On Linux a child's `ru_maxrss` starts from the resident peak of the memory its parent
/// held when it was started (`posix_spawn` shares it until `exec`, and `exec` records it), so read
/// in this process, which runs every other test and can hold hundreds of MB, it was this
/// process's peak as often as the child's (#8395's review: a parent holding 300 MB started
/// `/bin/true` and read 311 to 315 MB).
#[cfg(unix)]
pub(crate) fn run_peak(filter: &str, limit: u64) -> Result<(String, i32, u64)> {
    run_peak_on(filter, None, limit)
}

/// [`run_peak`] of `succinctly jq -c <filter>` reading the file `input` as its standard input
/// (#8432), or of `succinctly jq -nc <filter>` with none.
#[cfg(unix)]
pub(crate) fn run_peak_on(
    filter: &str,
    input: Option<&Path>,
    limit: u64,
) -> Result<(String, i32, u64)> {
    let dir = tempfile::tempdir()?;
    let answer = dir.path().join("answer");
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args([
            "per_issue::i8381::peak_child_8381",
            "--exact",
            "--ignored",
            "--test-threads=1",
            "--quiet",
        ])
        .env(PEAK_ANSWER_ENV, &answer)
        .env(PEAK_FILTER_ENV, filter)
        .env(PEAK_LIMIT_ENV, limit.to_string())
        .stdin(std::process::Stdio::null());
    if let Some(input) = input {
        command.env(PEAK_INPUT_ENV, input);
    }
    let output = command.output()?;
    anyhow::ensure!(
        output.status.success(),
        "the peak's child ended with {:?}: {}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(&answer)?;
    let mut lines = text.splitn(3, '\n');
    let code: i32 = lines.next().unwrap_or_default().parse()?;
    let peak: u64 = lines.next().unwrap_or_default().parse()?;
    Ok((lines.next().unwrap_or_default().to_string(), code, peak))
}

/// [`run_peak`]'s child: runs `succinctly jq -nc` on the request in its environment (`-c` with the
/// request's input file as its standard input, when it names one), its stderr to
/// a file so nothing is read before it is reaped, kills it past [`PEAK_TIMEOUT`], and writes its
/// exit (or minus the signal that ended it), its peak in bytes (`ru_maxrss`: KiB on Linux, bytes
/// on macOS) and its stderr to the answer file. Run with no request it does nothing, so a run of
/// the ignored tests passes it.
#[test]
#[cfg(unix)]
#[ignore = "the child process run_peak starts"]
#[allow(unsafe_code)] // `wait4`, the one call that reaps a child with its own `rusage`, and `kill`.
fn peak_child_8381() -> Result<()> {
    let Some(answer) = std::env::var_os(PEAK_ANSWER_ENV) else {
        return Ok(());
    };
    let filter = std::env::var(PEAK_FILTER_ENV)?;
    let limit = std::env::var(PEAK_LIMIT_ENV)?;
    let stderr_path = std::path::PathBuf::from(&answer).with_extension("stderr");
    let (flags, stdin) = match std::env::var_os(PEAK_INPUT_ENV) {
        Some(input) => ("-c", std::process::Stdio::from(std::fs::File::open(input)?)),
        None => ("-nc", std::process::Stdio::null()),
    };
    let child = Command::new(succinctly_bin())
        .args(["jq", flags, &filter])
        .env("LC_ALL", "C")
        .env(MEMORY_LIMIT, limit)
        .stdin(stdin)
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&stderr_path)?)
        .spawn()?;
    let pid = libc::pid_t::try_from(child.id())?;
    let started = std::time::Instant::now();
    let mut killed = false;
    let mut status = 0;
    // SAFETY: a zeroed `rusage` is a valid value, and `wait4` writes one into it.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: `pid` is this process's own unreaped child; `status` and `usage` are valid for
        // writes.
        let reaped = unsafe { libc::wait4(pid, &raw mut status, libc::WNOHANG, &raw mut usage) };
        if reaped == pid {
            break;
        }
        if reaped < 0 {
            let error = std::io::Error::last_os_error();
            anyhow::ensure!(
                error.kind() == std::io::ErrorKind::Interrupted,
                "wait4: {error}"
            );
            continue;
        }
        if !killed && started.elapsed() > PEAK_TIMEOUT {
            // SAFETY: `pid` is still this process's unreaped child, so it names no other process.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            killed = true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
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
    let stderr = std::fs::read_to_string(&stderr_path)?;
    std::fs::write(&answer, format!("{code}\n{peak}\n{stderr}"))?;
    Ok(())
}

/// With the real probe, a leaf that collects large values or whose fold allocates 10 MB a step is
/// refused near the limit (#8381): a collector's every growth from 8 values samples the process
/// once a millisecond has passed, whatever its slots weigh, so it takes at most as many values
/// again as it held at its last sample, and a fold samples every 8th step once a millisecond has
/// passed. At a 128 MiB limit each is refused below 320 MiB. Without the meter's growth sample the
/// collectors held 25,000 values of 20 KB, 500 MB, before their slots reached the 1 MiB that
/// forces one; with growths metered only from 64 values the nested collectors of 60 1 MB strings
/// were never sampled; and a fold sampled only every 512th step answered after 50.
#[test]
#[cfg(unix)]
fn a_leaf_of_large_values_is_refused_near_the_limit_8381() -> Result<()> {
    const LIMIT: u64 = 128 << 20;
    for body in [
        "[range(25000) | tostring * 20000] | length",
        "[range(25000) | {a: (tostring * 20000)}] | length",
        "[range(8) | [range(60) | tostring * 1000000]] | length",
        r#"reduce range(50) as $i ([]; . + ["x" * 10000000 + ($i|tostring)]) | length"#,
        r#"[foreach range(50) as $i (""; "x" * 10000000 + ($i|tostring))] | length"#,
    ] {
        let program = format!("{R}{body}");
        let (err, code, peak) = run_peak(&program, LIMIT)?;
        if std::env::var_os("SUCCINCTLY_TEST_PEAK_REPORT_8381").is_some() {
            eprintln!("peak {} MiB, exit {code}: {program}", peak >> 20);
        }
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
