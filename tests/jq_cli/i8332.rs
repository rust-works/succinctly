//! #8332: the shipped evaluators lost the jq-only half of the settle rule, but for one check at an
//! `as` source, so a tree recursion that combines two calls is held on the native stack again,
//! one frame per live call, where the call machine (the default) holds it in its own state.
//! These pin the floor that leaves on the shipped evaluators (`run_jq_shipped`, the machine off,
//! on the CLI's evaluation stack): every row answers at the floor, and is refused before the
//! bound, where it answered at 16 and deeper before #8332.
//!
//! The floor is set by native stack bytes, not by a frame count, so it moves with the build's
//! frame sizes. Measured on an Apple M4 Pro and an AMD Ryzen 9 7950X (#8332):
//!
//! | Build                                              | trees      | #7928      |
//! |----------------------------------------------------|------------|------------|
//! | unoptimised (`cargo test`, the `deep-recursion` and Linux ARM64 legs) | 12 / 13 | 10 / 11 |
//! | `opt-level=1` (the x86_64 and macOS `cli-gated` legs) | 15 / 16 | 13 / 14    |
//! | instrumented (`cargo llvm-cov`, the coverage shards) | 12 / 13  | 10 / 11    |
//! | release, no LTO                                    | 12 / 13    | 10 / 11    |
//!
//! ("a / b": the deepest depth that answers / the first refused.) So a row asserts that it answers
//! at the least of these floors and that some depth no deeper than a bound past the greatest is
//! refused, searching for it, rather than fixing the refused depth, which held in one build only
//! (`scripts/deep-recursion-tests.sh` records the same trap for #7377 and #7378). Every answer
//! is jq 1.7.1's (`/usr/bin/jq -nc`).

use anyhow::Result;

use crate::run_jq_shipped;

/// Run `program(n)` on the shipped evaluators at `floor`, which must answer `answer(floor)`, then
/// at each depth past it until one is refused with the depth limit's words, no deeper than
/// `bound`; a depth before that must answer `answer(n)`. Answers the depth refused. With an
/// `input` the program reads it (`-c`); without one it runs under `-n`.
fn refused_past_the_floor(
    program: impl Fn(u32) -> String,
    input: impl Fn(u32) -> Option<String>,
    answer: impl Fn(u32) -> String,
    floor: u32,
    bound: u32,
) -> Result<u32> {
    let run = |n: u32| {
        let input = input(n);
        let flag = if input.is_some() { "-c" } else { "-nc" };
        run_jq_shipped(&[flag, &program(n)], input.as_deref())
    };
    let (out, err, code) = run(floor)?;
    assert_eq!(
        (out.as_str(), code),
        (answer(floor).as_str(), 0),
        "depth {floor}: {err}"
    );
    for n in floor + 1..=bound {
        let (out, err, code) = run(n)?;
        if code == 0 {
            assert_eq!(out, answer(n), "depth {n}");
            continue;
        }
        assert_eq!((out.as_str(), code), ("", 5), "depth {n}: {err}");
        assert!(
            err.trim_end().ends_with("exceeded maximum recursion depth"),
            "depth {n}: {err}"
        );
        return Ok(n);
    }
    panic!("answered at every depth to {bound}: the floor moved");
}

/// `1` nested in pairs `n` deep: a binary tree of `2^n` leaves.
fn binary_tree(n: u32) -> String {
    let mut tree = "1".to_string();
    for _ in 0..n {
        tree = format!("[{tree},{tree}]");
    }
    tree
}

/// The bare-parameter pipe (#7460): `f(n - 1) | f(n - 1)` with `n` a closure, which the tail-call
/// loop does not run in place (the `$n` pipe it does, and keeps its depth).
#[test]
fn a_bare_parameter_pipe_has_a_floor_on_the_shipped_evaluators_8332() -> Result<()> {
    refused_past_the_floor(
        |n| format!("def f(n): if n == 0 then . + 1 else f(n - 1) | f(n - 1) end; 0 | f({n})"),
        |_| None,
        |n| format!("{}\n", 1u64 << n),
        12,
        18,
    )?;
    Ok(())
}

/// A `+` over a leaf the shared rule does not settle (#7713's `try 1`), and the binary tree's
/// `count` through pipe operands.
#[test]
fn a_tree_recursion_has_a_floor_on_the_shipped_evaluators_8332() -> Result<()> {
    refused_past_the_floor(
        |n| {
            format!(
                "def own: try 1; def t($n): if $n == 0 then own else t($n - 1) + t($n - 1) end; \
                 0 | t({n})"
            )
        },
        |_| None,
        |n| format!("{}\n", 1u64 << n),
        12,
        18,
    )?;
    refused_past_the_floor(
        |_| {
            "def count: if type == \"array\" then (.[0] | count) + (.[1] | count) else 1 end; \
             count"
                .to_string()
        },
        |n| Some(binary_tree(n)),
        |n| format!("{}\n", 1u64 << n),
        12,
        18,
    )?;
    Ok(())
}

/// Two calls combined by an operator, each under `first` (#7787).
#[test]
fn a_combination_has_a_floor_on_the_shipped_evaluators_8332() -> Result<()> {
    refused_past_the_floor(
        |n| {
            format!(
                "def t($n): if $n <= 0 then 1 else first(t($n-1)) + first(t($n-1)) end; \
                 [0 | t({n})] | length"
            )
        },
        |_| None,
        |_| "1\n".to_string(),
        12,
        18,
    )?;
    Ok(())
}

/// #7928's `try` closure down a doubly recursive call (#8331's program), whose output cap keeps
/// its cost linear: depth 10 answers jq's `5120`.
#[test]
fn a_try_closure_argument_has_a_floor_on_the_shipped_evaluators_8332() -> Result<()> {
    refused_past_the_floor(
        |n| {
            format!(
                "def f(g; $n): if $n > 0 then f(try (g + (1, error(\"x\"))) catch 0; $n - 1) \
                 + f(g; $n - 1) else g end; first(f(null; {n}) | select(. > 30))"
            )
        },
        |_| None,
        |n| format!("{}\n", u64::from(n) << (n - 1)),
        10,
        16,
    )?;
    Ok(())
}
