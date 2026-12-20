//! #9308: `yq -i --front-matter=process` over several files appends the first file's body after the
//! results when the run did not print it. A later file's body with no final line break was joined
//! onto it. yq writes only the first file's body, so the later ones here are succinctly's own.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

/// Writes `files`, runs `yq -i --front-matter=process ARGS` over all of them and returns what the
/// first holds afterwards.
fn first_file_after_all(args: &[&str], files: &[(&str, &str)]) -> Result<String> {
    let dir = TempDir::new()?;
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", "--front-matter=process"])
        .args(args)
        .args(files.iter().map(|(name, _)| name))
        .current_dir(dir.path())
        .output()?;
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (name, text) in &files[1..] {
        assert_eq!(&std::fs::read_to_string(dir.path().join(name))?, text);
    }
    Ok(std::fs::read_to_string(dir.path().join(files[0].0))?)
}

fn first_file_after(filter: &str, f: &str, g: &str) -> Result<String> {
    first_file_after_all(&[filter], &[("f.md", f), ("g.md", g)])
}

#[test]
fn a_later_body_without_a_line_break_is_not_joined_to_the_first_9308() -> Result<()> {
    let f = "---\nt: 1\n---\nbody\n";
    for (g, want) in [
        ("---\nu: 1\n---\ny", "---\nu: 1\n---\ny\n---\nbody\n"),
        // One that has its line break gains no blank line.
        ("---\nu: 1\n---\ny\n", "---\nu: 1\n---\ny\n---\nbody\n"),
    ] {
        assert_eq!(first_file_after("select(.u == 1)", f, g)?, want, "{g:?}");
    }
    Ok(())
}

#[test]
fn the_line_break_follows_the_first_files_convention_9308() -> Result<()> {
    let got = first_file_after(
        "select(.u == 1)",
        "---\r\nt: 1\r\n---\r\nbody\r\n",
        "---\r\nu: 1\r\n---\r\ny",
    )?;
    assert!(got.ends_with("y\r\n---\r\nbody\r\n"), "{got:?}");
    Ok(())
}

/// yq: the first file's body is the only one it writes, so a first file that selected nothing
/// and one that selected something both keep it on its own lines.
#[test]
fn a_first_file_that_printed_its_body_gains_nothing_9308() -> Result<()> {
    let got = first_file_after(
        "select(.t == 1)",
        "---\nt: 1\n---\nbody\n",
        "---\nu: 1\n---\ny",
    )?;
    assert_eq!(got, "---\nt: 1\n---\nbody\n");
    Ok(())
}

/// yq: a result that ends the output without a line break runs into the body, as yq writes it.
#[test]
fn a_result_without_a_line_break_is_left_as_yq_writes_it_9308() -> Result<()> {
    let files = [("f.md", "---\nt: 1\n---\nbody\n"), ("g.md", "u: abc\n")];
    let got = first_file_after_all(&["-o=xml", "select(fi == 1) | .u"], &files)?;
    assert_eq!(got, "abc---\nbody\n");
    Ok(())
}

#[test]
fn a_body_in_the_middle_of_the_files_keeps_its_own_line_9308() -> Result<()> {
    let files = [
        ("f.md", "---\nt: 1\n---\nbody\n"),
        ("g.md", "---\nu: 1\n---\ny"),
        ("h.yaml", "v: 1\n"),
    ];
    for (filter, want) in [
        (
            "select(.u == 1 or .v == 1)",
            "---\nu: 1\n---\ny\n---\nv: 1\n---\nbody\n",
        ),
        ("select(.u == 1)", "---\nu: 1\n---\ny\n---\nbody\n"),
    ] {
        assert_eq!(first_file_after_all(&[filter], &files)?, want, "`{filter}`");
    }
    Ok(())
}
