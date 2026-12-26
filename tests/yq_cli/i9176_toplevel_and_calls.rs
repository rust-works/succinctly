//! #9176: yq's `min().b`, `max().b`, and `OP()[...]` inside prefix builtin calls (`map(...)`,
//! `select(...)`, `sort_by(...)`, `first(...)`, etc.), after binary operators (`and`, `or`,
//! comparisons, arithmetic/`//`), plus top-level/unpiped `root()`/`keys()`/scalar cases, refusals,
//! and jq-mode isolation. Every expected output was captured live from yq v4.53.3 or jq 1.7.1.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

fn one(doc: &str, filter: &str, expected: &str) -> Result<()> {
    check(doc, &[(filter, expected)])
}

/// Prefix builtin calls (`map`, `select`, `any_c`, `all_c`, `sort_by`, `group_by`, `unique_by`,
/// `first`, `has`, `pick`, `omit`, `filter`, `collect`) push onto yq's operator stack without
/// pushing a value, so a leading `min().b` or `OP()[...]` steals the preceding operand.
#[test]
fn prefix_call_wrappers_9176() -> Result<()> {
    let doc = concat!(
        "a: {b: [[5, 2], [3, 1]], c: [9, 8]}\n",
        "arr: [[3, 1, 4], [2]]\n",
        "s: [{b: [9, 8]}, {b: [1, 6]}]\n",
        "m: {q: [\"k1\", \"k2\"]}\n",
        "x:\n  c: [[99, 0]]\n  i: 1\n",
        "  a: {b: [[3, 1], [5, 2]], c: [[7, 8]]}\n",
        "  arr: [[10, 20], [30]]\n",
        "i: 0\nc: [[50, 60]]\n",
    );
    check(
        doc,
        &[
            (".a | map(min().b)", "[2,1]\n"),
            (".a | map(max().b)", "[5,3]\n"),
            (".a | map((min().b) + 1)", "[3,2]\n"),
            (".a | map(min().b + [0])", "[2,1]\n"),
            (".a | map(min().b | . + 1)", "[3,2]\n"),
            (".a | map(min().b, 7)", "[2,1,7,7]\n"),
            (".a | map([min().b])", "[[2],[1]]\n"),
            (".a | map(min().b) + [9]", "[2,1,9]\n"),
            (".x | .a | map(min().b + .c)", "[1,2,0]\n"),
            (".x.a | map(min().b + .c)", "[1,2,50]\n"),
            (".arr | map(length()[0])", "[1,1,1]\n"),
            (".arr | map(length()[0] + 1)", "[2,2,2]\n"),
            (".arr | map(length()[0] + length)", "[2,2,2]\n"),
            (".arr | map(length()[0] as $n | $n)", "[1,1,1]\n"),
            (".arr | map(parent()[0])", "[[3,1,4],[3,1,4],[3,1,4]]\n"),
            (".arr | map(to_string()[0])", "[\"3\",\"1\",\"4\"]\n"),
            (".arr | map(select(length()[0] > 0))", "[3,1,4]\n"),
            (".x | .arr | map(length()[.i])", "[2]\n"),
            (".x.arr | map(length()[.i])", "[2,2]\n"),
            (".arr | select(length()[0] > 0)", "[3,1,4]\n"),
            (".arr | select(length()[0] == 3)", "[3,1,4]\n"),
            (".x | .arr | select(length()[.i] == 1)", "[30]\n"),
            (".a | select(min().c)", "[9,8]\n"),
            (".a | select((min().c) == 8)", "[9,8]\n"),
            (".a | select(min().c == 8)", ""),
            (".s[] | select((min().b) == 8)", "[9,8]\n"),
            (".s[] | select((min().b) == 1)", "[1,6]\n"),
            (".arr | any_c(length()[0] > 0)", "true\n"),
            (".arr | all_c(length()[0] > 0)", "true\n"),
            (".a | any_c(min().b)", "true\n"),
            (".a | all_c(min().b)", "true\n"),
            (".a | sort_by(min().b)", "[[3,1],[5,2]]\n"),
            (".a | group_by(min().b)", "[[[5,2]],[[3,1]]]\n"),
            (".a | unique_by(min().b)", "[[5,2],[3,1]]\n"),
            (".a | first(min().b)", "[5,2]\n"),
            (".arr | first(length()[0])", "3\n"),
            (".arr | has(length()[0])", "false\n"),
            (".arr | has(length()[0] - 1)", "true\n"),
            (".arr | pick([length()[0]])", "[]\n"),
            (".arr | omit([length()[0]])", "[3,1,4]\n"),
            (".arr | filter(length()[0] > 0)", "[3,1,4]\n"),
            (".arr | collect(length()[0])", "[3]\n"),
            (".arr | [map(length()[0])]", "[[1,1,1]]\n"),
            (".arr | (map(length()[0]), 7)", "[1,1,1]\n7\n"),
            (".arr | [.[0], map(length()[0])]", "[3,[3,1]]\n"),
            (".m | {(.q): map(length()[0])}", "{\"k1\":[2]}\n"),
            (".a | [min().c, select((max().c) == 9)]", "[[9,8]]\n"),
            (".q = (.a | map(min().b)) | .q", "[2,1]\n"),
        ],
    )?;
    check(
        "a: {b: [3, 1, 2]}\n",
        &[
            (".a | map(min().b as $z | $z)", "[[3,1,2]]\n"),
            (
                ".a | map(min().b as $z | $z) | [., $z]",
                "[[[3,1,2]],[3,1,2]]\n",
            ),
        ],
    )
}

/// Binary operators before `OP()[...]` and `min()`/`max()`: `and`/`or` (20) and comparisons (40)
/// hoist both bare and wrapped traversals; arithmetic/`//` (41-42) hoist `OP()[...]` (50) and
/// wrapped `min()`/`max()`, while unwrapped `min()`/`max()` stay refused.
#[test]
fn binary_operators_9176() -> Result<()> {
    check(
        "a: [10, 20]\nb: [30, 40]\nc: 5\n",
        &[
            (".a + length()[0]", "13\n"),
            (".a - length()[0]", "7\n"),
            (".a * length()[0]", "30\n"),
            (".a // length()[0]", "10\n"),
            (".nope // .a // length()[0]", "10\n"),
            (".a + length()[0] * 2", "16\n"),
            (".a * length()[0] + 1", "40\n"),
            (".c + .a + length()[0]", "18\n"),
            (".a + .b + length()[0]", "[10,20,33]\n"),
            (".a + (length()[0])", "13\n"),
            (".a == length()[0]", "false\n"),
            (".a != length()[0]", "true\n"),
            (".a > length()[0]", "true\n"),
            (".a == length()[0] + 1", "false\n"),
            (".a == length()[0] == false", "false\n"),
            (".a and length()[0]", "true\n"),
            (".a or length()[0]", "true\n"),
            (".c = (.a + length()[0]) | .c", "13\n"),
        ],
    )?;
    let ctx = concat!(
        "x:\n  i: 1\n  k: \"x\"\n  a: [10, 20]\n  m: {r: 100, x: 200}\n",
        "i: 0\nk: \"r\"\n",
    );
    check(
        ctx,
        &[
            (".x | .a + length()[.i]", "24\n"),
            (".x.a + length()[.i]", "13\n"),
            (".x | .m + length()[.k]", "204\n"),
            (".x.m + length()[.k]", "103\n"),
        ],
    )?;
    check(
        "a: [[10, 20], [30]]\nb: {k: [[3, 1], [5, 2]]}\n",
        &[
            (".a + map(length()[0])", "[10,20,2,1]\n"),
            (".a + [length()[0]]", "[10,20,2]\n"),
            (".a == map(length()[0])", "false\n"),
            (".a and map(length()[0])", "true\n"),
            (".b | min().k + length()[0]", "1\n"),
        ],
    )?;
    check(
        "a: {b: [2, 9]}\nc: [2, 3]\n",
        &[
            (".a | map(min().b == length()[0])", "true\n"),
            (".a | [min().b == length()[0]]", "[]\n"),
        ],
    )?;
    check(
        "a: {b: true}\nc: [2, 3]\n",
        &[
            (".a | map(min().b == .c == length()[0])", "true\n"),
            (".a | [min().b == .c == length()[0]]", "[]\n"),
        ],
    )?;
    let arr = "[[3, 1, 2], {b: 0}, {b: 1}, {b: 5}, {b: false}, {b: [10]}, [[3, 1], [5, 2]]]\n";
    check(
        arr,
        &[
            (".[1] as $y | .[0] | ($y == min().b + 1)", "true\n"),
            (".[2] as $y | .[0] | ($y == min().b + 1)", "false\n"),
            (".[1] as $y | .[0] | ($y == (min().b) + 1)", "false\n"),
            (".[2] as $y | .[0] | ($y == min().b)", "true\n"),
            (".[3] as $y | .[0] | ($y > min().b)", "true\n"),
            (".[2] as $y | .[0] | ($y == min().b == true)", "false\n"),
            (".[2] as $y | .[0] | ($y and min().b)", "true\n"),
            (".[4] as $y | .[0] | ($y and min().b)", "false\n"),
            (".[4] as $y | .[0] | ($y or min().b)", "true\n"),
            (".[3] as $y | .[0] | $y + (min().b)", "6\n"),
            (".[3] as $y | .[0] | $y // (min().b)", "5\n"),
            (".[3] as $y | .[0] | $y + (min().b) + 1", "7\n"),
            (".[3] as $y | .[0] | $y * (min().b) + 1", "10\n"),
            (".[3] as $y | .[0] | $y * (min().b + 1)", "6\n"),
            (".[0] | . + (min()[0])", "4\n"),
            (".[0] | . // (min()[0])", "3\n"),
            (".[5] as $y | .[0] | $y + [min().b]", "[10,1]\n"),
            (".[5] as $y | .[6] | $y + map(min().b)", "[10,1,2]\n"),
        ],
    )?;
    check(
        "[{b: 1}, [true], [false]]\n",
        &[
            (".[0] as $y | .[1] | ($y == min().b == 1)", "true\n"),
            (".[0] as $y | .[2] | ($y == min().b == 1)", "false\n"),
            (".[0] as $y | .[1] | ($y == (min().b) == 1)", "false\n"),
        ],
    )
}

/// Top-level `root()`/`keys()`/scalar `OP()`, unpiped & write refusals, and jq-mode isolation.
#[test]
fn toplevel_root_refusals_and_jq_mode_9176() -> Result<()> {
    let doc = "a: {b: [3, 1, 2]}\narr: [[3, 1, 4], [2]]\ns: [{b: [9, 8]}, {b: [1, 6]}]\n";
    check(
        doc,
        &[
            ("root().a.b", "[3,1,2]\n"),
            ("map(root().a.b)", "[[3,1,2],[3,1,2],[3,1,2]]\n"),
            (".s | map(root().a.b)", "[[3,1,2],[3,1,2]]\n"),
            (
                ".s[] | select(root().a.b[1] == 1)",
                "{\"b\":[9,8]}\n{\"b\":[1,6]}\n",
            ),
            ("keys()[0]", "\"a\"\n"),
            ("keys()[]", "\"a\"\n\"arr\"\n\"s\"\n"),
            ("to_entries()[0].key", "\"a\"\n"),
            ("map(keys()[0])", "[\"b\",0,0]\n"),
            (
                ".s[] | select(keys()[0] == \"b\")",
                "{\"b\":[9,8]}\n{\"b\":[1,6]}\n",
            ),
        ],
    )?;
    check(
        "null\n",
        &[
            ("not().b", ""),
            ("is_key().b", ""),
            ("filename().b", ""),
            ("root().b", "null\n"),
        ],
    )?;
    check(
        "[true, false]\n",
        &[("any().b", ""), ("all().b", ""), ("keys()[]", "0\n1\n")],
    )?;
    for filter in ["any().b", "all().b", "keys()[]"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "null\n", &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    for filter in [
        "length()[0]",
        "length()[]",
        "length()[0] + length",
        "min().b",
        "max().b",
        "max()[0]",
        "min().b + .c",
        "[min().b]",
        "[length()[0], max()[0]]",
        "min().b as $x | $x",
        "map(min().b)",
        "map(length()[0])",
        "select(length()[0] > 0)",
        "select(min().b == 1)",
        "if length()[0] > 1 then min()[0] else max()[0] end",
        ".a + min().b",
        ".a // min().b",
        ".arr + min()[0]",
        ".arr // min()[0]",
        ".arr | map(length()[:1])",
        ".arr | map(min()[:1])",
        ".arr | map(add()[0])",
        ".arr | map(env()[0])",
        ".arr | strenv(length()[0])",
        ".a | tag(min().b)",
        ".a | keys(length()[0])",
        ".a | parent(length()[0])",
        ".a | and(length()[0])",
        "min().b = 5",
        ".a | map(min().b = 5)",
        "(.a | map(min().b)) = 9",
        ".arr *= length()[0]",
        "(.arr + length()[0]) = 5",
        ".arr | del(length()[0])",
        ".a | map_values(min().b)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    // jq mode is completely unaffected (all empty-paren calls are syntax errors in jq 1.7.1).
    let json = "{\"a\":{\"b\":[3,1]}}";
    for filter in [
        ".a | map(min().b)",
        ".a | length()[0]",
        ".a + length()[0]",
        ".a and min().b",
        "length()[0]",
        "min().b",
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, json, &["-c"])?;
        assert_eq!(stdout, "", "{filter}: {stderr}");
        assert_ne!(code, 0, "{filter} must fail in jq mode");
    }
    let (stdout, stderr, code) = run_jq_stdin_with_stderr("def f: .b; .a | f", json, &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("[3,1]\n", 0), "{stderr}");
    one("a: {b: [3, 1]}\n", "(.a | .b) | map(length)", "[1,1]\n")
}
