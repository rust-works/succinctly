//! A block scalar's base indent is measured from the column of the innermost enclosing dash,
//! explicit `?` / `:` marker, or mapping key (#8798, follow-up to #8786):
//! 1. Header on the line after an explicit marker (`- ?\n  |2-`, `- ? # c\n  |2-`, `- ? k\n  : -\n      |2-`).
//! 2. More than one space after `-` (`-  ? |2-`, `-   ? |2-`, `-  a: |2-`, `-   -  |2-`).
//! 3. A collection on the value side of an explicit entry (`- ? k\n  : - |2-`, `  : a: |2-`, `  : ? |2-`).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(doc: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(".", doc, args)?;
    assert_eq!(code, 0, "{args:?} over {doc:?}: {out}");
    Ok(out)
}

/// Captured from yq v4.53.3.
#[test]
fn a_block_scalar_header_on_the_line_after_an_explicit_marker_8798() -> Result<()> {
    for (doc, want) in [
        ("- ?\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ? # c\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ? # comment:\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ?\n  |2\n     x\n  : 1\n", "[{\" x\\n\":1}]\n"),
        ("- ?\n  >2-\n     x\n    y\n  : 1\n", "[{\" x\\ny\":1}]\n"),
        ("- ?\n  |-\n    x\n  : 1\n", "[{\"x\":1}]\n"),
        ("- ? !tag\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ? &a\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ?\n  # comment\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ?\n    &a |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("-   ?\n    |2-\n       x\n    : 1\n", "[{\" x\":1}]\n"),
        ("- - ?\n    |2-\n       x\n    : 1\n", "[[{\" x\":1}]]\n"),
        ("?\n|2-\n   x\n: 1\n", "{\" x\":1}\n"),
        ("a:\n  ?\n    |2-\n     x\n  : 1\n", "{\"a\":{\" x\":1}}\n"),
        ("- ? k\n  :\n    |2-\n     x\n", "[{\"k\":\" x\"}]\n"),
        ("- ? k\n  :\n  |2-\n     x\n", "[{\"k\":\" x\"}]\n"),
        ("- ? k\n  : &a\n    |2-\n     x\n", "[{\"k\":\" x\"}]\n"),
        (
            "- ? k\n  : -\n      |2-\n       x\n",
            "[{\"k\":[\" x\"]}]\n",
        ),
        (
            "- ? k\n  : a:\n      |2-\n       x\n",
            "[{\"k\":{\"a\":\" x\"}}]\n",
        ),
        (
            "- ? k\n  : ?\n      |2-\n       x\n    : 1\n",
            "[{\"k\":{\" x\":1}}]\n",
        ),
    ] {
        assert_eq!(run(doc, JSON)?, want, "{doc:?}");
    }
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
fn a_block_scalar_after_extra_spaces_past_a_dash_8798() -> Result<()> {
    for (doc, want) in [
        ("-  ? |2-\n     x\n   : 1\n", "[{\"x\":1}]\n"),
        ("-   ? |2-\n      x\n    : 1\n", "[{\"x\":1}]\n"),
        ("-   ? |2-\n       x\n    : 1\n", "[{\" x\":1}]\n"),
        ("-  ? >2-\n      x\n     y\n   : 1\n", "[{\" x\\ny\":1}]\n"),
        ("-  a: |2-\n     x\n", "[{\"a\":\"x\"}]\n"),
        ("-   a: |2-\n      x\n", "[{\"a\":\"x\"}]\n"),
        ("-  |2-\n   x\n", "[\" x\"]\n"),
        ("-   -  |2-\n      x\n", "[[\"x\"]]\n"),
        ("-  -  a: |2-\n        x\n", "[[{\"a\":\"x\"}]]\n"),
        ("-  &a k: |2-\n     x\n", "[{\"k\":\"x\"}]\n"),
        ("-  k: &a |2-\n     x\n", "[{\"k\":\"x\"}]\n"),
        ("-  &a |2-\n   x\n", "[\" x\"]\n"),
        ("-  \"- a\": |2-\n     x\n", "[{\"- a\":\"x\"}]\n"),
        ("-  \"a # b\": |2-\n     x\n", "[{\"a # b\":\"x\"}]\n"),
        ("\"- a\": |2-\n   x\n", "{\"- a\":\" x\"}\n"),
        ("\": a\": |2-\n   x\n", "{\": a\":\" x\"}\n"),
        ("\"? a\": |2-\n   x\n", "{\"? a\":\" x\"}\n"),
    ] {
        assert_eq!(run(doc, JSON)?, want, "{doc:?}");
    }
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
fn a_block_scalar_in_a_collection_on_the_value_side_of_an_explicit_entry_8798() -> Result<()> {
    for (doc, want) in [
        ("- ? k\n  : - |2-\n      x\n", "[{\"k\":[\"x\"]}]\n"),
        ("- ? k\n  : a: |2-\n      x\n", "[{\"k\":{\"a\":\"x\"}}]\n"),
        (
            "- ? k\n  : ? |2-\n      x\n    : 1\n",
            "[{\"k\":{\"x\":1}}]\n",
        ),
        (
            "- ? k\n  : - >2-\n       x\n      y\n",
            "[{\"k\":[\" x\\ny\"]}]\n",
        ),
        (
            "- ? k\n  : a: >2-\n       x\n      y\n",
            "[{\"k\":{\"a\":\" x\\ny\"}}]\n",
        ),
        (
            "- ? k\n  : ? >2-\n       x\n      y\n    : 1\n",
            "[{\"k\":{\" x\\ny\":1}}]\n",
        ),
        ("? k\n: - |2-\n    x\n", "{\"k\":[\"x\"]}\n"),
        ("? k\n:  -  |2-\n     x\n", "{\"k\":[\"x\"]}\n"),
        ("? k\n: a: |2-\n    x\n", "{\"k\":{\"a\":\"x\"}}\n"),
        ("? k\n:  a: |2-\n     x\n", "{\"k\":{\"a\":\"x\"}}\n"),
        ("? k\n: ? |2-\n    x\n  : 1\n", "{\"k\":{\"x\":1}}\n"),
        ("? k\n: -  a: |2-\n       x\n", "{\"k\":[{\"a\":\"x\"}]}\n"),
        ("? k\n: - - |2-\n      x\n", "{\"k\":[[\"x\"]]}\n"),
        (
            "? k\n: - ? |2-\n      x\n    : 1\n",
            "{\"k\":[{\"x\":1}]}\n",
        ),
        ("? k\n: |2-\n  x\n", "{\"k\":\"x\"}\n"),
        ("- ? k\n  : |2-\n    x\n", "[{\"k\":\"x\"}]\n"),
        (
            "-  ? k\n   :  -  a: |2-\n           x\n",
            "[{\"k\":[{\"a\":\"x\"}]}]\n",
        ),
        (
            "-  ? k\n   :  -  ? |2-\n           x\n         : 1\n",
            "[{\"k\":[{\"x\":1}]}]\n",
        ),
        (
            "-  ? k\n   :  -  -  |2-\n           x\n",
            "[{\"k\":[[\"x\"]]}]\n",
        ),
    ] {
        assert_eq!(run(doc, JSON)?, want, "{doc:?}");
    }
    Ok(())
}

#[test]
fn block_scalar_shapes_round_trip_at_every_indent_8798() -> Result<()> {
    for doc in [
        "- ?\n  |2-\n     x\n    y\n  : 1\n",
        "-  ? |2-\n     x\n   : 1\n",
        "-  a: |2-\n     x\n",
        "- ? k\n  : - |2-\n      x\n",
        "- ? k\n  : a: |2-\n      x\n",
        "- ? k\n  : ? |2-\n      x\n    : 1\n",
    ] {
        let want = run(doc, JSON)?;
        for step in 2..=9 {
            let written = run(doc, &[&format!("-I{step}")])?;
            assert_eq!(
                run(&written, JSON)?,
                want,
                "-I{step} over {doc:?} wrote {written:?}"
            );
        }
    }
    Ok(())
}
