//! #9259: `--eval-all` with an `-o` encoder ran the encoder as a stage of the filter. The
//! per-document route was then never taken (`.` read as `. | encode`), which dropped every comment
//! from `-o=kyaml`, `props`, `xml`, `toml` and `lua`, and a document's root passed through the
//! encoder lost its document and file, which dropped the `---` of `-o=kyaml`. yq's encoder is its
//! printer, not an operator. Every expected output was captured from yq v4.53.3.

use std::process::{Command, Stdio};

use anyhow::Result;

/// `succinctly yq --eval-all args...` over `files`, written to a directory under their names.
fn eval_all(args: &[&str], files: &[(&str, &str)]) -> Result<String> {
    let dir = tempfile::tempdir()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    command
        .args(["yq", "--eval-all"])
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::null());
    for (name, contents) in files {
        std::fs::write(dir.path().join(name), contents)?;
        command.arg(name);
    }
    let output = command.output()?;
    assert!(
        output.status.success(),
        "{args:?} {files:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

const ONE: (&str, &str) = ("p", "a: 1 # one\n");
const TWO: (&str, &str) = ("h", "# h\na: 2\n");
const Q: (&str, &str) = ("q", "a: 1\n");
const R: (&str, &str) = ("r", "a: 2\n");
const KYAML_Q_R: &str = "{\n  a: 1,\n}\n---\n{\n  a: 2,\n}\n";

#[test]
fn kyaml_separates_documents_and_keeps_comments_9259() -> Result<()> {
    for (filter, files, expected) in [
        (".", &[Q, R][..], KYAML_Q_R),
        (
            ".",
            &[ONE, TWO],
            "{\n  a: 1, # one\n}\n---\n{\n  # h\n  a: 2,\n}\n",
        ),
        (
            ".",
            &[("m", "---\na: 2\n"), Q],
            "---\n{\n  a: 2,\n}\n---\n{\n  a: 1,\n}\n",
        ),
        (
            ".",
            &[("multi", "# t\na: 1\n---\n# u\na: 2 # v\n")],
            "# t\n{\n  a: 1,\n}\n---\n{\n  # u\n  a: 2, # v\n}\n",
        ),
        // Filters the whole list is evaluated over: each result keeps its document.
        ("select(fi == 0), select(fi == 1)", &[Q, R], KYAML_Q_R),
        ("select(true)", &[Q, R], KYAML_Q_R),
        (
            "select(true)",
            &[("j.json", "{\"a\": 1}\n"), ("k.json", "{\"a\": 2}\n")],
            KYAML_Q_R,
        ),
        // A value the filter builds has no document of its own, and yq writes no `---`.
        (
            "[.]",
            &[Q, R],
            "[\n  {\n    a: 1,\n  },\n  {\n    a: 2,\n  },\n]\n",
        ),
        (
            "to_json(0)",
            &[Q, R],
            "\"{\\\"a\\\":1}\"\n\"{\\\"a\\\":2}\"\n",
        ),
    ] {
        assert_eq!(
            eval_all(&["-o=kyaml", filter], files)?,
            expected,
            "{filter} {files:?}"
        );
    }
    assert_eq!(
        eval_all(&["-o=kyaml", "-N", "."], &[ONE, TWO])?,
        "{\n  a: 1, # one\n}\n{\n  # h\n  a: 2,\n}\n"
    );
    Ok(())
}

#[test]
fn other_encoders_keep_comments_9259() -> Result<()> {
    for (format, expected) in [
        ("props", "# one\na = 1\n# h\na = 2\n"),
        ("xml", "<a>1<!-- one --></a>\n<!-- h -->\n<a>2</a>\n"),
        ("toml", "a = 1  # one\na = 2\n"),
        (
            "lua",
            "return {\n\t[\"a\"] = 1; -- one\n};\nreturn {\n\t[\"a\"] = 2;\n};\n",
        ),
    ] {
        let flag = format!("-o={format}");
        assert_eq!(eval_all(&[&flag, "."], &[ONE, TWO])?, expected, "{format}");
    }
    Ok(())
}
