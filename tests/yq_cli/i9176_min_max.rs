//! #9176: yq's `min` and `max` bind looser than its `.`, so `X | min().b` is `X | .b | min`. It is
//! read so where the traversal ends the operand, and refused elsewhere. Every expected output was
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = r"a: {b: [3, 1, 2], c: {b: [7, 5]}, s: 4}
s: [{b: [9, 8]}, {b: [1, 6]}]
m: {b: {p: 6, q: 2}}
e: {b: []}
";

fn answers(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

/// A pipe stage on its own: `X | min().b` is `X | .b | min`.
#[test]
fn a_pipe_stage_9176() -> Result<()> {
    answers(&[
        (".a | min().b", "1\n"),
        (".a | max().b", "3\n"),
        (".a | max() .b", "3\n"),
        (".a | min()().b", "1\n"),
        (".a | min ( # c\n).b", "1\n"),
        (".a | min().b # c", "1\n"),
        (".a | min().\"b\"", "1\n"),
        (".a | min().[\"b\"]", "1\n"),
        (".a | min().c.b", "5\n"),
        (".a | min().b[1:]", "1\n"),
        (".a | min().b?", "1\n"),
        (".s | min().[0].b", "8\n"),
        (".s | min()[0].b", "8\n"),
        (".s | max()[0].b", "9\n"),
        (".s | min()[0].b[1:]", "8\n"),
        (".s | min()[1].b", "1\n"),
        (".s[] | min().b", "8\n1\n"),
        (". | min().a.b", "1\n"),
        (".m | max().b", "6\n"),
        (".a | . | min().b", "1\n"),
    ])
}

/// A scalar, an absent key or an empty array has nothing to pick.
#[test]
fn nothing_to_pick_9176() -> Result<()> {
    answers(&[
        (".a | min().s", ""),
        (".a | min().nope", ""),
        (".e | max().b", ""),
        (".a | min().b[]", ""),
        (".a | min().b | max().b", ""),
    ])
}

/// What binds looser than `min` ends the operand; each `,` member has its own input.
#[test]
fn what_ends_the_stage_9176() -> Result<()> {
    answers(&[
        (".a | min().b | . + 1", "2\n"),
        (".a | min().b, 7", "1\n7\n"),
        ("1, .a | min().b", "1\n1\n"),
        (".s[1] | min().b, .a.s", "1\n4\n"),
        (".a | min().b and true", "true\n"),
        ("true or .a | min().b", "true\n"),
        ("[.s[] | max().b]", "[9,6]\n"),
        ("{\"k\": .a | min().b, \"j\": 1}", "{\"k\":1,\"j\":1}\n"),
        ("\"\\(.a | min().b)\"", "\"1\"\n"),
        (".s | map(. | min().b)", "[8,1]\n"),
        (
            ".s | [.[] | {\"lo\": (. | min().b), \"hi\": (. | max().b)}]",
            "[{\"lo\":8,\"hi\":9},{\"lo\":1,\"hi\":6}]\n",
        ),
        (".a as $v | $v | min().b", "1\n"),
        (".s[] | select((. | min().b) == 1)", "{\"b\":[1,6]}\n"),
    ])
}

/// First in parentheses after a pipe, the traversal is of the whole group's input: `.[0]` below reads `.a.b`.
#[test]
fn a_group_9176() -> Result<()> {
    answers(&[
        (".a | (min().b)", "1\n"),
        (".a | ( ( max().b ) )", "3\n"),
        (".a | (min().b | . + 1)", "2\n"),
        (".a | (min().b, 7)", "1\n7\n"),
        (".a | (min().b, .[0])", "1\n3\n"),
        (".a | (min().b) + 1", "2\n"),
        (".a | (min().b) + .[0]", "4\n"),
        (".a | (min().b) == 1", "true\n"),
        (".a | (min().b) != 1", "false\n"),
        (".a | (min().b) >= 1", "true\n"),
        (".a | (min().b).z", ""),
    ])
}

/// As the value of a write.
#[test]
fn a_value_written_9176() -> Result<()> {
    answers(&[
        (".q = (.a | min().b) | .q", "1\n"),
        (".a |= (. | max().b) | .a", "3\n"),
        (".s[] |= (. | min().b) | .s", "[8,1]\n"),
        ("with(.a; .lo = (. | min().b)) | .a.lo", "1\n"),
        (".q = (.a | min().b) | .q = 0 | .q", "0\n"),
        (".a.s += (.a | max().b) | .a.s", "7\n"),
        (".a.s -= (.a | min().b) | .a.s", "3\n"),
        (".q = \"\\(.a | min().b)\" | .q", "\"1\"\n"),
        (".q = (.a | min().b + [0]) | .q", "0\n"),
    ])
}

/// Arithmetic, `//` and comparison chains with context-free constant right-hand sides fold into
/// `min()` / `max()`, matching yq's precedence and right-folding.
#[test]
fn a_constant_binary_chain_9176() -> Result<()> {
    answers(&[
        (".a | min().b + 1", "1\n"),
        (".a | min().b + 0", "0\n"),
        (".a | min().b + [0]", "0\n"),
        (".a | max().b + [9]", "9\n"),
        (".a | min().b + [0] + [-5]", "-5\n"),
        (".a | min().b - [1]", "2\n"),
        (".a | min().b - [1] - [2]", "2\n"),
        (".a | min().b // 3", "1\n"),
        (".a | min().nope // [9, 5]", "5\n"),
        (".a | min().b == 1", ""),
        (".a | min().b == [3, 1, 2]", ""),
        (".a | min().b + [0] == [3, 1, 2, 0]", ""),
        (".s | min()[0].b + [0]", "0\n"),
        (".a | min().b + [0] | . + 1", "1\n"),
        (".a | (min().b + [0], 9)", "0\n9\n"),
        (".a | (min().b + [0]) == 0", "true\n"),
    ])
}

/// Bracket constructions (`[min().b]`), wildcards (`min().*`), computed keys (`min().[.k]`,
/// `min()[.k]`), and outer-input binary chains (`min().b + .c`) hoisted ahead of `min()` / `max()`.
#[test]
fn constructions_wildcards_and_outer_chains_9176() -> Result<()> {
    answers(&[
        (".a | [min().b]", "[1]\n"),
        (".a | [max().b]", "[3]\n"),
        (".a | [[min().b]]", "[[1]]\n"),
        (".a | [(min().b)]", "[1]\n"),
        (".a | ([min().b])", "[1]\n"),
        (".a | [min().b, 7]", "[1,7]\n"),
        (".a | [min().b, .[0]]", "[1,3]\n"),
        (".a | [min().b | . + 1]", "[2]\n"),
        (".a | [min().b + [0]]", "[0]\n"),
        (".a | [min().b][0]", "1\n"),
        (".a | [min().b] + [9]", "[1,9]\n"),
        (".q = (.a | [min().b]) | .q", "[1]\n"),
        (".a | min().*", "1\n[7,5]\n"),
        (".a | max().*", "3\n[7,5]\n"),
        (".a | min().b*", "1\n"),
        (".a | min().\"b*\"", "1\n"),
        (".a | min().[\"b*\"]", "1\n"),
        (".a | [min().*]", "[1]\n[[7,5]]\n[]\n"),
        (".a | min().[.s]", ""),
        (".a | min().b + .c.b", "1\n"),
        (".a | min().b == .c.b", ""),
        (".a | min().b // .c.b", "1\n"),
        (".a | min().nope // .a.c.b", "5\n"),
        (".a | max().b + .a.c.b", "7\n"),
        (".a | min().b + length", "1\n"),
        ("1 as $j | .a | min().b[$j:]", "1\n"),
        (".a | min().b[(length - 1):]", "2\n"),
    ])?;
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a | min().b + [1, .s]", DOC, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert!(
        stderr.contains("arrays not yet supported for comparison"),
        "{stderr}"
    );
    let ctx = concat!(
        "k: \"r\"\ni: 0\nv: [-1]\n",
        "x:\n  k: \"x\"\n  i: 1\n  v: [-2]\n",
        "  a: {k: \"a\", v: [-3], r: [10, 11], x: [20, 21, 22], a: [30, 31, 32, 33], b: [5, 6]}\n",
        "  arr: [{m: {el: [30, 40]}, k: \"el\"}, {m: {el: [7, 8]}, k: \"el\"}]\n",
    );
    for (filter, expected) in [
        (".x.a | min()[.k]", "10\n"),
        (".x | .a | min()[.k]", "20\n"),
        (".x.a | . | min()[.k]", "30\n"),
        (".x.a | min().[.k]", "30\n"),
        (".x | .a | min().[.k]", "30\n"),
        (".x | .arr | min()[.i].m[.k]", "7\n"),
        (".x.arr | min()[.i].m[.k]", "30\n"),
        (".x.a | min().b + .v", "-1\n"),
        (".x | .a | min().b + .v", "-2\n"),
        (".x.a | . | min().b + .v", "-3\n"),
        (".x | .a | min().[.k] + .v", "-2\n"),
        (".x | .a | (min().b + .v, .[0])", "-2\n5\n"),
        (".x | .a | [min().b + .v, .[0]]", "[-2,5]\n"),
        (".x | .a | min().b + [2] - .v", "2\n"),
        (".q = (.x | .a | min().b + .v) | .q", "-2\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, ctx, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn elsewhere_the_traversal_is_refused_9176() -> Result<()> {
    for filter in [
        // Read another way by yq, which binds assignments / `as` inside `min`, or refuses
        // unparenthesised `min`/`max`/`first` as a binary RHS.
        ".a | min().b as $x | $x",
        ".a | min().b = 5",
        ".a | min().b |= 5",
        ".a | min().b + [0] = 5",
        ".a | min().b + [0] |= 5",
        ".a | min().b + [0] as $x | $x",
        "(.a | min().b + [0]) = 5",
        "del(.a | min().b + [0])",
        ".a | min().b style = \"double\"",
        ".a | min().b + min",
        ".a | min().b + max",
        ".a | min().b + first",
        ".a | min().b + min + [1]",
        ".a | min().b + max + [1]",
        ".a | min().b // min + [1]",
        ".a | min().b + max().c.b",
        // No operand before it, or one from outside the enclosing brackets / comma member.
        "min().b",
        ".a, min().b",
        ".a | .c, min().b",
        ".a | (.c, min().b)",
        ".a | [min().b, max().b]",
        ".a | {\"k\": min().b}",
        "{\"k\": min().b}",
        ".s | map(min().b)",
        ".a as $v | min().b",
        // yq writes through these, and a write through `min` is dropped here.
        "(.a | min().b) = 9",
        "(.a | max().b) |= 9",
        ".a | (max().b) += 1",
        "(.a | min().b) *= 5",
        "(.a | min().b) style = \"double\"",
        "del(.a | min().b)",
        "with(.a | min().b; . = 0)",
        "sort_keys(.a | min().b)",
        "explode(.a | min().b)",
        // Refused by yq too.
        ".a | min().",
        ".a | min()..",
        ".a | min()...",
        ".a | min(). b",
        ".a | min.b",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}

/// yq writes to the element `min` picks from any stage that receives it, where the write would be
/// dropped here: an expression that writes is refused, unless the traversal is in a value written.
#[test]
fn an_expression_that_writes_is_refused_9176() -> Result<()> {
    for filter in [
        "with(.a; . | min().b | . = 0)",
        "with(.a; . | (min().b | . = 0))",
        "with(.a; . | min().b | . += 1)",
        "with(.s; . | max().[1].b | . += 1)",
        ".a |= with(.; . | min().b | . = 0)",
        "(.a | min().b | . = 5), .",
        ".a | min().b | . = 5 | parent",
        "(.a | min().b | . style = \"double\"), .",
        "(.a | min().b | del(.)), .",
        "(.a | min().b | sort_keys(.)), .",
        "(.a | min().b | sortKeys(.)), .",
        "(.a | min().b | explode(.)), .",
        "(.a | min().b | [.] | flatten), .",
        "(.a | min().b | map_values(1)), .",
        // Through a variable (a copy in yq), a loop, and a string that is run.
        "(.a | min().b) as $x | ($x = 5), .",
        "(.a | min().b) as $i ireduce (0; $i = 5), .",
        "(.a | min().b | eval(\". = 5\")), .",
        "(eval(\".a | min().b\") | . = 5), .",
        // In the value of a write, but written there.
        ".q = (.a | min().b | . = 5)",
        ".q = (.r = 1 | .a | min().b)",
        // In the slot of a string.
        "\"\\(.a | min().b | . = 5)\", .",
        "with(.a; \"\\(. | min().b)\")",
        // A comparison's operand is no value written.
        ".q = 1 | (.a | min().b) == 1",
        // `.s<=1` assigns to the key `s<`.
        ".a | min().b, (.s<=1)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    // Comparisons are no writes.
    answers(&[
        (
            ".a | min().b, (.a.s <= 4), (.a.s)>=5, .a.s != 4",
            "1\ntrue\nfalse\nfalse\n",
        ),
        ("[.a | min().b, .a.s == 4]", "[1,true]\n"),
    ])
}

/// With jq's syntax enabled the jq reading stands: the traversal is of `min`'s answer.
#[test]
fn jq_extensions_keep_the_jq_reading_9176() -> Result<()> {
    let args = ["-o=json", "-I=0", "--jq-extensions"];
    let (stdout, code) = run_yq_stdin("[{\"b\": 5}] | min().b", DOC, &args)?;
    assert_eq!((stdout.as_str(), code), ("5\n", 0));
    Ok(())
}
