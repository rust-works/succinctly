//! #8124: yq raises an `error` that is an object key, or a branch of a union key, after a stage
//! that matched nothing (`.a.x | {(("k", error("m"))): 1}` over `a: 1` is `Error: m`), as it does
//! over a node. The rewrite declined such a key, so the run printed nothing. Every yq row is
//! captured from yq v4.53.3 with `-o json -I0`.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const INPUT: &str = "a: 1\n";
const DOCS: &str = "a: 1\nb: 2\n---\nc: 3\nq: boom\n";

fn run(filter: &str, input: &str, eval_all: bool) -> Result<(String, String, i32)> {
    let mut args = vec!["-o", "json", "-I0"];
    if eval_all {
        args.push("--eval-all");
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &args)?;
    Ok((stdout, stderr.trim_end().to_string(), code))
}

/// `(filter, message)`: both tools raise `Error: <message>` over `a: 1` and print nothing.
const RAISES: &[(&str, &str)] = &[
    // The issue's table.
    (".a.x | {((\"k\", error(\"m\"))): 1}", "m"),
    (".a.x | {(error(.q)): 1}", "aborted"),
    (".a.x | {((\"k\", \"a\\(error(.q))\")): 1}", "aborted"),
    // A single key, whatever its message.
    (".a.x | {(error(\"m\")): 1}", "m"),
    ("select(false) | {(error(key)): 1}", "aborted"),
    ("select(false) | {(error(5)): 1}", "5"),
    ("select(false) | {(error(null)): 1}", "null"),
    ("select(false) | {(error(.a // \"d\")): 1}", "aborted"),
    ("select(false) | {(error(\"a\\(.)b\")): 1}", "ab"),
    ("select(false) | {(error((1, .b))): 1}", "1"),
    ("select(false) | {(error(error(\"n\"))): 1}", "n"),
    (".. | select(false) | {(error(\"m\")): 1}", "m"),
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
    // Around the object.
    (".a.x | {\"o\": {(error(\"m\")): 1}}", "m"),
    (".a.x | {(error(\"m\")): 1} | .", "m"),
    (".a.x | {(error(\"m\")): 1} + {\"y\": 1}", "m"),
    (".a.x | {(error(.q)): 1} // 2", "aborted"),
    ("(.a.x | {(error(.q)): 1}) // 2", "aborted"),
    ("[.a.x | {(error(\"m\")): 1}]", "m"),
    ("(.a.x | {(error(\"m\")): 1}) as $q | $q", "m"),
    ("map(.a.x | {(error(\"m\")): 1})", "m"),
    (
        "with_entries(select(false) | {(error(.key)): 1})",
        "aborted",
    ),
    (".a.x | with_dtf(\"2006\"; {(error(\"m\")): 1})", "m"),
];

#[test]
fn an_error_key_after_an_empty_stage_raises_8124() -> Result<()> {
    for (filter, message) in RAISES {
        let got = run(filter, INPUT, false)?;
        assert_eq!(
            got,
            (String::new(), format!("Error: {message}"), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// A collect written as a stage of its own is `[]` over the empty context, whatever it holds.
#[test]
fn a_collect_stage_over_an_error_key_is_empty_8124() -> Result<()> {
    let got = run(".a.x | [{(error(\"m\")): 1}]", INPUT, false)?;
    assert_eq!(got, ("[]\n".into(), String::new(), 0));
    Ok(())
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
        (".zz[] | {(error(\"m\")): 1}", false, "m"),
        (".zz[] | {(error(\"m\")): 1}", true, "m"),
        ("select(false) | {(error(.a // \"d\")): 1}", true, "aborted"),
    ] {
        let got = run(filter, DOCS, eval_all)?;
        assert_eq!(
            got,
            (String::new(), format!("Error: {message}"), 1),
            "{filter} eval_all={eval_all}"
        );
    }
    Ok(())
}

/// Recorded in `docs/compliance/yq/limitations.md`: under `--eval-all` a binding runs its body per
/// document (#2427), so the first document whose stage matched nothing raises, as a value position
/// does since #8096. yq v4.53.3 evaluates the stage over the whole list and raises `d` for both.
#[test]
fn recorded_an_error_key_behind_a_binding_under_eval_all_8124() -> Result<()> {
    for filter in [
        "\"z\" as $v | .a.x | {(error(.a // \"d\")): 1}",
        "\"z\" as $v | .a.x | {\"k\": error(.a // \"d\")}",
    ] {
        let got = run(filter, DOCS, true)?;
        assert_eq!(got, (String::new(), "Error: aborted".into(), 1), "{filter}");
    }
    Ok(())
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
        (
            ".r |= (select(false) | {(error(\"m\")): 1})",
            "{\"a\":1,\"r\":null}\n",
        ),
    ] {
        let got = run(filter, INPUT, false)?;
        assert_eq!(got, (expected.into(), String::new(), 0), "{filter}");
    }
    Ok(())
}

/// Recorded: a value that reads its input and a pipe as a key or a union branch still decline.
/// yq v4.53.3 raises `m` (or `x`) for each but the first pipe, which is `{"k":1}`, `{"j":1}`.
#[test]
fn recorded_error_key_shapes_that_still_decline_8124() -> Result<()> {
    for filter in [
        ".a.x | {(error(\"m\")): .}",
        ".a.x | {\"j\": ., (error(\"m\")): 1}",
        ".a.x | {((\"k\", (1 | \"j\"))): 1}",
        ".a.x | {((\"k\", (\"x\" | error(\"m\")))): 1}",
        ".a.x | {(\"x\" | error(\"m\")): 1}",
        ".a.x | {((\"x\" as $y | error($y))): 1}",
    ] {
        let got = run(filter, INPUT, false)?;
        assert_eq!(got, (String::new(), String::new(), 0), "{filter}");
    }
    Ok(())
}

/// Recorded: a key's value is evaluated before the keys after it, over a node as after an empty
/// stage, where yq v4.53.3 reads the whole union of keys first and raises `m`.
#[test]
fn recorded_a_value_raises_before_a_later_error_key_8124() -> Result<()> {
    for filter in [
        ".a.x | {((\"k\", error(\"m\"))): error(\"v\")}",
        ".a | {((\"k\", error(\"m\"))): error(\"v\")}",
    ] {
        let got = run(filter, INPUT, false)?;
        assert_eq!(got, (String::new(), "Error: v".into(), 1), "{filter}");
    }
    Ok(())
}

/// An operator's right side under a left side that may answer nothing holds no `error` key, so it
/// declines and the run answers as yq does: `(filter, output)` over `a: 1` / `b: [1, 2]`.
#[test]
fn an_error_key_beside_a_left_side_that_answers_nothing_8124() -> Result<()> {
    const K: &str = "{(error(\"m\")): 1}";
    let rows = [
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
        (".a.x | (1 | select(false)) + (1 + K) | 3", "3\n"),
        (".a.x | (1 | select(false)) + {\"o\": K} | 3", "3\n"),
        (
            ".a.x | (1 | select(false)) + {((\"k\", error(\"m\"))): 1} | 3",
            "3\n",
        ),
        (".a.x | (1 | select(false)) + {(error(.q)): 1} | 3", "3\n"),
        (".a.x | (1 | select(false)) and K | 3", "false\n"),
        (".a.x | (1 | select(false)) // K", ""),
        (".a.x | 1 // K", "1\n"),
        (".a.x | (1 | select(false)) == K | 3", "3\n"),
        (".a.x | (1 | select(false)) != K | 3", "3\n"),
        (".a.x | (1 | select(false)) < K | 3", "3\n"),
        (".a.x | (1 | select(false)) >= K | 3", "3\n"),
    ];
    for (filter, expected) in rows {
        let filter = filter.replace('K', K);
        let got = run(&filter, "a: 1\nb: [1, 2]\n", false)?;
        assert_eq!(got, (expected.into(), String::new(), 0), "{filter}");
    }
    Ok(())
}

/// An `error` key that yq evaluates still raises: `(filter, message)` over `a: 1` / `b: [1, 2]`.
#[test]
fn an_error_key_an_operator_evaluates_raises_8124() -> Result<()> {
    for (filter, message) in [
        (".a.x | {(error(\"m\")): 1} + (1 | select(false))", "m"),
        (".a.x | {(error(\"m\")): 1} + (1 | select(false)) | 3", "m"),
        (".a.x | {(error(\"m\")): 1} == (1 | select(false))", "m"),
        (".a.x | 1 + {(error(\"m\")): 1}", "m"),
        (".a.x | \"s\" == {(error(\"m\")): 1}", "m"),
        (".a.x | (1 | select(false), 1) + {(error(\"m\")): 1}", "m"),
        (".a.x | {(error(\"m\")): 1} + {(error(\"m\")): 1}", "m"),
        (".a.x | ({(error(\"m\")): 1} | .) + 1", "m"),
        (".a.x | false // {(error(\"m\")): 1}", "m"),
        (
            ".a.x | error((1 | select(false)) + {(error(\"m\")): 1})",
            "aborted",
        ),
        (
            ".a.x | error(({(error(.q)): 1} == (.b | select(false))), {(error(\"m\")): 1})",
            "aborted",
        ),
        (".b | map(select(. > 5) | {(error(\"m\")): 1})", "m"),
    ] {
        let got = run(filter, "a: 1\nb: [1, 2]\n", false)?;
        assert_eq!(
            got,
            (String::new(), format!("Error: {message}"), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// A `map` in a write's right side: yq v4.53.3 raises `m` over a non-empty sequence, where the
/// object declines here as before (recorded). Over an empty one both write `[]`.
#[test]
fn recorded_a_map_over_an_error_key_in_a_write_8124() -> Result<()> {
    for (filter, input, expected) in [
        (
            ".r = (.b | map(select(false) | {(error(\"m\")): 1}))",
            "a: 1\nb: []\n",
            "a: 1\nb: []\nr: []\n",
        ),
        (
            ".r = (.b | map(select(false) | {(error(\"m\")): 1}))",
            "a: 1\nb: [1, 2]\n",
            "a: 1\nb: [1, 2]\nr: []\n",
        ),
        (
            ".b |= map(select(false) | {(error(\"m\")): 1})",
            "a: 1\nb: [1, 2]\n",
            "a: 1\nb: []\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Recorded: where no `error` key is admitted yq v4.53.3 raises `m` for the first three; the
/// last two it answers `3` (the value form raised before #8124 too).
#[test]
fn recorded_error_keys_beside_an_operator_8124() -> Result<()> {
    let input = "a: 1\nb: [1, 2]\n";
    for (filter, expected) in [
        (".a.x | (1 | . + 1) + {(error(\"m\")): 1}", ("", "", 0)),
        (
            ".a.x | ((1 | select(false)) as $x ireduce ({(error(\"m\")): 1}; .))",
            ("", "", 0),
        ),
        (
            ".a.x | error({(error(\"m\")): 1})",
            ("", "Error: aborted", 1),
        ),
        (
            ".a.x | (1 | select(false)) + (([] | .[]) | {(error(\"m\")): 1}) | 3",
            ("", "Error: m", 1),
        ),
        (
            ".a.x | (1 | select(false)) + {\"k\": error(\"m\")} | 3",
            ("", "Error: m", 1),
        ),
    ] {
        let (stdout, stderr, code) = run(filter, input, false)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            expected,
            "{filter}"
        );
    }
    // The order two errors are raised in: yq raises `m`, then `v`.
    for (filter, message) in [
        (
            ".a | 1 + {((\"k\", error(\"m\"))): 1}",
            "!!map () cannot be added to a !!int ()",
        ),
        (
            ".a.x | 1 + {((\"k\", error(\"m\"))): 1}",
            "!!map () cannot be added to a !!int ()",
        ),
        (".a.x | {\"z\": (1, error(\"v\")), (error(\"m\")): 1}", "m"),
    ] {
        let got = run(filter, input, false)?;
        assert_eq!(
            got,
            (String::new(), format!("Error: {message}"), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// Recorded: a binding's source runs per document under `--eval-all` too (yq v4.53.3 raises `d`).
#[test]
fn recorded_an_error_key_in_a_bindings_source_under_eval_all_8124() -> Result<()> {
    let got = run(
        "(.a.x | {(error(.a // \"d\")): 1}) as $q | $q",
        "a: 1\nq: first\n---\na: {x: 1}\nq: second\n",
        true,
    )?;
    assert_eq!(got, (String::new(), "Error: aborted".into(), 1));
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
