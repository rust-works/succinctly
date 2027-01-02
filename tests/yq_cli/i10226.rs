//! #10226: `yq -i` evaluated a JSON file as an owned value, with no cursor: every document of a
//! stream had `di` 0, `tag` read the wrong type and metadata writes were dropped, at exit 0.
//! It goes through the evaluator stdout uses now. Expected contents are yq v4.53.3's.

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_files;

const STREAM: &str = "{\"a\":1}\n{\"a\":2}\n";
const OBJECT: &str = r#"{"a":1,"b":"x"}"#;

/// The exit code of `yq -i ARGS FILTER` over a `.json` file holding `input`, and what it holds after.
fn in_place(args: &[&str], filter: &str, input: &str) -> Result<(i32, String)> {
    let dir = TempDir::new()?;
    let path = dir.path().join("f.json");
    std::fs::write(&path, input)?;
    let args = [&["-i"], args].concat();
    let (stdout, _, code) = run_yq_files(filter, &[&path], &args)?;
    assert_eq!(stdout, "", "{filter} {args:?}");
    Ok((code, std::fs::read_to_string(&path)?))
}

#[test]
fn a_json_file_is_edited_as_stdout_prints_it_10226() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&[&str], &str, &str, &str)] = &[
        (&[], "del(select(di == 0))", STREAM, "{\n  \"a\": 2\n}\n"),
        (&["-P"], "del(select(di == 0))", STREAM, "{\n  \"a\": 2\n}\n"),
        (&["-o=yaml"], "del(select(di == 0))", STREAM, "a: 2\n"),
        (&["-I0"], "select(di == 1)", STREAM, "{\"a\":2}\n"),
        (&["-I0"], ".d = di", STREAM, "{\"a\":1,\"d\":0}\n{\"a\":2,\"d\":1}\n"),
        (&["-o=yaml"], ".d = di", STREAM, "a: 1\nd: 0\n---\na: 2\nd: 1\n"),
        (&["-I0"], "with_entries(select(.value | tag == \"!!int\"))", OBJECT, "{\"a\":1}\n"),
        (&["-I0"], "[.[] | type]", OBJECT, "[\"!!int\",\"!!str\"]\n"),
        (&["-I0"], ".a tag = \"!!str\"", OBJECT, "{\"a\":\"1\",\"b\":\"x\"}\n"),
        (&["-o=yaml"], ".a tag = \"!!str\"", OBJECT, "a: \"1\"\nb: x\n"),
        (&["-o=yaml"], ".a line_comment = \"hi\"", OBJECT, "a: 1 # hi\nb: x\n"),
        (&["-o=yaml"], ". head_comment = \"h\"", OBJECT, "# h\na: 1\nb: x\n"),
        (&["-o=yaml"], ".a anchor = \"x\"", OBJECT, "a: &x 1\nb: x\n"),
        (&["-o=yaml"], ".b style = \"double\"", OBJECT, "a: 1\nb: \"x\"\n"),
        // These were right before.
        (&["-I0"], ".b = 3", "{\"a\":1,\"a\":2}", "{\"a\":1,\"a\":2,\"b\":3}\n"),
        (&["-I0"], ".b = 3", "{\"a\":1.50,\"c\":1e2,\"e\":007}", "{\"a\":1.5,\"c\":100,\"e\":7,\"b\":3}\n"),
        (&["-o=yaml"], ".", "{\"a\":1,\"b\":\"2\",\"c\":[{\"d\":null}]}", "a: 1\nb: \"2\"\nc:\n  - d: null\n"),
        (&[], "select(.a == 3)", STREAM, ""),
    ];
    for &(args, filter, input, want) in rows {
        let (code, after) = in_place(args, filter, input)?;
        assert_eq!((code, after.as_str()), (0, want), "{filter} {args:?}");
    }
    Ok(())
}

/// A file yq's JSON decoder refuses is left as it was, also where only a later value is refused and
/// stdout prints the ones before it. `+1` and `.5` were accepted here before.
#[test]
fn a_refused_json_file_is_left_alone_10226() -> Result<()> {
    for input in [
        "[1,]",
        "{\"a\":1}\n[1,]",
        "{\"a\":1}\n{\"a\":",
        "{\"a\":+1}",
        "{\"a\":.5}",
        "{\"a\":1}\n{\"a\":+1}",
        "\u{feff}{\"a\":1}",
    ] {
        for filter in [".", ".b = 2"] {
            for args in [&[][..], &["-o=yaml"]] {
                let (code, after) = in_place(args, filter, input)?;
                assert_eq!((code, after.as_str()), (1, input), "{filter} {args:?}");
            }
        }
    }
    Ok(())
}

/// A right side naming its own target is dropped on this route too (#9421).
#[test]
fn own_target_branch_is_dropped_under_inplace_json_10226() -> Result<()> {
    let (code, after) = in_place(&["-I0"], ".a = (7, .a)", "{\"a\":1}\n")?;
    assert_eq!((code, after.as_str()), (0, "{\"a\":7}\n"));
    Ok(())
}
