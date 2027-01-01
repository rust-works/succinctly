//! #10165: `-p props` holds a comment block with `# ` on its first line only, so `-o props` writes each
//! later line once and not as `# # d`. The YAML text the run reads has `# ` on every line. Every
//! expectation was captured from yq v4.53.3.

use std::io::Write;

use anyhow::Result;

use crate::{run_yq_files, run_yq_stdin};

const TWO_LINES: &str = "x=1\n# c\n# d\ny=2\n";

/// (filter, input, yq's stdout under `-p props -o props`).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (".", TWO_LINES, "x = 1\n\n# c\n# d\ny = 2\n"),
    (".x = 5", TWO_LINES, "x = 5\n\n# c\n# d\ny = 2\n"),
    (".x = 5", "x=1\n# c\n# d\n# e\ny=2\n", "x = 5\n\n# c\n# d\n# e\ny = 2\n"),
    (".x = 5", "x=1\n! c\n! d\ny=2\n", "x = 5\n\n# c\n# d\ny = 2\n"),
    (".x = 5", "x=1\n# #c\n# #d\ny=2\n", "x = 5\n\n# #c\n# #d\ny = 2\n"),
    (".x = 5", "x=1\n##c\n##d\ny=2\n", "x = 5\n\n# #c\n# #d\ny = 2\n"),
    (".x = 5", "x=1\n# c\n# # d\ny=2\n", "x = 5\n\n# c\n# # d\ny = 2\n"),
    (".x = 5", "x=1\n#\n# d\ny=2\n", "x = 5\n\n# \n# d\ny = 2\n"),
    (
        ".x = 5",
        "a.b=1\n# c\n# d\na.c=2\nl.0=3\n# e\n# f\nl.1=4\n",
        "a.b = 1\n\n# c\n# d\na.c = 2\nl.0 = 3\n\n# e\n# f\nl.1 = 4\nx = 5\n",
    ),
    (".x = 5", "# c\n# d\na.b=1\n", "# c\n# d\na.b = 1\nx = 5\n"),
    (
        ".x = 5",
        "x=1\n# c\n#\n# d\na.y=2\n",
        "x = 5\n\n# c\n# \n# d\na.y = 2\n",
    ),
    (
        ".x = 5",
        "x=1\n# c\n# d\n#\n#\ny=2\n",
        "x = 5\n\n# c\n# d\n# \n# \ny = 2\n",
    ),
    (r#"pick(["y"])"#, TWO_LINES, "# c\n# d\ny = 2\n"),
    (
        "to_entries",
        TWO_LINES,
        "0.key = x\n0.value = 1\n\n# c\n# d\n1.key = y\n1.value = 2\n",
    ),
    ("@props", TWO_LINES, "x = 1\n\n# c\n# d\ny = 2\n\n"),
];

#[test]
fn props_input_writes_each_comment_line_once_10165() -> Result<()> {
    for &(filter, input, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, input, &["-p", "props", "-o", "props"])?;
        assert_eq!(
            (out.as_str(), code),
            (expected, 0),
            "{filter:?} on {input:?}"
        );
    }
    Ok(())
}

/// Not yq's output, which is `x = 5\n\n# c\n# \n# d\n# e\ny = 2\n`: the reader gives `# c` to `x`.
#[test]
fn a_block_split_by_an_empty_line_writes_the_rest_once_10165() -> Result<()> {
    let input = "x=1\n# c\n#\n# d\n# e\ny=2\n";
    let (out, code) = run_yq_stdin(".x = 5", input, &["-p", "props", "-o", "props"])?;
    assert_eq!((out.as_str(), code), ("x = 5\n\n# d\n# e\ny = 2\n", 0));
    Ok(())
}

#[test]
fn props_inplace_writes_each_comment_line_once_10165() -> Result<()> {
    for (input, expected) in [
        (TWO_LINES, "x = 5\n\n# c\n# d\ny = 2\n"),
        ("x=1\n# c\n# # d\ny=2\n", "x = 5\n\n# c\n# # d\ny = 2\n"),
    ] {
        let mut file = tempfile::Builder::new().suffix(".props").tempfile()?;
        file.write_all(input.as_bytes())?;
        let (_, stderr, code) = run_yq_files(".x = 5", &[file.path()], &["-i"])?;
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(std::fs::read_to_string(file.path())?, expected, "{input:?}");
    }
    Ok(())
}

#[test]
fn a_loaded_yaml_comment_keeps_the_inner_hash_10165() -> Result<()> {
    let mut loaded = tempfile::Builder::new().suffix(".yml").tempfile()?;
    loaded.write_all(b"q: 1\n# p\n# q\nr: 2\n")?;
    let filter = format!(".n = load({:?})", loaded.path());
    let (out, code) = run_yq_stdin(&filter, "x=1\n", &["-p", "props", "-o", "props"])?;
    assert_eq!(
        (out.as_str(), code),
        ("x = 1\nn.q = 1\n\n# p\n# # q\nn.r = 2\n", 0)
    );
    Ok(())
}

#[test]
fn yaml_input_keeps_the_inner_hash_10165() -> Result<()> {
    let input = "x: 1\n# c\n# d\ny: 2\n";
    let (out, code) = run_yq_stdin(".x = 5", input, &["-o", "props"])?;
    assert_eq!((out.as_str(), code), ("x = 5\n\n# c\n# # d\ny = 2\n", 0));
    Ok(())
}
