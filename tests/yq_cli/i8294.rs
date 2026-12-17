//! #8294, #7405: yq runs one pipe stage over all of its inputs before the next one starts, so of
//! the errors a pipe can raise it reports the earliest stage's. Every message here is
//! `yq v4.53.3`'s.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

/// The `Error:` line `succinctly yq -o json FILTER` reports for `input`.
fn error(filter: &str, input: &str) -> Result<String> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o", "json"])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    Ok(stderr.trim_end().to_owned())
}

#[test]
fn an_earlier_stages_error_wins_over_a_later_stages() -> Result<()> {
    let multiply = "Error: cannot multiply !!map with !!int";
    for filter in [
        "(.a[] | (. * 2)) | error(\"late\")",
        ".a[] | (. * 2) | error(\"late\")",
        "(.a[] as $x | $x * 2) | error(\"late\")",
        "(.a | .[] | . * 2) | error(\"late\")",
        "(.a[] | select(true) | . * 2) | error(\"late\")",
        "((.a[] | (. * 2)) // 0) | error(\"late\")",
        "[(.a[] | . * 2) | error(\"late\")]",
    ] {
        assert_eq!(error(filter, "a: [1, {}]\n")?, multiply, "{filter}");
    }
    Ok(())
}

#[test]
fn a_select_chain_reports_the_first_selects_error() -> Result<()> {
    let chain = "select(. != 3 or error(\"a\")) | select(tag != \"!!str\" or error(\"b\"))";
    for filter in [
        format!(".[] | {chain}"),
        format!("[.[] | {chain}]"),
        format!("[.. | {chain}]"),
    ] {
        assert_eq!(error(&filter, "- x\n- 3\n")?, "Error: a", "{filter}");
    }
    Ok(())
}

#[test]
fn a_later_stages_error_stands_where_no_earlier_stage_raises() -> Result<()> {
    assert_eq!(
        error(".a[] | error(\"first\")", "a: [1, 2]\n")?,
        "Error: first"
    );
    assert_eq!(
        error(".a[] | . * 2 | error(\"late\")", "a: [1, 2]\n")?,
        "Error: late"
    );
    Ok(())
}

/// The stages before one that is not run again (`key`, a write) are still asked.
#[test]
fn the_stages_before_one_that_is_not_run_again_are_still_asked() -> Result<()> {
    for filter in [
        ".a[] | (. * 2) | (.x = 1) | error(\"late\")",
        ".a[] | (. * 2) | key | error(\"late\")",
    ] {
        assert_eq!(
            error(filter, "a: [1, {}]\n")?,
            "Error: cannot multiply !!map with !!int",
            "{filter}"
        );
    }
    Ok(())
}

/// A builtin with an effect is not run again, so the stage behind it prints nothing more.
#[test]
fn a_stage_that_prints_is_not_run_again() -> Result<()> {
    for halt in ["halt_error", "halt_error(3)", "stderr"] {
        let filter = format!(".a[] | (select(. == 1) // {halt}) | error(\"x\")");
        let (_, stderr, _) =
            run_yq_stdin_with_stderr(&filter, "a: [1, 2]\n", &["--jq-extensions"])?;
        assert_eq!(stderr.trim_end(), "Error: x", "{filter}");
    }
    Ok(())
}

/// A user function as the last stage is not run again, so it does not stop the earlier stages
/// from being asked. `def` is a `--jq-extensions` extension, so yq has no answer of its own here.
#[test]
fn a_last_stage_that_calls_a_function_still_loses_to_an_earlier_one() -> Result<()> {
    let (_, stderr, code) = run_yq_stdin_with_stderr(
        "def fail: error(\"late\"); (.a[] | . * 2) | fail",
        "a: [1, {}]\n",
        &["--jq-extensions"],
    )?;
    assert_eq!(
        (stderr.trim_end(), code),
        ("Error: cannot multiply !!map with !!int", 1)
    );
    Ok(())
}

/// Stages that are not run a second time keep the error they raised.
#[test]
fn a_stage_that_may_not_end_is_not_run_again() -> Result<()> {
    let (_, stderr, code) = run_yq_stdin_with_stderr(
        "range(infinite) | error(\"first\")",
        "a: 1\n",
        &["--jq-extensions"],
    )?;
    assert_eq!((stderr.trim_end(), code), ("Error: first", 1));
    Ok(())
}

/// Running a stage again at every level of a recursion would take 2^40 evaluations: a `def`
/// argument, and a stage holding many nested pipes, keep the error they raised.
#[test]
fn a_recursion_or_a_deep_nest_of_pipes_is_not_run_again_at_every_level() -> Result<()> {
    let recursion =
        "def f(n): if n == 0 then error(\"deep\") else f(n - 1 | select(true)) end; f(40)";
    let nest = format!("{}error(\"deep\"){}", "[".repeat(40), "] | .".repeat(40));
    for filter in [recursion, nest.as_str()] {
        let (_, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\n", &["--jq-extensions"])?;
        assert_eq!((stderr.trim_end(), code), ("Error: deep", 1), "{filter}");
    }
    Ok(())
}

/// jq runs each input through the whole pipe, so there the later stage's error comes first.
#[test]
fn jq_mode_keeps_jqs_order() -> Result<()> {
    let (stdout, code) = run_jq_stdin(
        "try (.a[] | . * 2 | error(\"late\")) catch .",
        "{\"a\":[1,{}]}",
        &["-c"],
    )?;
    assert_eq!((stdout.trim_end(), code), ("\"late\"", 0));
    Ok(())
}
