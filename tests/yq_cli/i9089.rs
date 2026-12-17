//! #9089: on a write's right side, yq's read-only context, a key that is absent yields no node,
//! and a stage after it then runs over the empty list: a literal, a constructor, a variable or an
//! `error` there still answers once (#6943). That held only where the whole right side was one
//! pipe; a pipe nested in `//`, a comma, an `as` body, a collection, an interpolation or an
//! object lost the stage, so `.q = (.yy // (.zz | 5))` wrote `null` where yq writes `5`. Every row
//! was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

/// Each row is `(input, filter, yq's output)`.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (input, filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_a_stage_after_a_missing_key_answers_in_a_nested_pipe_9089() -> Result<()> {
    // The rows of the issue: `//`, an `as` body, a collection with a comma, an interpolation.
    check(&[
        ("a: 1\n", ".q = (.yy // (.zz | 5))", "{\"a\":1,\"q\":5}\n"),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | \"d\"))",
            "{\"a\":1,\"q\":\"d\"}\n",
        ),
        (
            "a: 1\n",
            ".q = ((.zz | \"s\") // 9)",
            "{\"a\":1,\"q\":\"s\"}\n",
        ),
        ("a: 1\n", ".q = (.a as $x | .zz | 5)", "{\"a\":1,\"q\":5}\n"),
        (
            "a: 1\n",
            ".q = (.a as $v | .zz | $v)",
            "{\"a\":1,\"q\":1}\n",
        ),
        ("a: 1\n", ".q = [.zz | 5, .a]", "{\"a\":1,\"q\":[5,1]}\n"),
        (
            "a: 1\n",
            ".q = \"\\((.zz | 5))\"",
            "{\"a\":1,\"q\":\"5\"}\n",
        ),
    ])
}

#[test]
fn test_a_nested_pipe_answers_as_the_flat_pipe_does_9089() -> Result<()> {
    // Inside an operator, after a later empty stage, after a `select`, in an object value, and
    // with a write after it.
    check(&[
        (
            "a: 1\n",
            ".q = (.yy // ((.zz | 5) | . + 1))",
            "{\"a\":1,\"q\":6}\n",
        ),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | (.ww | 5)))",
            "{\"a\":1,\"q\":5}\n",
        ),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | 5 | select(false) | 7))",
            "{\"a\":1,\"q\":7}\n",
        ),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | select(false) | 7))",
            "{\"a\":1,\"q\":7}\n",
        ),
        (
            "a: 1\n",
            ".q = (.yy // (.a | select(false) | 5))",
            "{\"a\":1,\"q\":5}\n",
        ),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | [.]))",
            "{\"a\":1,\"q\":[]}\n",
        ),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | true | not))",
            "{\"a\":1,\"q\":false}\n",
        ),
        (
            "a: 1\n",
            ".q = [(.zz | 5), (.yy | 6)]",
            "{\"a\":1,\"q\":[5,6]}\n",
        ),
        (
            "a: 1\n",
            ".q = {\"k\": (.zz | 5)}",
            "{\"a\":1,\"q\":{\"k\":5}}\n",
        ),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | 5)) | .r = 1",
            "{\"a\":1,\"q\":5,\"r\":1}\n",
        ),
    ])
}

#[test]
fn test_a_stage_that_reads_its_input_still_answers_nothing_9089() -> Result<()> {
    // These matched before #9089: a stage that reads the node yields nothing over the empty list,
    // and a collection is one empty array whatever its body.
    check(&[
        ("a: 1\n", ".q = (.zz | 5)", "{\"a\":1,\"q\":5}\n"),
        ("a: 1\n", ".q = (.zz | .a)", "{\"a\":1,\"q\":null}\n"),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | .a))",
            "{\"a\":1,\"q\":null}\n",
        ),
        ("a: 1\n", ".q = [.zz | length]", "{\"a\":1,\"q\":[]}\n"),
        ("a: 1\n", ".q = (.zz | [5])", "{\"a\":1,\"q\":[]}\n"),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | key))",
            "{\"a\":1,\"q\":null}\n",
        ),
        (
            "a: 1\n",
            ".q = (.yy // (.zz | 5 | key))",
            "{\"a\":1,\"q\":null}\n",
        ),
        ("a: 1\n", ".q = [.zz | .zz | 5]", "{\"a\":1,\"q\":[5]}\n"),
    ])
}

#[test]
fn test_a_nested_pipe_after_a_fan_out_answers_per_list_9089() -> Result<()> {
    // A pipe nested as a stage answers the empty list of the flat pipe once, not once per node of
    // the stage before it; one inside an operand or a binding answers per node, as in yq.
    check(&[
        (
            "a: [1, 2]\nb: {c: 3}\n",
            ".q = [.a[] as $x | .zz | $x]",
            "{\"a\":[1,2],\"b\":{\"c\":3},\"q\":[1,2]}\n",
        ),
        (
            "a: [1, 2]\nb: {c: 3}\n",
            ".q = [.a[] | (.zz // (.ww | 5))]",
            "{\"a\":[1,2],\"b\":{\"c\":3},\"q\":[5,5]}\n",
        ),
        (
            "a: [1, 2]\nb: {c: 3}\n",
            ".q = [.a[] | (select(false) | 5)]",
            "{\"a\":[1,2],\"b\":{\"c\":3},\"q\":[5]}\n",
        ),
        (
            "a: [1, 2]\nb: {c: 3}\n",
            ".q = [.a[] | (.zz | 5)]",
            "{\"a\":[1,2],\"b\":{\"c\":3},\"q\":[5]}\n",
        ),
        (
            "a: [1, 2]\nb: {c: 3}\n",
            ".q = (.a[] | (.zz | 5))",
            "{\"a\":[1,2],\"b\":{\"c\":3},\"q\":5}\n",
        ),
        (
            "a: [1, 2]\nb: {c: 3}\n",
            ".q = [.a[] | [(.zz | 5)]]",
            "{\"a\":[1,2],\"b\":{\"c\":3},\"q\":[[5],[5]]}\n",
        ),
        (
            "a: [1, 2]\nb: {c: 3}\n",
            ".q = [.b | (.c, .zz) | (.yy | 5)]",
            "{\"a\":[1,2],\"b\":{\"c\":3},\"q\":[5]}\n",
        ),
    ])
}

#[test]
fn test_every_write_reads_its_right_side_the_same_way_9089() -> Result<()> {
    check(&[
        (
            "a: [1, 2]\nb: {c: 3}\n",
            ".b.c = (.yy // (.zz | 5))",
            "{\"a\":[1,2],\"b\":{\"c\":5}}\n",
        ),
        (
            "a: {x: 1, y: 2}\n",
            ".a[] = (.yy // (.zz | 5))",
            "{\"a\":{\"x\":5,\"y\":5}}\n",
        ),
        (
            "a: {x: 1, y: 2}\n",
            "with(.a.x; . = (.yy // (.zz | 5)))",
            "{\"a\":{\"x\":5,\"y\":2}}\n",
        ),
        (
            "a: {x: 1, y: 2}\n",
            "with(.a[]; . = (.yy // (.zz | 5)))",
            "{\"a\":{\"x\":5,\"y\":5}}\n",
        ),
        ("a: 1\n", ".q += (.yy // (.zz | 5))", "{\"a\":1,\"q\":5}\n"),
        ("a: 1\n", ".a -= (.yy // (.zz | 1))", "{\"a\":0}\n"),
    ])
}

#[test]
fn test_a_positioned_key_read_after_an_empty_stage_stays_empty_9089() -> Result<()> {
    // `with` positions its body at the target and reads `key` as the target's key (#8059); after
    // an empty stage yq's `key` reads the empty list and yields nothing, so nothing is written.
    check(&[
        (
            "a: {x: 1, y: 2}\n",
            "with(.a; . = (.yy // (select(false) | key)))",
            "{\"a\":{\"x\":1,\"y\":2}}\n",
        ),
        (
            "a: {x: 1, y: 2}\n",
            "with(.a.x; . = (.yy // (.zz | key)))",
            "{\"a\":{\"x\":1,\"y\":2}}\n",
        ),
        (
            "a: {x: 1, y: 2}\n",
            "with(.a.x; . = ((.zz | key) // 7))",
            "{\"a\":{\"x\":7,\"y\":2}}\n",
        ),
        (
            "a: {x: 1, y: 2}\n",
            "with(.a.x; . = [.zz | key])",
            "{\"a\":{\"x\":[],\"y\":2}}\n",
        ),
        (
            "a: {x: 1, y: 2}\n",
            "with(.a.x; . = \"\\((.zz | key))\")",
            "{\"a\":{\"x\":\"\",\"y\":2}}\n",
        ),
        (
            "a: {x: 1, y: 2}\n",
            "with(.a[]; . = (.yy // (.zz | key)))",
            "{\"a\":{\"x\":1,\"y\":2}}\n",
        ),
    ])
}

#[test]
fn test_an_arithmetic_operand_answers_as_before_9089() -> Result<()> {
    // An operand is a read-only context too, and answered these before #9089.
    check(&[
        ("a: 1\n", "(.yy // (.zz | 5)) + 1", "6\n"),
        ("a: 1\n", ".a + (.zz // (.ww | 5))", "6\n"),
        ("a: 1\n", "[.zz | 5] + [1]", "[5,1]\n"),
    ])
}

#[test]
fn test_an_error_after_a_missing_key_raises_in_a_nested_pipe_9089() -> Result<()> {
    for filter in [
        ".q = (.yy // (.zz | error(\"boom\")))",
        ".q = [.zz | error(\"boom\")]",
    ] {
        let (_, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\n", JSON)?;
        assert_ne!(code, 0, "{filter}");
        assert!(stderr.contains("boom"), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn test_a_binding_whose_body_empties_answers_on_a_right_side_9089() -> Result<()> {
    // Recorded as a divergence before #9089 (`b: null` here).
    check(&[
        (
            "a: 1\nb: 5\n",
            ".b = ([1,2] as $v | select(false) | {\"k\": $v})",
            "{\"a\":1,\"b\":{\"k\":[1,2]}}\n",
        ),
        (
            "a: 1\nb: 5\n",
            ".b = (.yy // ([1,2] as $v | select(false) | {\"k\": $v}))",
            "{\"a\":1,\"b\":{\"k\":[1,2]}}\n",
        ),
    ])
}

#[test]
fn test_a_loop_body_that_empties_stops_on_a_right_side_9089() -> Result<()> {
    // yq has no `recurse`, `repeat`, `while`, `until` or `def` (`--jq-extensions`), so there is no
    // row to capture: a body that re-emitted after its own `select` emptied would call itself again
    // and never stop, so a right side holding one reads as it did before #9089, as an operand does
    // (#2918's test).
    let doc = "n: 0\n";
    for (filter, want) in [
        (
            r#".q = [recurse((.n + 1) as $m | select($m < 3) | {"n": $m}) | .n]"#,
            "{\"n\":0,\"q\":[0,1,2]}\n",
        ),
        (
            ".q = [.n | while(. < 2; (. + 1) as $m | select($m < 9) | $m)]",
            "{\"n\":0,\"q\":[0,1]}\n",
        ),
        (
            r#".q = [recurse(recurse(empty) | (.n + 1) as $m | select($m < 3) | {"n": $m}) | .n]"#,
            "{\"n\":0,\"q\":[0,1,2]}\n",
        ),
        (
            r#".q = [def r: ., ((.n + 1) as $m | select($m < 3) | {"n": $m} | r); r | .n]"#,
            "{\"n\":0,\"q\":[0,1,2]}\n",
        ),
        (
            r#"[recurse((.n + 1) as $m | select($m < 3) | {"n": $m}) | .n] + []"#,
            "[0,1,2]\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0", "--jq-extensions"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}
