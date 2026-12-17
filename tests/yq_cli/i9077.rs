//! #9077: yq reads both arguments of `setpath` in a read-only context, where a key lookup that
//! finds nothing is no result at all. `setpath(["q"]; .b)` over a document without a `b` wrote
//! `q: null` (also under `-i`); yq refuses it. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: 9\ns: [1, 2]\nm: {k: 1}\nn: null\n";

const NO_VALUE: &str = "Error: SETPATH: expected single value on RHS but found 0";

fn run(filter: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])
}

#[test]
fn a_value_that_finds_nothing_is_refused_9077() -> Result<()> {
    for value in [
        ".b",
        ".b?",
        ".b.c",
        ".n.a",
        ".m.zz",
        ".x.y",
        ".b | . + 1",
        ".b | length",
        ".b | tag",
        ".b | type",
        ".b | to_string",
        ".b | @json",
        ".b | not",
        ".b | key",
        ".b | path",
        ".b | has(\"a\")",
        ".b | select(true)",
        ".b | to_entries",
        ".b - 1",
        ".b * 2",
        "{\"k\": .b}",
        "{.b: 1}",
        "(.b, .c)",
        ".b // .c",
        ".b as $v | $v",
        ".x as $v | .b",
        ".[] | select(. == 100)",
        "select(false)",
        "parent",
    ] {
        let filter = format!("setpath([\"q\"]; {value})");
        let (stdout, stderr, status) = run(&filter)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim(), status),
            ("", NO_VALUE, 1),
            "{filter}"
        );
    }
    Ok(())
}

/// The whole program stops, wherever the `setpath` sits.
#[test]
fn the_refusal_reaches_every_position_9077() -> Result<()> {
    for filter in [
        "setpath([\"x\"]; .b)",
        "setpath([]; .b)",
        "setpath([\"q\"]; .b) | .x = 1",
        "setpath([\"q\"]; .b) // 3",
        "[setpath([\"q\"]; .b)]",
        ".x = setpath([\"q\"]; .b)",
        "select(setpath([\"q\"]; .b))",
        ".m | setpath([\"q\"]; .b)",
        ".n | setpath([\"q\"]; .b)",
        "with(.m; . |= setpath([\"q\"]; .b))",
    ] {
        let (stdout, stderr, status) = run(filter)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim(), status),
            ("", NO_VALUE, 1),
            "{filter}"
        );
    }
    Ok(())
}

/// A value that is there is written, and so is what an operator builds without reading the
/// context the lookup left empty.
#[test]
fn a_value_that_answers_is_written_9077() -> Result<()> {
    for (value, written) in [
        (".x", "9"),
        (".n", "null"),
        (".s[0]", "1"),
        ("length", "4"),
        (".b // 1", "1"),
        (".x // 1", "9"),
        (".b.c // 1", "1"),
        (".b + 1", "1"),
        (".x + .b", "9"),
        ("\"a\" + .b", "\"a\""),
        ("\"\\(.b)\"", "\"\""),
        ("[.b]", "[]"),
        (".b | 5", "5"),
        (".b as $v | 5", "5"),
        (".b, .x", "9"),
        (".x, .b", "9"),
        (".b == null", "true"),
        (".b < 1", "false"),
        (".b and true", "false"),
        (".b or true", "true"),
    ] {
        let filter = format!("setpath([\"q\"]; {value})");
        let (stdout, stderr, status) = run(&filter)?;
        let expected =
            format!("{{\"x\":9,\"s\":[1,2],\"m\":{{\"k\":1}},\"n\":null,\"q\":{written}}}\n");
        assert_eq!(
            (stdout, stderr.as_str(), status),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// The path is read the same way.
#[test]
fn the_path_is_read_read_only_too_9077() -> Result<()> {
    for (filter, expected) in [
        ("setpath([.zz]; 1)", "1\n"),
        ("setpath(.zz | [\"a\"]; 1)", "1\n"),
        (
            "setpath([\"a\", .zz]; 1)",
            "{\"x\":9,\"s\":[1,2],\"m\":{\"k\":1},\"n\":null,\"a\":1}\n",
        ),
    ] {
        let (stdout, stderr, status) = run(filter)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter}"
        );
    }
    for (filter, error) in [
        (
            "setpath(.zz; 1)",
            "Error: SETPATH: expected single path but found 0 results instead",
        ),
        (
            "setpath(.n; 1)",
            "Error: SETPATH: expected path array, but got !!null instead",
        ),
    ] {
        let (stdout, stderr, status) = run(filter)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim(), status),
            ("", error, 1),
            "{filter}"
        );
    }
    Ok(())
}
