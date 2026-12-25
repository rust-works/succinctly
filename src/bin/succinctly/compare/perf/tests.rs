use super::*;

fn spec(id: &str, shape: &str, tier: &str) -> InputSpec {
    InputSpec {
        id: id.into(),
        shape: shape.into(),
        tier: tier.into(),
        pattern: shape.into(),
        size: tier.into(),
        seed: 1,
        sha256: String::new(),
        corpus: None,
    }
}

#[test]
fn query_file_parses_and_rejects_bad_rows() {
    let q =
        parse_queries("# c\nlen\t-c\tlength\tusers,wide\t10mb\nstart\t-n\t1\tnone\t1mb\n").unwrap();
    assert_eq!(
        (
            q[0].shapes.len(),
            q[0].max_tier.as_str(),
            q[0].flags.clone()
        ),
        (2, "10mb", vec!["-c".to_string()])
    );
    assert!(parse_queries("a\tb\n").is_err());
    assert!(parse_queries("a\t-\t.\tusers\t5gb\n").is_err());
}

fn args(line: &str, file: Option<&str>) -> Vec<String> {
    args_for(&parse_queries(line).unwrap()[0], file)
}

#[test]
fn the_input_file_follows_the_filter_unless_a_flag_names_it() {
    assert_eq!(
        args("a\t-c\t.\tusers\t1mb\n", Some("u.json")),
        ["-c", ".", "u.json"]
    );
    assert_eq!(
        args(
            "a\t-n --slurpfile d @INPUT@\t$d|length\tusers\t1mb\n",
            Some("u.json")
        ),
        ["-n", "--slurpfile", "d", "u.json", "$d|length"]
    );
    assert_eq!(
        args("a\t-n --arg k v\t$k\tnone\t1mb\n", None),
        ["-n", "--arg", "k", "v", "$k"]
    );
}

#[test]
fn files_n_passes_the_input_that_many_times_and_is_not_a_flag() {
    assert_eq!(
        args("a\t-c @files=3\t.id\tndjson\t1mb\n", Some("n.json")),
        ["-c", ".id", "n.json", "n.json", "n.json"]
    );
}

#[test]
fn a_placeholder_needs_an_input_and_a_sane_count() {
    assert!(parse_queries("a\t-n @INPUT@\t.\tnone\t1mb\n").is_err());
    assert!(parse_queries("a\t@files=2\t.\tnone\t1mb\n").is_err());
    assert!(parse_queries("a\t@files=0\t.\tusers\t1mb\n").is_err());
    assert!(parse_queries("a\t@files=17\t.\tusers\t1mb\n").is_err());
    assert!(parse_queries("a\t@files=x\t.\tusers\t1mb\n").is_err());
    assert!(parse_queries("a\t@files=16\t.\tusers\t1mb\n").is_ok());
    assert!(parse_queries("a\t-n @INPUT@ @files=2\t.\tusers\t1mb\n").is_err());
}

#[test]
fn stdin_is_a_pseudo_flag_that_drops_the_file_argument() {
    let q = parse_queries("a_stdin\t-c @stdin\t.\tusers\t1mb\n").unwrap();
    assert!(q[0].stdin);
    assert_eq!(
        q[0].flags,
        ["-c"],
        "the pseudo-flag is not passed to the tool"
    );
    assert_eq!(args_for(&q[0], Some("u.json")), ["-c", "."]);
    // Alone, it leaves no flags at all.
    let q = parse_queries("a_stdin\t@stdin\t.\tusers\t1mb\n").unwrap();
    assert_eq!(args_for(&q[0], Some("u.json")), ["."]);
    // A file row is not a stdin row.
    let q = parse_queries("a\t-c\t.\tusers\t1mb\n").unwrap();
    assert!(!q[0].stdin);
}

#[test]
fn a_stdin_row_must_have_an_input_to_pipe_and_name_its_twin() {
    assert!(parse_queries("a_stdin\t-n @stdin\t1\tnone\t1mb\n").is_err());
    assert!(parse_queries("a_stdin\t@stdin @INPUT@\t.\tusers\t1mb\n").is_err());
    assert!(parse_queries("a_stdin\t@stdin @files=2\t.\tusers\t1mb\n").is_err());
    assert!(
        parse_queries("a\t@stdin\t.\tusers\t1mb\n").is_err(),
        "the id ends with _stdin, so the report can find the file row"
    );
    assert!(
        parse_queries("a_stdin\t-c\t.\tusers\t1mb\n").is_err(),
        "a _stdin id without the flag would be a file row the report never pairs"
    );
}

/// Every stdin row has a file-route twin with the same flags, filter, shapes and cap, or the
/// side-by-side table compares two different programs.
#[test]
fn every_checked_in_stdin_row_has_a_file_twin_that_runs_the_same_program() {
    let qs = parse_queries(include_str!(
        "../../../../../comparison/jq/queries/perf.tsv"
    ))
    .unwrap();
    let piped: Vec<&PerfQuery> = qs.iter().filter(|q| q.stdin).collect();
    assert!(piped.len() >= 6, "the issue's six rows");
    for p in piped {
        let twin_id = p.id.strip_suffix(STDIN_SUFFIX).unwrap();
        let twin = qs
            .iter()
            .find(|q| q.id == twin_id)
            .unwrap_or_else(|| panic!("{} has no file twin {twin_id}", p.id));
        assert!(!twin.stdin);
        assert_eq!(
            (&twin.flags, &twin.filter),
            (&p.flags, &p.filter),
            "{}",
            p.id
        );
        for shape in &p.shapes {
            assert!(twin.shapes.contains(shape), "{twin_id} lacks shape {shape}");
        }
        assert!(
            tier_rank(&p.max_tier) <= tier_rank(&twin.max_tier),
            "{} runs a tier its twin does not",
            p.id
        );
    }
}

/// #7275: `users_seq_output` keeps the plain `users` shape the committed runs measured it on
/// (no RS byte, so `--seq` reads no record and neither tool writes one), and
/// `users_seq_records` is the same program over the RS-framed twin, the row that writes its
/// records. Pointing the first at the framed shape would make it another measurement under an
/// id the committed reports already quote.
#[test]
fn the_seq_rows_over_the_users_document_differ_only_in_the_rs_frame() {
    let qs = parse_queries(include_str!(
        "../../../../../comparison/jq/queries/perf.tsv"
    ))
    .unwrap();
    let row = |id: &str| qs.iter().find(|q| q.id == id).expect(id);
    let (discard, records) = (row("users_seq_output"), row("users_seq_records"));
    assert_eq!(discard.shapes, ["users"]);
    assert_eq!(records.shapes, ["users-seq"]);
    assert_eq!(
        (&discard.flags, &discard.filter, &discard.max_tier),
        (&records.flags, &records.filter, &records.max_tier)
    );
    assert!(records.flags.iter().any(|f| f == "--seq"));
    let (m, _) = super::super::manifest::Manifest::parse(include_str!(
        "../../../../../comparison/jq/manifest.toml"
    ))
    .unwrap();
    for framed in m.inputs.iter().filter(|i| i.shape == "users-seq") {
        assert_eq!(framed.pattern, "users-seq");
        let plain = m
            .inputs
            .iter()
            .find(|i| i.shape == "users" && i.tier == framed.tier)
            .expect("a plain twin at the same tier");
        assert_eq!((&plain.size, plain.seed), (&framed.size, framed.seed));
        assert_ne!(plain.sha256, framed.sha256);
    }
}

#[test]
fn checked_in_queries_parse_and_name_known_shapes() {
    let text = include_str!("../../../../../comparison/jq/queries/perf.tsv");
    let qs = parse_queries(text).unwrap();
    assert!(qs.len() >= 25);
    // A shape no input has would run no row and say nothing (#5552): the shapes are the
    // manifest's own, so a corpus file added there is not also listed here.
    let (m, _) = super::super::manifest::Manifest::parse(include_str!(
        "../../../../../comparison/jq/manifest.toml"
    ))
    .unwrap();
    for s in qs.iter().flat_map(|q| &q.shapes) {
        assert!(
            s == "none" || m.inputs.iter().any(|i| &i.shape == s),
            "no input has shape {s}"
        );
    }
    // And the other way: an input no query uses is dead weight in the manifest.
    for i in &m.inputs {
        assert!(
            qs.iter().any(|q| q.shapes.contains(&i.shape)),
            "no query uses {}",
            i.id
        );
    }
}

fn corpus_spec(file: &str, content: &[u8]) -> InputSpec {
    InputSpec {
        id: "c".into(),
        shape: "corpus-c".into(),
        tier: "1mb".into(),
        pattern: String::new(),
        size: String::new(),
        seed: 0,
        sha256: sha256_hex(content),
        corpus: Some(file.into()),
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("compare-perf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A corpus input is copied from the seed or the fetched tree (the seed first), checked
/// against its pin, and refused when the file changed or is missing.
#[test]
fn a_corpus_input_is_copied_from_the_seed_or_the_fetch_and_checked_against_its_pin() {
    let root = scratch("corpus");
    let out = root.join("out");
    let spec = corpus_spec("json/x/a.json", b"{\"a\":1}\n");
    let gen = Path::new("/nonexistent/generator");
    assert!(!available(&root, &spec));
    let err = ensure_input(&root, gen, &out, &spec)
        .unwrap_err()
        .to_string();
    assert!(err.contains("sync-bench-corpus.sh"), "{err}");

    let fetched = root.join("data/bench/corpus/json/x");
    std::fs::create_dir_all(&fetched).unwrap();
    std::fs::write(fetched.join("a.json"), b"{\"a\":1}\n").unwrap();
    assert!(available(&root, &spec));
    let path = ensure_input(&root, gen, &out, &spec).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"a\":1}\n");

    // A stale copy from an earlier run is replaced, not judged.
    std::fs::write(&path, b"stale").unwrap();
    ensure_input(&root, gen, &out, &spec).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"a\":1}\n");

    // The seed wins over the fetch, and a file that differs from the pin is refused.
    let seed = root.join("tests/data/bench-corpus/seed/json/x");
    std::fs::create_dir_all(&seed).unwrap();
    std::fs::write(seed.join("a.json"), b"{\"a\":2}\n").unwrap();
    assert_eq!(
        corpus_source(&root, &spec).unwrap(),
        seed.join("a.json"),
        "the vendored seed is the first candidate"
    );
    std::fs::remove_file(&path).unwrap();
    let err = ensure_input(&root, gen, &out, &spec)
        .unwrap_err()
        .to_string();
    assert!(err.contains("manifest pins"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_instruction_count_is_read_from_cachegrinds_log() {
    let log = "==12== Cachegrind, a high-precision tracing profiler\n\
                   ==12== \n==12== I   refs:      1,234,567\n";
    assert_eq!(parse_ir(log), Some(1_234_567));
    assert_eq!(parse_ir("==12== I refs: 5"), None);
    assert_eq!(parse_ir("no counts here"), None);
    assert_eq!(parse_ir("==1== I   refs:      x"), None);
}

/// A stand-in `valgrind` that writes the log it is asked for: the run's arguments, working
/// directory and failure handling are the harness's, not valgrind's.
#[cfg(unix)]
#[test]
fn a_failed_or_silent_valgrind_gives_no_count() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("valgrind");
    let stub = |name: &str, body: &str| {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    let log = r#"for a in "$@"; do case $a in --log-file=*) f=${a#--log-file=};; esac; done"#;
    let tool = Tool {
        name: "jq-1.7.1 (control)".into(),
        program: "true".into(),
        prefix: vec![],
    };
    // A stub written a moment ago can fail to exec with ETXTBSY: another test's `fork` in
    // this binary inherits the stub's write descriptor until that child's own `exec` closes
    // it (#5970). `ir_once` reports the failed spawn as no count, so a stub expected to
    // count is run again; a rename into place would not help, the inode is the same.
    let counted = |valgrind: &Path| {
        let mut got = None;
        for _ in 0..100 {
            got = ir_once(valgrind, &tool, &[], &dir, None);
            if got.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        got
    };
    let ok = stub(
        "ok",
        &format!("{log}\necho '==1== I   refs:      42' > \"$f\""),
    );
    assert_eq!(counted(&ok), Some(42));
    // The traced program's own non-zero exit passes through valgrind; its count is valid.
    let failing = stub(
        "failing",
        &format!("{log}\necho '==1== I   refs:      42' > \"$f\"\nexit 1"),
    );
    assert_eq!(counted(&failing), Some(42));
    let silent = stub("silent", "exit 0");
    assert_eq!(ir_once(&silent, &tool, &[], &dir, None), None);
    assert_eq!(ir_once(&dir.join("absent"), &tool, &[], &dir, None), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_generated_input_is_always_available() {
    assert!(available(
        Path::new("/nonexistent"),
        &spec("u", "users", "1mb")
    ));
}

#[test]
fn plan_respects_the_run_tier_and_each_query_cap() {
    let inputs = [
        spec("u1", "users", "1mb"),
        spec("u10", "users", "10mb"),
        spec("u100", "users", "100mb"),
    ];
    let qs = parse_queries("a\t-\t.\tusers\t10mb\nb\t-\t.\tusers\t100mb\nc\t-n\t1\tnone\t1mb\n")
        .unwrap();
    let ids = |top: &str| -> Vec<String> {
        plan(&qs, &inputs, top)
            .iter()
            .map(|(q, i)| format!("{}@{}", q.id, i.map_or("none", |i| i.id.as_str())))
            .collect()
    };
    assert_eq!(ids("1mb"), ["a@u1", "b@u1", "c@none"]);
    assert_eq!(
        ids("100mb"),
        ["a@u1", "a@u10", "b@u1", "b@u10", "b@u100", "c@none"]
    );
}

#[test]
fn rss_is_read_from_both_time_formats() {
    assert_eq!(
        parse_rss_kb("  1234567  maximum resident set size\n"),
        Some(1205)
    );
    assert_eq!(
        parse_rss_kb("\tMaximum resident set size (kbytes): 4321\n"),
        Some(4321)
    );
    assert_eq!(parse_rss_kb("nothing"), None);
}

#[test]
fn private_memory_is_read_from_both_platforms() {
    assert_eq!(
        parse_footprint_kb(
            "  1294336  maximum resident set size\n   999640  peak memory footprint\n"
        ),
        Some(976)
    );
    assert_eq!(
        parse_footprint_kb("  1294336  maximum resident set size\n"),
        None
    );
    let status = "Name:\tjq\nVmRSS:\t   3616 kB\nRssAnon:\t     840 kB\nRssFile:\t    2776 kB\n";
    assert_eq!(parse_rss_anon_kb(status), Some(840));
    // A zombie's status has no Rss lines once its address space is gone.
    assert_eq!(parse_rss_anon_kb("Name:\tjq\nState:\tZ (zombie)\n"), None);
}

/// A process that holds a known amount of anonymous memory must read at least that
/// much, and far less than its mapped file pages would add up to.
#[cfg(target_os = "linux")]
#[test]
fn private_memory_of_a_running_process_is_sampled() {
    let tool = Tool {
        name: "python3".into(),
        program: "python3".into(),
        prefix: vec![],
    };
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 not found; skipping");
        return;
    }
    let args = vec![
        "-c".to_string(),
        "import time; b = bytearray(64 * 1024 * 1024); b[::4096] = b'x' * len(b[::4096]); time.sleep(0.5)"
            .to_string(),
    ];
    let kb = private_once(&tool, &args, Path::new("."), None, None).expect("sampled");
    assert!(kb >= 60 * 1024, "{kb} KiB");
}

#[test]
fn only_a_slow_row_is_topped_up_and_the_extra_time_is_capped() {
    let quick = vec![vec![2.0; 3], vec![3.0; 3]];
    assert_eq!(
        extra_reps(&quick, 3),
        0,
        "a row under the threshold is left alone"
    );
    let slow = vec![vec![40.0; 3], vec![50.0; 3]];
    assert_eq!(extra_reps(&slow, 3), SLOW_ROW_REPS - 3);
    assert_eq!(extra_reps(&slow, SLOW_ROW_REPS), 0, "already at the target");
    let huge = vec![vec![4_000.0; 3], vec![5_000.0; 3]];
    assert_eq!(
        extra_reps(&huge, 3),
        3,
        "the budget bounds a multi-second row"
    );
    let slower = vec![vec![40_000.0; 3], vec![50_000.0; 3]];
    assert_eq!(extra_reps(&slower, 3), 0);
}

/// One slow tool is enough: the row's figure is dominated by that tool's noise.
#[test]
fn a_single_slow_tool_tops_the_row_up() {
    let mixed = vec![vec![1.0; 3], vec![30.0; 3]];
    assert!(extra_reps(&mixed, 3) > 0);
}

#[test]
fn a_slow_row_runs_the_topped_up_repetitions() {
    let q = parse_queries("q\t-\tx\tnone\t1mb\n").unwrap().remove(0);
    let slow = sh("slow", "sleep 0.02");
    let row = run_row(&[slow.clone(), slow], &q, None, Path::new("."), 3).unwrap();
    assert_eq!(row.reps, SLOW_ROW_REPS);
    assert!(row
        .tools
        .iter()
        .all(|t| t.stats.as_ref().unwrap().n == SLOW_ROW_REPS));
    assert!(
        row.ratio_from_min,
        "a slow row's ratios come from the minimum"
    );
}

/// Fast or slow is a comparison with the threshold, so a threshold no spawn can exceed makes the
/// row fast whatever the host's load (#5931: spawning `sh` took over 15 ms at load average 25
/// and the row was topped up to 21 repetitions). The real 15 ms threshold is pinned against fixed
/// timings by `only_a_slow_row_is_topped_up_and_the_extra_time_is_capped`.
#[test]
fn a_fast_row_keeps_the_requested_repetitions() {
    let q = parse_queries("q\t-\tx\tnone\t1mb\n").unwrap().remove(0);
    let t = sh("t", ":");
    let row = run_row_over(&[t.clone(), t], &q, None, Path::new("."), 3, None, f64::MAX).unwrap();
    assert_eq!(row.reps, 3);
    assert!(!row.ratio_from_min, "a fast row keeps the median ratio");
    assert!(row.tools.iter().all(|t| t.stats.as_ref().unwrap().n == 3));
}

/// The bytes arrive whole through the pipe, however much the pipe buffer holds (a pipe holds
/// 64 KiB on Linux, so 1 MiB needs the writer to run beside the reader), and a tool that
/// never reads does not hang the writer.
#[cfg(unix)]
#[test]
fn a_fed_run_delivers_every_byte_and_a_tool_that_stops_reading_does_not_hang() {
    let dir = scratch("feed");
    let bytes: Vec<u8> = (0..1_048_576u32).map(|i| (i % 251) as u8).collect();
    let out = dir.join("got");
    let cat = sh("cat", "cat > \"$1\"");
    time_once(
        &cat,
        &[out.display().to_string()],
        &dir,
        Some(bytes.as_slice()),
    )
    .unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), bytes);
    // The untimed memory run reads it too: `/usr/bin/time` passes its stdin on.
    std::fs::remove_file(&out).unwrap();
    let report = time_report(
        &cat,
        &[out.display().to_string()],
        &dir,
        Some(bytes.as_slice()),
    );
    assert!(report.is_some());
    assert_eq!(std::fs::read(&out).unwrap(), bytes);
    let quitter = sh("true", ":");
    time_once(&quitter, &[], &dir, Some(bytes.as_slice())).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stdin row's every run, the gate's included, gives the tool a pipe and the whole input:
/// a tool that finds a regular file or a short read on fd 0 records it in a marker file.
#[cfg(unix)]
#[test]
fn a_stdin_row_pipes_the_input_through_every_kind_of_run() {
    let dir = scratch("stdin-row");
    let input = b"{\"users\":[1,2,3]}\n".repeat(50_000);
    std::fs::write(dir.join("u.json"), &input).unwrap();
    let marker = dir.join("marker");
    let script = format!(
        "[ -p /dev/stdin ] || echo notpipe >> {m}; n=$(wc -c); [ \"$n\" -eq {len} ] || echo short >> {m}; echo \"$n\"",
        m = marker.display(),
        len = input.len()
    );
    let tool = sh("t", &script);
    let q = parse_queries("t_stdin\t@stdin\tx\tusers\t1mb\n")
        .unwrap()
        .remove(0);
    let row = run_row_over(
        &[tool.clone(), tool],
        &q,
        Some(&spec("u", "users", "1mb")),
        &dir,
        3,
        None,
        f64::MAX,
    )
    .unwrap();
    assert_eq!(row.gate, Gate::Match);
    assert!(row.speedup_primary.is_some());
    assert!(
        !marker.exists(),
        "{}",
        std::fs::read_to_string(&marker).unwrap_or_default()
    );
    // The same row as a file row names the file and pipes nothing.
    let file_q = parse_queries("t\t-\tx\tusers\t1mb\n").unwrap().remove(0);
    let sniff = sh("t", "[ -p /dev/stdin ] && echo piped; echo \"$2\"");
    let row = run_row_over(
        &[sniff.clone(), sniff],
        &file_q,
        Some(&spec("u", "users", "1mb")),
        &dir,
        1,
        None,
        f64::MAX,
    )
    .unwrap();
    assert_eq!(row.gate, Gate::Match);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The injected threshold is the only thing that decides: the same timings are fast over one
/// threshold and slow over another.
#[test]
fn the_slow_row_threshold_can_be_named_by_the_caller() {
    let samples = vec![vec![40.0; 3], vec![50.0; 3]];
    assert!(is_slow(&samples));
    assert!(is_slow_over(&samples, SLOW_ROW_MS));
    assert!(!is_slow_over(&samples, 60.0));
    assert_eq!(extra_reps_over(&samples, 3, 60.0), 0);
    assert_eq!(extra_reps_over(&samples, 3, SLOW_ROW_MS), SLOW_ROW_REPS - 3);
}

#[test]
fn cv_is_zero_for_constant_samples_and_positive_otherwise() {
    assert_eq!(cv_pct(&[2.0, 2.0, 2.0]), 0.0);
    assert!(cv_pct(&[1.0, 2.0, 3.0]) > 40.0);
}

fn sh(name: &str, script: &str) -> Tool {
    Tool {
        name: name.into(),
        program: "sh".into(),
        prefix: vec!["-c".into(), script.into(), "sh".into()],
    }
}

/// The gate must be able to fail: a subject that prints something else is
/// a correctness row with no timing and no speedup.
#[test]
fn a_differing_subject_is_untimed() {
    let q = parse_queries("q\t-\tx\tnone\t1mb\n").unwrap().remove(0);
    let ok = sh("ref", "echo 1");
    let bad = sh("sub", "echo 2");
    let row = run_row(&[bad, ok.clone(), ok], &q, None, Path::new("."), 3).unwrap();
    assert_eq!(
        (row.gate, row.gate_secondary),
        (Gate::Differs, Some(Gate::Differs))
    );
    assert!(row.tools.is_empty() && row.speedup_primary.is_none());
}

#[test]
fn a_matching_row_is_timed_against_both_references() {
    let q = parse_queries("q\t-\tx\tnone\t1mb\n").unwrap().remove(0);
    let t = sh("t", "echo 1");
    let row = run_row(&[t.clone(), t.clone(), t], &q, None, Path::new("."), 3).unwrap();
    assert_eq!(row.gate, Gate::Match);
    assert_eq!(row.tools.len(), 3);
    assert!(
        row.speedup_primary.is_some()
            && row.speedup_secondary.is_some()
            && row.secondary_over_primary.is_some()
    );
}

/// `--write-docs` is refused when the plan would drop a fetched-corpus row, naming the file
/// and the script that fetches it, while the plan a plain run uses still drops the row and
/// keeps going (#7077). A generated input and a `none` row never count as missing.
#[test]
fn write_docs_refuses_a_plan_that_drops_corpus_rows_and_a_plain_run_keeps_the_note() {
    let root = scratch("require-corpus");
    let qs = parse_queries("a\t-\t.\tcorpus-c\t1mb\ns\t-\t.\tnone\t1mb\n").unwrap();
    let inputs = [corpus_spec("json/x/a.json", b"{}\n")];

    let err = require_corpus(&root, &qs, &inputs, "1mb")
        .unwrap_err()
        .to_string();
    assert!(err.contains("before measuring anything"), "{err}");
    assert!(err.contains("json/x/a.json"), "{err}");
    assert!(err.contains("1 perf row(s)"), "{err}");
    assert!(err.contains("scripts/sync-bench-corpus.sh"), "{err}");

    // The plan the run itself times: the corpus row is dropped, the `none` row stays.
    let (planned, dropped) = split_available(&root, &qs, &inputs, "1mb");
    assert_eq!(
        (planned.len(), dropped.len()),
        (1, 1),
        "a run without --write-docs still drops the row and goes on"
    );
    assert_eq!(dropped[0].0.id, "a");

    // A row above the top tier is not planned, so its missing file is not this run's.
    let big = [InputSpec {
        tier: "100mb".into(),
        ..corpus_spec("json/x/a.json", b"{}\n")
    }];
    assert!(require_corpus(&root, &qs, &big, "1mb").is_ok());

    // Once the file is on the machine the same plan is accepted and drops nothing.
    let fetched = root.join("data/bench/corpus/json/x");
    std::fs::create_dir_all(&fetched).unwrap();
    std::fs::write(fetched.join("a.json"), b"{}\n").unwrap();
    assert!(require_corpus(&root, &qs, &inputs, "1mb").is_ok());
    assert!(split_available(&root, &qs, &inputs, "1mb").1.is_empty());
}

#[test]
fn the_top_tier_follows_full_and_huge() {
    assert_eq!(top_tier(false, false), "1mb");
    assert_eq!(top_tier(false, true), "1mb");
    assert_eq!(top_tier(true, false), "100mb");
    assert_eq!(top_tier(true, true), HUGE_TIER);
}

/// A reference that prints differently from the other reference gets no
/// secondary speedup, yet the primary row still times.
#[test]
fn a_secondary_that_disagrees_gets_no_secondary_figure() {
    let q = parse_queries("q\t-\tx\tnone\t1mb\n").unwrap().remove(0);
    let (a, b) = (sh("a", "echo 1"), sh("b", "echo 2"));
    let row = run_row(&[a.clone(), a, b], &q, None, Path::new("."), 3).unwrap();
    assert_eq!(
        (row.gate, row.gate_secondary),
        (Gate::Match, Some(Gate::Differs))
    );
    assert!(
        row.speedup_primary.is_some()
            && row.speedup_secondary.is_none()
            && row.secondary_over_primary.is_none()
    );
}

/// The opt-in tier is reached only by naming it: a `1gb` cap does not make a row run under
/// `--full`'s `100mb` top (#6915).
#[test]
fn the_one_gigabyte_tier_runs_only_when_it_is_the_top_tier() {
    let qs = parse_queries("a\t-\t.\tusers\t1gb\nb\t-\t.\tusers\t100mb\n").unwrap();
    let inputs = [
        spec("u100", "users", "100mb"),
        spec("u1g", "users", HUGE_TIER),
    ];
    let ids = |top: &str| -> Vec<String> {
        plan(&qs, &inputs, top)
            .iter()
            .map(|(q, i)| format!("{}@{}", q.id, i.map_or("none", |i| i.id.as_str())))
            .collect()
    };
    assert_eq!(ids("100mb"), ["a@u100", "b@u100"]);
    assert_eq!(ids(HUGE_TIER), ["a@u100", "a@u1g", "b@u100"]);
    assert!(parse_queries("a\t-\t.\tusers\t1tb\n").is_err());
}

/// The six rows #6915 names are the ones capped at `1gb`, and each has a `1gb` input to run
/// on: a row capped there with no input would run nothing and say nothing.
#[test]
fn the_checked_in_one_gigabyte_rows_are_the_six_the_issue_names_and_each_has_an_input() {
    let qs = parse_queries(include_str!(
        "../../../../../comparison/jq/queries/perf.tsv"
    ))
    .unwrap();
    let (m, _) = super::super::manifest::Manifest::parse(include_str!(
        "../../../../../comparison/jq/manifest.toml"
    ))
    .unwrap();
    let mut capped: Vec<&str> = qs
        .iter()
        .filter(|q| q.max_tier == HUGE_TIER)
        .map(|q| q.id.as_str())
        .collect();
    capped.sort_unstable();
    assert_eq!(
        capped,
        [
            "identity",
            "identity_compact",
            "ndjson_field",
            "ndjson_inputs_first",
            "ndjson_inputs_reduce",
            "users_first_early_exit"
        ]
    );
    let planned = plan(&qs, &m.inputs, HUGE_TIER);
    for id in &capped {
        assert!(
            planned
                .iter()
                .any(|(q, i)| q.id == *id && i.is_some_and(|i| i.tier == HUGE_TIER)),
            "{id} has no 1gb input"
        );
    }
    // And nothing else reaches it: a plain `--full` plans no 1gb row.
    assert!(plan(&qs, &m.inputs, "100mb")
        .iter()
        .all(|(_, i)| i.is_none_or(|i| i.tier != HUGE_TIER)));
    for i in m.inputs.iter().filter(|i| i.tier == HUGE_TIER) {
        assert_eq!(i.sha256.len(), 64, "{} is pinned", i.id);
    }
}

fn huge_setup(name: &str) -> (PathBuf, PerfQuery, InputSpec) {
    let dir = scratch(name);
    std::fs::write(dir.join("u.json"), b"{\"users\":[]}\n").unwrap();
    let q = parse_queries("q\t-\tx\tusers\t1gb\n").unwrap().remove(0);
    (dir, q, spec("u", "users", HUGE_TIER))
}

/// A 1 GB row that runs cleanly is timed like any other, and records how each tool ended
/// and how big the input was; a smaller row records neither, so its json is unchanged.
#[cfg(unix)]
#[test]
fn a_clean_huge_row_records_exit_status_and_input_size_and_a_small_row_does_not() {
    let (dir, q, input) = huge_setup("huge-clean");
    let t = sh("t", "echo ok");
    let row = run_row_over(
        &[t.clone(), t.clone()],
        &q,
        Some(&input),
        &dir,
        3,
        None,
        f64::MAX,
    )
    .unwrap();
    assert_eq!(row.gate, Gate::Match);
    assert_eq!(row.input_bytes, Some(13));
    let clean = RunEnd {
        exit: Some(0),
        signal: None,
        timed_out: false,
    };
    for tr in &row.tools {
        assert_eq!(tr.end.as_ref(), Some(&clean));
        assert_eq!(tr.stats.as_ref().unwrap().n, 3, "three timed runs");
    }
    // The same program on a 1 MB input leaves both fields out of the json.
    let small = run_row_over(
        &[t.clone(), t],
        &q,
        Some(&spec("u", "users", "1mb")),
        &dir,
        3,
        None,
        f64::MAX,
    )
    .unwrap();
    assert!(small.input_bytes.is_none() && small.tools.iter().all(|t| t.end.is_none()));
    let json = serde_json::to_value(&small).unwrap();
    assert!(json.get("input_bytes").is_none());
    assert!(json["tools"][0].get("end").is_none());
    // And a clean end omits its optional keys.
    assert_eq!(
        serde_json::to_value(&clean).unwrap(),
        serde_json::json!({"exit": 0})
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A subject the kernel killed is a result on a 1 GB row: the row is `Incomplete`, untimed,
/// with the signal, the reference's clean exit and a peak-memory entry for each tool.
#[cfg(unix)]
#[test]
fn a_tool_killed_on_a_huge_row_is_an_incomplete_row_with_its_signal() {
    let (dir, q, input) = huge_setup("huge-killed");
    let row = run_row_over(
        &[sh("sub", "kill -9 $$"), sh("ref", "echo ok")],
        &q,
        Some(&input),
        &dir,
        3,
        None,
        f64::MAX,
    )
    .unwrap();
    assert_eq!(row.gate, Gate::Incomplete);
    assert!(row.speedup_primary.is_none() && row.reps == 0);
    assert_eq!(row.tools.len(), 2, "both tools are listed");
    let (s, r) = (
        row.tools[0].end.as_ref().unwrap(),
        row.tools[1].end.as_ref().unwrap(),
    );
    assert_eq!((s.signal, s.exit, s.killed()), (Some(9), None, true));
    assert_eq!((r.signal, r.exit, r.killed()), (None, Some(0), false));
    assert!(row.tools.iter().all(|t| t.stats.is_none()));
    // The same kill on a 1 MB row is an output difference, as it always was.
    let small = run_row_over(
        &[sh("sub", "kill -9 $$"), sh("ref", "echo ok")],
        &q,
        Some(&spec("u", "users", "1mb")),
        &dir,
        3,
        None,
        f64::MAX,
    )
    .unwrap();
    assert_eq!(small.gate, Gate::Differs);
    assert!(small.tools.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A 1 GB tool past the deadline is recorded as having run past it, where a smaller row's
/// deadline still aborts the run.
#[cfg(unix)]
#[test]
fn a_huge_row_records_a_deadline_where_a_small_row_aborts() {
    let (dir, q, input) = huge_setup("huge-deadline");
    let slow = || sh("slow", "sleep 5");
    let ok = || sh("ref", "echo ok");
    let short = std::time::Duration::from_millis(200);
    let row = run_row_bounded(
        &[slow(), ok()],
        &q,
        Some(&input),
        &dir,
        3,
        None,
        f64::MAX,
        short,
    )
    .unwrap();
    assert_eq!(row.gate, Gate::Incomplete);
    let end = row.tools[0].end.as_ref().unwrap();
    assert!(end.timed_out && end.killed() && end.exit.is_none());
    let err = run_row_bounded(
        &[slow(), ok()],
        &q,
        Some(&spec("u", "users", "1mb")),
        &dir,
        3,
        None,
        f64::MAX,
        short,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("did not finish"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A refusal is a result too: both tools finished but exited differently, so the row stays a
/// correctness row, and on a 1 GB row it still lists each tool's exit status.
#[cfg(unix)]
#[test]
fn a_refusal_on_a_huge_row_keeps_its_exit_status() {
    let (dir, q, input) = huge_setup("huge-refusal");
    let row = run_row_over(
        &[sh("sub", "exit 5"), sh("ref", "echo ok")],
        &q,
        Some(&input),
        &dir,
        3,
        None,
        f64::MAX,
    )
    .unwrap();
    assert_eq!(row.gate, Gate::Differs);
    assert!(row.speedup_primary.is_none());
    let exits: Vec<Option<i32>> = row
        .tools
        .iter()
        .map(|t| t.end.as_ref().unwrap().exit)
        .collect();
    assert_eq!(exits, [Some(5), Some(0)]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tool the gate run saw finish, but that is killed in a later timed repetition, voids the
/// row: a truncated run must not enter the samples as a time (#6915).
#[cfg(unix)]
#[test]
fn a_tool_killed_in_a_timed_repetition_of_a_huge_row_makes_it_incomplete() {
    let (dir, q, input) = huge_setup("huge-drift");
    // The gate run is call 0; the third call onwards is killed.
    let flaky = sh(
        "flaky",
        "n=$(cat count 2>/dev/null || echo 0); echo $((n+1)) > count; [ \"$n\" -ge 2 ] && kill -9 $$; echo ok",
    );
    let row = run_row_over(
        &[flaky, sh("ref", "echo ok")],
        &q,
        Some(&input),
        &dir,
        3,
        None,
        f64::MAX,
    )
    .unwrap();
    assert_eq!(row.gate, Gate::Incomplete);
    assert!(row.speedup_primary.is_none() && row.tools.iter().all(|t| t.stats.is_none()));
    assert_eq!(row.tools[0].end.as_ref().unwrap().signal, Some(9));
    assert!(row.subject_unfinished_alone());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A secondary reference killed at the gate is not timed three more times, and the row keeps
/// its primary comparison; it is listed untimed with its signal.
#[cfg(unix)]
#[test]
fn a_secondary_killed_on_a_huge_row_is_listed_untimed_and_the_primary_row_still_times() {
    let (dir, q, input) = huge_setup("huge-secondary");
    let (a, b) = (sh("sub", "echo ok"), sh("ref", "echo ok"));
    let row = run_row_over(
        &[a, b, sh("sec", "kill -9 $$")],
        &q,
        Some(&input),
        &dir,
        3,
        None,
        f64::MAX,
    )
    .unwrap();
    assert_eq!(
        (row.gate, row.gate_secondary),
        (Gate::Match, Some(Gate::Incomplete))
    );
    assert!(row.speedup_primary.is_some() && row.speedup_secondary.is_none());
    assert_eq!(row.tools.len(), 3);
    assert!(row.tools[0].stats.is_some() && row.tools[1].stats.is_some());
    assert!(row.tools[2].stats.is_none());
    assert_eq!(row.tools[2].end.as_ref().unwrap().signal, Some(9));
    assert!(
        !row.subject_unfinished_alone(),
        "the row itself is complete"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A subject that did not finish is a divergence only when the reference did.
#[test]
fn only_a_subject_that_alone_did_not_finish_is_a_divergence() {
    let end = |exit, signal| {
        Some(RunEnd {
            exit,
            signal,
            timed_out: false,
        })
    };
    let tool = |end| ToolResult {
        tool: "t".into(),
        stats: None,
        cv_pct: None,
        peak_rss_kb: None,
        private_kb: None,
        instructions: None,
        end,
    };
    let row = |s, r| PerfRow {
        query: "q".into(),
        input: "i".into(),
        tier: "1gb".into(),
        gate: Gate::Incomplete,
        gate_secondary: None,
        tools: vec![tool(s), tool(r)],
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
    assert!(row(end(None, Some(9)), end(Some(0), None)).subject_unfinished_alone());
    assert!(!row(end(Some(0), None), end(None, Some(9))).subject_unfinished_alone());
    assert!(!row(end(None, Some(9)), end(None, Some(9))).subject_unfinished_alone());
    let mut complete = row(end(Some(0), None), end(Some(0), None));
    complete.gate = Gate::Match;
    assert!(!complete.subject_unfinished_alone());
}

/// An input is hashed in pieces, and the hash is the one of the whole file.
#[test]
fn a_file_hashed_in_pieces_has_the_hash_of_its_bytes() {
    let dir = scratch("sha-file");
    let bytes: Vec<u8> = (0..3_000_017u32).map(|i| (i % 253) as u8).collect();
    std::fs::write(dir.join("f"), &bytes).unwrap();
    assert_eq!(sha256_file(&dir.join("f")).unwrap(), sha256_hex(&bytes));
    assert!(sha256_file(&dir.join("absent")).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
