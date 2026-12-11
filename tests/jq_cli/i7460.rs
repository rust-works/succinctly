//! #7460: a tree recursion that pipes one call of itself into the next (`f($n - 1) | f($n - 1)`)
//! ran the second call inside the first call's output sink, so every call made stayed on the native
//! stack until the outermost returned, and 8,192 calls at depth 13 were refused with `f/1 exceeded
//! maximum recursion depth`. The expected outputs are jq 1.7.1's (`/usr/bin/jq`), and jq 1.8.2's
//! are the same.

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// `(program, jq -nc stdout)`.
const ROWS: &[(&str, &str)] = &[
    (
        "def f($n): if $n == 0 then . + 1 else f($n - 1) | f($n - 1) end; 0 | f(13)",
        "8192\n",
    ),
    (
        "def f($n): if $n == 0 then . + 1 else f($n - 1) | f($n - 1) end; 0 | f(16)",
        "65536\n",
    ),
    // Bare parameters: the argument is read lazily, a chain of closures one link a level.
    (
        "def f(n): if n == 0 then . + 1 else f(n - 1) | f(n - 1) end; 0 | f(14)",
        "16384\n",
    ),
    // A depth-first walk that threads its count through the value, 10,000 nodes deep 13.
    (
        "def dfs($m; $i): (if $i <= $m then .c += 1 else . end) \
         | if $i > $m then . else dfs($m; $i * 2) | dfs($m; $i * 2 + 1) end; \
         {c: 0} | dfs(10000; 1) | .c",
        "10000\n",
    ),
    // Each level binds what it computes with `as`, and a local def recurses (Rosetta Code's
    // Peano curve, three ways where it has nine).
    (
        "def peano($lg): def p($x; $lg): if $lg == 1 then . + [$x] \
         else (($lg / 3) | floor) as $lg | p($x; $lg) | p($x + $lg; $lg) | p($x + 2 * $lg; $lg) \
         end; p(0; $lg); [] | peano(19683) | length",
        "19683\n",
    ),
    // A memoised recursion whose calls are `as` sources and whose answer is stored with
    // `setpath` (Rosetta Code's Hofstadter Q sequence; a release build stopped at `Q(1000)`).
    (
        "def Q: def Q(n): n as $n | (if . == null then [1, 1, 1] else . end) as $q \
         | if $q[$n] != null then $q else $q | Q($n - 1) as $q1 | $q1 | Q($n - 2) as $q2 \
         | $q2 | Q($n - $q2[$n - 1]) as $q3 | $q3 | Q($n - $q3[$n - 2]) as $q4 \
         | ($q4[$n - $q4[$n - 1]] + $q4[$n - $q4[$n - 2]]) as $ans | $q4 | setpath([$n]; $ans) end; \
         . as $n | null | Q($n) | .[$n]; 1000 | Q",
        "502\n",
    ),
    // Three calls in a row, and a call in parentheses.
    (
        "def f($n): if $n == 0 then . + 1 else f($n - 1) | (f($n - 1)) | f($n - 1) end; 0 | f(9)",
        "19683\n",
    ),
];

#[test]
fn a_recursion_piping_one_call_into_the_next_holds_its_depth_7460() -> Result<()> {
    for (program, stdout) in ROWS {
        let (out, err, code) = run_jq_full(&["-nc", program], None)?;
        assert_eq!((out.as_str(), code), (*stdout, 0), "{program}: {err}");
    }
    Ok(())
}

/// On the shipped evaluators the protection stays: a recursion a million calls deep is refused
/// with the resource limit's words, not an overflow. Since #7977's step 6 the call machine takes
/// the program by default and answers it as jq 1.7.1 does (`1000000`, on a stack of its own on the
/// heap), and the shipped evaluators keep the refusal (`run_jq_shipped`).
#[test]
fn a_million_deep_recursion_answers_on_the_machine_and_is_refused_on_the_shipped_route_7460(
) -> Result<()> {
    let program = "def f($n): if $n == 0 then 0 else 1 + f($n - 1) end; f(1000000)";
    let (out, err, code) = run_jq_full(&["-nc", program], None)?;
    assert_eq!((out.as_str(), code, err.as_str()), ("1000000\n", 0, ""));
    let (out, err, code) = run_jq_shipped(&["-nc", program], None)?;
    assert_eq!(
        (out.as_str(), code, err.trim_end()),
        (
            "",
            5,
            "jq: error (at <unknown>): f/1 exceeded maximum recursion depth"
        )
    );
    Ok(())
}

/// The rows on the shipped evaluators (`run_jq_shipped`, the machine off), which still run them in
/// yq mode, through the library's `set_call_machine(false)` and `eval_lenient`'s second run
/// (#8332), and for an extension program the machine declines or gives back: since #8332 the one
/// jq-mode settle check they keep, an `as` source that is a call to a def that may recurse and
/// answers once (`tail_call::recursive_call_answers_once`), holds the memoised Q at 1,600, where
/// without it Q is refused from about 770 (a release build) or 980 (a debug one). jq 1.7.1
/// answers each (`/usr/bin/jq -nc`). The bare-parameter pipe is left to
/// `the_shipped_evaluators_answer_a_two_call_pipe_to_depth_12_8332`.
#[test]
fn the_rows_hold_their_depth_on_the_shipped_evaluators_7460() -> Result<()> {
    let q1600 = ROWS[5].0.replace("1000 | Q", "1600 | Q");
    let rows = ROWS
        .iter()
        .copied()
        .filter(|(program, _)| !program.starts_with("def f(n):"))
        .chain([(q1600.as_str(), "811\n")]);
    for (program, stdout) in rows {
        let (out, err, code) = run_jq_shipped(&["-nc", program], None)?;
        assert_eq!((out.as_str(), code), (stdout, 0), "{program}: {err}");
    }
    Ok(())
}

/// The bare-parameter pipe at depth 16 on the call machine, which runs it by default; the shipped
/// evaluators held it there until #8332 deleted their pipe-head settle. jq 1.7.1 answers it
/// (`/usr/bin/jq -nc`).
#[test]
fn the_bare_parameter_pipe_answers_at_depth_16_on_the_machine_7460() -> Result<()> {
    let program = "def f(n): if n == 0 then . + 1 else f(n - 1) | f(n - 1) end; 0 | f(16)";
    let (out, err, code) = run_jq_full(&["-nc", program], None)?;
    assert_eq!((out.as_str(), code), ("65536\n", 0), "{program}: {err}");
    Ok(())
}

/// The shipped evaluators' floor for a two-call pipe since #8332 (`run_jq_shipped`, the machine
/// off): without the pipe-head settle the bare-parameter pipe answers at depth 12 and is refused
/// at 13, in debug and release builds on an Apple M4 Pro and an AMD Ryzen 9 7950X. (The `$n`
/// pipe keeps its depth: the tail-call loop runs its second call in place.) Pinned on purpose: a
/// change to the floor is a change to ADR-0032's #8332 amendment. jq 1.7.1 answers both
/// (`/usr/bin/jq -nc`).
#[test]
fn the_shipped_evaluators_answer_a_two_call_pipe_to_depth_12_8332() -> Result<()> {
    let pipe =
        |n: u32| format!("def f(n): if n == 0 then . + 1 else f(n - 1) | f(n - 1) end; 0 | f({n})");
    let (out, err, code) = run_jq_shipped(&["-nc", &pipe(12)], None)?;
    assert_eq!((out.as_str(), code), ("4096\n", 0), "{err}");
    let (out, err, code) = run_jq_shipped(&["-nc", &pipe(13)], None)?;
    assert_eq!((out.as_str(), code), ("", 5));
    assert!(
        err.trim_end().ends_with("exceeded maximum recursion depth"),
        "{err}"
    );
    Ok(())
}
