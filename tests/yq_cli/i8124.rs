//! #8124: yq raises an `error` that is an object key, or a branch of a union key, after a stage
//! that matched nothing (`.a.x | {(("k", error("m"))): 1}` over `a: 1` is `Error: m`), as it does
//! over a node. The rewrite declined such a key, so the run printed nothing. The key is admitted
//! only in an object that is the re-emitted stage's own answer; an object inside anything else
//! declines as before. yq's answers are captured from yq v4.53.3 with `-o json -I0`.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const INPUT: &str = "a: 1\n";
const LIST: &str = "a: 1\nb: [1, 2]\n";
const DOCS: &str = "a: 1\nb: 2\n---\nc: 3\nq: boom\n";
const SOURCE_DOCS: &str = "a: 1\nq: first\n---\na: {x: 1}\nq: second\n";

/// The object most rows raise from.
const K: &str = "{(error(\"m\")): 1}";

fn run(filter: &str, input: &str, eval_all: bool) -> Result<(String, String, i32)> {
    let mut args = vec!["-o", "json", "-I0"];
    if eval_all {
        args.push("--eval-all");
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &args)?;
    Ok((stdout, stderr.trim_end().to_string(), code))
}

/// `filter` (with `K` spelled out) raises `Error: <message>` and prints nothing.
fn raises(filter: &str, input: &str, eval_all: bool, message: &str) -> Result<()> {
    let filter = filter.replace('K', K);
    let got = run(&filter, input, eval_all)?;
    assert_eq!(
        got,
        (String::new(), format!("Error: {message}"), 1),
        "{filter} eval_all={eval_all}"
    );
    Ok(())
}

/// `filter` (with `K` spelled out) prints `expected` and succeeds.
fn prints(filter: &str, input: &str, expected: &str) -> Result<()> {
    let filter = filter.replace('K', K);
    let got = run(&filter, input, false)?;
    assert_eq!(got, (expected.into(), String::new(), 0), "{filter}");
    Ok(())
}

/// `(filter, message)`: both tools raise `Error: <message>` over `a: 1`.
#[test]
fn an_error_key_after_an_empty_stage_raises_8124() -> Result<()> {
    for (filter, message) in [
        // The issue's table.
        (".a.x | {((\"k\", error(\"m\"))): 1}", "m"),
        (".a.x | {(error(.q)): 1}", "aborted"),
        (".a.x | {((\"k\", \"a\\(error(.q))\")): 1}", "aborted"),
        // A single key, whatever its message.
        (".a.x | K", "m"),
        ("select(false) | {(error(key)): 1}", "aborted"),
        ("select(false) | {(error(5)): 1}", "5"),
        ("select(false) | {(error(null)): 1}", "null"),
        ("select(false) | {(error(.a // \"d\")): 1}", "aborted"),
        ("select(false) | {(error(\"a\\(.)b\")): 1}", "ab"),
        ("select(false) | {(error((1, .b))): 1}", "1"),
        ("select(false) | {(error(error(\"n\"))): 1}", "n"),
        (".. | select(false) | K", "m"),
        ("\"z\" as $v | .a.x | {((error($v), \"k\")): 1}", "z"),
        // A union branch, first, last, nested or beside a branch that answers nothing.
        (".a.x | {((error(\"m\"), \"k\")): 1}", "m"),
        (".a.x | {((error(\"a\"), error(\"b\"))): 1}", "a"),
        (".a.x | {((\"k\", (\"j\", error(\"m\")))): 1}", "m"),
        (".a.x | {((\"k\", error(.q), \"j\")): 1}", "aborted"),
        (".a.x | {((.b, error(\"m\"))): 1}", "m"),
        (".a.x | {((error(\"m\"), .b)): 1}", "m"),
        (".a.x | {((\"k\", error(\"m\"), .b)): 1}", "m"),
        (".a.x | {((\"a\\(.)\", error(\"m\"))): 1}", "m"),
        (".zz[] | {((\"k\", error(\"m\"))): 1}", "m"),
        // Beside other entries: the first error in yq's order.
        (".a.x | {((\"k\", error(\"m\"))): 1, \"j\": 2}", "m"),
        (".a.x | {\"x\": 1, (error(\"k2\")): 2}", "k2"),
        (".a.x | {\"x\": error(\"v1\"), (error(\"k2\")): 2}", "v1"),
        (".a.x | {(error(\"k1\")): error(\"v1\")}", "k1"),
        (".a.x | {(error(\"k1\")): 1, (error(\"k2\")): 2}", "k1"),
        // A union of objects, in parentheses, and later stages.
        (".a.x | ((K))", "m"),
        (".a.x | (K, {\"a\": 1})", "m"),
        (".a.x | ({\"a\": 1}, ({((error(\"m\"), \"k\")): 1}))", "m"),
        (".a.x | K, {(error(\"n\")): 1}", "m"),
        (".a.x | K | .", "m"),
        ("select(false) | K | . | 3", "m"),
        (".zz[] | map(.) | K", "m"),
        (".zz[] | K | length", "m"),
        // A union of stages is asked branch by branch.
        (".a.x | (K, 7)", "m"),
    ] {
        raises(filter, INPUT, false, message)?;
    }
    Ok(())
}

/// A pipe inside a collection, a call or an object value re-emits a stage of its own, which is
/// that object, so it raises there too, as in yq.
#[test]
fn an_error_key_in_an_inner_pipe_raises_8124() -> Result<()> {
    for (filter, message) in [
        ("[.a.x | K]", "m"),
        ("map(.a.x | K)", "m"),
        (
            "with_entries(select(false) | {(error(.key)): 1})",
            "aborted",
        ),
        ("{\"o\": (.a.x | K)}", "m"),
        (".a.x | (K | .)", "m"),
        ("(.a.x | K), 7", "m"),
        ("(.a.x | K) | 3", "m"),
    ] {
        raises(filter, INPUT, false, message)?;
    }
    raises(".b | map(select(. > 5) | K)", LIST, false, "m")?;
    // A collect written as a stage of its own is `[]` over the empty context, whatever it holds.
    prints(".a.x | [K]", INPUT, "[]\n")
}

/// Several documents, with and without `--eval-all`: `(filter, eval_all, message)`.
#[test]
fn an_error_key_after_an_empty_stage_over_documents_8124() -> Result<()> {
    for (filter, eval_all, message) in [
        // The first document's `.a.x` matches nothing, so it raises, where `null` or the second
        // document's value was raised before.
        (".a.x | {(error(.q)): 1}", false, "aborted"),
        (".a.x | {(error(key)): 1}", false, "aborted"),
        (".a.x | {(error(.a // \"d\")): 1}", false, "aborted"),
        // Under `--eval-all` the list is not empty (the second document's `.a.x` is `null`).
        (".a.x | {(error(key)): 1}", true, "x"),
        (".a.x | {(error(.a // \"d\")): 1}", true, "d"),
        (".a.x | {((\"k\", error(\"m\"))): 1}", true, "m"),
        (".zz[] | K", false, "m"),
        (".zz[] | K", true, "m"),
        ("select(false) | {(error(.a // \"d\")): 1}", true, "aborted"),
    ] {
        raises(filter, DOCS, eval_all, message)?;
    }
    // A binding's source declines, so under `--eval-all` the second document raises, as in yq.
    raises(
        "(.a.x | {(error(.a // \"d\")): 1}) as $q | $q",
        SOURCE_DOCS,
        true,
        "d",
    )
}

/// An operand under a left side that answers nothing: `(filter, output)` over `a: 1` /
/// `b: [1, 2]`, yq's answers.
#[test]
fn an_error_key_beside_a_left_side_that_answers_nothing_8124() -> Result<()> {
    for (filter, expected) in [
        (".a.x | (1 | select(false)) + K | 3", "3\n"),
        (".a + (.zz | (1 | select(false)) + K)", "1\n"),
        (".a.x | ((1 | select(false)) + K) as $q | 3", "3\n"),
        (".b | map(select(false) | (1 | select(false)) + K)", "[]\n"),
        (".b[] | select(. > 5) | (1 | select(false)) + K", ""),
        (".a.x | ((1 | select(false)) + K) // 7", ""),
        (".a.x | {\"k\": ((1 | select(false)) + K)}", ""),
        (".a.x | ([] | .[]) + K", ""),
        (".a.x | ({\"z\": (1 | select(false))}) + K", ""),
        (".a.x | with_dtf(\"2006\"; (1 | select(false)) + K)", ""),
        (".a.x | (1 | select(false)) == K | 3", "3\n"),
        (".a.x | (1 | select(false)) != K | 3", "3\n"),
        (".a.x | (1 | select(false)) < K | 3", "3\n"),
        (".a.x | (1 | select(false)) >= K | 3", "3\n"),
        (".a.x | (1 | select(false)) and K | 3", "false\n"),
        (".a.x | (1 | select(false)) // K", ""),
        (".a.x | 1 // K", "1\n"),
        // An arithmetic operand's pipe declines its own stage too.
        (".a.x | (1 | select(false)) + (([] | .[]) | K) | 3", "3\n"),
    ] {
        prints(filter, LIST, expected)?;
    }
    raises(
        ".a.x | error((1 | select(false)) + K)",
        LIST,
        false,
        "aborted",
    )
}

/// Recorded in `docs/compliance/yq/limitations.md`: an object inside something else declines as
/// before, where yq v4.53.3 raises `m` (`aborted` for `.q`, `x` for `$y`).
#[test]
fn recorded_error_keys_that_still_decline_8124() -> Result<()> {
    for (filter, printed) in [
        (".a.x | {\"o\": K}", ""),
        (".a.x | K + {\"y\": 1}", ""),
        (".a.x | 1 + K", ""),
        (".a.x | K + (1 | select(false))", ""),
        (".a.x | K == 1", ""),
        (".a.x | false // K", "false\n"),
        (".a.x | K // 2", ""),
        (".a.x | {(error(.q)): 1} // 2", ""),
        (".a.x | with_dtf(\"2006\"; K)", ""),
        (".a.x | (K as $q | $q)", ""),
        (".a.x | (1 as $v | K)", ""),
        (".a.x | ((1 | select(false)) as $x ireduce (K; .))", ""),
        (".a.x | (K as $x ireduce (0; .))", "0\n"),
        // The object declines for another reason.
        (".a.x | {(error(\"m\")): .}", ""),
        (".a.x | {\"j\": ., (error(\"m\")): 1}", ""),
        (".a.x | {((\"k\", (1 | \"j\"))): 1}", ""),
        (".a.x | {((\"k\", (\"x\" | error(\"m\")))): 1}", ""),
        (".a.x | {(\"x\" | error(\"m\")): 1}", ""),
        (".a.x | {((\"x\" as $y | error($y))): 1}", ""),
    ] {
        prints(filter, INPUT, printed)?;
    }
    raises(".a.x | error(K)", INPUT, false, "aborted")
}

/// Recorded: a comparison reads its operands outside yq's read-only scope, so a pipe inside one
/// re-emits its `error` key where yq v4.53.3 skips the operand (it prints nothing).
#[test]
fn recorded_a_comparisons_inner_pipe_raises_8124() -> Result<()> {
    raises(
        ".a.x | ((1 | select(false)) > (([] | .[]) | K)) // 7",
        LIST,
        false,
        "m",
    )
}

/// Recorded: inside a write's right side the object declines as before (yq v4.53.3 raises).
#[test]
fn recorded_an_error_key_in_a_writes_right_side_declines_8124() -> Result<()> {
    for (filter, expected) in [
        (".r = (.a.x | {(error(.q)): 1})", "{\"a\":1,\"r\":null}\n"),
        (
            ".r = (.a.x | {((\"k\", error(\"m\"))): 1})",
            "{\"a\":1,\"r\":null}\n",
        ),
        // The branch whose message answers nothing drops out, and the object is built around the
        // other.
        (
            ".r = (.a.x | {((\"k\", error(.q))): 1})",
            "{\"a\":1,\"r\":{\"k\":1}}\n",
        ),
        (".r |= (select(false) | K)", "{\"a\":1,\"r\":null}\n"),
    ] {
        prints(filter, INPUT, expected)?;
    }
    Ok(())
}

/// A `map` in a write's right side: yq v4.53.3 raises `m` over a non-empty sequence, where the
/// object declines here as before (recorded). Over an empty one both write `[]`.
#[test]
fn recorded_a_map_over_an_error_key_in_a_write_8124() -> Result<()> {
    for (filter, input, expected) in [
        (
            ".r = (.b | map(select(false) | K))",
            "a: 1\nb: []\n",
            "a: 1\nb: []\nr: []\n",
        ),
        (
            ".r = (.b | map(select(false) | K))",
            "a: 1\nb: [1, 2]\n",
            "a: 1\nb: [1, 2]\nr: []\n",
        ),
        (
            ".b |= map(select(false) | K)",
            "a: 1\nb: [1, 2]\n",
            "a: 1\nb: []\n",
        ),
    ] {
        let filter = filter.replace('K', K);
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(&filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Recorded: under `--eval-all` a binding runs its body per document (#2427), so the first
/// document whose stage matched nothing raises, as a value position does since #8096.
/// yq v4.53.3 evaluates the stage over the whole list and raises `d` for both.
#[test]
fn recorded_an_error_key_behind_a_binding_under_eval_all_8124() -> Result<()> {
    for filter in [
        "\"z\" as $v | .a.x | {(error(.a // \"d\")): 1}",
        "\"z\" as $v | .a.x | {\"k\": error(.a // \"d\")}",
    ] {
        raises(filter, DOCS, true, "aborted")?;
    }
    Ok(())
}

/// Recorded: a key's value is evaluated before the keys after it, over a node as after an empty
/// stage, where yq v4.53.3 raises `m`, `m` and `v`.
#[test]
fn recorded_the_order_of_two_errors_8124() -> Result<()> {
    for (filter, message) in [
        (".a.x | {((\"k\", error(\"m\"))): error(\"v\")}", "v"),
        (".a | {((\"k\", error(\"m\"))): error(\"v\")}", "v"),
        (".a.x | {\"z\": (1, error(\"v\")), (error(\"m\")): 1}", "m"),
    ] {
        raises(filter, INPUT, false, message)?;
    }
    Ok(())
}

/// jq mode is unchanged (jq 1.7.1, captured from `/usr/bin/jq`): its pipe loops zero times over an
/// empty stage.
#[test]
fn jq_error_key_after_an_empty_stage_is_unchanged_8124() -> Result<()> {
    for filter in [
        "empty | {(error(\"m\")): 1}",
        ".a[] | {((\"k\", error(\"m\"))): 1}",
    ] {
        let (stdout, code) = run_jq_stdin(filter, "{\"a\":[]}\n", &["-c"])?;
        assert_eq!((stdout.as_str(), code), ("", 0), "{filter}");
    }
    Ok(())
}
