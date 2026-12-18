//! #9089: on a write's right side, yq's read-only context, a key that is absent yields no node,
//! and a stage after it then runs over the empty list: a literal, a constructor, a variable or an
//! `error` there still answers once (#6943). That held only where the whole right side was one
//! pipe; a pipe nested in `//`, a comma, an `as` body, a collection, an interpolation or an
//! object lost the stage, so `.q = (.yy // (.zz | 5))` wrote `null` where yq writes `5`. Every row
//! was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

/// Each row is `(filter, yq's output line)` over `input`.
fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!((stdout, code), (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_a_stage_after_a_missing_key_answers_in_a_nested_pipe_9089() -> Result<()> {
    // The rows of the issue: `//`, an `as` body, a collection with a comma, an interpolation.
    check(
        "a: 1\n",
        &[
            (".q = (.yy // (.zz | 5))", r#"{"a":1,"q":5}"#),
            (r#".q = (.yy // (.zz | "d"))"#, r#"{"a":1,"q":"d"}"#),
            (r#".q = ((.zz | "s") // 9)"#, r#"{"a":1,"q":"s"}"#),
            (".q = (.a as $x | .zz | 5)", r#"{"a":1,"q":5}"#),
            (".q = (.a as $v | .zz | $v)", r#"{"a":1,"q":1}"#),
            (".q = [.zz | 5, .a]", r#"{"a":1,"q":[5,1]}"#),
            (r#".q = "\((.zz | 5))""#, r#"{"a":1,"q":"5"}"#),
        ],
    )
}

#[test]
fn test_a_nested_pipe_answers_as_the_flat_pipe_does_9089() -> Result<()> {
    // Inside an operator, after a later empty stage, after a `select`, in an object value, and
    // with a write after it.
    check(
        "a: 1\n",
        &[
            (".q = (.yy // ((.zz | 5) | . + 1))", r#"{"a":1,"q":6}"#),
            (".q = (.yy // (.zz | (.ww | 5)))", r#"{"a":1,"q":5}"#),
            (
                ".q = (.yy // (.zz | 5 | select(false) | 7))",
                r#"{"a":1,"q":7}"#,
            ),
            (
                ".q = (.yy // (.zz | select(false) | 7))",
                r#"{"a":1,"q":7}"#,
            ),
            (".q = (.yy // (.a | select(false) | 5))", r#"{"a":1,"q":5}"#),
            (".q = (.yy // (.zz | [.]))", r#"{"a":1,"q":[]}"#),
            (".q = (.yy // (.zz | true | not))", r#"{"a":1,"q":false}"#),
            (".q = [(.zz | 5), (.yy | 6)]", r#"{"a":1,"q":[5,6]}"#),
            (r#".q = {"k": (.zz | 5)}"#, r#"{"a":1,"q":{"k":5}}"#),
            (".q = (.yy // (.zz | 5)) | .r = 1", r#"{"a":1,"q":5,"r":1}"#),
        ],
    )
}

#[test]
fn test_a_stage_that_reads_its_input_still_answers_nothing_9089() -> Result<()> {
    // These matched before #9089: a stage that reads the node yields nothing over the empty list,
    // and a collection is one empty array whatever its body.
    check(
        "a: 1\n",
        &[
            (".q = (.zz | 5)", r#"{"a":1,"q":5}"#),
            (".q = (.zz | .a)", r#"{"a":1,"q":null}"#),
            (".q = (.yy // (.zz | .a))", r#"{"a":1,"q":null}"#),
            (".q = [.zz | length]", r#"{"a":1,"q":[]}"#),
            (".q = (.zz | [5])", r#"{"a":1,"q":[]}"#),
            (".q = (.yy // (.zz | key))", r#"{"a":1,"q":null}"#),
            (".q = (.yy // (.zz | 5 | key))", r#"{"a":1,"q":null}"#),
            (".q = [.zz | .zz | 5]", r#"{"a":1,"q":[5]}"#),
        ],
    )
}

#[test]
fn test_a_nested_pipe_after_a_fan_out_answers_per_list_9089() -> Result<()> {
    // A pipe nested as a stage answers the empty list of the flat pipe once, not once per node of
    // the stage before it; one inside an operand or a binding answers per node, as in yq.
    check(
        "a: [1, 2]\n",
        &[
            (".q = [.a[] as $x | .zz | $x]", r#"{"a":[1,2],"q":[1,2]}"#),
            (
                ".q = [.a[] | (.zz // (.ww | 5))]",
                r#"{"a":[1,2],"q":[5,5]}"#,
            ),
            (
                ".q = [.a[] | (select(false) | 5)]",
                r#"{"a":[1,2],"q":[5]}"#,
            ),
            (".q = [.a[] | (.zz | 5)]", r#"{"a":[1,2],"q":[5]}"#),
            (".q = (.a[] | (.zz | 5))", r#"{"a":[1,2],"q":5}"#),
            (".q = [.a[] | [(.zz | 5)]]", r#"{"a":[1,2],"q":[[5],[5]]}"#),
        ],
    )?;
    check(
        "a: [1, 2]\nb: {c: 3}\n",
        &[(
            ".q = [.b | (.c, .zz) | (.yy | 5)]",
            r#"{"a":[1,2],"b":{"c":3},"q":[5]}"#,
        )],
    )
}

#[test]
fn test_every_write_reads_its_right_side_the_same_way_9089() -> Result<()> {
    check(
        "a: [1, 2]\nb: {c: 3}\n",
        &[(".b.c = (.yy // (.zz | 5))", r#"{"a":[1,2],"b":{"c":5}}"#)],
    )?;
    check(
        "a: {x: 1, y: 2}\n",
        &[
            (".a[] = (.yy // (.zz | 5))", r#"{"a":{"x":5,"y":5}}"#),
            (
                "with(.a.x; . = (.yy // (.zz | 5)))",
                r#"{"a":{"x":5,"y":2}}"#,
            ),
            (
                "with(.a[]; . = (.yy // (.zz | 5)))",
                r#"{"a":{"x":5,"y":5}}"#,
            ),
        ],
    )?;
    check(
        "a: 1\n",
        &[
            (".q += (.yy // (.zz | 5))", r#"{"a":1,"q":5}"#),
            (".a -= (.yy // (.zz | 1))", r#"{"a":0}"#),
        ],
    )
}

#[test]
fn test_a_positioned_key_read_after_an_empty_stage_stays_empty_9089() -> Result<()> {
    // `with` positions its body at the target and reads `key` as the target's key (#8059); after
    // an empty stage yq's `key` reads the empty list and yields nothing, so nothing is written.
    check(
        "a: {x: 1, y: 2}\n",
        &[
            (
                "with(.a; . = (.yy // (select(false) | key)))",
                r#"{"a":{"x":1,"y":2}}"#,
            ),
            (
                "with(.a.x; . = (.yy // (.zz | key)))",
                r#"{"a":{"x":1,"y":2}}"#,
            ),
            (
                "with(.a.x; . = ((.zz | key) // 7))",
                r#"{"a":{"x":7,"y":2}}"#,
            ),
            ("with(.a.x; . = [.zz | key])", r#"{"a":{"x":[],"y":2}}"#),
            (
                r#"with(.a.x; . = "\((.zz | key))")"#,
                r#"{"a":{"x":"","y":2}}"#,
            ),
            (
                "with(.a[]; . = (.yy // (.zz | key)))",
                r#"{"a":{"x":1,"y":2}}"#,
            ),
        ],
    )
}

#[test]
fn test_an_arithmetic_operand_answers_as_before_9089() -> Result<()> {
    // An operand is a read-only context too, and answered these before #9089.
    check(
        "a: 1\n",
        &[
            ("(.yy // (.zz | 5)) + 1", "6"),
            (".a + (.zz // (.ww | 5))", "6"),
            ("[.zz | 5] + [1]", "[5,1]"),
        ],
    )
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
    check(
        "a: 1\nb: 5\n",
        &[
            (
                r#".b = ([1,2] as $v | select(false) | {"k": $v})"#,
                r#"{"a":1,"b":{"k":[1,2]}}"#,
            ),
            (
                r#".b = (.yy // ([1,2] as $v | select(false) | {"k": $v}))"#,
                r#"{"a":1,"b":{"k":[1,2]}}"#,
            ),
        ],
    )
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
