//! #9176: yq applies a bracket written straight after an operator's empty parentheses to the
//! operator's input, so `.a | length()[0]` is `.a | .[0] | length`. succinctly refused it.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: [[3,1,4],[2]]\ns: str\n";

fn answers(filter: &str, expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    Ok(())
}

#[test]
fn a_bracket_applies_to_the_operators_input_9176() -> Result<()> {
    answers(".a | length()[0]", "3\n")?;
    answers(".a | length() [1]", "1\n")?;
    answers(".a | length ( )()[0]", "3\n")?;
    answers(".a | length()[]", "3\n1\n")?;
    answers(".a | length()[0][]", "1\n1\n1\n")?;
    answers(".a | length()[0:1]", "1\n")?;
    answers(".a | length()[1:]", "1\n")?;
    answers(".a | length()[0][:1]", "1\n")?;
    answers(".a | length()[0]?", "3\n")?;
    answers(".a | length()[9]", "0\n")?;
    answers(".s | length()[0]", "")?;
    answers(".a | min()[0]", "1\n")?;
    answers(".a | to_string()[0]", "\"[3, 1, 4]\"\n")?;
    answers(".a | tag()[0]", "\"!!seq\"\n")?;
    answers(".a | @json()[0]", "\"[3,1,4]\"\n")?;
    answers(".a | to_json()[0]", "\"[\\n  3,\\n  1,\\n  4\\n]\\n\"\n")?;
    answers(".a | tojson()[0]", "\"[\\n  3,\\n  1,\\n  4\\n]\\n\"\n")?;
    answers(".a | to_yaml()[0]", "\"[3, 1, 4]\\n\"\n")?;
    answers(
        ".a | to_json()[0] + \"!\"",
        "\"[\\n  3,\\n  1,\\n  4\\n]\\n!\"\n",
    )?;
    answers(".a | parent()[0]", "[[3,1,4],[2]]\n")?;
    answers(".a | parent()[0] + [9]", "[[3,1,4],[2],9]\n")?;
    answers(".a | (parent()[0], length)", "[[3,1,4],[2]]\n3\n")?;
    // Constant-RHS binary chains fold into `min()` / `max()`.
    answers(".a | min()[0] + 1", "1\n")?;
    answers(".a | min()[0] + 0", "0\n")?;
    answers(".a | min()[0] + [0]", "0\n")?;
    answers(".a | max()[0] + 9", "9\n")?;
    answers(".a | max()[0] == 1", "")?;
    answers(".a | min()[0] // 9", "1\n")?;
    answers(".a | min()[9] // [9, 5]", "5\n")
}

/// Codecs and `parent()` with map keys in brackets.
#[test]
fn map_brackets_on_codecs_and_parent_9176() -> Result<()> {
    let doc = "m: {b: {k: 7}, s: 4}\n";
    for (filter, expected) in [
        (".m | to_xml()[\"b\"]", "\"<k>7</k>\\n\"\n"),
        (".m | to_json()[\"b\"]", "\"{\\n  \\\"k\\\": 7\\n}\\n\"\n"),
        (".m | to_yaml()[\"b\"]", "\"{k: 7}\\n\"\n"),
        (".m | parent()[\"b\"]", "{\"b\":{\"k\":7},\"s\":4}\n"),
        (".m | parent()[\"b\"].s", "4\n"),
        (".m | parent()[\"b\"].k", "null\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    Ok(())
}

/// What follows the brackets is read on the operator's answer.
#[test]
fn what_follows_the_brackets_9176() -> Result<()> {
    answers(".a | length()[0].b", "")?;
    answers(".a | tag()[0].[0]", "")?;
    answers(".a | length()[0] | . + 1", "4\n")?;
    answers(".a | length()[0], 9", "3\n9\n")?;
    answers(".a | length()[], 9", "3\n1\n9\n")?;
    answers(".a | (length()[0], 9)", "3\n9\n")?;
    answers(".a | (length()[0]) + 1", "4\n")?;
    answers("[.a | length()[0]]", "[3]\n")?;
    answers(".a | length()[0] and false", "false\n")?;
    answers("{\"n\": (.a | length()[1])}", "{\"n\":1}\n")?;
    answers(".n = (.a | length()[0]) | .n", "3\n")
}

/// Arithmetic, a comparison, `//` and `as` read the node the brackets picked.
#[test]
fn an_operator_after_the_brackets_9176() -> Result<()> {
    answers(".a | length()[0] + 1", "4\n")?;
    answers(".a | length()[0] - 1", "2\n")?;
    answers(".a | length()[0] * 2", "6\n")?;
    answers(".a | length()[0] % 2", "1\n")?;
    answers(".a | length()[0] == 1", "false\n")?;
    answers(".a | length()[0] == .[0]", "true\n")?;
    answers(".a | length()[0] != 3", "false\n")?;
    answers(".a | length()[0] > 1", "true\n")?;
    answers(".a | length()[0] < 1", "false\n")?;
    answers(".a | length()[9] // 9", "0\n")?;
    answers(".a | length()[] + 1", "4\n2\n")?;
    answers(".a | length()[] + length", "6\n2\n")?;
    answers(".a | (length()[0] + 1) == 4", "true\n")?;
    answers(".a | length()[0] as $x | $x", "3\n")?;
    answers(".a | length()[] as $x | $x", "3\n1\n")?;
    answers(".a | length()[0] as $x | .", "[3,1,4]\n")
}

/// Computed keys, dynamic slices, array wrappers, and outer-input `min()`/`max()` chains after
/// hoisted brackets.
#[test]
fn computed_brackets_and_array_wrappers_9176() -> Result<()> {
    answers(".a | length()[.k]", "3\n1\n")?;
    answers(".a | length()[0 + 1]", "1\n")?;
    answers("1 as $i | .a | length()[$i]", "1\n")?;
    answers("0 as $i | .a | min()[$i]", "1\n")?;
    answers("1 as $i | .a | length()[$i:]", "1\n")?;
    answers("1 as $i | .a | length()[0:$i]", "1\n")?;
    answers("1 as $i | .a | length()[0][:$i]", "1\n")?;
    answers(".a | length()[(length - 1):]", "1\n")?;
    answers(".a | length()[0, 1]", "3\n1\n")?;
    answers(".a | min()[0] + length", "1\n")?;
    answers(".a | min()[0] + .[1]", "1\n")?;
    answers(".a | [length()[0]]", "[3]\n")?;
    answers(".a | [length()[0], .[0]]", "[3,3]\n")?;
    answers(".a | [length()[0] + 1]", "[4]\n")?;
    answers(".a | [min()[0]]", "[1]\n")?;
    answers(".a | [parent()[0]]", "[[[3,1,4],[2]]]\n")?;
    answers(".a as $v | select(false) | $v | length()[0]", "3\n1\n")?;
    answers(".a as $v | select(false) | $v | length()[.k]", "3\n1\n")?;
    let ctx = concat!(
        "0: [100]\n1: [-10]\nk: \"r\"\ni: 1\n",
        "x:\n  0: [200]\n  1: [-20]\n  k: \"x\"\n  i: 0\n",
        "  a: {k: \"a\", r: [10], x: [20, 21], a: [30, 31, 32]}\n",
        "  arr: [[50, 60], [-30], [70], [80]]\n",
    );
    for (filter, expected) in [
        (".x.a | length()[.k]", "1\n"),
        (".x | .a | length()[.k]", "2\n"),
        (".x.a | . | length()[.k]", "3\n"),
        (".x | .a | length()[.k] + length", "4\n"),
        (".x | .a | length()[.k] as $n | [$n, .]", "[2,[20,21]]\n"),
        (".x | .a | [length()[.k], .[0]]", "[2,20]\n"),
        (
            ".x | .a | parent()[.k]",
            "{\"k\":\"a\",\"r\":[10],\"x\":[20,21],\"a\":[30,31,32]}\n",
        ),
        (".x | .a | key()[.k]", "\"x\"\n"),
        (".x.arr | min()[0] + length", "5\n"),
        (".x | .arr | min()[0] + length", "6\n"),
        (".x.arr | min()[0] + .[1]", "-10\n"),
        (".x | .arr | min()[0] + .[1]", "-20\n"),
        ("0 as $s | .x.arr[$s:] | length()[.i]", "1\n"),
        ("0 as $s | .x | .arr[$s:] | length()[.i]", "2\n"),
        (".q = (.x | .a | length()[.k]) | .q", "2\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, ctx, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    Ok(())
}

/// Shapes that are not modelled, or that yq refuses, stay refused.
#[test]
fn what_is_not_modelled_stays_refused_9176() -> Result<()> {
    for filter in [
        // yq answers these too: expressions that write.
        "(.a | length()[0]) = 9",
        ".a | length()[0] += 1",
        "del(.a | length()[0])",
        "(.a | parent()[0]) = 9",
        "del(.a | parent()[0])",
        "(.a | to_json()[0]) = \"x\"",
        // Refused by yq too (or runtime-refused indexing an array with `.b`).
        "length()[0]",
        "parent()[0]",
        "to_json()[0]",
        "to_yaml()[0]",
        "to_xml()[0]",
        ".a | to_json(0)[0]",
        ".a | to_yaml(2)[0]",
        ".a | to_xml(2)[0]",
        ".a | min()[0].b",
        ".a | length()[:1]",
        ".a | length()[ :1]",
        ".a | length()[:]",
        "1 as $i | .a | length()[:$i]",
        ".a | (length()[:1], 2)",
        ".a | min()[:1]",
        ".a | add()[0]",
        ".a | env()[0]",
        ".a | length[0]",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}
