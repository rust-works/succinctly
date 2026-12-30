//! #9968: a `del` group ends at a target with no parent.
//!
//! Every expectation was captured from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const MAP: &str = "a: 1 # one\nb: 2\n";
const LIST: &str = "- 10\n- 20\n- 30\n- 40\n";

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `. as $v` is a copy of the root, with no parent. These deleted the document, which `-i` wrote.
#[test]
fn a_copy_of_the_root_ends_the_group_9968() -> Result<()> {
    check(&[
        (MAP, r#". as $v | del((.a | select(key == "a")), $v)"#, MAP),
        (
            MAP,
            r#". as $v | del((.a | select(key == "a")), $v, .b)"#,
            "a: 1 # one\n",
        ),
        (
            MAP,
            r#". as $v | del($v, (.a | select(key == "a")))"#,
            "b: 2\n",
        ),
        (
            "x: [1]\nb: 2\n",
            ". as $v | del((.x[] | select(key == 0)), $v)",
            "x: [1]\nb: 2\n",
        ),
        (
            MAP,
            r#".b = 3 | . as $v | .a as $w | del((.[] | select(key == "a" or key == "b")), $v)"#,
            "a: 1 # one\nb: 3\n",
        ),
        (
            "a: 1\nb: 2\n---\na: 3\n",
            r#". as $v | del((.a | select(key == "a")), $v)"#,
            "a: 1\nb: 2\n---\na: 3\n",
        ),
    ])
}

/// A slice of the root has no parent either.
#[test]
fn a_slice_of_the_root_ends_a_group_chosen_by_key_9968() -> Result<()> {
    check(&[
        (LIST, "del((.[] | select(key == 1)), .[2:3])", LIST),
        (
            LIST,
            "del((.[] | select(key == 1)), .[2:3], (.[] | select(key == 0)))",
            "- 20\n- 30\n- 40\n",
        ),
        (
            LIST,
            "del(.[2:3], (.[] | select(key == 1)))",
            "- 10\n- 30\n- 40\n",
        ),
        // Beside a slice, an index is left to the group as written: it can pad the array.
        (
            "",
            r#".[0] = 3 | del((.[1] | select(key != "a")), .[:], .[-1])"#,
            "- 3\n",
        ),
        (
            "- 3\n",
            "del((.[] | select(key == 1)), .[3], .[:], (.[] | select(key == 1)))",
            "- 3\n- null\n- null\n",
        ),
    ])
}

/// `$v` is the input itself, a variable of another node, or read where `.` has a parent.
#[test]
fn a_group_that_names_a_node_with_a_place_is_left_alone_9968() -> Result<()> {
    check(&[
        (
            MAP,
            r#". as $v | $v | del((.a | select(key == "a")), $v)"#,
            "",
        ),
        (MAP, ". as $v | .a as $v | del(.b, $v)", "{}\n"),
        (
            "m: {a: 1, b: 2}\n",
            r#"with(.m; . as $v | del((.a | select(key == "a")), $v))"#,
            "{}\n",
        ),
    ])
}
