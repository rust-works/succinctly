//! #10246: `P |= load("g.yaml")` keeps what the loaded file says about the node it writes, as
//! `P = load("g.yaml")` does: tags, comments, quotes, anchors and flow style were dropped. A literal
//! `load` reads nothing of its input. Every row of [`ROWS`] is a live yq v4.53.3 capture.

use anyhow::Result;
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// (filter, the loaded `g.yaml`, the input, yq's stdout).
type Row = (&'static str, &'static str, &'static str, &'static str);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (".n |= load(\"g.yaml\")", "a: !foo \"1\" # d\n", "n: old\n", "n:\n  a: !foo \"1\" # d\n"),
    (".n |= load(\"g.yaml\")", "r: !t 1 # c\ns: 'x'\nf: [1, 'b']\n", "n: old\n", "n:\n  r: !t 1 # c\n  s: 'x'\n  f: [1, 'b']\n"),
    (".n |= load(\"g.yaml\")", "p: &p 1\nq: *p\n", "m: 1\n", "m: 1\nn:\n  p: &p 1\n  q: *p\n"),
    (".x |= load(\"g.yaml\")", "r: \"1\"\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  r: \"1\"\n# below\n\nz: 1 # k\n"),
    (".x |= load(\"g.yaml\")", "{a: [1, 'b']}\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: {a: [1, 'b']} # k\n# below\n\nz: 1\n"),
    (".x |= load(\"g.yaml\")", "'s'\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: 's' # k\n# below\n\nz: 1\n"),
    (".x |= load(\"g.yaml\")", "!t a\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: !t a # k\n# below\n\nz: 1\n"),
    (".x |= (load(\"g.yaml\"))", "- 1\n- 'b' # t\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx:\n  - 1\n  - 'b' # t\n# below\n\nz: 1 # k\n"),
    (".m.x |= load(\"g.yaml\")", "r: 1\n", "m:\n  # above\n  x: old # k\nz: 1\n", "m:\n  # above\n  x:\n    r: 1\nz: 1 # k\n"),
    (".a |= load(\"g.yaml\") | .x |= load(\"g.yaml\")", "r: \"1\"\n", "# t\na: 1 # one\n# above\nx: old # k\nz: 1\n", "# t\na:\n  r: \"1\"\n# above\nx: # one\n  r: \"1\"\nz: 1 # k\n"),
    (".x |= load(\"g.yaml\")", "r: \"1\"\n", "a: 1\n# above\nx: 1\n---\nb: 1\n# up\nx: 2 # k\nz: 1\n", "a: 1\n# above\nx:\n  r: \"1\"\n---\nb: 1\n# up\nx:\n  r: \"1\"\nz: 1 # k\n"),
    (".x |= load(\"g.yaml\").y", "y:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n", "x: old\n", "x:\n  d: 2001-12-14 # when\n  q: \"quoted\"\n"),
    (".x |= load(\"g.yaml\").y", "y: !t 'b'\n", "x: old # k\nz: 1\n", "x: !t 'b' # k\nz: 1\n"),
    (".x |= (load(\"g.yaml\") | .y)", "y: {a: [1, 'b'], c: 2}\n", "a: 1\n# above\nx: old # k\n# below\n\nz: 1\n", "a: 1\n# above\nx: {a: [1, 'b'], c: 2} # k\n# below\n\nz: 1\n"),
    (".x |= load(\"g.yaml\").y[0].a", "y:\n  - a: 'b' # c\n", "x: old # k\nz: 1\n", "x: 'b' # c\nz: 1\n"),
];

#[test]
fn an_update_with_a_loaded_document_keeps_its_presentation_10246() -> Result<()> {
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
