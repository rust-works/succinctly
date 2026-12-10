//! #8649: yq builds the whole of `map(f)` before a consumer reads it, so a later element's error
//! is raised however little of the array is read. Expected results are from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "[1, \"x\", 3]\n";

#[test]
fn a_truncating_read_of_a_map_raises_a_later_error_8649() -> Result<()> {
    for (filter, message) in [
        ("map(. - 1) | .[0]", "cannot be subtracted"),
        ("map(. - 1) | .[]", "cannot be subtracted"),
        ("[1] + (map(. - 1) | .[0])", "cannot be subtracted"),
        ("map(. - 1) | map(.) | .[0]", "cannot be subtracted"),
        (r#"map(select(. == 1) // error("boom")) | .[0]"#, "boom"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert!(err.contains(message), "{filter}: {err}");
    }
    Ok(())
}

#[test]
fn a_map_whose_elements_all_succeed_still_answers_8649() -> Result<()> {
    for (filter, expected) in [
        ("map(.) | .[0]", "1\n"),
        ("map(. - 1) | .[0]", "0\n"),
        ("map(. - 1) | .[]", "0\n1\n"),
    ] {
        let doc = if filter == "map(.) | .[0]" {
            DOC
        } else {
            "[1, 2]\n"
        };
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
