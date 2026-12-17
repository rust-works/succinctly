//! #9077: yq reads the value of `setpath` in a read-only context, where a key lookup that finds
//! nothing is no result at all. `setpath(["q"]; .b)` over a document without a `b` wrote `q: null`
//! (also under `-i`); yq refuses it. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: 9\ns: [1, 2]\nm: {k: 1}\nn: null\n";

const NO_VALUE: &str = "Error: SETPATH: expected single value on RHS but found 0";

fn run(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])
}

fn assert_no_value(filter: &str) -> Result<()> {
    let (stdout, stderr, status) = run(filter, DOC)?;
    assert_eq!(
        (stdout.as_str(), stderr.trim(), status),
        ("", NO_VALUE, 1),
        "{filter}"
    );
    Ok(())
}

#[test]
fn a_value_that_finds_nothing_is_refused_9077() -> Result<()> {
    for value in [
        ".b",
        ".b?",
        ".b.c",
        ".b[0]",
        ".b[]",
        ".n.a",
        ".n[]",
        ".m.zz",
        ".x.y",
        ".b | .c",
        "(.b, .c)",
        ".[] | select(. == 100)",
        "select(false)",
        "parent",
    ] {
        assert_no_value(&format!("setpath([\"q\"]; {value})"))?;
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
        assert_no_value(filter)?;
    }
    Ok(())
}

#[test]
fn a_value_that_answers_is_written_9077() -> Result<()> {
    for (value, written) in [
        (".x", "9"),
        (".n", "null"),
        (".s[0]", "1"),
        (".s[-1]", "2"),
        (".m[]", "1"),
        ("length", "4"),
        (".b // 1", "1"),
        (".b + 1", "1"),
        (".b | 5", "5"),
        (".b, .x", "9"),
        (".x, .b", "9"),
    ] {
        let filter = format!("setpath([\"q\"]; {value})");
        let (stdout, stderr, status) = run(&filter, DOC)?;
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

/// A stage that does not read its context still runs after a lookup that found nothing, in a
/// value and in a path: only a value that is navigation alone is read read-only.
#[test]
fn what_follows_an_empty_lookup_still_answers_9077() -> Result<()> {
    for (filter, expected) in [
        ("setpath([.yy // (.zz | \"k\")]; 7)", "{\"a\":1,\"k\":7}\n"),
        (
            "setpath([.a as $x | .zz | \"k\"]; 7)",
            "{\"a\":1,\"k\":7}\n",
        ),
        (
            "setpath([\"p\", (.zz | \"s\")]; 7)",
            "{\"a\":1,\"p\":{\"s\":7}}\n",
        ),
        (
            "setpath([\"q\"]; (.zz | \"s\") // 9)",
            "{\"a\":1,\"q\":\"s\"}\n",
        ),
        ("setpath([\"q\"]; [.zz | 5, .a])", "{\"a\":1,\"q\":[5,1]}\n"),
        (
            "setpath([\"q\"]; \"\\((.zz | 5))\")",
            "{\"a\":1,\"q\":\"5\"}\n",
        ),
        (
            "setpath([\"q\"]; .yy // (.zz | \"d\"))",
            "{\"a\":1,\"q\":\"d\"}\n",
        ),
        (
            ". as $d | setpath([\"q\"]; $d.zz | 5)",
            "{\"a\":1,\"q\":5}\n",
        ),
        (
            "setpath([\"q\"]; .a as $v | .zz | $v)",
            "{\"a\":1,\"q\":1}\n",
        ),
        (
            "setpath([\"q\"]; (1,2) as $i ireduce ((.zz | 5); . + $i))",
            "{\"a\":1,\"q\":8}\n",
        ),
    ] {
        let (stdout, stderr, status) = run(filter, "a: 1\n")?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter}"
        );
    }
    let filter = "setpath([\"q\"]; .zz | 5, .a)";
    let (stdout, stderr, status) = run(filter, "a: 1\n")?;
    assert_eq!(
        (stdout.as_str(), stderr.trim(), status),
        (
            "",
            "Error: SETPATH: expected single value on RHS but found 2",
            1
        ),
        "{filter}"
    );
    Ok(())
}
