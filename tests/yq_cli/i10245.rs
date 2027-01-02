//! #10245: a program that writes comments on a document read with `-p xml` and written with `-o xml`
//! changes them. The XML encoder writes the comments yq's decoder gave each node (#7212), and laid them
//! over what the program had written. Every row was captured from yq v4.53.3.
use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const FULL: &str = "<!-- top --><a><!-- in --><b>1</b><!-- after b --><c><!-- ic --><d>2</d><!-- ad --></c><!-- ac --></a><!-- end -->";
const LINE: &str = "<a><!-- in --><b>1<!-- l --></b><c/></a>";
const PLAIN: &str = "<a><b>1<!-- l --></b><c/></a>";
const ITEMS: &str = "<r><i>1<!-- x --></i><!-- f --><i>2<!-- y --></i></r>";

/// (stdin, filter, yq's stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (LINE, "... comments=\"\"", "<a>\n  <b>1</b>\n  <c></c>\n</a>\n"),
    (LINE, ".. comments=\"\"", "<a><!-- in -->\n  <b>1</b>\n  <c></c>\n</a>\n"),
    (LINE, ".a.b line_comment=\"\"", "<a><!-- in -->\n  <b>1</b>\n  <c></c>\n</a>\n"),
    (LINE, ".a.b line_comment=\"new\"", "<a><!-- in -->\n  <b>1<!--new --></b>\n  <c></c>\n</a>\n"),
    (LINE, ".a.b line_comment |= \"u\"", "<a><!-- in -->\n  <b>1<!--u --></b>\n  <c></c>\n</a>\n"),
    (LINE, ".a.b line_comment=\"#h\"", "<a><!-- in -->\n  <b>1<!--h --></b>\n  <c></c>\n</a>\n"),
    (LINE, "(.a.b | key) head_comment=\"k\"", "<a><!--k -->\n  <b>1<!-- l --></b>\n  <c></c>\n</a>\n"),
    (LINE, "(.a.b | key) comments=\"\"", "<a>\n  <b>1<!-- l --></b>\n  <c></c>\n</a>\n"),
    (LINE, ".a.b = 5 | .a.b line_comment=\"v\"", "<a><!-- in -->\n  <b>5<!--v --></b>\n  <c></c>\n</a>\n"),
    (LINE, ".a.b = 5", "<a><!-- in -->\n  <b>5<!-- l --></b>\n  <c></c>\n</a>\n"),
    (LINE, ". head_comment=\"h\"", "<!--h --><a><!-- in -->\n  <b>1<!-- l --></b>\n  <c></c>\n</a>\n"),
    (LINE, ".a = {\"b\": 3}", "<a>\n  <b>3</b>\n</a>\n"),
    (FULL, "... comments=\"\"", "<a>\n  <b>1</b>\n  <c>\n    <d>2</d>\n  </c>\n</a>\n"),
    (FULL, ".. comments=\"\"", "<!-- top -->\n<a><!-- in -->\n  <b>1</b>\n  <c><!-- ic -->\n    <d>2</d>\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, ".a.b foot_comment=\"\"", "<!-- top -->\n<a><!-- in -->\n  <b>1</b>\n  <c><!-- ic -->\n    <d>2</d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, "(.a | key) head_comment=\"\"", "<a><!-- in -->\n  <b>1</b><!-- after b -->\n  <c><!-- ic -->\n    <d>2</d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, "(.a | key) head_comment=\"t\"", "<!--t -->\n<a><!-- in -->\n  <b>1</b><!-- after b -->\n  <c><!-- ic -->\n    <d>2</d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, ". comments=\"x\"", "<!--xx --><!-- top -->\n<a><!-- in -->\n  <b>1</b><!-- after b -->\n  <c><!-- ic -->\n    <d>2</d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end --><!--x -->\n"),
    (FULL, "(.a.b | key) line_comment=\"k\"", "<!-- top -->\n<a><!-- ink -->\n  <b>1</b><!-- after b -->\n  <c><!-- ic -->\n    <d>2</d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, "(.a.b, .a.c.d) line_comment=\"v\"", "<!-- top -->\n<a><!-- in -->\n  <b>1<!--v --></b><!-- after b -->\n  <c><!-- ic -->\n    <d>2<!--v --></d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, ".a.b line_comment=\"m\\nn\"", "<!-- top -->\n<a><!-- in -->\n  <b>1<!-- m\nn --></b><!-- after b -->\n  <c><!-- ic -->\n    <d>2</d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, "with(.a.b; . line_comment=\"w\")", "<!-- top -->\n<a><!-- in -->\n  <b>1<!--w --></b><!-- after b -->\n  <c><!-- ic -->\n    <d>2</d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, ".a.b line_comment=\"x\" | del(.a.c)", "<!-- top -->\n<a><!-- in -->\n  <b>1<!--x --></b><!-- after b -->\n</a><!-- end -->\n"),
    (FULL, ".a.c.d comments=\"\" | .a.c.d = 7", "<!-- top -->\n<a><!-- in -->\n  <b>1</b><!-- after b -->\n  <c><!-- ic -->\n    <d>7</d>\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, ".a = {\"b\": 3}", "<!-- top -->\n<a>\n  <b>3</b>\n</a><!-- end -->\n"),
    (FULL, ".a |= {\"b\": 3}", "<!-- top -->\n<a>\n  <b>3</b>\n</a><!-- end -->\n"),
    (FULL, ". = {\"a\": {\"b\": 3}}", "<a>\n  <b>3</b>\n</a>\n"),
    (FULL, ". |= {\"a\": {\"b\": 3}}", "<a>\n  <b>3</b>\n</a>\n"),
    (FULL, "(.) = {\"a\": {\"b\": 3}}", "<a>\n  <b>3</b>\n</a>\n"),
    (FULL, ".a.c = {\"d\": 4}", "<!-- top -->\n<a><!-- in -->\n  <b>1</b><!-- after b -->\n  <c>\n    <d>4</d>\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, ".a = .a", "<!-- top -->\n<a><!-- in -->\n  <b>1</b><!-- after b -->\n  <c><!-- ic -->\n    <d>2</d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (FULL, ".a *= {\"b\": 3}", "<!-- top -->\n<a><!-- in -->\n  <b>3</b><!-- after b -->\n  <c><!-- ic -->\n    <d>2</d><!-- ad -->\n  </c><!-- ac -->\n</a><!-- end -->\n"),
    (PLAIN, ".a.b head_comment=\"h\"", "<a>\n  <b><!--h -->1<!-- l --></b>\n  <c></c>\n</a>\n"),
    (PLAIN, ".a.b foot_comment=\"h\"", "<a>\n  <b>1<!-- l --></b><!--h -->\n  <c></c>\n</a>\n"),
    (PLAIN, ".a.b comments=\"h\"", "<a>\n  <b><!--h -->1<!--h --></b><!--h -->\n  <c></c>\n</a>\n"),
    (PLAIN, ".a head_comment=\"h\"", "<a><!--h -->\n  <b>1<!-- l --></b>\n  <c></c>\n</a>\n"),
    (ITEMS, "... comments=\"\"", "<r>\n  <i>1</i>\n  <i>2</i>\n</r>\n"),
    (ITEMS, ".r.i[0] line_comment=\"\"", "<r>\n  <i>1</i><!-- f -->\n  <i>2<!-- y --></i>\n</r>\n"),
    (ITEMS, ".r.i[0] line_comment=\"n\"", "<r>\n  <i>1<!--n --></i><!-- f -->\n  <i>2<!-- y --></i>\n</r>\n"),
    (ITEMS, ".r.i[1] comments=\"\"", "<r>\n  <i>1<!-- x --></i><!-- f -->\n  <i>2</i>\n</r>\n"),
    (ITEMS, ".r.i[] line_comment=\"z\"", "<r>\n  <i>1<!--z --></i><!-- f -->\n  <i>2<!--z --></i>\n</r>\n"),
    (ITEMS, ".r.i head_comment=\"h\"", "<r><!--h -->\n  <i>1<!-- x --></i><!-- f -->\n  <i>2<!-- y --></i>\n</r>\n"),
    (ITEMS, ".r.i line_comment=\"h\"", "<r><!--h -->\n  <i>1<!-- x --></i><!-- f -->\n  <i>2<!-- y --></i>\n</r>\n"),
    (ITEMS, ".r.i = [1, 2]", "<r>\n  <i>1</i>\n  <i>2</i>\n</r>\n"),
    (ITEMS, ".r.i[0] = 7", "<r>\n  <i>7<!-- x --></i><!-- f -->\n  <i>2<!-- y --></i>\n</r>\n"),
];

#[test]
fn a_comment_write_from_xml_to_xml_takes_effect_10245() -> Result<()> {
    for &(input, filter, stdout) in ROWS {
        let (out, err, status) =
            run_yq_stdin_with_stderr(filter, input, &["-p", "xml", "-o", "xml"])?;
        let row = format!("-p xml -o xml {filter:?} on {input:?}");
        assert_eq!(out, stdout, "stdout of {row}");
        assert_eq!(err, "", "stderr of {row}");
        assert_eq!(status, 0, "exit status of {row}");
    }
    Ok(())
}

/// `-i` writes the same text to the file.
#[test]
fn a_comment_write_from_xml_to_xml_reaches_the_file_10245() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.xml");
    std::fs::write(&file, LINE)?;
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", "-p", "xml", "-o", "xml", "... comments=\"\""])
        .arg(&file)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(&file)?,
        "<a>\n  <b>1</b>\n  <c></c>\n</a>\n"
    );
    Ok(())
}
