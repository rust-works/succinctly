//! #5505: a `recurse(f; cond)` whose `cond` raises late no longer converts every output delivered
//! before the raise (a cursor to its whole subtree) for a partial prefix that a yq document never
//! reads: it answers all or nothing. `recurse(f; cond)` is `--jq-extensions` surface, so these rows
//! have no yq capture; each is what the build before the change printed, so they pin that the
//! change moves the cost and not an answer, whether the raise ends the run or a consumer that stops
//! before it (`first`, `limit`, `isempty`, `any`, `all`) never reaches it.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const WALK: &str = r#"recurse(.[]?; if . == 3 then error("x") else true end)"#;

/// `(program around WALK, stdout, stderr, exit code)`.
const ROWS: &[(&str, &str, &str, i32)] = &[
    ("[W | 1]", "", "Error: x\n", 1),
    ("[W]", "", "Error: x\n", 1),
    ("W | 1", "", "Error: x\n", 1),
    ("[W] // \"alt\"", "", "Error: x\n", 1),
    ("(W | 1) // \"alt\"", "", "Error: x\n", 1),
    ("first(W)", "1\n", "", 0),
    ("[limit(2; W)]", "[[1,[2,3]],1]\n", "", 0),
    ("isempty(W)", "false\n", "", 0),
    ("any(W; . == 1)", "true\n", "", 0),
    ("all(W; . != 2)", "false\n", "", 0),
    // A consumer that reads the outputs before the raise sees them: `try`, `?` and a comma take the
    // streaming route, which this change does not touch.
    (
        "try W catch \"c\"",
        "[1,[2,3]]\n1\n[2,3]\n2\n\"c\"\n",
        "",
        0,
    ),
    ("(1, W, 2)?", "1\n[1,[2,3]]\n1\n[2,3]\n2\n", "", 0),
    ("try (1, (W | 1)) catch 7", "1\n7\n", "", 0),
    ("try ([W]) catch \"c\"", "\"c\"\n", "", 0),
];

#[test]
fn test_a_recurse_cond_that_raises_late_answers_as_before_5505() -> Result<()> {
    for (program, want_out, want_err, want_code) in ROWS {
        let filter = format!("[1,[2,3]] | {}", program.replace('W', WALK));
        let (out, err, code) = run_yq_stdin_with_stderr(
            &filter,
            "null\n",
            &["--jq-extensions", "-n", "-o=json", "-I=0"],
        )?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*want_out, *want_err, *want_code),
            "{program}"
        );
    }
    Ok(())
}

/// Item 3 of #5505: `if`/`elif`, `limit`, `skip`, `label`/`break`, and `def` calls stream in
/// `path_context_step_each` so an outer `limit` stops before asking `recurse(.[]?; debug | true)`
/// of nodes past the bound. These are `--jq-extensions` syntax (real yq v4.53.3's lexer rejects
/// them); the expected paths and `DEBUG:` counts match live `/usr/bin/jq` 1.7.1.
#[test]
fn test_yq_position_walk_streams_wrappers_into_limit_5505() -> Result<()> {
    const TREE: &str = "a: [1, [2, 3]]\nb: [4, 5]\n";
    const ARGS: &[&str] = &["--jq-extensions", "-o=json", "-I=0"];
    for (filter, want_out, want_debug) in [
        (
            "[limit(2; if . then recurse(.[]?; debug | true) else empty end) | path]",
            "[[],[\"a\"]]\n",
            1,
        ),
        (
            "[limit(2; if false then empty elif true then recurse(.[]?; debug | true) else empty end) | path]",
            "[[],[\"a\"]]\n",
            1,
        ),
        (
            "[limit(2; limit(3; recurse(.[]?; debug | true))) | path]",
            "[[],[\"a\"]]\n",
            1,
        ),
        (
            "[limit(2; limit(0; recurse(.[]?; debug | true))) | path]",
            "[]\n",
            0,
        ),
        (
            "[limit(1; skip(1; recurse(.[]?; debug | true))) | path]",
            "[[\"a\"]]\n",
            1,
        ),
        (
            "[limit(2; label $o | recurse(.[]?; debug | true)) | path]",
            "[[],[\"a\"]]\n",
            1,
        ),
        (
            "[limit(2; def w(f): f; w(recurse(.[]?; debug | true))) | path]",
            "[[],[\"a\"]]\n",
            1,
        ),
        (
            "[limit(2; (label $o | .a, break $o, .b)) | path]",
            "[[\"a\"]]\n",
            0,
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, TREE, ARGS)?;
        assert_eq!((out.as_str(), code), (want_out, 0), "{filter}: err={err:?}");
        assert_eq!(
            err.matches("DEBUG:").count(),
            want_debug,
            "{filter}: {err:?}"
        );
    }
    Ok(())
}
