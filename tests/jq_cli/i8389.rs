//! #8389: under `first`, `limit`, a `label`'s `break` or `isempty`, a stage after a lazy fold (a
//! sequence, a key list or a constructed object) that answered with one output and then an error
//! or a `break` ran on that output to completion before the consumer could stop it:
//! `[first([.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr)))]` printed a `B` that jq 1.7.1
//! never reaches. The fold reads `(1, error("x"))` as answering once, so it ran it to its value and
//! the error, and the stages after it ran eagerly over that, a stage at a time, so with nothing to
//! stop them two effectful stages also fired in the wrong order. They now run streaming over the
//! value, so the consumer's stop reaches them and their effects interleave as jq's do.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c` and the
//! input on stdin without a trailing newline; jq answers the same through `-n` and `input`, through
//! `-s`, from a file argument (whose error names the file where stdin's names `<stdin>`), and with
//! a recursive `def` in scope. Each row runs over all of those, and on the shipped evaluators with
//! the `def`.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_full, run_jq_shipped};

/// A recursive `def` the program never calls: its presence is what hands the program to the
/// call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

const INPUT: &str = "[1,2,3]";

/// `(program, stdout, stderr, exit)`.
const ROWS: &[(&str, &str, &str, i32)] = &[
    // The #8389 shapes: a stage after the chain ran on its one output before the consumer
    // stopped, after a lazy sequence, a key list or a constructed object, and with a `break`
    // in place of the error.
    (
        r#"[first([.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[first([.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr)) | (., ("C"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[first([.[]] | (1, error("x")) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[first(keys | (.[0] | (1, error("x"))) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[first([.[]] | (last | (1, error("x"))) | tostring | (., ("B"|stderr)))]"#,
        "[\"1\"]\n",
        "",
        0,
    ),
    (
        r#"[first([.[]] | (.[0:1] | (1, error("x"))) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[first(map(.) | (.[1] | (1, error("x"))) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[limit(1; [.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[label $o | [.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr)) | ., break $o]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[first([.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr)))?]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[first([.[]] | (.[0] | (1, error("x"))) | debug | (., ("B"|stderr)))]"#,
        "[1]\n",
        "[\"DEBUG:\",1]\n",
        0,
    ),
    (
        r#"[isempty([.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr)))]"#,
        "[false]\n",
        "",
        0,
    ),
    (
        r#"[first({p: .} | (.p | (1, error("x"))) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[limit(1; {p: ., q: 2} | (.p | (.[0] | (1, error("x")))) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    (
        r#"[first({p: .} | (.p | (1, error("x"))) | debug | (., ("B"|stderr)))]"#,
        "[1]\n",
        "[\"DEBUG:\",1]\n",
        0,
    ),
    (
        r#"[label $L | first([.[]] | (.[0] | (1, break $L)) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
    // Nothing stops the stream: the stages after the chain ran a stage at a time over its
    // output (stderr `BCC`), where jq runs them depth first (`CBC`).
    (
        r#"[.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr)) | (., ("C"|stderr))"#,
        "1\n\"C\"\n\"B\"\n\"C\"\n",
        "CBCjq: error (at <stdin>:0): x\n",
        5,
    ),
    // Already jq's and kept: the consumer asks past the output, or the chain is not
    // parenthesised.
    (
        r#"[[.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr))]"#,
        "",
        "Bjq: error (at <stdin>:0): x\n",
        5,
    ),
    (
        r#"try ([.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr))) catch ."#,
        "1\n\"B\"\n\"x\"\n",
        "B",
        0,
    ),
    (
        r#"[limit(2; [.[]] | (.[0] | (1, error("x"))) | (., ("B"|stderr)))]"#,
        "[1,\"B\"]\n",
        "B",
        0,
    ),
    (
        r#"[[.[]] | (.[0] | (1, error("x"))) | (error("y"), .)]"#,
        "",
        "jq: error (at <stdin>:0): y\n",
        5,
    ),
    (
        r#"[first([.[]] | .[0] | (1, error("x")) | (., ("B"|stderr)))]"#,
        "[1]\n",
        "",
        0,
    ),
];

#[test]
fn a_stage_after_a_one_output_fold_that_errors_stops_with_its_consumer_8389() -> Result<()> {
    for &(program, stdout, stderr, code) in ROWS {
        let want = (stdout.to_string(), stderr.to_string(), code);
        for program in [program.to_string(), format!("{DEF}{program}")] {
            let args = ["-c", program.as_str()];
            assert_eq!(run_jq_full(&args, Some(INPUT))?, want, "stdin: {program}");
            let read = format!("input | {program}");
            let n_args = ["-nc", read.as_str()];
            assert_eq!(
                run_jq_full(&n_args, Some(INPUT))?,
                want,
                "-n input: {program}"
            );
            let mut file = NamedTempFile::new()?;
            write!(file, "{INPUT}")?;
            let path = file.path().to_string_lossy().into_owned();
            let file_args = ["-c", program.as_str(), path.as_str()];
            let (out, err, exit) = run_jq_full(&file_args, None)?;
            assert_eq!(
                (out, err.replace(&path, "<stdin>"), exit),
                want,
                "file: {program}"
            );
            let slurped = format!(".[0] | {program}");
            let s_args = ["-sc", slurped.as_str()];
            assert_eq!(run_jq_full(&s_args, Some(INPUT))?, want, "-s: {program}");
            if program.starts_with("def") {
                assert_eq!(
                    run_jq_shipped(&args, Some(INPUT))?,
                    want,
                    "shipped: {program}"
                );
            }
        }
    }
    Ok(())
}
