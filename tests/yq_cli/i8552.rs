//! #8552: yq reads every path of a `del` into a node before it deletes any, so `.s[-3]`, `.s["0"]`
//! and `.s[0]` on three elements are one element. Paths reaching into it under two spellings were
//! applied one after the other, the second to whatever the first had moved up: a value yq keeps
//! was removed, or an index that is in range raised.
//!
//! Every expected value is captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DEEP: &str = "s: [[[1, 2, 3], [4, 5, 6]], [[7, 8, 9]], [[10]]]\n";
const PAIRS: &str = "s: [[1, 2], [3, 4]]\n";

fn assert_json(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), code),
            (format!("{expected}\n").as_str(), 0),
            "`{filter}`"
        );
    }
    Ok(())
}

#[test]
fn two_spellings_of_one_element_are_one_element_8552() -> Result<()> {
    let first_item_gone = r#"{"s":[[[4,5,6]],[[7,8,9]],[[10]]]}"#;
    let first_emptied = r#"{"s":[[],[[7,8,9]],[[10]]]}"#;
    assert_json(
        DEEP,
        &[
            ("del(.s[-3][0], .s[0][0][0])", first_item_gone),
            ("del(.s[0][0], .s[-3][0][0])", first_item_gone),
            ("del(.s[-3][0], .s[0][1])", first_emptied),
            ("del(.s[0][0], .s[-3][1])", first_emptied),
            (
                "del(.s[0][-2][0], .s[-3][0][2])",
                r#"{"s":[[[2],[4,5,6]],[[7,8,9]],[[10]]]}"#,
            ),
            // The second spelling counted from the end of what the first had shortened.
            (
                "del(.s[0][0][0], .s[0][-2][-3])",
                r#"{"s":[[[3],[4,5,6]],[[7,8,9]],[[10]]]}"#,
            ),
        ],
    )?;
    assert_json(
        PAIRS,
        &[
            // A string spelling an index names the same element.
            (r#"del(.s["-1"][0], .s[1][1])"#, r#"{"s":[[1,2],[]]}"#),
            ("del(.s[-2][-1], .s[0][-2])", r#"{"s":[[],[3,4]]}"#),
        ],
    )
}

/// A negative index counts from the length at the moment its path is read, which an earlier path
/// past the end has padded.
#[test]
fn a_negative_index_counts_the_padding_before_it_8552() -> Result<()> {
    assert_json(
        PAIRS,
        &[
            ("del(.s[3], .s[-1][0])", r#"{"s":[[1,2],[3,4],null]}"#),
            ("del(.s[-1][0], .s[3])", r#"{"s":[[1,2],[4],null]}"#),
        ],
    )
}

#[test]
fn an_index_out_of_range_still_raises_8552() -> Result<()> {
    let (_, err, code) = run_yq_stdin_with_stderr("del(.s[-5][0], .s[0][0])", PAIRS, &[])?;
    assert_eq!(code, 1);
    assert!(
        err.contains("index [-5] out of range, array size is 2"),
        "{err}"
    );
    Ok(())
}

/// Through an alias, the two spellings reach the shared node once.
#[test]
fn two_spellings_through_an_alias_reach_the_shared_node_8552() -> Result<()> {
    let (out, code) = run_yq_stdin(
        "del(.s[-3][0][0], .s[0][0][1])",
        "s: [&a [[1, 2], [3]], 4, *a]\n",
        &[],
    )?;
    assert_eq!((out.as_str(), code), ("s: [&a [[], [3]], 4, *a]\n", 0));
    Ok(())
}

/// Padding through an alias pads the shared node, so the index after it is out of range, as in
/// yq. The paths are left as written there, rather than counted against the unpadded lengths.
#[test]
fn padding_through_an_alias_leaves_the_paths_as_written_8552() -> Result<()> {
    let (_, err, code) = run_yq_stdin_with_stderr(
        "del(.s[-1][3], .s[-3][-1][-1])",
        "s: [&a [[{\"0\": 1}, [2, 3]]], [[[4, 5]]], *a]\n",
        &[],
    )?;
    assert_eq!(code, 1);
    assert!(
        err.contains("index [-1] out of range, array size is 0"),
        "{err}"
    );
    Ok(())
}
