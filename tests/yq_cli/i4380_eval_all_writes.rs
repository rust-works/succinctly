//! #4380: `--eval-all` (`yq ea`) preserves presentation for `explode(<nav>)`,
//! `to_entries`/`with_entries`, pure non-indexed `|=` updates, and single-document copy writes
//! (`.a = .l`, `.b = .a`), including single-file `-i`. Expectations were verified against pinned
//! `yq` v4.53.3, except the succinctly-specific `--doc 0` fallback row and the multi-doc
//! `.a = .l` owned-value list fallback (which keeps block YAML while preserving yq's values).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_files;

fn make_files(contents: &[&str]) -> Result<Vec<NamedTempFile>> {
    contents
        .iter()
        .map(|content| {
            let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
            file.write_all(content.as_bytes())?;
            Ok(file)
        })
        .collect()
}

fn check(contents: &[&str], extra: &[&str], filter: &str, want: &str) -> Result<()> {
    let files = make_files(contents)?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    let mut flags = vec!["ea"];
    flags.extend_from_slice(extra);
    let (stdout, stderr, code) = run_yq_files(filter, &paths, &flags)?;
    assert_eq!(
        (stdout.as_str(), code),
        (want, 0),
        "`ea {extra:?} {filter}`: {stderr}"
    );
    Ok(())
}

fn check_inplace(contents: &[&str], filter: &str, want_files: &[&str]) -> Result<()> {
    let files = make_files(contents)?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    let (stdout, stderr, code) = run_yq_files(filter, &paths, &["ea", "-i"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("", 0),
        "`ea -i {filter}`: {stderr}"
    );
    for (path, want) in paths.iter().zip(want_files) {
        assert_eq!(std::fs::read_to_string(path)?, *want, "`ea -i {filter}`");
    }
    Ok(())
}

const DOC1: &str = "# head0\na: &x 1 # c1\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n";
const DOC2: &str = "# head0\na: &x 1 # c1\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n---\n# head1\na: &y 2 # c2\nb: *y\nl: [3, 4] # lc2\ns: 'yo'\nt: !tag 6\n";
const F0: &str = "# head0\na: &x 1 # c1\nb: *x\nl: [1, 2] # lc\n";
const F1: &str = "# head1\na: &y 2 # c2\nb: *y\nl: [3, 4] # lc2\n";
const INTRA: &str = "# h\na: &x {p: 1, q: 2} # ac\nb: *x\nl: [1, 2] # lc\n";
const MERGE: &str = "base: &base\n  k: 1 # bk\na:\n  <<: *base\n  m: 2\n";
const CROSS: &str = "a: &x {p: 1} # ac\n---\nb: *x\nl: [3, 4] # lc\n";
const NEST2: &str =
    "# h0\na:\n  p: 1 # p1\n  q: \"hi\"\nb: 10\n---\n# h1\na:\n  p: 2 # p2\n  q: 'yo'\nb: 20\n";

#[rustfmt::skip]
const ROWS: &[(&[&str], &[&str], &str, &str)] = &[
    // explode(<nav>)
    (&[DOC1], &[], "explode(.)", "# head0\na: 1 # c1\nb: 1\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n"),
    (&[DOC2], &[], "explode(.)", "# head0\na: 1 # c1\nb: 1\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n---\n# head1\na: 2 # c2\nb: 2\nl: [3, 4] # lc2\ns: 'yo'\nt: !tag 6\n"),
    (&[F0, F1], &[], "explode(.)", "# head0\na: 1 # c1\nb: 1\nl: [1, 2] # lc\n---\n# head1\na: 2 # c2\nb: 2\nl: [3, 4] # lc2\n"),
    (&[CROSS], &[], "explode(.)", "a: {p: 1} # ac\n---\nb: {p: 1}\nl: [3, 4] # lc\n"),
    (&[MERGE], &[], "explode(.)", "base:\n  k: 1 # bk\na:\n  k: 1 # bk\n  m: 2\n"),
    (&[MERGE], &[], "explode(.a)", "base: &base\n  k: 1 # bk\na:\n  k: 1 # bk\n  m: 2\n"),
    (&[INTRA], &[], "explode(.b)", "# h\na: &x {p: 1, q: 2} # ac\nb: {p: 1, q: 2}\nl: [1, 2] # lc\n"),
    (&["a: &x [1, 2]\nb: *x\ns: \"hi\"\n"], &["-P"], "explode(.)", "a:\n  - 1\n  - 2\nb:\n  - 1\n  - 2\ns: hi\n"),
    (&[DOC1], &["-o=json", "-I=0"], "explode(.)", "{\"a\":1,\"b\":1,\"l\":[1,2],\"s\":\"hi\",\"t\":\"5\"}\n"),
    // to_entries / with_entries
    (&[DOC1], &[], "to_entries", "# head0\n- key: a\n  value: &x 1 # c1\n- key: b\n  value: *x\n- key: l\n  value: [1, 2] # lc\n- key: s\n  value: \"hi\"\n- key: t\n  value: !!str 5\n"),
    (&[DOC2], &[], "to_entries", "# head0\n- key: a\n  value: &x 1 # c1\n- key: b\n  value: *x\n- key: l\n  value: [1, 2] # lc\n- key: s\n  value: \"hi\"\n- key: t\n  value: !!str 5\n- key: a\n  # head1\n  value: &y 2 # c2\n- key: b\n  value: *y\n- key: l\n  value: [3, 4] # lc2\n- key: s\n  value: 'yo'\n- key: t\n  value: !tag 6\n"),
    (&[F0, F1], &[], "to_entries", "# head0\n- key: a\n  value: &x 1 # c1\n- key: b\n  value: *x\n- key: l\n  value: [1, 2] # lc\n- key: a\n  # head1\n  value: &y 2 # c2\n- key: b\n  value: *y\n- key: l\n  value: [3, 4] # lc2\n"),
    (&[NEST2], &[], ".a | to_entries", "- key: p\n  value: 1 # p1\n- key: q\n  value: \"hi\"\n---\n- key: p\n  value: 2 # p2\n- key: q\n  value: 'yo'\n"),
    (&[DOC1], &[], "to_entries | from_entries", DOC1),
    (&[NEST2], &[], "to_entries | from_entries", "# h0\na:\n  p: 1 # p1\n  q: \"hi\"\nb: 10\n# h1\na:\n  p: 2 # p2\n  q: 'yo'\nb: 20\n"),
    (&[NEST2], &[], ".a | to_entries | from_entries", "p: 1 # p1\nq: \"hi\"\n---\np: 2 # p2\nq: 'yo'\n"),
    (&[DOC1], &[], "with_entries(.)", DOC1),
    (&[DOC2], &[], "with_entries(.)", "# head0\na: &x 1 # c1\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n# head1\na: &y 2 # c2\nb: *y\nl: [3, 4] # lc2\ns: 'yo'\nt: !tag 6\n"),
    (&[F0, F1], &[], "with_entries(.key = \"k_\" + .key)", "# head0\nk_a: &x 1 # c1\nk_b: *x\nk_l: [1, 2] # lc\n# head1\nk_a: &y 2 # c2\nk_b: *y\nk_l: [3, 4] # lc2\n"),
    (&[NEST2], &[], "with_entries(select(.key == \"b\"))", "# h0\nb: 10\nb: 20\n"),
    (&[DOC1], &["-o=json", "-I=0"], "to_entries", "[{\"key\":\"a\",\"value\":1},{\"key\":\"b\",\"value\":1},{\"key\":\"l\",\"value\":[1,2]},{\"key\":\"s\",\"value\":\"hi\"},{\"key\":\"t\",\"value\":\"5\"}]\n"),
    // Single-document copy writes and multi-doc/JSON fallbacks
    (&[DOC1], &[], ".a = .l", "# head0\na: &x [1, 2] # lc\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n"),
    (&[DOC1], &[], ".b = .a", "# head0\na: &x 1 # c1\nb: 1 # c1\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n"),
    (&[DOC1], &[], ".c = .l", "# head0\na: &x 1 # c1\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\nc: [1, 2] # lc\n"),
    (&[DOC1], &[], ".a = .l[0]", DOC1),
    (&[DOC1], &[], ".a = .l | del(.s)", "# head0\na: &x [1, 2] # lc\nb: *x\nl: [1, 2] # lc\nt: !!str 5\n"),
    (&[INTRA], &[], ".c = .a", "# h\na: &x {p: 1, q: 2} # ac\nb: *x\nl: [1, 2] # lc\nc: {p: 1, q: 2} # ac\n"),
    (&[INTRA], &[], ".c = .b", "# h\na: &x {p: 1, q: 2} # ac\nb: *x\nl: [1, 2] # lc\nc: *x\n"),
    (&[INTRA], &[], ".b.p = .l[1]", "# h\na: &x {p: 2, q: 2} # ac\nb: *x\nl: [1, 2] # lc\n"),
    (&[INTRA], &[], ".c = .a | .d = .l", "# h\na: &x {p: 1, q: 2} # ac\nb: *x\nl: [1, 2] # lc\nc: {p: 1, q: 2} # ac\nd: [1, 2] # lc\n"),
    (&["a: 1\nl: [1, 2]\n"], &["-o=json", "-I=0"], ".a = .l", "{\"a\":[1,2],\"l\":[1,2]}\n"),
    (&["a: 1\nl: [1, 2]\n"], &["--doc", "0"], ".a = .l", "a:\n  - 1\n  - 2\nl:\n  - 1\n  - 2\n"),
    (&["{\"a\":1,\"l\":[1,2]}\n"], &["-p=json", "-o=yaml"], ".a = .l", "a:\n  - 1\n  - 2\nl:\n  - 1\n  - 2\n"),
    (&["a: 1\nl: [1, 2]\n---\na: 2\nl: [3, 4]\n"], &["-o=json", "-I=0"], ".a = .l", "{\"a\":[3,4],\"l\":[1,2]}\n{\"a\":[3,4],\"l\":[3,4]}\n"),
    // Multi-doc & multi-file pure non-indexed `|=` updates
    (&[DOC2], &[], ".a |= . + 1", "# head0\na: &x 2 # c1\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n---\n# head1\na: &y 3 # c2\nb: *y\nl: [3, 4] # lc2\ns: 'yo'\nt: !tag 6\n"),
    (&[DOC2], &[], ".l |= . + [9]", "# head0\na: &x 1 # c1\nb: *x\nl: [1, 2, 9] # lc\ns: \"hi\"\nt: !!str 5\n---\n# head1\na: &y 2 # c2\nb: *y\nl: [3, 4, 9] # lc2\ns: 'yo'\nt: !tag 6\n"),
    (&[F0, F1], &[], ".a |= . + 1", "# head0\na: &x 2 # c1\nb: *x\nl: [1, 2] # lc\n---\n# head1\na: &y 3 # c2\nb: *y\nl: [3, 4] # lc2\n"),
    (&[NEST2], &[], ".a.p |= . + 1", "# h0\na:\n  p: 2 # p1\n  q: \"hi\"\nb: 10\n---\n# h1\na:\n  p: 3 # p2\n  q: 'yo'\nb: 20\n"),
];

#[test]
fn eval_all_explode_entries_and_writes_keep_presentation_4380() -> Result<()> {
    for &(docs, extra, filter, want) in ROWS {
        check(docs, extra, filter, want)?;
    }
    Ok(())
}

#[test]
fn eval_all_inplace_and_errors_4380() -> Result<()> {
    check_inplace(&[DOC2], "explode(.)", &["# head0\na: 1 # c1\nb: 1\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n---\n# head1\na: 2 # c2\nb: 2\nl: [3, 4] # lc2\ns: 'yo'\nt: !tag 6\n"])?;
    check_inplace(
        &["a: &x 1\nb: *x\n", "a: &y 2\nb: *y\n"],
        "explode(.)",
        &["a: 1\nb: 1\n---\na: 2\nb: 2\n", "a: &y 2\nb: *y\n"],
    )?;
    check_inplace(&[DOC1], "to_entries", &["# head0\n- key: a\n  value: &x 1 # c1\n- key: b\n  value: *x\n- key: l\n  value: [1, 2] # lc\n- key: s\n  value: \"hi\"\n- key: t\n  value: !!str 5\n"])?;
    check_inplace(
        &[DOC1],
        "with_entries(.key = \"k_\" + .key)",
        &["# head0\nk_a: &x 1 # c1\nk_b: *x\nk_l: [1, 2] # lc\nk_s: \"hi\"\nk_t: !!str 5\n"],
    )?;
    check_inplace(
        &[DOC1],
        ".a = .l",
        &["# head0\na: &x [1, 2] # lc\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n"],
    )?;
    check_inplace(
        &["a: 1\nl: [1, 2]\n---\na: 2\nl: [3, 4]\n"],
        ".a = .l",
        &["a:\n  - 3\n  - 4\nl:\n  - 1\n  - 2\n---\na:\n  - 3\n  - 4\nl:\n  - 3\n  - 4\n"],
    )?;
    check_inplace(&[DOC2], ".a |= . + 1", &["# head0\na: &x 2 # c1\nb: *x\nl: [1, 2] # lc\ns: \"hi\"\nt: !!str 5\n---\n# head1\na: &y 3 # c2\nb: *y\nl: [3, 4] # lc2\ns: 'yo'\nt: !tag 6\n"])?;
    for (doc, filter) in [
        ("a:\n  x: &k 1\n  y: *k\n---\na: [1, 2]\n", "explode(.a.x)"),
        ("a: 1\n---\n1\n", "to_entries"),
        ("a: [1, 2]\nl: [3, 4]\n", ".a.x = .l"),
        ("a: 1\n---\na: \"bad\"\n", ".a |= . - 1"),
        (
            "a:\n  - c: 1 # keep\n",
            ".a[] | .c line_comment = error(\"x\")",
        ),
    ] {
        let files = make_files(&[doc])?;
        let path = files[0].path();
        for flags in [&["ea"][..], &["ea", "-i"][..]] {
            let (out, _, code) = run_yq_files(filter, &[path], flags)?;
            assert_eq!(out, "", "stdout on error for `{flags:?} {filter}`");
            assert_ne!(code, 0, "exit code on error for `{flags:?} {filter}`");
        }
        assert_eq!(
            std::fs::read_to_string(path)?,
            doc,
            "file modified by `{filter}`"
        );
    }
    let bad = make_files(&["a: &x 1\nb: *x\n", "a: [1, 2\n"])?;
    let paths: Vec<&std::path::Path> = bad.iter().map(NamedTempFile::path).collect();
    for filter in ["explode(.)", "to_entries", ".a = .b"] {
        let (out, _, code) = run_yq_files(filter, &paths, &["ea", "--validate"])?;
        assert_eq!(out, "", "stdout on --validate failure for `{filter}`");
        assert_ne!(code, 0, "exit code on --validate failure for `{filter}`");
    }
    Ok(())
}
