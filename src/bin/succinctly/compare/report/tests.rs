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
        s.contains(
            "| identity | users-10mb | succinctly | 2000 | 2000 | 1.00x | 1000 | 3000 | > 3.00x |"
        ),
        "{s}"
    );
    assert!(
        s.contains("| identity | users-10mb | jq | 1500 | 1500 | 1.00x | 1200 | 1200 | 1.00x |"),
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
        s.contains("| succinctly | killed (SIGKILL) | n/a | n/a | 2048.0 | 2.00x | n/a | n/a |"),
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
