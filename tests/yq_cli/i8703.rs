//! #8703: go-yaml counts U+0085, U+2028 and U+2029 as line breaks when it marks a node, so
//! `line` and `column` do too. Expected values are yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

fn assert_rows(filter: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(input, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (want, 0), "input {input:?}");
    }
    Ok(())
}

#[test]
fn line_and_column_count_nel_ls_and_ps_as_breaks_8703() -> Result<()> {
    assert_rows(
        "[..|[line,column]]",
        &[
            ("\u{85}k: 1\n", "[[2,1],[2,4]]\n"),
            ("a: 1\n\u{85}b: 2\n", "[[1,1],[1,4],[3,4]]\n"),
            ("a: \"x\u{85}y\"\nb: 2\n", "[[1,1],[1,4],[3,4]]\n"),
            ("a: 'x\u{2028}y'\nb: 2\n", "[[1,1],[1,4],[3,4]]\n"),
            ("a: \"x\u{2029}y\"\nb: 2\n", "[[1,1],[1,4],[3,4]]\n"),
            ("a: 1 # c\u{85}\nb: 2\n", "[[1,1],[1,4],[3,4]]\n"),
            ("a: |\n  x\u{85}  y\nb: 2\n", "[[1,1],[1,4],[4,4]]\n"),
            ("[a,\u{85}b]\n", "[[1,1],[1,2],[2,1]]\n"),
            ("[é,\u{2028}é, é]\n", "[[1,1],[1,2],[2,1],[2,4]]\n"),
            ("a: x\u{85}\nb: 2\n", "[[1,1],[1,4],[3,4]]\n"),
            ("a: 1\r\u{85}b: 2\n", "[[1,1],[1,4],[3,4]]\n"),
            ("--- \u{85}k: 1\n", "[[2,1],[2,4]]\n"),
            ("{a: \u{85}, b: 1}\n", "[[1,1],[2,1],[2,6]]\n"),
        ],
    )
}

#[test]
fn breaks_in_the_slurped_header_are_not_counted_8703() -> Result<()> {
    assert_rows(
        "[..|[line,column]]",
        &[
            ("# c\u{85}d\nk: 1\n", "[[1,1],[1,4]]\n"),
            ("# \u{2028}\n# \u{2029}\nk: 1\n", "[[1,1],[1,4]]\n"),
        ],
    )
}

#[test]
fn an_empty_document_is_numbered_past_the_breaks_8703() -> Result<()> {
    assert_rows(
        "[line,column]",
        &[
            ("a: 1\u{85}\n---\n", "[1,1]\n[4,1]\n"),
            ("a: \"\u{85}\"\n---\n", "[1,1]\n[4,1]\n"),
            ("a: 1 #\u{85}\n---\n# c\n", "[1,1]\n[5,1]\n"),
            ("# \u{85}\n---\n", "[0,0]\n"),
            ("a: 1\n---\n# c\u{2028}", "[1,1]\n[4,1]\n"),
            ("a: 1\n---\n# c\u{85}# d", "[1,1]\n[5,1]\n"),
            ("a: 1\n---\n# c\u{2029} \u{2028}", "[1,1]\n[5,1]\n"),
            ("a: 1\n---\n# c\u{85}\n", "[1,1]\n[5,1]\n"),
        ],
    )
}

#[test]
fn a_comment_after_a_break_does_not_move_an_empty_value_8703() -> Result<()> {
    assert_rows(
        ".a | line",
        &[
            ("a: \u{85} # c\nb: 2\n", "1\n"),
            ("a: \u{85}# c\nb: 2\n", "1\n"),
        ],
    )
}

#[test]
fn a_value_ending_its_line_after_a_break_keeps_the_next_key_right_8703() -> Result<()> {
    assert_rows(".b | [line, column]", &[("a: \u{85}\nb: 2\n", "[3,4]\n")])
}
