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

/// Fixtures for the per-result rows below: `cm` has comments, an anchor and quoting, `em` holds
/// an empty sequence and mapping, `lz` a document whose `map(.a.b)` fails while it drains (#8522),
/// and `ta` takes a write, whose root `length` replaces.
const ORIGIN_FILES: &[(&str, &str)] = &[
    ("x1", "x: 1\n"),
    ("x2", "x: 2\n"),
    ("m3", "a: 1\nb: x\n---\na: 5\nb: y\n---\na: 7\nb: z\n"),
    ("l3", "l: [1, 2]\n---\nl: [3]\n---\nl: []\n"),
    ("a2d", "a: [1, 2]\n---\na: [5, 6]\n"),
    (
        "cm",
        "# head\na: 1 # one\nb: &k {p: 1}\nc: *k\n---\n# second\na: 5\nb: \"q\"\nc: [1, 2]\n",
    ),
    ("em", "- a: {b: 1}\n---\n[]\n---\n{}\n---\n5\n"),
    ("lz", "- a: {b: 1}\n---\n- a: [1, 2]\n"),
    ("ta", "a: 1\n---\na: 2\n"),
    (
        "op",
        "name: n0\nopt: x\n---\nname: n1\n---\nname: n2\nopt: z\n",
    ),
];

/// (files, flags, filter, stdout, exit code): `yq FLAGS FILTER FILES` captured from yq v4.53.3.
///
/// A filter whose results may or may not be nodes of their document (ADR-0030 P3b): each result
/// is separated by its own document and file, as yq's printer reads them, so `.a, "x"` puts the
/// literal (document 0) apart from the second document's `5`. `--eval-all` separates its one list
/// of results the same way. A failure prints nothing of its document (#2392), a lazy `map` that
/// fails while draining included (#8522), and `-e` reads the results as before.
#[rustfmt::skip]
/// Files, flags, filter, expected stdout and exit code.
type OriginRow = (&'static [&'static str], &'static [&'static str], &'static str, &'static str, i32);

const ORIGIN_ROWS: &[OriginRow] = &[
    (&["m3"], &[], ".zz // 9", "9\n9\n9\n", 0),
    (&["m3"], &[], ".z // \"x\"", "x\nx\nx\n", 0),
    (&["m3"], &[], ".z + 1", "1\n1\n1\n", 0),
    (&["m3"], &[], "del(.a) | head_comment", "\n\n\n", 0),
    (
        &["m3"],
        &[],
        ".a, \"x\"",
        "1\nx\n---\n5\n---\nx\n---\n7\n---\nx\n",
        0,
    ),
    (
        &["m3"],
        &[],
        ".a, head_comment",
        "1\n\n---\n5\n---\n\n---\n7\n---\n\n",
        0,
    ),
    (
        &["m3"],
        &[],
        ".. | alias",
        "\n1\nx\n\n---\n5\ny\n---\n\n---\n7\nz\n",
        0,
    ),
    (&["l3"], &[], ".l | map(.) | length", "2\n1\n---\n0\n", 0),
    (&["l3"], &[], ".l | map(.)", "[1, 2]\n[3]\n---\n[]\n", 0),
    (
        &["x1", "m3"],
        &[],
        "(.a, \"x\")",
        "null\nx\n---\n1\nx\n---\n5\n---\nx\n---\n7\n---\nx\n",
        0,
    ),
    (&["x1", "m3"], &[], ".zz // 9", "9\n9\n9\n9\n", 0),
    (&["x1", "x2"], &[], ".x, 1", "1\n1\n---\n2\n1\n", 0),
    (&["m3"], &[], ".a // \"d\"", "1\n---\n5\n---\n7\n", 0),
    (
        &["m3"],
        &[],
        ".. | select(tag == \"!!int\")",
        "1\n---\n5\n---\n7\n",
        0,
    ),
    (
        &["m3"],
        &["ea"],
        ".a + 1",
        "2\n2\n2\n---\n6\n6\n6\n---\n8\n8\n8\n",
        0,
    ),
    (
        &["a2d"],
        &["ea"],
        ".a | .[] | . + 1",
        "2\n3\n---\n6\n7\n",
        0,
    ),
    (
        &["x1", "x2"],
        &["ea"],
        ".x, .x",
        "1\n---\n2\n1\n---\n2\n",
        0,
    ),
    (
        &["x1", "x2"],
        &["ea"],
        ".x + 1",
        "2\n2\n---\n3\n---\n3\n",
        0,
    ),
    (
        &["m3"],
        &["ea"],
        ".a, .a",
        "1\n---\n5\n---\n7\n---\n1\n---\n5\n---\n7\n",
        0,
    ),
    (
        &["x1", "m3"],
        &["-0"],
        ".a, \"x\"",
        "null\0x\0---\n1\0x\0---\n5\0---\nx\0---\n7\0---\nx\0",
        0,
    ),
    (
        &["x1", "m3"],
        &["-C"],
        ".a, \"x\"",
        "null\nx\n---\n1\nx\n---\n5\n---\nx\n---\n7\n---\nx\n",
        0,
    ),
    (
        &["x1", "m3"],
        &["-P"],
        ".a, \"x\"",
        "null\nx\n---\n1\nx\n---\n5\n---\nx\n---\n7\n---\nx\n",
        0,
    ),
    (
        &["x1", "m3"],
        &["-N"],
        ".a, \"x\"",
        "null\nx\n1\nx\n5\nx\n7\nx\n",
        0,
    ),
    (
        &["x1", "m3"],
        &["-o=json"],
        ".a, \"x\"",
        "null\n\"x\"\n1\n\"x\"\n5\n\"x\"\n7\n\"x\"\n",
        0,
    ),
    (
        &["m3"],
        &["ea", "-0"],
        ".a + 1",
        "2\x002\x002\0---\n6\x006\x006\0---\n8\x008\x008\0",
        0,
    ),
    (&["cm"], &[], ".a, \"x\"", "1\nx\n---\n5\n---\nx\n", 0),
    (
        &["cm"],
        &[],
        "(.b, \"x\")",
        "&k {p: 1}\nx\n---\nq\n---\nx\n",
        0,
    ),
    (&["cm"], &[], ".b // \"d\"", "&k {p: 1}\n---\nq\n", 0),
    (
        &["cm"],
        &[],
        ".. | alias",
        "\n1\n\n1\nk\n\n---\n5\nq\n\n1\n2\n",
        0,
    ),
    (
        &["cm", "m3"],
        &[],
        ".b, 1",
        "&k {p: 1}\n1\n---\nq\n---\n1\n---\nx\n1\n---\ny\n---\n1\n---\nz\n---\n1\n",
        0,
    ),
    (&["cm"], &[], ".c | map(.)", "- 1\n[1, 2]\n", 0),
    (&["op"], &[], ".opt // \"d\"", "x\nd\n---\nz\n", 0),
    (&["op"], &["-e"], ".opt // \"d\"", "x\nd\n---\nz\n", 0),
    (&["op"], &["-e"], ".opt // false", "x\nfalse\n---\nz\n", 0),
    (
        &["op"],
        &["-e"],
        ".missing, false",
        "null\nfalse\n---\nnull\n---\nfalse\n---\nnull\n---\nfalse\n",
        1,
    ),
    (
        &["em"],
        &[],
        "map(.)",
        "- a: {b: 1}\n---\n[]\n---\n{}\n---\n5\n",
        0,
    ),
    (&["em"], &[], "map(.) | length", "1\n0\n0\n1\n", 0),
    (
        &["em"],
        &[],
        "map(.a.b)",
        "- 1\n---\n[]\n---\n{}\n---\n5\n",
        0,
    ),
    (&["op"], &[], ".name, \"x\", error(\"boom\")", "", 1),
    (
        &["op"],
        &[],
        "select(.opt) | (.name, \"x\")",
        "n0\nx\nx\n---\nn2\n---\nx\n",
        0,
    ),
    (&["lz"], &[], "\"x\", map(.a.b)", "x\n- 1\n", 1),
    (&["lz"], &[], "map(.a.b), \"x\"", "- 1\nx\n", 1),
    (&["lz"], &["-0"], "\"x\", map(.a.b)", "x\0- 1\0", 1),
    (
        &["lz"],
        &["-C"],
        "\"x\", map(.a.b)",
        "x\n-\u{1b}[95m 1\u{1b}[0m\n",
        1,
    ),
    (&["ta"], &[], ".a = 1 | length", "1\n1\n", 0),
    (&["ta"], &[], "del(.x) | length", "1\n1\n", 0),
    (
        &["ta"],
        &[],
        "sort_keys(.) | (length, .a)",
        "1\n1\n1\n---\n2\n",
        0,
    ),
    (&["em"], &[], "map(.) | document_index", "0\n1\n2\n3\n", 0),
];

#[test]
fn each_result_is_separated_by_its_own_origin_2427() -> Result<()> {
    let fixtures: Vec<(&str, NamedTempFile)> = ORIGIN_FILES
        .iter()
        .map(|(name, body)| {
            let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
            write!(file, "{body}")?;
            Ok((*name, file))
        })
        .collect::<Result<_>>()?;
    let path = |name: &str| {
        fixtures
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, file)| file.path())
            .expect("fixture")
    };
    for (names, flags, filter, expected, code) in ORIGIN_ROWS {
        let paths: Vec<&std::path::Path> = names.iter().map(|name| path(name)).collect();
        let (stdout, stderr, status) = run_yq_files(filter, &paths, flags)?;
        assert_eq!(
            (stdout.as_str(), status),
            (*expected, *code),
            "{names:?} {flags:?} {filter}: {stderr}"
        );
    }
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

/// Runs each `(files, filter, stdout, exit code)` row over the named fixtures.
fn run_origin_rows(files: &[(&str, &str)], rows: &[(&[&str], &str, &str, i32)]) -> Result<()> {
    let fixtures: Vec<(&str, NamedTempFile)> = files
        .iter()
        .map(|(name, body)| {
            let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
            write!(file, "{body}")?;
            Ok((*name, file))
        })
        .collect::<Result<_>>()?;
    for (names, filter, expected, code) in rows {
        let paths: Vec<&std::path::Path> = names
            .iter()
            .map(|name| {
                fixtures
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, file)| file.path())
                    .expect("fixture")
            })
            .collect();
        let (stdout, stderr, status) = run_yq_files(filter, &paths, &[])?;
        assert_eq!(
            (stdout.as_str(), status),
            (*expected, *code),
            "{names:?} {filter}: {stderr}"
        );
    }
    Ok(())
}

/// The two ADR-0030 P3a origin rules the per-result separator made visible, each captured from yq
/// v4.53.3 (main printed `0`, `---`, `0`, ... and `2`, `---`, `1`, ... for these):
///
/// - `map` over an empty container answers the container itself (yq's `mapOperator` copies a
///   candidate with nothing to splat), so the result keeps its document: `[]` and `{}` read their
///   own `document_index`, and an empty root is not separated from a later document's;
/// - a stage that returns the node it is given (`sort_keys`, `del`, an assignment) at a document's
///   root leaves a root, whose replacement (`length`) has no parent and so document 0: no `---`.
#[test]
fn the_p3a_rules_keep_the_node_or_the_root_2427() -> Result<()> {
    run_origin_rows(
        &[
            ("kp", "a: 1\nb: 2\n---\na: 3\n---\n[1]\n"),
            ("em", "- a: {b: 1}\n---\n[]\n---\n{}\n---\n5\n"),
        ],
        &[
            (&["em"], "map(.) | document_index", "0\n1\n2\n3\n", 0),
            (&["em"], "map_values(.) | document_index", "0\n1\n2\n3\n", 0),
            (&["kp"], "map(.)", "- 1\n- 2\n- 3\n[1]\n", 0),
            (&["kp"], "sort_keys(.) | length", "2\n1\n1\n", 0),
            (&["kp"], "del(.b) | length", "1\n1\n", 1),
        ],
    )
}

/// Origins that depend on the data are read from each result, and a top-level comma whose branches'
/// origins follow from their text is separated without it; all captured from yq v4.53.3.
/// `.score + 1` takes `.score`'s document, but the fresh `1`'s where `.score` is null; `.opt // "d"`
/// is the document's node or the fresh literal; `"x"` is document 0 and file 0 in every file.
#[test]
fn data_dependent_and_classified_comma_origins_2427() -> Result<()> {
    run_origin_rows(
        &[
            ("n", "score: 1\n---\nx: 2\n---\nx: 3\n---\nscore: 4\n"),
            (
                "s",
                "score: 1\nopt: o\n---\nscore: 2\n---\nscore: 3\nopt: p\n---\nscore: 4\n---\nscore: 5\n",
            ),
            ("f1", "a: 1\n---\na: 2\n"),
            ("f2", "a: 3\n---\na: 4\n"),
        ],
        &[
            (&["n"], ".score + 1", "2\n1\n1\n---\n5\n", 0),
            (
                &["n"],
                ".score, \"x\"",
                "1\nx\n---\nnull\n---\nx\n---\nnull\n---\nx\n---\n4\n---\nx\n",
                0,
            ),
            (&["s"], ".opt // \"d\"", "o\nd\n---\np\n---\nd\nd\n", 0),
            (
                &["f1", "f2"],
                ".a, \"x\"",
                "1\nx\n---\n2\n---\nx\n---\n3\nx\n---\n4\n---\nx\n",
                0,
            ),
            (
                &["f1", "f2"],
                "\"x\", .a, (.a + 1)",
                "x\n1\n2\nx\n---\n2\n3\n---\nx\n---\n3\n---\n4\nx\n---\n4\n---\n5\n",
                0,
            ),
        ],
    )
}

/// Fixtures for the `Partial + Halt` per-result-origin rows below (#8940, #2427).
const PARTIAL_HALT_FILES: &[(&str, &str)] = &[
    ("x1", "x: 1\n"),
    ("m3", "a: 1\nb: x\n---\na: 5\nb: y\n---\na: 7\nb: z\n"),
    (
        "mlb",
        "a: 1\nl:\n  - 1\n---\na: 5\nl: []\n---\na: 7\nl:\n  - 3\n",
    ),
    (
        "mlb2",
        "a: 1\nl:\n  - 1\n---\na: 5\nl:\n  - 2\n---\na: 7\nl:\n  - 3\n",
    ),
];

/// `Partial + Halt` on the M2, DOM, and `--eval-all` per-result-origin routes (#8940, #2427).
///
/// `halt` and `halt_error` are `--jq-extensions` (yq v4.53.3 rejects them at lex time), so each
/// row pins that the partial prefix emitted before the halt carries the exact `---` separators
/// captured from yq v4.53.3 for the corresponding non-halting filter, stops evaluating later
/// documents and files, and exits with the halt's code.
#[rustfmt::skip]
const PARTIAL_HALT_ROWS: &[OriginRow] = &[
    // M2 route (`(.l | map(.)), (.a | select(...))` is M2-streamable and per-result-origin):
    // doc 1 empty `map(.)` keeps doc 1 (`---` before `[]`), non-empty `map(.)` is fresh (no `---`).
    (
        &["mlb"],
        &["--jq-extensions"],
        "(.l | map(.)), (.a | select(if . == 5 then halt_error(3) else true end))",
        "- 1\n1\n---\n[]\n",
        3,
    ),
    (
        &["mlb"],
        &["--jq-extensions"],
        "(.l | map(.)), (.a | select(if . == 5 then halt else true end))",
        "- 1\n1\n---\n[]\n",
        0,
    ),
    (
        &["mlb2"],
        &["--jq-extensions"],
        "(.l | map(.)), (.a | select(if . == 5 then halt_error(3) else true end))",
        "- 1\n1\n- 2\n",
        3,
    ),
    (
        &["mlb2", "mlb"],
        &["--jq-extensions"],
        "(.l | map(.)), (.a | select(if (file_index == 1) and (. == 5) then halt_error(3) else true end))",
        "- 1\n1\n- 2\n---\n5\n---\n- 3\n---\n7\n---\n- 1\n---\n1\n---\n[]\n",
        3,
    ),
    (
        &["mlb2"],
        &["--jq-extensions"],
        "(.l | map(.)), (.l | map(select(if . == 2 then halt_error(3) else true end)))",
        "- 1\n- 1\n- 2\n",
        3,
    ),
    // DOM route: `-P` forces the same M2 filters onto DOM; literals/`if` take DOM directly
    // (both `generic_results_with_origins` and `dom_branch_origins` + `Partial` inside a branch).
    (
        &["mlb"],
        &["--jq-extensions", "-P"],
        "(.l | map(.)), (.a | select(if . == 5 then halt_error(3) else true end))",
        "- 1\n1\n---\n[]\n",
        3,
    ),
    (
        &["mlb2"],
        &["--jq-extensions", "-P"],
        "(.l | map(.)), (.a | select(if . == 5 then halt_error(3) else true end))",
        "- 1\n1\n- 2\n",
        3,
    ),
    (
        &["mlb2", "mlb"],
        &["--jq-extensions", "-P"],
        "(.l | map(.)), (.a | select(if (file_index == 1) and (. == 5) then halt_error(3) else true end))",
        "- 1\n1\n- 2\n---\n5\n---\n- 3\n---\n7\n---\n- 1\n---\n1\n---\n[]\n",
        3,
    ),
    (
        &["m3"],
        &["--jq-extensions"],
        ".a, \"x\", if .a == 5 then halt_error(3) else empty end",
        "1\nx\n---\n5\n---\nx\n",
        3,
    ),
    (
        &["m3"],
        &["--jq-extensions"],
        ".a, \"x\", if .a == 5 then halt else empty end",
        "1\nx\n---\n5\n---\nx\n",
        0,
    ),
    (
        &["x1", "m3"],
        &["--jq-extensions"],
        ".a, \"x\", if .a == 5 then halt_error(3) else empty end",
        "null\nx\n---\n1\nx\n---\n5\n---\nx\n",
        3,
    ),
    (
        &["x1", "m3"],
        &["--jq-extensions", "-0"],
        ".a, \"x\", if .a == 5 then halt_error(3) else empty end",
        "null\0x\0---\n1\0x\0---\n5\0---\nx\0",
        3,
    ),
    (
        &["m3"],
        &["--jq-extensions"],
        ".a, \"x\", (.[] | select(if . == \"y\" then halt_error(3) else true end))",
        "1\nx\n1\nx\n---\n5\n---\nx\n---\n5\n",
        3,
    ),
    (
        &["mlb2"],
        &["--jq-extensions"],
        ".a, (.l | map(select(if . == 2 then halt_error(3) else true end)))",
        "1\n- 1\n---\n5\n",
        3,
    ),
    // `--eval-all` route: `Partial(prefix, Halt)` preserves per-result origins across multi-doc
    // and multi-file streams, keeping consecutive same-origin results unseparated.
    (
        &["m3"],
        &["ea", "--jq-extensions"],
        "(.a, .b) | if . == \"y\" then halt_error(3) else . end",
        "1\n---\n5\n---\n7\n---\nx\n",
        3,
    ),
    (
        &["m3"],
        &["ea", "--jq-extensions"],
        "(.a, \"x\") | if . == 7 then halt else . end",
        "1\n---\n5\n",
        0,
    ),
    (
        &["m3"],
        &["ea", "--jq-extensions"],
        "(\"x\", .a) | if . == 7 then halt_error(3) else . end",
        "x\nx\nx\n1\n---\n5\n",
        3,
    ),
    (
        &["x1", "m3"],
        &["ea", "--jq-extensions"],
        "(\"x\", .a) | if . == 7 then halt_error(3) else . end",
        "x\nx\nx\nx\nnull\n---\n1\n---\n5\n",
        3,
    ),
    (
        &["x1", "m3"],
        &["ea", "--jq-extensions"],
        "(.a, .b) | if . == \"y\" then halt_error(3) else . end",
        "null\n---\n1\n---\n5\n---\n7\n---\nnull\n---\nx\n",
        3,
    ),
    (
        &["x1", "m3"],
        &["ea", "--jq-extensions", "-0"],
        "(.a, .b) | if . == \"y\" then halt_error(3) else . end",
        "null\0---\n1\0---\n5\0---\n7\0---\nnull\0---\nx\0",
        3,
    ),
    (
        &["m3"],
        &["ea", "--jq-extensions"],
        "(.a + 1) | if . == 8 then halt_error(3) else . end",
        "2\n2\n2\n---\n6\n6\n6\n",
        3,
    ),
];

#[test]
fn partial_halt_separates_each_result_by_its_own_origin_8940() -> Result<()> {
    let fixtures: Vec<(&str, NamedTempFile)> = PARTIAL_HALT_FILES
        .iter()
        .map(|(name, body)| {
            let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
            write!(file, "{body}")?;
            Ok((*name, file))
        })
        .collect::<Result<_>>()?;
    let path = |name: &str| {
        fixtures
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, file)| file.path())
            .expect("fixture")
    };
    for (names, flags, filter, expected, code) in PARTIAL_HALT_ROWS {
        let paths: Vec<&std::path::Path> = names.iter().map(|name| path(name)).collect();
        let (stdout, stderr, status) = run_yq_files(filter, &paths, flags)?;
        assert_eq!(
            (stdout.as_str(), status),
            (*expected, *code),
            "{names:?} {flags:?} {filter}: {stderr}"
        );
    }
    Ok(())
}
