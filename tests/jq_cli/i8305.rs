//! #8305: a stage that answers more than once, after a value the shipped evaluator holds lazily
//! (`keys`, `keys_unsorted`, `map(f)`, `[.[]]`), ran through the collecting evaluator before the
//! consumer could stop it. `combinations(1000)` there refused its 2^1000 rows, which jq never
//! builds because `limit`/`first` stop it after the rows they take, and a `?` turned the refusal
//! into no output, so `[limit(2; (keys_unsorted | combinations(1000)?) // 1) | length]` answered
//! `[1]` where jq streams `[1000,1000]`; a `stderr` past the stop printed what jq never reaches.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c`, the same
//! program and the same input. Each row runs as written, with a recursive `def` in scope (the call
//! machine's route), and on the shipped evaluators with that `def` (`run_jq_shipped`), over one
//! document on stdin, over two (the second answers on its own), through `-n` and `input`, and
//! through `-s`.

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// A recursive `def` the program never calls: its presence is what hands the program to the
/// call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

const INPUT: &str = r#"{"a":[1,2],"b":[3,4]}"#;

/// `(program, stdout)`: each answers with nothing on stderr and exit 0.
const ROWS: &[(&str, &str)] = &[
    (
        "[limit(2; (keys_unsorted | combinations(1000)?) // 1) | length]",
        "[1000,1000]",
    ),
    (
        "[limit(2; (keys_unsorted | combinations(1000)) // 1) | length]",
        "[1000,1000]",
    ),
    (
        "[first((keys_unsorted | combinations(1000)?) // 1) | length]",
        "[1000]",
    ),
    (
        "[limit(2; try (keys_unsorted | combinations(1000)) catch .) | length]",
        "[1000,1000]",
    ),
    ("[first(keys | combinations(1000)) | length]", "[1000]"),
    ("[first(map(.) | combinations(1000)) | length]", "[1000]"),
    ("[first([.[]] | combinations(1000)) | length]", "[1000]"),
    ("isempty(keys | combinations(1000))", "false"),
    (
        "[label $o | keys | combinations(1000) | length, break $o]",
        "[1000]",
    ),
    // The stop reaches the stage before its effect.
    (r#"[first(keys | (1, ("B" | stderr)))]"#, "[1]"),
    (r#"[first(map(.) | (1, ("B" | stderr)))]"#, "[1]"),
    (r#"[limit(1; [.[]] | (.[0], ("B" | stderr)))]"#, "[[1,2]]"),
    // A chain whose head the lazy fold reads natively (`.[0]`, a slice, an object's `.k`) streams
    // the rest of the chain, a generator after `[]` included.
    (
        "[limit(2; ([.[]] | .[0:1][] | combinations(1000)?) // 1) | length]",
        "[1000,1000]",
    ),
    (
        "[limit(1; [.[]] | (.[0] | combinations(1000))) | length]",
        "[1000]",
    ),
    (
        r#"[first({a: .a, b: .b} | .a[] | (., ("B" | stderr)))]"#,
        "[1]",
    ),
    (r#"[first([.[]] | .[0][] | (., ("B" | stderr)))]"#, "[1]"),
    // A stage whose head is itself a chain (`((.p | f) | g)`) over a lazy object or sequence
    // streams too: the object's chain arm reads only a plain head natively.
    (
        "[first({p: .a, q: .b} | ((.p | combinations(1000)) | length))]",
        "[1000]",
    ),
    (
        r#"[first({p: .a, q: .b} | ((.p | (1, ("B" | stderr))) | .))]"#,
        "[1]",
    ),
    (
        r#"[limit(1; {p: .a, q: .b} | ((.p | .[], ("B" | stderr)) | .))]"#,
        "[1]",
    ),
    (
        r#"[limit(1; [.a, .b] | ((.[0] | .[], ("B" | stderr)) | .))]"#,
        "[1]",
    ),
    // A parenthesised stage headed by `.` over a lazy sequence streams the rest of its chain.
    (r#"[first([.[]] | (. | .[0][], ("B"|stderr)))]"#, "[1]"),
    (
        "[first([.[]] | (. | combinations(1000))) | length]",
        "[1000]",
    ),
    ("isempty([.[]] | (. | combinations(1000)))", "false"),
    (r#"[first([.[]] | ((.) | .[0][], ("B"|stderr)))]"#, "[1]"),
    (
        r#"[first([.[]] | (. | (. | .[0][], ("B"|stderr))))]"#,
        "[1]",
    ),
    (
        r#"[label $o | [.[]] | (. | .[0][], ("B"|stderr)) | ., break $o]"#,
        "[1]",
    ),
    (r#"[limit(1; [.[]] | (. | .[0][], ("B"|stderr)))]"#, "[1]"),
    // A chain whose heads nest after a constructed object (#8369's `obj_pipe_iter` shape): the
    // stop still ends the chain, so nothing past the element taken runs, or raises.
    (
        r#"[limit(1; {p: .a, q: .b} | ((.p | .[]) | (., ("B"|stderr))))]"#,
        "[1]",
    ),
    (
        r#"[limit(1; {p: .a} | ((.p | .[]) | if . == 2 then error("past") else . end))]"#,
        "[1]",
    ),
    (
        r#"[first({p: .a, q: .b} | (((.p | .[]) | . * 10) | (., error("past"))))]"#,
        "[10]",
    ),
    (
        "[limit(3; {p: .a, q: .b} | ((.p | .[]) | . * 10))]",
        "[10,20]",
    ),
];

fn expect(
    route: &str,
    args: &[&str],
    input: &str,
    answer: (String, String, i32),
    stdout: &str,
) -> Result<()> {
    assert_eq!(
        answer,
        (stdout.to_string(), String::new(), 0),
        "{route}: {args:?} over {input}"
    );
    Ok(())
}

#[test]
fn a_generator_after_a_lazy_value_stops_with_its_consumer_8305() -> Result<()> {
    let two = format!("{INPUT}\n{INPUT}");
    for &(program, answer) in ROWS {
        let one = format!("{answer}\n");
        let twice = format!("{answer}\n{answer}\n");
        for program in [program.to_string(), format!("{DEF}{program}")] {
            let args = ["-c", program.as_str()];
            expect(
                "stdin",
                &args,
                INPUT,
                run_jq_full(&args, Some(INPUT))?,
                &one,
            )?;
            expect(
                "two documents",
                &args,
                &two,
                run_jq_full(&args, Some(&two))?,
                &twice,
            )?;
            let input = format!("input | {program}");
            let n_args = ["-nc", input.as_str()];
            expect(
                "-n input",
                &n_args,
                INPUT,
                run_jq_full(&n_args, Some(INPUT))?,
                &one,
            )?;
            let slurped = format!(".[0] | {program}");
            let s_args = ["-sc", slurped.as_str()];
            expect(
                "-s",
                &s_args,
                INPUT,
                run_jq_full(&s_args, Some(INPUT))?,
                &one,
            )?;
            if program.starts_with("def") {
                expect(
                    "shipped",
                    &args,
                    INPUT,
                    run_jq_shipped(&args, Some(INPUT))?,
                    &one,
                )?;
            }
        }
    }
    Ok(())
}

/// A `debug` past the stop is not reached: jq prints one `DEBUG` line, for the element `first`
/// takes.
#[test]
fn a_debug_after_a_parenthesised_identity_head_runs_once_8305() -> Result<()> {
    let program = "[first([.[]] | (. | .[0][] | debug))]";
    for program in [program.to_string(), format!("{DEF}{program}")] {
        let args = ["-c", program.as_str()];
        assert_eq!(
            run_jq_full(&args, Some(INPUT))?,
            ("[1]\n".to_string(), "[\"DEBUG:\",1]\n".to_string(), 0),
            "{program}"
        );
    }
    Ok(())
}

/// A chain after a constructed object that the lazy fold cannot read the head of natively (a
/// nested head, `.[]`) runs as the stream it is: each `debug` or `stderr` fires in jq's order
/// and only for the outputs jq reaches before the error, not a stage at a time (#8369 review).
/// A single-level chain whose head it reads natively does too (#8375), and the chains whose
/// effects were already in jq's order keep it.
/// `(input, program, stdout, stderr, exit)`, each captured from jq 1.7.1 with the input on stdin
/// without a trailing newline; jq answers the same through `-n` and `input` and through `-s`.
#[test]
fn a_chain_after_a_constructed_object_fires_its_effects_in_jq_order_8305() -> Result<()> {
    const ROWS: &[(&str, &str, &str, &str, i32)] = &[
        (
            INPUT,
            "[{p: .a} | ((.p | (.[], 5)) | debug | .[])]",
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0): Cannot iterate over number (1)\n",
            5,
        ),
        (
            INPUT,
            "[{p: .a} | (.[] | .[] | debug | error)]",
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0) (not a string): 1\n",
            5,
        ),
        (
            INPUT,
            r#"[{p: .a} | ((.p | (.[], 5)) | (., ("B"|stderr)) | error)]"#,
            "",
            "jq: error (at <stdin>:0) (not a string): 1\n",
            5,
        ),
        (
            INPUT,
            "[limit(-1; {p: .a} | ((.p | (.[], 5)) | debug | .[]))]",
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0): Cannot iterate over number (1)\n",
            5,
        ),
        (
            INPUT,
            r#"[{p: .a} | ((.p | .[] | ("S"|stderr), .) | debug)]"#,
            "[\"S\",1,\"S\",2]\n",
            "S[\"DEBUG:\",\"S\"]\n[\"DEBUG:\",1]\nS[\"DEBUG:\",\"S\"]\n[\"DEBUG:\",2]\n",
            0,
        ),
        // A single-level chain whose head is read natively streams its rest too (the #8375
        // shape, which main folds a stage at a time).
        (
            INPUT,
            "[{p: .a} | (.p | (.[], 5) | debug | .[])]",
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0): Cannot iterate over number (1)\n",
            5,
        ),
        (
            INPUT,
            r#"[{p: .a} | (.p | (., ("B"|stderr)) | (., error("x")))]"#,
            "",
            "jq: error (at <stdin>:0): x\n",
            5,
        ),
        // The #8375 family that was already in jq's order: unparenthesised, after a lazy
        // sequence, under `?`, and a chain whose stages each answer once before the error.
        (
            INPUT,
            "[{p: .a} | .p | (.[], 5) | debug | .[]]",
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0): Cannot iterate over number (1)\n",
            5,
        ),
        (
            INPUT,
            "[map(.) | (.[0] | (.[], 5) | debug | .[])]",
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0): Cannot iterate over number (1)\n",
            5,
        ),
        (
            INPUT,
            r#"[[.[]] | (first | (., ("B"|stderr)) | (., error("x")))]"#,
            "",
            "jq: error (at <stdin>:0): x\n",
            5,
        ),
        (
            INPUT,
            "[{p: .a} | (.p | (.[], 5) | debug | .[])?]",
            "[]\n",
            "[\"DEBUG:\",1]\n",
            0,
        ),
        (
            INPUT,
            "[{p: .a} | (.p | .[] | debug | error)]",
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0) (not a string): 1\n",
            5,
        ),
        (
            r#"{"a":"s","b":[1]}"#,
            r#"[({q: .b, p: .a} | (.[] | $__loc__.line | debug | error | type)) // "d"]"#,
            "",
            "[\"DEBUG:\",1]\njq: error (at <stdin>:0) (not a string): 1\n",
            5,
        ),
    ];
    for &(input, program, stdout, stderr, code) in ROWS {
        for program in [program.to_string(), format!("{DEF}{program}")] {
            let args = ["-c", program.as_str()];
            let want = (stdout.to_string(), stderr.to_string(), code);
            assert_eq!(run_jq_full(&args, Some(input))?, want, "{program}");
            let read = format!("input | {program}");
            let n_args = ["-nc", read.as_str()];
            assert_eq!(
                run_jq_full(&n_args, Some(input))?,
                want,
                "-n input: {program}"
            );
            let slurped = format!(".[0] | {program}");
            let s_args = ["-sc", slurped.as_str()];
            assert_eq!(run_jq_full(&s_args, Some(input))?, want, "-s: {program}");
            if program.starts_with("def") {
                assert_eq!(
                    run_jq_shipped(&args, Some(input))?,
                    want,
                    "shipped: {program}"
                );
            }
        }
    }
    Ok(())
}
