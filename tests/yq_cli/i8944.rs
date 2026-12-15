//! #8944: detached comma branches followed by a stage that reads `line` (or other node metadata)
//! alongside `file_index` or `path` must answer `0` (not `1` from the reindex bridge), and
//! kept-node comma branches (`del`, `omit`, `pick`, `sort_keys`, `. + {}`, and chained child
//! navigation) must preserve both their source `line` and `path`. Every yq row is captured live
//! from yq v4.53.3; jq rows are captured from jq 1.7.1.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "a:\n  b: 1\n  c: 2\n";
const DOC_MULTI: &str = "a:\n  b: 1\n  c: 2\n---\na:\n  b: 10\n  c: 20\n";
const FILE_ONE: &str = "a:\n  b: 1\n  c: 2\n";
const FILE_TWO: &str = "x: 0\n\na:\n  b: 10\n  c: 20\n";

/// Detached and kept-node comma branches followed by `line` with `file_index`, `path`, `key`, or
/// other metadata/position getters on a single document under both `e` and `ea`.
#[test]
fn test_detached_comma_branches_with_line_and_file_index_or_path_8944() -> Result<()> {
    let rows: &[(&str, &str)] = &[
        // Direct examples from #8944.
        (
            "(\"a\", \"b\") | [., line, file_index]",
            "[\"a\",0,0]\n[\"b\",0,0]\n",
        ),
        (
            "((.a | del(.b)), \"lit\") | [., line, path]",
            "[{\"c\":2},2,[\"a\"]]\n[\"lit\",0,[]]\n",
        ),
        ("(\"a\", \"b\") | [., line]", "[\"a\",0]\n[\"b\",0]\n"),
        // Reversed branch order.
        (
            "(\"lit\", (.a | del(.b))) | [., line, path]",
            "[\"lit\",0,[]]\n[{\"c\":2},2,[\"a\"]]\n",
        ),
        // Other detaching comma branches.
        (
            "(keys, \"lit\") | [., line, path]",
            "[[\"a\"],0,[]]\n[\"lit\",0,[]]\n",
        ),
        (
            "(keys, \"lit\") | [., line, file_index]",
            "[[\"a\"],0,0]\n[\"lit\",0,0]\n",
        ),
        (
            "(.a | keys, \"lit\") | [., line, path]",
            "[[\"b\",\"c\"],0,[]]\n[\"lit\",0,[]]\n",
        ),
        (
            "({\"k\": .a.b}, \"lit\") | [., line, path]",
            "[{\"k\":1},0,[]]\n[\"lit\",0,[]]\n",
        ),
        (
            "(\"\\(.a.b)\", \"lit\") | [., line, path]",
            "[\"1\",0,[]]\n[\"lit\",0,[]]\n",
        ),
        (
            "(.a | with_entries(.), \"lit\") | [., line, path]",
            "[{\"b\":1,\"c\":2},0,[]]\n[\"lit\",0,[]]\n",
        ),
        (
            "(.a | map(. + 1), \"lit\") | [., line, path]",
            "[[2,3],0,[]]\n[\"lit\",0,[]]\n",
        ),
        (
            "(1 + 2, \"lit\") | [., line, path]",
            "[3,0,[]]\n[\"lit\",0,[]]\n",
        ),
        (
            ".a | (.b + 1, \"lit\") | [., line, path]",
            "[2,2,[\"a\",\"b\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            ".a.b | (. + 1, \"lit\") | [., line, path]",
            "[2,2,[\"a\",\"b\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            "({\"k\": 1} | .k, \"lit\") | [., line, path]",
            "[1,0,[\"k\"]]\n[\"lit\",0,[]]\n",
        ),
        // Prefix navigation into a union of kept-node and detached branches.
        (
            ".a | (del(.b), \"lit\") | [., line, path]",
            "[{\"c\":2},2,[\"a\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            ".a | (omit([\"b\"]), \"lit\") | [., line, path]",
            "[{\"c\":2},2,[\"a\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            ".a | (pick([\"c\"]), \"lit\") | [., line, path]",
            "[{\"c\":2},2,[\"a\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            ".a | (. + {}, \"lit\") | [., line, path]",
            "[{\"b\":1,\"c\":2},2,[\"a\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            ".a | (sort_keys(.), \"lit\") | [., line, path]",
            "[{\"b\":1,\"c\":2},2,[\"a\"]]\n[\"lit\",0,[]]\n",
        ),
        // Kept-node stage followed by child navigation inside a comma branch.
        (
            "((.a | del(.b) | .c), \"lit\") | [., line, path]",
            "[2,3,[\"a\",\"c\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            "((.a | .b = 9 | .b), \"lit\") | [., line, path]",
            "[9,2,[\"a\",\"b\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            "((.a | del(.b) | .b), \"lit\") | [., line, path]",
            "[null,0,[\"a\",\"b\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            "((.a | del(.b) | .missing), \"lit\") | [., line, path]",
            "[null,0,[\"a\",\"missing\"]]\n[\"lit\",0,[]]\n",
        ),
        (
            "((.a | del(.b)), .a.c, .missing, \"lit\") | [., line, path]",
            "[{\"c\":2},2,[\"a\"]]\n[2,3,[\"a\",\"c\"]]\n[null,0,[\"missing\"]]\n[\"lit\",0,[]]\n",
        ),
        // Downstream metadata, position, and filter combinations.
        (
            "(\"a\", \"b\") | [., line, column, file_index, document_index]",
            "[\"a\",0,0,0,0]\n[\"b\",0,0,0,0]\n",
        ),
        (
            "(\"a\", \"b\") | [., line, path]",
            "[\"a\",0,[]]\n[\"b\",0,[]]\n",
        ),
        ("(\"a\", \"b\") | [., line, key]", "[\"a\",0]\n[\"b\",0]\n"),
        (
            "(\"a\", \"b\") | [., style, anchor, line_comment, path]",
            "[\"a\",\"\",\"\",\"\",[]]\n[\"b\",\"\",\"\",\"\",[]]\n",
        ),
        ("(\"a\", \"b\") | (line, path)", "0\n0\n[]\n[]\n"),
        ("(\"a\", \"b\") | (line, file_index)", "0\n0\n0\n0\n"),
        ("(\"a\", \"b\") | select(line == 0)", "\"a\"\n\"b\"\n"),
        (
            "(\"a\", \"b\") | select(line == 0) | [., line, file_index]",
            "[\"a\",0,0]\n[\"b\",0,0]\n",
        ),
        ("(\"a\", \"b\") | select(line > 0) | path", ""),
        ("(\"a\", \"b\") | select(file_index == 0) | line", "0\n0\n"),
        (
            "(\"a\", \"b\") | {\"v\": ., \"l\": line, \"f\": file_index}",
            "{\"v\":\"a\",\"l\":0,\"f\":0}\n{\"v\":\"b\",\"l\":0,\"f\":0}\n",
        ),
        (
            "(\"a\", \"b\") | \"\\(.):\\(line):\\(file_index)\"",
            "\"a:0:0\"\n\"b:0:0\"\n",
        ),
        (
            "((.a | del(.b)), \"lit\") | (line, path)",
            "2\n0\n[\"a\"]\n[]\n",
        ),
        (
            "((.a | del(.b)), \"lit\") | select(line > 0) | [., line, path]",
            "[{\"c\":2},2,[\"a\"]]\n",
        ),
        (
            "((.a | del(.b)), \"lit\") | select(line == 0) | [., line, path]",
            "[\"lit\",0,[]]\n",
        ),
        (
            "({\"k\": 1}, {\"k\": 2}) | .k | [., line, path]",
            "[1,0,[\"k\"]]\n[2,0,[\"k\"]]\n",
        ),
        (
            "([1, 2], [3, 4]) | .[] | [., line, path]",
            "[1,0,[0]]\n[2,0,[1]]\n[3,0,[0]]\n[4,0,[1]]\n",
        ),
        (
            "(\"a\", \"b\") | [., alias, line, file_index]",
            "[\"a\",\"a\",0,0]\n[\"b\",\"b\",0,0]\n",
        ),
        (
            "(\"a\", \"b\") | [., line, parent]",
            "[\"a\",0]\n[\"b\",0]\n",
        ),
        (
            "(\"a\", [10, 20]) | .[0]? | [., line, path]",
            "[10,0,[0]]\n",
        ),
        (
            "([10, 20], [30, 40]) | .[] | [., line, key, path, file_index]",
            "[10,0,0,[0],0]\n[20,0,1,[1],0]\n[30,0,0,[0],0]\n[40,0,1,[1],0]\n",
        ),
        (
            "(\"a\", \"b\") | with_dtf(\"2006\"; [., line, file_index])",
            "[\"a\",0,0]\n[\"b\",0,0]\n",
        ),
    ];
    for &(filter, expected) in rows {
        for args in [&["-o=json", "-I=0"][..], &["ea", "-o=json", "-I=0"][..]] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, args)?;
            assert_eq!(
                (code, stdout.as_str(), stderr.as_str()),
                (0, expected, ""),
                "`{filter}` ({args:?})"
            );
        }
    }
    Ok(())
}

/// Multi-document and multi-file `e` and `ea` origin preservation: detached literals and `keys`
/// report `file_index == 0`, `document_index == 0`, `filename == ""`, while non-empty object
/// constructions and kept-node branches preserve each document's file/document origin.
#[test]
fn test_detached_comma_branches_multidoc_and_multifile_8944() -> Result<()> {
    let multi_doc_rows: &[(&str, &str, &str)] = &[
        (
            "(\"a\", \"b\") | [., line, file_index, document_index]",
            "[\"a\",0,0,0]\n[\"b\",0,0,0]\n[\"a\",0,0,0]\n[\"b\",0,0,0]\n",
            "[\"a\",0,0,0]\n[\"a\",0,0,0]\n[\"b\",0,0,0]\n[\"b\",0,0,0]\n",
        ),
        (
            "((.a | del(.b)), \"lit\") | [., line, file_index, document_index, path]",
            "[{\"c\":2},2,0,0,[\"a\"]]\n[\"lit\",0,0,0,[]]\n[{\"c\":20},6,0,1,[\"a\"]]\n[\"lit\",0,0,0,[]]\n",
            "[{\"c\":2},2,0,0,[\"a\"]]\n[{\"c\":20},6,0,1,[\"a\"]]\n[\"lit\",0,0,0,[]]\n[\"lit\",0,0,0,[]]\n",
        ),
        (
            "({\"k\": .a.b}, \"lit\") | [., line, file_index, document_index]",
            "[{\"k\":1},0,0,0]\n[\"lit\",0,0,0]\n[{\"k\":10},0,0,1]\n[\"lit\",0,0,0]\n",
            "[{\"k\":1},0,0,0]\n[{\"k\":10},0,0,1]\n[\"lit\",0,0,0]\n[\"lit\",0,0,0]\n",
        ),
        (
            "(keys, \"lit\") | [., line, file_index, document_index]",
            "[[\"a\"],0,0,0]\n[\"lit\",0,0,0]\n[[\"a\"],0,0,0]\n[\"lit\",0,0,0]\n",
            "[[\"a\"],0,0,0]\n[[\"a\"],0,0,0]\n[\"lit\",0,0,0]\n[\"lit\",0,0,0]\n",
        ),
    ];
    for &(filter, expected_e, expected_ea) in multi_doc_rows {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DOC_MULTI, &["-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str(), stderr.as_str()),
            (0, expected_e, ""),
            "e multi-doc `{filter}`"
        );
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DOC_MULTI, &["ea", "-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str(), stderr.as_str()),
            (0, expected_ea, ""),
            "ea multi-doc `{filter}`"
        );
    }

    let mut f1 = NamedTempFile::new()?;
    write!(f1, "{FILE_ONE}")?;
    let mut f2 = NamedTempFile::new()?;
    write!(f2, "{FILE_TWO}")?;
    let paths = [f1.path(), f2.path()];

    let multi_file_rows: &[(&str, &str, &str)] = &[
        (
            "(\"a\", \"b\") | [., line, file_index, document_index]",
            "[\"a\",0,0,0]\n[\"b\",0,0,0]\n[\"a\",0,0,0]\n[\"b\",0,0,0]\n",
            "[\"a\",0,0,0]\n[\"a\",0,0,0]\n[\"b\",0,0,0]\n[\"b\",0,0,0]\n",
        ),
        (
            "(\"a\", \"b\") | [., line, file_index, document_index, filename]",
            "[\"a\",0,0,0,\"\"]\n[\"b\",0,0,0,\"\"]\n[\"a\",0,0,0,\"\"]\n[\"b\",0,0,0,\"\"]\n",
            "[\"a\",0,0,0,\"\"]\n[\"a\",0,0,0,\"\"]\n[\"b\",0,0,0,\"\"]\n[\"b\",0,0,0,\"\"]\n",
        ),
        (
            "((.a | del(.b)), \"lit\") | [., line, file_index, document_index, path]",
            "[{\"c\":2},2,0,0,[\"a\"]]\n[\"lit\",0,0,0,[]]\n[{\"c\":20},4,1,0,[\"a\"]]\n[\"lit\",0,0,0,[]]\n",
            "[{\"c\":2},2,0,0,[\"a\"]]\n[{\"c\":20},4,1,0,[\"a\"]]\n[\"lit\",0,0,0,[]]\n[\"lit\",0,0,0,[]]\n",
        ),
        (
            "({\"k\": .a.b}, \"lit\") | [., line, file_index, document_index]",
            "[{\"k\":1},0,0,0]\n[\"lit\",0,0,0]\n[{\"k\":10},0,1,0]\n[\"lit\",0,0,0]\n",
            "[{\"k\":1},0,0,0]\n[{\"k\":10},0,1,0]\n[\"lit\",0,0,0]\n[\"lit\",0,0,0]\n",
        ),
        (
            "({\"k\": 1}, {\"k\": 2}) | .k | [., line, file_index, document_index, path]",
            "[1,0,0,0,[\"k\"]]\n[2,0,0,0,[\"k\"]]\n[1,0,1,0,[\"k\"]]\n[2,0,1,0,[\"k\"]]\n",
            "[1,0,0,0,[\"k\"]]\n[1,0,1,0,[\"k\"]]\n[2,0,0,0,[\"k\"]]\n[2,0,1,0,[\"k\"]]\n",
        ),
        (
            ".a | (omit([\"b\"]), \"lit\") | [., line, file_index, document_index, path]",
            "[{\"c\":2},2,0,0,[\"a\"]]\n[\"lit\",0,0,0,[]]\n[{\"c\":20},4,1,0,[\"a\"]]\n[\"lit\",0,0,0,[]]\n",
            "[{\"c\":2},2,0,0,[\"a\"]]\n[{\"c\":20},4,1,0,[\"a\"]]\n[\"lit\",0,0,0,[]]\n[\"lit\",0,0,0,[]]\n",
        ),
        (
            "(\"a\", \"b\") | select(file_index == 0) | [., line, file_index]",
            "[\"a\",0,0]\n[\"b\",0,0]\n[\"a\",0,0]\n[\"b\",0,0]\n",
            "[\"a\",0,0]\n[\"a\",0,0]\n[\"b\",0,0]\n[\"b\",0,0]\n",
        ),
    ];
    for &(filter, expected_e, expected_ea) in multi_file_rows {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &["e", "-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str(), stderr.as_str()),
            (0, expected_e, ""),
            "e multi-file `{filter}`"
        );
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &["ea", "-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.as_str(), stderr.as_str()),
            (0, expected_ea, ""),
            "ea multi-file `{filter}`"
        );
    }
    Ok(())
}

/// `succinctly jq` stays unaffected by the yq context-list routing change.
#[test]
fn test_jq_mode_untouched_8944() -> Result<()> {
    let json = r#"{"a":{"b":1,"c":2}}"#;
    for (filter, expected) in [
        ("(\"a\", \"b\") | [., length]", "[\"a\",1]\n[\"b\",1]\n"),
        (
            "((.a | del(.b)), \"lit\") | [.]",
            "[{\"c\":2}]\n[\"lit\"]\n",
        ),
    ] {
        let (stdout, code) = run_jq_stdin(filter, json, &["-c"])?;
        assert_eq!((code, stdout.as_str()), (0, expected), "jq `{filter}`");
    }
    Ok(())
}
