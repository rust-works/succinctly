//! #10128: a metadata write behind a merge of the document (`. * {"z": 1} | .a line_comment = "x"`)
//! was dropped, and every comment, tag and quote of the document with it. Expected values were
//! captured from yq v4.53.3.

use anyhow::Result;
use std::fs::{read_to_string, write};
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "# h\na: !t 1 # one\n# mid\nb: \"x\" # two\nm: {k: 1, l: [1, 2]} # mm\n";
const TWO: &str = "---\na: 1 # one\n---\na: 'q' # two\nm: # mm\n  k: 1 # k\n";

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        if (code, out.as_str(), err.as_str()) != (0, *want, "") {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn a_metadata_write_behind_a_root_merge_keeps_the_document_10128() -> Result<()> {
    check(&[], &[
        (DOC, r#". * {"z": 1} | .a line_comment="x""#, "# h\na: !t 1 # x\n# mid\nb: \"x\" # two\nm: {k: 1, l: [1, 2]} # mm\nz: 1\n"),
        (DOC, r#"(. * {"z": 1}) | .a line_comment="x""#, "# h\na: !t 1 # x\n# mid\nb: \"x\" # two\nm: {k: 1, l: [1, 2]} # mm\nz: 1\n"),
        (DOC, r#". * {"z": 1} | .b style="single""#, "# h\na: !t 1 # one\n# mid\nb: 'x' # two\nm: {k: 1, l: [1, 2]} # mm\nz: 1\n"),
        (DOC, r#". * {"z": 1} | .a anchor="q""#, "# h\na: &q !t 1 # one\n# mid\nb: \"x\" # two\nm: {k: 1, l: [1, 2]} # mm\nz: 1\n"),
        (DOC, r#". * {"z": 1} | explode(.)"#, "# h\na: !t 1 # one\n# mid\nb: \"x\" # two\nm: {k: 1, l: [1, 2]} # mm\nz: 1\n"),
        (DOC, r#". * {"a": 5, "m": {"k": "7"}} | .m.k line_comment="x""#, "# h\na: !t 5 # one\n# mid\nb: \"x\" # two\nm: {k: \"7\", # x\n  l: [1, 2]} # mm\n"),
        (DOC, r#". * {"m": {"j": {"i": null}}} | .m style="""#, "# h\na: !t 1 # one\n# mid\nb: \"x\" # two\nm:\n  k: 1\n  l: [1, 2]\n  j:\n    i: null\n"),
        (DOC, r#". *? {"a": 2, "z": 1} | .b line_comment="""#, "# h\na: !t 2 # one\n# mid\nb: \"x\"\nm: {k: 1, l: [1, 2]} # mm\n"),
        (DOC, r#". *+ {"m": {"l": [3]}} | .m line_comment="x""#, "# h\na: !t 1 # one\n# mid\nb: \"x\" # two\nm: {k: 1, l: [1, 2, 3]} # x\n"),
        (DOC, r#". * {"z": "s"} | .z style="double" | .z line_comment="new""#, "# h\na: !t 1 # one\n# mid\nb: \"x\" # two\nm: {k: 1, l: [1, 2]} # mm\nz: \"s\" # new\n"),
        (DOC, r#". * {"z": 1} | .. line_comment="""#, "# h\na: !t 1\n# mid\nb: \"x\"\nm: {k: 1, l: [1, 2]}\nz: 1\n"),
        (DOC, r#". * {} | (.a, .b) line_comment="w""#, "# h\na: !t 1 # w\n# mid\nb: \"x\" # w\nm: {k: 1, l: [1, 2]} # mm\n"),
        (TWO, r#". * {"z": 1} | .a line_comment="x""#, "---\na: 1 # x\nz: 1\n---\na: 'q' # x\nm: # mm\n  k: 1 # k\nz: 1\n"),
        (TWO, r#". * {"m": {"k": 2}} | .m.k anchor="q""#, "---\na: 1 # one\nm:\n  k: &q 2\n---\na: 'q' # two\nm: # mm\n  k: &q 2 # k\n"),
    ])
}

/// Documents and literals whose nodes `*=` would print with something that yq's `*` drops, literals
/// of two values, and a `style` write behind an `explode`: each of these prints as yq does, by the merge as written.
#[test]
#[rustfmt::skip]
fn a_merge_that_drops_presentation_runs_as_written_10128() -> Result<()> {
    check(&[], &[
        ("m: &y {k: 1}\n", r#". * {"m": {"k": 2}} | .m style="flow""#, "m: {k: 2}\n"),
        ("m:\n  - 1 # i\n", r#". * {"m": [3]} | .m style="double""#, "m:\n  - 3\n"),
        ("m: !!set {a}\n", r#". * {"m": {"k": 2}} | .. style="""#, "m:\n  a:\n  k: 2\n"),
        ("a: 1\nb: true\n", r#". * {"z": 1} | .a style="double" | explode(.) | .a style="""#, "a: 1\nb: true\nz: 1\n"),
        ("a: 1\nb: true\n", r#". * {"z": 1} | .. style="single" | explode(.b) | .. style="""#, "a: 1\nb: true\nz: 1\n"),
        ("a: 1\n", r#". * {"a": (1, 2)} | .a style="""#, "a: 1\na: 2\n"),
    ])?;
    check(&["-o=json", "-I0"], &[
        (DOC, r#". * {"z": 1} | .a line_comment="x""#, "{\"a\":1,\"b\":\"x\",\"m\":{\"k\":1,\"l\":[1,2]},\"z\":1}\n"),
    ])
}

#[test]
fn files_are_separated_and_written_in_place_10128() -> Result<()> {
    let (one, two) = (NamedTempFile::new()?, NamedTempFile::new()?);
    write(one.path(), "a: 1 # one\n")?;
    write(two.path(), "a: \"q\" # two\n")?;
    let filter = r#". * {"z": 1} | .a line_comment="x""#;
    let (out, err, code) = run_yq_files(filter, &[one.path(), two.path()], &[])?;
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "a: 1 # x\nz: 1\n---\na: \"q\" # x\nz: 1\n");

    let path = two.path().to_string_lossy().into_owned();
    let (_, code) = run_yq_file(filter, &path, &["-i"])?;
    assert_eq!(code, 0);
    assert_eq!(read_to_string(two.path())?, "a: \"q\" # x\nz: 1\n");
    Ok(())
}
