//! #4931: unions reading path context or node position (`key`, `path`, `parent`, `line`, `column`)
//! after navigation, commas, or `//` run branch-major over the full context list, matching
//! `yq v4.53.3` (`-o=json -I=0`) while preserving absent positions and leaving `jq` mode
//! element-major.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "x:\n  a: 1\n  b: 2\n";
const DOC_XY: &str = "x:\n  a: 1\n  b: 2\ny:\n  a: 3\n  b: 4\n";
const DOC_AB: &str = "a:\n  c: 3\n  d: 4\nb:\n  c: 5\n  d: 6\n";
const DOC_FALSY: &str = "x:\n  a: false\n  b: null\n  c: 0\n  d: \"\"\n  e: 2\n";
const DOC_ARR: &str = "b:\n  - 10\n  - 20\n";
const DOC_SLICE: &str = "a: [10, 20, 30]\n";
const DOC_MULTI_1: &str = "x:\n  a: 1\n  b: 2\n";
const DOC_MULTI_2: &str = "x:\n  a: 3\n  b: 4\n";
const DOC_MULTI_STREAM: &str = "x:\n  a: 1\n  b: 2\n---\nx:\n  a: 3\n  b: 4\n";
const DOC_AB_STREAM: &str = "a:\n  c: 3\nb:\n  c: 5\n---\na:\n  c: 7\nb:\n  c: 9\n";
const DOC_MIX_STREAM: &str = "a: 1\nx:\n  a: 10\n---\na: 2\nx:\n  a: 20\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

fn check_ea_stdin(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, doc, &["--eval-all", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "ea stdin {filter}"
        );
    }
    Ok(())
}

fn check_ea_files(docs: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let mut files = Vec::with_capacity(docs.len());
    for doc in docs {
        let mut f = NamedTempFile::new()?;
        write!(f, "{doc}")?;
        files.push(f);
    }
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    let args = &["--eval-all", "-o=json", "-I=0"];
    for (filter, want) in rows {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "ea files {filter}"
        );
    }
    Ok(())
}

#[test]
fn nav_and_comma_before_position_union_is_branch_major_4931() -> Result<()> {
    check(
        DOC,
        &[
            (".x | (.a, .b) | (key, key)", "\"a\"\n\"b\"\n\"a\"\n\"b\"\n"),
            (
                ".x | (.a, .b) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (.a, .b) | (path, path)",
                "[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (.a, .b) | (key, parent)",
                "\"a\"\n\"b\"\n{\"a\":1,\"b\":2}\n{\"a\":1,\"b\":2}\n",
            ),
            (
                ".x | (.a, .b) | (line, path)",
                "2\n3\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (".x | (.a, .b) | (column, key)", "6\n6\n\"a\"\n\"b\"\n"),
            (".x | (.a, .b) | (key, .)", "\"a\"\n\"b\"\n1\n2\n"),
            (".x | (.a, .b) | (., key)", "1\n2\n\"a\"\n\"b\"\n"),
            (".x | (.a, .b) | (., .)", "1\n2\n"),
            (".x | (.a, .b) | (key, . + 1)", "\"a\"\n\"b\"\n2\n3\n"),
            (
                ".x | (.a, .b) | (key | line, path)",
                "2\n3\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                "(.x | (.a, .b)) | (key, key)",
                "\"a\"\n\"b\"\n\"a\"\n\"b\"\n",
            ),
            (
                "(.x | (.a, .b)) | (line, path)",
                "2\n3\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.a, .b) | (key, path))",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (.a, .b) | select(. > 0) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (.a, .b) | select(key != \"z\") | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (.a, .b) | select(line > 0) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
        ],
    )?;
    check(
        DOC_AB,
        &[
            (
                "(.a, .b) | .c | (key, path)",
                "\"c\"\n\"c\"\n[\"a\",\"c\"]\n[\"b\",\"c\"]\n",
            ),
            (
                "(.a, .b) | .c | (line, path)",
                "2\n5\n[\"a\",\"c\"]\n[\"b\",\"c\"]\n",
            ),
            (
                "(.a, .b) | (.c, .d) | (key, path)",
                "\"c\"\n\"c\"\n\"d\"\n\"d\"\n[\"a\",\"c\"]\n[\"b\",\"c\"]\n[\"a\",\"d\"]\n[\"b\",\"d\"]\n",
            ),
            (
                "(.a, .b) | .missing | (key, path)",
                "\"missing\"\n\"missing\"\n[\"a\",\"missing\"]\n[\"b\",\"missing\"]\n",
            ),
        ],
    )
}

#[test]
fn absent_nav_and_comma_before_position_union_4931() -> Result<()> {
    check(
        DOC,
        &[
            (".a.x | (key, path)", "\"x\"\n[\"a\",\"x\"]\n"),
            (".a.x | (parent | key, path)", "\"a\"\n[\"a\",\"x\"]\n"),
            (".a.x | parent | (key, path)", "\"a\"\n[\"a\"]\n"),
            (".a.x | parent(1) | (key, path)", "\"a\"\n[\"a\"]\n"),
            (".a.x | parent | (key, line, path)", "\"a\"\n0\n[\"a\"]\n"),
            (".x.missing | parent | (key, path)", "\"x\"\n[\"x\"]\n"),
            (
                "(.a.x, .b.y) | parent | (key, path)",
                "\"a\"\n\"b\"\n[\"a\"]\n[\"b\"]\n",
            ),
            (
                ".missing | (.a, .b) | (key, path)",
                "\"a\"\n\"b\"\n[\"missing\",\"a\"]\n[\"missing\",\"b\"]\n",
            ),
            (
                ".missing | (.a, .b) | (key, key)",
                "\"a\"\n\"b\"\n\"a\"\n\"b\"\n",
            ),
            (
                ".missing | (.a, .b) | (line, path)",
                "0\n0\n[\"missing\",\"a\"]\n[\"missing\",\"b\"]\n",
            ),
            (
                ".x | (.a, .missing) | (key, path)",
                "\"a\"\n\"missing\"\n[\"x\",\"a\"]\n[\"x\",\"missing\"]\n",
            ),
            (
                ".x | (.a, .missing) | (key, key)",
                "\"a\"\n\"missing\"\n\"a\"\n\"missing\"\n",
            ),
            (
                ".x | (.missing, .b) | (key, line)",
                "\"missing\"\n\"b\"\n0\n3\n",
            ),
            (
                ".x | (.missing, .b) | (key, path)",
                "\"missing\"\n\"b\"\n[\"x\",\"missing\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (.m1, .m2) | (key, path)",
                "\"m1\"\n\"m2\"\n[\"x\",\"m1\"]\n[\"x\",\"m2\"]\n",
            ),
            (
                ".x | (.a, (.b, .missing)) | (key, path)",
                "\"a\"\n\"b\"\n\"missing\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"x\",\"missing\"]\n",
            ),
            (
                "(.x, .missing) | (key, path)",
                "\"x\"\n\"missing\"\n[\"x\"]\n[\"missing\"]\n",
            ),
            (
                "(.x, .missing) | (line, path)",
                "2\n0\n[\"x\"]\n[\"missing\"]\n",
            ),
        ],
    )
}

#[test]
fn alternative_before_position_union_is_branch_major_4931() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".x | ((.a, .b) // 9) | (key, key)",
                "\"a\"\n\"b\"\n\"a\"\n\"b\"\n",
            ),
            (
                ".x | ((.a, .b) // 9) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.a, .b) // 9) | (key, parent)",
                "\"a\"\n\"b\"\n{\"a\":1,\"b\":2}\n{\"a\":1,\"b\":2}\n",
            ),
            (
                ".x | ((.a, .b) // 9) | (line, path)",
                "2\n3\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.a, .b) // 9) | (key, line, path)",
                "\"a\"\n\"b\"\n2\n3\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.missing, .b) // 9) | (key, path)",
                "\"b\"\n[]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.missing, .b) // 9) | (line, path)",
                "0\n3\n[]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.a, .missing) // 9) | (key, path)",
                "\"a\"\n[\"x\",\"a\"]\n[]\n",
            ),
            (
                ".x | ((.a, .missing) // 9) | (line, path)",
                "2\n0\n[\"x\",\"a\"]\n[]\n",
            ),
            (".missing | ((.a, .b) // 9) | (key, path)", "[]\n[]\n"),
            (".x | (.a // .b) | (key, path)", "\"a\"\n[\"x\",\"a\"]\n"),
            (
                ".x | (.missing // .b) | (key, path)",
                "\"b\"\n[\"x\",\"b\"]\n",
            ),
            (".x | (.missing // 9) | (key, path)", "[]\n"),
            (
                ".x | ((.m1, .m2) // .b) | (key, path)",
                "\"b\"\n\"b\"\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.m1, .a) // (.b, 9)) | (key, path)",
                "\"b\"\n\"a\"\n[\"x\",\"b\"]\n[]\n[\"x\",\"a\"]\n",
            ),
            (
                ".x | (((.m1 // .m2), .b) // 9) | (key, path)",
                "\"b\"\n[]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.missing, .b) // select(false)) | (key, path)",
                "\"missing\"\n\"b\"\n[\"x\",\"missing\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (select(false) // .a) | (key, path)",
                "\"a\"\n[\"x\",\"a\"]\n",
            ),
            (".x | ((.a | select(false)) // 9) | (key, path)", "[]\n"),
            (
                ".x | ((.a, 9) // 8) | (key, path)",
                "\"a\"\n[\"x\",\"a\"]\n[]\n",
            ),
            (
                ".x | (.a, .b) | (. // 9) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                "((.x.a, .x.b) // 9) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                "((.x.a, .x.b) // 9) | (line, path)",
                "2\n3\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                "((.x.missing, .x.b) // 9) | (key, path)",
                "\"b\"\n[]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (.a // 9, .b // 9) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (.missing // 9, .b // 9) | (key, path)",
                "\"b\"\n[]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.a, .b) // error(\"boom\")) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (".x | (.missing // key) | (key, path)", "[\"x\"]\n"),
            (".x | (.missing // path) | (key, path)", "\"x\"\n[\"x\"]\n"),
        ],
    )?;
    for filter in [
        ".x | ((.a, error(\"boom\")) // 9) | (key, path)",
        ".x | ((.missing, .b) // error(\"boom\")) | (key, path)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(code, 1, "{filter}: stdout={stdout:?} stderr={stderr:?}");
        assert_eq!(stdout, "", "{filter}: stderr={stderr:?}");
        assert!(
            stderr.contains("boom"),
            "{filter}: expected boom in stderr={stderr:?}"
        );
    }
    check(
        DOC_XY,
        &[
            (
                "(.x, .y) | ((.a, .b) // 9) | (key, path)",
                "\"a\"\n\"b\"\n\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"y\",\"a\"]\n[\"y\",\"b\"]\n",
            ),
            (
                "(.x, .y) | ((.a, .b) // 9) | (line, path)",
                "2\n3\n5\n6\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"y\",\"a\"]\n[\"y\",\"b\"]\n",
            ),
        ],
    )?;
    check(
        DOC_FALSY,
        &[
            (
                ".x | ((.a, .b, .c, .d, .e) // 9) | (key, path)",
                "\"c\"\n\"d\"\n\"e\"\n[]\n[]\n[\"x\",\"c\"]\n[\"x\",\"d\"]\n[\"x\",\"e\"]\n",
            ),
            (
                ".x | ((.a, .b, .e) // 9) | (., key, path)",
                "9\n9\n2\n\"e\"\n[]\n[]\n[\"x\",\"e\"]\n",
            ),
            (".x | (.a // .e) | (key, path)", "\"e\"\n[\"x\",\"e\"]\n"),
            (".x | (.b // .e) | (key, path)", "\"e\"\n[\"x\",\"e\"]\n"),
            (".x | (.b // 9) | (key, path)", "[]\n"),
            (
                ".x | (.a, .b, .e) | (. // 9) | (line, path)",
                "0\n0\n6\n[]\n[]\n[\"x\",\"e\"]\n",
            ),
        ],
    )?;
    check(
        "x: 1\n",
        &[
            (".x | (.a, .b) | (key, path)", ""),
            (".x | ((.a, .b) // 9) | (key, path)", "[]\n"),
        ],
    )
}

#[test]
fn array_construction_and_owned_write_route_4931() -> Result<()> {
    check(
        DOC,
        &[
            (".x | [(.a, .b) | (key, .)]", "[\"a\",\"b\",1,2]\n"),
            (
                ".x | [(.a, .missing) | (key, .)]",
                "[\"a\",\"missing\",1,null]\n",
            ),
            (".x | [((.a, .b) // 9) | (key, .)]", "[\"a\",\"b\",1,2]\n"),
            (".x | [((.missing, .b) // 9) | (key, .)]", "[\"b\",9,2]\n"),
            (".x | [(.a, .b) | (line, .)]", "[2,3,1,2]\n"),
            ("[.x | (.a, .b) | (key, .)]", "[\"a\",\"b\",1,2]\n"),
            ("[.x | (.a, .b) | (line, .)]", "[2,3,1,2]\n"),
            (
                ".z = 1 | .x | (.a, .b) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".z = 1 | .x | (.a, .b) | (key, key)",
                "\"a\"\n\"b\"\n\"a\"\n\"b\"\n",
            ),
            (
                ".z = 1 | .x | ((.a, .b) // 9) | (key, path)",
                "\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".z = 1 | .x | (.a, .missing) | (key, path)",
                "\"a\"\n\"missing\"\n[\"x\",\"a\"]\n[\"x\",\"missing\"]\n",
            ),
            (
                ".z = 1 | .x | ((.missing, .b) // 9) | (key, path)",
                "\"b\"\n[]\n[\"x\",\"b\"]\n",
            ),
            (
                ".z = 1 | .missing | (.a, .b) | (key, path)",
                "\"a\"\n\"b\"\n[\"missing\",\"a\"]\n[\"missing\",\"b\"]\n",
            ),
        ],
    )?;
    check(
        DOC_ARR,
        &[
            (".b | [.[] | (key, .)]", "[0,1,10,20]\n"),
            (".missing | [.[] | (key, .)]", "[]\n"),
            (".b | [.[] | (key, path)]", "[0,1,[\"b\",0],[\"b\",1]]\n"),
            (".z = 1 | .b | [.[] | (key, .)]", "[0,1,10,20]\n"),
        ],
    )?;
    check(DOC_SLICE, &[(".a | [.[1:][] | (key, .)]", "[0,1,20,30]\n")])
}

#[test]
fn eval_all_nav_comma_and_alt_before_position_union_4931() -> Result<()> {
    check_ea_stdin(
        DOC_MULTI_STREAM,
        &[
            (
                ".x | (.a, .b) | (di, line, key, path)",
                "0\n1\n0\n1\n2\n6\n3\n7\n\"a\"\n\"a\"\n\"b\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | (.a, .missing) | (di, key, path)",
                "0\n1\n0\n1\n\"a\"\n\"a\"\n\"missing\"\n\"missing\"\n[\"x\",\"a\"]\n[\"x\",\"a\"]\n[\"x\",\"missing\"]\n[\"x\",\"missing\"]\n",
            ),
            (
                ".x | ((.a, .b) // 9) | (di, key, path)",
                "0\n0\n1\n1\n\"a\"\n\"b\"\n\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.a, .b) // 9) | (line, path)",
                "2\n3\n6\n7\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.missing, .b) // 9) | (di, key, path)",
                "0\n0\n0\n1\n\"b\"\n\"b\"\n[]\n[\"x\",\"b\"]\n[]\n[\"x\",\"b\"]\n",
            ),
            (
                "((.x.a, .x.b) // 9) | (di, key, path)",
                "0\n1\n0\n1\n\"a\"\n\"a\"\n\"b\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n",
            ),
            (
                "((.x.missing, .x.b) // 9) | (di, key, path)",
                "0\n0\n0\n0\n0\n1\n\"b\"\n\"b\"\n[]\n[]\n[]\n[]\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n",
            ),
            (
                "((.x.missing, .x.b) // select(false)) | (di, key, path)",
                "0\n1\n0\n1\n\"missing\"\n\"missing\"\n\"b\"\n\"b\"\n[\"x\",\"missing\"]\n[\"x\",\"missing\"]\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n",
            ),
            (
                "((.x.m1 // .x.m2), .x.b) | (di, key, path)",
                "0\n1\n0\n1\n0\n1\n\"m2\"\n\"m2\"\n\"m2\"\n\"m2\"\n\"b\"\n\"b\"\n[\"x\",\"m2\"]\n[\"x\",\"m2\"]\n[\"x\",\"m2\"]\n[\"x\",\"m2\"]\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n",
            ),
            (
                "(((.x.missing, .x.b) // select(false)), .x.a) | (di, key, path)",
                "0\n1\n0\n1\n0\n1\n\"missing\"\n\"missing\"\n\"b\"\n\"b\"\n\"a\"\n\"a\"\n[\"x\",\"missing\"]\n[\"x\",\"missing\"]\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n[\"x\",\"a\"]\n[\"x\",\"a\"]\n",
            ),
            (
                "((.x.m1 // select(false)) // select(false)) | (di, key, path)",
                "0\n1\n\"m1\"\n\"m1\"\n[\"x\",\"m1\"]\n[\"x\",\"m1\"]\n",
            ),
            (
                "((select(true) | (.x.m1 // .x.m2)), .x.b) | (di, key, path)",
                "0\n1\n0\n1\n0\n1\n\"m2\"\n\"m2\"\n\"m2\"\n\"m2\"\n\"b\"\n\"b\"\n[\"x\",\"m2\"]\n[\"x\",\"m2\"]\n[\"x\",\"m2\"]\n[\"x\",\"m2\"]\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n",
            ),
            (
                "((select(false) | (.x.m1 // 9)), .x.b) | (di, key, path)",
                "0\n1\n\"b\"\n\"b\"\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n",
            ),
        ],
    )?;
    check_ea_stdin(
        DOC_AB_STREAM,
        &[
            (
                "((.a, .b) // .d) | .c | (di, key, path)",
                "0\n1\n0\n1\n\"c\"\n\"c\"\n\"c\"\n\"c\"\n[\"a\",\"c\"]\n[\"a\",\"c\"]\n[\"b\",\"c\"]\n[\"b\",\"c\"]\n",
            ),
            (
                "((.a, .b) // .d) | .missing | (di, key, path)",
                "0\n1\n0\n1\n\"missing\"\n\"missing\"\n\"missing\"\n\"missing\"\n[\"a\",\"missing\"]\n[\"a\",\"missing\"]\n[\"b\",\"missing\"]\n[\"b\",\"missing\"]\n",
            ),
            (
                "(((.a, .b) // .d) | .missing, .a.c) | (di, key, path)",
                "0\n1\n0\n1\n0\n1\n\"missing\"\n\"missing\"\n\"missing\"\n\"missing\"\n\"c\"\n\"c\"\n[\"a\",\"missing\"]\n[\"a\",\"missing\"]\n[\"b\",\"missing\"]\n[\"b\",\"missing\"]\n[\"a\",\"c\"]\n[\"a\",\"c\"]\n",
            ),
            (
                "(((.missing, .b) // select(false)) | .c, .a.c) | (di, key, path)",
                "0\n1\n0\n1\n0\n1\n\"c\"\n\"c\"\n\"c\"\n\"c\"\n\"c\"\n\"c\"\n[\"missing\",\"c\"]\n[\"missing\",\"c\"]\n[\"b\",\"c\"]\n[\"b\",\"c\"]\n[\"a\",\"c\"]\n[\"a\",\"c\"]\n",
            ),
            (
                "(((.missing, .b) // .d) | .c, .a.c) | (di, key, path)",
                "0\n1\n0\n1\n0\n1\n0\n1\n\"c\"\n\"c\"\n\"c\"\n\"c\"\n\"c\"\n\"c\"\n\"c\"\n\"c\"\n[\"d\",\"c\"]\n[\"d\",\"c\"]\n[\"d\",\"c\"]\n[\"d\",\"c\"]\n[\"b\",\"c\"]\n[\"b\",\"c\"]\n[\"a\",\"c\"]\n[\"a\",\"c\"]\n",
            ),
        ],
    )?;
    check_ea_stdin(
        DOC_MIX_STREAM,
        &[
            (
                "(. * {\"z\": 1}, .x) | .a | (line, path)",
                "1\n1\n5\n5\n3\n7\n[\"a\"]\n[\"a\"]\n[\"a\"]\n[\"a\"]\n[\"x\",\"a\"]\n[\"x\",\"a\"]\n",
            ),
            (
                "(. * {\"z\": 1}, .x) | (.a, .missing) | (line, path)",
                "1\n1\n5\n5\n3\n7\n0\n0\n0\n0\n0\n0\n[\"a\"]\n[\"a\"]\n[\"a\"]\n[\"a\"]\n[\"x\",\"a\"]\n[\"x\",\"a\"]\n[\"missing\"]\n[\"missing\"]\n[\"missing\"]\n[\"missing\"]\n[\"x\",\"missing\"]\n[\"x\",\"missing\"]\n",
            ),
        ],
    )?;
    check_ea_files(
        &[DOC_MULTI_1, DOC_MULTI_2],
        &[
            (
                ".x | (.a, .b) | (fi, key, path)",
                "0\n1\n0\n1\n\"a\"\n\"a\"\n\"b\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.a, .b) // 9) | (fi, key, path)",
                "0\n0\n1\n1\n\"a\"\n\"b\"\n\"a\"\n\"b\"\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n[\"x\",\"a\"]\n[\"x\",\"b\"]\n",
            ),
            (
                ".x | ((.missing, .b) // 9) | (fi, key, path)",
                "0\n0\n0\n1\n\"b\"\n\"b\"\n[]\n[\"x\",\"b\"]\n[]\n[\"x\",\"b\"]\n",
            ),
        ],
    )
}

/// `succinctly jq` keeps jq 1.7.1's element-major order for unions after navigation, commas, and
/// `//`.
#[test]
fn jq_mode_stays_element_major_4931() -> Result<()> {
    let json = r#"{"x":{"a":1,"b":2}}"#;
    for (filter, want) in [
        (".x | (.a, .b) | (., . + 10)", "1\n11\n2\n12\n"),
        (".x | ((.a, .b) // 9) | (., . + 10)", "1\n11\n2\n12\n"),
        (".x | [(.a, .b) | (., . + 10)]", "[1,11,2,12]\n"),
        (
            ".x | (.a, .b) | (key, path)",
            "\"a\"\n[\"x\",\"a\"]\n\"b\"\n[\"x\",\"b\"]\n",
        ),
        (
            ".x | ((.a, .b) // 9) | (key, path)",
            "\"a\"\n[\"x\",\"a\"]\n\"b\"\n[\"x\",\"b\"]\n",
        ),
    ] {
        let (stdout, code) = run_jq_stdin(filter, json, &["-c"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "jq {filter}");
    }
    Ok(())
}
