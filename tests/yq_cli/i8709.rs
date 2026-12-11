//! #8709: where yq's `line` and `column` put the empty key or value of an explicit `? ` entry.
//!
//! go-yaml marks a null that stands for no text from the tokens around it: one past the `?` or
//! `:` that leaves it empty, or, for a key with no `:` at all, the token that follows. A line
//! indented less than the mapping closes it where its content starts, and the value of an empty key
//! then takes the key's own mark. Otherwise the end of the text is the line after the last one.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const POSITIONS: &str = "[..|[line,column]], [..|key|[line,column]]";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn check(cases: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, nodes, keys) in cases {
        let (out, code) = run_yq_stdin(POSITIONS, input, JSON)?;
        let expected = format!("{nodes}\n{keys}\n");
        assert_eq!((out, code), (expected, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn an_empty_key_or_value_is_one_past_its_indicator_8709() -> Result<()> {
    check(&[
        ("? \n: 1\n", "[[1,1],[2,3]]", "[[1,2]]"),
        ("? \n:\n", "[[1,1],[2,2]]", "[[1,2]]"),
        ("? a\n: \n", "[[1,1],[2,2]]", "[[1,3]]"),
        // One past the `:` is on its own line, final line break or none.
        ("? a\n:", "[[1,1],[2,2]]", "[[1,3]]"),
        ("  ? b\n  :", "[[1,3],[2,4]]", "[[1,5]]"),
        ("  ? 'q'\r\n  :", "[[1,3],[2,4]]", "[[1,5]]"),
        (
            "a:\n  ? b\n  :\nc: 1\n",
            "[[1,1],[2,3],[3,4],[4,4]]",
            "[[1,1],[2,5],[4,1]]",
        ),
    ])
}

#[test]
fn a_value_with_no_colon_is_at_the_token_after_it_8709() -> Result<()> {
    check(&[
        ("? a\n", "[[1,1],[2,1]]", "[[1,3]]"),
        ("--- ? a\n", "[[1,1],[2,1]]", "[[1,3]]"),
        ("? a\r\n", "[[1,1],[2,1]]", "[[1,3]]"),
        ("? a\nb: 1\n", "[[1,1],[2,1],[2,4]]", "[[1,3],[2,1]]"),
        ("  ? a\n  b: 1\n", "[[1,3],[2,3],[2,6]]", "[[1,5],[2,3]]"),
        (
            "k:\n  ? a\nz: 1\n",
            "[[1,1],[2,3],[3,1],[3,4]]",
            "[[1,1],[2,5],[3,1]]",
        ),
        // The end of the text is the line after the last, with or without its line break.
        ("? a", "[[1,1],[2,1]]", "[[1,3]]"),
        ("? a\n  ", "[[1,1],[3,1]]", "[[1,3]]"),
        // Trailing spaces left of a nested mapping close it where they end.
        (
            "- - ? a\n  ",
            "[[1,1],[1,3],[1,5],[2,3]]",
            "[[0,0],[0,0],[1,7]]",
        ),
    ])
}

#[test]
fn the_value_of_an_empty_key_follows_what_closes_its_mapping_8709() -> Result<()> {
    check(&[
        ("?\n", "[[1,1],[2,1]]", "[[1,2]]"),
        ("?", "[[1,1],[2,1]]", "[[1,2]]"),
        ("x: 1\n? \n", "[[1,1],[1,4],[3,1]]", "[[1,1],[2,2]]"),
        ("x: 1\n? ", "[[1,1],[1,4],[3,1]]", "[[1,1],[2,2]]"),
        // A nested mapping that a dedent closes: the value takes the key's mark.
        ("- ? \n", "[[1,1],[1,3],[1,4]]", "[[0,0],[1,4]]"),
        ("a:\n  ? \n", "[[1,1],[2,3],[2,4]]", "[[1,1],[2,4]]"),
        // Nothing dedents before the end of the text.
        ("- ? ", "[[1,1],[1,3],[2,1]]", "[[0,0],[1,4]]"),
        ("a:\n  ?", "[[1,1],[2,3],[3,1]]", "[[1,1],[2,4]]"),
        // A sibling at the mapping's own indentation is the token after.
        (
            "a:\n  ?\n  b: 1\n",
            "[[1,1],[2,3],[3,3],[3,6]]",
            "[[1,1],[2,4],[3,3]]",
        ),
    ])
}
