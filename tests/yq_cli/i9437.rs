//! #9437: a `select` in `map` or `with_entries` whose condition reads where an absent key stands
//! (`key`, `path`, `parent`) kept every entry. yq reads the condition read-only, where an absent key
//! gives no node. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"a":{"n":4,"k":{"p":1}},"b":{"n":6}}"#;

#[rustfmt::skip]
const CONDITION: &[(&str, &str)] = &[
    ("map(select(.zz | key))", "[]"),
    ("map(select(.zz | path))", "[]"),
    ("map(select(.zz | parent))", "[]"),
    (r#"map(select((.zz | key) == "zz"))"#, "[]"),
    ("map(select([.zz | key] | length == 0))", r#"[{"n":4,"k":{"p":1}},{"n":6}]"#),
    ("map(select(.[0]? | key))", "[]"),
    ("map(select(.zz | [key]))", r#"[{"n":4,"k":{"p":1}},{"n":6}]"#),
    ("map(select(.k.p | key))", r#"[{"n":4,"k":{"p":1}}]"#),
    ("map([select(.zz | key)])", "[[],[]]"),
    ("map(select(.zz | key) | .n)", "[]"),
    ("map(select(true) | select(.zz | key))", "[]"),
    ("with_entries(select(.zz | key))", "{}"),
    ("with_entries(select(.value.k | key))", r#"{"a":{"n":4,"k":{"p":1}}}"#),
    ("map(with_entries(select(.zz | key)))", "[{},{}]"),
    ("[.a, .b] | map(select(.k | key))", r#"[{"n":4,"k":{"p":1}}]"#),
    ("map(select(.k | key) | .n)", "[4]"),
    ("map_values(select(.k | key))", r#"{"a":{"n":4,"k":{"p":1}},"b":{"n":6}}"#),
    (r#"{"x": .a} | map(select(.k.zz | path))"#, "[]"),
];

#[rustfmt::skip]
const ELSEWHERE: &[(&str, &str)] = &[
    ("map(.zz | key)", r#"["zz","zz"]"#),
    ("map([.zz | path])", r#"[[["a","zz"]],[["b","zz"]]]"#),
    ("map(select(.n | key) | .n)", "[4,6]"),
    (r#"map(select(key == "b") | .n)"#, "[6]"),
    (".[] | select(.zz | key)", ""),
];

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn a_select_condition_finds_no_node_at_an_absent_key_in_a_map_9437() -> Result<()> {
    check(CONDITION)
}

/// Outside a condition an absent key keeps its place, as before.
#[test]
fn an_absent_key_keeps_its_place_outside_a_condition_9437() -> Result<()> {
    check(ELSEWHERE)
}
