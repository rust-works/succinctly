//! #9115: in yq mode a `---` or `...` line at column 0 inside a quoted scalar or a flow collection
//! is refused, as yq v4.53.3 refuses it, where it was read as content and `-i` rewrote the file with
//! the folded value. The verdicts and outputs are yq's.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use succinctly::yaml::YamlIndex;
use tempfile::NamedTempFile;

use crate::run_yq_stdin_with_stderr;

/// Inputs yq refuses.
const REFUSED: &[&str] = &[
    "a: \"p\n---\nq\"\n",
    "a: 'p\n...\nq'\n",
    "- \"p\n--- q\"\n",
    "\"p\n---\tq\"\n",
    "\"p\n...\n\": 1\n",
    "a: \"p\n \n---\nq\"\n",
    "a: [1,\n---\n, 2]\n",
    "a: [p\n---\nq]\n",
    "a: {k: p\n...\nq}\n",
    "a: {k: \"p\n---\nq\"}\n",
    "[p\n--- q]\n",
    "a: [[1],\n...\n,\n  [2]]\n",
    "x: 1\n---\na: \"p\n---\nq\"\n",
    "a: \"p\r\n---\r\nq\"\r\n",
    "- \"p\r\n---\r\nq\"\r\n",
    "\"p\r\n---\r\nq\"\r\n",
];

/// Inputs with the marker's text where it marks nothing, with yq's `-o=json -I0` output.
#[rustfmt::skip]
const READ: &[(&str, &str)] = &[
    ("a: \"p\n---q\"\n", "{\"a\":\"p ---q\"}\n"),
    ("a: \"p\n  ---\n  q\"\n", "{\"a\":\"p --- q\"}\n"),
    ("a: \"p --- q\"\n", "{\"a\":\"p --- q\"}\n"),
    ("a: \"p\\n--- q\"\n", "{\"a\":\"p\\n--- q\"}\n"),
    ("a: \"p\n  q --- r\"\n", "{\"a\":\"p q --- r\"}\n"),
    ("a: 'p\n-...'\n", "{\"a\":\"p -...\"}\n"),
    ("a: [p\n---q]\n", "{\"a\":[\"p ---q\"]}\n"),
    ("a: [1, # c\n  2]\n", "{\"a\":[1,2]}\n"),
    ("a: [1,\n# --- c\n  2]\n", "{\"a\":[1,2]}\n"),
    ("a: \"x\n#---\n\"\n", "{\"a\":\"x #--- \"}\n"),
    ("a: |\n  p\n---\nq\n", "{\"a\":\"p\\n\"}\n\"q\"\n"),
    ("a: \"p\"\n---\nb: \"q\"\n", "{\"a\":\"p\"}\n{\"b\":\"q\"}\n"),
    ("--- \"a\n...x\nb\"\n", "\"a...x b\"\n"),
];

#[test]
fn a_marker_line_inside_a_scalar_or_flow_collection_is_refused_9115() -> Result<()> {
    for &input in REFUSED {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, &[])?;
        assert_eq!(code, 1, "{input:?} printed {out:?}");
        assert!(err.contains("document indicator"), "{input:?}: {err}");
    }
    Ok(())
}

#[test]
fn the_same_text_where_it_marks_nothing_is_read_9115() -> Result<()> {
    for &(input, expected) in READ {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, &["-o=json", "-I0"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?}: {err}");
    }
    Ok(())
}

#[test]
fn in_place_leaves_the_refused_file_as_it_was_9115() -> Result<()> {
    for input in ["a: \"p\n---\nq\"\n", "a: [1,\n...\n, 2]\n"] {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-i", ".b = 1"])
            .arg(file.path())
            .stdin(Stdio::null())
            .output()?;
        assert!(!output.status.success(), "{input:?}");
        assert_eq!(std::fs::read_to_string(file.path())?, input);
    }
    Ok(())
}

/// The library's default loader does not validate, and still reads these.
#[test]
fn only_the_yq_loader_refuses_9115() {
    let input = b"a: \"p\n---\nq\"\n";
    assert!(YamlIndex::build(input).is_ok());
    assert!(YamlIndex::build_yq(input).is_err());
}
