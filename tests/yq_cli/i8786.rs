//! A block scalar after an explicit `?` or `:` marker in a sequence-item mapping is measured from
//! the marker's column, not from the dash's (#8786): `- ? |2-` over `     x` is the key ` x`, as yq
//! v4.53.3 reads it, where it was read as `   x` and took the `: 1` line into the key.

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
fn an_explicit_key_block_in_a_sequence_item_is_read_from_the_marker_8786() -> Result<()> {
    for (doc, want) in [
        ("- ? |2-\n     x\n    y\n  : 1\n", "[{\" x\\ny\":1}]\n"),
        ("- ? |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ? >2-\n     x\n    y\n  : 1\n", "[{\" x\\ny\":1}]\n"),
        ("- ? |1\n    x\n  : 1\n", "[{\" x\\n\":1}]\n"),
        ("- - ? |2-\n       x\n    : 1\n", "[[{\" x\":1}]]\n"),
        (
            "k:\n  - ? |2-\n       x\n    : 1\n",
            "{\"k\":[{\" x\":1}]}\n",
        ),
        // The value side, and the root, which were already right.
        ("- ? a\n  : |2-\n     x\n", "[{\"a\":\" x\"}]\n"),
        ("? |2-\n   x\n: 1\n", "{\" x\":1}\n"),
    ] {
        assert_eq!(run(doc, JSON)?, want, "{doc:?}");
    }
    Ok(())
}

#[test]
fn an_explicit_key_block_in_a_sequence_item_is_written_back_8786() -> Result<()> {
    let doc = "- ? |2-\n     x\n    y\n  : 1\n";
    assert_eq!(run(doc, &[])?, doc);
    for step in 2..=9 {
        let written = run(doc, &[&format!("-I{step}")])?;
        assert_eq!(
            run(&written, JSON)?,
            run(doc, JSON)?,
            "-I{step} wrote {written:?}"
        );
    }
    Ok(())
}
