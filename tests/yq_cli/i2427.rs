//! #2427: `--eval-all` reads the whole document list the way yq's `reduceOperator` does, so
//! `SRC as $x ireduce (INIT; UPDATE)` folds every document of every file -- `. as $item ireduce
//! ({}; . * $item)` is yq's own recipe for merging several files -- and an empty `{}` is one
//! mapping, not one per document. Every row is `yq ea -o=json -I0 FILTER f1 f2 f3` captured from
//! yq v4.53.3; the files are [`FILES`]. `docs/compliance/yq/limitations.md` records where
//! succinctly answers differently.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_files;

/// Three files, four documents: the first file holds two.
const FILES: [&str; 3] = [
    "a: 1\nb: {x: 1}\n---\nd: 4\n",
    "b: {y: 2}\nc: [1, 2]\n",
    "c: [3]\na: 9\n",
];

/// (filter, stdout), each the same as yq v4.53.3's with exit code 0.
const ROWS: &[(&str, &str)] = &[
    (
        ". as $item ireduce ({}; . * $item)",
        "{\"a\":9,\"b\":{\"x\":1,\"y\":2},\"d\":4,\"c\":[3]}\n",
    ),
    (
        ". as $item ireduce ({}; . *+ $item)",
        "{\"a\":9,\"b\":{\"x\":1,\"y\":2},\"d\":4,\"c\":[1,2,3]}\n",
    ),
    (
        ". as $item ireduce ({}; . *d $item)",
        "{\"a\":9,\"b\":{\"x\":1,\"y\":2},\"d\":4,\"c\":[3,2]}\n",
    ),
    (
        ". as $item ireduce ({}; . + $item)",
        "{\"a\":9,\"b\":{\"y\":2},\"d\":4,\"c\":[3]}\n",
    ),
    (". as $item ireduce ({}; . * $item) | .a", "9\n"),
    (
        ". as $item ireduce ({}; . * $item) | keys",
        "[\"a\",\"b\",\"d\",\"c\"]\n",
    ),
    (". as $i ireduce (0; . + 1)", "4\n4\n4\n4\n"),
    (". as $i ireduce ({}; .z = $i.a)", "{\"z\":9}\n"),
    (
        ". as $i ireduce ({\"k\": 0}; .k += $i.a)",
        "{\"k\":10}\n{\"k\":10}\n{\"k\":10}\n{\"k\":10}\n",
    ),
    (
        ". as $i ireduce ([]; . + [$i | keys | length])",
        "[2,1,2,2]\n",
    ),
    (". as $i ireduce (.a; . + 1)", "5\n4\n4\n13\n"),
    (".a as $i ireduce (0; . + 1)", "4\n4\n4\n4\n"),
    (".[] as $i ireduce (0; . + 1)", "7\n7\n7\n7\n"),
    (
        ". as $i ireduce ({}; . * $i) | [.]",
        "[{\"a\":9,\"b\":{\"x\":1,\"y\":2},\"d\":4,\"c\":[3]}]\n",
    ),
    ("[. as $i ireduce (0; . + 1)]", "[1,1,1,1]\n"),
    (
        "(. as $i ireduce (0; . + 1)) | . + 100",
        "104\n104\n104\n104\n",
    ),
    (
        "select(fi == 0) | . as $i ireduce ({}; . * $i)",
        "{\"a\":1,\"b\":{\"x\":1},\"d\":4}\n",
    ),
    (
        ". as $i ireduce ([]; . + [$i | document_index])",
        "[0,1,0,0]\n",
    ),
    (". as $i ireduce ([]; . + [$i | file_index])", "[0,0,1,2]\n"),
    (
        ". as $i ireduce ({}; .[$i | document_index | tostring] = $i.a)",
        "{\"0\":9,\"1\":null}\n",
    ),
    (". as $i ireduce ([]; . + [$i | path])", "[[],[],[],[]]\n"),
    (". as $i ireduce ([]; . + [$i | line])", "[1,4,1,1]\n"),
    ("{}", "{}\n"),
    ("{} | length", "0\n"),
    (". | {}", "{}\n"),
    ("{}, {}", "{}\n{}\n"),
    ("({}, 1)", "{}\n1\n1\n1\n1\n"),
    ("{} * {}", "{}\n"),
    (
        "{} + {\"k\": 1}",
        "{\"k\":1}\n{\"k\":1}\n{\"k\":1}\n{\"k\":1}\n",
    ),
    ("{\"k\": 0}", "{\"k\":0}\n{\"k\":0}\n{\"k\":0}\n{\"k\":0}\n"),
    ("{} | [.]", "[{}]\n"),
    ("[.] | {}", "{}\n"),
    (". as $x | {}", "{}\n{}\n{}\n{}\n"),
    ("select(.a > 1) | {}", "{}\n"),
    (".zz as $i ireduce ({}; . * $i)", "{}\n"),
    (".zz[] as $i ireduce (0; . + 1)", "0\n0\n0\n0\n"),
    ("select(fi == 9) | . as $i ireduce ({}; . * $i)", "{}\n"),
];

fn files() -> Result<Vec<NamedTempFile>> {
    FILES
        .iter()
        .map(|text| {
            let mut file = NamedTempFile::new()?;
            write!(file, "{text}")?;
            Ok(file)
        })
        .collect()
}

#[test]
fn every_row_matches_yq_2427() -> Result<()> {
    let files = files()?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) =
            run_yq_files(filter, &paths, &["--eval-all", "-o", "json", "-I0"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(&stdout, expected, "{filter}");
    }
    Ok(())
}

/// An error in UPDATE ends the run with no output, as yq's does.
#[test]
fn an_error_in_the_update_prints_nothing_2427() -> Result<()> {
    let files = files()?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    let (stdout, stderr, code) = run_yq_files(
        ". as $i ireduce ({}; error(\"boom\"))",
        &paths,
        &["--eval-all", "-o", "json", "-I0"],
    )?;
    assert_ne!(code, 0);
    assert_eq!(stdout, "");
    assert!(stderr.contains("boom"), "{stderr}");
    Ok(())
}

/// The merge recipe over YAML output, as the documentation shows it, keeps every key of every
/// file; yq's flow style (`b: {x: 1, y: 2}`) is the presentation gap #2651 records.
#[test]
fn the_documented_merge_recipe_merges_every_file_2427() -> Result<()> {
    let files = files()?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    let (stdout, stderr, code) = run_yq_files(
        ". as $item ireduce ({}; . * $item)",
        &paths,
        &["--eval-all"],
    )?;
    assert_eq!(code, 0, "{stderr}");
    let json = run_yq_files(
        ". as $item ireduce ({}; . * $item)",
        &paths,
        &["--eval-all", "-o", "json", "-I0"],
    )?
    .0;
    assert_eq!(
        json,
        "{\"a\":9,\"b\":{\"x\":1,\"y\":2},\"d\":4,\"c\":[3]}\n"
    );
    assert!(stdout.contains("a: 9"), "{stdout}");
    Ok(())
}

/// A destructuring loop pattern is succinctly's own (`--jq-extensions`; yq has none), and folds
/// the same document list: two documents give two seeds, each folding both.
#[test]
fn a_destructuring_pattern_folds_the_document_list_2427() -> Result<()> {
    let (stdout, stderr, code) = crate::run_yq_stdin_with_stderr(
        ". as [$a] ireduce (0; . + $a)",
        "[1, 2]\n---\n[3]\n",
        &["--eval-all", "--jq-extensions", "-o", "json", "-I0"],
    )?;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "4\n4\n");
    Ok(())
}

/// The fixtures of the `---` rows below, by name, each written to a file with the name's extension.
const SEPARATOR_FILES: &[(&str, &str, &str)] = &[
    ("x1", ".yaml", "x: 1\n"),
    ("x2", ".yaml", "x: 2\n"),
    (
        "m3",
        ".yaml",
        "a: 1\nb: x\n---\na: 5\nb: y\n---\na: 7\nb: z\n",
    ),
    ("f1", ".yaml", "a: 1\nname: first\n"),
    ("f2", ".yaml", "b: 2\nname: second\n"),
    ("n", ".yaml", "p: {b: 1, a: 2}\nq: {d: 1, c: 2}\n"),
    ("j", ".json", "{\"a\": 1, \"b\": 2}\n"),
];

/// (files, flags, filter, stdout): `yq FLAGS FILTER FILES` captured from yq v4.53.3, exit code 0.
///
/// yq writes `---` before a result whose document index differs from the previous result's, or
/// whose file index differs from the *first printed* result's (`printer.go` never updates
/// `previousFileIndex`). A filter whose every result is a node of its own document therefore
/// separates every result of a later file, not only each document's first: `.x, .x` over two
/// files is `1`, `1`, `---`, `2`, `---`, `2`. The last rows hold the cases that print no
/// `---` at all (`-N`, `-o=json`, `-o=props`, fresh results, one file printing).
#[rustfmt::skip]
const SEPARATOR_ROWS: &[(&[&str], &[&str], &str, &str)] = &[
    (&["x1", "x2"], &[], ".x, .x", "1\n1\n---\n2\n---\n2\n"),
    (&["x1", "x2"], &[], ".x, .x, .x", "1\n1\n1\n---\n2\n---\n2\n---\n2\n"),
    (&["x1", "m3"], &[], ".a, .a", "null\nnull\n---\n1\n---\n1\n---\n5\n---\n5\n---\n7\n---\n7\n"),
    (&["x1", "m3"], &[], ".[]", "1\n---\n1\n---\nx\n---\n5\n---\ny\n---\n7\n---\nz\n"),
    (&["m3", "x1"], &[], ".a, .a", "1\n1\n---\n5\n5\n---\n7\n7\n---\nnull\n---\nnull\n"),
    (&["m3", "x1"], &[], ".[]", "1\nx\n---\n5\ny\n---\n7\nz\n---\n1\n"),
    (&["x1", "m3"], &[], ".a, .b", "null\nnull\n---\n1\n---\nx\n---\n5\n---\ny\n---\n7\n---\nz\n"),
    (&["x1", "m3"], &[], "(., .) | del(.a)", "x: 1\n---\nb: x\n---\nb: y\n---\nb: z\n"),
    (&["x1", "m3"], &[], "(., .) | .k = 1", "x: 1\nk: 1\n---\na: 1\nb: x\nk: 1\n---\na: 5\nb: y\nk: 1\n---\na: 7\nb: z\nk: 1\n"),
    (&["x1", "m3"], &[], "(., .) | sort_keys(.)", "x: 1\n---\na: 1\nb: x\n---\na: 5\nb: y\n---\na: 7\nb: z\n"),
    (&["x1", "m3"], &[], ".[] | select(true)", "1\n---\n1\n---\nx\n---\n5\n---\ny\n---\n7\n---\nz\n"),
    (&["x1", "m3"], &[], "\"s\", \"t\"", "s\nt\ns\nt\ns\nt\ns\nt\n"),
    (&["x2", "x1", "x2"], &[], ".x, .x", "2\n2\n---\n1\n---\n1\n---\n2\n---\n2\n"),
    (&["x1", "x2"], &[], ".y, .x", "null\n1\n---\nnull\n---\n2\n"),
    (&["x1", "m3"], &["-o=json"], ".a, .a", "null\nnull\n1\n1\n5\n5\n7\n7\n"),
    (&["x1", "m3"], &["-N"], ".a, .a", "null\nnull\n1\n1\n5\n5\n7\n7\n"),
    (&["x1", "m3"], &["-0"], ".a, .a", "null\0null\0---\n1\0---\n1\0---\n5\0---\n5\0---\n7\0---\n7\0"),
    (&["x1", "m3"], &[], ".a | (., .)", "null\n---\n1\n---\n5\n---\n7\n"),
    (&["x1", "m3"], &[], "[.a, .b] | .[]", "null\nnull\n1\nx\n5\ny\n7\nz\n"),
    (&["f1", "f2"], &[], ".name, .name", "first\nfirst\n---\nsecond\n---\nsecond\n"),
    (&["x1", "n"], &[], ".[] | sort_keys(.)", "1\n---\n{a: 2, b: 1}\n---\n{c: 2, d: 1}\n"),
    (&["x1", "n"], &[], ".[] | del(.b)", "1\n---\n{a: 2}\n---\n{d: 1, c: 2}\n"),
    (&["x1", "n"], &[], ".[] | .z = 1", "1\n---\n{b: 1, a: 2, z: 1}\n---\n{d: 1, c: 2, z: 1}\n"),
    (&["x1", "n"], &["-0"], ".p, .q", "null\0null\0---\n{b: 1, a: 2}\0---\n{d: 1, c: 2}\0"),
    (&["x1", "j"], &[], ".[]", "1\n---\n1\n---\n2\n"),
    (&["x1", "j"], &["-P"], ".a, .b", "null\nnull\n---\n1\n---\n2\n"),
    (&["x1", "n"], &[], ".p, .q | .", "null\nnull\n---\n{b: 1, a: 2}\n---\n{d: 1, c: 2}\n"),
    (&["x1", "n"], &[], ".[] | .[]", "1\n2\n1\n2\n"),
    (&["x1", "n"], &[], ".[] as $v | $v", "1\n---\n{b: 1, a: 2}\n---\n{d: 1, c: 2}\n"),
    (&["x1", "n"], &[], "(.p, .q) | select(has(\"a\"))", "{b: 1, a: 2}\n"),
    (&["x1", "n"], &["-o=props"], ".p, .q", "null\nnull\nb = 1\na = 2\nd = 1\nc = 2\n"),
    (&["x1", "x2", "x2"], &[], "select(.x == 2) | (.x, .x)", "2\n2\n---\n2\n---\n2\n"),
    (&["x1", "x2", "x2"], &["-P"], "select(.x == 2) | (.x, .x)", "2\n2\n---\n2\n---\n2\n"),
    (&["x1", "m3"], &["-P"], ".a, .a", "null\nnull\n---\n1\n---\n1\n---\n5\n---\n5\n---\n7\n---\n7\n"),
];

fn separator_fixtures() -> Result<Vec<(&'static str, tempfile::NamedTempFile)>> {
    SEPARATOR_FILES
        .iter()
        .map(|(name, suffix, body)| {
            let mut file = tempfile::Builder::new().suffix(suffix).tempfile()?;
            write!(file, "{body}")?;
            Ok((*name, file))
        })
        .collect()
}

#[test]
fn every_result_of_a_later_file_is_separated_2427() -> Result<()> {
    let fixtures = separator_fixtures()?;
    let path = |name: &str| {
        fixtures
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, file)| file.path())
            .expect("fixture")
    };
    for (names, flags, filter, expected) in SEPARATOR_ROWS {
        let paths: Vec<&std::path::Path> = names.iter().map(|name| path(name)).collect();
        let (stdout, stderr, code) = run_yq_files(filter, &paths, flags)?;
        assert_eq!(code, 0, "{names:?} {flags:?} {filter}: {stderr}");
        assert_eq!(&stdout, expected, "{names:?} {flags:?} {filter}");
    }
    Ok(())
}

/// A filter whose results are not all their document's own nodes keeps the separator before each
/// document's first result only, as before: where yq's separators depend on each result's origin
/// (`.a, "x"` separates the literal from the second document on) is left to ADR-0030 P3b, and
/// `docs/compliance/yq/limitations.md` records it. yq prints
/// `null`, `x`, `---`, `1`, `x`, `---`, `5`, `---`, `x`, `---`, `7`, `---`, `x`.
#[test]
fn a_filter_of_mixed_results_keeps_one_separator_per_document_2427() -> Result<()> {
    let fixtures = separator_fixtures()?;
    let paths: Vec<&std::path::Path> = ["x1", "m3"]
        .iter()
        .map(|name| {
            fixtures
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, file)| file.path())
                .expect("fixture")
        })
        .collect();
    let (stdout, stderr, code) = run_yq_files(".a, \"x\"", &paths, &[])?;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "null\nx\n---\n1\nx\n---\n5\nx\n---\n7\nx\n");
    Ok(())
}

/// With colors, each result's `---` comes after the text the colorizer still holds for the
/// earlier results of the same render (review of #2427): `-C '.[]'` printed two separators in a
/// row ahead of the first two values. Compared with yq v4.53.3's text with the color codes taken
/// out, since the codes themselves are not yq's.
#[test]
fn a_colored_render_separates_each_result_in_order_2427() -> Result<()> {
    let fixtures = separator_fixtures()?;
    let path = |name: &str| {
        fixtures
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, file)| file.path())
            .expect("fixture")
    };
    let strip = |text: &str| {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    };
    for (flags, expected) in [
        (
            &["-C"][..],
            "1\n---\n1\n---\nx\n---\n5\n---\ny\n---\n7\n---\nz\n",
        ),
        (
            &["-C", "-0"][..],
            "1\0---\n1\0---\nx\0---\n5\0---\ny\0---\n7\0---\nz\0",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_files(".[]", &[path("x1"), path("m3")], flags)?;
        assert_eq!(code, 0, "{flags:?}: {stderr}");
        assert_eq!(strip(&stdout), expected, "{flags:?}");
    }
    Ok(())
}
