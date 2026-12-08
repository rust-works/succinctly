//! #8370: succinctly's own OOM/capacity-guard refusals (`Cannot allocate ... for combinations`,
//! `combinations(n): n's arity overflowed ...`, `Cannot repeat string to ... bytes`,
//! `transpose: maximum output size exceeded`) are tagged `ErrorKind::ResourceLimit` and
//! uncatchable by `?`, `try ... catch`, and `?//` on every evaluator route, so a resource cap
//! never silently turns into an answer like `0` or `"c"`.
//!
//! Genuine jq runtime errors (`Array index too large`, user `error(...)` carrying identical text)
//! stay catchable, and streaming consumers that stop early (`first`, `limit`) still succeed.

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// A non-recursive `def` and a recursive `def` (which routes the program onto the call machine).
const DEF_PLAIN: &str = "def f: .; ";
const DEF_RECURSIVE: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

#[test]
fn combinations_capacity_refusals_are_uncatchable_8370() -> Result<()> {
    const CASES: &[(&str, &str, &str, &str)] = &[
        (
            "combinations(1000) huge product",
            "[1,2]",
            "[combinations(1000)]",
            "Cannot allocate 2^1000 elements for combinations",
        ),
        (
            "combinations(1000) on [1000,1000]",
            "[1000,1000]",
            "[combinations(1000)]",
            "Cannot allocate 2^1000 elements for combinations",
        ),
        (
            "combinations(63) try_reserve_exact failure",
            "[1,2]",
            "[combinations(63)]",
            "Cannot allocate 2^63 elements for combinations",
        ),
        (
            "combinations(4294967297) width cap",
            "[1]",
            "first(combinations(4294967297))",
            "Cannot allocate 4294967297 elements for combinations",
        ),
        (
            "combinations(n) arity sum overflow",
            "[1]",
            "combinations((9223372036854775807, 9223372036854775807, 3))",
            "arity overflowed",
        ),
        (
            "bare combinations Cartesian product overflow",
            "{}",
            "[range(100000)] as $a | [$a,$a,$a,$a,$a] | [combinations]",
            "Cannot allocate",
        ),
    ];

    for &(label, input, expr, want_err) in CASES {
        for spelling in [
            format!("[({expr})?] | length"),
            format!("[try ({expr})] | length"),
            format!(r#"try ({expr}) catch "c""#),
            format!("[. as $x ?// $y | if $x != null then ({expr}) else 1 end] | length"),
        ] {
            // Document cursor route (stdin -> eval_generic.rs).
            let (stdout, stderr, code) = run_jq_full(&["-c", &spelling], Some(input))?;
            assert_eq!(
                code, 5,
                "[{label}] cursor `{spelling}`: stdout={stdout:?} stderr={stderr:?}"
            );
            assert_eq!(stdout, "", "[{label}] cursor `{spelling}`");
            assert!(
                stderr.contains(want_err),
                "[{label}] cursor `{spelling}`: stderr={stderr:?} lacks {want_err:?}"
            );

            // Owned route (`-nc` -> eval.rs).
            let owned_prog = format!("{input} | {spelling}");
            let (stdout, stderr, code) = run_jq_full(&["-nc", &owned_prog], None)?;
            assert_eq!(
                code, 5,
                "[{label}] owned `{owned_prog}`: stdout={stdout:?} stderr={stderr:?}"
            );
            assert_eq!(stdout, "", "[{label}] owned `{owned_prog}`");
            assert!(
                stderr.contains(want_err),
                "[{label}] owned `{owned_prog}`: stderr={stderr:?} lacks {want_err:?}"
            );

            // Non-recursive `def f: .;` and shipped route.
            let def_prog = format!("{DEF_PLAIN}{spelling}");
            for (route, res) in [
                ("def-plain", run_jq_full(&["-c", &def_prog], Some(input))?),
                ("shipped", run_jq_shipped(&["-c", &def_prog], Some(input))?),
            ] {
                let (stdout, stderr, code) = res;
                assert_eq!(
                    code, 5,
                    "[{label}] {route} `{def_prog}`: stdout={stdout:?} stderr={stderr:?}"
                );
                assert_eq!(stdout, "", "[{label}] {route} `{def_prog}`");
                assert!(
                    stderr.contains(want_err),
                    "[{label}] {route} `{def_prog}`: stderr={stderr:?} lacks {want_err:?}"
                );
            }
        }
    }

    // Exact issue repro spellings: `[[combinations(1000)]?] | length` and
    // `try [combinations(1000)] catch "c"`.
    for spelling in [
        "[[combinations(1000)]?] | length",
        r#"try [combinations(1000)] catch "c""#,
    ] {
        let (stdout, stderr, code) = run_jq_full(&["-c", spelling], Some("[1,2]"))?;
        assert_eq!(code, 5, "`{spelling}`: stdout={stdout:?} stderr={stderr:?}");
        assert_eq!(stdout, "", "`{spelling}`");
        assert!(
            stderr.contains("Cannot allocate 2^1000 elements for combinations"),
            "`{spelling}`: stderr={stderr:?}"
        );
    }

    Ok(())
}

/// On the call machine (`def d($n): ...`) and path-mode `Interp` (dynamic `path(...)`),
/// `combinations` and sibling capacity refusals still fail loudly through `?` and
/// `try ... catch "c"` instead of silently answering `0` or `"c"`.
#[test]
fn call_machine_and_path_mode_do_not_catch_capacity_refusals_8370() -> Result<()> {
    for (label, input, program, want_err) in [
        (
            "call-machine combinations(4294967297) ?",
            "[1,2]",
            format!("{DEF_RECURSIVE}[[combinations(4294967297)]?] | length"),
            "range: maximum iterations exceeded",
        ),
        (
            "call-machine combinations(4294967297) try/catch",
            "[1,2]",
            format!(r#"{DEF_RECURSIVE}try [combinations(4294967297)] catch "c""#),
            "range: maximum iterations exceeded",
        ),
        (
            "call-machine string repeat ?",
            "null",
            format!(r#"{DEF_RECURSIVE}("ab" * 1e30)?"#),
            "Cannot repeat string to",
        ),
        (
            "call-machine string repeat try/catch",
            "null",
            format!(r#"{DEF_RECURSIVE}try ("ab" * 1e30) catch "c""#),
            "Cannot repeat string to",
        ),
        (
            "call-machine transpose cap try/catch",
            "null",
            format!(
                r#"{DEF_RECURSIVE}[[range(200000)]] + [range(100) | []] | try transpose catch "c""#
            ),
            "transpose: maximum output size exceeded",
        ),
        (
            "path-mode Interp string repeat ?",
            r#"{"a":1}"#,
            r#"def p: .a; (path(p) | empty), (("ab" * 1e30)?)"#.to_string(),
            "Cannot repeat string to",
        ),
        (
            "path-mode Interp string repeat try/catch",
            r#"{"a":1}"#,
            r#"def p: .a; (path(p) | empty), (try ("ab" * 1e30) catch "c")"#.to_string(),
            "Cannot repeat string to",
        ),
    ] {
        let (stdout, stderr, code) = run_jq_full(&["-c", &program], Some(input))?;
        assert_eq!(
            code, 5,
            "[{label}] `{program}`: stdout={stdout:?} stderr={stderr:?}"
        );
        assert_eq!(stdout, "", "[{label}] `{program}`");
        assert!(
            stderr.contains(want_err),
            "[{label}] `{program}`: stderr={stderr:?} lacks {want_err:?}"
        );
    }
    Ok(())
}

/// Sibling capacity refusals (`cannot_repeat_string`, compound `*=` string repeat, and
/// `transpose`'s output cap) are uncatchable through `?`, `try`, `try ... catch`, and `?//`.
#[test]
fn sibling_capacity_refusals_are_uncatchable_8370() -> Result<()> {
    for (label, input, expr, want_err) in [
        (
            "string repeat 1e30",
            "1",
            r#""ab" * 1e30"#,
            "Cannot repeat string to",
        ),
        (
            "string repeat infinite",
            "1",
            r#""ab" * infinite"#,
            "Cannot repeat string to",
        ),
        (
            "compound assign string repeat",
            r#"{"s":"ab","n":123456789012345678901234567890}"#,
            ".s *= .n",
            "Cannot repeat string to",
        ),
        (
            "transpose output size cap",
            "1",
            "[[range(200000)]] + [range(100) | []] | transpose",
            "transpose: maximum output size exceeded",
        ),
    ] {
        for spelling in [
            format!("[({expr})?] | length"),
            format!("[try ({expr})] | length"),
            format!(r#"try ({expr}) catch "c""#),
            format!("[. as $x ?// $y | if $x != null then ({expr}) else 1 end] | length"),
        ] {
            let (stdout, stderr, code) = run_jq_full(&["-c", &spelling], Some(input))?;
            assert_eq!(
                code, 5,
                "[{label}] `{spelling}`: stdout={stdout:?} stderr={stderr:?}"
            );
            assert_eq!(stdout, "", "[{label}] `{spelling}`");
            assert!(
                stderr.contains(want_err),
                "[{label}] `{spelling}`: stderr={stderr:?} lacks {want_err:?}"
            );
        }
    }
    Ok(())
}

/// Genuine jq runtime errors, user `error(...)` values with matching text, and early-stopping
/// streaming consumers over `combinations(1000)` are untouched.
#[test]
fn genuine_jq_errors_and_early_stops_stay_catchable_or_succeed_8370() -> Result<()> {
    for (input, filter, want) in [
        (
            "null",
            r#"try error("Cannot allocate 2^1000 elements for combinations") catch "user""#,
            r#""user""#,
        ),
        (
            "null",
            r#"[error("Cannot allocate 2^1000 elements for combinations")?] | length"#,
            "0",
        ),
        (
            "null",
            r#"try error("Cannot repeat string to 10 bytes") catch "user""#,
            r#""user""#,
        ),
        (
            "null",
            "try ([] | .[536870912] = 1) catch .",
            r#""Array index too large""#,
        ),
        ("[1,2]", "[first(combinations(1000))? | length]", "[1000]"),
        (
            "[1,2]",
            "[limit(2; combinations(1000)?) | length]",
            "[1000,1000]",
        ),
        (
            "[1,2]",
            r#"[limit(2; try combinations(1000) catch "c") | length]"#,
            "[1000,1000]",
        ),
    ] {
        let (stdout, stderr, code) = run_jq_full(&["-c", filter], Some(input))?;
        assert_eq!(code, 0, "`{filter}`: stderr={stderr:?}");
        assert_eq!(stderr, "", "`{filter}`");
        assert_eq!(stdout.trim_end(), want, "`{filter}`");
    }
    Ok(())
}
