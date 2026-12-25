use super::*;

/// #5634: the evaluation thread tries its full stack first, then each half down to the floor,
/// and never a size below it.
#[test]
fn test_eval_stack_sizes_halve_from_the_full_stack_to_the_floor_5634() {
    const MIB: usize = 1024 * 1024;
    assert_eq!(
        eval_stack_sizes(256 * MIB, MIN_EVAL_STACK_SIZE).collect::<Vec<_>>(),
        [256 * MIB, 128 * MIB, 64 * MIB, 32 * MIB, 16 * MIB]
    );
    // Not a power-of-two multiple of the floor: the last size is the last one at or above it.
    assert_eq!(
        eval_stack_sizes(100 * MIB, 16 * MIB).collect::<Vec<_>>(),
        [100 * MIB, 50 * MIB, 25 * MIB]
    );
    // A start below the floor is still tried, once.
    assert_eq!(
        eval_stack_sizes(8 * MIB, 16 * MIB).collect::<Vec<_>>(),
        [8 * MIB]
    );
}

/// #5634: a capped address space starts the stack at a quarter of the cap, never above the
/// full stack nor below the floor; an uncapped one starts at the full stack.
#[test]
fn test_eval_stack_start_follows_the_address_space_cap_5634() {
    const MIB: usize = 1024 * 1024;
    let max = 256 * MIB;
    assert_eq!(eval_stack_start(max, None), max);
    assert_eq!(eval_stack_start(max, Some(4096 * MIB)), max);
    assert_eq!(eval_stack_start(max, Some(512 * MIB)), 128 * MIB);
    assert_eq!(eval_stack_start(max, Some(64 * MIB)), MIN_EVAL_STACK_SIZE);
    assert_eq!(eval_stack_start(max, Some(MIB)), MIN_EVAL_STACK_SIZE);
    // A full stack already below the floor is never raised above itself.
    assert_eq!(eval_stack_start(8 * MIB, Some(MIB)), 8 * MIB);
}

/// The cap the test process itself runs under is read without failing.
#[test]
fn test_address_space_cap_reads_the_process_limit_5634() {
    let _ = address_space::cap();
}

/// Guardrail for #1150: every `JqCommand`/`YqCommand` flag that can
/// take more than one value per occurrence (`--arg NAME VALUE`-style
/// pairs, or `--args`/`--jsonargs`' greedy remainder) must also allow
/// hyphen-prefixed values, or clap rejects a legitimately negative
/// number/hyphen-prefixed string/filename before it ever reaches this
/// crate's own validation -- the exact bug #1150 fixed for the six
/// (now eight) sites that existed at the time. Introspects the live
/// clap `Command` definitions rather than re-listing the field names,
/// so a future multi-value arg that forgets `allow_hyphen_values`
/// fails this test immediately instead of silently reintroducing the
/// bug for just that one flag.
#[test]
fn test_multi_value_variable_args_allow_hyphen_values_1150() {
    use clap::CommandFactory;

    for cmd in [JqCommand::command(), YqCommand::command()] {
        for arg in cmd.get_arguments() {
            if arg.is_positional() {
                continue;
            }
            let takes_multiple_per_occurrence = arg
                .get_num_args()
                .is_some_and(|range| range.max_values() > 1);
            if takes_multiple_per_occurrence {
                assert!(
                    arg.is_allow_hyphen_values_set(),
                    "--{} in `{}` accepts multiple values per occurrence but doesn't set \
                         allow_hyphen_values -- see #1150",
                    arg.get_id(),
                    cmd.get_name()
                );
            }
        }
    }
}

/// #7051: yq's flags are Go `pflag` ones, so a repeated value flag takes the last value
/// (`yq -o json -o yaml .` prints YAML), where a clap argument refuses a second occurrence unless
/// it overrides itself. Introspects the live `YqCommand`, so a new value flag that forgets
/// `overrides_with` fails here instead of reintroducing the refusal for that one flag. The
/// `Append` flags (`--arg`, `--argjson`) are repeatable by design and skipped.
#[test]
fn test_every_single_value_yq_flag_takes_its_last_occurrence_7051() {
    use clap::CommandFactory;

    let mut cmd = YqCommand::command();
    // `get_num_args` is unset until the command is built.
    cmd.build();
    let mut checked = 0;
    for arg in cmd.get_arguments() {
        let takes_one_value = arg
            .get_num_args()
            .is_some_and(|range| range.min_values() == 1 && range.max_values() == 1);
        let sets = matches!(arg.get_action(), clap::ArgAction::Set);
        if arg.is_positional() || !takes_one_value || !sets {
            continue;
        }
        let flag = format!(
            "--{}",
            arg.get_long().expect("a yq value flag has a long name")
        );
        // Two different values the argument's own parser accepts, so the only error left is a
        // refused repeat and the value kept shows which occurrence won.
        let possible: Vec<String> = arg
            .get_possible_values()
            .iter()
            .map(|v| v.get_name().to_string())
            .collect();
        let (first, last) = match possible.as_slice() {
            [a, .., b] => (a.clone(), b.clone()),
            _ => ("1".to_string(), "2".to_string()),
        };
        let argv = ["yq", &flag, &first, &flag, &last];
        let parsed = cmd.clone().try_get_matches_from(argv);
        assert!(
            parsed.is_ok(),
            "repeating {flag} is refused (give it overrides_with): {:?}",
            parsed.as_ref().err()
        );
        let matches = parsed.expect("checked above");
        let kept: Vec<_> = matches
            .get_raw(arg.get_id().as_str())
            .expect("the flag was given")
            .collect();
        assert_eq!(kept, [last.as_str()], "{flag} keeps its first occurrence");
        checked += 1;
    }
    // Only the single-value flags that set their field are matched: a flag declared with
    // `Append`, a delimiter or a `num_args` range is not covered here. There are nineteen today;
    // an introspection that matched none would pass vacuously.
    assert!(
        checked >= 15,
        "only {checked} single-value flags were checked"
    );
}

/// Sibling guardrail for #1203: `-L` takes exactly one value *per
/// occurrence* (so #1150's `max_values() > 1` check above doesn't cover
/// it) but is repeatable across occurrences via `ArgAction::Append`, and
/// had the identical hyphen-value bug on that different clap shape -- a
/// value starting with `-` (a legitimately hyphen-prefixed directory
/// name) was rejected before reaching this crate's own logic.
/// Introspects live `Command` definitions the same way #1150's
/// guardrail does, so any future `Append`-action,
/// single-value-per-occurrence arg is caught immediately.
///
/// Deliberately excludes anything #1150's guardrail above already
/// covers (`max_values() > 1`), even though every current multi-value
/// arg happens to also be `Append`-action -- kept the two predicates
/// non-overlapping so each flag is checked, and reported, by exactly
/// one of them.
#[test]
fn test_append_action_args_allow_hyphen_values_1203() {
    use clap::CommandFactory;

    for cmd in [JqCommand::command(), YqCommand::command()] {
        for arg in cmd.get_arguments() {
            if arg.is_positional() {
                continue;
            }
            let takes_multiple_per_occurrence = arg
                .get_num_args()
                .is_some_and(|range| range.max_values() > 1);
            if matches!(arg.get_action(), clap::ArgAction::Append) && !takes_multiple_per_occurrence
            {
                assert!(
                    arg.is_allow_hyphen_values_set(),
                    "{} in `{}` is repeatable (ArgAction::Append) but doesn't set \
                         allow_hyphen_values -- see #1203",
                    invocable_flag(arg),
                    cmd.get_name()
                );
            }
        }
    }
}

/// #3389: every character named in the issue's own boundary table, plus
/// the edge cases the CLI-level tests in `tests/jq_cli_tests.rs` can't
/// isolate as cleanly as a direct unit test can (a token that doesn't
/// start with `-` at all, and an empty string).
#[test]
fn test_looks_like_negative_filter_3389() {
    for filter_like in [
        "-1",
        "-1.5",
        "-.[0]",
        "-(1)",
        "-$__loc__.line",
        "-[]",
        "-{}",
        "-\"a\"",
        "-",
    ] {
        assert!(
            looks_like_negative_filter(filter_like),
            "{filter_like:?} should read as a filter"
        );
    }
    for option_like in ["-x", "-n1", "-c", "--bogus", "--", "abc", ""] {
        assert!(
            !looks_like_negative_filter(option_like),
            "{option_like:?} should read as an option"
        );
    }
}

/// #7149: `succinctly jq` and `succinctly yq` parse their own struct, and what they render (the short
/// and the long help, the usage line) is what the tree renders for the same subcommand.
#[test]
fn direct_subcommands_render_the_trees_help_7149() {
    use clap::CommandFactory;
    for (name, about, mut direct) in [
        ("jq", JQ_SUBCOMMAND_ABOUT, JqCommand::command()),
        ("yq", YQ_SUBCOMMAND_ABOUT, YqCommand::command()),
    ] {
        let mut tree = Cli::command().bin_name("succinctly");
        tree.build();
        let in_tree = tree.find_subcommand_mut(name).expect("a subcommand");
        direct = direct.about(about).bin_name(format!("succinctly {name}"));
        assert_eq!(
            in_tree.render_help().to_string(),
            direct.render_help().to_string(),
            "{name}: short help"
        );
        assert_eq!(
            in_tree.render_long_help().to_string(),
            direct.render_long_help().to_string(),
            "{name}: long help"
        );
        assert_eq!(
            in_tree.render_usage().to_string(),
            direct.render_usage().to_string(),
            "{name}: usage"
        );
    }
}

/// The flag spelling a user would actually type, for a test-failure
/// message -- `arg.get_id()` is the Rust field name (e.g. `library_path`
/// for `-L`, which has no `long` at all), not necessarily anything
/// invocable on the command line.
fn invocable_flag(arg: &clap::Arg) -> String {
    match (arg.get_short(), arg.get_long()) {
        (Some(s), Some(l)) => format!("-{s}/--{l}"),
        (Some(s), None) => format!("-{s}"),
        (None, Some(l)) => format!("--{l}"),
        (None, None) => format!("(positional?) {}", arg.get_id()),
    }
}

#[test]
fn test_parse_size() {
    // Plain numbers
    assert_eq!(parse_size("1024").unwrap(), 1024);

    // Bytes (case insensitive)
    assert_eq!(parse_size("100b").unwrap(), 100);
    assert_eq!(parse_size("100B").unwrap(), 100);

    // Kilobytes
    assert_eq!(parse_size("1kb").unwrap(), 1024);
    assert_eq!(parse_size("1KB").unwrap(), 1024);
    assert_eq!(parse_size("1Kb").unwrap(), 1024);
    assert_eq!(parse_size("512kb").unwrap(), 512 * 1024);

    // Megabytes
    assert_eq!(parse_size("1mb").unwrap(), 1024 * 1024);
    assert_eq!(parse_size("1MB").unwrap(), 1024 * 1024);
    assert_eq!(parse_size("1Mb").unwrap(), 1024 * 1024);
    assert_eq!(parse_size("10mb").unwrap(), 10 * 1024 * 1024);

    // Gigabytes
    assert_eq!(parse_size("1gb").unwrap(), 1024 * 1024 * 1024);
    assert_eq!(parse_size("1GB").unwrap(), 1024 * 1024 * 1024);
    assert_eq!(parse_size("2Gb").unwrap(), 2 * 1024 * 1024 * 1024);

    // With whitespace
    assert_eq!(parse_size(" 1mb ").unwrap(), 1024 * 1024);

    // Errors
    assert!(parse_size("abc").is_err());
    assert!(parse_size("1tb").is_err());
    assert!(parse_size("").is_err());

    // Overflow: rejected cleanly instead of wrapping (issue #179)
    assert!(parse_size("99999999999gb").is_err());
    assert!(parse_size(&format!("{}kb", usize::MAX)).is_err());
    assert_eq!(parse_size(&format!("{}b", usize::MAX)).unwrap(), usize::MAX);
}

#[test]
fn test_pattern_arg_wide_maps_to_generator_pattern() {
    assert!(matches!(
        generators::Pattern::from(PatternArg::Wide),
        generators::Pattern::Wide
    ));
}

#[test]
fn test_pattern_arg_line_delimited_patterns_map_to_generator_patterns() {
    assert!(matches!(
        generators::Pattern::from(PatternArg::Ndjson),
        generators::Pattern::Ndjson
    ));
    assert!(matches!(
        generators::Pattern::from(PatternArg::JsonSeq),
        generators::Pattern::JsonSeq
    ));
}

/// #7275: `users-seq` is verified as a framed line: the document behind its RS parses, and
/// the bare `users` document is refused for it.
#[test]
fn test_users_seq_pattern_maps_and_is_verified_as_one_framed_record() {
    use generators::Pattern;
    assert!(matches!(
        Pattern::from(PatternArg::UsersSeq),
        Pattern::UsersSeq
    ));
    let framed = generate_json(600, Pattern::UsersSeq, Some(1), 5, 0.1);
    assert!(validate_generated_json(&framed, false, Pattern::UsersSeq)
        .unwrap()
        .is_none());
    let bare = generate_json(600, Pattern::Users, Some(1), 5, 0.1);
    let err = validate_generated_json(&bare, false, Pattern::UsersSeq).unwrap_err();
    assert!(format!("{err:#}").contains("line 1: no RS byte"), "{err:#}");
}

/// #6619: the faulty `json-seq` patterns have one line that is not JSON, at the end the
/// pattern names; a clean stream, or the fault at the other end, is not what they promise.
#[test]
fn test_validate_generated_json_expects_the_fault_where_the_pattern_puts_it() {
    use generators::Pattern;
    let good = "\u{1e}{\"a\":1}\n";
    let fault = "\u{1e}{\"a\":\n";
    let first = format!("{fault}{good}{good}");
    let last = format!("{good}{good}{fault}");
    let clean = format!("{good}{good}");
    assert!(validate_generated_json(&first, false, Pattern::JsonSeqBadFirst).is_ok());
    assert!(validate_generated_json(&last, false, Pattern::JsonSeqBadLast).is_ok());
    // The fault at the wrong end, a stream without one, and one in the clean pattern.
    assert!(validate_generated_json(&last, false, Pattern::JsonSeqBadFirst).is_err());
    assert!(validate_generated_json(&first, false, Pattern::JsonSeqBadLast).is_err());
    assert!(validate_generated_json(&clean, false, Pattern::JsonSeqBadLast).is_err());
    assert!(validate_generated_json(&last, false, Pattern::JsonSeq).is_err());
    // A second bad line is a generator bug, not the fault.
    let two = format!("{fault}{good}{fault}");
    assert!(validate_generated_json(&two, false, Pattern::JsonSeqBadLast).is_err());
    // An empty file has no line for the fault either.
    assert!(validate_generated_json("", false, Pattern::JsonSeqBadLast).is_err());
    assert!(validate_generated_json("", false, Pattern::JsonSeqBadFirst).is_err());
    assert!(validate_generated_json("", false, Pattern::JsonSeq).is_ok());
}

#[test]
fn test_validate_generated_json_per_line_checks_every_record() {
    use generators::Pattern;
    let plain = "{\"a\":1}\n{\"a\":2}\n";
    let framed = "\u{1e}{\"a\":1}\n\u{1e}{\"a\":2}\n";
    assert!(validate_generated_json(plain, false, Pattern::Ndjson)
        .unwrap()
        .is_none());
    assert!(validate_generated_json(framed, false, Pattern::JsonSeq)
        .unwrap()
        .is_none());
    // The format is part of the check: RS belongs to json-seq and only to it.
    assert!(validate_generated_json(framed, false, Pattern::Ndjson).is_err());
    let err = validate_generated_json(plain, false, Pattern::JsonSeq).unwrap_err();
    assert!(format!("{err:#}").contains("line 1: no RS byte"), "{err:#}");
    // A single-document pattern is still parsed whole.
    assert!(validate_generated_json(plain, false, Pattern::Users).is_err());
    let err = validate_generated_json("{\"a\":1}\n{\"a\":\n", false, Pattern::Ndjson).unwrap_err();
    assert!(format!("{err:#}").contains("line 2"), "{err:#}");
}

#[test]
fn test_pattern_arg_wide_escaped_keys_maps_to_generator_pattern() {
    assert!(matches!(
        generators::Pattern::from(PatternArg::WideEscapedKeys),
        generators::Pattern::WideEscapedKeys
    ));
}

#[cfg(feature = "bench-runner")]
fn bench_jq_args(patterns: &str, sizes: &str, queries: &str, binary: &str) -> BenchJqArgs {
    BenchJqArgs {
        data_dir: PathBuf::from("data/bench/generated"),
        output: None,
        markdown: None,
        patterns: patterns.to_string(),
        sizes: sizes.to_string(),
        queries: queries.to_string(),
        warmup: 0,
        runs: 1,
        binary: PathBuf::from(binary),
        jq: PathBuf::from("jq"),
        no_memory: true,
    }
}

#[cfg(feature = "bench-runner")]
#[test]
fn test_run_jq_benchmark_rejects_invalid_queries() {
    // Fails during argument parsing, before any jq/succinctly subprocess
    // or file I/O - deterministic regardless of the test environment.
    let args = bench_jq_args(
        "arrays",
        "1kb",
        "not_a_real_query",
        "./target/release/succinctly",
    );
    let err = run_jq_benchmark(args).unwrap_err();
    assert!(
        err.to_string().contains("No valid query types specified"),
        "unexpected error: {err}"
    );
}

#[cfg(feature = "bench-runner")]
#[test]
fn test_run_jq_benchmark_rejects_a_partly_unknown_query_list() {
    let args = bench_jq_args("users", "1kb", "identity,users_sortby", "./nonexistent");
    let err = run_jq_benchmark(args).unwrap_err();
    assert!(
        err.to_string()
            .contains("Unknown query type(s): users_sortby"),
        "unexpected error: {err}"
    );
}

#[cfg(feature = "bench-runner")]
#[test]
fn test_run_jq_benchmark_rejects_users_queries_on_other_patterns() {
    // `users_mix` combines with other names, and is refused off the `users` pattern
    let args = bench_jq_args("arrays", "1kb", "identity,users_mix", "./nonexistent");
    let err = run_jq_benchmark(args).unwrap_err();
    assert!(
        err.to_string().contains("need `--patterns users`"),
        "unexpected error: {err}"
    );
}

#[cfg(feature = "bench-runner")]
#[test]
fn test_run_jq_benchmark_builds_config_for_all_queries() {
    // "all" must resolve to a non-empty query list and reach the
    // jq/binary availability checks - it can't succeed without a real jq
    // and succinctly binary, but a nonexistent binary path still
    // guarantees a clean, specific error rather than a panic.
    let args = bench_jq_args(
        "arrays",
        "1kb",
        "all",
        "/nonexistent/succinctly-coverage-test-binary",
    );
    let err = run_jq_benchmark(args).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("jq not found") || msg.contains("binary not found"),
        "unexpected error: {msg}"
    );
}

#[cfg(feature = "bench-runner")]
#[test]
fn test_run_jq_benchmark_rejects_zero_runs() {
    let mut args = bench_jq_args("arrays", "1kb", "identity", "./nonexistent");
    args.runs = 0;
    let err = run_jq_benchmark(args).unwrap_err();
    assert!(
        err.to_string().contains("--runs must be at least 1"),
        "{err}"
    );
}

/// #5409: `--jq` reaches the benchmark, which refuses a jq it cannot run before timing
/// anything (the old runner always ran the `jq` on `PATH`).
#[cfg(feature = "bench-runner")]
#[test]
fn test_run_jq_benchmark_uses_the_given_jq() {
    let mut args = bench_jq_args("arrays", "1kb", "identity", "./nonexistent");
    args.jq = PathBuf::from("/nonexistent/jq-for-bench-test");
    let err = run_jq_benchmark(args).unwrap_err();
    assert!(
        err.to_string()
            .contains("jq not found at `/nonexistent/jq-for-bench-test`"),
        "unexpected error: {err}"
    );
}

#[cfg(feature = "bench-runner")]
fn bench_yq_args(binary: &str) -> BenchYqArgs {
    BenchYqArgs {
        data_dir: PathBuf::from("data/bench/generated/yaml"),
        output: None,
        markdown: None,
        patterns: "arrays".to_string(),
        sizes: "1kb".to_string(),
        queries: "identity".to_string(),
        no_memory: true,
        warmup: 0,
        runs: 1,
        binary: PathBuf::from(binary),
        yq: None,
    }
}

/// #6417: `--yq` reaches the benchmark, which refuses a yq it cannot run before timing anything
/// (the old runner always ran the `yq` on `PATH`), and `--runs 0` is a usage error.
#[cfg(feature = "bench-runner")]
#[test]
fn test_run_yq_benchmark_uses_the_given_yq() {
    let mut args = bench_yq_args("./nonexistent");
    args.yq = Some(PathBuf::from("/nonexistent/yq-for-bench-test"));
    let err = run_yq_benchmark(args).unwrap_err();
    assert!(
        err.to_string()
            .contains("yq not found at `/nonexistent/yq-for-bench-test`"),
        "unexpected error: {err}"
    );
    let mut args = bench_yq_args("./nonexistent");
    args.runs = 0;
    let err = run_yq_benchmark(args).unwrap_err();
    assert!(
        err.to_string().contains("--runs must be at least 1"),
        "unexpected error: {err}"
    );
}

/// #7501: `--indent` reads its value as jq 1.8 does: a sign and ASCII digits, nothing else,
/// in -1 to 7 (rows captured from `/opt/homebrew/bin/jq` 1.8.2; `tests/jq_cli/i6017.rs` runs
/// them end to end).
#[test]
fn the_indent_value_is_a_signed_number_and_nothing_else() {
    let ok = |text: &str| parse_jq_indent(text).unwrap();
    for (text, want) in [
        ("0", 0),
        ("7", 7),
        ("-1", -1),
        ("+2", 2),
        ("+0", 0),
        ("-0", 0),
        ("-00", 0),
        ("007", 7),
        ("0003", 3),
        ("+7", 7),
        ("-01", -1),
        ("0000000000000000000000000000000000000003", 3),
    ] {
        assert_eq!(ok(text), want, "{text:?}");
    }
    for text in [
        "",
        " ",
        " 2",
        "2 ",
        "\t3",
        "\n3",
        "3\n",
        "3x",
        "x3",
        "abc",
        "2.5",
        "3.0",
        "-1.0",
        "0.5",
        "1e1",
        "3e0",
        "0x2",
        "0b1",
        "+-3",
        "-+3",
        "--3",
        "+",
        "-",
        "--",
        "1_0",
        "3,",
        "1 2",
        "8",
        "-2",
        "+8",
        "99999999999",
        "-99999999999",
        "99999999999999999999",
        "2147483648",
        "4294967297",
        "-4294967295",
        "\u{663}",
        "\u{0661}",
        "-c",
        "--tab",
    ] {
        assert!(
            parse_jq_indent(text)
                .unwrap_err()
                .contains("between -1 and 7"),
            "{text:?}"
        );
    }
}
