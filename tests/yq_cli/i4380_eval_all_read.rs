//! #4380: `--eval-all` (`yq ea`) results emitted directly as live document cursors (`. as $d | $d`,
//! `.l as $x | $x`, `. as $d | ($d.l, $d.a)`, `.l, .a`) keep their source document's presentation.
//! Every `want` is captured from pinned `yq` v4.53.3 (exit 0); dangling aliases expand per ADR-0018.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_files;

fn check(contents: &[&str], extra: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let files: Vec<NamedTempFile> = contents
        .iter()
        .map(|content| {
            let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
            file.write_all(content.as_bytes())?;
            Ok(file)
        })
        .collect::<Result<_>>()?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    let mut flags = vec!["ea"];
    flags.extend_from_slice(extra);
    for (filter, want) in rows {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, 0),
            "`ea {extra:?} {filter}`: {stderr}"
        );
    }
    Ok(())
}

const DOC1: &str = "# head0\na: &x 1 # c1\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n";
const DOC2: &str = "# head0\na: &x 1 # c1\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n# foot0\n---\n# head1\na: &y 2 # c2\nb: *y\nl: [3, 4] # lc2\ns: 'yo'\nt: !tag 6\n# foot1\n";
const FILES: &[&str] = &[
    "# head0\n# before_a\na: &x 1 # c1\nb: *x\n# before_l\nl: [1, 2] # lc\n# foot0\n",
    "# head1\n# before_a2\na: &y 2 # c2\nb: *y\n# before_l2\nl: [3, 4] # lc2\n# foot1\n",
];

#[rustfmt::skip]
const SINGLE: &[(&str, &[&str], &str, &str)] = &[
    (DOC1, &[], ". as $d | $d", DOC1),
    (DOC1, &[], ".l, .a", "[1, 2] # lc\n1\n"),
    (DOC1, &["--unwrapScalar=false"], ".l, .a", "[1, 2] # lc\n&x 1 # c1\n"),
    ("s: \"hi\"\nt: !!str 5\n", &[], ".s, .t", "hi\n5\n"),
    ("s: \"hi\"\nt: !!str 5\n", &["--unwrapScalar=false"], ".s, .t", "\"hi\"\n!!str 5\n"),
    ("# h\n\"hi\"\n# f\n", &[], ". as $d | $d", "# h\nhi\n"),
    ("# h\n\"hi\"\n# f\n", &["--unwrapScalar=false"], ". as $d | $d", "# h\n\"hi\"\n# f\n"),
    ("---\n# h\na: 1 # c\n", &[], ". as $d | $d", "---\n# h\na: 1 # c\n"),
    ("# h\na: &x 1 # c1\n", &[], ".a, 99", "1\n99\n"),
    ("l: [1, 2] # lc\n", &[], ".l, .missing", "[1, 2] # lc\nnull\n"),
    ("# h\n# before_l\nl: [1, 2] # lc\na: 1 # c1\n# f\n", &[], ".l as $x | $x", "[1, 2] # lc\n"),
    ("a: 1 # first\na: 2 # second\nl: [1, 2]\n", &[], ". as $d | $d", "a: 1 # first\na: 2 # second\nl: [1, 2]\n"),
    ("# h\nm: {x: 1, y: \"2\"} # mc\n# f\n", &[], ".m, .m.y", "{x: 1, y: \"2\"} # mc\n2\n"),
    (DOC1, &["-o=json", "-I=0"], ". as $d | $d", "{\"a\":1,\"b\":1,\"l\":[1,2],\"s\":\"hi\",\"t\":\"5\"}\n"),
    // Standalone sequence elements keep head comments without leaking trailing foot comments.
    ("items:\n  - a: 1\n  # mid\n  - b: 2\n  # foot\n", &[], ".items[1] as $x | $x", "# mid\nb: 2\n"),
    ("items:\n  - 1\n  # before_2\n  - \"two\" # lc\n  # after_2\n  - 3\n", &["--unwrapScalar=false"], ".items[1] as $x | $x", "# before_2\n\"two\" # lc\n"),
    // `-P` moves a flow collection's line comment onto the next key (matching `yq ea -P`).
    ("a: [1, 2] # lc\nb: 3\n", &["-P"], ". as $d | $d", "a:\n  - 1\n  - 2\nb: 3 # lc\n"),
    ("a: [1, 2] # lc\n", &["-P"], ". as $d | $d", "a:\n  - 1\n  - 2\n"),
    // Unstamped owned result on a commented document leaves `result_nodes` empty.
    (DOC1, &[], ".a + 1", "2\n"),
];

#[test]
fn eval_all_as_binding_and_union_keep_single_doc_presentation_4380() -> Result<()> {
    for &(doc, extra, filter, want) in SINGLE {
        check(&[doc], extra, &[(filter, want)])?;
    }
    Ok(())
}

#[test]
fn eval_all_as_binding_and_union_keep_multidoc_presentation_4380() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &[&str], &str, &str)] = &[
        (DOC2, &[], ". as $d | $d", DOC2),
        (DOC2, &[], ".l, .a", "[1, 2] # lc\n---\n[3, 4] # lc2\n---\n1\n---\n2\n"),
        (DOC2, &[], ". as $d | ($d.l, $d.a)", "[1, 2] # lc\n1\n---\n[3, 4] # lc2\n2\n"),
        (DOC2, &["--unwrapScalar=false"], ".l, .a", "[1, 2] # lc\n---\n[3, 4] # lc2\n---\n&x 1 # c1\n---\n&y 2 # c2\n"),
        ("\"hi\"\n---\n'yo'\n", &["--unwrapScalar=false"], ". as $d | $d", "\"hi\"\n---\n'yo'\n"),
        ("a: 1\nl: [1, 2]\n---\na: 2\nl: [3, 4]\n", &[], ".l, .a", "[1, 2]\n---\n[3, 4]\n---\n1\n---\n2\n"),
        // Mixed plain + commented docs: never misattribute one document's comments to another.
        ("a: 1\nl: [1, 2]\n---\n# head1\na: 2 # c2\nl: [3, 4] # lc2\n", &[], ". as $d | $d", "a: 1\nl: [1, 2]\n---\n# head1\na: 2 # c2\nl: [3, 4] # lc2\n"),
        ("a: 1\nl: [1, 2]\n---\n# head1\na: 2 # c2\nl: [3, 4] # lc2\n", &[], ".l, .a", "[1, 2]\n---\n[3, 4] # lc2\n---\n1\n---\n2\n"),
        ("# head0\na: 1 # c0\nl: [1, 2] # lc0\n---\na: 2\nl: [3, 4]\n", &[], ".l, .a", "[1, 2] # lc0\n---\n[3, 4]\n---\n1\n---\n2\n"),
        // Truly plain doc (no `[`, `#`, quotes, tags, or anchors) beside a commented doc.
        ("a: 1\nb: 2\n---\n# head1\na: 2 # c2\n", &[], ". as $d | $d", "a: 1\nb: 2\n---\n# head1\na: 2 # c2\n"),
    ];
    for &(doc, extra, filter, want) in rows {
        check(&[doc], extra, &[(filter, want)])?;
    }
    Ok(())
}

#[test]
fn eval_all_as_binding_and_union_keep_multifile_presentation_4380() -> Result<()> {
    let f0 = "# h0\na: 1 # c0\n";
    let f1_dash = "---\n# h1\nb: 2 # c1\n";
    let f1_pre = "# pre1\n---\n# h1\nb: 2 # c1\n";
    #[rustfmt::skip]
    let rows: &[(&[&str], &[&str], &str, &str)] = &[
        (FILES, &[], ".l, .a", "[1, 2] # lc\n---\n[3, 4] # lc2\n1\n---\n2\n"),
        (FILES, &[], "select(fi == 0) | . as $d | $d", FILES[0]),
        (FILES, &[], "select(fi == 1) | . as $d | $d", FILES[1]),
        (&["a: 1\nb: 2\n", "# head1\na: 2 # c2\n"], &[], ". as $d | $d", "a: 1\nb: 2\n---\n# head1\na: 2 # c2\n"),
        // Later file starting with `---`: no duplicate document separator.
        (&[f0, f1_dash], &[], ". as $d | $d", "# h0\na: 1 # c0\n---\n# h1\nb: 2 # c1\n"),
        (&[f0, f1_dash], &[], ". as $d | $d | split_doc", "# h0\na: 1 # c0\n---\n# h1\nb: 2 # c1\n"),
        (&[f0, f1_dash], &["-0"], ". as $d | $d", "# h0\na: 1 # c0\0---\n# h1\nb: 2 # c1\0"),
        // Later file with a comment before `---`: single separator followed by both comments.
        (&[f0, f1_pre], &[], ". as $d | $d", "# h0\na: 1 # c0\n---\n# pre1\n# h1\nb: 2 # c1\n"),
        (&[f0, f1_pre], &[], ". as $d | $d | split_doc", "# h0\na: 1 # c0\n---\n# pre1\n# h1\nb: 2 # c1\n"),
        (&[f0, f1_pre], &["-0"], ". as $d | $d", "# h0\na: 1 # c0\0---\n# pre1\n# h1\nb: 2 # c1\0"),
        // Dangling alias across documents is expanded to its value keeping flow style (ADR-0018, #2651).
        (&["a: &x [1, 2] # ac\nb: *x\n---\nc: *x\n"], &[], ". as $d | $d", "a: &x [1, 2] # ac\nb: *x\n---\nc: [1, 2]\n"),
        (&["a: &x [1, 2] # ac\nb: *x\n---\nc: *x\n"], &[], ".b, .a", "[1, 2] # ac\n---\nnull\n---\n&x [1, 2] # ac\n---\nnull\n"),
    ];
    check(
        FILES,
        &[],
        &[(". as $d | $d", &format!("{}---\n{}", FILES[0], FILES[1]))],
    )?;
    for &(docs, extra, filter, want) in rows {
        check(docs, extra, &[(filter, want)])?;
    }
    Ok(())
}
