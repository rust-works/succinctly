//! #8681: go-yaml refuses a block collection on a `---` line it reads; only the leading marker,
//! which yq's header slurp sets aside, may carry one. Expected output is yq v4.53.3's.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

fn assert_refused(input: &str, message: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(".", input, &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "{input:?}: {err}");
    assert!(err.contains(message), "{input:?}: {err}");
    Ok(())
}

#[test]
fn a_block_mapping_on_a_later_marker_line_is_refused() -> Result<()> {
    let message = "mapping values are not allowed in this context";
    for node in [
        "a: 1",
        "a:",
        "a: |",
        "\"a\": 1",
        "'a': 1",
        "&x a: 1",
        "!t a: 1",
        "&x \"a\": 1",
        "[a]: 1",
        "{a: 1}: 2",
        "!t [a]: 1",
        "-a: 1",
        "?a: 1",
        "-1: b",
        "--- a: 1",
    ] {
        assert_refused(&format!("x\n--- {node}\n"), message)?;
    }
    assert_refused("x\n---\ta: 1\n", message)?;
    assert_refused("a: 1\n...\n--- b: 1\n", message)?;
    assert_refused("&a\n--- b: 1\n", message)
}

#[test]
fn a_block_sequence_or_explicit_key_on_a_later_marker_line_is_refused() -> Result<()> {
    for node in ["- a", "-", "- - a"] {
        assert_refused(
            &format!("x\n--- {node}\n"),
            "block sequence entries are not allowed in this context",
        )?;
    }
    for node in ["? a", "? [a]"] {
        assert_refused(
            &format!("x\n--- {node}\n"),
            "mapping keys are not allowed in this context",
        )?;
    }
    Ok(())
}

#[test]
fn a_directive_leaves_the_leading_marker_to_go_yaml() -> Result<()> {
    let message = "mapping values are not allowed in this context";
    assert_refused("%TAG ! t:\n--- a: 1\n", message)?;
    assert_refused("---\n%TAG ! t:\n--- a: 1\n", message)
}

#[test]
fn a_leading_marker_may_carry_a_collection() -> Result<()> {
    for (input, expected) in [
        ("--- a: 1\n", "---\na: 1\n"),
        ("---\n--- a: 1\n", "---\n---\na: 1\n"),
        ("# c\n--- a: 1\n", "# c\n---\na: 1\n"),
        ("%YAML 1.1\n--- a: 1\n", "%YAML 1.1\n---\na: 1\n"),
        ("--- - a\n", "---\n- a\n"),
    ] {
        let out = run_yq_stdin(".", input, &[])?;
        assert_eq!(out, (expected.to_string(), 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn a_decoded_string_is_refused_only_where_its_first_document_ends() -> Result<()> {
    let args: &[&str] = &["-n", "-o=json", "-I=0"];
    for text in [
        "x\\n...\\n--- a: 1",
        "x\\n...\\n# c\\n--- a: 1",
        "x\\n--- y\\n--- a: 1",
        "x\\n--- y\\n--- - a",
        "x\\n---\\n--- a: 1",
    ] {
        let out = run_yq_stdin(&format!("\"{text}\" | from_yaml"), "", args)?;
        assert_eq!(out, ("\"x\"\n".to_string(), 0), "{text}");
    }
    for text in ["x\\n--- a: 1", "x\\n--- - a"] {
        let (out, err, code) =
            run_yq_stdin_with_stderr(&format!("\"{text}\" | from_yaml"), "", args)?;
        assert_eq!((out.as_str(), code), ("", 1), "{text}: {err}");
        assert!(err.contains("not allowed in this context"), "{text}: {err}");
    }
    Ok(())
}

#[test]
fn other_nodes_on_a_later_marker_line_are_read() -> Result<()> {
    for node in ["a:b", "a :1", "-1", "[a, b]", "{a: 1}", "x - y", "&x [a]"] {
        let out = run_yq_stdin(".", &format!("x\n--- {node}\n"), &[])?;
        assert_eq!(out, (format!("x\n---\n{node}\n"), 0), "{node:?}");
    }
    Ok(())
}
