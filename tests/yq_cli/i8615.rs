//! #8615: a leading `---` line with only a comment on it is header to yq (with the line the comment
//! takes with it, #6276), so `line` counts from what follows; and an input that is header and nothing
//! else holds a null at `[0,0]`.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn a_marker_line_with_a_comment_is_not_counted_8615() -> Result<()> {
    for (input, expected) in [
        ("--- # c\na: 1\nb: 2\n", "[[1,1],[1,4]]\n"),
        ("--- #c\nz: 0\nb:\n  - 1\n", "[[1,1],[2,3],[2,5]]\n"),
        ("---\t# c\nz\n- a\n- b\n", "[[1,1],[1,3],[2,3]]\n"),
        ("# h\n--- # c\na: 1\nb: 2\n", "[[1,1],[1,4]]\n"),
        ("--- # c\n# d\na: 1\nb: 2\n", "[[1,1],[1,4],[2,4]]\n"),
        ("--- # c\nz: 0\n# d\na: 1\n", "[[1,1],[1,4]]\n"),
        ("--- # c\n---\nz: 0\nb: 1\n", "[[1,1],[1,4],[2,4]]\n"),
        // Not a first marker, so the line is counted as any other.
        ("a: 1\n--- # c\nb: 2\n", "[[1,1],[1,4]]\n[[3,1],[3,4]]\n"),
    ] {
        let (out, code) = run_yq_stdin("[(..|[line,column])]", input, JSON)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?}");
    }
    // Without the header preprocessing nothing is set aside.
    let (out, code) = run_yq_stdin(
        "[(..|[line,column])]",
        "--- # c\nz: 0\n",
        &["--header-preprocess=false", "-o=json", "-I=0"],
    )?;
    assert_eq!((out.as_str(), code), ("[[2,1],[2,4]]\n", 0));
    Ok(())
}

#[test]
fn an_input_that_is_only_a_header_is_at_zero_8615() -> Result<()> {
    for input in [
        "\n",
        "\n\n",
        "# c\n",
        "---\n",
        "--- \n",
        "---\n# c\n",
        "---\n---\n",
        "%YAML 1.2\n---\n",
        "--- # c\n",
        "--- # c\n&b [1]\n",
    ] {
        let (out, code) = run_yq_stdin("[line,column]", input, JSON)?;
        assert_eq!((out.as_str(), code), ("[0,0]\n", 0), "{input:?}");
    }
    // A null that is written has a position.
    for input in ["--- ~\n", "---\n~\n", "--- null\n"] {
        let (out, code) = run_yq_stdin("[line,column]", input, JSON)?;
        assert_eq!((out.as_str(), code), ("[1,1]\n", 0), "{input:?}");
    }
    Ok(())
}
