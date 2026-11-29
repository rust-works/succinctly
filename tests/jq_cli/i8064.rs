//! #8064: the call machine (`SUCCINCTLY_CALL_MACHINE=1`) is bounded by the memory the process
//! holds, and has no bound on a loop's outputs.
//!
//! The shipped evaluators refuse a zero-argument `def`'s tail loop after 2^20 outputs
//! (`f/0: maximum outputs exceeded`, #5379), to keep a collector from exhausting memory; jq 1.7.1
//! has no such bound. `succinctly jq` gives the machine a probe of the process's resident memory
//! (`/proc/self/statm` on Linux, the larger of the physical footprint and the resident size on
//! macOS) and a limit computed from the memory available to it, and the machine samples it as it
//! runs, refusing past the limit with
//! `memory limit exceeded`. So it answers as jq does where the shipped evaluators refuse a loop's
//! outputs, and refuses in bounded memory where jq grows until its allocation fails. These rows
//! run the probe for real; `SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT` lowers the limit so they
//! do not fill the test machine.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const MEMORY: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT";

/// 256 MiB: low enough that the rows refused at it are quick and light, high enough above what
/// the binary holds at rest.
const LOW: &str = "268435456";

/// `(stdout, stderr, exit, taken)` of `succinctly jq -nc <filter>` with the switch on when `on`,
/// with the machine's memory limit set to `memory` bytes when given; `taken` is whether the
/// decision log holds only `taken` lines.
fn run(
    filter: &str,
    on: bool,
    memory: Option<&str>,
    dir: &Path,
) -> Result<(String, String, i32, bool)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command.args(["jq", "-nc", filter]);
            match memory {
                Some(bytes) => command.env(MEMORY, bytes),
                None => command.env_remove(MEMORY),
            };
            command.env(LOG, &log);
            command.env(SWITCH, if on { "1" } else { "0" });
            command
        },
        None,
    )?;
    let decisions = std::fs::read_to_string(&log).unwrap_or_default();
    let mut lines = decisions
        .lines()
        .filter(|line| *line != "compiled")
        .peekable();
    let taken = lines.peek().is_some() && lines.all(|line| line == "taken");
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        taken,
    ))
}

/// Programs the shipped evaluators refuse for their outputs and jq 1.7.1 answers (captured from
/// `/usr/bin/jq` 1.7.1): the machine answers each as jq does.
#[test]
fn a_loop_past_the_shipped_output_bound_answers_as_jq_does_8064() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (filter, want) in [
        (
            "[def f: if . < 1048577 then ., (. + 1 | f) else . end; 0 | f] | length",
            "1048578\n",
        ),
        (
            "def f: if . < 70 then (range(20000) | -1), (. + 1 | f) else . end; [0 | f] | length",
            "1400001\n",
        ),
        // A helper's outputs in front of the call.
        (
            "def g: range(3); def f: if . < 400000 then g, (. + 1 | f) else empty end; \
             [0 | f] | length",
            "1200000\n",
        ),
        // A loop of loops, which the shipped evaluators nest and refuse at their floor.
        (
            "def h($m): if $m < 16132 then $m, h($m + 1) else empty end; \
             def f: if . < 65 then h(0), (. + 1 | f) else empty end; [0 | f] | length",
            "1048580\n",
        ),
    ] {
        let (stdout, stderr, exit, taken) = run(filter, true, None, dir.path())?;
        assert_eq!((stdout.as_str(), exit), (want, 0), "{filter}: {stderr}");
        assert!(taken, "{filter}: declined");
    }
    // Printed rather than collected, past the 2^20 + 1 lines the shipped loop prints before its
    // refusal.
    let filter = "def f: if . < 1100000 then ., (. + 1 | f) else empty end; 0 | f";
    let (stdout, stderr, exit, _) = run(filter, true, None, dir.path())?;
    assert_eq!(exit, 0, "{stderr}");
    assert_eq!(stdout.lines().count(), 1_100_000);
    assert_eq!(stdout.lines().last(), Some("1099999"));
    let (off, stderr, exit, _) = run(filter, false, None, dir.path())?;
    assert_eq!(
        (off.lines().count(), stderr.as_str(), exit),
        (
            (1 << 20) + 1,
            "jq: error (at <unknown>): f/0: maximum outputs exceeded\n",
            5
        )
    );
    Ok(())
}

/// #8064's memory repros: collectors whose values hold heap of their own (objects, arrays,
/// strings), a `reduce`'s and a `foreach`'s state, and collectors the shipped output bound did not
/// see (a loop through a local `def`, an `as` source that does not settle). Each grew past 3 GB
/// on a budget that charged a slot per collected value; each is refused here at the memory limit
/// with its own wording, naming the innermost definition on the call chain or none. jq grows on
/// each until memory runs out.
#[test]
fn a_collector_past_the_memory_limit_is_refused_8064() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for filter in [
        "[def f: def m: .+1 | f; ([range(100)] | tostring), m; 0|f] | length",
        "[def f: (.?) as $x | [range(100)], ($x+1|f); 0|f] | length",
        "[def f: def g: [range(100)], (.+1|f); g; 0|f] | length",
        "[def f: {a: [range(100)]}, (.+1|f); 0|f] | length",
        "reduce (def f: ., (.+1|f); 0|f) as $x (null; [$x, [range(100)], .]) | length",
        "foreach (def f: ., (.+1|f); 0|f) as $x (null; [$x, [range(100)], .]; empty)",
        "[def f: \"\\(.)-\\([range(100)])\", (.+1|f); 0|f] | length",
        // A recursion whose frames keep what each built, collecting nothing.
        "def f: [range(1000)] as $a | f, ($a | length); f | empty",
    ] {
        let (stdout, stderr, exit, taken) = run(filter, true, Some(LOW), dir.path())?;
        assert_eq!((stdout.as_str(), exit), ("", 5), "{filter}: {stderr}");
        assert!(
            stderr.starts_with("jq: error (at <unknown>): ")
                && stderr.ends_with("memory limit exceeded\n")
                && !stderr.contains("recursion"),
            "{filter}: {stderr}"
        );
        assert!(taken, "{filter}: declined");
    }
    // Uncatchable, as the shipped resource refusals are.
    let (stdout, stderr, exit, _) = run(
        r#"[try ([def f: {a: [range(100)]}, (.+1|f); 0|f] | length) catch "caught"]"#,
        true,
        Some(LOW),
        dir.path(),
    )?;
    assert_eq!((stdout.as_str(), exit), ("", 5), "{stderr}");
    assert!(stderr.ends_with("memory limit exceeded\n"), "{stderr}");
    Ok(())
}

/// The limit is sized from the memory available, not fixed below what jq answers: an array of
/// 4 x 10^7 numbers, which jq 1.7.1 answers in 1.84 GB, the shipped route and main's machine
/// answer, answers on the machine at the computed limit (#8064's finding 3).
#[test]
fn an_array_jq_answers_answers_at_the_computed_limit_8064() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let filter = "def f: f; [range(10000000), range(10000000), range(10000000), range(10000000)] \
                  | length";
    let (stdout, stderr, exit, taken) = run(filter, true, None, dir.path())?;
    assert_eq!((stdout.as_str(), exit), ("40000000\n", 0), "{stderr}");
    assert!(taken, "declined");
    Ok(())
}

/// A value shared with one the run holds is held once: `$big`, a 2^20-element array, collected
/// and folded two thousand times answers within a 256 MiB limit, as jq answers it, where a copy
/// each would be 64 GB.
#[test]
fn a_shared_value_collected_many_times_answers_8064() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let big = "[range(1048576)] as $big | \
               def f($n): if $n < 2000 then $big, f($n + 1) else empty end;";
    for (tail, want) in [
        ("[f(0)] | length", "2000\n"),
        ("[f(0) | {a: .}] | map(.a | length) | add", "2097152000\n"),
        ("reduce f(0) as $x ([]; . + [$x]) | length", "2000\n"),
    ] {
        let filter = format!("{big} {tail}");
        let (stdout, stderr, exit, taken) = run(&filter, true, Some(LOW), dir.path())?;
        assert_eq!((stdout.as_str(), exit), (want, 0), "{filter}: {stderr}");
        assert!(taken, "{filter}: declined");
    }
    Ok(())
}

/// The limit counts the whole process, the input document included, so it is sized from the
/// memory available and not fixed: a 217 MB document, which the machine materializes into more
/// than 1.5 GiB (1,871 MB peak on an Apple M5 Max), still answers a recursive-def program as the
/// shipped route and jq 1.7.1 do (`2097152`; jq peaks at 1,945 MB), where a fixed 1.5 GiB limit
/// refused it. Ignored for its weight: it writes the document and needs about 2 GB of memory.
#[test]
#[ignore = "writes a 217 MB fixture and needs about 2 GB of memory"]
fn a_document_past_one_and_a_half_gib_loaded_answers_8064() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let doc = dir.path().join("users.json");
    let generated = Command::new(succinctly_bin())
        .args([
            "json", "generate", "300mb", "-p", "users", "-s", "8064", "-o",
        ])
        .arg(&doc)
        .output()?;
    assert!(generated.status.success(), "{generated:?}");
    let filter = "def f: f; .users | length";
    let mut answers = Vec::new();
    for on in ["0", "1"] {
        let output = Command::new(succinctly_bin())
            .args(["jq", filter])
            .arg(&doc)
            .env(SWITCH, on)
            .env_remove(MEMORY)
            .output()?;
        answers.push((
            String::from_utf8(output.stdout)?,
            String::from_utf8(output.stderr)?,
            output.status.code(),
        ));
    }
    assert_eq!(
        answers[1],
        (String::from("2097152\n"), String::new(), Some(0))
    );
    assert_eq!(answers[0], answers[1]);
    Ok(())
}

/// A recursion whose every leaf builds a few MB the size estimate cannot see (a middle entry, a
/// value two levels down, a large key) is still refused at the limit (#8064's third review): the
/// clock is read at the end of every leaf, so a run of leaves is sampled every millisecond
/// whatever they build. Before, 60 of these leaves ran between two reads of the clock and the
/// first answered `3` at 556 MiB against a 256 MiB limit, never sampled.
#[test]
fn a_run_of_leaves_the_estimate_cannot_see_is_refused_8064() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for filter in [
        "def h($a; $n): if $n == 0 then ($a|length) else h([$a, [range(300000)], 0]; $n-1) end; \
         h(null; 60)",
        "def h($a; $n): if $n == 0 then ($a|length) else h([$a, [[range(300000)]]]; $n-1) end; \
         h(null; 60)",
        "def h($o; $n): if $n == 0 then ($o|length) else \
         h({a: $o, b: [range(300000)], c: 0}; $n-1) end; h(null; 60)",
    ] {
        let (stdout, stderr, exit, taken) = run(filter, true, Some(LOW), dir.path())?;
        assert!(taken, "{filter}");
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), exit),
            ("", "jq: error (at <unknown>): memory limit exceeded\n", 5),
            "{filter}"
        );
    }
    Ok(())
}

/// A document refused at the limit does not end the run (#8064): every later document is still
/// run, and each either answers as alone or is refused with the memory wording. Which, depends on
/// the platform and the allocator: the limit is the process's memory as the system reports it,
/// and an allocator keeps blocks a document freed (macOS's footprint and resident size count
/// them), so a document after one that came close to the limit can be refused at its start
/// (`docs/compliance/jq/limitations.md`). This pins what Linux and macOS share.
#[test]
fn a_document_refused_at_the_limit_does_not_end_the_run_8064() -> Result<()> {
    let filter = "def h($a; $n): if $n == 0 then ($a|length) else \
                  h($a + [(\"x\" * 1000000) + ($n|tostring)]; $n-1) end; h([]; .)";
    let docs = ["400", "3", "80", "3"];
    let (output, exit) = spawn_with_signal_retry(
        || {
            let mut command = Command::new(succinctly_bin());
            command.args(["jq", "-c", filter]);
            command.env(MEMORY, LOW);
            command.env(SWITCH, "1");
            command
        },
        Some(b"400\n3\n80\n3\n"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?;
    assert_eq!(exit, 5, "{stdout}{stderr}");
    let refused: Vec<&str> = stderr.lines().collect();
    assert_eq!(
        refused.first().copied(),
        Some("jq: error (at <stdin>:1): memory limit exceeded"),
        "{stderr}"
    );
    // Every document is accounted for once, in order: an answer on stdout, or a refusal on stderr
    // naming its line.
    let mut answers = stdout.lines();
    let mut next_answer = answers.next();
    for (line, doc) in docs.iter().enumerate().skip(1) {
        let refusal = format!("jq: error (at <stdin>:{}): memory limit exceeded", line + 1);
        if refused.contains(&refusal.as_str()) {
            continue;
        }
        assert_eq!(
            next_answer,
            Some(*doc),
            "document {}: {stdout}{stderr}",
            line + 1
        );
        next_answer = answers.next();
    }
    assert_eq!(next_answer, None, "{stdout}");
    assert!(
        refused
            .iter()
            .all(|line| line.ends_with(": memory limit exceeded")),
        "{stderr}"
    );
    Ok(())
}

/// A run's first leaf is sampled when it ends if it ran for a period, so one that builds much
/// is refused before a second leaf runs (#8064, the review of 96345225b): the first read of the
/// clock had only started it, and a second leaf ran first. Here the first leaf parses a
/// 1-million-number document from a string, about 70 MB, against a 64 MiB limit; the `debug`
/// after it must not run.
#[test]
fn a_long_first_leaf_is_sampled_when_it_ends_8064() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let doc = dir.path().join("s1m.json");
    let numbers = vec!["1"; 1_000_000].join(",");
    std::fs::write(
        &doc,
        format!("\"{{\\\"a\\\":1,\\\"m\\\":[{numbers}],\\\"z\\\":1}}\""),
    )?;
    let filter = ". as $s | def f($n): if $n == 0 then 0 else ($s | fromjson) as $x | \
                  ($x | debug(\"after\")) as $y | f($n-1) + ($y|length) end; f(3)";
    let output = Command::new(succinctly_bin())
        .args(["jq", "-c", filter])
        .arg(&doc)
        .env(SWITCH, "1")
        .env(MEMORY, "67108864")
        .output()?;
    let stderr = String::from_utf8(output.stderr)?;
    assert_eq!(output.status.code(), Some(5), "{stderr}");
    assert!(!stderr.contains("DEBUG"), "{stderr}");
    assert!(stderr.ends_with("memory limit exceeded\n"), "{stderr}");
    Ok(())
}
