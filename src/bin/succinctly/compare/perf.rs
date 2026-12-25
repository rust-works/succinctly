//! Dimensions D and E: wall time and peak memory per query × input (#5409).
//!
//! Method (docs/guides/benchmarking.md § A/B): process-spawn timings, every tool
//! once per repetition with the order rotated so none is always the one that
//! starts warm (or loaded), min/median/MAD, and an output-identity gate before
//! any number is believed. A row whose output differs from the primary
//! reference is reported as a correctness row and gets no timing. Memory is read
//! from separate, untimed runs, so a wrapper's own spawn never lands in a
//! wall-clock sample. Peak RSS comes from `/usr/bin/time`; it counts the pages of
//! the mapped executable, so a 24 MiB binary reads several MiB above a 2.5 MiB one
//! with the same heap (#5578). Private memory (anonymous pages only) is read beside it.

use super::exec::{exec_digest, signal_of, ExecDigest, PERF_DEADLINE};
use super::harness::{stats, Stats, Tool};
use super::manifest::{sha256_file, sha256_hex};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

/// A row whose slowest tool has a median above this many milliseconds is long
/// enough that run-to-run noise (scheduler, frequency, cache state) dominates
/// the figure, so it is given more repetitions (#5581). The shorter rows are
/// stable and stay as they are.
pub const SLOW_ROW_MS: f64 = 15.0;
/// How many repetitions a slow row is topped up to, at least.
pub const SLOW_ROW_REPS: usize = 21;
/// The most extra wall time, summed over every tool, a row may spend on timed top-up
/// repetitions (the untimed peak-RSS runs are not counted), so a 100 MB row of several seconds is not tripled.
pub const SLOW_ROW_EXTRA_BUDGET_MS: f64 = 30_000.0;

/// Tiers in ascending size; a query's `max_tier` caps how far up it runs.
pub const TIERS: &[&str] = &["1mb", "10mb", "100mb", HUGE_TIER];

/// The opt-in tier above 100 MB (`--huge`, #6915). Its rows are kept apart from the headline
/// ones (`Results::perf_huge`), time and measure one run where a smaller tier takes several, and
/// record how each tool ended, so a kill or a deadline is a result and not a missing row.
pub const HUGE_TIER: &str = "1gb";
/// Timed repetitions of a [`HUGE_TIER`] row, as at 100 MB: a repetition is a minute or more.
pub const HUGE_REPS: usize = 3;

#[derive(Debug, Clone, Deserialize)]
pub struct InputSpec {
    pub id: String,
    pub shape: String,
    pub tier: String,
    /// `succinctly json generate -p`. Unused by a corpus input.
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub seed: u64,
    pub sha256: String,
    /// A real file from the benchmark corpus (`file` in `tests/data/bench-corpus/manifest.json`)
    /// instead of a generated one (#5552). It is copied to the inputs directory, so a query
    /// names it like any other input.
    #[serde(default)]
    pub corpus: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PerfQuery {
    pub id: String,
    pub flags: Vec<String>,
    pub filter: String,
    /// Shapes the query applies to; `none` runs it with no input file.
    pub shapes: Vec<String>,
    pub max_tier: String,
    /// The input is written to a pipe on the tool's stdin instead of named as a file
    /// argument (`@stdin`, #6914).
    pub stdin: bool,
}

/// The pseudo-flag that feeds the input through a pipe on stdin: the row's file is read once
/// and written to the tool's standard input, which is a pipe and never a redirected regular
/// file (a tool can tell the two apart, #6914). No file argument is passed.
pub const STDIN_FLAG: &str = "@stdin";
/// A stdin row's id ends with this, after its file-route twin's id.
pub const STDIN_SUFFIX: &str = "_stdin";

/// A flag that stands for the input file's name, where an option takes one
/// (`--slurpfile d @INPUT@`). A query that uses it passes the file only there.
pub const INPUT_FLAG: &str = "@INPUT@";
/// A pseudo-flag, `@files=N`, that passes the input file `N` times as positional
/// arguments, so a run reads several files.
pub const FILES_FLAG_PREFIX: &str = "@files=";
/// The most copies `@files=N` may ask for.
const MAX_FILE_COPIES: usize = 16;

/// `id<TAB>flags<TAB>filter<TAB>shape,shape<TAB>max_tier` (`-` for no flags).
pub fn parse_queries(text: &str) -> Result<Vec<PerfQuery>> {
    let mut out = vec![];
    for (n, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != 5 {
            bail!(
                "perf query line {}: expected 5 tab-separated columns",
                n + 1
            );
        }
        if !TIERS.contains(&c[4]) {
            bail!("perf query line {}: unknown tier `{}`", n + 1, c[4]);
        }
        let flags: Vec<&str> = c[1].split(' ').collect();
        let shapes: Vec<&str> = c[3].split(',').collect();
        for f in flags.iter().filter(|f| f.starts_with(FILES_FLAG_PREFIX)) {
            let copies = f[FILES_FLAG_PREFIX.len()..].parse::<usize>();
            if !matches!(copies, Ok(n) if (1..=MAX_FILE_COPIES).contains(&n)) {
                bail!(
                    "perf query line {}: `{f}` wants a count from 1 to {MAX_FILE_COPIES}",
                    n + 1
                );
            }
        }
        if shapes.contains(&"none")
            && flags
                .iter()
                .any(|f| *f == INPUT_FLAG || f.starts_with(FILES_FLAG_PREFIX))
        {
            bail!(
                "perf query line {}: `{INPUT_FLAG}` and `{FILES_FLAG_PREFIX}N` need an input file, and shape `none` has none",
                n + 1
            );
        }
        if flags.contains(&STDIN_FLAG) {
            if shapes.contains(&"none") {
                bail!(
                    "perf query line {}: `{STDIN_FLAG}` feeds an input file, and shape `none` has none",
                    n + 1
                );
            }
            if flags
                .iter()
                .any(|f| *f == INPUT_FLAG || f.starts_with(FILES_FLAG_PREFIX))
            {
                bail!(
                    "perf query line {}: `{STDIN_FLAG}` passes no file argument, so `{INPUT_FLAG}` and `{FILES_FLAG_PREFIX}N` have nothing to name",
                    n + 1
                );
            }
            if !c[0].ends_with(STDIN_SUFFIX) {
                bail!(
                    "perf query line {}: a `{STDIN_FLAG}` row's id ends with `{STDIN_SUFFIX}`, after its file-route twin's",
                    n + 1
                );
            }
        }
        if c[0].ends_with(STDIN_SUFFIX) && !flags.contains(&STDIN_FLAG) {
            bail!(
                "perf query line {}: `{}` ends with `{STDIN_SUFFIX}`, which names a `{STDIN_FLAG}` row, and has no `{STDIN_FLAG}`",
                n + 1,
                c[0]
            );
        }
        if flags.contains(&INPUT_FLAG) && flags.iter().any(|f| f.starts_with(FILES_FLAG_PREFIX)) {
            bail!(
                "perf query line {}: `{INPUT_FLAG}` names the file once, so `{FILES_FLAG_PREFIX}N` has nothing to repeat",
                n + 1
            );
        }
        out.push(PerfQuery {
            id: c[0].into(),
            flags: if c[1] == "-" {
                vec![]
            } else {
                c[1].split(' ')
                    .filter(|f| *f != STDIN_FLAG)
                    .map(String::from)
                    .collect()
            },
            filter: c[2].into(),
            shapes: c[3].split(',').map(String::from).collect(),
            max_tier: c[4].into(),
            stdin: flags.contains(&STDIN_FLAG),
        });
    }
    Ok(out)
}

fn tier_rank(t: &str) -> usize {
    TIERS.iter().position(|x| *x == t).unwrap_or(usize::MAX)
}

/// The (query, input) rows to run at `tiers` (inclusive upper bound).
pub fn plan<'a>(
    queries: &'a [PerfQuery],
    inputs: &'a [InputSpec],
    top_tier: &str,
) -> Vec<(&'a PerfQuery, Option<&'a InputSpec>)> {
    let mut rows = vec![];
    for q in queries {
        for shape in &q.shapes {
            if shape == "none" {
                rows.push((q, None));
                continue;
            }
            for i in inputs.iter().filter(|i| &i.shape == shape) {
                if tier_rank(&i.tier) <= tier_rank(top_tier).min(tier_rank(&q.max_tier)) {
                    rows.push((q, Some(i)));
                }
            }
        }
    }
    rows
}

/// The top tier a run times: `--full --huge` reaches the huge tier, `--full` 100 MB, a quick run 1 MB.
pub fn top_tier(full: bool, huge: bool) -> &'static str {
    match (full, huge) {
        (true, true) => HUGE_TIER,
        (true, false) => "100mb",
        _ => "1mb",
    }
}

/// One planned row: a query on an input (`None` for a query that reads none).
pub type PlannedRow<'a> = (&'a PerfQuery, Option<&'a InputSpec>);

/// The planned rows of a run split into those that can run here and those dropped because
/// their fetched corpus file is not on this machine (`scripts/sync-bench-corpus.sh`).
/// One definition for the run, which notes what it dropped, and for the `--write-docs` guard.
pub fn split_available<'a>(
    root: &Path,
    queries: &'a [PerfQuery],
    inputs: &'a [InputSpec],
    top_tier: &str,
) -> (Vec<PlannedRow<'a>>, Vec<PlannedRow<'a>>) {
    plan(queries, inputs, top_tier)
        .into_iter()
        .partition(|(_, i)| i.is_none_or(|i| available(root, i)))
}

/// Refuse a run whose plan would drop corpus rows. `--write-docs` commits the run as the
/// platform's report, and a report with fewer rows shifts every geomean and count in it
/// without a trace in the exit status (#7077, #6872).
pub fn require_corpus(
    root: &Path,
    queries: &[PerfQuery],
    inputs: &[InputSpec],
    top_tier: &str,
) -> Result<()> {
    let (_, dropped) = split_available(root, queries, inputs, top_tier);
    let missing: std::collections::BTreeSet<String> = dropped
        .iter()
        .filter_map(|(_, i)| *i)
        .map(|i| format!("{} ({})", i.id, i.corpus.as_deref().unwrap_or_default()))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    bail!(
        "--write-docs refused before measuring anything: {} perf row(s) would be dropped because \
         corpus file(s) are not on this machine: {} (run scripts/sync-bench-corpus.sh to fetch them)",
        dropped.len(),
        missing.into_iter().collect::<Vec<_>>().join(", ")
    )
}

/// Where a corpus file may be: the vendored seed first, then the copy
/// `scripts/sync-bench-corpus.sh` fetches (a file too large to commit).
fn corpus_candidates(root: &Path, file: &str) -> [PathBuf; 2] {
    [
        root.join("tests/data/bench-corpus/seed").join(file),
        root.join("data/bench/corpus").join(file),
    ]
}

/// The corpus file behind `spec`, or `None` when it is a generated input or the file is not
/// on this machine (a fetched one before `scripts/sync-bench-corpus.sh` has run).
pub fn corpus_source(root: &Path, spec: &InputSpec) -> Option<PathBuf> {
    let file = spec.corpus.as_deref()?;
    corpus_candidates(root, file)
        .into_iter()
        .find(|p| p.is_file())
}

/// Whether `spec` can be produced here: a generated input always can, a corpus input only
/// when its file is present.
pub fn available(root: &Path, spec: &InputSpec) -> bool {
    spec.corpus.is_none() || corpus_source(root, spec).is_some()
}

/// Generate `spec` into `dir` if absent (or copy its corpus file there) and verify its
/// sha256, so a changed generator or a changed corpus file is a failure and not a silently
/// different workload.
pub fn ensure_input(
    root: &Path,
    generator: &Path,
    dir: &Path,
    spec: &InputSpec,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.json", spec.id));
    if let Some(file) = &spec.corpus {
        // A copy left by an earlier run is refreshed when it no longer matches the pin
        // (the corpus file was re-pinned), and only then judged against it below.
        let cached_ok = std::fs::read(&path).is_ok_and(|b| sha256_hex(&b) == spec.sha256);
        if !cached_ok {
            let Some(from) = corpus_source(root, spec) else {
                bail!(
                    "{} names corpus file {file}, which is in neither {} (run \
                     scripts/sync-bench-corpus.sh to fetch it)",
                    spec.id,
                    corpus_candidates(root, file)
                        .map(|p| p.display().to_string())
                        .join(" nor ")
                );
            };
            std::fs::copy(&from, &path)
                .with_context(|| format!("copying {} to {}", from.display(), path.display()))?;
        }
    } else if !path.exists() {
        let status = Command::new(generator)
            .args([
                "json",
                "generate",
                &spec.size,
                "-p",
                &spec.pattern,
                "-s",
                &spec.seed.to_string(),
                "-o",
            ])
            .arg(&path)
            .stdout(Stdio::null())
            .status()
            .context("running `json generate`")?;
        if !status.success() {
            bail!("generating {} failed", spec.id);
        }
    }
    let got = sha256_file(&path)?;
    if got != spec.sha256 {
        bail!(
            "{} has sha256 {got}, the manifest pins {} ({}; \
             delete {} to regenerate, or re-pin on purpose)",
            spec.id,
            spec.sha256,
            if spec.corpus.is_some() {
                "the corpus file changed"
            } else {
                "the generator or a stale file changed"
            },
            path.display()
        );
    }
    Ok(path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Gate {
    Match,
    Differs,
    /// A tool was killed by a signal or ran past the deadline on a [`HUGE_TIER`] row, so there is
    /// no output to compare. Its exit status and peak memory are recorded, and it is no timing
    /// row (#6915).
    Incomplete,
}

/// How one tool's gate run ended, recorded for a [`HUGE_TIER`] row (#6915): an out-of-memory
/// kill, a crash and a refusal are results there, not a hole in the table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunEnd {
    /// The exit status; `None` when a signal or the deadline ended the run.
    pub exit: Option<i32>,
    /// The signal that killed it (`9`: the kernel's out-of-memory kill, or macOS's jetsam).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// It ran past the deadline and was killed by the harness.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub timed_out: bool,
}

impl RunEnd {
    fn of(e: &ExecDigest) -> Self {
        Self {
            exit: e.exit,
            signal: e.signal,
            timed_out: e.timed_out,
        }
    }

    fn of_status(status: &std::process::ExitStatus) -> Self {
        Self {
            exit: status.code(),
            signal: signal_of(status),
            timed_out: false,
        }
    }

    /// No exit status to compare: a signal or the deadline ended it.
    pub fn killed(&self) -> bool {
        self.signal.is_some() || self.timed_out
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolResult {
    pub tool: String,
    pub stats: Option<Stats>,
    /// Standard deviation over mean, in percent.
    pub cv_pct: Option<f64>,
    pub peak_rss_kb: Option<u64>,
    /// Private (anonymous) memory in KiB, without the file-backed pages of the mapped
    /// executable and libraries that peak RSS charges (#5578). Linux: the largest
    /// `RssAnon` seen while the process ran (sampled, so a lower bound for a run too
    /// short to sample twice). macOS: `peak memory footprint`. `None` elsewhere.
    pub private_kb: Option<u64>,
    /// Instructions executed (`I refs` of one `valgrind --tool=cachegrind` run, #5552): a
    /// count that machine load cannot move, beside the wall-clock. `None` without
    /// `--cachegrind`, on a row too large to run under valgrind, or where valgrind failed.
    pub instructions: Option<u64>,
    /// How the gate run ended. Recorded on [`HUGE_TIER`] rows only, so every other row serializes
    /// as it always has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<RunEnd>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PerfRow {
    pub query: String,
    pub input: String,
    pub tier: String,
    /// Subject vs the primary reference. A differing row is untimed.
    pub gate: Gate,
    /// Subject vs the secondary reference, when there is one.
    pub gate_secondary: Option<Gate>,
    pub tools: Vec<ToolResult>,
    /// Timed repetitions each tool ran (a slow row is topped up past the requested count).
    pub reps: usize,
    /// Median ratios (reference ÷ subject); `None` unless that pair's output matched.
    pub speedup_primary: Option<f64>,
    /// The speedups above are ratios of each tool's minimum rather than its median: set for a
    /// slow row ([`SLOW_ROW_MS`]) that reached [`SLOW_ROW_REPS`] repetitions, whose median the
    /// run-to-run noise moves. A slow row the time budget cut short keeps the median, since the
    /// minimum of a handful of runs is no steadier. `secondary_over_primary` is always a median.
    pub ratio_from_min: bool,
    pub speedup_secondary: Option<f64>,
    /// Secondary ÷ primary median, so a change in the reference's own speed is visible.
    pub secondary_over_primary: Option<f64>,
    pub rss_ratio_primary: Option<f64>,
    /// The same ratio over private memory (`ToolResult::private_kb`).
    pub private_ratio_primary: Option<f64>,
    /// The same ratio over instructions executed (`ToolResult::instructions`).
    pub ir_ratio_primary: Option<f64>,
    /// Any tool's CV exceeds 5%.
    pub noisy: bool,
    /// The input file's size in bytes, recorded on [`HUGE_TIER`] rows so the report can state
    /// peak memory as a multiple of the input (#6915).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_bytes: Option<u64>,
}

impl PerfRow {
    /// A row where succinctly was killed or hit the deadline and the reference finished: unlike
    /// an out-of-memory kill of jq, it says something about succinctly, so it is a divergence
    /// like an output difference (#6915). One definition, for the run's verdict and the report.
    pub fn subject_unfinished_alone(&self) -> bool {
        self.gate == Gate::Incomplete
            && self.tools.len() > 1
            && self.tools[0].end.as_ref().is_some_and(RunEnd::killed)
            && self.tools[1].end.as_ref().is_some_and(|e| !e.killed())
    }
}

/// The command line of one run: the flags, the filter, then the input file. `@INPUT@` in
/// the flags is the file's name at that position, and then it is not appended again;
/// `@files=N` appends it `N` times; `@stdin` appends nothing (the input is piped).
fn args_for(q: &PerfQuery, file: Option<&str>) -> Vec<String> {
    let mut a = vec![];
    let mut named = false;
    let mut copies = 1;
    for f in &q.flags {
        if f == INPUT_FLAG {
            a.extend(file.map(String::from));
            named = true;
        } else if let Some(n) = f.strip_prefix(FILES_FLAG_PREFIX) {
            copies = n.parse().unwrap_or(1);
        } else {
            a.push(f.clone());
        }
    }
    a.push(q.filter.clone());
    // A stdin row passes the input on the pipe, not as an argument.
    if !named && !q.stdin {
        for _ in 0..copies {
            a.extend(file.map(String::from));
        }
    }
    a
}

/// What every run of a tool shares: its prefix and flags, the working directory and a
/// fixed environment, so the timed, peak-RSS and private-memory runs are one configuration.
fn configure<'a>(
    cmd: &'a mut Command,
    tool: &Tool,
    args: &[String],
    cwd: &Path,
) -> &'a mut Command {
    cmd.args(&tool.prefix)
        .args(args)
        .current_dir(cwd)
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
}

/// The stdin of a run: a pipe when the row feeds its input (see [`with_feed`]), else nothing.
fn stdin_for(feed: Option<&[u8]>) -> Stdio {
    if feed.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    }
}

/// Run `f` on `child` while `feed` is written to its piped stdin on another thread, so a
/// tool that reads its input as it goes and one that slurps it all see the same pipe a
/// producer (`curl`, `kubectl`) would give them (#6914). The pipe is closed when the bytes
/// are written, and a tool that stops reading (`first`, `limit`) ends the write on `EPIPE`,
/// which is ignored. Without a `feed` this is just `f(child)`.
fn with_feed<T>(child: &mut Child, feed: Option<&[u8]>, f: impl FnOnce(&mut Child) -> T) -> T {
    let sin = child.stdin.take();
    std::thread::scope(|s| {
        if let (Some(mut sin), Some(bytes)) = (sin, feed) {
            s.spawn(move || {
                let _ = sin.write_all(bytes);
            });
        }
        f(child)
    })
}

fn time_once(tool: &Tool, args: &[String], cwd: &Path, feed: Option<&[u8]>) -> Result<f64> {
    time_once_ended(tool, args, cwd, feed).map(|(ms, _)| ms)
}

/// [`time_once`], also how the run ended: on a 1 GB row a tool the memory pressure of a later
/// repetition kills must not leave a truncated time that reads as a sample (#6915).
fn time_once_ended(
    tool: &Tool,
    args: &[String],
    cwd: &Path,
    feed: Option<&[u8]>,
) -> Result<(f64, Option<RunEnd>)> {
    let start = Instant::now();
    let mut child = configure(&mut Command::new(&tool.program), tool, args, cwd)
        .stdin(stdin_for(feed))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("spawning {}", tool.name))?;
    let status = with_feed(&mut child, feed, Child::wait);
    let ms = start.elapsed().as_secs_f64() * 1e3;
    Ok((ms, status.ok().as_ref().map(RunEnd::of_status)))
}

/// Peak resident set size in KiB from `/usr/bin/time`'s report (`-l` on macOS, `-v` on Linux).
pub fn parse_rss_kb(report: &str) -> Option<u64> {
    for line in report.lines() {
        let l = line.trim();
        if let Some(v) = l.strip_suffix("maximum resident set size") {
            return v.trim().parse::<u64>().ok().map(|b| b / 1024);
        }
        if let Some(v) = l.strip_prefix("Maximum resident set size (kbytes):") {
            return v.trim().parse().ok();
        }
    }
    None
}

/// macOS `/usr/bin/time -l` prints the peak memory footprint (dirty and compressed pages,
/// no file-backed ones) in bytes; returned in KiB.
#[cfg(any(target_os = "macos", test))]
pub fn parse_footprint_kb(report: &str) -> Option<u64> {
    report.lines().find_map(|line| {
        let v = line.trim().strip_suffix("peak memory footprint")?;
        v.trim().parse::<u64>().ok().map(|b| b / 1024)
    })
}

/// The `RssAnon` line of a `/proc/<pid>/status`, in KiB.
#[cfg(any(target_os = "linux", test))]
pub fn parse_rss_anon_kb(status: &str) -> Option<u64> {
    status.lines().find_map(|line| {
        let v = line.strip_prefix("RssAnon:")?;
        v.trim().strip_suffix("kB")?.trim().parse().ok()
    })
}

/// One untimed run's memory: peak RSS and private memory, each `None` where this
/// platform cannot read it.
struct MemSample {
    rss_kb: Option<u64>,
    private_kb: Option<u64>,
}

fn mem_once(tool: &Tool, args: &[String], cwd: &Path, feed: Option<&[u8]>) -> MemSample {
    let report = time_report(tool, args, cwd, feed);
    MemSample {
        rss_kb: report.as_deref().and_then(parse_rss_kb),
        private_kb: private_once(tool, args, cwd, feed, report.as_deref()),
    }
}

#[cfg(target_os = "macos")]
fn private_once(
    _: &Tool,
    _: &[String],
    _: &Path,
    _: Option<&[u8]>,
    report: Option<&str>,
) -> Option<u64> {
    report.and_then(parse_footprint_kb)
}

/// Spawn the tool and read `RssAnon` from `/proc/<pid>/status` for as long as it runs.
/// The kernel drops the counters when the process exits, so the figure is the largest
/// sample, not an exact peak, and it is a second run of the tool beside `time_report`'s.
/// `spawn` returns only once the child has called `exec`, so the first sample is the
/// tool's own address space and never a copy of this process's.
#[cfg(target_os = "linux")]
fn private_once(
    tool: &Tool,
    args: &[String],
    cwd: &Path,
    feed: Option<&[u8]>,
    _: Option<&str>,
) -> Option<u64> {
    let mut child = configure(&mut Command::new(&tool.program), tool, args, cwd)
        .stdin(stdin_for(feed))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let path = format!("/proc/{}/status", child.id());
    let start = Instant::now();
    with_feed(&mut child, feed, |child| {
        let mut best = None;
        while matches!(child.try_wait(), Ok(None)) {
            if start.elapsed() > PERF_DEADLINE {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            if let Some(kb) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| parse_rss_anon_kb(&t))
            {
                best = best.max(Some(kb));
            }
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
        best
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn private_once(
    _: &Tool,
    _: &[String],
    _: &Path,
    _: Option<&[u8]>,
    _: Option<&str>,
) -> Option<u64> {
    None
}

/// `/usr/bin/time`'s report (`-l` on macOS, `-v` on Linux) for one untimed run.
fn time_report(tool: &Tool, args: &[String], cwd: &Path, feed: Option<&[u8]>) -> Option<String> {
    let flag = if cfg!(target_os = "macos") {
        "-l"
    } else {
        "-v"
    };
    let mut child = configure(
        Command::new("/usr/bin/time").arg(flag).arg(&tool.program),
        tool,
        args,
        cwd,
    )
    .stdin(stdin_for(feed))
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .spawn()
    .ok()?;
    let mut err = child.stderr.take()?;
    let report = with_feed(&mut child, feed, |c| {
        let mut buf = vec![];
        let _ = err.read_to_end(&mut buf);
        let _ = c.wait();
        buf
    });
    Some(String::from_utf8_lossy(&report).into_owned())
}

fn cv_pct(samples: &[f64]) -> f64 {
    let n = samples.len() as f64;
    let mean = samples.iter().sum::<f64>() / n;
    if samples.len() < 2 || mean == 0.0 {
        return 0.0;
    }
    let var = samples.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0);
    100.0 * var.sqrt() / mean
}

/// Is any tool's median over [`SLOW_ROW_MS`]?
#[cfg(test)]
fn is_slow(samples: &[Vec<f64>]) -> bool {
    is_slow_over(samples, SLOW_ROW_MS)
}

/// [`is_slow`] against a threshold of the caller's choosing (#5931): a test that must not depend
/// on how fast the host spawns a process names its own.
fn is_slow_over(samples: &[Vec<f64>], slow_ms: f64) -> bool {
    samples
        .iter()
        .filter(|s| !s.is_empty())
        .any(|s| stats(s).median_ms > slow_ms)
}

/// How many repetitions to add to `done` already taken: none for a row whose
/// slowest median is at most [`SLOW_ROW_MS`]; otherwise up to
/// [`SLOW_ROW_REPS`] in total, held to [`SLOW_ROW_EXTRA_BUDGET_MS`] of extra
/// wall time across every tool.
#[cfg(test)]
fn extra_reps(samples: &[Vec<f64>], done: usize) -> usize {
    extra_reps_over(samples, done, SLOW_ROW_MS)
}

/// [`extra_reps`] against the threshold [`is_slow_over`] takes.
fn extra_reps_over(samples: &[Vec<f64>], done: usize, slow_ms: f64) -> usize {
    if !is_slow_over(samples, slow_ms) {
        return 0;
    }
    let per_rep: f64 = samples
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| stats(s).median_ms)
        .sum();
    let affordable = (SLOW_ROW_EXTRA_BUDGET_MS / per_rep) as usize;
    SLOW_ROW_REPS.saturating_sub(done).min(affordable)
}

fn median_u64(mut v: Vec<u64>) -> Option<u64> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}

/// The instruction count in cachegrind's log (`I   refs:      1,234,567`).
pub fn parse_ir(log: &str) -> Option<u64> {
    log.lines().find_map(|line| {
        let v = line.split_once("I   refs:")?.1;
        v.trim().replace(',', "").parse().ok()
    })
}

/// The longest one tool's run under valgrind may take (~50x its native time).
const IR_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

/// Instructions one run of `tool` executes, from `valgrind --tool=cachegrind`. The count is
/// stable to within a hair (a hash seed or an allocator can move it by a few instructions), so
/// one run is enough for a signal read at a 5% band. Cache simulation is off (only `Ir` is
/// read), and the run has the timed runs' working directory and environment. A tool that exits
/// non-zero still has a valid count (valgrind passes its status through, and the output gate
/// has already matched it to the reference's), so the count is whatever the log holds: `None`
/// when valgrind could not run the tool at all, or ran past [`IR_DEADLINE`].
fn ir_once(
    valgrind: &Path,
    tool: &Tool,
    args: &[String],
    cwd: &Path,
    feed: Option<&[u8]>,
) -> Option<u64> {
    let name: String = tool
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let dir = std::env::temp_dir().join(format!("compare-cg-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let log = dir.join("cg.log");
    let mut child = Command::new(valgrind)
        .args(["--tool=cachegrind", "--cache-sim=no"])
        .arg(format!("--log-file={}", log.display()))
        .arg(format!(
            "--cachegrind-out-file={}",
            dir.join("cg.out").display()
        ))
        .arg(&tool.program)
        .args(&tool.prefix)
        .args(args)
        .current_dir(cwd)
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .stdin(stdin_for(feed))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    let finished = with_feed(&mut child, feed, |child| loop {
        match child.try_wait() {
            Ok(Some(_)) => break true,
            Ok(None) if start.elapsed() < IR_DEADLINE => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    });
    let count = std::fs::read_to_string(&log)
        .ok()
        .and_then(|t| parse_ir(&t))
        .filter(|_| finished);
    let _ = std::fs::remove_dir_all(&dir);
    count
}

/// A tool's entry on a row that was not timed: how its gate run ended and the peak memory of one
/// untimed run, none for a tool that ran past the deadline (#6915).
fn untimed_result(
    tool: &Tool,
    args: &[String],
    cwd: &Path,
    feed: Option<&[u8]>,
    end: &RunEnd,
) -> ToolResult {
    // A tool that ran past the deadline is not run again, unbounded, for its memory.
    let mem = if end.timed_out {
        MemSample {
            rss_kb: None,
            private_kb: None,
        }
    } else {
        mem_once(tool, args, cwd, feed)
    };
    ToolResult {
        tool: tool.name.clone(),
        stats: None,
        cv_pct: None,
        peak_rss_kb: mem.rss_kb,
        private_kb: mem.private_kb,
        instructions: None,
        end: Some(end.clone()),
    }
}

/// Run one row. `tools[0]` is the subject, `tools[1]` the primary reference,
/// `tools[2]` (optional) the secondary.
pub fn run_row(
    tools: &[Tool],
    q: &PerfQuery,
    input: Option<&InputSpec>,
    inputs_dir: &Path,
    reps: usize,
) -> Result<PerfRow> {
    run_row_with(tools, q, input, inputs_dir, reps, None)
}

/// [`run_row`], also counting each tool's instructions under the `valgrind` at that path (#5552).
pub fn run_row_with(
    tools: &[Tool],
    q: &PerfQuery,
    input: Option<&InputSpec>,
    inputs_dir: &Path,
    reps: usize,
    valgrind: Option<&Path>,
) -> Result<PerfRow> {
    run_row_over(tools, q, input, inputs_dir, reps, valgrind, SLOW_ROW_MS)
}

/// [`run_row_with`] against the slow-row threshold of the caller's choosing (#5931).
fn run_row_over(
    tools: &[Tool],
    q: &PerfQuery,
    input: Option<&InputSpec>,
    inputs_dir: &Path,
    reps: usize,
    valgrind: Option<&Path>,
    slow_ms: f64,
) -> Result<PerfRow> {
    run_row_bounded(
        tools,
        q,
        input,
        inputs_dir,
        reps,
        valgrind,
        slow_ms,
        PERF_DEADLINE,
    )
}

/// [`run_row_over`] with the gate's deadline of the caller's choosing: a test cannot wait out
/// [`PERF_DEADLINE`] to see a run recorded as having exceeded it (#6915).
#[allow(clippy::too_many_arguments)]
fn run_row_bounded(
    tools: &[Tool],
    q: &PerfQuery,
    input: Option<&InputSpec>,
    inputs_dir: &Path,
    reps: usize,
    valgrind: Option<&Path>,
    slow_ms: f64,
    deadline: std::time::Duration,
) -> Result<PerfRow> {
    let file = input.map(|i| format!("{}.json", i.id));
    let args = args_for(q, file.as_deref());
    // A stdin row reads its input once and pipes it into every run, the gate's included.
    let fed: Option<Vec<u8>> = match (q.stdin, &file) {
        (true, Some(f)) => {
            Some(std::fs::read(inputs_dir.join(f)).with_context(|| format!("reading {f}"))?)
        }
        _ => None,
    };
    let feed = fed.as_deref();
    // The opt-in 1 GB tier records how each tool ended and checks that every timed run ended the
    // same way (#6915).
    let huge = input.is_some_and(|i| i.tier == HUGE_TIER);
    // Output-identity gate: hash each tool's stdout, compare with its exit status.
    let mut digest = vec![];
    let mut ends: Vec<RunEnd> = vec![];
    for t in tools {
        let e = exec_digest(t, &args, feed.unwrap_or_default(), inputs_dir, deadline)?;
        // Past the deadline a smaller row has nothing to say and aborts the run; a 1 GB row is
        // the one where a slow tool is the finding, so it is recorded.
        if e.timed_out && !huge {
            bail!(
                "{} did not finish `{}` on {:?} within {:?}",
                t.name,
                q.id,
                file,
                deadline
            );
        }
        ends.push(RunEnd::of(&e));
        digest.push((e.exit, e.stdout_sha256));
    }
    let gate_of = |i: usize| {
        if huge && (ends[0].killed() || ends[i].killed()) {
            Gate::Incomplete
        } else if digest[i] == digest[0] {
            Gate::Match
        } else {
            Gate::Differs
        }
    };
    let gate = gate_of(1);
    let gate_secondary = (tools.len() > 2).then(|| gate_of(2));
    let mut row = PerfRow {
        query: q.id.clone(),
        input: input.map_or_else(|| "none".into(), |i| i.id.clone()),
        tier: input.map_or_else(|| "startup".into(), |i| i.tier.clone()),
        gate,
        gate_secondary,
        tools: vec![],
        reps: 0,
        speedup_primary: None,
        ratio_from_min: false,
        speedup_secondary: None,
        secondary_over_primary: None,
        rss_ratio_primary: None,
        private_ratio_primary: None,
        ir_ratio_primary: None,
        noisy: false,
        input_bytes: None,
    };
    if huge {
        row.input_bytes = file
            .as_ref()
            .and_then(|f| std::fs::metadata(inputs_dir.join(f)).ok())
            .map(|m| m.len());
    }
    if gate == Gate::Incomplete || (huge && gate == Gate::Differs) {
        // No timing either way, but on a 1 GB row what each tool did is the finding: the peak
        // memory a killed tool reached, or the exit status of one that refused (#6915).
        for (i, t) in tools.iter().enumerate() {
            row.tools
                .push(untimed_result(t, &args, inputs_dir, feed, &ends[i]));
        }
        return Ok(row);
    }
    if gate == Gate::Differs || reps == 0 {
        return Ok(row);
    }
    // A secondary reference that did not finish the gate run is not run three more times: it
    // gets an untimed entry after the timed ones, and `gate_secondary` says why it has no ratio.
    let all_tools = tools;
    let tools = if huge && gate_secondary == Some(Gate::Incomplete) {
        &tools[..2]
    } else {
        tools
    };
    let mut samples: Vec<Vec<f64>> = vec![vec![]; tools.len()];
    // One untimed warm-up of each, then rotate the starting tool every repetition. A 1 GB row's
    // gate run has read the file into the page cache already, and a second run of a tool that
    // takes minutes is not worth its cost.
    if !huge {
        for t in tools {
            time_once(t, &args, inputs_dir, feed)?;
        }
    }
    let mut rep = 0;
    let mut total = reps;
    // A 1 GB run that ends differently from the gate's (a kill under memory pressure that the
    // gate run did not meet) voids the row's timings.
    let mut drifted = false;
    'reps: while rep < total {
        for k in 0..tools.len() {
            let i = (rep + k) % tools.len();
            let (ms, end) = time_once_ended(&tools[i], &args, inputs_dir, feed)?;
            if let Some(e) = end.filter(|e| huge && *e != ends[i]) {
                ends[i] = e;
                drifted = true;
                break 'reps;
            }
            samples[i].push(ms);
        }
        rep += 1;
        if rep == reps {
            total += extra_reps_over(&samples, reps, slow_ms);
        }
    }
    if drifted {
        row.gate = Gate::Incomplete;
        for (i, t) in all_tools.iter().enumerate() {
            row.tools
                .push(untimed_result(t, &args, inputs_dir, feed, &ends[i]));
        }
        return Ok(row);
    }
    row.reps = total;
    for (i, t) in tools.iter().enumerate() {
        let mem: Vec<MemSample> = (0..3)
            .map(|_| mem_once(t, &args, inputs_dir, feed))
            .collect();
        let rss = median_u64(mem.iter().filter_map(|m| m.rss_kb).collect());
        let private = median_u64(mem.iter().filter_map(|m| m.private_kb).collect());
        row.tools.push(ToolResult {
            tool: t.name.clone(),
            stats: Some(stats(&samples[i])),
            cv_pct: Some(cv_pct(&samples[i])),
            peak_rss_kb: rss,
            private_kb: private,
            // The secondary reference is not counted: nothing reports it.
            instructions: valgrind
                .filter(|_| i < 2)
                .and_then(|v| ir_once(v, t, &args, inputs_dir, feed)),
            end: huge.then(|| ends[i].clone()),
        });
    }
    row.noisy = row.tools.iter().any(|t| t.cv_pct.is_some_and(|c| c > 5.0));
    // A slow row's median moves with the run (a control read 0.75x-1.40x, #5581) while its
    // minimum does not, so a row that got the full top-up rates each pair by the minimum.
    row.ratio_from_min = is_slow_over(&samples, slow_ms) && total >= SLOW_ROW_REPS;
    let from_min = row.ratio_from_min;
    let stat = |i: usize, min: bool| {
        row.tools[i]
            .stats
            .as_ref()
            .map(|s| if min { s.min_ms } else { s.median_ms })
            .unwrap()
    };
    row.speedup_primary = Some(stat(1, from_min) / stat(0, from_min));
    if gate_secondary == Some(Gate::Match) {
        row.speedup_secondary = Some(stat(2, from_min) / stat(0, from_min));
    }
    if tools.len() > 2 && digest[1] == digest[2] {
        // The reference's own change in speed: its run-to-run spread is the point, so a median.
        row.secondary_over_primary = Some(stat(2, false) / stat(1, false));
    }
    let ratio = |a: Option<u64>, b: Option<u64>| match (a, b) {
        (Some(s), Some(r)) if r > 0 => Some(s as f64 / r as f64),
        _ => None,
    };
    if all_tools.len() > tools.len() {
        row.tools.push(untimed_result(
            &all_tools[2],
            &args,
            inputs_dir,
            feed,
            &ends[2],
        ));
    }
    row.rss_ratio_primary = ratio(row.tools[0].peak_rss_kb, row.tools[1].peak_rss_kb);
    row.private_ratio_primary = ratio(row.tools[0].private_kb, row.tools[1].private_kb);
    row.ir_ratio_primary = ratio(row.tools[0].instructions, row.tools[1].instructions);
    Ok(row)
}

#[cfg(test)]
mod tests;
