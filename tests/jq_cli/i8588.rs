//! #8588: on the call machine (a recursive `def` in scope), a leaf over a document that reads one
//! key or index of a variable bound to a document node (`$x[1]`, `$x.a`) answers it from the bound
//! value's tree, where it wrote the whole value out and indexed it again for every read, so a
//! program over N elements was quadratic (14 s at 20,000 elements in a release build; the same
//! program without the `def` ran in 0.01 s). Every answer is unchanged: each row runs as written
//! (the shipped route) and under the `def`, and the answers are those of `/usr/bin/jq` 1.7.1 with
//! `-c`.

use std::time::{Duration, Instant};

use anyhow::Result;

use crate::run_jq_full;

/// A recursive `def` that routes the program to the call machine without running.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(program, input, stdout)`.
const ROWS: &[(&str, &str, &str)] = &[
    (
        ". as $x | map($x[1]) | .[1]",
        "[{\"a\":1},{\"a\":2},{\"a\":3}]",
        "{\"a\":2}\n",
    ),
    (
        ". as $x | [.[] | $x[1].a]",
        "[{\"a\":1},{\"a\":2},{\"a\":3}]",
        "[2,2,2]\n",
    ),
    (
        ". as $x | [.[] | $x[-1]] | length",
        "[1,2,3]",
        "3\n",
    ),
    (". as $x | [.[] | $x[5]]", "[1,2]", "[null,null]\n"),
    (
        ". as $x | [.[] | $x.a]",
        "[{\"a\":1},{\"a\":2}]",
        "jq: error",
    ),
    (
        ".o as $x | [.k[] | $x.a]",
        "{\"o\":{\"a\":7},\"k\":[1,2]}",
        "[7,7]\n",
    ),
    (". as $x | [.[] | $x[1]?]", "[1,2]", "[2,2]\n"),
];

#[test]
fn an_index_read_of_a_bound_node_answers_as_before_8588() -> Result<()> {
    for (program, input, expected) in ROWS {
        for prog in [program.to_string(), format!("{DEF}{program}")] {
            let (stdout, stderr, code) = run_jq_full(&["-c", &prog], Some(input))?;
            if *expected == "jq: error" {
                assert_eq!(code, 5, "{prog}: {stderr}");
                continue;
            }
            assert_eq!(
                (stdout.as_str(), code),
                (*expected, 0),
                "{prog} over {input}: {stderr}"
            );
        }
    }
    Ok(())
}

/// The program that took 14 s at 20,000 elements in a release build runs in a fraction of a second.
#[test]
fn a_bound_node_read_per_element_is_not_quadratic_8588() -> Result<()> {
    let n = 20_000;
    let input = format!(
        "[{}]",
        (0..n)
            .map(|i| format!("{{\"a\":{i}}}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    for program in [
        ". as $x | [.[] | $x[1]] | length",
        ". as $x | map($x[1]) | .[1]",
    ] {
        let started = Instant::now();
        let (stdout, stderr, code) =
            run_jq_full(&["-c", &format!("{DEF}{program}")], Some(&input))?;
        assert_eq!(code, 0, "{program}: {stderr}");
        assert!(!stdout.is_empty(), "{program}");
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{program}: {:?}",
            started.elapsed()
        );
    }
    Ok(())
}
