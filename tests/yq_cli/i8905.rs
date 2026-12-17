//! #8905: yq's scanner reads `,`, `]` and `}` as flow indicators wherever a node may start, so a
//! block plain scalar cannot open with one. `succinctly yq` read them as text, so `-i` could write a
//! file yq refuses, past #8520's read-back check. Every expected output was captured from yq v4.53.3.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin};

#[test]
fn test_8905_a_scalar_opening_on_a_flow_indicator_is_refused() -> Result<()> {
    for doc in [",x\n", "]x\n", "}x\n", "a: ,x\n", "- ]x\n", "a:\n  }x: 1\n"] {
        let (out, code) = run_yq_stdin(".", doc, &[])?;
        assert_eq!(code, 1, "{doc:?}");
        assert_eq!(out, "", "{doc:?}");
    }
    Ok(())
}

#[test]
fn test_8905_from_yaml_and_env_read_the_first_document_before_the_refusal() -> Result<()> {
    // yq decodes the first document alone, and `,`, `]` and `}` scan as tokens.
    for (text, want) in [
        (r"a\n---\n,x", "\"a\"\n"),
        (r"a\n--- ,x", "\"a\"\n"),
        (r"a\n...\n---\n]x", "\"a\"\n"),
        (r"a\r\n---\r\n}x", "\"a\"\n"),
        (r"---\na\n---\nb: ,x", "\"a\"\n"),
        (r"a\n---\nb: {c: 1,\n d: 2}\nc: ,x", "\"a\"\n"),
    ] {
        let filter = format!("\"{text}\" | from_yaml");
        let (out, code) = run_yq_stdin(&filter, "null\n", &["-o=json", "-I0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-n", "-o=json", "-I0", "env(V)"])
        .env("V", "1\n---\n,x")
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"1\n");
    // In the first document it is the answer.
    for text in [
        r",x",
        r"a: ,x",
        r"# c\n---\n,x",
        r"---\n---\n,x",
        r"%YAML 1.2\n---\n,x",
    ] {
        let filter = format!("\"{text}\" | from_yaml");
        let (out, code) = run_yq_stdin(&filter, "null\n", &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

#[test]
fn test_8905_inplace_quotes_a_string_opening_on_a_flow_indicator() -> Result<()> {
    let dir = TempDir::new()?;
    for (i, want) in ["',x'\n", "']x'\n", "'}x'\n"].into_iter().enumerate() {
        let text = &want[1..3];
        let path = dir.path().join(format!("{i}.yaml"));
        std::fs::write(&path, "a: 1\n")?;
        let filter = format!("\"{text}\"");
        let (_, err, code) = run_yq_files(&filter, &[&path], &["-i"])?;
        assert_eq!(code, 0, "{filter}: {err}");
        assert_eq!(std::fs::read_to_string(&path)?, want, "{filter}");

        // On stdout it stays unwrapped, as yq writes it.
        let (out, code) = run_yq_stdin(&filter, "a: 1\n", &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, format!("{text}\n"), "{filter}");
    }
    Ok(())
}

#[test]
fn test_8905_a_written_string_opening_on_a_flow_indicator_reads_back() -> Result<()> {
    let filter = r#".a = ",x" | ."]k" = ["}i", ","]"#;
    let want = "a: ',x'\n']k':\n  - '}i'\n  - ','\n";
    let (out, code) = run_yq_stdin(filter, "a: 1\n", &[])?;
    assert_eq!(code, 0);
    assert_eq!(out, want);
    let (json, code) = run_yq_stdin(".", &out, &["-o=json", "-I0"])?;
    assert_eq!(code, 0);
    assert_eq!(json, "{\"a\":\",x\",\"]k\":[\"}i\",\",\"]}\n");
    Ok(())
}
