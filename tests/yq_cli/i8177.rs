//! #8177: `ea -i` writes its results to the first file, which may be empty. succinctly ran its
//! complex-key check over the empty text and stopped with `YAML parse error: empty input`. Every
//! expected file was captured from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

/// (filter, what the empty first file holds after the run); the second file is `b: 1`.
const ROWS: &[(&str, &str)] = &[
    (".", "b: 1\n"),
    (".x = 1", "b: 1\nx: 1\n"),
    ("del(.)", ""),
    ("select(.b)", "b: 1\n"),
    ("[.]", "- b: 1\n"),
    ("fi", "1\n"),
];

#[test]
fn eval_all_in_place_writes_into_an_empty_first_file_8177() -> Result<()> {
    // A byte-order mark is no content.
    for first in ["", "\u{feff}"] {
        for (filter, after) in ROWS {
            let dir = TempDir::new()?;
            std::fs::write(dir.path().join("e.yaml"), first)?;
            std::fs::write(dir.path().join("r.yaml"), "b: 1\n")?;
            let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
                .args(["yq", "ea", "-i", filter, "e.yaml", "r.yaml"])
                .current_dir(dir.path())
                .output()?;
            assert_eq!(
                (
                    output.status.code(),
                    String::from_utf8(output.stderr)?.as_str()
                ),
                (Some(0), ""),
                "{first:?} {filter}"
            );
            let written = std::fs::read_to_string(dir.path().join("e.yaml"))?;
            assert_eq!(
                written.trim_start_matches('\u{feff}'),
                *after,
                "{first:?} {filter}"
            );
            assert_eq!(
                std::fs::read_to_string(dir.path().join("r.yaml"))?,
                "b: 1\n"
            );
        }
    }
    Ok(())
}

/// `del(.)` keeps the first document of the later files, as over a non-empty first file.
#[test]
fn eval_all_in_place_del_root_keeps_a_document_in_an_empty_first_file_8177() -> Result<()> {
    let dir = TempDir::new()?;
    for (name, text) in [("e.yaml", ""), ("x.yaml", "a: 1\n"), ("y.yaml", "b: 2\n")] {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "ea", "-i", "del(.)", "e.yaml", "x.yaml", "y.yaml"])
        .current_dir(dir.path())
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("e.yaml"))?,
        "a: 1\n"
    );
    Ok(())
}
