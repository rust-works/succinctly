//! #8663: yq's `column` of the null of an empty block sequence item (`- ` with nothing after it).
//!
//! go-yaml marks such an item's empty scalar with the end of its `-` token, one column past the
//! `-`. An item with a property is at the property, and an item whose value is on a later line is
//! at that value.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin};

const POSITIONS: &str = "[..|[line,column]]";
const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn an_empty_item_is_one_column_past_its_dash_8663() -> Result<()> {
    for (input, expected) in [
        ("- \n- 1\n", "[[1,1],[1,2],[2,3]]\n"),
        ("-\n", "[[1,1],[1,2]]\n"),
        ("-", "[[1,1],[1,2]]\n"),
        ("-  \n", "[[1,1],[1,2]]\n"),
        ("- # c\n", "[[1,1],[1,2]]\n"),
        ("-   # c\n", "[[1,1],[1,2]]\n"),
        ("- # c\n  # d\n- 2\n", "[[1,1],[1,2],[3,3]]\n"),
        ("-\n  # c\n-\n", "[[1,1],[1,2],[3,2]]\n"),
        ("-\n-\n-\n", "[[1,1],[1,2],[2,2],[3,2]]\n"),
        ("- \n  \n- 2\n", "[[1,1],[1,2],[3,3]]\n"),
        ("- \r\n- 1\r\n", "[[1,1],[1,2],[2,3]]\n"),
        ("a:\n- \n", "[[1,1],[2,1],[2,2]]\n"),
        ("k:\n  - \n  -\n", "[[1,1],[2,3],[2,4],[3,4]]\n"),
        ("a:\n  -\n  - b\n", "[[1,1],[2,3],[2,4],[3,5]]\n"),
        ("  - \n  - \n", "[[1,3],[1,4],[2,4]]\n"),
        // Nested on one line, and on the next.
        ("- - \n", "[[1,1],[1,3],[1,4]]\n"),
        ("- - - \n", "[[1,1],[1,3],[1,5],[1,6]]\n"),
        ("- - a\n  - \n", "[[1,1],[1,3],[1,5],[2,4]]\n"),
        ("-\n -\n", "[[1,1],[2,2],[2,3]]\n"),
        // Columns count characters (#4364).
        ("- é\n- \n", "[[1,1],[1,3],[2,2]]\n"),
        // Counted from the first content line (#4363), the `---` and its blanks set aside.
        ("--- \n- \n", "[[1,1],[1,2]]\n"),
        ("%YAML 1.2\n---\n- \n", "[[1,1],[1,2]]\n"),
        ("# h\n- \n", "[[1,1],[1,2]]\n"),
        ("\n\n- \n", "[[1,1],[1,2]]\n"),
        ("--- -\n", "[[1,1],[1,2]]\n"),
        ("--- - \n- \n", "[[1,1],[1,3],[1,4]]\n"),
        (
            "x: 1\n---\n- \n- \n",
            "[[1,1],[1,4]]\n[[3,1],[3,2],[4,2]]\n",
        ),
        ("-\n---\n-\n", "[[1,1],[1,2]]\n[[3,1],[3,2]]\n"),
        ("-\n...\n", "[[1,1],[1,2]]\n"),
    ] {
        let (out, code) = run_yq_stdin(POSITIONS, input, JSON)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn an_item_with_a_value_or_a_property_keeps_its_place_8663() -> Result<()> {
    for (input, expected) in [
        // The property is the node's position.
        ("- !!str\n", "[[1,1],[1,3]]\n"),
        ("- !!null\n", "[[1,1],[1,3]]\n"),
        ("- !t\n", "[[1,1],[1,3]]\n"),
        ("- &a\n- *a\n", "[[1,1],[1,3],[2,3]]\n"),
        ("- \"\"\n", "[[1,1],[1,3]]\n"),
        // A value on a later line is the item's node.
        ("-\n  a: 1\n", "[[1,1],[2,3],[2,6]]\n"),
        ("-\n  x\n", "[[1,1],[2,3]]\n"),
        ("- \n  - 1\n", "[[1,1],[2,3],[2,5]]\n"),
        // A `-` that no blank follows is a plain scalar, and a mapping's empty value is past its `:`.
        ("[-]\n", "[[1,1],[1,2]]\n"),
        ("{a: -}\n", "[[1,1],[1,5]]\n"),
        ("- a: \n", "[[1,1],[1,3],[1,5]]\n"),
    ] {
        let (out, code) = run_yq_stdin(POSITIONS, input, JSON)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn every_route_that_reads_a_position_agrees_8663() -> Result<()> {
    for (filter, input, expected) in [
        (".[0] | [line, column]", "- \n- 1\n", "[1,2]\n"),
        (".[0] | [line, column]", "\n\n- \n", "[1,2]\n"),
        (".a[0] | [line, column]", "a:\n  - \n", "[2,4]\n"),
        ("[.[] | [line, column]]", "- \n", "[[1,2]]\n"),
        ("[.[] | select(. == null) | column]", "- \n- 1\n", "[2]\n"),
        (
            "[.. | select(tag == \"!!null\") | [line, column]]",
            "a:\n- \n- \nb:\n- \n",
            "[[2,2],[3,2],[5,2]]\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!(
            (out.as_str(), code),
            (expected, 0),
            "{filter} over {input:?}"
        );
    }
    // `--eval-all` reads a position off the source (`yq_runner/source_positions.rs`).
    let mut file = NamedTempFile::with_suffix(".yaml")?;
    file.write_all(b"- \n- 1\n")?;
    let (out, err, code) = run_yq_files(
        POSITIONS,
        &[file.path(), file.path()],
        &["ea", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        ("[[1,1],[1,2],[2,3],[1,1],[1,2],[2,3]]\n", "", 0)
    );
    Ok(())
}
