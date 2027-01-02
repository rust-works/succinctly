//! #10295: a write of `env(NAME)`, `load(..)` or `from_yaml` below the root of a comment-only, bare
//! `---` or `null` document, and the merge `. * {..}`, keep the comments and the marker around it.
//!
//! Every row is a live yq v4.53.3 capture, the same on stdout and in the file `-i` writes.

use anyhow::Result;
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// (filter, document, yq's output).
type Row = (&'static str, &'static str, &'static str);

#[rustfmt::skip]
const WRITES: &[Row] = &[
    (".a = env(T_10295)", "# c\n", "# c\na: /h\n"),
    (".a = env(T_10295)", "---\n", "---\na: /h\n"),
    (".a = env(T_10295)", "# c\n---\n", "# c\n---\na: /h\n"),
    (".a = env(T_10295)", "---\n# c\n", "---\n# c\na: /h\n"),
    (".a = env(T_10295)", "# c\n\n# d\n\n", "# c\n\n# d\n\na: /h\n"),
    (".a = env(T_10295)", "# c\n---\n# d\n", "# c\n---\n# d\na: /h\n"),
    (".a = env(T_10295)", "# c\nnull # lc\n# f\n", "# c\na: /h\n# f\n"),
    (".a = env(T_10295)", "# c\n&x null\n", "# c\n&x\na: /h\n"),
    (".a = env(T_10295)", "# c\nnull\n---\n# d\n\n# e\nnull\n---\n# h\n~\n# i\n", "# c\na: /h\n# d\n---\n# e\na: /h\n---\n# h\na: /h\n# i\n"),
    (".a = env(T_10295)", "# one\n---\n# two\n---\n# three\n", "# one\n---\n# two\n---\n# three\na: /h\n"),
    (".a = env(T_10295)", "\u{feff}# lead\nnull\n# f\n", "# lead\na: /h\n# f\n"),
    (".a = env(T_10295)", "%YAML 1.1\n---\n# x\n", "%YAML 1.1\n---\n# x\na: /h\n"),
    (".a = env(T_10295)", "a: 1\n---\n# e\n", "a: /h\n# e\n---\na: /h\n"),
    (".a = env(T_10295)", "# c\r\nnull\r\n", "# c\r\na: /h\n"),
    (".a |= env(F_10295)", "# c\n", "# c\na: {\"b\": 1}\n"),
    (".a |= env(F_10295)", "# c\nnull # lc\n# f\n", "# c\na: {\"b\": 1}\n# f\n"),
    (".a.b = env(E_10295)", "# c\n", "# c\na:\n  b: {}\n"),
    (".a.b = env(E_10295)", "---\n# c\n", "---\n# c\na:\n  b: {}\n"),
    (".a = load(\"l.yaml\")", "# c\n", "# c\na:\n  # lh\n  x: 1 # q\n  # lf\n"),
    (".a = load(\"l.yaml\")", "---\n", "---\na:\n  # lh\n  x: 1 # q\n  # lf\n"),
    (".a = load(\"l.yaml\")", "# c\nnull # lc\n# f\n", "# c\na:\n  # lh\n  x: 1 # q\n  # lf\n# f\n"),
    (".a = load(\"l.yaml\")", "# c\nnull\n---\n# d\n\n# e\nnull\n---\n# h\n~\n# i\n", "# c\na:\n  # lh\n  x: 1 # q\n  # lf\n# d\n---\n# e\na:\n  # lh\n  x: 1 # q\n  # lf\n---\n# h\na:\n  # lh\n  x: 1 # q\n  # lf\n# i\n"),
    (".a = load(\"l.yaml\").x", "# c\n", "# c\na: 1 # q\n"),
    (".a = load(\"l.yaml\").x", "# c\nnull # lc\n# f\n", "# c\na: 1 # q\n# f\n"),
    (".a = load(\"l.yaml\").x", "# c\nnull\n---\n# d\n\n# e\nnull\n---\n# h\n~\n# i\n", "# c\na: 1 # q\n# d\n---\n# e\na: 1 # q\n---\n# h\na: 1 # q\n# i\n"),
    (".a |= load(\"l.yaml\")", "# c\n", "# c\na:\n  # lh\n  x: 1 # q\n  # lf\n"),
    (".a |= load(\"l.yaml\")", "# c\nnull # lc\n# f\n", "# c\na:\n  # lh\n  x: 1 # q\n  # lf\n# f\n"),
    (".a = (\"x: 1\" | from_yaml)", "# c\n", "# c\na:\n  x: 1\n"),
    (".a = (\"x: 1\" | from_yaml)", "---\n", "---\na:\n  x: 1\n"),
    (".a = (\"x: 1\" | from_yaml)", "# c\nnull # lc\n# f\n", "# c\na:\n  x: 1\n# f\n"),
    (".a = env(T_10295) | (.b = .a)", "# c\n", "# c\na: /h\nb: /h\n"),
    (".a = env(T_10295) | (.b = .a)", "# c\nnull # lc\n# f\n", "# c\na: /h\nb: /h\n# f\n"),
    (".a = env(T_10295) | (.b = .a)", "# c\nnull\n---\n# d\n\n# e\nnull\n---\n# h\n~\n# i\n", "# c\na: /h\nb: /h\n# d\n---\n# e\na: /h\nb: /h\n---\n# h\na: /h\nb: /h\n# i\n"),
];

#[rustfmt::skip]
const MERGES: &[Row] = &[
    (". * {\"a\": env(T_10295)}", "# c\n", "# c\na: /h\n"),
    (". * {\"a\": env(T_10295)}", "---\n", "---\na: /h\n"),
    (". * {\"a\": env(T_10295)}", "# c\n---\n", "# c\n---\na: /h\n"),
    (". * {\"a\": env(T_10295)}", "---\n# c\n", "---\n# c\na: /h\n"),
    (". * {\"a\": env(T_10295)}", "# c\n\n# d\n\n", "# c\n\n# d\n\na: /h\n"),
    (". * {\"a\": env(T_10295)}", "# c\nnull # lc\n# f\n", "# c\na: /h\n# f\n"),
    (". * {\"a\": env(T_10295)}", "# c\n&x null\n", "# c\na: /h\n"),
    (". * {\"a\": env(T_10295)}", "# c\nnull\n---\n# d\n\n# e\nnull\n---\n# h\n~\n# i\n", "# c\na: /h\n# d\n---\n# e\na: /h\n---\n# h\na: /h\n# i\n"),
    (". * {\"a\": env(T_10295)}", "# one\n---\n# two\n---\n# three\n", "# one\n---\n# two\n---\n# three\na: /h\n"),
    (". * {\"a\": env(T_10295)}", "\u{feff}# lead\nnull\n# f\n", "# lead\na: /h\n# f\n"),
    (". * {\"a\": env(T_10295)}", "%YAML 1.1\n---\n# x\n", "%YAML 1.1\n---\n# x\na: /h\n"),
    (". *n {\"a\": env(E_10295), \"b\": 2}", "# c\n", "# c\na: {}\nb: 2\n"),
    (". *n {\"a\": env(E_10295), \"b\": 2}", "# c\nnull # lc\n# f\n", "# c\na: {}\nb: 2\n# f\n"),
    (". * {\"a\": load(\"p.yaml\")}", "# c\n", "# c\na:\n  x: 1\n"),
    (". * {\"a\": load(\"p.yaml\")}", "# c\nnull # lc\n# f\n", "# c\na:\n  x: 1\n# f\n"),
    (". * {\"a\": (\"x: 1\" | from_yaml)}", "# c\n", "# c\na:\n  x: 1\n"),
    (". * {\"a\": 1}", "# c\nnull # lc\n# f\n", "# c\na: 1\n# f\n"),
    (". * {\"a\": 1}", "# c\nnull\n---\n# d\n\n# e\nnull\n---\n# h\n~\n# i\n", "# c\na: 1\n# d\n---\n# e\na: 1\n---\n# h\na: 1\n# i\n"),
    ("(.) * {\"a\": env(T_10295)} * {\"b\": 1}", "# c\n", "# c\na: /h\nb: 1\n"),
    ("(.) * {\"a\": env(T_10295)} * {\"b\": 1}", "# c\nnull # lc\n# f\n", "# c\na: /h\nb: 1\n# f\n"),
    ("(.) * {\"a\": env(T_10295)} * {\"b\": 1}", "# c\nnull\n---\n# d\n\n# e\nnull\n---\n# h\n~\n# i\n", "# c\na: /h\nb: 1\n# d\n---\n# e\na: /h\nb: 1\n---\n# h\na: /h\nb: 1\n# i\n"),
    ("(. * {\"a\": env(T_10295)}) * {\"b\": 1}", "# c\nnull # lc\n# f\n", "# c\na: /h\nb: 1\n# f\n"),
    (". * {\"a\": env(T_10295)} + {\"b\": 2}", "# c\nnull # lc\n# f\n", "# c\na: /h\nb: 2\n# f\n"),
    ("(. * {\"a\": env(T_10295)}) | .b = 1", "# c\n", "# c\na: /h\nb: 1\n"),
    ("(. * {\"a\": env(T_10295)}) | .b = 1", "# c\nnull # lc\n# f\n", "# c\na: /h\nb: 1\n# f\n"),
    ("(. * {\"a\": env(T_10295)}) | .b = 1", "# c\nnull\n---\n# d\n\n# e\nnull\n---\n# h\n~\n# i\n", "# c\na: /h\nb: 1\n# d\n---\n# e\na: /h\nb: 1\n---\n# h\na: /h\nb: 1\n# i\n"),
    (". * {\"a\": env(T_10295)}, 1", "# c\n", "# c\na: /h\n1\n"),
    (". * {\"a\": env(T_10295)}, 1", "# c\nnull # lc\n# f\n", "# c\na: /h\n# f\n1\n"),
    (". + {\"a\": env(T_10295)}", "# c\n", "a: /h\n"),
    (". + {\"a\": env(T_10295)}", "# c\nnull # lc\n# f\n", "a: /h\n"),
    ("{\"a\": env(T_10295)} * .", "# c\n", "a: /h\n"),
    ("{\"a\": env(T_10295)} * .", "# c\nnull # lc\n# f\n", "a: /h\n"),
    (".a = env(T_10295) | .a", "# c\nnull # lc\n# f\n", "/h\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("l.yaml"), "# lh\nx: 1 # q\n# lf\n")?;
    std::fs::write(dir.path().join("p.yaml"), "x: 1\n")?;
    let file = dir.path().join("in.yaml");
    for (filter, document, expected) in rows {
        std::fs::write(&file, document)?;
        let run = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_succinctly"))
                .arg("yq")
                .args(args)
                .args([*filter, "in.yaml"])
                .current_dir(dir.path())
                .env("T_10295", "/h")
                .env("F_10295", "{\"b\": 1}")
                .env("E_10295", "{}")
                .stdin(Stdio::null())
                .output()
        };
        let output = run(&[])?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.as_str(),
                String::from_utf8(output.stderr)?.as_str(),
            ),
            (*expected, ""),
            "{filter} over {document:?}"
        );
        assert!(run(&["-i"])?.status.success(), "-i {filter}");
        assert_eq!(
            std::fs::read_to_string(&file)?,
            *expected,
            "-i {filter} over {document:?}"
        );
    }
    Ok(())
}

#[test]
fn a_decoded_node_written_into_a_null_document_keeps_its_comments_10295() -> Result<()> {
    check(WRITES)
}

/// Also what yq does not keep them for: `+`, a `null` on the right, and a read of the result.
#[test]
fn a_mapping_merged_into_a_null_document_keeps_its_comments_10295() -> Result<()> {
    check(MERGES)
}
