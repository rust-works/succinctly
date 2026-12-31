//! #9067 (the union rows): `.a | (del(.x), .)` is the node once, without `x`, as yq deletes in
//! place and a union holds a node once. #5828 did that only where the union opened the program, so
//! behind a path each branch still got a copy and both were printed, which `-i` wrote to the file.
//! Every row is captured from yq v4.53.3.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "a: {x: 1, y: 2}\nb: 2\ns: [10, 20]\n";

fn check(filter: &str, expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (expected, "", 0),
        "{filter}"
    );
    Ok(())
}

#[test]
fn a_union_behind_a_path_is_the_node_once_9067() -> Result<()> {
    for (filter, expected) in [
        (".a | (del(.), .)", "{x: 1, y: 2}\n"),
        (".a | (., del(.))", "{x: 1, y: 2}\n"),
        (".a | (del(.x), .)", "{y: 2}\n"),
        (".a | (., del(.x))", "{y: 2}\n"),
        (".a | (del(.x), del(.y))", "{}\n"),
        (".a | (del(.x), del(.))", "{y: 2}\n"),
        (".a | (del(.x), .y = 9)", "{y: 9}\n"),
        (".a | (.x = 5, .)", "{x: 5, y: 2}\n"),
        // One item, in the block style `[.a | del(.x)]` prints here (yq keeps flow).
        ("[.a | (del(.x), .)]", "- y: 2\n"),
        (
            "(.a | (del(.x), .)) | parent",
            "a: {y: 2}\nb: 2\ns: [10, 20]\n",
        ),
        (".a | (del(.x), .) | key", "a\n"),
        (".a | (.x = 5, .) | path", "- a\n"),
        // Three branches are the node twice, as in yq.
        (".a | (., ., .)", "{x: 1, y: 2}\n{x: 1, y: 2}\n"),
        ("(.a | (del(.x), .)) | .y", "2\n"),
        (".a | (del(.x), .) | .y = 9", "{y: 9}\n"),
        (".s | (del(.[0]), del(.[0]))", "[]\n"),
        (".s | (del(.[0]), .)", "[20]\n"),
        (".a | (del(.nope), .)", "{x: 1, y: 2}\n"),
        (".b | (del(.x), .)", "2\n"),
        (".nope | (del(.x), .)", "null\n"),
        (".a | .y | (del(.), .)", "2\n"),
    ] {
        check(filter, expected)?;
    }
    Ok(())
}

#[test]
fn inplace_writes_the_document_once_9067() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    write!(file, "{DOC}")?;
    let (_stdout, stderr, code) = run_yq_files(".a | (del(.x), .)", &[file.path()], &["-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(file.path())?, "{y: 2}\n");
    Ok(())
}
