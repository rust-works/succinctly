//! #7977 step 7: the call machine runs `input`, `inputs` and `input_line_number` itself, where it
//! declined every program holding one, so a recursive program that reads its input ran on the
//! shipped evaluators, which refuse a recursion a few thousand documents deep. The machine reads the
//! queue the CLI seeds through the reads the shipped evaluators make: `input` one document, or the
//! parse error there, or jq's `break` error at the end; `inputs` one document each time it is asked
//! for the next, so a consumer that stops leaves the rest to later reads and to the CLI's own loop.
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with the same
//! arguments and input; each row is checked with the switch unset, against the decision log, and
//! with it `0`.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `(stdout, stderr, exit, routes)` of `succinctly jq <args>` run in `dir` on `stdin`, with the
/// switch unset (`off: false`) or `=0`. `routes` holds the decision log's routing lines.
fn run(
    args: &[&str],
    stdin: Option<&str>,
    off: bool,
    dir: &Path,
) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .arg("jq")
                .args(args)
                .current_dir(dir)
                .env("LC_ALL", "C")
                .env(LOG, &log);
            if off {
                command.env(SWITCH, "0");
            } else {
                command.env_remove(SWITCH);
            }
            command
        },
        stdin.map(str::as_bytes),
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "compiled")
            .map(|line| format!("{line}\n"))
            .collect(),
    ))
}

/// One row: arguments (the program among them), standard input, and jq's stdout, stderr and exit
/// status.
type Row<'a> = (&'a [&'a str], Option<&'a str>, &'a str, &'a str, i32);

/// Check each row on the machine (it must be taken) and with the switch `0`, both against jq.
fn check(rows: &[Row<'_>], dir: &Path) -> Result<()> {
    for &(args, stdin, want_out, want_err, want_code) in rows {
        let want = (want_out, want_err, want_code);
        let (out, err, code, decisions) = run(args, stdin, false, dir)?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "{args:?}");
        assert_eq!(decisions, "taken\n", "{args:?}");
        let (out, err, code, _) = run(args, stdin, true, dir)?;
        assert_eq!((out.as_str(), err.as_str(), code), want, "off: {args:?}");
    }
    Ok(())
}

const FIVE: Option<&str> = Some("1 2 3 4 5");

/// A consumer that stops reads only what it needs: the document after `first(inputs)`, `limit`
/// or a `break` out of `inputs` is still there for the next `input`, and without `-n` for the
/// CLI's own loop.
#[test]
fn inputs_reads_one_document_per_output_asked_for_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let rows: &[Row<'_>] = &[
        (
            &["-nc", "def r: (input | ., r)? // empty; [r]"],
            FIVE,
            "[1,2,3,4,5]\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "def loop: input as $x | if $x == 3 then [] else [$x] + loop end; loop, input",
            ],
            FIVE,
            "[1,2]\n4\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "def f($n): if $n == 0 then first(inputs) else f($n - 1) end; f(3), input",
            ],
            FIVE,
            "1\n2\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "def f($n): if $n == 0 then [limit(2; inputs)] else f($n - 1) end; f(3), input",
            ],
            FIVE,
            "[1,2]\n3\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "def f($n): if $n == 0 then [label $o | inputs | if . == 2 then break $o else . \
                 end] else f($n - 1) end; f(3), input",
            ],
            FIVE,
            "[1]\n3\n",
            "",
            0,
        ),
        (
            &[
                "-c",
                "def f($n): if $n == 0 then ., first(inputs) else f($n - 1) end; f(2)",
            ],
            FIVE,
            "1\n2\n3\n4\n5\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "def r: if false then r else . end; first(inputs | select(. > 2)), [inputs]",
            ],
            FIVE,
            "3\n[4,5]\n",
            "",
            0,
        ),
        // jq's order of evaluation decides which read comes first.
        (
            &[
                "-nc",
                "def t($n): if $n <= 0 then input else [t($n-1), t($n-1)] end; t(3)",
            ],
            Some("1 2 3 4 5 6 7 8"),
            "[[[1,2],[3,4]],[[5,6],[7,8]]]\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "def r: if false then r else . end; [input] + [input]",
            ],
            Some("1 2"),
            "[2,1]\n",
            "",
            0,
        ),
    ];
    check(rows, dir.path())
}

/// The end of the queue is jq's `break` error for `input` and the end of `inputs`; a parse error
/// is raised where it is read, once, as `input` and `inputs` raise it in jq.
#[test]
fn the_end_of_input_and_a_parse_error_are_raised_as_jq_raises_them_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let bad = Some("1\n2\n[3");
    let rows: &[Row<'_>] = &[
        (
            &["-nc", "def f: input, f; f"],
            Some("1 2"),
            "1\n2\n",
            "jq: error (at <unknown>): break\n",
            5,
        ),
        (
            &[
                "-nc",
                "def f($n): if $n == 0 then input else f($n - 1) end; f(2)",
            ],
            Some(""),
            "",
            "jq: error (at <stdin>:0): break\n",
            5,
        ),
        (
            &["-nc", "def f: input_line_number, (input | f); [f]"],
            Some("1\n2\n3\n"),
            "",
            "jq: error (at <stdin>:3): break\n",
            5,
        ),
        (
            &["-nc", "def f: (input | ., f); f"],
            bad,
            "1\n2\n",
            "jq: error (at <stdin>:2): Unfinished JSON term at EOF at line 3, column 2\n",
            5,
        ),
        (
            &[
                "-nc",
                r#"def f: (try input catch "E: \(.)") as $x | $x, (if $x|type == "string" then empty else f end); f"#,
            ],
            bad,
            "1\n2\n\"E: Unfinished JSON term at EOF at line 3, column 2\"\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "def f($n): if $n == 0 then first(inputs), [inputs] else f($n - 1) end; f(2)",
            ],
            bad,
            "1\n",
            "jq: error (at <stdin>:2): Unfinished JSON term at EOF at line 3, column 2\n",
            5,
        ),
        (
            &[
                "-nc",
                r#"def f($n): if $n == 0 then (try inputs catch "c"), input else f($n - 1) end; f(2)"#,
            ],
            bad,
            "1\n2\n\"c\"\n",
            "jq: error (at <unknown>): break\n",
            5,
        ),
        (
            &[
                "-c",
                "def f($n): if $n == 0 then [., input] else f($n - 1) end; f(2)",
            ],
            bad,
            "[1,2]\n",
            "jq: parse error: Unfinished JSON term at EOF at line 3, column 2\n",
            5,
        ),
    ];
    check(rows, dir.path())
}

/// `input_line_number` and `input_filename` read where the last read left the input, in a
/// recursion, across files, and under `--seq`, `--stream` and `-R`. `input_filename` in a leaf
/// that answers more than once would answer every output before the reads after the first: it is
/// run alone, at its moment.
#[test]
fn the_position_reads_follow_the_reads_in_a_recursion_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("a.json"), "1\n2\n")?;
    std::fs::write(dir.path().join("b.json"), "3\n4\n")?;
    let rows: &[Row<'_>] = &[
        (
            &["-nc", "def f: (input | [., input_line_number], f)?; [f]"],
            Some("1\n2\n3\n"),
            "[[1,1],[2,2],[3,3]]\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "def f: (input | [., input_line_number, input_filename], f)?; [f]",
                "a.json",
                "b.json",
            ],
            None,
            "[[1,1,\"a.json\"],[2,2,\"a.json\"],[3,1,\"b.json\"],[4,2,\"b.json\"]]\n",
            "",
            0,
        ),
        (
            &[
                "-c",
                "def f($n): if $n == 0 then [., input_filename, input, input_filename] else \
                 f($n - 1) end; f(1)",
                "a.json",
                "b.json",
            ],
            None,
            "[1,\"a.json\",2,\"a.json\"]\n[3,\"b.json\",4,\"b.json\"]\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "def r: if false then r else . end; \
                 [((1, 2, 3) | input_filename) as $f | $f, (input | empty)]",
                "a.json",
                "b.json",
            ],
            None,
            "[null,\"a.json\",\"a.json\"]\n",
            "",
            0,
        ),
        (
            &["-nc", "--seq", "def f: (input | ., f)?; [f]"],
            Some("\u{1e}1\n\u{1e}2\n\u{1e}3\n"),
            "\u{1e}[1,2,3]\n",
            "",
            0,
        ),
        (
            &["-nc", "--stream", "def f: (input | ., f)?; [f]"],
            Some("{\"a\":[1,2]} 3"),
            "[[[\"a\",0],1],[[\"a\",1],2],[[\"a\",1]],[[\"a\"]],[[],3]]\n",
            "",
            0,
        ),
        (
            &[
                "-nc",
                "--stream",
                "def r: if false then r else . end; first(fromstream(inputs)), input",
            ],
            Some("{\"a\":[1,2]} 3"),
            "{\"a\":[1,2]}\n[[],3]\n",
            "",
            0,
        ),
        (
            &["-nR", "def f: (input | ., f)?; [f]"],
            Some("a\nb\nc\n"),
            "[\n  \"a\",\n  \"b\",\n  \"c\"\n]\n",
            "",
            0,
        ),
    ];
    check(rows, dir.path())
}

/// A recursive reader 7,000 documents deep: the shipped evaluators refuse it at their native-stack
/// floor (6,667 documents in on an Apple M5 Max release build), and the machine answers as jq 1.7.1
/// does.
#[test]
fn a_recursive_reader_answers_past_the_shipped_floor_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let docs: String = (1..=7000).map(|i| format!("{i}\n")).collect();
    let program = "def r: input as $x | [$x] + (r? // []); r | length";
    let (out, err, code, decisions) = run(&["-nc", program], Some(&docs), false, dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("7000\n", "", 0));
    assert_eq!(decisions, "taken\n");
    let (out, err, code, _) = run(&["-nc", program], Some(&docs), true, dir.path())?;
    assert_eq!((out.as_str(), code), ("", 5), "{err}");
    assert!(
        err.ends_with("r/0 exceeded maximum recursion depth\n"),
        "{err}"
    );
    Ok(())
}
