//! `env.json`: the machine and build a run was taken on (#5409 rule 4).

use crate::cli::bench_runner::metadata::{
    collect_git_info, collect_system_info, collect_toolchain_info, GitInfo, SystemInfo,
    ToolchainInfo,
};
use anyhow::Result;
use serde::Serialize;
use std::process::Command;

#[derive(Debug, Clone, Serialize)]
pub struct Env {
    pub git: GitInfo,
    pub system: SystemInfo,
    pub toolchain: ToolchainInfo,
    pub on_battery: Option<bool>,
    pub load_average_1m: Option<f64>,
    pub succinctly_sha256: String,
    pub succinctly_profile: &'static str,
    pub succinctly_features: Vec<String>,
    /// Whether the measured binary is the harness itself rather than a separate
    /// `--subject` or `--build-subject` build (#5570, #7385).
    pub subject_is_harness: bool,
    /// The performance rows timed a copy stripped as the release archive's binary is (#7321).
    pub timed_binary_stripped: bool,
    pub jq_sha256: String,
    pub jq_version: String,
    pub jq_build_configuration: String,
    /// Why this run's timings must not be quoted; empty when valid.
    pub invalid_reasons: Vec<String>,
}

fn cmd_stdout(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn on_battery() -> Option<bool> {
    if cfg!(target_os = "macos") {
        return cmd_stdout("pmset", &["-g", "batt"]).map(|s| s.contains("Battery Power"));
    }
    let mut seen = false;
    for e in std::fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let p = e.path();
        if std::fs::read_to_string(p.join("type")).ok()?.trim() == "Battery" {
            seen = true;
            if std::fs::read_to_string(p.join("status")).is_ok_and(|s| s.trim() == "Discharging") {
                return Some(true);
            }
        }
    }
    seen.then_some(false)
}

fn load_average() -> Option<f64> {
    let raw = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .or_else(|| cmd_stdout("sysctl", &["-n", "vm.loadavg"]))?;
    raw.trim_matches(|c| c == '{' || c == '}' || c == ' ')
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn features() -> Vec<String> {
    let mut f: Vec<&'static str> = vec![];
    if cfg!(feature = "cli") {
        f.push("cli");
    }
    if cfg!(feature = "simd") {
        f.push("simd");
    }
    if cfg!(feature = "regex") {
        f.push("regex");
    }
    if cfg!(feature = "serde") {
        f.push("serde");
    }
    for (on, name) in [
        (cfg!(feature = "scalar-yaml"), "scalar-yaml"),
        (cfg!(feature = "portable-popcount"), "portable-popcount"),
        (cfg!(feature = "select-stats"), "select-stats"),
        (cfg!(feature = "share-stats"), "share-stats"),
    ] {
        if on {
            f.push(name);
        }
    }
    f.into_iter().map(String::from).collect()
}

fn collect_invalid_reasons(
    dirty: bool,
    on_battery: Option<bool>,
    profile: &str,
    subject_is_harness: bool,
    feats: &[String],
) -> Vec<String> {
    let mut invalid = vec![];
    if dirty {
        invalid.push("dirty working tree".to_string());
    }
    if on_battery == Some(true) {
        invalid.push("running on battery power".to_string());
    }
    if profile != "release" {
        invalid.push("succinctly is not a release build".to_string());
    }
    if subject_is_harness {
        invalid.push(
            "measured binary is the harness itself (carries `bench-runner`); \
             pass --build-subject or --subject to measure a separate build"
                .to_string(),
        );
    }
    for bad in [
        "scalar-yaml",
        "portable-popcount",
        "select-stats",
        "share-stats",
    ] {
        if feats.iter().any(|f| f == bad) {
            invalid.push(format!("measurement-distorting feature `{bad}` is enabled"));
        }
    }
    invalid
}

impl Env {
    /// `subject` is the binary under test and its features; `None` times the harness itself.
    pub fn collect(
        jq: &std::path::Path,
        jq_sha256: String,
        subject: Option<(&std::path::Path, Vec<String>)>,
    ) -> Result<Self> {
        let git = collect_git_info()?;
        let on_battery = on_battery();
        let profile = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        };
        let me = std::env::current_exe()?;
        let (subject_exe, feats) = match subject {
            Some((exe, feats)) => (exe.to_path_buf(), feats),
            None => (me.clone(), features()),
        };
        let me_canon = me.canonicalize().unwrap_or(me);
        let subject_canon = subject_exe
            .canonicalize()
            .unwrap_or_else(|_| subject_exe.clone());
        let subject_is_harness = me_canon == subject_canon;
        let invalid =
            collect_invalid_reasons(git.dirty, on_battery, profile, subject_is_harness, &feats);
        let jq_str = jq.to_string_lossy();
        Ok(Self {
            git,
            system: collect_system_info(),
            toolchain: collect_toolchain_info()?,
            on_battery,
            load_average_1m: load_average(),
            succinctly_sha256: super::manifest::sha256_hex(&std::fs::read(&subject_exe)?),
            succinctly_profile: profile,
            succinctly_features: feats,
            subject_is_harness,
            timed_binary_stripped: false,
            jq_sha256,
            jq_version: cmd_stdout(&jq_str, &["--version"]).unwrap_or_default(),
            jq_build_configuration: cmd_stdout(&jq_str, &["--build-configuration"])
                .unwrap_or_default(),
            invalid_reasons: invalid,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::collect_invalid_reasons;

    #[test]
    fn measuring_the_harness_itself_invalidates_the_run_7385() {
        let cli = vec!["cli".to_string()];
        let harness = collect_invalid_reasons(false, Some(false), "release", true, &cli);
        assert_eq!(harness.len(), 1, "{harness:?}");
        assert!(harness[0].contains("harness itself"), "{harness:?}");
        assert!(harness[0].contains("--build-subject"), "{harness:?}");
        assert!(harness[0].contains("--subject"), "{harness:?}");

        let separate = collect_invalid_reasons(false, Some(false), "release", false, &cli);
        assert!(separate.is_empty(), "{separate:?}");
    }

    #[test]
    fn host_profile_and_distorting_feature_checks_still_fire() {
        let reasons = collect_invalid_reasons(
            true,
            Some(true),
            "debug",
            false,
            &["cli".into(), "select-stats".into()],
        );
        assert_eq!(reasons.len(), 4, "{reasons:?}");
        assert!(reasons.iter().any(|r| r.contains("dirty")));
        assert!(reasons.iter().any(|r| r.contains("battery")));
        assert!(reasons.iter().any(|r| r.contains("not a release build")));
        assert!(reasons.iter().any(|r| r.contains("select-stats")));
    }
}
