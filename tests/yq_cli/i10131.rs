//! #10131: `line_comment`, `style` and `anchor` read after a metadata write answered an empty string
//! for every node, so a `select` by one of them emptied the mapping with exit code 0. Every expected
//! value was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_file, run_yq_stdin_with_stderr};

const DOC: &str = "a: 1 # x\nb: \"q\" # y\nc: 3\nd: {k: v, n: 4}\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        if (code, out.trim_end()) != (0, *want) {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

const JSON: &[&str] = &["-o=json", "-I=0"];

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (r#".c line_comment="z" | .a | line_comment"#, r#""x""#),
    (r#".c line_comment="z" | .c | line_comment"#, r#""z""#),
    (r#".c line_comment="z" | [.[] | line_comment]"#, r#"["x","y","z",""]"#),
    (r#".b line_comment="" | [.[] | line_comment]"#, r#"["x","","",""]"#),
    (r#".a line_comment="z" | with_entries(select(.value | line_comment != ""))"#, r#"{"a":1,"b":"q"}"#),
    (r#".c line_comment="z" | with_entries(select(.value | line_comment == "")) | keys"#, r#"["d"]"#),
    (r#".a line_comment="z" | map(select(line_comment == "z"))"#, "[1]"),
    (r#".d.k style="double" | .d.k | style"#, r#""double""#),
    (r#".d.k style="double" | [.. | select(style == "double")]"#, r#"["q","v"]"#),
    (r#".b style="single" | [.[] | style]"#, r#"["","single","","flow"]"#),
    (r#".a anchor="n" | [.[] | anchor]"#, r#"["n","","",""]"#),
    (r#".a anchor="n" | .b | style"#, r#""double""#),
    (r#".a line_comment="w" | .b style="single" | .b | [style, line_comment]"#, r#"["single","y"]"#),
    (r#"(.a line_comment="w") | select(.a | line_comment == "w") | .b"#, r#""q""#),
    (r#".a line_comment="w" | .[] | select(style == "double" or line_comment == "w") | key"#, "\"a\"\n\"b\""),
];

#[test]
fn node_metadata_is_read_after_a_metadata_write_10131() -> Result<()> {
    check(DOC, JSON, ROWS)
}

#[test]
#[rustfmt::skip]
fn yaml_output_reads_it_too_10131() -> Result<()> {
    check(DOC, &[], &[
        (r#".c line_comment="z" | .a | line_comment"#, "x"),
        (r#".a line_comment="z" | map(select(line_comment == "z"))"#, "- 1 # z"),
        (r#".a line_comment="z" | with_entries(select(.value | line_comment != "")) | keys"#, "- a\n- b"),
        (r#".a anchor="n" | .b | style"#, "double"),
    ])
}

#[test]
fn each_document_of_a_stream_reads_its_own_10131() -> Result<()> {
    check(
        "a: 1 # x\nb: 2\n---\na: 3\nb: 4 # y\n",
        JSON,
        &[(
            r#".b line_comment="z" | [.[] | line_comment]"#,
            "[\"x\",\"z\"]\n[\"\",\"z\"]",
        )],
    )
}

#[test]
fn an_inplace_select_keeps_the_entries_10131() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("in.yaml");
    std::fs::write(&path, DOC)?;
    let filter = r#".a line_comment="z" | map(select(line_comment != ""))"#;
    let ran = run_yq_file(filter, &path.to_string_lossy(), &["-i"])?;
    assert_eq!(ran, (String::new(), 0));
    assert_eq!(std::fs::read_to_string(&path)?, "- 1 # z\n- \"q\" # y\n");
    Ok(())
}
