//! #5526: a value the program built more than 384 levels deep crashed `succinctly jq` with a raw
//! Rust panic (exit 101) at the sites that splice it back into the AST (`last(f)`, `+=`, `//=`,
//! a fold's `$x`) or render it for `error(...)`. They became the refusal the re-index bridge gave,
//! `nesting depth exceeds limit of 384` at exit 5 with no panic line. Since #5554 the guard there
//! is the native-stack floor in jq mode, so below it every program answers as jq 1.7.1 does; past
//! it the same net reports `nesting depth exceeds limit of the native stack`, still exit 5.
//! `last(f)` no longer reaches a splice at all: since #5516 it shares the value instead of
//! splicing it back, and since #5540 so does `reduce ... as $x ([]; . + [$x])`.
//! `try error(<deep>)` left the list with #5497: jq's writer stops at its print depth, so the
//! message renders as jq's does and the program answers `1`.
//! Since #5761 `+=` and `//=` store the operand instead of rebuilding it, and the walk kept in its
//! place is cheap enough that a value past the floor fits; since #8868 a binder-free fold body
//! binds `$x` in a lexical environment without splicing it back either, so a fold whose body
//! introduces an inner `as` binder is the splice site the past-floor rows use.

use anyhow::Result;

use crate::run_jq_full;

const DEF: &str = "def f(n): if n == 0 then 0 else [f(n-1)] end;";

/// A value two million levels deep, built in linear time through `.[0] = .`'s owned door, and
/// deeper than the floor of both the release and the debug evaluation thread (#5554).
const PAST_THE_FLOOR: &str = "(reduce range(2000000) as $i ([]; .[0] = .)) as $v |";

/// A fold's `$x` read inside a body with an inner binder: declines the lexical fold environment
/// and is spliced back into the AST, so it walks the whole value.
const FOLD_SPLICE: &str = "reduce $v as $x (0; 0 as $y | if $x then 1 else 2 end)";

fn assert_refused(stdout: &str, stderr: &str, code: i32, what: &str) {
    assert_eq!(code, 5, "{what}: stderr={stderr:?}");
    assert_eq!(stdout, "", "{what}");
    assert!(
        stderr.contains("jq: error")
            && stderr.contains("nesting depth exceeds limit of the native stack"),
        "{what}: stderr={stderr:?}"
    );
    assert!(
        !stderr.contains("panicked"),
        "{what}: the panic line leaked: {stderr:?}"
    );
}

/// Under the floor the splice sites answer as jq 1.7.1 does (#5554).
#[test]
fn test_built_value_past_384_levels_answers_as_jq_at_every_splice_site_5554() -> Result<()> {
    for (args, input, filter) in [
        (
            &["-nc"][..],
            None,
            "reduce range(385) as $i (0; [.]) | length",
        ),
        // A fold's `$x` read where no step hands it on is still spliced back.
        (
            &["-nc"][..],
            None,
            "reduce f(400) as $x (0; if $x then 1 else 2 end)",
        ),
        (&["-nc"][..], None, "null | .a //= f(400) | length"),
        (
            &["-nc"][..],
            None,
            "last(foreach range(385) as $i (0;[.])) | length",
        ),
        // The lazy (document) route has its own nets.
        (
            &["-c"][..],
            Some("{}"),
            "reduce range(385) as $i (0; [.]) | length",
        ),
        (&["-c"][..], Some("{}"), ".a += f(400) | length"),
        (&["-c"][..], Some("{}"), ".a //= f(400) | length"),
    ] {
        let program = format!("{DEF} {filter}");
        let mut argv = args.to_vec();
        argv.push(&program);
        let (stdout, stderr, code) = run_jq_full(&argv, input)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("1\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn test_built_value_past_the_native_stack_floor_is_a_refusal_not_a_panic_5526() -> Result<()> {
    let program = format!("{PAST_THE_FLOOR} {FOLD_SPLICE}");
    let (stdout, stderr, code) = run_jq_full(&["-nc", &program], None)?;
    assert_refused(&stdout, &stderr, code, FOLD_SPLICE);
    // `+=` and `//=` store the operand (#5761), and a binder-free fold binds `$x` in the lexical
    // fold environment (#8868) without walking `$v`, so they answer without crashing.
    for (args, input, filter) in [
        (&["-nc"][..], None, "{\"a\": []} | .a += $v | length"),
        (&["-nc"][..], None, "null | .a //= $v | length"),
        (&["-c"][..], Some("{}"), ".a += $v | length"),
        (&["-c"][..], Some("{}"), ".a //= $v | length"),
        (
            &["-nc"][..],
            None,
            "reduce $v as $x (0; if $x then 1 else 2 end)",
        ),
        (
            &["-c"][..],
            Some("{}"),
            "reduce $v as $x (.; if $x then 1 else 2 end)",
        ),
    ] {
        let program = format!("{PAST_THE_FLOOR} {filter}");
        let mut argv = args.to_vec();
        argv.push(&program);
        let (stdout, stderr, code) = run_jq_full(&argv, input)?;
        if code != 0 {
            assert_refused(&stdout, &stderr, code, filter);
        } else {
            assert_eq!((stdout.as_str(), stderr.as_str()), ("1\n", ""), "{filter}");
        }
    }
    Ok(())
}

#[test]
fn test_built_value_past_the_native_stack_floor_on_document_input_5526() -> Result<()> {
    // The lazy (document) route has its own nets; the same splice over an input.
    let filter = "reduce $v as $x (.; 0 as $y | if $x then 1 else 2 end)";
    let program = format!("{PAST_THE_FLOOR} {filter}");
    let (stdout, stderr, code) = run_jq_full(&["-c", &program], Some("{}"))?;
    assert_refused(&stdout, &stderr, code, filter);
    Ok(())
}

/// #5497: rendering the raised value stops at jq's print depth, so it never reaches the ceiling,
/// on either route, and `try` sees the error as jq's does.
#[test]
fn test_error_of_a_built_value_past_the_tree_ceiling_answers_as_jq_5497() -> Result<()> {
    let program = format!("{DEF} try error(f(400)) catch 1");
    for (args, input) in [
        (&["-nc", &program][..], None),
        (&["-c", &program][..], Some("{}")),
    ] {
        let (stdout, stderr, code) = run_jq_full(args, input)?;
        assert_eq!((stdout.as_str(), stderr.as_str(), code), ("1\n", "", 0));
    }
    Ok(())
}

#[test]
fn test_refusal_is_per_document_and_try_cannot_swallow_it_5526() -> Result<()> {
    // The second document is still processed. As in jq, the exit status follows the *last*
    // document (`echo '1 2' | jq 'if . == 1 then error("x") else . end'` exits 0), so a refusal on
    // the first one reports on stderr and the run ends 0; the refusal's own exit 5 is the
    // single-document case above.
    let program = format!("{PAST_THE_FLOOR} if . == 1 then {FOLD_SPLICE} else . end");
    let (stdout, stderr, code) = run_jq_full(&["-c", &program], Some("1 2"))?;
    assert_eq!(stdout, "2\n", "stderr={stderr:?}");
    assert_eq!(code, 0);
    assert!(stderr.contains("nesting depth exceeds limit of the native stack"));
    assert!(!stderr.contains("panicked"), "stderr={stderr:?}");

    // A resource limit, not a catchable error: `try`/`catch` and `?` do not absorb it.
    let program = format!("{PAST_THE_FLOOR} try ({FOLD_SPLICE}) catch 0");
    let (stdout, stderr, code) = run_jq_full(&["-nc", &program], None)?;
    assert_refused(
        &stdout,
        &stderr,
        code,
        "try/catch around a deep fold splice",
    );
    Ok(())
}

#[test]
fn test_last_of_a_deep_value_answers_as_jq_does_5516() -> Result<()> {
    // `last(f)` hands the value on instead of rebuilding it (#5516), so nothing walks it past the
    // ceiling; jq 1.7.1 answers `1`, on both routes.
    let program = format!("{DEF} last(f(400)) | length");
    for (args, input) in [
        (&["-nc", program.as_str()][..], None),
        (&["-c", program.as_str()][..], Some("{}")),
    ] {
        let (stdout, stderr, code) = run_jq_full(args, input)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("1\n", 0),
            "{args:?}: stderr={stderr:?}"
        );
    }
    Ok(())
}
