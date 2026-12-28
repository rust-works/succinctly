//! `pick`, `pivot`, `shuffle`, `to_number` and `from_unix` of an alias node in a write (#8519).
//!
//! yq reads the alias node, which has no tag, and refuses it. Every answer is yq v4.53.3's; its
//! messages also name the node's path (`(b)`, `[b]`, `path t`), which is empty here.

use crate::{run_yq_file, run_yq_stdin_with_stderr};
use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

const DOC: &str = "a: &x [1, 2, 3]\nb: *x\no: &o {p: 1, k: *x}\nq: *o\nw: &w \"12\"\nt: *w\nm: {k: *x, l: [*x, 3]}\nc: z\ni: 5\n";

const JSON: &[&str] = &["-o=json", "-I=0"];

const PICK: &str = "Error: cannot pick indices from type  ()";
const PIVOT: &str = "Error: cannot pivot node of type ";
const SHUFFLE: &str = "Error: node at path [] is not an array (it's a )";
const NUMBER: &str = "Error: cannot convert node at path  of tag  to number";
const UNIX: &str = "Error: from_unix only works on numbers, found  instead";

#[test]
fn an_alias_node_is_refused_in_a_write_8519() -> Result<()> {
    for (filter, want) in [
        (".c = (.b | pick([0]))", PICK),
        (".c = (.b | pick(select(false)))", PICK),
        (r#".c = (.b | pick(error("boom")))"#, "Error: boom"),
        (r#".c = (.q | pick(["p"]))"#, PICK),
        (".c = [.m.l[] | pick([0])]", PICK),
        (".i += (.b | pick([0]))", PICK),
        (".m |= (.k | pick([0]))", PICK),
        ("with(.m; .z = (.k | pick([0])))", PICK),
        (".b as $v | .c = ($v | pick([0]))", PICK),
        (".i = 1 | .c = (.b | pick([0]))", PICK),
        (".i = 1 | .b | pick([0])", PICK),
        (".c = (.b | pivot)", PIVOT),
        (".b |= pivot", PIVOT),
        (".b as $v | .c = ($v | pivot)", PIVOT),
        (".i = 1 | .b | pivot", PIVOT),
        (".c = (.b | shuffle)", SHUFFLE),
        (".b |= shuffle", SHUFFLE),
        (".c = (.t | to_number)", NUMBER),
        (".c = (.b | to_number)", NUMBER),
        (".t |= to_number", NUMBER),
        (".t as $v | .c = ($v | to_number)", NUMBER),
        (".i = 1 | .t | to_number", NUMBER),
        (".i += (.t | to_number)", NUMBER),
        (".c = (.t | from_unix)", UNIX),
        (".t |= from_unix", UNIX),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let got = (out.as_str(), err.lines().next().unwrap_or(""), code);
        assert_eq!(got, ("", want, 1), "{filter}");
    }
    Ok(())
}

/// Nodes that are no alias, and positions a write rebound, are read as before.
#[test]
fn a_node_that_is_no_alias_is_read_8519() -> Result<()> {
    for (filter, want) in [
        (".c = (.a | pick([0])) | .c", "[1]"),
        (r#".c = (.o | pick(["p"])) | .c"#, r#"{"p":1}"#),
        (".c = (.o | pick([.k | kind])) | .c", "{}"),
        (".c = (.a | pick([.[0] | length])) | .c", "[2]"),
        (".c = (.b[1:] | pick([0])) | .c", "[]"),
        (".b = [7, 8] | .c = (.b | pick([0])) | .c", "[7]"),
        (".b = [7, 8] | .b | pick([0])", "[7]"),
        (".c = (select(false) | .b | pivot) | .c", r#""z""#),
        (".c = (.a | shuffle | length) | .c", "3"),
        (".c = (.w | to_number) | .c", "12"),
        (".w |= to_number | .t", "12"),
        (r#".t = "7" | .c = (.t | to_number) | .c"#, "7"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let got = (out.trim_end(), err.as_str(), code);
        assert_eq!(got, (want, "", 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_refused_write_leaves_the_file_8519() -> Result<()> {
    for filter in [".c = (.b | pick([0]))", ".t |= to_number"] {
        let mut file = NamedTempFile::new()?;
        file.write_all(DOC.as_bytes())?;
        let (out, code) = run_yq_file(filter, file.path().to_str().unwrap(), &["-i"])?;
        let after = std::fs::read_to_string(file.path())?;
        assert_eq!(
            (out.as_str(), code, after.as_str()),
            ("", 1, DOC),
            "{filter}"
        );
    }
    Ok(())
}
