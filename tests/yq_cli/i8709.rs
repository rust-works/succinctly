//! #8709: where yq's `line` and `column` put the empty key or value of an explicit `? ` entry.
//!
//! go-yaml marks a null that stands for no text from the tokens around it: one past the `?` or
//! `:` that leaves it empty, or, for a key with no `:` at all, the token that follows. A sibling
//! key is that token. A dedent closes the mapping, marked where the last token was read to. The
//! end of a text that closes nothing is the line after the last one.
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
        ("x: 1\n? \n", "[[1,1],[1,4],[3,1]]", "[[1,1],[2,2]]"),
        // A nested mapping that a dedent closes: the value is just past the `?`.
        ("- ? \n", "[[1,1],[1,3],[1,4]]", "[[0,0],[1,4]]"),
        ("a:\n  ? \n", "[[1,1],[2,3],[2,4]]", "[[1,1],[2,4]]"),
        // A sibling at the mapping's own indentation is the token after.
        (
            "a:\n  ?\n  b: 1\n",
            "[[1,1],[2,3],[3,3],[3,6]]",
            "[[1,1],[2,4],[3,3]]",
        ),
    ])
}

/// Nothing dedents before the end of a text with no final line break, so the value is on the line
/// after it. `key`'s position of a `?` that ends the text is #8727.
#[test]
fn the_value_after_a_final_question_mark_is_past_the_text_8709() -> Result<()> {
    for (input, expected) in [
        ("?", "[[1,1],[2,1]]\n"),
        ("x: 1\n? ", "[[1,1],[1,4],[3,1]]\n"),
        ("- ? ", "[[1,1],[1,3],[2,1]]\n"),
        ("a:\n  ?", "[[1,1],[2,3],[3,1]]\n"),
    ] {
        let (out, code) = run_yq_stdin("[..|[line,column]]", input, JSON)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?}");
    }
    Ok(())
}

/// The value of a key with no `:` in a mapping that something other than a sibling closes.
#[test]
fn a_closed_mapping_marks_its_value_where_the_last_token_was_read_8709() -> Result<()> {
    for (input, expected) in [
        // Quoted and flow keys, aliases, anchors and tags are read no further than themselves.
        ("a:\n  ? \"q\"\nz: 1\n", "[[2,8],[3,4]]"),
        ("a:\n  ? 'q'\n", "[[2,8]]"),
        ("a:\n  ? [x]\n\n\nz: 1\n", "[[2,8],[5,4]]"),
        ("a:\n  ? {a: 1}\n---\nm: 1\n", "[[2,11]]"),
        ("a:\n  ? &x\nz: 1\n", "[[2,7],[3,4]]"),
        ("a:\n  ? !t\nz: 1\n", "[[2,7],[3,4]]"),
        ("x: &x v\na:\n  ? *x\nz: 1\n", "[[1,4],[3,7],[4,4]]"),
        ("a:\n  ? \"a\n    c\"\nz: 1\n", "[[3,7],[4,4]]"),
        ("a:\n  ? a: \"1\"\nz: 1\n", "[[2,11],[3,4]]"),
        (" ? \"q\"\n", "[[1,7]]"),
        ("- ? [a]\n", "[[1,8]]"),
        // A plain or block scalar is read on to the next token or comment.
        ("a:\n  ? q\nz: 1\n", "[[3,1],[3,4]]"),
        ("a:\n  ? &x q\nz: 1\n", "[[3,1],[3,4]]"),
        ("a:\n  ? a b\n    c\nz: 1\n", "[[4,1],[4,4]]"),
        ("a:\n  ? - s\nz: 1\n", "[[3,1],[3,4]]"),
        ("a:\n  ? a: 1\nz: 1\n", "[[3,1],[3,4]]"),
        ("a:\n  ? |\n    say \"x\"\nz: 1\n", "[[4,1],[4,4]]"),
        ("a:\n  ? |\n    # in\nz: 1\n", "[[4,1],[4,4]]"),
        ("a:\n  ? >-\n    x]\n# t\nz: 1\n", "[[4,1],[5,4]]"),
        ("a:\n  ? q\n# t\nz: 1\n", "[[3,1],[4,4]]"),
        ("a:\n  ? q\n# t\n", "[[3,1]]"),
        ("a:\n  ? q ?\nz: 1\n", "[[3,1],[3,4]]"),
        ("a:\n  ? - -\nz: 1\n", "[[2,8],[3,4]]"),
        (
            "b: |\n  t\n# c\na:\n  ? \"q\"\nz: 1\n",
            "[[1,4],[5,8],[6,4]]",
        ),
        ("a:\n  ? |+\n    t\n\n\n# c\nz: 1\n", "[[6,1],[7,4]]"),
        // A same-line comment is read with the token before it.
        ("a:\n  ? q # c\nz: 1\n", "[[2,10],[3,4]]"),
        ("a:\n  ? \"q\" # c\n", "[[2,12]]"),
        ("a:\n  ?  # c\nz: 1\n", "[[2,9],[3,4]]"),
        ("a:\n  ? q\t# c\nz: 1\n", "[[2,10],[3,4]]"),
        // A comment at the mapping's own column, or one right of it, places the value.
        ("? q\n# t\n", "[[2,2]]"),
        ("? q\n# t", "[[2,2]]"),
        ("? q\n\n\n# t\n", "[[4,2]]"),
        ("? q\n# t\n# u\n", "[[2,2]]"),
        ("? q\n# t\n...\n", "[[2,2]]"),
        ("? q\n# t\n  # u\n", "[[2,2]]"),
        ("? q\n  # u\n# t\n", "[[4,1]]"),
        ("? q\n  # t\n", "[[3,1]]"),
        ("? q\n# t\n\n\n", "[[5,1]]"),
        ("? q\n\n# t\n\n", "[[3,2]]"),
        ("? q\n# t\n\n---\nm: 1\n", "[[2,2]]"),
        ("? \"q\"\n# t\n", "[[2,2]]"),
        ("? |\n    t\n# t\n", "[[3,2]]"),
        ("x: 1\n? q\n# t\n", "[[1,4],[3,2]]"),
        ("a:\n  ? q\n  # t\nz: 1\n", "[[3,4],[4,4]]"),
        ("a:\n  ? q\n   # t\nz: 1\n", "[[3,4],[4,4]]"),
        ("a:\n  ?\n  # c\nz: 1\n", "[[3,4],[4,4]]"),
        ("a:\n  ? q\n  # t\n\nz: 1\n", "[[3,4],[5,4]]"),
        ("- - ? q\n    # t\n- z\n", "[[2,6],[3,3]]"),
        ("? q\n# t\nb: 1\n", "[[3,1],[3,4]]"),
        ("a:\n  ? q\n  # t\n  b: 1\n", "[[4,3],[4,6]]"),
    ] {
        let filter = r#"[.. | select(kind == "scalar") | [line,column]]"#;
        let (out, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!((out.lines().next(), code), (Some(expected), 0), "{input:?}");
    }
    Ok(())
}
