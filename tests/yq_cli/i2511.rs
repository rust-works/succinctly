//! Equal elements keep their own comments through a reverse or a slice (#2511). Every expected
//! document is yq v4.53.3's.

use crate::run_yq_stdin;
use anyhow::Result;

const INPUT: &str = "arr:\n  - a # c0\n  - a # c1\n  - b # c2\n  - a # c3\n";

fn assert_prints(filter: &str, expected: &str) -> Result<()> {
    let (output, exit_code) = run_yq_stdin(filter, INPUT, &[])?;
    assert_eq!(exit_code, 0, "{filter}");
    assert_eq!(output, expected, "{filter}");
    Ok(())
}

#[test]
fn test_slice_update_keeps_the_comments_of_the_kept_elements_2511() -> Result<()> {
    let tail = "arr:\n  - a # c1\n  - b # c2\n  - a # c3\n";
    for filter in [
        ".arr |= .[1:]",
        ".arr |= (.[1:])",
        ".arr = (.arr | .[1:])",
        ".arr = .arr[1:]",
    ] {
        assert_prints(filter, tail)?;
    }
    assert_prints(".arr |= .[-2:]", "arr:\n  - b # c2\n  - a # c3\n")?;
    assert_prints(".arr |= .[1:3]", "arr:\n  - a # c1\n  - b # c2\n")?;
    assert_prints(".arr |= .[:2]", "arr:\n  - a # c0\n  - a # c1\n")?;
    assert_prints(".arr |= .[9:]", "arr: []\n")?;
    assert_prints(".arr |= .[3:1]", "arr: []\n")
}

#[test]
fn test_reverse_assigned_to_its_own_path_keeps_each_comment_2511() -> Result<()> {
    assert_prints(
        ".arr = (.arr | reverse)",
        "arr:\n  - a # c3\n  - b # c2\n  - a # c1\n  - a # c0\n",
    )
}
