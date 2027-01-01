//! #10194: the empty document of a run that read none (an empty input, `-n`) has no leading block,
//! so `-o=xml` writes nothing for it and `-o=kyaml` a bare `null`. succinctly printed the line
//! break it reads that document from, as `<!--` / `-->` and as a blank line. An input that does
//! hold a blank line still prints it. Every expected output was captured from yq v4.53.3.

use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

/// Runs `succinctly yq ARGS` over a file `name` holding `text` (`None`: no file argument), with an
/// empty stdin, and returns stdout, the exit code and the directory the run was in.
fn run(args: &[&str], file: Option<(&str, &str)>) -> Result<(String, Option<i32>, TempDir)> {
    let dir = TempDir::new()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    command.arg("yq").args(args).current_dir(dir.path());
    if let Some((name, text)) = file {
        if name != "-" {
            std::fs::write(dir.path().join(name), text)?;
        }
        command.arg(name);
    }
    let output = command.stdin(Stdio::null()).output()?;
    Ok((String::from_utf8(output.stdout)?, output.status.code(), dir))
}

fn expect(args: &[&str], file: Option<(&str, &str)>, want: &str) -> Result<()> {
    let (out, code, _) = run(args, file)?;
    assert_eq!(
        (out.as_str(), code),
        (want, Some(0)),
        "{args:?} over {file:?}"
    );
    Ok(())
}

#[test]
fn an_empty_document_has_no_leading_block_10194() -> Result<()> {
    let inputs = [
        // Standard input, which is empty.
        Some(("-", "")),
        Some(("e.yml", "")),
        Some(("e.json", "")),
        Some(("e.json", " \n")),
        // After a byte-order mark yq reads no document from blank lines and comments.
        Some(("e.yml", "\u{feff}")),
        Some(("e.yml", "\u{feff}\n")),
        Some(("e.yml", "\u{feff}# c\n")),
    ];
    for file in inputs {
        for filter in [".", ".|.", "select(true)", ".,."] {
            for ea in [&[][..], &["ea"]] {
                let args = |format| [ea, &[format, filter]].concat();
                expect(&args("-o=xml"), file, "")?;
                expect(&args("-o=kyaml"), file, "null\n")?;
            }
        }
        expect(&["-o=xml", ".a = 1"], file, "<a>1</a>\n")?;
        expect(&["-o=kyaml", ".a = 1"], file, "{\n  a: 1,\n}\n")?;
    }
    expect(&["-n", "-o=xml", "."], None, "")?;
    expect(&["-n", "-o=xml", ".|."], None, "")?;
    expect(&["-n", "-o=kyaml", "."], None, "null\n")?;
    expect(&["-n", "-o=kyaml", ".|."], None, "null\n")?;
    expect(&["-0", "-n", "-o=xml", "."], None, "\0")?;
    Ok(())
}

/// A front matter with no text is the empty document too, for a write as for a read.
#[test]
fn an_empty_front_matter_has_no_leading_block_10194() -> Result<()> {
    for text in ["", "\n"] {
        let file = Some(("e.yml", text));
        expect(&["-f=extract", "-o=xml", "."], file, "")?;
        expect(&["-f=extract", "-o=kyaml", "."], file, "null\n")?;
        expect(&["-f=extract", "-o=xml", ".a = 1"], file, "<a>1</a>\n")?;
        let want = "{\n  a: 1,\n}\n";
        expect(&["-f=extract", "-o=kyaml", ".a = 1"], file, want)?;
    }
    Ok(())
}

#[test]
fn files_written_for_an_empty_document_10194() -> Result<()> {
    for (format, want) in [("-o=xml", ""), ("-o=kyaml", "null\n")] {
        // A whitespace-only JSON file, so that `-i` has something to replace.
        let (out, code, dir) = run(&["-i", format, "."], Some(("e.json", "\n")))?;
        assert_eq!((out.as_str(), code), ("", Some(0)), "{format}");
        let after = std::fs::read_to_string(dir.path().join("e.json"))?;
        assert_eq!(after, want, "{format}");

        let args = ["--split-exp=\"out\"", format, "."];
        let (_, code, dir) = run(&args, Some(("e.yml", "")))?;
        assert_eq!(code, Some(0), "{format}");
        let after = std::fs::read_to_string(dir.path().join("out.yml"))?;
        assert_eq!(after, want, "{format}");
    }
    Ok(())
}

#[test]
fn a_blank_or_commented_input_keeps_its_leading_block_10194() -> Result<()> {
    let rows = [
        ("\n", "<!--\n-->\n", "\nnull\n"),
        ("# c\n", "<!-- c -->\n", "# c\nnull\n"),
        ("# c\n\n", "<!-- c\n-->\n", "# c\n\nnull\n"),
        ("---\n", "<!--$yqDocSeparator$\n-->\n", "---\nnull\n"),
    ];
    for (text, xml, kyaml) in rows {
        for filter in [".", ".|."] {
            for ea in [&[][..], &["ea"]] {
                let args = |format| [ea, &[format, filter]].concat();
                expect(&args("-o=xml"), Some(("b.yml", text)), xml)?;
                expect(&args("-o=kyaml"), Some(("b.yml", text)), kyaml)?;
            }
        }
    }
    Ok(())
}
