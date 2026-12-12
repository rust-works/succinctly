//! The call machine's settings (#7977): the machine is always on for a `succinctly jq` run (#7977
//! step 11 retired `SUCCINCTLY_CALL_MACHINE=0` for jq mode), on for a `succinctly yq` run unless
//! `SUCCINCTLY_CALL_MACHINE` is `0`, `SUCCINCTLY_DEBUG_CALL_MACHINE_LOG` names a file each routing
//! decision and each compilation is appended to, and `SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG`
//! one each run over a document read through its index is (step 9).
//!
//! yq mode keeps its switch a runtime one for measurement: one binary is timed both ways with the
//! variable set in both arms (`=1` against `=0`, #7961). The library reads no environment for it;
//! this is the one place that does, and it hands the answer over with
//! `path_mode::set_call_machine_yq`.

use std::ffi::OsStr;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use succinctly::jq::path_mode::{self, CallMachineEvent};

use crate::cli::process_memory;

/// Turns the machine off for `0` in a `succinctly yq` run; unset, empty or any other value leaves
/// it on (#7977 steps 6 and 10). A `succinctly jq` run does not read it (step 11).
const SWITCH_ENV: &str = "SUCCINCTLY_CALL_MACHINE";

/// A file each decision appends `taken` or `declined` to, and each compilation `compiled`, one line
/// each, while the machine is on. `scripts/call_machine/check.py` and `tests/jq_cli/i7977.rs`
/// read it to tell a program the machine answered from one it declined, which the outputs alone
/// cannot, and to count how often a run decides and compiles (once each, #7977 step 5).
const DECISION_LOG_ENV: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// The file [`DECISION_LOG_ENV`] named.
static DECISION_LOG: OnceLock<PathBuf> = OnceLock::new();

/// A file each run of the machine over a document read through its index, rather than
/// materialized, appends `document` to (#7977 step 9), while the machine is on: the tests and
/// the fuzz harness read it to tell the two apart, which the outputs cannot. A run that then
/// materializes the document, past its read share, appends `switched`. A file of its own, so the
/// readers of [`DECISION_LOG_ENV`] see only decisions and compilations, as before.
const DOCUMENT_LOG_ENV: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// The file [`DOCUMENT_LOG_ENV`] named.
static DOCUMENT_LOG: OnceLock<PathBuf> = OnceLock::new();

/// The fewest nodes a document the machine reads through its index holds, for the tests and the
/// fuzz harness, which reach that route with small inputs (`0`: every document); unset, the
/// library's own (#7977 step 9).
const DOCUMENT_NODES_ENV: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";

/// The share of a document, in thousandths of its nodes, a run reads through its index before it
/// materializes the document (`path_mode::set_call_machine_read_permille`), for measurements and
/// tests; unset, the library's own (#7977 step 9).
const READ_PERMILLE_ENV: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_READ_PERMILLE";

/// How many reads through its index a run makes for each node it reached before it materializes
/// the document (`path_mode::set_call_machine_reads_per_node`, #8299), for measurements and tests;
/// unset, the library's own.
const READS_PER_NODE_ENV: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_READS_PER_NODE";

/// The length of bridge text past which the re-index bridge asks whether its value shares its
/// parts (`path_mode::set_bridge_text_budget`, #7946), for the tests and the fuzz harness, which
/// reach the shared-value run with small values; unset, the library's own (16 MiB).
const BRIDGE_TEXT_BUDGET_ENV: &str = "SUCCINCTLY_DEBUG_BRIDGE_TEXT_BUDGET";

/// Whether `value`, the content of [`SWITCH_ENV`], turns the machine on for a `succinctly yq` run:
/// it is on unless the variable is `0` (#7977 step 6 made it the default).
fn switch_value_on(value: Option<&OsStr>) -> bool {
    // `map_or(true, ..)`: clippy's `msrv` (clippy.toml) predates `Option::is_none_or`.
    value.map_or(true, |value| value != "0")
}

/// Turn the machine on for a `succinctly jq` run, and read its logs, before its route is decided.
///
/// The machine is always on in jq mode: #7977 step 11 retired `SUCCINCTLY_CALL_MACHINE=0` there.
/// It kept the jq-only half of the shipped evaluators' settle rule, which #8332 removed (but for
/// an `as` source's check), once the routes that still reached it ran on the machine. The library
/// keeps `jq::set_call_machine(false)`.
pub(super) fn configure() {
    path_mode::set_call_machine(true);
    configure_run(true);
}

/// The round cap of every loop (`path_mode::set_loop_rounds`, #8698), which a **debug build only**
/// reads: a CLI test of a loop cap runs its boundary at 2^17 rounds, where the shipped 2^24 takes
/// minutes unoptimised. Compiled out of a release build, as `SUCCINCTLY_DEBUG_JQ_WINDOW_BYTES` is
/// (#7376). It bounds the shipped evaluators' loops as well as the machine's, so it is read whether
/// the machine is on or not.
#[cfg(debug_assertions)]
const LOOP_ROUNDS_ENV: &str = "SUCCINCTLY_DEBUG_LOOP_ROUNDS";

/// Set the round cap from [`LOOP_ROUNDS_ENV`], when it is set. A value that is not a number of
/// rounds the library takes ends the run at exit 2, not ignored: a test of the small cap that ran
/// at the shipped one would take minutes, and its rows that expect a refusal past the small cap
/// would answer instead.
#[cfg(debug_assertions)]
fn install_loop_rounds() {
    let Some(value) = std::env::var_os(LOOP_ROUNDS_ENV) else {
        return;
    };
    let rounds = value
        .to_str()
        .filter(|text| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|text| text.parse::<usize>().ok());
    let refusal = match rounds.map(path_mode::set_loop_rounds) {
        Some(Ok(())) => return,
        Some(Err(range)) => format!(
            "is not a number of rounds from {} to {}",
            range.start(),
            range.end()
        ),
        None => String::from("is not a number of rounds"),
    };
    eprintln!(
        "succinctly: {LOOP_ROUNDS_ENV}={} {refusal} (a debug-build test knob, #8698)",
        value.to_string_lossy()
    );
    std::process::exit(2);
}

/// The bounds and the logs of a run whose machine is `on`, for `succinctly jq` and `succinctly yq`
/// alike.
fn configure_run(on: bool) {
    #[cfg(debug_assertions)]
    install_loop_rounds();
    if on {
        install_memory_bound();
        install_collected_entries();
    }
    if let Some(path) = std::env::var_os(DECISION_LOG_ENV).filter(|_| on) {
        let _ = DECISION_LOG.set(PathBuf::from(path));
        path_mode::observe_call_machine(Some(note_decision));
    }
    if let Some(path) = std::env::var_os(DOCUMENT_LOG_ENV).filter(|_| on) {
        let _ = DOCUMENT_LOG.set(PathBuf::from(path));
        path_mode::observe_call_machine(Some(note_decision));
    }
    if let Some(nodes) = std::env::var_os(DOCUMENT_NODES_ENV)
        .and_then(|value| value.to_str()?.trim().parse::<usize>().ok())
    {
        path_mode::set_call_machine_document_nodes(nodes);
    }
    if let Some(permille) = std::env::var_os(READ_PERMILLE_ENV)
        .and_then(|value| value.to_str()?.trim().parse::<usize>().ok())
    {
        path_mode::set_call_machine_read_permille(permille);
    }
    if let Some(n) = std::env::var_os(READS_PER_NODE_ENV)
        .and_then(|value| value.to_str()?.trim().parse::<usize>().ok())
    {
        path_mode::set_call_machine_reads_per_node(n);
    }
    if let Some(bytes) = std::env::var_os(BRIDGE_TEXT_BUDGET_ENV)
        .and_then(|value| value.to_str()?.trim().parse::<usize>().ok())
    {
        path_mode::set_bridge_text_budget(bytes);
    }
}

/// Read the switch for a `succinctly yq` run (#7977 step 10) whose output keeps nothing of a YAML
/// document but its values: the machine takes yq-mode programs unless `SUCCINCTLY_CALL_MACHINE` is
/// `0`, with the logs and bounds [`configure`] gives a `succinctly jq` run.
pub(crate) fn configure_yq() {
    // The yq switch alone: jq mode's stays as it was, so a yq run in a process that also runs
    // jq-mode programs (the library's tests) routes none of them.
    let on = switch_value_on(std::env::var_os(SWITCH_ENV).as_deref());
    path_mode::set_call_machine_yq(on);
    configure_run(on);
}

/// Overrides the memory limit the machine's bound computes ([`process_memory::limit`]), in
/// bytes, for the tests that drive the bound without filling the machine's memory.
const MEMORY_LIMIT_ENV: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT";

/// Bound the machine by the memory the process holds (#8064), where it can be read: against
/// [`MEMORY_LIMIT_ENV`] when it is set, else against [`process_memory::limit`]. Installed as a
/// source the machine calls when a run first needs a sample ([`memory_source`]), so a short run
/// reads no file and makes no system call for it. Where the memory cannot be read nothing is
/// made, and the machine keeps the shipped bound on a loop's outputs. [`MEMORY_LIMIT_ENV`] is
/// parsed here, at the start, which needs no system call, so a value that is not a number of
/// bytes is warned about before any output rather than partway through it.
fn install_memory_bound() {
    let value = std::env::var_os(MEMORY_LIMIT_ENV);
    let bytes = value.as_deref().and_then(override_bytes);
    if let (Some(value), None) = (&value, bytes) {
        eprintln!(
            "succinctly: warning: {MEMORY_LIMIT_ENV}={} is not a number of bytes; \
             the computed memory limit applies",
            value.to_string_lossy()
        );
    }
    let _ = OVERRIDE.set(bytes);
    path_mode::set_call_machine_memory_lazily(memory_source);
}

/// Overrides the entries past the 64th of each array that the machine's collectors may hold in a
/// program that tracks paths (#8241), for the tests that drive that bound without filling
/// gigabytes. A value that is not a number is warned about, and the shipped bound applies.
const COLLECTED_ENTRIES_ENV: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_COLLECTED_ENTRIES";

/// Set the machine's bound on what a path-tracking program collects from
/// [`COLLECTED_ENTRIES_ENV`], when it is set.
fn install_collected_entries() {
    let Some(value) = std::env::var_os(COLLECTED_ENTRIES_ENV) else {
        return;
    };
    match override_bytes(&value) {
        Some(entries) => path_mode::set_call_machine_collected_entries(entries),
        None => eprintln!(
            "succinctly: warning: {COLLECTED_ENTRIES_ENV}={} is not a number; \
             the shipped bound applies",
            value.to_string_lossy()
        ),
    }
}

/// [`MEMORY_LIMIT_ENV`]'s bytes, parsed by [`install_memory_bound`].
static OVERRIDE: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();

/// The machine's probe, made when a run first needs a sample: the process's memory and the limit
/// [`memory_limit`] computes, `None` where the memory cannot be read.
fn memory_source() -> Option<path_mode::CallMachineProbe> {
    let limit = memory_limit(OVERRIDE.get().copied().flatten())?;
    Some((process_memory::resident as fn() -> Option<usize>, limit))
}

/// The limit [`install_memory_bound`] installs, given [`MEMORY_LIMIT_ENV`]'s bytes: those, else
/// the computed one; `None` where the process's memory cannot be read.
fn memory_limit(bytes: Option<usize>) -> Option<usize> {
    process_memory::resident()?;
    bytes.or_else(process_memory::limit)
}

/// [`MEMORY_LIMIT_ENV`]'s value as a number of bytes, if it is one (and
/// [`COLLECTED_ENTRIES_ENV`]'s as a number of entries).
fn override_bytes(value: &OsStr) -> Option<usize> {
    value.to_str()?.trim().parse().ok()
}

/// The line [`DECISION_LOG`] (or, for a run over a document, [`DOCUMENT_LOG`]) records `event`
/// as.
fn event_line(event: CallMachineEvent) -> String {
    match event {
        CallMachineEvent::Taken => "taken".into(),
        CallMachineEvent::Declined => "declined".into(),
        CallMachineEvent::Compiled => "compiled".into(),
        CallMachineEvent::OverDocument => "document".into(),
        CallMachineEvent::Switched => "switched".into(),
        CallMachineEvent::SwitchEntries(entries) => format!("entries={entries}"),
        CallMachineEvent::GivenBack => "given-back".into(),
        CallMachineEvent::SharedValue => "shared".into(),
        CallMachineEvent::BridgeAsked => "asked".into(),
        CallMachineEvent::LenientRerun => "lenient-rerun".into(),
    }
}

/// Append one decision or compilation to [`DECISION_LOG`], or one run over a document to
/// [`DOCUMENT_LOG`].
fn note_decision(event: CallMachineEvent) {
    let log = match event {
        CallMachineEvent::OverDocument
        | CallMachineEvent::Switched
        | CallMachineEvent::SwitchEntries(_)
        | CallMachineEvent::GivenBack
        | CallMachineEvent::SharedValue
        | CallMachineEvent::BridgeAsked => &DOCUMENT_LOG,
        _ => &DECISION_LOG,
    };
    let Some(path) = log.get() else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let _ = writeln!(file, "{}", event_line(event));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_limit_override_is_a_number_of_bytes_8064() {
        assert_eq!(override_bytes(OsStr::new("268435456")), Some(268435456));
        assert_eq!(override_bytes(OsStr::new(" 1024 ")), Some(1024));
        assert_eq!(override_bytes(OsStr::new("256MiB")), None);
        assert_eq!(override_bytes(OsStr::new("")), None);
    }

    #[test]
    fn the_switch_is_off_only_for_0_7977() {
        assert!(switch_value_on(None));
        assert!(switch_value_on(Some(OsStr::new(""))));
        assert!(!switch_value_on(Some(OsStr::new("0"))));
        assert!(switch_value_on(Some(OsStr::new("1"))));
        assert!(switch_value_on(Some(OsStr::new("yes"))));
    }

    #[test]
    fn each_event_has_its_own_line_7977() {
        assert_eq!(event_line(CallMachineEvent::Taken), "taken");
        assert_eq!(event_line(CallMachineEvent::Declined), "declined");
        assert_eq!(event_line(CallMachineEvent::Compiled), "compiled");
        assert_eq!(event_line(CallMachineEvent::OverDocument), "document");
        assert_eq!(event_line(CallMachineEvent::Switched), "switched");
        assert_eq!(
            event_line(CallMachineEvent::SwitchEntries(65)),
            "entries=65"
        );
        assert_eq!(event_line(CallMachineEvent::GivenBack), "given-back");
        assert_eq!(event_line(CallMachineEvent::LenientRerun), "lenient-rerun");
    }
}
