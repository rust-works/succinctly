//! #5505: yq drops the outputs a collected walk delivered before an error (a yq document answers
//! all or nothing), and jq mode must not: jq prints what came before an error. Every row is
//! `jq -nc PROGRAM` against what jq 1.7.1 (`/usr/bin/jq`) prints on stdout and as its exit status
//! (5, an uncaught error); the stderr text differs in its prefix (`jq: error (at <unknown>): x`).
//!
//! Item 3 streams `if`/`elif`, `first`/`limit`, `skip`, `label`/`break`, and `def` calls
//! (`FuncDef`/`DefCall`/`Shared`) in `path_context_step_each` so an outer `first`/`limit` stops
//! before asking a wrapped `recurse(.[]?; debug | true)` of nodes past the bound.

use anyhow::Result;

use crate::run_jq_full;

#[test]
fn test_a_walk_that_raises_late_prints_what_came_before_it_5505() -> Result<()> {
    let program = r#"[1,[2,3]] | recurse(.[]?; if . == 3 then error("x") else true end)"#;
    let (out, err, code) = run_jq_full(&["-n", "-c", program], None)?;
    assert_eq!(out, "[1,[2,3]]\n1\n[2,3]\n2\n");
    assert!(err.contains('x'), "{err}");
    assert_eq!(code, 5);
    Ok(())
}

/// Item 3 of #5505: every row passes its document on stdin (so the cursor walk runs through
/// `path_context_step_each`); stdout, exact `DEBUG:` line, and exit code match live
/// `/usr/bin/jq` 1.7.1 (with `path(EXPR)` in jq 1.7.1 for succinctly's `EXPR | path` extension).
#[test]
fn test_position_walk_streams_wrappers_into_limit_5505() -> Result<()> {
    const TREE: &str = r#"{"a":[1,[2,3]],"b":[4,5]}"#;
    const FLAT: &str = r#"{"a":1,"b":2}"#;
    const DEBUG_A: &str = "[\"DEBUG:\",[1,[2,3]]]\n";
    for (body, want_out, want_err) in [
        (
            "limit(2; if . then recurse(.[]?; debug | true) else empty end) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            "limit(2; if false then .a else recurse(.[]?; debug | true) end) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            "limit(2; if false then empty elif true then recurse(.[]?; debug | true) else empty end) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            "limit(2; if (true, false) then recurse(.[]?; debug | true) else empty end) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            r#"limit(2; if (true, error("E")) then recurse(.[]?; debug | true) else empty end) | path"#,
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            "limit(2; first(recurse(.[]?; debug | true))) | path",
            "[[]]\n",
            "",
        ),
        (
            "limit(2; limit(3; recurse(.[]?; debug | true))) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            "limit(2; limit(0; recurse(.[]?; debug | true))) | path",
            "[]\n",
            "",
        ),
        (
            "limit(2; limit(-1; recurse(.[]?; debug | true))) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            r#"limit(2; limit((3, error("E")); recurse(.[]?; debug | true))) | path"#,
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            "limit(2; label $o | recurse(.[]?; debug | true)) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            "limit(2; def w: recurse(.[]?; debug | true); w) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            "limit(2; def w(f): f; w(recurse(.[]?; debug | true))) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
        // `skip/2` is a jq 1.8 extension (not in jq 1.7.1).
        (
            "limit(1; skip(1; recurse(.[]?; debug | true))) | path",
            "[[\"a\"]]\n",
            DEBUG_A,
        ),
        (
            "limit(2; skip(0; recurse(.[]?; debug | true))) | path",
            "[[],[\"a\"]]\n",
            DEBUG_A,
        ),
    ] {
        let program = format!("[{body}]");
        let (out, err, code) = run_jq_full(&["-c", &program], Some(TREE))?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want_out, want_err, 0),
            "{body}"
        );
    }

    // Inner limit satisfaction/exhaustion, trailing error drop, label/break propagation, `?//`
    // retry with an empty alternative, and `last(first(...))` (`path_context_step_bounded`;
    // `last/1` and `skip/2` are jq 1.8 extensions).
    for (body, want_out) in [
        ("limit(2; (limit(1; .a, .b), .b)) | path", "[[\"a\"],[\"b\"]]\n"),
        (
            r#"limit(2; (limit(1; (.a, error("E"))), .b)) | path"#,
            "[[\"a\"],[\"b\"]]\n",
        ),
        ("limit(2; (limit(5; .a), .b)) | path", "[[\"a\"],[\"b\"]]\n"),
        ("limit(2; (label $o | .a, break $o, .b)) | path", "[[\"a\"]]\n"),
        (
            "(label $o | limit(2; (label $i | .a, break $o, .b))) | path",
            "[[\"a\"]]\n",
        ),
        ("last(first(.a, .b)) | path", "[[\"a\"]]\n"),
        (
            "limit(1; (limit(2; if (1 as $x ?// $y | if $x == 1 then true else empty end) then .a else .b end), .b)) | path",
            "[[\"a\"],[\"b\"]]\n",
        ),
        (
            r#"limit(1; skip((1, error("E")); .a, .b)) | path"#,
            "[[\"b\"]]\n",
        ),
    ] {
        let program = format!("[{body}]");
        let (out, err, code) = run_jq_full(&["-c", &program], Some(FLAT))?;
        assert_eq!((out.as_str(), err.as_str(), code), (want_out, "", 0), "{body}");
    }

    // Errors before the outer bound is met (and `?//` retry errors) still propagate.
    for (body, needle) in [
        (
            r#"limit(2; if (true, error("E")) then .a else empty end) | path"#,
            "E",
        ),
        (
            r#"limit(2; if true then error("E") else .a end) | path"#,
            "E",
        ),
        (
            r#"limit(1; (limit(2; if (1 as $x ?// $y | if $x == 1 then true else error("E") end) then .a else .b end), .b)) | path"#,
            "E",
        ),
        (
            r#"limit(1; if (1 as $x ?// $y | if $x == 1 then true else error("E") end) then .a else .b end) | path"#,
            "E",
        ),
        (r#"limit(2; limit("x"; .a)) | path"#, "cannot be subtracted"),
        ("limit(2; skip(-1; .a)) | path", "negative count"),
        (r#"limit(2; skip((1, error("E")); .a, .b)) | path"#, "E"),
    ] {
        let program = format!("[{body}]");
        let (out, err, code) = run_jq_full(&["-c", &program], Some(FLAT))?;
        assert_eq!((out.as_str(), code), ("", 5), "{body}: stderr={err:?}");
        assert!(err.contains(needle), "{body}: stderr={err:?}");
    }
    Ok(())
}
