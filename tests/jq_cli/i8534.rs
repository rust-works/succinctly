//! #8534: `halt` / `halt_error` inside a lazy sequence (such as `map(...)`) must stop enclosing
//! generators (such as `,` or `.[] | ...`) on both `evaluate_bytes_streaming` and
//! `evaluate_input_streaming_via`, matching jq 1.7.1.
//!
//! Every expected jq answer was captured from `/usr/bin/jq` (1.7.1-apple, macOS arm64).

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

#[test]
fn halt_in_lazy_map_stops_later_generator_arms_8534() -> Result<()> {
    // Cases verified against both `run_jq_full` and `run_jq_shipped`.
    let parity_cases = [
        (
            "42, map(if . == 2 then halt else . end), 99",
            "[1,2]",
            "42\n",
            "",
            0,
        ),
        (
            "42, map(if . == 2 then halt_error(3) else . end), 99",
            "[1,2]",
            "42\n",
            "2\n",
            3,
        ),
        (
            "42, map(if . == 2 then halt_error(-3) else . end), 99",
            "[1,2]",
            "42\n",
            "2\n",
            0,
        ),
        (
            "42, map(if . == 2 then halt else . end), error(\"after\")",
            "[1,2]",
            "42\n",
            "",
            0,
        ),
        (
            "42, map(if . == 2 then halt_error(3) else . end), error(\"after\")",
            "[1,2]",
            "42\n",
            "2\n",
            3,
        ),
        // Partial prefix values produced before halt / halt_error are still flushed.
        ("42, (1, 2, halt), 99", "[1,2]", "42\n1\n2\n", "", 0),
        (
            "42, (1, 2, halt_error(3)), 99",
            "[1,2]",
            "42\n1\n2\n",
            "[1,2]\n",
            3,
        ),
        // Enclosing `.[]` generator stops on halt / halt_error inside `map(...)`.
        (
            ".[] | map(if . == 2 then halt else . end)",
            "[[1],[2],[3]]",
            "[1]\n",
            "",
            0,
        ),
        (
            ".[] | map(if . == 2 then halt_error(3) else . end)",
            "[[1],[2],[3]]",
            "[1]\n",
            "2\n",
            3,
        ),
        // Multi-document input stops on the halting document and does not run later documents.
        (
            "42, map(if . == 2 then halt else . end), 99",
            "[1,2]\n[3,4]\n",
            "42\n",
            "",
            0,
        ),
        (
            "42, map(if . == 2 then halt_error(3) else . end), 99",
            "[1,2]\n[3,4]\n",
            "42\n",
            "2\n",
            3,
        ),
    ];

    for (program, input, stdout, stderr, exit) in parity_cases {
        let args = ["-c", program];
        let want = (stdout.to_string(), stderr.to_string(), exit);
        assert_eq!(
            run_jq_full(&args, Some(input))?,
            want,
            "run_jq_full: {program} on {input:?}"
        );
        assert_eq!(
            run_jq_shipped(&args, Some(input))?,
            want,
            "run_jq_shipped: {program} on {input:?}"
        );
    }

    // Side-effecting later arms (`debug`, `stderr`) must not run after a lazy-map halt.
    for (program, stdout, stderr, exit) in [
        (
            "42, map(if . == 2 then halt else . end), (99 | debug)",
            "42\n",
            "",
            0,
        ),
        (
            "42, map(if . == 2 then halt else . end), (\"after\\n\" | stderr | empty)",
            "42\n",
            "",
            0,
        ),
    ] {
        assert_eq!(
            run_jq_full(&["-c", program], Some("[1,2]"))?,
            (stdout.to_string(), stderr.to_string(), exit),
            "side-effect arm: {program}"
        );
    }

    // `-e` exit-status interactions: negative halt_error exits as abs(code), bare `halt` still
    // exits 0 even after a falsy prior output (`false`).
    assert_eq!(
        run_jq_full(
            &[
                "-ce",
                "42, map(if . == 2 then halt_error(-3) else . end), 99"
            ],
            Some("[1,2]"),
        )?,
        ("42\n".to_string(), "2\n".to_string(), 3),
    );
    assert_eq!(
        run_jq_full(
            &["-ce", "false, map(if . == 2 then halt else . end), 99"],
            Some("[1,2]"),
        )?,
        ("false\n".to_string(), String::new(), 0),
    );

    // File input route (directly enters `evaluate_bytes_streaming`).
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("in.json");
    std::fs::write(&path, "[1,2]\n")?;
    let path_str = path.to_str().unwrap();
    assert_eq!(
        run_jq_full(
            &[
                "-c",
                "42, map(if . == 2 then halt_error(3) else . end), 99",
                path_str
            ],
            None,
        )?,
        ("42\n".to_string(), "2\n".to_string(), 3),
    );

    Ok(())
}

#[test]
fn halt_and_error_in_lazy_map_stop_input_streaming_routes_8534() -> Result<()> {
    // Sibling streaming routes that go through `evaluate_input_streaming_via` (slurp, `--seq`,
    // `--stream -s`, `--preserve-input --seq`, `--input-dsv`).
    let cases: &[(&[&str], &str, &str, &str, i32)] = &[
        (
            &["-sc", "42, map(if . == 2 then halt else . end), 99"],
            "1\n2\n",
            "42\n",
            "",
            0,
        ),
        (
            &[
                "-sc",
                "42, map(if . == 2 then halt_error(3) else . end), 99",
            ],
            "1\n2\n",
            "42\n",
            "2\n",
            3,
        ),
        (
            &["--seq", "-c", "42, map(if . == 2 then halt else . end), 99"],
            "\x1e[1,2]\n",
            "\x1e42\n",
            "",
            0,
        ),
        (
            &[
                "--seq",
                "-c",
                "42, map(if . == 2 then halt_error(3) else . end), 99",
            ],
            "\x1e[1,2]\n",
            "\x1e42\n",
            "2\n",
            3,
        ),
        (
            &[
                "--seq",
                "-sc",
                "42, map(if . == 2 then halt_error(3) else . end), 99",
            ],
            "\x1e1\n\x1e2\n",
            "\x1e42\n",
            "2\n",
            3,
        ),
        (
            &[
                "--stream",
                "-sc",
                "42, map(if .[1] == 2 then halt_error(3) else . end), 99",
            ],
            "[1,2]",
            "42\n",
            "[[1],2]\n",
            3,
        ),
        (
            &[
                "--preserve-input",
                "--seq",
                "-c",
                "42, map(if . == 2 then halt_error(3) else . end), 99",
            ],
            "\x1e[1,2]\n",
            "\x1e42\n",
            "2\n",
            3,
        ),
        (
            &[
                "--input-dsv",
                ",",
                "-c",
                "42, map(if . == \"b\" then halt_error(3) else . end), 99",
            ],
            "a,b\n",
            "42\n",
            "b",
            3,
        ),
        (
            &[
                "--input-dsv",
                ",",
                "-c",
                "42, map(if . == \"b\" then error(\"boom\") else . end), 99",
            ],
            "a,b\n",
            "42\n",
            "jq: error (at <stdin>:1): boom\n",
            5,
        ),
    ];

    for &(args, input, stdout, stderr, exit) in cases {
        assert_eq!(
            run_jq_full(args, Some(input))?,
            (stdout.to_string(), stderr.to_string(), exit),
            "{args:?} on {input:?}"
        );
    }
    Ok(())
}
