//! #8176: yq's `del(.)` over an `--eval-all` list removes the last document whether or not a write
//! came first, so `yq ea -i '.a = 1 | del(.)' a.xml b.xml` keeps `<a>1</a>` in `a.xml`. succinctly
//! deleted every document when the last one opened a later file and had been written, and `-i`
//! emptied the first file. Every expected output and file was captured from yq v4.53.3 unless a
//! test says it pins this implementation's own answer.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

/// What `succinctly yq ea ARGS FILTER NAMES` printed, and each file afterwards.
struct Run {
    stdout: String,
    files: Vec<String>,
}

/// Writes `files` (named `f0.EXT`, `f1.EXT`, ...) into a directory of their own and runs
/// `succinctly yq ea ARGS FILTER` over them there.
fn run(args: &[&str], filter: &str, ext: &str, files: &[&str]) -> Result<Run> {
    let dir = TempDir::new()?;
    let names: Vec<String> = (0..files.len()).map(|i| format!("f{i}.{ext}")).collect();
    for (name, text) in names.iter().zip(files) {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "ea"])
        .args(args)
        .arg(filter)
        .args(&names)
        .current_dir(dir.path())
        .output()?;
    assert!(
        output.status.success(),
        "{args:?} {filter} {files:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let files = names
        .iter()
        .map(|name| std::fs::read_to_string(dir.path().join(name)))
        .collect::<std::io::Result<_>>()?;
    Ok(Run {
        stdout: String::from_utf8(output.stdout)?,
        files,
    })
}

/// Asserts `ea FILTER` prints `printed`, and `ea -i FILTER` writes `printed` to the first file and
/// leaves the others as they were.
fn expect(filter: &str, ext: &str, files: &[&str], printed: &str) -> Result<()> {
    let got = run(&[], filter, ext, files)?;
    assert_eq!(got.stdout, printed, "ea {filter} {files:?}");
    let got = run(&["-i"], filter, ext, files)?;
    assert_eq!(got.stdout, "", "ea -i {filter} {files:?}");
    let mut want: Vec<&str> = files.to_vec();
    want[0] = printed;
    assert_eq!(got.files, want, "ea -i {filter} {files:?}");
    Ok(())
}

#[test]
fn the_issues_xml_files_keep_the_first_document_8176() -> Result<()> {
    expect(
        ".a = 1 | del(.)",
        "xml",
        &["<a>1</a>\n", "<b><c>2</c></b>\n"],
        "<a>1</a>\n",
    )
}

#[test]
fn yaml_and_json_files_keep_the_first_document_8176() -> Result<()> {
    expect(
        ".a = 1 | del(.)",
        "yaml",
        &["a: 1\n", "b: {c: 2}\n"],
        "a: 1\n",
    )?;
    expect(
        ".a = 1 | del(.)",
        "json",
        &["{\"a\": 1}\n", "{\"b\": {\"c\": 2}}\n"],
        "{\n  \"a\": 1\n}\n",
    )
}

#[test]
fn every_value_write_before_the_del_keeps_the_list_8176() -> Result<()> {
    let files = ["a: 1\n", "b: {c: 2}\n"];
    for (filter, printed) in [
        (".a |= . | del(.)", "a: 1\n"),
        (".a += 1 | del(.)", "a: 2\n"),
        (".a -= 1 | del(.)", "a: 0\n"),
        (". = 1 | del(.)", "1\n"),
        (".a = 1 | .b = 2 | del(.)", "a: 1\nb: 2\n"),
        ("(.a = 1) | del(.)", "a: 1\n"),
        (".a = 1 | del(..)", "a: 1\n"),
        (".a = 1 | del(1, .)", "a: 1\n"),
        (".a = 1 | del((.))", "a: 1\n"),
        (".a = 1 | del(. | .)", "a: 1\n"),
        // The second `del(.)` removes the one document left.
        (".a = 1 | del(.) | del(.)", ""),
    ] {
        expect(filter, "yaml", &files, printed)?;
    }
    Ok(())
}

#[test]
fn a_later_file_of_several_documents_loses_only_its_last_8176() -> Result<()> {
    expect(
        ".x = 1 | del(.)",
        "yaml",
        &["a: 1\n", "b: 2\n---\nc: 3\n", "d: 4\n"],
        "a: 1\nx: 1\n---\nb: 2\nx: 1\n---\nc: 3\nx: 1\n",
    )
}

/// These pin this implementation's own answer, recorded in `docs/compliance/yq/limitations.md`:
/// each keeps the answer it had before #8176, where yq's is in the comment.
#[test]
fn other_shapes_keep_the_answer_they_had_8176() -> Result<()> {
    // A `null` last document, which a few inputs yq reads nothing from also read as: yq prints `s`.
    let got = run(&[], ".a = 1 | del(.)", "yaml", &["\"s\"\n", "~\n"])?;
    assert_eq!(got.stdout, "");
    // A stage other than a value write before the `del()`: yq prints `a: 1`.
    let got = run(
        &[],
        ".a = 1 | select(.a) | del(.)",
        "yaml",
        &["a: 1\n", "b: 2\n"],
    )?;
    assert_eq!(got.stdout, "");
    // An empty XML file reads as no document under `-i`: yq writes `<a>1</a>` twice to `f0.xml`.
    let got = run(
        &["-i"],
        ".a = 1 | del(.)",
        "xml",
        &["<a>1</a>\n", "", "<c>3</c>\n"],
    )?;
    assert_eq!(got.files, ["", "", "<c>3</c>\n"]);
    // A union's later branch sees the earlier one's writes in yq, which prints `a: 1`, `a: 1` and
    // `b: {c: 2}` with `a: 1`; the writes here are made to a copy of the list, while `b: {c: 2}`
    // keeps its flow style (#4380).
    let got = run(
        &[],
        "(.a = 1 | del(.)), .",
        "yaml",
        &["a: 1\n", "b: {c: 2}\n"],
    )?;
    assert_eq!(got.stdout, "a: 1\n---\nb: {c: 2}\n");
    Ok(())
}

/// The kept documents are written as the `--eval-all` owned-value route writes any document, which
/// is not always yq's text for them; this pins this implementation's own bytes, recorded in
/// `docs/compliance/yq/limitations.md`.
#[test]
fn kept_documents_are_written_as_the_owned_route_writes_them_8176() -> Result<()> {
    // yq keeps the comment: `a: 1 # c` / `x: 1`.
    let got = run(
        &["-i"],
        ".x = 1 | del(.)",
        "yaml",
        &["a: 1 # c\n", "b: 2\n"],
    )?;
    assert_eq!(got.files, ["a: 1\nx: 1\n", "b: 2\n"]);
    // yq writes the `null` as text: `<c>3</c>` / `<a>null</a>`.
    let got = run(
        &["-i"],
        ".a = null | del(.)",
        "xml",
        &["<c>3</c>\n", "<b><c>2</c></b>\n"],
    )?;
    assert_eq!(got.files, ["<c>3</c>\n<a></a>\n", "<b><c>2</c></b>\n"]);
    Ok(())
}

#[test]
fn jq_is_unchanged_8176() -> Result<()> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args([
            "jq",
            "-n",
            "-c",
            "({\"a\": 0}, {\"b\": 2}) | .a = 1 | del(.)",
        ])
        .output()?;
    assert_eq!(String::from_utf8(output.stdout)?, "null\nnull\n");
    Ok(())
}
