//! #6355: `succinctly yq` refuses a block sequence opening on its parent mapping key's line
//! (`a: - x`, `key: - a`, `- a: - x`, `a: -`, etc.) with `block sequence entries are not allowed
//! in this context`, matching `yq` v4.53.3 / go-yaml v3, while the library loader
//! (`YamlIndex::build`) preserves #325's lenient reading.
//!
//! Accepted shapes in both `yq` and `succinctly yq` include nested sequences (`- - x`), explicit
//! mapping values (`? k\n: - x`), explicit sequence keys (`? - x`, `- ? - x`, `? - - x\n: v`),
//! plain scalars starting with `-` (`a: -x`, `a: -1`), and next-line block sequences (`a:\n  - x`).
//!
//! Every verdict and output was captured live from pinned `yq` v4.53.3 (except `yq-locate`, a
//! succinctly-only subcommand that inherits the `yq_mode` refusal via `build_yq_lossy_escapes`).
//! Note two deliberate diagnostic/stream differences already documented in
//! `docs/compliance/yq/limitations.md`: `{a: - x}` is refused with `block sequence entries are
//! not allowed in this context` here (#6413) where go-yaml reports `did not find expected node
//! content`, and on a multi-document stream whose later document fails (`a: 1\n---\nb: - x\n`)
//! `succinctly yq` parses upfront and prints nothing on stdout before failing.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::{NamedTempFile, TempDir};

use crate::run_yq_stdin_with_stderr;

const BLOCK_SEQ_ERR: &str = "block sequence entries are not allowed in this context";
const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn inline_block_sequence_on_key_line_is_refused_6355() -> Result<()> {
    for input in [
        "a: - x\n",
        "a: - x\n  - y\n",
        "key: - a\n     - b\n",
        "- a: - x\n",
        "- a: - x\n     - y\n",
        "- a: - x\n  b: 2\n",
        "a: &x - y\n",
        "a: !!seq - y\n",
        "- a: &x - y\n",
        "a: - - x\n",
        "a: - k: v\n",
        "- a: - - x\n",
        "- a: - k: v\n",
        "{a: - x}\n",
        "&k a: - x\n",
        "- &k a: - x\n",
        "a: &k b\n*k: - x\n",
        "- &k a\n- *k: - y\n",
        "? a: - x\n: v\n",
        "? k\n: a: - x\n",
        "? - a: - x\n: v\n",
        "? k\n: - a: - x\n",
        "a: -\n",
        "a: -",
        "a: - \n",
        "a: - # comment\n",
        "a: -\t\n",
        "a: -\tx\n",
        "a: - \tx\n",
        "a:\t- x\n",
        "a: \t- x\n",
        "- a:\t- x\n",
        "a: -\r\n",
        "a: -\u{2028}x\n",
        "a: -\u{0085}x\n",
        "a: -\n  x\n",
        "a: -\n  - y\n",
        "a: -\nb: 1\n",
        "a: - x\nb: 1\n",
        "- a: -\n",
        "a:\n  b: - x\n",
        "\"a\": - x\n",
        "'a': - x\n",
        "[a]: - x\n",
        "{a: 1}: - x\n",
        "--- a: - x\n",
        "---\na: - x\n",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, JSON)?;
        assert_ne!(code, 0, "{input:?} must fail");
        assert_eq!(out, "", "{input:?} must print nothing");
        assert!(err.contains(BLOCK_SEQ_ERR), "{input:?}: {err}");
    }
    // In a later document, the earlier one is printed first (#8907).
    let (out, err, code) = run_yq_stdin_with_stderr(".", "a: 1\n---\nb: - x\n", JSON)?;
    assert_ne!(code, 0, "{err}");
    assert_eq!(out, "{\"a\":1}\n", "{err}");
    Ok(())
}

#[test]
fn valid_dash_shapes_remain_accepted_6355() -> Result<()> {
    for (input, expected) in [
        ("- - x\n", "[[\"x\"]]"),
        ("- - - x\n", "[[[\"x\"]]]"),
        ("? k\n: - x\n", "{\"k\":[\"x\"]}"),
        ("? k\n: - x\n  - y\n", "{\"k\":[\"x\",\"y\"]}"),
        ("? k\n: -\n", "{\"k\":[null]}"),
        ("? - x\n", "{\"\":null}"),
        ("? - x\n: v\n", "{\"\":\"v\"}"),
        ("- ? - x\n", "[{\"\":null}]"),
        ("- ? - x\n  : v\n", "[{\"\":\"v\"}]"),
        ("? - - x\n: v\n", "{\"\":\"v\"}"),
        ("? k\n: a: 1\n", "{\"k\":{\"a\":1}}"),
        ("a: -x\n", "{\"a\":\"-x\"}"),
        ("a: -1\n", "{\"a\":-1}"),
        ("a: --\n", "{\"a\":\"--\"}"),
        ("a: \"-\"\n", "{\"a\":\"-\"}"),
        ("a: '- x'\n", "{\"a\":\"- x\"}"),
        ("- a: -x\n", "[{\"a\":\"-x\"}]"),
        ("a:\n  - x\n", "{\"a\":[\"x\"]}"),
        ("a:\n- x\n", "{\"a\":[\"x\"]}"),
        ("a:\u{2028}- x\n", "{\"a\":[\"x\"]}"),
        ("a:\u{0085}- x\n", "{\"a\":[\"x\"]}"),
        ("- a:\n  - x\n", "[{\"a\":[\"x\"]}]"),
        ("- a:\n    - x\n", "[{\"a\":[\"x\"]}]"),
        ("a: &x\n  - y\n", "{\"a\":[\"y\"]}"),
        ("a: !!seq\n  - y\n", "{\"a\":[\"y\"]}"),
        ("a: |\n  - x\n", "{\"a\":\"- x\\n\"}"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, JSON)?;
        assert_eq!((code, out.trim_end()), (0, expected), "{input:?}: {err}");
    }
    Ok(())
}

#[test]
fn from_yaml_and_load_routes_refuse_inline_block_sequence_6355() -> Result<()> {
    for yaml_str in ["\"a: - x\\n\"\n", "\"- a: - x\\n\"\n", "\"a: -\\n\"\n"] {
        let (out, err, code) = run_yq_stdin_with_stderr("from_yaml", yaml_str, JSON)?;
        assert_ne!(code, 0, "from_yaml {yaml_str:?}");
        assert_eq!(out, "", "from_yaml {yaml_str:?}");
        assert!(err.contains(BLOCK_SEQ_ERR), "from_yaml {yaml_str:?}: {err}");
    }

    for (yaml_str, expected) in [
        ("\"- - x\\n\"\n", "[[\"x\"]]"),
        ("\"? k\\n: - x\\n\"\n", "{\"k\":[\"x\"]}"),
        ("\"a: -x\\n\"\n", "{\"a\":\"-x\"}"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr("from_yaml", yaml_str, JSON)?;
        assert_eq!(
            (code, out.trim_end()),
            (0, expected),
            "from_yaml {yaml_str:?}: {err}"
        );
    }

    let dir = TempDir::new()?;
    for (idx, content) in ["a: - x\n", "- a: - x\n"].into_iter().enumerate() {
        let path = dir.path().join(format!("bad_{idx}.yaml"));
        std::fs::write(&path, content)?;
        let filter = format!("load({:?})", path.to_str().unwrap());
        let (out, err, code) = run_yq_stdin_with_stderr(&filter, "", &["-n", "-o=json", "-I=0"])?;
        assert_ne!(code, 0, "load({content:?})");
        assert_eq!(out, "", "load({content:?})");
        assert!(err.contains(BLOCK_SEQ_ERR), "load({content:?}): {err}");
    }

    for (idx, (content, expected)) in [
        ("- - x\n", "[[\"x\"]]"),
        ("? k\n: - x\n", "{\"k\":[\"x\"]}"),
        ("a: -x\n", "{\"a\":\"-x\"}"),
    ]
    .into_iter()
    .enumerate()
    {
        let path = dir.path().join(format!("ok_{idx}.yaml"));
        std::fs::write(&path, content)?;
        let filter = format!("load({:?})", path.to_str().unwrap());
        let (out, err, code) = run_yq_stdin_with_stderr(&filter, "", &["-n", "-o=json", "-I=0"])?;
        assert_eq!(
            (code, out.trim_end()),
            (0, expected),
            "load({content:?}): {err}"
        );
    }
    Ok(())
}

#[test]
fn yq_locate_inherits_inline_block_sequence_refusal_6355() -> Result<()> {
    for content in ["a: - x\n", "- a: - x\n"] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{content}")?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq-locate", "--offset", "0"])
            .arg(file.path())
            .stdin(Stdio::null())
            .output()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_ne!(
            output.status.code(),
            Some(0),
            "yq-locate({content:?}): stderr={stderr:?}"
        );
        assert!(
            stderr.contains(BLOCK_SEQ_ERR),
            "yq-locate({content:?}): stderr={stderr:?}"
        );
    }
    Ok(())
}
