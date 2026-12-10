//! Dimension F: robustness and resource limits (#5409).
//!
//! Each probe is run through both tools under a deadline and classified as
//! `ok`, `error` (non-zero exit), `crash` (killed by a signal, or a Rust panic)
//! or `timeout`. Stdout and exit status must match the reference; the class is
//! reported regardless, so a crash that jq shares is still visible. Inputs that
//! would be megabytes on disk (deep nesting, a 10 MB string, a million keys)
//! are generated here from a `@gen:` spec rather than checked in.

use super::exec::{exec_within, Exec, DEADLINE};
use super::harness::Tool;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

/// Default per-probe deadline for both tools. Subject runs always use this
/// deadline; a probe in `robust.tsv` may set a longer reference deadline when
/// the reference is known to run near 10 s (#8304).
pub const SUBJECT_DEADLINE: Duration = DEADLINE;

#[derive(Debug, Clone)]
pub struct Probe {
    pub id: String,
    pub area: String,
    pub args: Vec<String>,
    pub stdin: String,
    /// `head` pipes the tool into `head -n1` to exercise SIGPIPE handling;
    /// `ulimit-v:<KiB>` caps its address space (Linux; elsewhere the probe is a no-op).
    pub wrap: Option<String>,
    /// Optional per-probe deadline for the reference tool (`None` uses [`SUBJECT_DEADLINE`]).
    /// Subject runs always stay on [`SUBJECT_DEADLINE`] (#8304).
    pub reference_deadline: Option<Duration>,
}

/// Expand a `@gen:<kind>:<n>` stdin spec.
pub fn generate(spec: &str) -> Result<String> {
    let mut it = spec.strip_prefix("@gen:").unwrap_or(spec).splitn(2, ':');
    let kind = it.next().unwrap_or_default();
    let n: usize = it
        .next()
        .unwrap_or_default()
        .parse()
        .context("@gen needs a count")?;
    Ok(match kind {
        "nested-array" => format!("{}{}", "[".repeat(n), "]".repeat(n)),
        "nested-object" => format!("{}1{}", "{\"a\":".repeat(n), "}".repeat(n)),
        "long-string" => format!("\"{}\"", "a".repeat(n)),
        "wide-object" => {
            let body: Vec<String> = (0..n).map(|i| format!("\"k{i}\":{i}")).collect();
            format!("{{{}}}", body.join(","))
        }
        "int-array" => format!(
            "[{}]",
            (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
        ),
        other => bail!("unknown @gen kind `{other}`"),
    })
}

/// `id<TAB>area<TAB>args-as-JSON-array<TAB>stdin<TAB>wrap[<TAB>ref-deadline-secs]`, stdin being
/// `-`, a JSON string, or a `@gen:` spec; `wrap` is `-`, `head`, or `ulimit-v:<KiB>`; optional
/// column 6 is `-` or a positive integer number of seconds for the reference's deadline (#8304).
pub fn parse_probes(text: &str) -> Result<Vec<Probe>> {
    let mut out = vec![];
    for (n, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let c: Vec<&str> = line.split('\t').collect();
        if !(5..=6).contains(&c.len()) {
            bail!(
                "robust line {}: expected 5 or 6 tab-separated columns",
                n + 1
            );
        }
        let stdin = match c[3] {
            "-" => String::new(),
            s if s.starts_with("@gen:") => generate(s)?,
            s => {
                serde_json::from_str(s).with_context(|| format!("robust line {}: stdin", n + 1))?
            }
        };
        let reference_deadline = match c.get(5).copied() {
            None | Some("-") => None,
            Some(s) => {
                let secs: u64 = s
                    .parse()
                    .with_context(|| format!("robust line {}: reference deadline", n + 1))?;
                if secs == 0 {
                    bail!(
                        "robust line {}: reference deadline must be at least 1 s",
                        n + 1
                    );
                }
                Some(Duration::from_secs(secs))
            }
        };
        out.push(Probe {
            id: c[0].into(),
            area: c[1].into(),
            args: serde_json::from_str(c[2])
                .with_context(|| format!("robust line {}: args", n + 1))?,
            stdin,
            wrap: (c[4] != "-").then(|| c[4].to_string()),
            reference_deadline,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Class {
    Ok,
    Error,
    Crash,
    Timeout,
}

impl Class {
    pub const ALL: [Self; 4] = [Self::Ok, Self::Error, Self::Crash, Self::Timeout];

    /// The name the report, `results.json` and a ledger entry's `subject_class` /
    /// `reference_class` use.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Crash => "crash",
            Self::Timeout => "timeout",
        }
    }

    /// The class called `name`, or `None`: a ledger entry naming an unknown class is refused.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }
}

pub fn classify(e: &Exec) -> Class {
    if e.timed_out {
        Class::Timeout
    } else if e.exit.is_none() || String::from_utf8_lossy(&e.stderr).contains("panicked at") {
        Class::Crash
    } else if e.exit == Some(0) {
        Class::Ok
    } else {
        Class::Error
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub id: String,
    pub area: String,
    pub matches: bool,
    pub reference: Class,
    pub subject: Class,
    pub reference_exit: Option<i32>,
    pub subject_exit: Option<i32>,
    pub reference_ms: f64,
    pub subject_ms: f64,
}

impl Row {
    /// Whether the ledger must list this row: it differs from the reference, or succinctly
    /// crashed or hung, which is listed even when jq does the same.
    pub fn is_ledgered(&self) -> bool {
        !self.matches || matches!(self.subject, Class::Crash | Class::Timeout)
    }

    /// Whether only the reference hit its deadline while succinctly finished: the reference did
    /// not answer in time to compare against, rather than succinctly disagreeing with an answer
    /// (#8304).
    pub fn reference_timed_out_alone(&self) -> bool {
        self.reference == Class::Timeout && self.subject != Class::Timeout
    }
}

fn wrapped(tool: &Tool, wrap: Option<&str>) -> Tool {
    match wrap {
        Some("head") => Tool {
            name: tool.name.clone(),
            program: "bash".into(),
            prefix: [
                "-c",
                "set -o pipefail; \"$@\" | head -n1",
                "bash",
                tool.program.as_str(),
            ]
            .iter()
            .map(ToString::to_string)
            .chain(tool.prefix.iter().cloned())
            .collect(),
        },
        Some(w) if w.starts_with("ulimit-v:") => Tool {
            name: tool.name.clone(),
            program: "bash".into(),
            // macOS refuses `ulimit -v`: skip there; elsewhere a refused limit exits 99, not a silent pass.
            prefix: [
                "-c",
                "ulimit -v \"$0\" 2>/dev/null || { [ \"$(uname)\" = Darwin ] && exit 0; exit 99; }; exec \"$@\"",
                &w["ulimit-v:".len()..],
                tool.program.as_str(),
            ]
            .iter()
            .map(ToString::to_string)
            .chain(tool.prefix.iter().cloned())
            .collect(),
        },
        _ => tool.clone(),
    }
}

fn timed(tool: &Tool, p: &Probe, cwd: &Path, deadline: Duration) -> Result<(Exec, f64)> {
    let t = wrapped(tool, p.wrap.as_deref());
    let start = std::time::Instant::now();
    let e = exec_within(&t, &p.args, &p.stdin, cwd, deadline)?;
    Ok((e, start.elapsed().as_secs_f64() * 1e3))
}

/// `only`: run just these probe ids.
pub fn run(
    reference: &Tool,
    subject: &Tool,
    probes: &[Probe],
    only: Option<&BTreeSet<String>>,
    cwd: &Path,
) -> Result<Vec<Row>> {
    run_with_subject_deadline(reference, subject, probes, only, cwd, SUBJECT_DEADLINE)
}

fn run_with_subject_deadline(
    reference: &Tool,
    subject: &Tool,
    probes: &[Probe],
    only: Option<&BTreeSet<String>>,
    cwd: &Path,
    subject_deadline: Duration,
) -> Result<Vec<Row>> {
    let mut rows = vec![];
    for p in probes {
        if only.is_some_and(|s| !s.contains(&p.id)) {
            continue;
        }
        let ref_deadline = p.reference_deadline.unwrap_or(subject_deadline);
        let (r, rms) = timed(reference, p, cwd, ref_deadline)?;
        let (s, sms) = timed(subject, p, cwd, subject_deadline)?;
        rows.push(Row {
            id: p.id.clone(),
            area: p.area.clone(),
            matches: r.exit == s.exit && r.stdout == s.stdout && !(r.timed_out ^ s.timed_out),
            reference: classify(&r),
            subject: classify(&s),
            reference_exit: r.exit,
            subject_exit: s.exit,
            reference_ms: rms,
            subject_ms: sms,
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(exit: Option<i32>, err: &str, timed_out: bool) -> Exec {
        Exec {
            exit,
            signal: None,
            stdout: vec![],
            stderr: err.into(),
            timed_out,
        }
    }

    #[test]
    fn generators_build_the_documented_shapes() {
        assert_eq!(generate("@gen:nested-array:3").unwrap(), "[[[]]]");
        assert_eq!(
            generate("@gen:nested-object:2").unwrap(),
            "{\"a\":{\"a\":1}}"
        );
        assert_eq!(generate("@gen:long-string:2").unwrap(), "\"aa\"");
        assert_eq!(
            generate("@gen:wide-object:2").unwrap(),
            "{\"k0\":0,\"k1\":1}"
        );
        assert_eq!(generate("@gen:int-array:3").unwrap(), "[0,1,2]");
        assert!(generate("@gen:nope:1").is_err() && generate("@gen:long-string:x").is_err());
    }

    #[test]
    fn classes_separate_error_crash_and_timeout() {
        assert_eq!(classify(&e(Some(0), "", false)), Class::Ok);
        assert_eq!(classify(&e(Some(5), "", false)), Class::Error);
        assert_eq!(classify(&e(None, "", false)), Class::Crash);
        assert_eq!(
            classify(&e(Some(101), "thread 'main' panicked at x", false)),
            Class::Crash
        );
        assert_eq!(classify(&e(None, "", true)), Class::Timeout);
    }

    /// A ledger entry names a class by the word `results.json` records for it.
    #[test]
    fn a_class_is_named_as_it_is_serialized() {
        for c in Class::ALL {
            assert_eq!(serde_json::to_value(c).unwrap(), c.name());
            assert_eq!(Class::from_name(c.name()), Some(c));
        }
        assert!(Class::from_name("Crash").is_none() && Class::from_name("signal").is_none());
    }

    #[test]
    fn the_checked_in_probes_parse() {
        let text = include_str!("../../../../comparison/jq/probes/robust.tsv");
        let probes = parse_probes(text).unwrap();
        assert!(probes.len() >= 30);
        let many = probes
            .iter()
            .find(|p| p.id == "regex-many-matches")
            .expect("regex-many-matches");
        assert_eq!(many.reference_deadline, Some(Duration::from_secs(30)));
        let gsub = probes
            .iter()
            .find(|p| p.id == "regex-gsub-large")
            .expect("regex-gsub-large");
        assert_eq!(gsub.reference_deadline, None);
        assert!(parse_probes("a\tb\n").is_err());
    }

    #[test]
    fn parse_probes_accepts_optional_reference_deadline_column_and_rejects_bad_values() {
        let ok = parse_probes(
            "p1\tx\t[]\t-\t-\n\
             p2\tx\t[]\t-\t-\t-\n\
             p3\tx\t[]\t-\t-\t30\n",
        )
        .unwrap();
        assert_eq!(ok[0].reference_deadline, None);
        assert_eq!(ok[1].reference_deadline, None);
        assert_eq!(ok[2].reference_deadline, Some(Duration::from_secs(30)));
        for bad in [
            "a\tb\t[]\t-\t-\t0\n",
            "a\tb\t[]\t-\t-\tnope\n",
            "a\tb\t[]\t-\t-\t-5\n",
            "a\tb\t[]\t-\t-\t30\textra\n",
        ] {
            assert!(parse_probes(bad).is_err(), "{bad:?}");
        }
    }

    /// A per-probe reference deadline lets a slow reference finish and agree, without relaxing
    /// the subject's own deadline; a reference-only timeout is distinguished from both timing out
    /// (#8304).
    #[test]
    fn per_probe_reference_deadline_governs_reference_only_and_classifies_timeouts() {
        let cwd = Path::new(".");
        let subject_deadline = Duration::from_millis(120);
        let fast = sh("echo 1");
        let slow = sh("sleep 0.3; echo 1");
        let mut probe = parse_probes("p\tregex\t[]\t-\t-\n").unwrap().pop().unwrap();

        // Without a per-probe override the slow reference hits the default deadline while the fast
        // subject finishes: reference-only timeout.
        let ref_to = run_with_subject_deadline(
            &slow,
            &fast,
            std::slice::from_ref(&probe),
            None,
            cwd,
            subject_deadline,
        )
        .unwrap();
        assert!(!ref_to[0].matches);
        assert_eq!(
            (ref_to[0].reference, ref_to[0].subject),
            (Class::Timeout, Class::Ok)
        );
        assert!(ref_to[0].reference_timed_out_alone());
        assert!(ref_to[0].is_ledgered());

        // With a longer reference deadline the same slow reference finishes and matches.
        probe.reference_deadline = Some(Duration::from_millis(1500));
        let ref_ok = run_with_subject_deadline(
            &slow,
            &fast,
            std::slice::from_ref(&probe),
            None,
            cwd,
            subject_deadline,
        )
        .unwrap();
        assert!(ref_ok[0].matches);
        assert_eq!(
            (ref_ok[0].reference, ref_ok[0].subject),
            (Class::Ok, Class::Ok)
        );
        assert!(!ref_ok[0].reference_timed_out_alone());
        assert!(!ref_ok[0].is_ledgered());

        // The per-probe reference deadline must NOT relax succinctly's deadline: a slow subject
        // still times out at `subject_deadline`.
        let subj_to = run_with_subject_deadline(
            &fast,
            &slow,
            std::slice::from_ref(&probe),
            None,
            cwd,
            subject_deadline,
        )
        .unwrap();
        assert!(!subj_to[0].matches);
        assert_eq!(
            (subj_to[0].reference, subj_to[0].subject),
            (Class::Ok, Class::Timeout)
        );
        assert!(!subj_to[0].reference_timed_out_alone());
        assert!(subj_to[0].is_ledgered());

        // When both tools time out, the row matches, is NOT a reference-only timeout, and is still
        // ledgered because succinctly hung.
        probe.reference_deadline = None;
        let both_to = run_with_subject_deadline(
            &slow,
            &slow,
            std::slice::from_ref(&probe),
            None,
            cwd,
            subject_deadline,
        )
        .unwrap();
        assert!(both_to[0].matches);
        assert_eq!(
            (both_to[0].reference, both_to[0].subject),
            (Class::Timeout, Class::Timeout)
        );
        assert!(!both_to[0].reference_timed_out_alone());
        assert!(both_to[0].is_ledgered());
    }

    fn sh(script: &str) -> Tool {
        Tool {
            name: "sh".into(),
            program: "sh".into(),
            prefix: vec!["-c".into(), script.into(), "sh".into()],
        }
    }

    #[cfg(unix)]
    const ROLE: &str = "COMPARE_ROBUST_ROLE";

    /// A tool that dies on a signal that the kernel would dump: this test binary, re-run for the
    /// test below with [`ROLE`] set, where it lowers its core limit as a run does and aborts. A
    /// `sh -c 'kill -SEGV $$'` here handed a dump of the shell to a piped `core_pattern` handler
    /// on every run of these tests (#7891).
    #[cfg(unix)]
    fn crashing_tool() -> Tool {
        let me = super::super::core_limit::testing::rerun(
            module_path!(),
            "a_subject_crash_is_a_mismatch_and_is_classified",
        );
        Tool {
            name: "crash".into(),
            program: "env".into(),
            prefix: [format!("{ROLE}=crash"), me.program]
                .into_iter()
                .chain(me.prefix)
                .collect(),
        }
    }

    /// The gate must be able to fail on a crash the reference does not have.
    #[cfg(unix)]
    #[test]
    fn a_subject_crash_is_a_mismatch_and_is_classified() {
        if std::env::var(ROLE).as_deref() == Ok("crash") {
            super::super::core_limit::testing::die_on_a_signal_without_a_dump();
        }
        let probes = parse_probes("p\tx\t[]\t-\t-\n").unwrap();
        let ok = sh("echo 1");
        let crash = crashing_tool();
        let rows = run(&ok, &crash, &probes, None, Path::new(".")).unwrap();
        assert!(!rows[0].matches);
        assert_eq!(
            (rows[0].reference, rows[0].subject),
            (Class::Ok, Class::Crash)
        );
        assert!(rows[0].is_ledgered());
        let same = run(&ok, &ok, &probes, None, Path::new(".")).unwrap();
        assert!(same[0].matches && !same[0].is_ledgered());
        // A crash both tools share matches and is still listed. (`KILL`, which is a death by
        // signal like any other to the classifier and is never dumped.)
        let killed = sh("kill -KILL $$");
        let both = run(&killed, &killed, &probes, None, Path::new(".")).unwrap();
        assert!(both[0].matches && both[0].is_ledgered());
        assert_eq!(both[0].subject, Class::Crash);
    }

    #[test]
    fn only_runs_the_listed_probe_ids() {
        let probes = parse_probes("p\tx\t[]\t-\t-\n").unwrap();
        let ok = sh("echo 1");
        let none: BTreeSet<String> = ["other".to_string()].into();
        let one: BTreeSet<String> = ["p".to_string()].into();
        let cwd = Path::new(".");
        assert!(run(&ok, &ok, &probes, Some(&none), cwd).unwrap().is_empty());
        assert_eq!(run(&ok, &ok, &probes, Some(&one), cwd).unwrap().len(), 1);
    }

    #[test]
    fn ulimit_wrap_caps_address_space_or_is_a_no_op() {
        let probes = parse_probes("p\tmem\t[]\t-\tulimit-v:4000000\n").unwrap();
        let t = sh("echo hi");
        let rows = run(&t, &t, &probes, None, Path::new(".")).unwrap();
        assert!(rows[0].matches);
        // Where the limit applies the tool still runs; where it does not the probe exits 0.
        assert_eq!(rows[0].subject_exit, Some(0));
    }

    #[test]
    fn head_wrap_turns_a_pipe_close_into_the_shell_status() {
        let probes = parse_probes("p\tpipe\t[]\t-\thead\n").unwrap();
        let writer = sh("yes");
        let rows = run(&writer, &writer, &probes, None, Path::new(".")).unwrap();
        assert!(rows[0].matches);
        assert_eq!(rows[0].subject_exit, Some(141));
    }
}
