//! #9336: `path` or `key` after a parenthesised pipe that indexes by a computed key and then
//! selects by node metadata ran the pipe on values, where every style is `""`, every line 0 and a
//! plain timestamp `!!str`: `(.x.* | select(style == "")) | path` named all three members. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: {a: s, b: \"q\", c: t}\ny: 1\n";
const TIMESTAMP: &str = "x: {a: 2020-01-01, b: \"q\", c: s}\ny: 1\n";

/// (input, filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (DOC, "(.x.* | select(style == \"\")) | path", "[\"x\",\"a\"]\n[\"x\",\"c\"]\n"),
    (DOC, "(.x.* | select(style == \"double\")) | path", "[\"x\",\"b\"]\n"),
    (DOC, "(.x.* | select(line == 1)) | path", "[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"x\",\"c\"]\n"),
    (DOC, "(.x[(\"a\",\"b\")] | select(style == \"\")) | path", "[\"x\",\"a\"]\n"),
    (DOC, "(\"a\",\"b\") as $k | (.x[$k] | select(style == \"\")) | path", "[\"x\",\"a\"]\n"),
    (DOC, "((.x.* | select(style == \"\")) | select(true)) | path", "[\"x\",\"a\"]\n[\"x\",\"c\"]\n"),
    (DOC, "[(.x.* | select(style == \"\")) | key]", "[\"a\",\"c\"]\n"),
    (DOC, "((.x.* | select(style == \"\")), .y) | path", "[\"x\",\"a\"]\n[\"x\",\"c\"]\n[\"y\"]\n"),
    (TIMESTAMP, "(.x.* | select(tag == \"!!str\") | {\"v\": .}) | path", "[]\n[]\n"),
];

#[test]
fn path_after_a_parenthesised_metadata_select_names_the_selected_nodes_9336() -> Result<()> {
    for (input, filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
