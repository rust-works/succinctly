//! #9108: a `|` or `>` at a block sequence's column is the content of a `-` still waiting for its
//! value. After a completed item it is no node, and was read as one more item. Every answer is yq
//! v4.53.3's.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn a_header_after_a_completed_item_is_refused_9108() -> Result<()> {
    for items in [
        "- &m s\n- *m\n",
        "- \"t\"\n",
        "- 't' # c\n",
        "- [1]\n",
        "- {}\n",
        "- |\n    x\n",
        "- ? k\n",
        "k:\n- &m s\n- *m\n",
        "- - &m s\n  - *m\n",
        "-\n  \"t\"\n",
    ] {
        for header in ["|\n  top\n", ">\n"] {
            // The nested row's inner sequence is at column 2.
            let header = if items.starts_with("- - ") {
                format!("  {}", header.replace("\n  ", "\n    "))
            } else {
                header.to_string()
            };
            let input = format!("{items}{header}");
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", &input, JSON)?;
            assert_ne!(code, 0, "{input:?}: {stdout:?}");
            assert_eq!(stdout, "", "{input:?}: {stderr:?}");
        }
    }
    Ok(())
}

#[test]
fn a_header_an_item_still_waits_for_is_its_value_9108() -> Result<()> {
    for (input, expected) in [
        ("- &x\n|\n  top\n", r#"["top\n"]"#),
        ("-\n|\n  top\n", r#"["top\n"]"#),
        ("-\n# c\n|\n  top\n", r#"["top\n"]"#),
        ("- a\n-\n>\n  top\n", r#"["a","top\n"]"#),
        ("- !!str\n|\n  top\n", r#"["top\n"]"#),
        ("- \"t\"\n-\n|\n  top\n", r#"["t","top\n"]"#),
        ("k:\n- &x\n|\n  top\n", r#"{"k":["top\n"]}"#),
        ("- &m s\n- *m\n- |\n  top\n", r#"["s","s","top\n"]"#),
    ] {
        let (stdout, code) = run_yq_stdin(".", input, JSON)?;
        assert_eq!((stdout.trim_end(), code), (expected, 0), "{input:?}");
    }
    Ok(())
}
