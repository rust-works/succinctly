//! #8177: `-e` under an `-o=<format>` encoder reads an empty, blank or comment-only XML file among
//! several as yq does, a `null` document in its place (#8162), and counts that `null` as no match.
//! It read no document from such a file, so a filter that answers something over the `null`
//! (`tag`, `length`, `. // "d"`) printed nothing and exited 1. Every expected output was captured
//! from yq v4.53.3; `-i` and `--split-exp` still read such a file as before (#8162's tests pin
//! them).
//!
//! `ea -i`, the last tests here: succinctly ran its YAML complex-key check over the first file's raw
//! text, so it stopped on an empty YAML file (`YAML parse error: empty input`) and on a TOML, XML,
//! properties, CSV or INI file whose text is not also YAML.

use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

const A: &str = "<a>1</a>\n";
const COMMENT: &str = "<!-- c -->\n";

/// Runs `succinctly yq FLAGS FILTER f0.xml f1.xml ...` over `files` in a directory of their own.
fn run(flags: &[&str], filter: &str, files: &[&str]) -> Result<(String, String, Option<i32>)> {
    let dir = TempDir::new()?;
    let mut names = Vec::new();
    for (i, text) in files.iter().enumerate() {
        let name = format!("f{i}.xml");
        std::fs::write(dir.path().join(&name), text)?;
        names.push(name);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(flags)
        .arg(filter)
        .args(&names)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code(),
    ))
}

/// Flags, filter, file texts, expected stdout and exit status.
type Row<'a> = (&'a [&'a str], &'a str, &'a [&'a str], &'a str, i32);

#[test]
fn exit_status_under_an_encoder_reads_the_null_document_8177() -> Result<()> {
    let rows: &[Row] = &[
        // A value made from the `null` is a match.
        (
            &["-p=xml", "-e", "-o=xml"],
            ". // \"d\"",
            &["", ""],
            "dd",
            0,
        ),
        (
            &["-p=xml", "-e", "-o=xml"],
            "tag",
            &["", COMMENT],
            "!!null!!null",
            0,
        ),
        (
            &["-p=xml", "-e", "-o=xml"],
            "length",
            &[COMMENT, ""],
            "00",
            0,
        ),
        // `-o auto` over `.xml` files is the XML encoder.
        (&["-e"], "length", &["", ""], "00", 0),
        (&["-e"], ".", &["", A], A, 0),
        (&["-e"], ".", &["", ""], "", 1),
        (&["-e"], "select(fi == 0)", &["", A], "", 1),
        // The `null` itself is not.
        (
            &["-p=xml", "-e", "-o=json"],
            ".",
            &["", ""],
            "null\nnull\n",
            1,
        ),
        (
            &["-p=xml", "-e", "-o=yaml"],
            "select(.a)",
            &["", COMMENT],
            "",
            1,
        ),
        (&["-p=xml", "-e", "-o=props"], ".", &["", A], "\na = 1\n", 0),
        // Under `ea`, `del(.)` removes the `null` at the end alone.
        (&["ea", "-p=xml", "-e", "-o=xml"], "del(.)", &[A, ""], A, 0),
        (
            &["ea", "-p=xml", "-e", "-o=json"],
            "select(.a)",
            &["", A],
            "{\n  \"a\": \"1\"\n}\n",
            0,
        ),
    ];
    for &(flags, filter, files, want, code) in rows {
        let (out, err, got) = run(flags, filter, files)?;
        assert_eq!(
            (out.as_str(), got),
            (want, Some(code)),
            "{flags:?} {filter} {files:?}: {err}"
        );
    }
    Ok(())
}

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

/// An empty first XML file is still refused: writing it would differ from yq (#8162).
#[test]
fn eval_all_in_place_still_refuses_an_empty_first_xml_file_8177() -> Result<()> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("e.xml"), "")?;
    std::fs::write(dir.path().join("a.xml"), A)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "ea", "-i", ".a = 1", "e.xml", "a.xml"])
        .current_dir(dir.path())
        .output()?;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(dir.path().join("e.xml"))?, "");
    Ok(())
}

/// (extension, file text, filter, what yq v4.53.3 writes back).
const TRANSCODED: &[(&str, &str, &str, &str)] = &[
    ("xml", "<a>x: y: z</a>\n", ".a = \"q\"", "<a>q</a>\n"),
    ("toml", "[a]\nb = 1\n", ".a.b = 2", "[a]\nb = 2\n"),
    ("properties", "a = x: y: z\n", ".a = 1", "a = 1\n"),
    ("csv", "a,b\n1: 2: 3,4\n", ".[0].b = 5", "a,b\n1: 2: 3,5\n"),
    ("ini", "[s]\nk = v\n", ".s.k = 1", "[s]\nk = 1\n"),
    // yq drops an INI file's comments too.
    (
        "ini",
        "; keep\n[s] ; t\nk = v\n",
        ".s.k = 1",
        "[s]\nk = 1\n",
    ),
];

#[test]
fn eval_all_in_place_writes_a_first_file_that_is_not_yaml_text_8177() -> Result<()> {
    for (ext, before, filter, after) in TRANSCODED {
        let dir = TempDir::new()?;
        let name = format!("f.{ext}");
        std::fs::write(dir.path().join(&name), before)?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "ea", "-i", filter, &name])
            .current_dir(dir.path())
            .output()?;
        assert_eq!(
            (
                output.status.code(),
                String::from_utf8(output.stderr)?.as_str()
            ),
            (Some(0), ""),
            "{ext}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(&name))?,
            *after,
            "{ext}"
        );
    }
    Ok(())
}

/// A first file that is empty, or may hold a comment `--eval-all` would drop (#4380), is left as it
/// was.
#[test]
fn eval_all_in_place_keeps_a_refused_file_with_a_comment_8177() -> Result<()> {
    for (ext, before) in [
        ("xml", "<!-- a: b: c -->\n<r>1</r>\n"),
        ("toml", "# keep\n[a]\nb = 1\n"),
        // An empty one is refused too: yq writes nothing where this would write `null`.
        ("xml", ""),
        ("toml", ""),
        ("ini", ""),
    ] {
        let dir = TempDir::new()?;
        let name = format!("f.{ext}");
        std::fs::write(dir.path().join(&name), before)?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "ea", "-i", ".z = 1", &name])
            .current_dir(dir.path())
            .output()?;
        assert_eq!(output.status.code(), Some(1), "{ext}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join(&name))?,
            before,
            "{ext}"
        );
    }
    Ok(())
}
