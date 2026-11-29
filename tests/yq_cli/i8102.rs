//! #8102: yq builds an interpolated string once over an empty context, as it does a literal
//! (#6943), and a `\(E)` part that answers nothing there reads as `""`, as it does over a node:
//! `select(false) | "a\(1)"` is `"a1"` and `select(false) | "a\(.)"` is `"a"`. It used to answer
//! nothing. Every row is captured from yq v4.53.3 with `-o json -I0`.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

/// `(filter, output)` over `x: [1, 2, 3]`.
const ROWS: &[(&str, &str)] = &[
    // The issue's table.
    ("[.x[] | select(false) | \"a\\(1)\"]", "[\"a1\"]"),
    ("[.x[] | select(false) | \"a\\(.)\"]", "[\"a\"]"),
    ("[.x[] | select(false) | \"lit\"]", "[\"lit\"]"),
    ("[.x[] | \"a\\(.)\"]", "[\"a1\",\"a2\",\"a3\"]"),
    // Each part over the empty context: re-emitted, or `""`.
    ("[select(false) | \"a\\(.x)\"]", "[\"a\"]"),
    ("[select(false) | \"a\\(.x[0])b\"]", "[\"ab\"]"),
    ("[select(false) | \"\\(1)\\(.)\\(2)\"]", "[\"12\"]"),
    ("[select(false) | \"\\(.)\"]", "[\"\"]"),
    ("[select(false) | \"a\\(1, 2)\"]", "[\"a1\"]"),
    ("[select(false) | \"a\\([1])\"]", "[\"a[]\"]"),
    ("[select(false) | \"a\\(1 + 1)\"]", "[\"a2\"]"),
    ("[select(false) | \"a\\(. // 5)\"]", "[\"a\"]"),
    ("[select(false) | \"\\(key)\"]", "[\"\"]"),
    ("[select(false) | \"a\\(1 | select(false))\"]", "[\"a\"]"),
    ("[select(false) | \"a\\(. as $v | 3)\"]", "[\"a3\"]"),
    ("[select(false) | \"a\\(1 as $v | $v)\"]", "[\"a1\"]"),
    // Around an interpolation: a later stage, an operator, an object value and key, `//`, a
    // union, a collection, a binding, a fold's INIT and `with_dtf`.
    ("[select(false) | \"a\\(1)\" | length]", "[2]"),
    ("[select(false) | (\"a\\(1)\" + \"b\")]", "[\"a1b\"]"),
    ("[select(false) | {\"k\": \"a\\(1)\"}]", "[{\"k\":\"a1\"}]"),
    ("[select(false) | {\"k\": \"a\\(.)\"}]", "[{\"k\":\"a\"}]"),
    ("[select(false) | {(\"a\\(1)\"): 1}]", "[{\"a1\":1}]"),
    (
        "[select(false) | {(\"a\\(.)\"): \"b\\(.)\"}]",
        "[{\"a\":\"b\"}]",
    ),
    ("[select(false) | (\"a\\(.)\" // 1)]", "[\"a\"]"),
    ("[select(false) | (\"a\\(.)\" == \"a\")]", "[true]"),
    ("[select(false) | (\"a\\(.)\", 2)]", "[\"a\",2]"),
    ("[select(false) | [\"a\\(.)\"]]", "[[]]"),
    ("[select(false) | (\"a\\(.)\" as $v | $v)]", "[\"a\"]"),
    (
        "[select(false) | (.[] as $x ireduce (\"a\\(.)\"; .))]",
        "[\"a\"]",
    ),
    (
        "[select(false) | with_dtf(\"2006\"; \"a\\(.)\")]",
        "[\"a\"]",
    ),
    // A later empty stage re-emits in its turn, and an absent key's iteration is empty too.
    (
        "[.x[] | select(false) | \"a\\(.)\" | select(false) | \"b\\(.)\"]",
        "[\"b\"]",
    ),
    ("[.zz[] | \"a\\(.)\"]", "[\"a\"]"),
    ("[.x[] | select(. > 1) | \"a\\(.)\"]", "[\"a2\",\"a3\"]"),
    // A write's right side.
    (".x = (.zz | \"a\\(.)\")", "{\"x\":\"a\"}"),
    (".x |= (select(false) | \"a\\(.)\")", "{\"x\":\"a\"}"),
];

#[test]
fn an_interpolation_after_an_empty_stage_answers_once_8102() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "x: [1, 2, 3]\n", &["-o", "json", "-I0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A part that raises over the empty context raises (yq v4.53.3: `Error: aborted`).
#[test]
fn an_interpolation_part_that_raises_after_an_empty_stage_8102() -> Result<()> {
    for filter in [
        "[select(false) | \"a\\(error(.q))\"]",
        "[select(false) | \"a\\(.x | error(.q))b\"]",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "x: [1, 2, 3]\n", &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: aborted", 1),
            "{filter}"
        );
    }
    Ok(())
}

/// jq mode is unchanged (jq 1.7.1, captured from `/usr/bin/jq`): its pipe loops zero times over an
/// empty stage.
#[test]
fn jq_interpolation_after_an_empty_stage_is_unchanged_8102() -> Result<()> {
    for (filter, expected) in [
        ("[.x[] | select(false) | \"a\\(1)\"]", "[]"),
        ("[.x[] | select(false) | \"a\\(.)\"]", "[]"),
        ("[.x[] | \"a\\(.)\"]", "[\"a1\",\"a2\",\"a3\"]"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, "{\"x\":[1,2,3]}\n", &["-c"])?;
        assert_eq!((stdout.trim_end(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

/// A `map` whose body ends in an interpolation is answered through the list walk, which keeps the
/// flow style of the sequence it maps (#8100), as yq does (v4.53.3, over `x: [1, 2, 3]`).
#[test]
fn a_map_over_an_interpolation_keeps_the_flow_style_8102() -> Result<()> {
    for (filter, expected) in [
        (".x | map(select(. > 1) | \"a\\(.)\")", "[a2, a3]\n"),
        (".x | map(select(. > 1) | \"\\(.)\")", "[\"2\", \"3\"]\n"),
        (".x | map(select(. > 1) | \"a\\(1)\")", "[a1, a1]\n"),
        (".x | map(select(. > 1) | \"k=\\(key)\")", "[k=1, k=2]\n"),
        (
            ".x | map(select(. > 1) | {\"k\": \"a\\(.)\"})",
            "[{k: a2}, {k: a3}]\n",
        ),
        (
            ".x | map(select(. > 1) | {(\"a\\(.)\"): \"b\\(.)\"})",
            "[{a2: b2}, {a3: b3}]\n",
        ),
        (".x | map(select(. > 1) | (\"a\\(.)\" // 1))", "[a2, a3]\n"),
        (".x | map(select(false) | \"a\\(.)\")", "[a]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "x: [1, 2, 3]\n", &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Under `--eval-all`, as without it (yq v4.53.3): `//` after an empty stage answers nothing when its
/// left side does, and an assignment's right side is the whole list's, which writes the same
/// string to every document.
#[test]
fn an_interpolation_after_an_empty_stage_under_eval_all_8102() -> Result<()> {
    for (filter, input, expected) in [
        ("select(false) | (.b // \"x\\(1)\")", "a: 1\n", ""),
        (
            ".r = (.b | \"x\\(.)\")",
            "a: 1\n---\nb: 2\n",
            "{\"a\":1,\"r\":\"x2\"}\n{\"b\":2,\"r\":\"x2\"}\n",
        ),
        (
            ".r = (.b | \"x\\(.)\")",
            "a: 1\n---\nc: 3\n",
            "{\"a\":1,\"r\":\"x\"}\n{\"c\":3,\"r\":\"x\"}\n",
        ),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, input, &["--eval-all", "-o", "json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} {input:?}"
        );
    }
    Ok(())
}

/// A key that is a union of strings or other literals, an interpolation among them, is one object per key after an
/// empty stage, as over a node (yq v4.53.3, `-o json -I0`).
#[test]
fn a_union_key_after_an_empty_stage_is_one_object_per_key_8102() -> Result<()> {
    for (filter, expected) in [
        (
            "select(false) | {((\"k\", \"a\\(.)\")): 1}",
            "{\"k\":1}\n{\"a\":1}\n",
        ),
        (
            "select(false) | {(\"a\\(.)\", \"k\"): 1}",
            "{\"a\":1}\n{\"k\":1}\n",
        ),
        (
            "select(false) | {((\"k\", \"j\")): 1, ((\"x\", \"y\")): 2}",
            "{\"k\":1,\"x\":2}\n{\"k\":1,\"y\":2}\n{\"j\":1,\"x\":2}\n{\"j\":1,\"y\":2}\n",
        ),
        ("select(false) | {((\"k\", .b)): 1}", "{\"k\":1}\n"),
        // A literal branch is stringified as over a node.
        (
            "select(false) | {((\"k\", 1)): 1}",
            "{\"k\":1}\n{\"1\":1}\n",
        ),
        (
            "select(false) | {((1, \"k\")): 1}",
            "{\"1\":1}\n{\"k\":1}\n",
        ),
        (
            "select(false) | {((null, true)): 1}",
            "{\"null\":1}\n{\"true\":1}\n",
        ),
        ("select(false) | {((1, 2)): 3}", "{\"1\":3}\n{\"2\":3}\n"),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "a: 1\n", &["-o", "json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
