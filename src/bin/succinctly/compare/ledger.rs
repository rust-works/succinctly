//! `comparison/jq/divergences/<suite>/<probe>.toml`: every known difference from the reference
//! (#5409), one entry per file (#5769).
//!
//! An id is `<suite>:<probe>` (`features:cbrt/0`, `cli:version`), and it is the path: the suite is
//! the directory, the probe is the file name, with the `/` before an arity written as `.`
//! (`features:strftime/1` is `features/strftime.1.toml`). The file holds the entry's other
//! fields. Taking the id from the path means it cannot drift from a second copy, and one file
//! per entry means two PRs that add or delete different entries never touch the same lines,
//! as `changelog.d/` did for `CHANGELOG.md` (#3920). The run fails on a difference that is not
//! listed and on a listed one that no longer differs, so the ledger cannot drift from the
//! behaviour in either direction (`jq_error_message_tests.rs` does the same for error wording).
//!
//! An id says that a row differs, not how it ends. A robustness entry can therefore also state
//! the outcome class it accepts for each tool (`subject_class`, `reference_class`, #7891): a row
//! that moves between an exit status and death by a signal, or starts to run into the deadline,
//! keeps its id and would otherwise pass unreported.

use super::robust::Class;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const CATEGORIES: &[&str] = &[
    "by-design",
    "host-dependent",
    "newer-than-primary",
    "reference-crash",
    "reference-slow",
    "to-triage",
];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Entry {
    pub id: String,
    /// One of [`CATEGORIES`].
    pub category: String,
    pub reason: String,
    /// Tracking issue, e.g. `#5409`, once one exists.
    pub issue: Option<String>,
    /// `std::env::consts::OS` this entry was observed on (`macos`, `linux`); an
    /// entry for another OS is neither expected nor called stale here.
    pub platform: Option<String>,
    /// Whether the difference shows depends on the host: its speed (a reference that
    /// finishes a probe inside the deadline on a fast machine and not on a slow one), its
    /// address-space footprint (a probe that sits just under a `ulimit -v` cap, #7009), or
    /// the locales it has installed (a probe under `de_DE` falls back to `C` on a host
    /// without it): the entry is expected wherever the difference shows, but is not
    /// called stale where it does not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub volatile: bool,
    /// The outcome classes this entry accepts for succinctly on a robustness row; `None`
    /// leaves the class unchecked, as before the field existed (#7891).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_class: Option<Classes>,
    /// The same for the reference jq, where the row's meaning depends on how jq ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_class: Option<Classes>,
}

/// The outcome classes an entry accepts for one tool.
///
/// In the entry file it is one class (`"error"`), a list where the outcome legitimately
/// depends on the build or the host (`["error", "crash"]`), or a table of either per
/// `std::env::consts::OS` where the platforms differ (`{ linux = "timeout", macos = "error" }`).
/// An OS the table does not name is not checked: that is how a platform nobody has observed is
/// left out.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Classes {
    Everywhere(Vec<Class>),
    PerOs(BTreeMap<String, Vec<Class>>),
}

impl Classes {
    /// The classes accepted on `os`, or `None` when the entry says nothing for it.
    pub fn on(&self, os: &str) -> Option<&[Class]> {
        match self {
            Self::Everywhere(c) => Some(c),
            Self::PerOs(m) => m.get(os).map(Vec::as_slice),
        }
    }
}

/// The values of `std::env::consts::OS` a per-OS class table may name: a misspelt key would
/// otherwise be an expectation that is never checked.
const OSES: &[&str] = &[
    "android",
    "dragonfly",
    "freebsd",
    "illumos",
    "ios",
    "linux",
    "macos",
    "netbsd",
    "openbsd",
    "solaris",
    "windows",
];

/// One class or a non-empty list of distinct classes, as `what` (for the error) wrote it.
fn class_list(what: &str, value: &toml::Value) -> Result<Vec<Class>> {
    let one = |v: &toml::Value| -> Result<Class> {
        let name = v
            .as_str()
            .with_context(|| format!("{what}: a class is a string, not `{v}`"))?;
        Class::from_name(name).with_context(|| {
            format!(
                "{what}: unknown class `{name}` (one of {})",
                Class::ALL.map(|c| format!("`{}`", c.name())).join(", ")
            )
        })
    };
    let list = match value {
        toml::Value::Array(items) => items.iter().map(one).collect::<Result<Vec<_>>>()?,
        v => vec![one(v)?],
    };
    if list.is_empty() {
        anyhow::bail!("{what}: an empty list accepts no outcome; leave the field out instead");
    }
    if let Some(c) = list
        .iter()
        .find(|c| list.iter().filter(|x| x == c).count() > 1)
    {
        anyhow::bail!("{what}: `{}` is listed twice", c.name());
    }
    Ok(list)
}

/// The `field` of entry `id`, whose `platform` is the OS it is restricted to, if any.
fn parse_classes(
    id: &str,
    field: &str,
    platform: Option<&str>,
    value: &toml::Value,
) -> Result<Classes> {
    let what = format!("divergence `{id}`, `{field}`");
    let toml::Value::Table(table) = value else {
        return Ok(Classes::Everywhere(class_list(&what, value)?));
    };
    if table.is_empty() {
        anyhow::bail!("{what}: an empty table checks nothing; leave the field out instead");
    }
    let mut per_os = BTreeMap::new();
    for (os, v) in table {
        if !OSES.contains(&os.as_str()) {
            anyhow::bail!("{what}: `{os}` is not a `std::env::consts::OS` this loader knows");
        }
        if platform.is_some_and(|p| p != os) {
            anyhow::bail!(
                "{what}: names `{os}`, but the entry is for `platform = \"{}\"` only",
                platform.unwrap_or_default()
            );
        }
        per_os.insert(os.clone(), class_list(&format!("{what}, `{os}`"), v)?);
    }
    Ok(Classes::PerOs(per_os))
}

/// The fields of an entry file: every field of [`Entry`] but the id, which is the path.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    category: String,
    reason: String,
    issue: Option<String>,
    platform: Option<String>,
    #[serde(default)]
    volatile: bool,
    subject_class: Option<toml::Value>,
    reference_class: Option<toml::Value>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Outcome {
    /// Observed, not listed.
    pub unlisted: Vec<String>,
    /// Listed, no longer observed.
    pub stale: Vec<String>,
    /// Listed and observed, but a tool ended in a class its entry does not accept (#7891).
    /// Left out of `results.json` when empty, so a run without one is written as before.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub class: Vec<ClassMismatch>,
}

impl Outcome {
    pub fn is_clean(&self) -> bool {
        self.unlisted.is_empty() && self.stale.is_empty() && self.class.is_empty()
    }
}

/// A listed row on which a tool ended in a class its entry does not accept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClassMismatch {
    pub id: String,
    /// `subject` or `reference`: which of the entry's two fields it is.
    pub tool: &'static str,
    pub expected: Vec<Class>,
    pub observed: Class,
}

impl ClassMismatch {
    /// `subject class `crash`, expected `error``: the part after the id.
    pub fn what(&self) -> String {
        let expected: Vec<String> = self
            .expected
            .iter()
            .map(|c| format!("`{}`", c.name()))
            .collect();
        format!(
            "{} class `{}`, expected {}",
            self.tool,
            self.observed.name(),
            expected.join(" or ")
        )
    }
}

impl std::fmt::Display for ClassMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.id, self.what())
    }
}

/// A name in a suite directory or a probe: the characters an id uses, none that a file system
/// reads specially.
fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// A suite directory's name: a name, or one with a `.` after its first character, because the
/// differential suites are named after their test file (`upstream-jq.test`, so the entry of
/// its case at line 1942 is `upstream-jq.test/1942.toml`). A leading `.` is a dotfile, which
/// `load` skips. The arity rule reads only the probe's file name, so a dotted suite is no
/// ambiguity.
fn is_suite_name(s: &str) -> bool {
    !s.starts_with('.') && is_name(&s.replace('.', "_"))
}

/// The id of the entry in `<suite>/<file_name>`: `features` and `strftime.1.toml` are
/// `features:strftime/1`. A name that no id maps to is an error, so a stray or misspelt file
/// cannot be silently ignored.
pub fn id_of(suite: &str, file_name: &str) -> Result<String> {
    let stem = file_name
        .strip_suffix(".toml")
        .with_context(|| format!("{suite}/{file_name}: not a `.toml` file"))?;
    // `name.N`: the arity's `/` is written as `.`.
    let probe = match stem.rsplit_once('.') {
        Some((name, arity)) if !arity.is_empty() && arity.bytes().all(|b| b.is_ascii_digit()) => {
            format!("{name}/{arity}")
        }
        _ => stem.to_string(),
    };
    let name = probe.split_once('/').map_or(probe.as_str(), |(n, _)| n);
    if !is_suite_name(suite) || !is_name(name) {
        anyhow::bail!(
            "{suite}/{file_name}: no id maps to this path (a suite and a probe use only \
             letters, digits, `_` and `-`, a suite also a `.` after its first character; \
             an arity is written `.N`)"
        );
    }
    Ok(format!("{suite}:{probe}"))
}

/// The suite whose rows have an outcome class (`robust.rs`), and so whose entries may state one.
const CLASSED_SUITE: &str = "robust";

/// One entry from the text of `<suite>/<file_name>`.
pub fn parse_entry(suite: &str, file_name: &str, text: &str) -> Result<Entry> {
    let id = id_of(suite, file_name)?;
    let body: Body =
        toml::from_str(text).with_context(|| format!("invalid {suite}/{file_name}"))?;
    if !CATEGORIES.contains(&body.category.as_str()) {
        anyhow::bail!("divergence `{id}` has unknown category `{}`", body.category);
    }
    let classes = |field: &str, value: Option<&toml::Value>| -> Result<Option<Classes>> {
        let Some(value) = value else { return Ok(None) };
        // Only the robustness dimension classes an outcome: elsewhere nothing would read the
        // field, and an expectation nothing checks is worse than none.
        if suite != CLASSED_SUITE {
            anyhow::bail!(
                "divergence `{id}` has `{field}`, which only a `{CLASSED_SUITE}` entry can state"
            );
        }
        parse_classes(&id, field, body.platform.as_deref(), value).map(Some)
    };
    Ok(Entry {
        subject_class: classes("subject_class", body.subject_class.as_ref())?,
        reference_class: classes("reference_class", body.reference_class.as_ref())?,
        id,
        category: body.category,
        reason: body.reason,
        issue: body.issue,
        platform: body.platform,
        volatile: body.volatile,
    })
}

/// The entries under `dir` (`<dir>/<suite>/<probe>.toml`), sorted by id. `dir/README.md` is the
/// only other file allowed, and a name starting with `.` (`.DS_Store`) is skipped. Fails on a stray file or directory, on a name no id maps to, and
/// when the single-file ledger (`<dir>.toml`) exists again, so a branch rebased across the split
/// cannot bring it back.
pub fn load(dir: &Path) -> Result<Vec<Entry>> {
    let old = dir.with_extension("toml");
    if old.exists() {
        anyhow::bail!(
            "{} exists: the ledger is one file per entry under {} (#5769); move its entries there",
            old.display(),
            dir.display()
        );
    }
    let mut entries = Vec::new();
    for suite_dir in sorted_children(dir)? {
        let suite = file_name(&suite_dir)?;
        if suite.starts_with('.') {
            continue;
        }
        if suite_dir.is_file() {
            if suite == "README.md" {
                continue;
            }
            anyhow::bail!("{}: not a suite directory", suite_dir.display());
        }
        for file in sorted_children(&suite_dir)? {
            let name = file_name(&file)?;
            if name.starts_with('.') {
                continue;
            }
            if !file.is_file() {
                anyhow::bail!("{}: a directory inside a suite", file.display());
            }
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?;
            // The id is the path and a path is unique, so no id can be listed twice.
            entries.push(parse_entry(&suite, &name, &text)?);
        }
    }
    entries.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(entries)
}

fn sorted_children(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v = std::fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()
        .with_context(|| format!("reading {}", dir.display()))?;
    v.sort();
    Ok(v)
}

fn file_name(path: &Path) -> Result<String> {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(String::from)
        .with_context(|| format!("{}: not a UTF-8 file name", path.display()))
}

/// An entry observed on another OS is neither expected nor called stale here.
fn applies_here(e: &Entry) -> bool {
    e.platform
        .as_deref()
        .is_none_or(|p| p == std::env::consts::OS)
}

fn suite_of(id: &str) -> &str {
    id.split_once(':').map_or(id, |(suite, _)| suite)
}

/// `--ledger-only` (#5585): the probe ids of `suite` that the ledger lists for this host,
/// without the `suite:` prefix. The harness runs only these probes.
pub fn ids_in(entries: &[Entry], suite: &str) -> BTreeSet<String> {
    entries
        .iter()
        .filter(|e| applies_here(e))
        .filter_map(|e| e.id.strip_prefix(suite)?.strip_prefix(':'))
        .map(String::from)
        .collect()
}

/// The entries a run of `run_suites` cannot check on this host, each with the reason: a
/// `--ledger-only` run says so rather than reading them as clean.
pub fn unchecked<'a, S: AsRef<str>>(
    entries: &'a [Entry],
    run_suites: &[S],
) -> Vec<(&'a str, &'static str)> {
    entries
        .iter()
        .filter_map(|e| {
            if !applies_here(e) {
                Some((e.id.as_str(), "listed for another OS"))
            } else if !run_suites.iter().any(|s| s.as_ref() == suite_of(&e.id)) {
                Some((e.id.as_str(), "its suite was not run"))
            } else {
                None
            }
        })
        .collect()
}

/// Compare the listed ids with the observed ones, restricted to `suites`
/// (a partial run must not call another suite's entries stale).
pub fn check<S: AsRef<str>>(
    entries: &[Entry],
    observed: &BTreeSet<String>,
    suites: &[S],
) -> Outcome {
    let in_run = |id: &str| {
        suites
            .iter()
            .any(|s| id.starts_with(&format!("{}:", s.as_ref())))
    };
    let listed: BTreeSet<&str> = entries
        .iter()
        .filter(|e| applies_here(e))
        .map(|e| e.id.as_str())
        .filter(|id| in_run(id))
        .collect();
    let volatile: BTreeSet<&str> = entries
        .iter()
        .filter(|e| e.volatile)
        .map(|e| e.id.as_str())
        .collect();
    Outcome {
        unlisted: observed
            .iter()
            .filter(|id| !listed.contains(id.as_str()))
            .cloned()
            .collect(),
        stale: listed
            .iter()
            .filter(|id| !observed.contains(**id) && !volatile.contains(**id))
            .map(|s| (*s).to_string())
            .collect(),
        class: vec![],
    }
}

/// The observed rows whose class an entry does not accept (#7891).
///
/// `rows` are the rows the run observed as diverging, each as its ledger id with the
/// reference's and the subject's class. Only those are judged: a listed row that no longer
/// diverges is stale (or volatile and absent), and an unlisted one is already reported. An
/// entry without the field, one for another OS, and a per-OS table that does not name this OS
/// each leave the class unchecked.
pub fn check_classes(entries: &[Entry], rows: &[(String, Class, Class)]) -> Vec<ClassMismatch> {
    check_classes_on(entries, rows, std::env::consts::OS)
}

fn check_classes_on(
    entries: &[Entry],
    rows: &[(String, Class, Class)],
    os: &str,
) -> Vec<ClassMismatch> {
    let mut out = vec![];
    for (id, reference, subject) in rows {
        let Some(e) = entries
            .iter()
            .find(|e| e.id == *id && e.platform.as_deref().is_none_or(|p| p == os))
        else {
            continue;
        };
        for (tool, spec, observed) in [
            ("reference", &e.reference_class, *reference),
            ("subject", &e.subject_class, *subject),
        ] {
            match spec.as_ref().and_then(|s| s.on(os)) {
                Some(accepted) if !accepted.contains(&observed) => out.push(ClassMismatch {
                    id: id.clone(),
                    tool,
                    expected: accepted.to_vec(),
                    observed,
                }),
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
