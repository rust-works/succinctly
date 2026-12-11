//! #8698: `SUCCINCTLY_DEBUG_LOOP_ROUNDS`, the round cap a debug `succinctly jq` reads, so the CLI
//! tests of the loop caps run their boundaries at 2^17 rounds instead of 2^24. It moves every loop's
//! cap together (the call machine's, the shipped tail loop's and `while`/`until`'s); a value the
//! library does not take ends the run at exit 2; a release build compiles it out.

use std::process::Command;

use anyhow::Result;

#[cfg(debug_assertions)]
use crate::{run_jq_shipped_at_rounds, TEST_LOOP_ROUNDS};
use crate::{spawn_with_signal_retry, succinctly_bin, LOOP_ROUNDS_ENV};

/// `(stdout, stderr, exit)` of `succinctly jq -nc <filter>` with [`LOOP_ROUNDS_ENV`] set to
/// `rounds`, or unset.
fn run(filter: &str, rounds: Option<&str>) -> Result<(String, String, i32)> {
    let (output, exit) = spawn_with_signal_retry(
        || {
            let mut command = Command::new(succinctly_bin());
            command.args(["jq", "-nc", filter]);
            match rounds {
                Some(rounds) => command.env(LOOP_ROUNDS_ENV, rounds),
                None => command.env_remove(LOOP_ROUNDS_ENV),
            };
            command
        },
        None,
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
    ))
}

/// A tail loop of `end` rounds.
fn tail_loop(end: usize) -> String {
    format!("def f: if . >= {end} then . else . + 1 | f end; 0 | f")
}

/// The cap a debug build is given is the one each loop keeps, on the machine and in the shipped
/// evaluators alike: the cap's rounds answer and the next round is refused, by a tail loop and by
/// `until`, where the shipped cap answers both.
#[cfg(debug_assertions)]
#[test]
fn the_cap_given_is_every_loops_cap_8698() -> Result<()> {
    let cap = TEST_LOOP_ROUNDS;
    let small = cap.to_string();
    let refused = "jq: error (at <unknown>): f/0 exceeded maximum recursion depth\n";
    assert_eq!(
        run(&tail_loop(cap), Some(&small))?,
        (format!("{cap}\n"), String::new(), 0)
    );
    assert_eq!(
        run(&tail_loop(cap + 1), Some(&small))?,
        (String::new(), refused.to_string(), 5)
    );
    // Unset, the shipped cap of 2^24 answers it.
    assert_eq!(
        run(&tail_loop(cap + 1), None)?,
        (format!("{}\n", cap + 1), String::new(), 0)
    );
    // The shipped evaluators keep the same cap (the library's `set_loop_rounds`).
    assert_eq!(
        run_jq_shipped_at_rounds(&["-nc", &tail_loop(cap + 1)], None, Some(cap))?,
        (String::new(), refused.to_string(), 5)
    );
    let until = format!("def f: f; [0 | until(. >= {}; . + 1)] | length", cap + 1);
    let (stdout, stderr, exit) = run(&until, Some(&small))?;
    assert_eq!((stdout.as_str(), exit), ("", 5), "{until}: {stderr}");
    assert!(
        stderr.contains("until: maximum iterations exceeded"),
        "{stderr}"
    );
    Ok(())
}

/// A value that is not a number of rounds from 2^17 to 2^24 ends the run at exit 2 before it
/// prints anything, rather than leaving a test at the shipped cap.
#[cfg(debug_assertions)]
#[test]
fn a_value_the_library_does_not_take_exits_2_8698() -> Result<()> {
    for (value, why) in [
        (
            "131071",
            "is not a number of rounds from 131072 to 16777216",
        ),
        (
            "16777217",
            "is not a number of rounds from 131072 to 16777216",
        ),
        ("0", "is not a number of rounds from 131072 to 16777216"),
        ("", "is not a number of rounds"),
        ("1e6", "is not a number of rounds"),
        ("+131072", "is not a number of rounds"),
        ("99999999999999999999999", "is not a number of rounds"),
    ] {
        let (stdout, stderr, exit) = run(".", Some(value))?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), exit),
            (
                "",
                format!(
                    "succinctly: {LOOP_ROUNDS_ENV}={value} {why} (a debug-build test knob, #8698)\n"
                )
                .as_str(),
                2
            ),
            "{value:?}"
        );
    }
    // The ends of the range are taken.
    for value in ["131072", "16777216"] {
        assert_eq!(run(".", Some(value))?, ("null\n".into(), String::new(), 0));
    }
    Ok(())
}

/// A release build has no such variable: the shipped cap stands whatever it says.
#[cfg(not(debug_assertions))]
#[test]
fn a_release_build_reads_no_cap_8698() -> Result<()> {
    let end = (1 << 17) + 1;
    for value in ["131072", "nonsense"] {
        assert_eq!(
            run(&tail_loop(end), Some(value))?,
            (format!("{end}\n"), String::new(), 0)
        );
    }
    Ok(())
}
