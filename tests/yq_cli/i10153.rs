//! #10153: `.x = load("g.yaml")` keeps the comments above and below the key it writes, and the old
//! line comment, which were deleted. Every row of [`ROWS`] is a live yq v4.53.3 capture.

use anyhow::Result;
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// (filter, the loaded `g.yaml`, the input, yq's stdout).
type Row = (&'static str, &'static str, &'static str, &'static str);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (".x = load(\"g.yaml\")", "r: \"1\"\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  r: \"1\"\n# below\n\nz: 1 # k\n"),
    (".x = load(\"g.yaml\")", "{a: [1, 'b']}\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: {a: [1, 'b']} # k\n# below\n\nz: 1\n"),
    (".x = load(\"g.yaml\")", "'s'\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: 's' # k\n# below\n\nz: 1\n"),
    (".x = load(\"g.yaml\")", "5 # c\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: 5 # c\n# below\n\nz: 1\n"),
    (".x = load(\"g.yaml\")", "- 1\n- 'b' # t\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  - 1\n  - 'b' # t\n# below\n\nz: 1 # k\n"),
    (".x = load(\"g.yaml\")", "# h\nr: 1 # r\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  # h\n  r: 1 # r\n# below\n\nz: 1 # k\n"),
    (".x = load(\"g.yaml\")", "|\n  lit\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: | # k\n  lit\n# below\n\nz: 1\n"),
    (".x = load(\"g.yaml\")", "!t a\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: !t a # k\n# below\n\nz: 1\n"),
    (".x = load(\"g.yaml\")", "&n\nr: 1\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  r: 1\n# below\n\nz: 1 # k\n"),
    (".x = load(\"g.yaml\")", "", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: # k\n# below\n\nz: 1\n"),
    (".x = load(\"g.yaml\")", "2001-12-14\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: 2001-12-14 # k\n# below\n\nz: 1\n"),
    (".x = load(\"g.yaml\")", "2001-12-14\n", "a: 1\n# above\nx: | # k\n  o\nz: 1\n", "a: 1\n# above\nx: 2001-12-14 # k\nz: 1\n"),
    (".x = load(\"g.yaml\")", "r: 1\n", "a: 1\n# above\nx: {} # k\nz: 1 # z\n", "a: 1\n# above\nx:\n  r: 1\nz: 1 # z\n"),
    (".x = load(\"g.yaml\")", "r: 1\n", "a: 1\n# above\nx:\n  # in\n  b: 1 # b\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  r: 1\n# below\n\nz: 1\n"),
    (".x = load(\"g.yaml\")", "r: 1\n", "# above\nx: old # k\n# below\n", "# above\nx:\n  r: 1\n# below\n"),
    (".m.x = load(\"g.yaml\")", "r: 1\n", "m:\n  a: 1\n  # above\n  x: old # k\n  # below\n\n  y: 2\nz: 1\n", "m:\n  a: 1\n  # above\n  x:\n    r: 1\n  # below\n\n  y: 2 # k\nz: 1\n"),
    (".m.x = load(\"g.yaml\")", "r: 1\n", "m:\n  # above\n  x: old # k\nz: 1\n", "m:\n  # above\n  x:\n    r: 1\nz: 1 # k\n"),
    (".n = load(\"g.yaml\")", "&n\nr: 1\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\nn:\n  r: 1\n"),
    (".n = load(\"g.yaml\")", "&n {r: 1} # c\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\nn: {r: 1} # c\n"),
    (".m.x = load(\"g.yaml\")", "r: 1\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\nm:\n  x:\n    r: 1\n"),
    (".a = load(\"g.yaml\") | .x = load(\"g.yaml\")", "r: \"1\"\n", "# t\na: 1 # one\n# above\nx: old # k\nz: 1\n", "# t\na:\n  r: \"1\"\n# above\nx: # one\n  r: \"1\"\nz: 1 # k\n"),
    (".x = load(\"g.yaml\") | .x = load(\"g.yaml\")", "{r: \"1\"}\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: {r: \"1\"} # k\n# below\n\nz: 1\n"),
    (".a = load(\"g.yaml\").r | .x = load(\"g.yaml\")", "r: \"1\"\n", "# t\na: 1 # one\n# above\nx: old # k\nz: 1\n", "# t\na: \"1\" # one\n# above\nx:\n  r: \"1\"\nz: 1 # k\n"),
    (".x = load(\"g.yaml\") | .x", "r: \"1\"\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "r: \"1\"\n"),
    ("[(.x = load(\"g.yaml\")) | .x]", "'s'\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "- 's' # k\n"),
    (".x = load(\"g.yaml\") | [.x]", "{a: 1}\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "- {a: 1} # k\n"),
    (".x = load(\"g.yaml\")", "r: \"1\"\n", "a: 1\n# above\nx: 1\n---\nb: 1\n# up\nx: 2 # k\nz: 1\n", "a: 1\n# above\nx:\n  r: \"1\"\n---\nb: 1\n# up\nx:\n  r: \"1\"\nz: 1 # k\n"),
    (".x = load(\"g.yaml\")", "---\nr: \"1\"\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  r: \"1\"\n# below\n\nz: 1 # k\n"),
    (".c = load(\"g.yaml\")", "&n\nr: \"1\"\n", "a: &a 1\nb: *a\n# above\nc: old # k\n# below\n\nz: 1\n", "a: &a 1\nb: *a\n# above\nc:\n  r: \"1\"\n# below\n\nz: 1 # k\n"),
    (".x = load(\"g.yaml\")", "p: &p 1\nq: *p\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  p: &p 1\n  q: *p\n# below\n\nz: 1 # k\n"),
    (".x = load(\"g.yaml\")", "!t\nr: 1\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: !t\n  r: 1\n# below\n\nz: 1 # k\n"),
    (".x = load(\"g.yaml\")", "|\n  lit\n", "x: 1\nz: 1\n", "x: |\n  lit\nz: 1\n"),
    (".x = load(\"g.yaml\")", "{a: 1}\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: {a: 1} # k\n# below\n\nz: 1\n"),
    (".x = load(\"g.yaml\")", "b: 1\n\n# mid\nc: 1\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  b: 1\n  # mid\n  c: 1\n# below\n\nz: 1 # k\n"),
];

#[test]
fn a_write_of_a_loaded_document_keeps_the_comments_around_the_key_10153() -> Result<()> {
    for (filter, loaded, input, expected) in ROWS {
        let dir = TempDir::new()?;
        std::fs::write(dir.path().join("g.yaml"), loaded)?;
        std::fs::write(dir.path().join("h.yaml"), input)?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", filter, "h.yaml"])
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()?;
        assert_eq!(
            String::from_utf8(output.stdout)?,
            *expected,
            "{filter} over {loaded:?} and {input:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}
