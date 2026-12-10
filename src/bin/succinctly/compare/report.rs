//! `report.md`, generated from the results (#5409). Never hand-edited.

use super::cli;
use super::features::{FeatureSummary, Status};
use super::fuzz;
use super::harness::{Row, Verdict};
use super::ledger;
use super::operational;
use super::perf::{self, Gate, PerfRow, ToolResult};
use super::robust;
use super::sweep;
use super::Results;
use std::fmt::Write;

fn geomean(xs: &[f64]) -> Option<f64> {
    (!xs.is_empty()).then(|| (xs.iter().map(|x| x.ln()).sum::<f64>() / xs.len() as f64).exp())
}

// `r`/`e`/`s`/`x` are the results, env, output and row throughout a flat formatter.
#[allow(clippy::many_single_char_names)]
pub fn render(results: &Results) -> String {
    let r = results;
    let e = &r.env;
    let mut s = String::new();
    let _ = writeln!(
        s,
        "# jq vs succinctly jq\n\n{} · {} · {} cores · `{}`{}\n",
        e.system.cpu,
        e.system.os_version,
        e.system.cpu_cores,
        e.git.commit_short,
        if e.git.dirty { " (dirty)" } else { "" },
    );
    if r.command.contains("--control") {
        let _ = writeln!(s, "> **CONTROL RUN:** the subject is jq itself, so every ratio shows the harness's noise floor, not a comparison.\n");
    }
    // Always said, since the harness's own build is not the release archive's either (#7385).
    let _ = writeln!(
        s,
        "> Measured binary: {}.\n",
        super::docs::subject_note(
            e.subject_is_harness,
            &e.succinctly_features.join(","),
            super::docs::SUBJECT_GUIDE_PATH
        )
    );
    if !e.invalid_reasons.is_empty() {
        let _ = writeln!(s, "> **INVALID RUN — do not quote the timings:**");
        for why in &e.invalid_reasons {
            let _ = writeln!(s, "> - {why}");
        }
        s.push('\n');
    }

    let total = r.smoke.len();
    let matched = r
        .smoke
        .iter()
        .filter(|x| x.verdict == Verdict::Match)
        .count();
    let speedups: Vec<f64> = r.smoke.iter().filter_map(|x| x.speedup).collect();
    let _ = writeln!(s, "## Summary\n");
    let _ = writeln!(s, "| Metric                      | Value |");
    let _ = writeln!(s, "|-----------------------------|-------|");
    let _ = writeln!(s, "| Reference                   | {} |", e.jq_version);
    if total > 0 {
        let _ = writeln!(s, "| Smoke differential pass     | {matched}/{total} |");
        match geomean(&speedups) {
            Some(g) => {
                let lo = speedups.iter().copied().fold(f64::MAX, f64::min);
                let hi = speedups.iter().copied().fold(f64::MIN, f64::max);
                let _ = writeln!(
                    s,
                    "| Smoke geomean speedup       | {g:.2}x ({lo:.2}x–{hi:.2}x) |"
                );
            }
            None => {
                let _ = writeln!(s, "| Smoke geomean speedup       | n/a |");
            }
        }
        if let Some(f) = &r.features {
            let _ = writeln!(
                s,
                "| Builtins defined by succinctly | {:.1}% of {} probed ({} listed, {} not probed) |",
                f.implemented_pct, f.probed, f.total, f.not_probed
            );
            let _ = writeln!(
                s,
                "| Builtins agreeing with the reference | {:.1}% ({}/{}) |",
                f.matching_pct, f.matching, f.probed
            );
        }
    }
    if !r.syntax.is_empty() {
        let ok = r
            .syntax
            .iter()
            .filter(|x| x.verdict == cli::Verdict::Match)
            .count();
        let _ = writeln!(
            s,
            "| Syntax-form probes agreeing | {ok}/{} |",
            r.syntax.len()
        );
    }
    if !r.cli.is_empty() {
        let ok = r
            .cli
            .iter()
            .filter(|x| x.verdict == cli::Verdict::Match)
            .count();
        let _ = writeln!(s, "| CLI probes agreeing | {ok}/{} |", r.cli.len());
    }
    if !r.differential.is_empty() {
        let (all, ok) = r
            .differential
            .iter()
            .fold((0, 0), |(a, o), x| (a + x.total, o + x.matching));
        let _ = writeln!(s, "| Upstream jq test cases agreeing | {ok}/{all} |");
    }
    if let Some(i) = &r.input {
        let _ = writeln!(
            s,
            "| JSONTestSuite `y_` accepted / `n_` rejected (`--validate`) | {}/{} · {}/{} |",
            i.y.validate,
            i.y.total,
            i.n.total - i.n.validate,
            i.n.total
        );
    }
    if !r.robust.is_empty() {
        let ok = r.robust.iter().filter(|x| x.matches).count();
        let n = |c: robust::Class, f: fn(&robust::Row) -> robust::Class| {
            r.robust.iter().filter(|x| f(x) == c).count()
        };
        let _ = writeln!(
            s,
            "| Robustness probes agreeing | {ok}/{} |",
            r.robust.len()
        );
        let _ = writeln!(
            s,
            "| Robustness: crashes / timeouts, succinctly | {} / {} |",
            n(robust::Class::Crash, |x| x.subject),
            n(robust::Class::Timeout, |x| x.subject)
        );
        let _ = writeln!(
            s,
            "| Robustness: crashes / timeouts, jq | {} / {} |",
            n(robust::Class::Crash, |x| x.reference),
            n(robust::Class::Timeout, |x| x.reference)
        );
    }
    let timed: Vec<&PerfRow> = r
        .perf
        .iter()
        .filter(|x| x.speedup_primary.is_some())
        .collect();
    if !timed.is_empty() {
        let sp: Vec<f64> = timed.iter().filter_map(|x| x.speedup_primary).collect();
        let (lo, hi) = range(&sp);
        let _ = writeln!(
            s,
            "| Geomean speedup vs {} | {:.2}x ({lo:.2}x–{hi:.2}x, n={}) |",
            e.jq_version,
            geomean(&sp).unwrap_or(f64::NAN),
            sp.len()
        );
        let sec: Vec<f64> = timed.iter().filter_map(|x| x.speedup_secondary).collect();
        if let Some(g) = geomean(&sec) {
            let (lo, hi) = range(&sec);
            let _ = writeln!(s, "| Geomean speedup vs the secondary reference | {g:.2}x ({lo:.2}x–{hi:.2}x, n={}) |", sec.len());
        }
        let rss: Vec<f64> = timed.iter().filter_map(|x| x.rss_ratio_primary).collect();
        if let Some(g) = geomean(&rss) {
            let (lo, hi) = range(&rss);
            let _ = writeln!(
                s,
                "| Geomean peak RSS vs {} | {g:.2}x ({lo:.2}x–{hi:.2}x) |",
                e.jq_version
            );
        }
        let private: Vec<f64> = timed
            .iter()
            .filter_map(|x| x.private_ratio_primary)
            .collect();
        if let Some(g) = geomean(&private) {
            let (lo, hi) = range(&private);
            let _ = writeln!(
                s,
                "| Geomean private memory vs {} | {g:.2}x ({lo:.2}x–{hi:.2}x) |",
                e.jq_version
            );
        }
        let ir: Vec<f64> = timed.iter().filter_map(|x| x.ir_ratio_primary).collect();
        if let Some(g) = geomean(&ir) {
            let (lo, hi) = range(&ir);
            let _ = writeln!(
                s,
                "| Geomean instructions vs {} (cachegrind, n={}) | {g:.2}x ({lo:.2}x–{hi:.2}x) |",
                e.jq_version,
                ir.len()
            );
        }
        let _ = writeln!(
            s,
            "| Timing rows jq wins / noisy (CV > 5%) | {} / {} |",
            sp.iter().filter(|x| **x < 1.0).count(),
            timed.iter().filter(|x| x.noisy).count()
        );
    }
    if r.features.is_some() || !r.cli.is_empty() || !r.differential.is_empty() || r.input.is_some()
    {
        let _ = writeln!(
            s,
            "| Known divergences (ledger) | {} |",
            r.known_divergences.len()
        );
        // The class count is printed only when there is one, so a clean report reads as before.
        let class = match r.ledger.class.len() {
            0 => String::new(),
            n => format!(", {n} with another outcome class"),
        };
        let _ = writeln!(
            s,
            "| Ledger drift | {} unlisted, {} stale{class} |",
            r.ledger.unlisted.len(),
            r.ledger.stale.len()
        );
    }
    s.push('\n');

    let _ = writeln!(s, "## Dimensions\n");
    let _ = writeln!(s, "| Dimension | Status |");
    let _ = writeln!(s, "|-----------|--------|");
    for d in &r.dimensions {
        let _ = writeln!(s, "| {} | {} |", d.name, d.status);
    }

    if total > 0 {
        // Deterministic section: no timings.
        let _ = writeln!(s, "\n## Smoke: correctness\n");
        let _ = writeln!(s, "| Query | Verdict | jq exit | succinctly exit |");
        let _ = writeln!(s, "|-------|---------|---------|-----------------|");
        for x in &r.smoke {
            let ex = |c: Option<i32>| c.map_or_else(|| "signal".into(), |c| c.to_string());
            let v = if x.verdict == Verdict::Match {
                "match"
            } else {
                "**DIFFERS**"
            };
            let _ = writeln!(
                s,
                "| {} | {v} | {} | {} |",
                x.id,
                ex(x.reference_exit),
                ex(x.subject_exit)
            );
        }

        let _ = writeln!(
            s,
            "\n## Smoke: timing (process spawn, ms; matching outputs only)\n"
        );
        let _ = writeln!(
            s,
            "| Query | jq median (MAD) | succinctly median (MAD) | speedup |"
        );
        let _ = writeln!(
            s,
            "|-------|-----------------|-------------------------|---------|"
        );
        let timed: Vec<&Row> = r.smoke.iter().filter(|x| x.speedup.is_some()).collect();
        for x in timed {
            let (a, b) = (x.reference.as_ref().unwrap(), x.subject.as_ref().unwrap());
            let _ = writeln!(
                s,
                "| {} | {:.2} ({:.2}) | {:.2} ({:.2}) | {:.2}x |",
                x.id,
                a.median_ms,
                a.mad_ms,
                b.median_ms,
                b.mad_ms,
                x.speedup.unwrap()
            );
        }
        let _ = writeln!(
            s,
            "\nn = {} interleaved repetitions per row. Startup dominates at this input size; \
             these rows measure process spawn, not throughput.",
            r.reps
        );
    }

    features_sections(&mut s, r);
    syntax_section(&mut s, &r.syntax, &r.known_divergences);
    cli_sections(&mut s, r);
    differential_section(&mut s, r);
    differential_secondary_section(&mut s, r);
    input_section(&mut s, r);
    fuzz_section(&mut s, r.fuzz.as_ref(), &r.known_divergences);
    sweep_section(&mut s, &r.sweeps, &r.known_divergences);
    robust_section(&mut s, r);
    operational_section(&mut s, r);
    perf_sections(&mut s, r);

    s.push_str(&super::docs::reproduce_section(
        e.subject_is_harness,
        &e.succinctly_features.join(","),
        &r.command,
    ));
    let _ = writeln!(
        s,
        "\nmanifest sha256 `{}` · succinctly sha256 `{}` · jq sha256 `{}`",
        r.manifest_sha256, e.succinctly_sha256, e.jq_sha256
    );
    s
}

fn note_for(r: &Results, id: &str) -> String {
    ledger_note(&r.known_divergences, id)
}

fn ledger_note(known: &[ledger::Entry], id: &str) -> String {
    known.iter().find(|e| e.id == id).map_or_else(
        || "**unlisted**".into(),
        |e| format!("{}: {}", e.category, e.reason),
    )
}

fn feature_table(s: &mut String, r: &Results, suite: &str, f: &FeatureSummary) {
    let _ = writeln!(
        s,
        "{} builtins: {} match, {} differ, {} not implemented, {} not probed.\n",
        f.reference, f.matching, f.differs, f.not_implemented, f.not_probed
    );
    let _ = writeln!(s, "| Builtin | Status | Ledger |");
    let _ = writeln!(s, "|---------|--------|--------|");
    for x in f
        .rows
        .iter()
        .filter(|x| !matches!(x.status, Status::Match | Status::NotProbed))
    {
        let st = if x.status == Status::Differs {
            "differs"
        } else {
            "not implemented"
        };
        let _ = writeln!(
            s,
            "| `{}` | {st} | {} |",
            x.id,
            note_for(r, &format!("{suite}:{}", x.id))
        );
    }
    let skipped: Vec<String> = f
        .rows
        .iter()
        .filter(|x| x.status == Status::NotProbed)
        .map(|x| format!("`{}` ({})", x.id, x.note.as_deref().unwrap_or("")))
        .collect();
    if !skipped.is_empty() {
        let _ = writeln!(s, "\nNot probed: {}.", skipped.join(", "));
    }
}

fn features_sections(s: &mut String, r: &Results) {
    let Some(f) = &r.features else { return };
    let _ = writeln!(s, "\n## A. Builtin coverage\n");
    let _ = writeln!(
        s,
        "Inventory: `builtins` of the reference. Each `name/arity` runs on eight inputs under \
         `try ... catch \"E\"`; error wording is the error-probe suite's job.\n"
    );
    feature_table(s, r, "features", f);
    let _ = writeln!(s, "\n### Added after the primary reference\n");
    match (&r.since_secondary, &r.secondary_note) {
        (Some(x), _) => feature_table(s, r, "since-secondary", x),
        (None, Some(why)) => {
            let _ = writeln!(s, "Not run: {why}.");
        }
        (None, None) => {}
    }
}

/// A, the language's forms: the same stdout-and-exit comparison as G, grouped by area.
fn syntax_section(s: &mut String, rows: &[cli::CliRow], known: &[ledger::Entry]) {
    if rows.is_empty() {
        return;
    }
    let _ = writeln!(s, "\n### A. Syntax forms\n");
    let _ = writeln!(
        s,
        "Operators, paths and slices, construction, control flow, destructuring (`?//` included), functions, \
         string and format forms, assignment and modules, each run on a fixed document. Stdout and exit \
         status must be identical; error wording is not compared.\n"
    );
    let _ = writeln!(s, "| Area | Probes | Agree |");
    let _ = writeln!(s, "|------|--------|-------|");
    let mut areas: Vec<&str> = rows.iter().map(|x| x.area.as_str()).collect();
    areas.sort_unstable();
    areas.dedup();
    for a in areas {
        let all = rows.iter().filter(|x| x.area == a).count();
        let ok = rows
            .iter()
            .filter(|x| x.area == a && x.verdict == cli::Verdict::Match)
            .count();
        let _ = writeln!(s, "| {a} | {all} | {ok} |");
    }
    let mut differing = rows
        .iter()
        .filter(|x| x.verdict == cli::Verdict::Differs)
        .peekable();
    if differing.peek().is_none() {
        return;
    }
    let _ = writeln!(s, "\n| Probe | jq exit | succinctly exit | Ledger |");
    let _ = writeln!(s, "|-------|---------|-----------------|--------|");
    let ex = |c: Option<i32>| c.map_or_else(|| "signal".into(), |c| c.to_string());
    for x in differing {
        let _ = writeln!(
            s,
            "| `{}` | {} | {} | {} |",
            x.id,
            ex(x.reference_exit),
            ex(x.subject_exit),
            ledger_note(known, &format!("syntax:{}", x.id))
        );
    }
}

fn cli_sections(s: &mut String, r: &Results) {
    if r.cli.is_empty() {
        return;
    }
    let _ = writeln!(s, "\n## G. CLI & I/O compatibility\n");
    let _ = writeln!(
        s,
        "Stdout and exit status must be identical; stderr wording is not compared.\n"
    );
    let _ = writeln!(s, "| Area | Probes | Agree |");
    let _ = writeln!(s, "|------|--------|-------|");
    let mut areas: Vec<&str> = r.cli.iter().map(|x| x.area.as_str()).collect();
    areas.sort_unstable();
    areas.dedup();
    for a in areas {
        let all = r.cli.iter().filter(|x| x.area == a).count();
        let ok = r
            .cli
            .iter()
            .filter(|x| x.area == a && x.verdict == cli::Verdict::Match)
            .count();
        let _ = writeln!(s, "| {a} | {all} | {ok} |");
    }
    let _ = writeln!(s, "\n| Probe | jq exit | succinctly exit | Ledger |");
    let _ = writeln!(s, "|-------|---------|-----------------|--------|");
    let ex = |c: Option<i32>| c.map_or_else(|| "signal".into(), |c| c.to_string());
    for x in r.cli.iter().filter(|x| x.verdict == cli::Verdict::Differs) {
        let _ = writeln!(
            s,
            "| `{}` | {} | {} | {} |",
            x.id,
            ex(x.reference_exit),
            ex(x.subject_exit),
            note_for(r, &format!("cli:{}", x.id))
        );
    }
    let _ = writeln!(
        s,
        "\n### Succinctly-only surface (not counted as coverage)\n"
    );
    let _ = writeln!(s, "| Probe | Reference | Succinctly |");
    let _ = writeln!(s, "|-------|-----------|------------|");
    for x in &r.extensions {
        let who = if x.verdict == cli::Verdict::Extension {
            "rejects, as intended"
        } else {
            "**unexpected**"
        };
        let _ = writeln!(
            s,
            "| `{}` | exit {} ({who}) | exit {} |",
            x.id,
            ex(x.reference_exit),
            ex(x.subject_exit)
        );
    }
}

fn differential_section(s: &mut String, r: &Results) {
    if r.differential.is_empty() {
        return;
    }
    let _ = writeln!(s, "\n## B. Differential: upstream jq test files\n");
    let _ = writeln!(
        s,
        "Each case runs through both tools; stdout and exit status must be identical, and so \
         must a `%%FAIL` case's error messages and their lines (not the source echo, and not \
         bison's syntax-error wording). The files' own expected outputs are not consulted.\n"
    );
    let _ = writeln!(s, "| File | Cases | Agree |");
    let _ = writeln!(s, "|------|-------|-------|");
    for x in &r.differential {
        let _ = writeln!(s, "| {} | {} | {} |", x.suite, x.total, x.matching);
    }
    let _ = writeln!(s, "\n| Case | Program | Ledger |");
    let _ = writeln!(s, "|------|---------|--------|");
    for x in r
        .differential
        .iter()
        .flat_map(super::suites::SuiteSummary::differing)
    {
        let _ = writeln!(
            s,
            "| `{}` | `{}` | {} |",
            x.id,
            x.program,
            note_for(r, &x.id)
        );
    }
}

/// The secondary reference's own test files (#5622). Where `succinctly jq` follows jq 1.7.1, a
/// disagreement here is expected rather than a bug, so nothing in this table is a ledger entry
/// and none of it is counted above.
fn differential_secondary_section(s: &mut String, r: &Results) {
    if !r.secondary_suites_skipped.is_empty() {
        let _ = writeln!(s, "\n### B2. jq 1.8.2's own test files: not run\n");
        for why in &r.secondary_suites_skipped {
            let _ = writeln!(s, "- {why}");
        }
    }
    if r.differential_secondary.is_empty() {
        return;
    }
    let _ = writeln!(s, "\n### B2. jq 1.8.2's own test files (informational)\n");
    let _ = writeln!(
        s,
        "The same comparison against the secondary reference. `succinctly jq` follows jq 1.7.1, so a \
         disagreement here is a place where 1.8 changed, not necessarily a bug; these rows are not \
         in the ledger and not in the counts above.\n"
    );
    let _ = writeln!(s, "| File | Cases | Agree |");
    let _ = writeln!(s, "|------|-------|-------|");
    for x in &r.differential_secondary {
        let _ = writeln!(s, "| {} | {} | {} |", x.suite, x.total, x.matching);
    }
    let _ = writeln!(s, "\n| Case | Program |");
    let _ = writeln!(s, "|------|---------|");
    for x in r
        .differential_secondary
        .iter()
        .flat_map(super::suites::SuiteSummary::differing)
    {
        let _ = writeln!(s, "| `{}` | `{}` |", x.id, x.program);
    }
}

fn input_section(s: &mut String, r: &Results) {
    let Some(i) = &r.input else { return };
    let _ = writeln!(s, "\n## C. Input conformance: JSONTestSuite\n");
    let _ = writeln!(
        s,
        "Accepting is exit 0. `y_` must be accepted, `n_` rejected, `i_` is implementation-defined. \
         `succinctly` as shipped semi-indexes and validates little; `--validate` is strict RFC 8259.\n"
    );
    let _ = writeln!(
        s,
        "| Class | Cases | jq accepts | succinctly accepts | succinctly --validate accepts |"
    );
    let _ = writeln!(
        s,
        "|-------|-------|------------|--------------------|-------------------------------|"
    );
    for (name, t) in [("y_", &i.y), ("n_", &i.n), ("i_", &i.i)] {
        let _ = writeln!(
            s,
            "| {name} | {} | {} | {} | {} |",
            t.total, t.reference, t.default, t.validate
        );
    }
    let _ = writeln!(
        s,
        "\nThe ledger lists a case only when `--validate` breaks its `y_`/`n_` expectation or the \
         two tools print different values for an input both accept; jq itself accepts {} `n_` cases.",
        i.n.reference
    );
}

fn range(xs: &[f64]) -> (f64, f64) {
    (
        xs.iter().copied().fold(f64::MAX, f64::min),
        xs.iter().copied().fold(f64::MIN, f64::max),
    )
}

fn med(x: &PerfRow, i: usize) -> Option<String> {
    let t = x.tools.get(i)?;
    let (s, cv) = (t.stats.as_ref()?, t.cv_pct?);
    Some(format!("{:.1} ({cv:.0}%)", s.median_ms))
}

fn ratio(v: Option<f64>) -> String {
    v.map_or_else(|| "n/a".into(), |v| format!("{v:.2}x"))
}

/// A row's ratio, with † when it is of the minimum rather than the median.
fn row_ratio(x: &PerfRow, v: Option<f64>) -> String {
    let r = ratio(v);
    if x.ratio_from_min && v.is_some() {
        format!("{r}†")
    } else {
        r
    }
}

fn perf_sections(s: &mut String, r: &Results) {
    // A run of only stdin rows (`--query _stdin`) has an empty `perf`, and still reports.
    if r.perf.is_empty() && r.perf_stdin.is_empty() && r.perf_huge.is_empty() {
        return;
    }
    let _ = writeln!(
        s,
        "\n## D. Performance (process spawn, ms; matching outputs only)\n"
    );
    let _ = writeln!(
        s,
        "Median of interleaved repetitions ({} requested, fewer at 100 MB; a row over {} ms is topped up \
         to {} where the time allows), CV in parentheses; the tool order rotates each repetition. A \
         speedup is reference ÷ succinctly, so below 1.00x jq is faster, and is a ratio of medians \
         except where marked †: a row that long is moved by run-to-run noise, so its ratio is of \
         each tool's fastest of the {} runs, which the noise moves least (the times beside it stay \
         medians). A row marked `CV>5%` is noise-dominated, and its ratio is not a finding on its \
         own. `1.8.2 ÷ 1.7.1` is the secondary reference's own change in speed, always of medians.{}\n",
        r.reps,
        perf::SLOW_ROW_MS,
        perf::SLOW_ROW_REPS,
        perf::SLOW_ROW_REPS,
        r.perf_note.as_deref().map_or(String::new(), |n| format!(" ({n}.)"))
    );
    let wrong: Vec<&PerfRow> = r
        .perf
        .iter()
        .chain(&r.perf_stdin)
        .chain(&r.perf_huge)
        .filter(|x| x.gate == Gate::Differs || x.subject_unfinished_alone())
        .collect();
    if !wrong.is_empty() {
        let _ = writeln!(
            s,
            "**Correctness rows (output differs from the primary reference, or succinctly was killed or timed out where the reference finished; untimed):**\n"
        );
        for x in &wrong {
            let _ = writeln!(
                s,
                "- `{}` on `{}`: {}",
                x.query,
                x.input,
                note_for(r, &format!("perf:{}@{}", x.query, x.input))
            );
        }
        s.push('\n');
    }
    let timed: Vec<&PerfRow> = r
        .perf
        .iter()
        .filter(|x| x.speedup_primary.is_some())
        .collect();
    let losses: Vec<&&PerfRow> = timed
        .iter()
        .filter(|x| x.speedup_primary < Some(1.0))
        .collect();
    let _ = writeln!(s, "### Where jq is faster\n");
    if losses.is_empty() {
        let _ = writeln!(s, "None in this run.\n");
    } else {
        let _ = writeln!(
            s,
            "| Query | Input | jq 1.7.1 | succinctly | speedup | CV>5% |"
        );
        let _ = writeln!(
            s,
            "|-------|-------|----------|------------|---------|-------|"
        );
        for x in losses {
            let _ = writeln!(
                s,
                "| {} | {} | {} | {} | {} | {} |",
                x.query,
                x.input,
                med(x, 1).unwrap_or_default(),
                med(x, 0).unwrap_or_default(),
                row_ratio(x, x.speedup_primary),
                if x.noisy { "yes" } else { "" }
            );
        }
        s.push('\n');
    }
    let _ = writeln!(s, "### All timed rows\n");
    let _ = writeln!(s, "| Query | Input | jq 1.7.1 | succinctly | vs 1.7.1 | jq 1.8.2 | vs 1.8.2 | 1.8.2 ÷ 1.7.1 | CV>5% |");
    let _ = writeln!(s, "|-------|-------|----------|------------|----------|----------|----------|---------------|-------|");
    for x in &timed {
        let _ = writeln!(
            s,
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            x.query,
            x.input,
            med(x, 1).unwrap_or_default(),
            med(x, 0).unwrap_or_default(),
            row_ratio(x, x.speedup_primary),
            med(x, 2).unwrap_or_else(|| "n/a".into()),
            row_ratio(x, x.speedup_secondary),
            ratio(x.secondary_over_primary),
            if x.noisy { "yes" } else { "" }
        );
    }
    memory_section(s, &timed);
    // The stdin rows' instruction counts (`--cachegrind`) are listed beside the file rows'.
    let counted: Vec<&PerfRow> = timed
        .iter()
        .copied()
        .chain(r.perf_stdin.iter().filter(|x| x.speedup_primary.is_some()))
        .collect();
    instruction_section(s, &counted);
    stdin_section(s, &r.perf, &r.perf_stdin);
    huge_section(s, &r.perf, &r.perf_huge);
}

/// `kb` KiB as MiB, for a table cell.
fn mib(kb: Option<u64>) -> String {
    kb.map_or_else(|| "n/a".into(), |v| format!("{:.1}", v as f64 / 1024.0))
}

/// How a tool's gate run ended, as a table cell (#6915).
fn ended(end: Option<&perf::RunEnd>) -> String {
    let Some(e) = end else {
        return "n/a".into();
    };
    if e.timed_out {
        "deadline".into()
    } else if let Some(sig) = e.signal {
        match sig {
            9 => "killed (SIGKILL)".into(),
            _ => format!("killed (signal {sig})"),
        }
    } else {
        e.exit.map_or_else(|| "n/a".into(), |c| format!("exit {c}"))
    }
}

/// The 1 GB tier (`--huge`, #6915): per row, how each tool ended, its time, and its peak memory as
/// a multiple of the input, with the same query's 100 MB figures beside it so the growth with size
/// is visible. A tool that was killed or ran past the deadline has no time, and its peak memory is
/// what it reached.
fn huge_section(s: &mut String, file_rows: &[PerfRow], rows: &[PerfRow]) {
    if rows.is_empty() {
        return;
    }
    let _ = writeln!(s, "\n## D/E. 1 GB tier (`--huge`)\n");
    let _ = writeln!(
        s,
        "Above 100 MB both tools fit in RAM on the machines this is run on, so a memory difference \
         that is a ratio at 100 MB can be pass/fail here. These rows are the streaming and early-exit \
         queries (and `identity`), run on generated inputs of about 1 GB with a fixed seed, and are kept \
         out of every figure above. Each tool is timed {} times, interleaved (its first, gating \
         run is the warm-up), and its memory is the median of three untimed runs, as above. A tool that is killed by a signal or runs past the \
         {} s deadline has no time: its exit status or signal and the peak memory it reached are \
         the result, from one untimed run (none for a tool past the deadline). `RSS ÷ input` is peak RSS over the input file's size; private memory is read as \
         in the table above. The 100 MB columns are the same query on the 100 MB input of the same \
         shape, from this run when it has one.\n",
        perf::HUGE_REPS,
        super::exec::PERF_DEADLINE.as_secs()
    );
    let _ = writeln!(
        s,
        "| Query | Input | Outcome | speedup vs 1.7.1 | at 100 MB | RSS ratio | at 100 MB | private ratio | at 100 MB |"
    );
    let _ = writeln!(
        s,
        "|-------|-------|---------|------------------|-----------|-----------|-----------|---------------|-----------|"
    );
    for x in rows {
        let twin = x
            .input
            .strip_suffix(&format!("-{}", perf::HUGE_TIER))
            .and_then(|shape| {
                let id = format!("{shape}-100mb");
                file_rows
                    .iter()
                    .find(|f| f.query == x.query && f.input == id)
            });
        let outcome = match (x.gate, x.gate_secondary) {
            (Gate::Match, Some(Gate::Incomplete)) => "match (jq 1.8.2 incomplete)",
            (Gate::Match, _) => "match",
            (Gate::Differs, _) => "output differs",
            (Gate::Incomplete, _) => "incomplete",
        };
        let _ = writeln!(
            s,
            "| {} | {} | {outcome} | {} | {} | {} | {} | {} | {} |",
            x.query,
            x.input,
            row_ratio(x, x.speedup_primary),
            twin.map_or_else(|| "n/a".into(), |t| row_ratio(t, t.speedup_primary)),
            ratio(x.rss_ratio_primary),
            twin.map_or_else(|| "n/a".into(), |t| ratio(t.rss_ratio_primary)),
            ratio(x.private_ratio_primary),
            twin.map_or_else(|| "n/a".into(), |t| ratio(t.private_ratio_primary)),
        );
    }
    let _ = writeln!(
        s,
        "\n| Query | Input | Input MiB | Tool | Ended | median ms | min ms | RSS MiB | RSS ÷ input | private MiB | private ÷ input |"
    );
    let _ = writeln!(
        s,
        "|-------|-------|-----------|------|-------|-----------|--------|---------|-------------|-------------|-----------------|"
    );
    for x in rows {
        let input_kb = x.input_bytes.map(|b| b / 1024);
        let per_input = |v: Option<u64>| match (v, input_kb) {
            (Some(v), Some(i)) if i > 0 => format!("{:.2}x", v as f64 / i as f64),
            _ => "n/a".into(),
        };
        for t in &x.tools {
            let _ = writeln!(
                s,
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                x.query,
                x.input,
                mib(input_kb),
                t.tool,
                ended(t.end.as_ref()),
                t.stats
                    .as_ref()
                    .map_or_else(|| "n/a".into(), |st| format!("{:.0}", st.median_ms)),
                t.stats
                    .as_ref()
                    .map_or_else(|| "n/a".into(), |st| format!("{:.0}", st.min_ms)),
                mib(t.peak_rss_kb),
                per_input(t.peak_rss_kb),
                mib(t.private_kb),
                per_input(t.private_kb),
            );
        }
    }
    s.push('\n');
}

/// A stdin row is flagged when its time or memory is over this multiple of the file route's.
pub const STDIN_MATERIAL: f64 = 1.25;

/// One tool's median time, in ms, from a row.
fn median_of(x: &PerfRow, i: usize) -> Option<f64> {
    Some(x.tools.get(i)?.stats.as_ref()?.median_ms)
}

/// `stdin ÷ file`, `None` when either is missing or the file figure is zero.
fn over(stdin: Option<f64>, file: Option<f64>) -> Option<f64> {
    match (stdin, file) {
        (Some(a), Some(b)) if b > 0.0 => Some(a / b),
        _ => None,
    }
}

/// The side-by-side of the file route and the piped-stdin route (#6914): every timed `perf_stdin`
/// row beside the `perf` row it shares a program and an input with. Only rows whose outputs
/// matched the reference were timed, so a stdin row missing here is listed under the correctness
/// rows above.
fn stdin_section(s: &mut String, file_rows: &[PerfRow], stdin_rows: &[PerfRow]) {
    let pairs: Vec<(&PerfRow, &PerfRow)> = stdin_rows
        .iter()
        .filter(|x| x.speedup_primary.is_some())
        .filter_map(|x| {
            let twin = x.query.strip_suffix(perf::STDIN_SUFFIX)?;
            let file = file_rows
                .iter()
                .find(|f| f.query == twin && f.input == x.input && f.speedup_primary.is_some())?;
            Some((file, x))
        })
        .collect();
    if stdin_rows.is_empty() {
        return;
    }
    let _ = writeln!(s, "\n## D/E. Piped stdin vs file argument\n");
    let _ = writeln!(
        s,
        "Each `*_stdin` query runs the program of the query before the suffix, with its input written \
         to a pipe on stdin by the harness (read once into memory, then written from a thread, so there \
         is no network and no slow producer) instead of named as a file argument. Whether the pipe changes \
         what a tool costs is what the table measures: succinctly reads a file and stdin through \
         different code (the evaluator's generic route), and the file-route figures above say nothing \
         about it. Figures are medians of repetitions interleaved across the \
         tools within a row; the file row and its stdin row are separate rows of one run, timed one \
         after the other and not interleaved with each other, and each is gated on output identity \
         like every other row. A ratio is stdin ÷ file, so above 1.00x the pipe is slower \
         (or larger); a ratio over {STDIN_MATERIAL:.2}x is marked `>`. Memory is peak RSS and private \
         memory of separate untimed runs, as above. A gap on a large compact input is mostly the \
         pipe, not the evaluator: succinctly reads stdin to its end before it starts, so the time to \
         move the bytes through a pipe is added to its run instead of overlapped with it, and the \
         faster a query, the larger that is as a ratio (#6914 measured 100 MB into `cat` at 39 ms on \
         the 7950X, against a 36 ms stdin gap on `users_field`). A `>` on a 1 MB row whose neighbours \
         run the other way is the run's noise.\n"
    );
    if pairs.is_empty() {
        let _ = writeln!(
            s,
            "No stdin row could be set beside a timed file row in this run (its output differed, or the \
             file row it pairs with was not run).\n"
        );
        return;
    }
    let _ = writeln!(
        s,
        "| Query | Input | jq 1.7.1 file | jq 1.7.1 stdin | jq stdin ÷ file | succinctly file | succinctly stdin | succinctly stdin ÷ file | speedup, file | speedup, stdin |"
    );
    let _ = writeln!(
        s,
        "|-------|-------|---------------|----------------|-----------------|-----------------|------------------|-------------------------|---------------|----------------|"
    );
    let ms = |v: Option<f64>| v.map_or_else(|| "n/a".into(), |v| format!("{v:.1}"));
    let mark = |v: Option<f64>| {
        let flag = if v.is_some_and(|v| v > STDIN_MATERIAL) {
            "> "
        } else {
            ""
        };
        format!("{flag}{}", ratio(v))
    };
    for (f, x) in &pairs {
        let _ = writeln!(
            s,
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            f.query,
            f.input,
            ms(median_of(f, 1)),
            ms(median_of(x, 1)),
            mark(over(median_of(x, 1), median_of(f, 1))),
            ms(median_of(f, 0)),
            ms(median_of(x, 0)),
            mark(over(median_of(x, 0), median_of(f, 0))),
            ratio(f.speedup_primary),
            ratio(x.speedup_primary)
        );
    }
    let _ = writeln!(
        s,
        "\n| Query | Input | Tool | RSS file | RSS stdin | RSS stdin ÷ file | private file | private stdin | private stdin ÷ file |"
    );
    let _ = writeln!(
        s,
        "|-------|-------|------|----------|-----------|------------------|--------------|---------------|----------------------|"
    );
    let kb = |v: Option<u64>| v.map_or_else(|| "n/a".into(), |v| v.to_string());
    for (f, x) in &pairs {
        for i in [1, 0] {
            let (Some(a), Some(b)) = (f.tools.get(i), x.tools.get(i)) else {
                continue;
            };
            let r = |v: Option<u64>, w: Option<u64>| over(v.map(|v| v as f64), w.map(|w| w as f64));
            let name = &a.tool;
            let _ = writeln!(
                s,
                "| {} | {} | {name} | {} | {} | {} | {} | {} | {} |",
                f.query,
                f.input,
                kb(a.peak_rss_kb),
                kb(b.peak_rss_kb),
                mark(r(b.peak_rss_kb, a.peak_rss_kb)),
                kb(a.private_kb),
                kb(b.private_kb),
                mark(r(b.private_kb, a.private_kb)),
            );
        }
    }
    s.push('\n');
}

/// Whether the instruction count and the wall-clock put succinctly on opposite sides of jq
/// (CLAUDE.md: they can disagree in sign). Both must be more than 5% from a tie, so noise
/// around 1.0 on either is not a finding.
fn signs_disagree(ir_ratio: f64, speedup: f64) -> bool {
    let wall_ratio = 1.0 / speedup;
    (ir_ratio < 1.0) != (wall_ratio < 1.0)
        && (ir_ratio - 1.0).abs() > 0.05
        && (wall_ratio - 1.0).abs() > 0.05
}

/// Dimension D's secondary signal: instructions executed under cachegrind (`--cachegrind`).
fn instruction_section(s: &mut String, timed: &[&PerfRow]) {
    let counted: Vec<&&PerfRow> = timed
        .iter()
        .filter(|x| x.tools.iter().any(|t| t.instructions.is_some()))
        .collect();
    if counted.is_empty() {
        return;
    }
    let _ = writeln!(
        s,
        "\n## D. Instruction counts (`valgrind --tool=cachegrind`, `I refs` of one untimed run)\n"
    );
    let _ = writeln!(
        s,
        "Instructions executed by the whole process, start-up included. Unlike a time they do not move with \
         machine load, but they are not time: a vectorised loop and a branchy one retire different numbers of \
         instructions per nanosecond, so the two signals can disagree in sign. A row is marked `differs` when \
         the instruction ratio and the wall-clock put succinctly on opposite sides of jq and both are more \
         than 5% from a tie. Only the rows up to 1 MB are counted (cachegrind runs ~50x slower), and only \
         succinctly and jq 1.7.1; a tool valgrind could not run reads `n/a`. valgrind emulates a CPU \
         without AVX-512, so on a machine that has it succinctly may take a different code path \
         here than in the timed runs.\n"
    );
    let _ = writeln!(
        s,
        "| Query | Input | jq 1.7.1 | succinctly | ratio (succinctly ÷ jq) | wall-clock vs jq 1.7.1 | signs |"
    );
    let _ = writeln!(
        s,
        "|-------|-------|----------|------------|-------------------------|------------------------|-------|"
    );
    for x in counted {
        let ir = |i: usize| {
            x.tools
                .get(i)
                .and_then(|t| t.instructions)
                .map_or_else(|| "n/a".into(), |v| v.to_string())
        };
        let differs = matches!(
            (x.ir_ratio_primary, x.speedup_primary),
            (Some(a), Some(b)) if signs_disagree(a, b)
        );
        let _ = writeln!(
            s,
            "| {} | {} | {} | {} | {} | {} | {} |",
            x.query,
            x.input,
            ir(1),
            ir(0),
            ratio(x.ir_ratio_primary),
            row_ratio(x, x.speedup_primary),
            if differs { "differs" } else { "" }
        );
    }
}

/// Dimension E: peak RSS beside private memory, with the note that says why both are shown.
fn memory_section(s: &mut String, timed: &[&PerfRow]) {
    let _ = writeln!(
        s,
        "\n## E. Memory (peak RSS and private memory, KiB; separate untimed runs, median of 3)\n"
    );
    let _ = writeln!(
        s,
        "Peak RSS charges a process for the file-backed pages of its mapped executable and libraries, \
         which are shared and reclaimable, so a larger binary reads higher on every row with the same \
         heap (#5578). Private memory leaves them out: on Linux the largest `RssAnon` sampled while \
         the process ran (a lower bound, and coarser for a run of a few milliseconds, so its ratios and the \
         geomean carry the same caveat), on macOS the peak memory footprint. `n/a` where the platform \
         offers neither.\n"
    );
    let _ = writeln!(
        s,
        "| Query | Input | jq 1.7.1 RSS | succinctly RSS | RSS ratio (succinctly ÷ jq) | jq 1.7.1 private | succinctly private | private ratio |"
    );
    let _ = writeln!(
        s,
        "|-------|-------|--------------|----------------|-----------------------------|------------------|--------------------|---------------|"
    );
    for x in timed {
        let kb = |i: usize, f: fn(&ToolResult) -> Option<u64>| {
            x.tools
                .get(i)
                .and_then(f)
                .map_or_else(|| "n/a".into(), |v| v.to_string())
        };
        let rss = |t: &ToolResult| t.peak_rss_kb;
        let private = |t: &ToolResult| t.private_kb;
        let _ = writeln!(
            s,
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            x.query,
            x.input,
            kb(1, rss),
            kb(0, rss),
            ratio(x.rss_ratio_primary),
            kb(1, private),
            kb(0, private),
            ratio(x.private_ratio_primary)
        );
    }
}

/// A value in a table cell: the pipes of a jq program must not end the cell.
fn cell(text: &str) -> String {
    let text = text.replace('|', "\\|").replace('\n', " ");
    if text.is_empty() {
        "(empty)".into()
    } else if text.contains('`') {
        // A longer fence, padded, so a backtick in the text does not close the span.
        format!("`` {text} ``")
    } else {
        format!("`{text}`")
    }
}

fn outcome(o: Option<&fuzz::Outcome>) -> String {
    let Some(o) = o else {
        return "none".into();
    };
    let exit = o.exit.map_or_else(|| "signal".into(), |e| e.to_string());
    let tail = if o.error.is_empty() {
        cell(o.stdout.trim_end())
    } else {
        cell(&o.error)
    };
    format!("exit {exit} {tail}")
}

/// B, the grammar fuzzer (#5552): what each seed covered, then every minimized finding.
fn fuzz_section(s: &mut String, f: Option<&fuzz::Summary>, known: &[ledger::Entry]) {
    let Some(f) = f else {
        return;
    };
    let _ = writeln!(s, "\n## B. Grammar-based differential fuzzing\n");
    let _ = writeln!(
        s,
        "`scripts/jq-grammar-fuzz.py` generates jq programs and documents from a typed grammar under a \
         fixed seed, so a run covers the same programs every time. Exit status, stdout and the fault's \
         class (the first stderr line without position or value) must match jq 1.7.1's. A program jq does \
         not compile, or that times out, is skipped: the generator's mistake, not evidence. \
         `answered` counts the programs both tools ran to a result; those carry the signal.\n"
    );
    let _ = writeln!(
        s,
        "| Seed | Programs | Agree | Answered | Skipped | Divergence signatures |"
    );
    let _ = writeln!(
        s,
        "|------|----------|-------|----------|---------|-----------------------|"
    );
    for x in &f.runs {
        let _ = writeln!(
            s,
            "| {} | {} | {} | {} | {} | {} |",
            x.seed, x.programs, x.agree, x.answered, x.skipped, x.signatures
        );
    }
    if f.findings.is_empty() {
        let _ = writeln!(s, "\nNo divergence found.");
        return;
    }
    let _ = writeln!(
        s,
        "\n| Id | Kind | Program | Document | jq | succinctly | Ledger |"
    );
    let _ = writeln!(
        s,
        "|----|------|---------|----------|----|------------|--------|"
    );
    for x in &f.findings {
        let _ = writeln!(
            s,
            "| `{}` | {} | {} | {} | {} | {} | {} |",
            x.id(),
            x.kind,
            cell(&x.program),
            cell(&x.doc),
            outcome(x.reference.as_ref()),
            outcome(x.subject.as_ref()),
            ledger_note(known, &x.id())
        );
    }
}

/// B, the folded oracle sweeps (#5552): one row per script, then the output of each that diverged.
fn sweep_section(s: &mut String, runs: &[sweep::Run], known: &[ledger::Entry]) {
    if runs.is_empty() {
        return;
    }
    let _ = writeln!(s, "\n## B. Oracle sweeps\n");
    let _ = writeln!(
        s,
        "Each `scripts/jq-*-sweep.*` script listed in `manifest.toml`'s `[[sweep]]` runs its own grid \
         through both tools and judges its own rows, including the residuals it expects; the runner \
         reads only its exit status (1: a divergence the script does not expect). A diverging sweep is \
         ledgered as `sweep:<id>`, so a second divergence in a listed sweep does not change the outcome.\n"
    );
    let _ = writeln!(s, "| Sweep | Script | Result | Seconds | Ledger |");
    let _ = writeln!(s, "|-------|--------|--------|---------|--------|");
    for x in runs {
        let id = x.ledger_id();
        // An agreeing sweep with no entry has nothing to note; a listed one is stale, and says so.
        let note = if x.diverges || known.iter().any(|e| e.id == id) {
            ledger_note(known, &id)
        } else {
            String::new()
        };
        let _ = writeln!(
            s,
            "| `{}` | `{}` | {} | {:.0} | {note} |",
            x.id,
            x.script,
            if x.diverges { "diverges" } else { "agrees" },
            x.seconds,
        );
    }
    for x in runs.iter().filter(|x| x.diverges) {
        let _ = writeln!(s, "\n`{}`, the end of its output:\n\n```text", x.id);
        for line in &x.tail {
            let _ = writeln!(s, "{line}");
        }
        let _ = writeln!(s, "```");
    }
}

fn robust_section(s: &mut String, r: &Results) {
    if r.robust.is_empty() {
        return;
    }
    let _ = writeln!(s, "\n## F. Robustness and resource limits\n");
    let _ = writeln!(
        s,
        "Each probe has a 10 s deadline for succinctly (and 10 s for jq unless `robust.tsv` grants a \
         longer reference deadline). Class: `ok`, `error` (non-zero exit), `crash` (signal or panic), \
         `timeout`. Stdout and exit status must match jq's; a crash or hang of succinctly is listed \
         even when jq does the same.\n"
    );
    let mut areas: Vec<&str> = r.robust.iter().map(|x| x.area.as_str()).collect();
    areas.sort_unstable();
    areas.dedup();
    let _ = writeln!(s, "| Area | Probes | Agree |");
    let _ = writeln!(s, "|------|--------|-------|");
    for a in areas {
        let all = r.robust.iter().filter(|x| x.area == a).count();
        let ok = r.robust.iter().filter(|x| x.area == a && x.matches).count();
        let _ = writeln!(s, "| {a} | {all} | {ok} |");
    }
    robust_rows(s, &r.robust, &r.known_divergences, &r.ledger.class);
}

/// The rows the ledger must list, each with its entry; a class the entry does not accept
/// (#7891) is said in front of the entry's own text.
fn robust_rows(
    s: &mut String,
    rows: &[robust::Row],
    known: &[ledger::Entry],
    class: &[ledger::ClassMismatch],
) {
    let _ = writeln!(s, "\n| Probe | jq | succinctly | Ledger |");
    let _ = writeln!(s, "|-------|----|-------------|--------|");
    let cls = |c: robust::Class, exit: Option<i32>, ms: f64| match c {
        robust::Class::Timeout => format!("timeout ({ms:.0} ms)"),
        _ => {
            let e = exit.map_or_else(|| "signal".into(), |e| e.to_string());
            format!("{c:?} {e} ({ms:.0} ms)").to_lowercase()
        }
    };
    for x in rows.iter().filter(|x| x.is_ledgered()) {
        let id = format!("robust:{}", x.id);
        let moved: String = class
            .iter()
            .filter(|m| m.id == id)
            .map(|m| format!("**{}**; ", m.what()))
            .collect();
        let ref_note = if x.reference_timed_out_alone() {
            "reference did not finish; "
        } else {
            ""
        };
        let _ = writeln!(
            s,
            "| `{}` | {} | {} | {moved}{ref_note}{} |",
            x.id,
            cls(x.reference, x.reference_exit, x.reference_ms),
            cls(x.subject, x.subject_exit, x.subject_ms),
            ledger_note(known, &id)
        );
    }
}

/// `--build-time`: the from-source builds, one run each, with what makes the figure what it is.
fn build_time_table(s: &mut String, cores: u32, o: &operational::Operational) {
    if o.build_times.is_empty() {
        return;
    }
    let _ = writeln!(
        s,
        "**Build time from source** ({cores} cores; one run each, cold, not repeated: a figure that long \
         moves with the disk cache and machine load, so it is a magnitude and not a ratio to quote). \
         The jq tarball and the crates are downloaded before the clock starts; succinctly's \
         rebuild is what one edit costs under the pinned fat-LTO profile. jq's `make -j` and \
         cargo both use every core, but the single-codegen-unit fat-LTO link is mostly serial, so \
         the cores do not explain the gap between them.\n"
    );
    let _ = writeln!(s, "| Build | Seconds | Command |");
    let _ = writeln!(s, "|-------|---------|---------|");
    for b in &o.build_times {
        let secs = b
            .seconds
            .map_or_else(|| "failed".into(), |v| format!("{v:.1}"));
        let _ = writeln!(s, "| {} | {secs} | `{}` |", b.what, b.command);
    }
    s.push('\n');
    for b in o.build_times.iter().filter(|b| b.note.is_some()) {
        let _ = writeln!(s, "- {}: {}", b.what, b.note.as_deref().unwrap_or_default());
    }
}

fn operational_section(s: &mut String, r: &Results) {
    let Some(o) = &r.operational else { return };
    let e = &r.env;
    let _ = writeln!(s, "\n## H. Platform and operational properties\n");
    let _ = writeln!(
        s,
        "| Tool | Binary size (stripped) | As built | Dynamic libraries | CPU time ÷ wall time (`.` on 10 MB) |"
    );
    let _ = writeln!(
        s,
        "|------|------------------------|----------|-------------------|--------------------------------------|"
    );
    for b in &o.binaries {
        let par = o
            .parallelism
            .iter()
            .find(|p| p.tool == b.tool)
            .and_then(|p| p.cpu_over_wall)
            .map_or_else(|| "n/a".into(), |v| format!("{v:.2}"));
        let stripped = b.stripped_bytes.map_or_else(
            || "n/a".into(),
            |n| format!("{:.1} MiB", n as f64 / 1_048_576.0),
        );
        let _ = writeln!(
            s,
            "| {} | {stripped} | {:.1} MiB | {} | {par} |",
            b.tool,
            b.bytes as f64 / 1_048_576.0,
            b.dynamic_libs.len()
        );
    }
    let _ = writeln!(
        s,
        "\nStripped is a copy stripped with plain `strip`, as `release.yml` strips the release archive's \
         binary, and is the size to compare: as built, `cargo build --release` keeps the symbol table and \
         the pinned jq builds keep their debug info. The `succinctly jq` row is the binary under test, by \
         default this harness's own build, which adds `bench-runner`, and any other feature it was built \
         with, to the release archive's `cli` and so is larger than the archive's."
    );
    let _ = writeln!(
        s,
        "\nA ratio near 1.00 means one thread. {}{}\n",
        super::docs::dependencies_note(o.rust_dependencies),
        if o.build_times.is_empty() {
            " Build time is not measured (`--build-time` does)."
        } else {
            ""
        }
    );
    build_time_table(s, e.system.cpu_cores, o);
    let _ = writeln!(s, "| Property | Value | Source |");
    let _ = writeln!(s, "|----------|-------|--------|");
    for f in &o.facts {
        let _ = writeln!(s, "| {} | {} | `{}` |", f.item, f.value, f.source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(program: &str) -> fuzz::Finding {
        let o = |exit, stdout: &str, error: &str| fuzz::Outcome {
            exit: Some(exit),
            stdout: stdout.into(),
            error: error.into(),
        };
        fuzz::Finding {
            seed: 1,
            kind: "ours-only".into(),
            members: 3,
            program: program.into(),
            doc: "[1]".into(),
            reference: Some(o(5, "", "jq: error: x")),
            subject: Some(o(0, "1\n", "")),
        }
    }

    fn fuzz_summary(findings: Vec<fuzz::Finding>) -> fuzz::Summary {
        fuzz::Summary {
            runs: vec![fuzz::SeedRun {
                seed: 1,
                programs: 500,
                agree: 480,
                answered: 200,
                skipped: 12,
                signatures: findings.len() as u64,
            }],
            findings,
        }
    }

    #[test]
    fn a_cell_survives_a_backtick_a_pipe_a_newline_and_nothing() {
        assert_eq!(cell("a|b\nc"), "`a\\|b c`");
        assert_eq!(cell("a`b"), "`` a`b ``");
        assert_eq!(cell(""), "(empty)");
    }

    #[test]
    fn a_fuzz_run_without_findings_says_so_and_a_skipped_dimension_prints_nothing() {
        let mut s = String::new();
        fuzz_section(&mut s, None, &[]);
        assert_eq!(s.len(), 0);
        fuzz_section(&mut s, Some(&fuzz_summary(vec![])), &[]);
        assert!(s.contains("| 1 | 500 | 480 | 200 | 12 | 0 |"), "{s}");
        assert!(s.contains("No divergence found."), "{s}");
    }

    /// A pipe in a program must not end its table cell, and an unlisted finding says so.
    #[test]
    fn a_fuzz_finding_keeps_its_program_in_one_cell_and_is_unlisted_until_ledgered() {
        let mut s = String::new();
        fuzz_section(
            &mut s,
            Some(&fuzz_summary(vec![finding(".a | tojson")])),
            &[],
        );
        assert!(s.contains("| `.a \\| tojson` |"), "{s}");
        assert!(s.contains("exit 5 `jq: error: x`"), "{s}");
        assert!(s.contains("exit 0 `1`"), "{s}");
        assert!(s.contains("**unlisted**"), "{s}");
        let known = vec![ledger::Entry {
            id: finding(".a | tojson").id(),
            category: "to-triage".into(),
            reason: "why".into(),
            issue: None,
            platform: None,
            volatile: false,
            subject_class: None,
            reference_class: None,
        }];
        let mut listed = String::new();
        fuzz_section(
            &mut listed,
            Some(&fuzz_summary(vec![finding(".a | tojson")])),
            &known,
        );
        assert!(
            listed.contains("to-triage: why") && !listed.contains("unlisted"),
            "{listed}"
        );
    }

    fn sweep_run(id: &str, diverges: bool) -> sweep::Run {
        sweep::Run {
            id: id.into(),
            script: format!("scripts/jq-{id}-sweep.py"),
            diverges,
            seconds: 12.4,
            tail: vec!["rows: 40".into(), "failures: 1".into()],
        }
    }

    #[test]
    fn no_sweep_run_prints_nothing_and_an_agreeing_unlisted_sweep_has_no_ledger_note() {
        let mut s = String::new();
        sweep_section(&mut s, &[], &[]);
        assert_eq!(s.len(), 0);
        sweep_section(&mut s, &[sweep_run("a", false)], &[]);
        assert!(
            s.contains("| `a` | `scripts/jq-a-sweep.py` | agrees | 12 |  |"),
            "{s}"
        );
        assert!(!s.contains("unlisted") && !s.contains("failures: 1"), "{s}");
    }

    /// A diverging sweep is unlisted until ledgered, and its output's tail is shown either way.
    #[test]
    fn a_diverging_sweep_shows_its_tail_and_its_ledger_entry() {
        let mut s = String::new();
        sweep_section(&mut s, &[sweep_run("b", true)], &[]);
        assert!(s.contains("| diverges | 12 | **unlisted** |"), "{s}");
        assert!(s.contains("```text\nrows: 40\nfailures: 1\n```"), "{s}");
        let known = vec![ledger::Entry {
            id: "sweep:b".into(),
            category: "to-triage".into(),
            reason: "why".into(),
            issue: None,
            platform: None,
            volatile: false,
            subject_class: None,
            reference_class: None,
        }];
        let mut listed = String::new();
        sweep_section(
            &mut listed,
            &[sweep_run("b", true), sweep_run("c", false)],
            &known,
        );
        assert!(
            listed.contains("| diverges | 12 | to-triage: why |"),
            "{listed}"
        );
        assert!(
            listed.contains("| `c` |") && !listed.contains("unlisted"),
            "{listed}"
        );
    }

    fn tool(name: &str, rss: Option<u64>, private: Option<u64>) -> ToolResult {
        ToolResult {
            tool: name.into(),
            stats: None,
            cv_pct: None,
            peak_rss_kb: rss,
            private_kb: private,
            instructions: None,
            end: None,
        }
    }

    fn row(tools: Vec<ToolResult>, rss: Option<f64>, private: Option<f64>) -> PerfRow {
        PerfRow {
            query: "startup".into(),
            input: "none".into(),
            tier: "startup".into(),
            gate: Gate::Match,
            gate_secondary: None,
            tools,
            reps: 3,
            ratio_from_min: false,
            speedup_primary: Some(1.0),
            speedup_secondary: None,
            secondary_over_primary: None,
            rss_ratio_primary: rss,
            private_ratio_primary: private,
            ir_ratio_primary: None,
            noisy: false,
            input_bytes: None,
        }
    }

    fn operational_with(build_times: Vec<operational::BuildTime>) -> operational::Operational {
        operational::Operational {
            binaries: vec![],
            rust_dependencies: Some(7),
            parallelism: vec![],
            facts: vec![],
            build_times,
        }
    }

    #[test]
    fn build_times_are_a_table_of_one_run_each_and_a_failure_is_not_a_time() {
        let mut s = String::new();
        build_time_table(&mut s, 18, &operational_with(vec![]));
        assert!(s.is_empty(), "no table without --build-time: {s}");
        let o = operational_with(vec![
            operational::BuildTime {
                what: "jq 1.7.1, cold".into(),
                command: "make".into(),
                seconds: Some(61.234),
                note: None,
            },
            operational::BuildTime {
                what: "succinctly, cold".into(),
                command: "cargo build".into(),
                seconds: None,
                note: Some("exit status: 101: error: lock file needs to be updated".into()),
            },
        ]);
        build_time_table(&mut s, 18, &o);
        assert!(
            s.contains("18 cores; one run each, cold, not repeated"),
            "{s}"
        );
        assert!(s.contains("| jq 1.7.1, cold | 61.2 | `make` |"), "{s}");
        assert!(
            s.contains("| succinctly, cold | failed | `cargo build` |"),
            "{s}"
        );
    }

    #[test]
    fn memory_table_shows_private_memory_beside_peak_rss() {
        // The #5578 measurement: a 3.4x RSS ratio over a 1.07x private one.
        let r = row(
            vec![
                tool("succinctly", Some(10128), Some(896)),
                tool("jq", Some(3008), Some(840)),
            ],
            Some(3.37),
            Some(1.07),
        );
        let mut s = String::new();
        memory_section(&mut s, &[&r]);
        assert!(s.contains("file-backed pages"), "{s}");
        assert!(
            s.contains("| startup | none | 3008 | 10128 | 3.37x | 840 | 896 | 1.07x |"),
            "{s}"
        );
    }

    fn timed(name: &str, median: f64, rss: u64, private: u64) -> ToolResult {
        ToolResult {
            stats: Some(crate::cli::compare::harness::Stats {
                n: 3,
                min_ms: median,
                median_ms: median,
                mad_ms: 0.0,
            }),
            ..tool(name, Some(rss), Some(private))
        }
    }

    fn timed_row(query: &str, input: &str, speedup: f64, tools: Vec<ToolResult>) -> PerfRow {
        PerfRow {
            query: query.into(),
            input: input.into(),
            speedup_primary: Some(speedup),
            ..row(tools, None, None)
        }
    }

    /// The stdin table pairs each `_stdin` row with its file twin on the same input, marks a
    /// ratio over the material line, and says so when no stdin row was timed (#6914).
    #[test]
    fn the_stdin_table_sets_each_row_beside_its_file_twin_and_marks_material_gaps() {
        let file = timed_row(
            "identity",
            "users-10mb",
            2.0,
            vec![
                timed("succinctly", 10.0, 2000, 1000),
                timed("jq", 20.0, 1500, 1200),
            ],
        );
        let piped = timed_row(
            "identity_stdin",
            "users-10mb",
            1.0,
            vec![
                timed("succinctly", 15.0, 2000, 3000),
                timed("jq", 15.0, 1500, 1200),
            ],
        );
        let other = timed_row(
            "identity",
            "wide-10mb",
            2.0,
            vec![timed("succinctly", 1.0, 1, 1), timed("jq", 1.0, 1, 1)],
        );
        let mut s = String::new();
        stdin_section(&mut s, &[other, file], &[piped]);
        // jq's stdin time is 0.75x its file time, succinctly's 1.50x (marked), speedups 2.00x/1.00x.
        assert!(
            s.contains(
                "| identity | users-10mb | 20.0 | 15.0 | 0.75x | 10.0 | 15.0 | > 1.50x | 2.00x | 1.00x |"
            ),
            "{s}"
        );
        // Private memory tripled for succinctly (marked); RSS did not move.
        assert!(
            s.contains("| identity | users-10mb | succinctly | 2000 | 2000 | 1.00x | 1000 | 3000 | > 3.00x |"),
            "{s}"
        );
        assert!(
            s.contains(
                "| identity | users-10mb | jq | 1500 | 1500 | 1.00x | 1200 | 1200 | 1.00x |"
            ),
            "{s}"
        );
        assert!(
            !s.contains("wide-10mb"),
            "an unpaired file row is not listed: {s}"
        );

        // A stdin row with no file twin is not listed, and a run with none says so.
        let mut s = String::new();
        stdin_section(&mut s, &[], &[timed_row("x_stdin", "i", 1.0, vec![])]);
        assert!(s.contains("No stdin row could be set beside"), "{s}");
        let mut s = String::new();
        stdin_section(&mut s, &[], &[]);
        assert!(s.is_empty(), "no stdin rows, no section: {s}");
    }

    /// The 1 GB section lists each tool's end state and its memory as a multiple of the input, sets
    /// a row beside the 100 MB row of its shape, shows a killed tool's signal and the memory it
    /// reached, and is absent from a run without `--huge` (#6915).
    #[test]
    fn the_huge_section_shows_how_each_tool_ended_and_memory_per_input_byte() {
        let ended = |t: ToolResult, exit: Option<i32>, signal: Option<i32>| ToolResult {
            end: Some(perf::RunEnd {
                exit,
                signal,
                timed_out: false,
            }),
            ..t
        };
        let hundred = PerfRow {
            rss_ratio_primary: Some(1.5),
            private_ratio_primary: Some(1.25),
            ..timed_row(
                "ndjson_field",
                "ndjson-100mb",
                4.0,
                vec![timed("succinctly", 1.0, 1, 1), timed("jq", 4.0, 1, 1)],
            )
        };
        // A 1 GiB input: succinctly peaked at 1.25 GiB, jq at 3 MiB.
        let big = PerfRow {
            tier: "1gb".into(),
            input_bytes: Some(1 << 30),
            rss_ratio_primary: Some(427.0),
            private_ratio_primary: Some(400.0),
            ..timed_row(
                "ndjson_field",
                "ndjson-1gb",
                2.5,
                vec![
                    ended(
                        timed("succinctly", 800.0, 1_310_720, 1_300_000),
                        Some(0),
                        None,
                    ),
                    ended(timed("jq", 2000.0, 3072, 2048), Some(0), None),
                ],
            )
        };
        let killed = PerfRow {
            gate: Gate::Incomplete,
            speedup_primary: None,
            tier: "1gb".into(),
            input_bytes: Some(1 << 30),
            ..timed_row(
                "identity",
                "users-1gb",
                1.0,
                vec![
                    ended(tool("succinctly", Some(2_097_152), None), None, Some(9)),
                    ended(tool("jq", Some(9_437_184), None), Some(0), None),
                ],
            )
        };
        let mut s = String::new();
        huge_section(&mut s, &[hundred], &[big, killed]);
        // Speedup 2.50x against 4.00x at 100 MB, RSS ratio 427x against 1.50x.
        assert!(
            s.contains("| ndjson_field | ndjson-1gb | match | 2.50x | 4.00x | 427.00x | 1.50x | 400.00x | 1.25x |"),
            "{s}"
        );
        // succinctly's peak was 1.25x the input, jq's 0.00x; both exited 0.
        assert!(
            s.contains("| ndjson_field | ndjson-1gb | 1024.0 | succinctly | exit 0 | 800 | 800 | 1280.0 | 1.25x |"),
            "{s}"
        );
        assert!(
            s.contains("| jq | exit 0 | 2000 | 2000 | 3.0 | 0.00x |"),
            "{s}"
        );
        // A killed tool has its signal, no time, and the memory it reached (2 GiB: 2.00x).
        assert!(s.contains("| identity | users-1gb | incomplete |"), "{s}");
        assert!(
            s.contains(
                "| succinctly | killed (SIGKILL) | n/a | n/a | 2048.0 | 2.00x | n/a | n/a |"
            ),
            "{s}"
        );
        assert!(
            s.contains("| jq | exit 0 | n/a | n/a | 9216.0 | 9.00x |"),
            "{s}"
        );
        // No 100 MB twin for `identity`: n/a, not a made-up figure.
        assert!(
            s.contains("| identity | users-1gb | incomplete | n/a | n/a |"),
            "{s}"
        );

        let mut none = String::new();
        huge_section(&mut none, &[], &[]);
        assert!(none.is_empty(), "no huge rows, no section: {none}");
    }

    #[test]
    fn memory_table_marks_a_platform_without_private_memory() {
        let r = row(
            vec![
                tool("succinctly", Some(10), None),
                tool("jq", Some(5), None),
            ],
            Some(2.0),
            None,
        );
        let mut s = String::new();
        memory_section(&mut s, &[&r]);
        assert!(s.contains("| 5 | 10 | 2.00x | n/a | n/a |"), "{s}");
    }

    fn counted(name: &str, ir: Option<u64>) -> ToolResult {
        ToolResult {
            instructions: ir,
            ..tool(name, None, None)
        }
    }

    #[test]
    fn instruction_table_flags_a_row_whose_signs_disagree_with_the_wall_clock() {
        // Fewer instructions (0.50x) yet jq is faster (speedup 0.80x): the two signals disagree.
        let mut r = row(
            vec![counted("succinctly", Some(500)), counted("jq", Some(1000))],
            None,
            None,
        );
        r.speedup_primary = Some(0.8);
        r.ir_ratio_primary = Some(0.5);
        let mut s = String::new();
        instruction_section(&mut s, &[&r]);
        assert!(
            s.contains("| startup | none | 1000 | 500 | 0.50x | 0.80x | differs |"),
            "{s}"
        );
        // The same instruction ratio with succinctly also faster agrees.
        r.speedup_primary = Some(1.6);
        let mut s = String::new();
        instruction_section(&mut s, &[&r]);
        assert!(s.contains("| 0.50x | 1.60x |  |"), "{s}");
    }

    #[test]
    fn a_tie_on_either_signal_is_not_a_disagreement() {
        assert!(
            !signs_disagree(0.98, 0.8),
            "instructions within 5% of a tie"
        );
        assert!(!signs_disagree(0.5, 0.98), "wall-clock within 5% of a tie");
        assert!(signs_disagree(1.5, 1.5), "more instructions, yet faster");
        assert!(!signs_disagree(1.5, 0.5), "more instructions and slower");
    }

    #[test]
    fn no_instruction_section_without_counts() {
        let r = row(vec![tool("succinctly", None, None)], None, None);
        let mut s = String::new();
        instruction_section(&mut s, &[&r]);
        assert!(s.is_empty(), "{s}");
    }
}

#[cfg(test)]
mod syntax_tests {
    use super::*;

    fn row(id: &str, area: &str, verdict: cli::Verdict) -> cli::CliRow {
        cli::CliRow {
            id: id.into(),
            area: area.into(),
            verdict,
            reference_exit: Some(0),
            subject_exit: if verdict == cli::Verdict::Match {
                Some(0)
            } else {
                Some(3)
            },
        }
    }

    /// A listed row whose class moved keeps its entry's text and says the mismatch before it.
    #[test]
    fn a_robustness_row_with_another_class_says_so_before_its_entry() {
        let row = robust::Row {
            id: "mem".into(),
            area: "memory".into(),
            matches: false,
            reference: robust::Class::Ok,
            subject: robust::Class::Crash,
            reference_exit: Some(0),
            subject_exit: None,
            reference_ms: 1.0,
            subject_ms: 2.0,
        };
        let known = [entry("robust:mem")];
        let mut plain = String::new();
        robust_rows(&mut plain, std::slice::from_ref(&row), &known, &[]);
        assert!(
            plain.contains("| `mem` | ok 0 (1 ms) | crash signal (2 ms) | to-triage: the parser"),
            "{plain}"
        );
        let moved = [ledger::ClassMismatch {
            id: "robust:mem".into(),
            tool: "subject",
            expected: vec![robust::Class::Error],
            observed: robust::Class::Crash,
        }];
        let mut said = String::new();
        robust_rows(&mut said, &[row], &known, &moved);
        assert!(
            said.contains("| **subject class `crash`, expected `error`**; to-triage: the parser"),
            "{said}"
        );
    }

    /// A reference-only timeout formats as `timeout (N ms)` (not `timeout signal`) and marks the
    /// ledger column with `reference did not finish;`; when both tools time out, only `timeout`
    /// is printed without that prefix (#8304).
    #[test]
    fn a_reference_only_timeout_is_marked_distinctly_in_robust_rows() {
        let ref_only = robust::Row {
            id: "regex-gsub-large".into(),
            area: "regex".into(),
            matches: false,
            reference: robust::Class::Timeout,
            subject: robust::Class::Ok,
            reference_exit: None,
            subject_exit: Some(0),
            reference_ms: 10002.0,
            subject_ms: 17.0,
        };
        let both = robust::Row {
            id: "recursion-depth-100000".into(),
            area: "recursion".into(),
            matches: true,
            reference: robust::Class::Timeout,
            subject: robust::Class::Timeout,
            reference_exit: None,
            subject_exit: None,
            reference_ms: 10001.0,
            subject_ms: 10005.0,
        };
        let known = [entry("robust:recursion-depth-100000")];
        let mut out = String::new();
        robust_rows(&mut out, &[ref_only, both], &known, &[]);
        assert!(
            out.contains(
                "| `regex-gsub-large` | timeout (10002 ms) | ok 0 (17 ms) | reference did not finish; **unlisted** |"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "| `recursion-depth-100000` | timeout (10001 ms) | timeout (10005 ms) | to-triage: the parser"
            ),
            "{out}"
        );
        assert!(!out.contains("timeout signal"), "{out}");
    }

    fn entry(id: &str) -> ledger::Entry {
        ledger::Entry {
            id: id.into(),
            category: "to-triage".into(),
            reason: "the parser rejects it (#5590)".into(),
            issue: None,
            platform: None,
            volatile: false,
            subject_class: None,
            reference_class: None,
        }
    }

    fn render(rows: &[cli::CliRow], known: &[ledger::Entry]) -> String {
        let mut s = String::new();
        syntax_section(&mut s, rows, known);
        s
    }

    #[test]
    fn no_syntax_rows_renders_nothing() {
        assert_eq!(render(&[], &[]), "");
    }

    /// The per-area counts come from the rows, and a difference shows its exit codes and its
    /// ledger entry; one that is not listed says so rather than printing a blank.
    #[test]
    fn the_syntax_section_counts_per_area_and_names_each_difference_with_its_ledger_note() {
        let rows = [
            row("op-add", "operators", cli::Verdict::Match),
            row("op-sub", "operators", cli::Verdict::Match),
            row("def-ns", "functions", cli::Verdict::Differs),
            row("def-new", "functions", cli::Verdict::Differs),
        ];
        let out = render(&rows, &[entry("syntax:def-ns")]);
        assert!(out.contains("| operators | 2 | 2 |"), "{out}");
        assert!(out.contains("| functions | 2 | 0 |"), "{out}");
        assert!(
            out.contains("| `def-ns` | 0 | 3 | to-triage: the parser rejects it (#5590) |"),
            "{out}"
        );
        assert!(
            out.contains("| `def-new` | 0 | 3 | **unlisted** |"),
            "{out}"
        );
        assert!(
            !out.contains("`op-add`"),
            "a matching probe is not listed: {out}"
        );
    }

    #[test]
    fn an_all_agreeing_syntax_section_has_no_difference_table() {
        let out = render(&[row("op-add", "operators", cli::Verdict::Match)], &[]);
        assert!(out.contains("| operators | 1 | 1 |"), "{out}");
        assert!(!out.contains("| Probe |"), "{out}");
    }
}
