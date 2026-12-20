//! #9350: `path` or `key` after a parenthesised `as` binding ran the binding's body on values
//! when a metadata read followed, where every style is `""` and every line 0:
//! `("a" as $k | .x.*) | select(line == 1) | key` named nothing. Every expected output was
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: {a: s, b: \"q\", c: t}\ny: 1\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"\")) | path", "[\"x\",\"a\"]\n"),
    ("(\"a\" as $k | .x.*) | select(line == 1) | key", "\"a\"\n\"b\"\n\"c\"\n"),
    ("(\"a\" as $k | (.x.* | select(style == \"\"))) | path", "[\"x\",\"a\"]\n[\"x\",\"c\"]\n"),
    ("((.x[(\"a\",\"b\")]) as $z | $z | select(style == \"\")) | path", "[\"x\",\"a\"]\n"),
    ("(\"a\" as $k | .x.* as $z | $z | select(style == \"double\")) | key", "\"b\"\n"),
    ("((\"a\" as $k | .x.* | select(style == \"\")) | .) | path", "[\"x\",\"a\"]\n[\"x\",\"c\"]\n"),
    ("[(\"a\" as $k | .x.* | select(style == \"\")) | key]", "[\"a\",\"c\"]\n"),
    ("(\"a\" as $k | \"b\" as $j | .x[$k, $j] | select(style == \"\")) | path", "[\"x\",\"a\"]\n"),
    // After a binding of two values, a stage that collects or branches sees both results at once.
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"flow\")) | [key]", "[]\n"),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"flow\")) | \"\\(key)\"", "\"\"\n"),
    ("((\"a\",\"b\") as $k | .x) | select(line == 1) | (.a, .b) | key", "\"a\"\n\"a\"\n\"b\"\n\"b\"\n"),
    // So does one run once for each node flowing into the binding.
    ("(.x, .x) | (.zz as $k | .a | select(anchor != \"\")) | [key]", "[]\n"),
    // A later stage that reads the bound name keeps its own binding.
    ("\"b\" as $k | (\"a\" as $k | .x[$k] | select(line == 1)) | [key, $k]", "[\"a\",\"b\"]\n"),
];

#[test]
fn path_after_a_parenthesised_binding_and_metadata_select_names_the_selected_nodes_9350(
) -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
