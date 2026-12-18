//! #5828: an assignment whose target is a literal (`1 = 5`, `"a" |= 5`) selects no node, so yq returns
//! its context unchanged, and under `-n` that context is yq's empty node (#7052): `yq -n '1 = 5'` is a
//! blank line, not `null`. Every expected value is captured from yq v4.53.3 (stdout, exit status 0);
//! stdin carries a document that `-n` must not read.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(filter, stdout)` of `yq -n FILTER`, which `succinctly yq` answers as yq does.
const ROWS: &[(&str, &str)] = &[
    ("1 = 5", "\n"),
    ("\"a\" = 5", "\n"),
    ("null = 5", "\n"),
    ("(1,2) = 5", "\n"),
    ("1 |= 5", "\n"),
    ("1 += 5", "\n"),
    ("true = 5", "\n"),
    ("[1] = 5", "\n"),
    ("{} = 5", "\n"),
    ("(1 = 5) | length", "0\n"),
    ("(1 = 5) | tag", "!!null\n"),
    ("(1 = 5) == null", "true\n"),
    ("(1 = 5) == (1 = 5)", "true\n"),
    ("(1 = 5) // 3", "3\n"),
    ("(1 = 5) | not", "true\n"),
    ("(1 = 5) | . + 1", "1\n"),
    ("[1 = 5] | length", "1\n"),
    ("(1 = 5) | select(.)", ""),
    ("(1 = 5) | select(. == null)", "\n"),
    ("1 = (2, 3)", "\n"),
    (".a != (1 = 5)", "false\n"),
    ("[(1 = 5)] == [.a]", "false\n"),
    ("[.[] | 1 = 5]", "[]\n"),
    ("with(1; . = 5)", "\n"),
    ("(1 = 5) // 3", "3\n"),
    ("[(1 = 5) // 3]", "- 3\n"),
    ("(1 = 5) | @json", "null\n"),
    ("(1 = 5) | to_json", "null\n\n"),
];

/// `(filter, stdout here, stdout in yq)` of `yq -n FILTER` where the result of the assignment is built
/// into something (a comma, an array, an object, a variable, a comparison, a string conversion): it is
/// a plain `null` here, where yq keeps its empty node, so a blank line or a bare `-` becomes `null`
/// and `.a == (1 = 5)` is `true` where yq's is `false`. Recorded in `docs/compliance/yq/limitations.md`.
const BUILT_INTO: &[(&str, &str, &str)] = &[
    ("[1 = 5]", "- null\n", "-\n"),
    ("[(1,2) = 5]", "- null\n", "-\n"),
    ("(1 = 5), 7", "null\n7\n", "\n7\n"),
    ("{\"a\": (1 = 5)}", "a: null\n", "a:\n"),
    (".a == (1 = 5)", "true\n", "false\n"),
    ("(1 = 5) == .a", "true\n", "false\n"),
    ("(1 = 5) | tostring", "null\n", "\n"),
    ("(1 = 5) as $x | [$x]", "- null\n", "-\n"),
    ("[(1 = 5), 2]", "- null\n- 2\n", "-\n- 2\n"),
    ("(1 = 5) | [.]", "- null\n", "-\n"),
    (
        "{\"a\": (1 = 5), \"b\": 2}",
        "a: null\nb: 2\n",
        "a:\nb: 2\n",
    ),
    ("[1 |= 5]", "- null\n", "-\n"),
    ("[1 += 5]", "- null\n", "-\n"),
    ("[\"a\" = 5]", "- null\n", "-\n"),
    ("(1 = 5) | . as $x | $x", "null\n", "\n"),
    ("[(1 = 5) | .]", "- null\n", "-\n"),
    ("(1 = 5) | @yaml", "null\n\n", "\n\n"),
];

fn run(filter: &str) -> Result<(String, i32)> {
    run_yq_stdin(filter, "a: 1\n", &["-n"])
}

#[test]
fn literal_target_assignment_returns_the_empty_node_5828() -> Result<()> {
    for &(filter, expected) in ROWS {
        let (stdout, code) = run(filter)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "yq -n {filter:?}");
    }
    Ok(())
}

#[test]
fn literal_target_assignment_built_into_a_value_is_null_5828() -> Result<()> {
    for &(filter, here, yq) in BUILT_INTO {
        assert_ne!(here, yq, "{filter:?} is a divergence row");
        let (stdout, code) = run(filter)?;
        assert_eq!((stdout.as_str(), code), (here, 0), "yq -n {filter:?}");
    }
    Ok(())
}
