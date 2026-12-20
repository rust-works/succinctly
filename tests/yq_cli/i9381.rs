//! #9381: a parenthesised pipe or `as` binding after a pipe step that read a node's metadata and
//! then `key` or `path` ran on a copy, where a member has no style: `.x | (.b | select(style ==
//! "") | key)` named the quoted `b`. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: {a: s, b: \"q\", c: t}\ny: 1\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (".x | (.b | select(style == \"\") | key)", ""),
    (".x | (.b | select(style == \"double\") | path)", "[\"x\",\"b\"]\n"),
    (".x | (.b | [style, key])", "[\"double\",\"b\"]\n"),
    // A computed value keeps its position for the stages after the group.
    (".x | (.b | style) | path", "[\"x\",\"b\"]\n"),
    (".x | (1 as $k | .b | select(style == \"\") | key)", ""),
    (".x | 1 as $k | .b | select(style == \"\") | path", ""),
    (".x | .b as $z | $z | select(style == \"\") | key", ""),
    (".x | .[(\"a\",\"b\")] as $z | $z | select(style == \"\") | key", "\"a\"\n"),
    ("(\"a\",\"b\") as $k | .x | .[$k] as $z | $z | select(style == \"\") | key", "\"a\"\n"),
];

#[test]
fn a_group_after_a_pipe_step_reads_the_documents_own_metadata_9381() -> Result<()> {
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
