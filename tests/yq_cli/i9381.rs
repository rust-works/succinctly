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
    // A computed value keeps its position for the stages after the group.
    (".x | (.b | style) | path", "[\"x\",\"b\"]\n"),
    // So does a missing member an inner group reaches, for the stages after it.
    (".x | ((.zz | select(style == \"\")) | path)", "[\"x\",\"zz\"]\n"),
    (".x | ((.zz | select(style == \"\")) | key)", "\"zz\"\n"),
    (".x | (1 as $k | .b | select(style == \"\") | key)", ""),
    (".x | 1 as $k | .b | select(style == \"\") | path", ""),
    (".x | .b as $z | $z | select(style == \"\") | key", ""),
    (".x | .[(\"a\",\"b\")] as $z | $z | select(style == \"\") | key", "\"a\"\n"),
    ("(\"a\",\"b\") as $k | .x | .[$k] as $z | $z | select(style == \"\") | key", "\"a\"\n"),
];

const ITEMS: &str = "items:\n  - name: \"one\" # c\n    port: 80\n  - name: two\n    port: \"81\"\n  - port: 82\n  - plain\n";

/// (filter, stdout) over a list, where yq re-emits a last stage once for the whole list.
#[rustfmt::skip]
const LIST_ROWS: &[(&str, &str)] = &[
    (".items[]? | (.name | select(line > 2) | [style, key])", "[\"\",\"name\"]\n"),
    (".items[] | (.name | select(tag == \"!!seq\") | \"\\(key)\")", "\"\"\n"),
];

#[test]
fn a_group_after_a_pipe_step_reads_the_documents_own_metadata_9381() -> Result<()> {
    let rows = ROWS.iter().map(|row| (DOC, row));
    for (input, (filter, expected)) in rows.chain(LIST_ROWS.iter().map(|row| (ITEMS, row))) {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
