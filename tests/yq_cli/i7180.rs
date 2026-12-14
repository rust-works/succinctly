//! #7180 (ADR-0030 P3): per-node document/file origin propagation (`file_index`/`fi`,
//! `document_index`/`di`, `filename`) across literals, constructors, builtins, unions,
//! binary/boolean/alternative operators, and `$var` bindings in both plain `e` and `--eval-all`.
//!
//! Every row was captured live from pinned yq v4.53.3 under `-o=json -I=0`.

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_files;

fn run_rows(texts: &[&str], prefix: &str, rows: &[(&str, &str, &str)]) -> Result<()> {
    let dir = TempDir::new()?;
    let paths: Vec<_> = texts
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let path = dir.path().join(format!("{prefix}{}.yaml", i + 1));
            std::fs::write(&path, text).map(|()| path)
        })
        .collect::<std::io::Result<_>>()?;
    let refs: Vec<&std::path::Path> = paths.iter().map(std::path::PathBuf::as_path).collect();
    for &(mode, filter, expected) in rows {
        let extra: &[&str] = if mode == "ea" {
            &["ea", "-o=json", "-I=0"]
        } else {
            &["-o=json", "-I=0"]
        };
        let (stdout, stderr, status) = run_yq_files(filter, &refs, extra)?;
        assert_eq!(
            (
                stdout
                    .replace(&dir.path().display().to_string(), "@DIR@")
                    .as_str(),
                stderr.as_str(),
                status
            ),
            (expected, "", 0),
            "{mode} {filter}"
        );
    }
    Ok(())
}

/// (`e` or `ea`, filter, yq's stdout under `-o=json -I=0`) over three sparse files
/// (`a: 1`, `c: 3`, `e: 5`).
#[rustfmt::skip]
const SPARSE_ROWS: &[(&str, &str, &str)] = &[
    ("e", "5 | fi", "0\n0\n0\n"),
    ("e", "5 | filename", "\"\"\n\"\"\n\"\"\n"),
    ("e", "\"s\" | fi", "0\n0\n0\n"),
    ("e", "null | fi", "0\n0\n0\n"),
    ("e", "true | fi", "0\n0\n0\n"),
    ("e", "[] | fi", "0\n0\n0\n"),
    ("e", "{} | fi", "0\n0\n0\n"),
    ("e", "{\"x\": 1} | fi", "0\n1\n2\n"),
    ("e", "{\"x\": 1} | filename", "\"@DIR@/f1.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f3.yaml\"\n"),
    ("e", "{\"x\": 1} | [] | fi", "0\n0\n0\n"),
    ("e", "(.a, 5) | fi", "0\n0\n1\n0\n2\n0\n"),
    ("e", "(5, .a) | fi", "0\n0\n0\n1\n0\n2\n"),
    ("e", "(.a, \"s\") | filename", "\"@DIR@/f1.yaml\"\n\"\"\n\"@DIR@/f2.yaml\"\n\"\"\n\"@DIR@/f3.yaml\"\n\"\"\n"),
    ("e", ".zz // 5 | fi", "0\n0\n0\n"),
    ("e", ".a // 7 | fi", "0\n0\n0\n"),
    ("e", ".zz + .c | fi", "1\n"),
    ("e", ".zz + 1 | fi", "0\n0\n0\n"),
    ("e", ".a + .c | fi", "0\n1\n"),
    ("e", "\"\\(.a)\" | fi", "0\n0\n0\n"),
    ("e", "\"\\(.a)\" | filename", "\"\"\n\"\"\n\"\"\n"),
    ("e", ". as $x | $x | fi", "0\n1\n2\n"),
    ("e", "5 as $x | $x | fi", "0\n0\n0\n"),
    ("e", ".a as $x | 5 | $x | fi", "0\n"),
    ("e", ".a as $x | $x | filename", "\"@DIR@/f1.yaml\"\n"),
    ("ea", "5 | fi", "0\n0\n0\n"),
    ("ea", "5 | filename", "\"\"\n\"\"\n\"\"\n"),
    ("ea", "\"s\" | fi", "0\n0\n0\n"),
    ("ea", "null | fi", "0\n0\n0\n"),
    ("ea", "true | fi", "0\n0\n0\n"),
    ("ea", "[] | fi", "0\n"),
    ("ea", "{} | fi", "0\n"),
    ("ea", "{\"x\": 1} | fi", "0\n1\n2\n"),
    ("ea", "{\"x\": 1} | filename", "\"@DIR@/f1.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f3.yaml\"\n"),
    ("ea", "{\"x\": 1} | [] | fi", "0\n0\n0\n"),
    ("ea", "(.a, 5) | fi", "0\n1\n2\n0\n0\n0\n"),
    ("ea", "(5, .a) | fi", "0\n0\n0\n0\n1\n2\n"),
    ("ea", "(.a, \"s\") | filename", "\"@DIR@/f1.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f3.yaml\"\n\"\"\n\"\"\n\"\"\n"),
    ("ea", ".zz // 5 | fi", "0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("ea", ".a // 7 | fi", "0\n0\n0\n0\n0\n0\n0\n"),
    ("ea", ".zz + .c | fi", "1\n"),
    ("ea", ".zz + 1 | fi", "0\n0\n0\n"),
    ("ea", ".a + .c | fi", "0\n"),
    ("ea", "\"\\(.a)\" | fi", "0\n0\n0\n"),
    ("ea", "\"\\(.a)\" | filename", "\"\"\n\"\"\n\"\"\n"),
    ("ea", ". as $x | $x | fi", "0\n1\n2\n"),
    ("ea", "5 as $x | $x | fi", "0\n0\n0\n"),
    ("ea", ".a as $x | 5 | $x | fi", "0\n"),
    ("ea", ".a as $x | $x | filename", "\"@DIR@/f1.yaml\"\n"),
];

/// (`e` or `ea`, filter, yq's stdout under `-o=json -I=0`) over three rich files with scalars,
/// sequences (including empty), and mappings (including empty).
#[rustfmt::skip]
const RICH_ROWS: &[(&str, &str, &str)] = &[
    ("e", "length | fi", "0\n0\n0\n"),
    ("e", ".l | length | fi", "0\n1\n2\n"),
    ("e", "tag | fi", "0\n0\n0\n"),
    ("e", ".a | tag | fi", "0\n1\n2\n"),
    ("e", "type | fi", "0\n0\n0\n"),
    ("e", ".a | type | fi", "0\n1\n2\n"),
    ("e", "kind | fi", "0\n0\n0\n"),
    ("e", ".a | kind | fi", "0\n1\n2\n"),
    ("e", "style | fi", "0\n0\n0\n"),
    ("e", ".a | style | fi", "0\n1\n2\n"),
    ("e", "anchor | fi", "0\n0\n0\n"),
    ("e", ".a | anchor | fi", "0\n1\n2\n"),
    ("e", "line | fi", "0\n0\n0\n"),
    ("e", ".a | line | fi", "0\n1\n2\n"),
    ("e", "column | fi", "0\n0\n0\n"),
    ("e", ".a | column | fi", "0\n1\n2\n"),
    ("e", "document_index | fi", "0\n0\n0\n"),
    ("e", ".a | document_index | fi", "0\n1\n2\n"),
    ("e", "filename | fi", "0\n0\n0\n"),
    ("e", ".a | filename | fi", "0\n1\n2\n"),
    ("e", "tostring | fi", "0\n0\n0\n"),
    ("e", ".a | tostring | fi", "0\n1\n2\n"),
    ("e", "to_json | fi", "0\n0\n0\n"),
    ("e", ".a | to_json | fi", "0\n1\n2\n"),
    ("e", "@json | fi", "0\n0\n0\n"),
    ("e", ".a | @json | fi", "0\n1\n2\n"),
    ("e", "has(\"a\") | fi", "0\n0\n0\n"),
    ("e", ".m | has(\"x\") | fi", "0\n1\n2\n"),
    ("e", "not | fi", "0\n0\n0\n"),
    ("e", ".a | not | fi", "0\n1\n2\n"),
    ("e", "path | fi", "0\n0\n0\n"),
    ("e", ".a | path | fi", "0\n1\n2\n"),
    ("e", "to_entries | fi", "0\n0\n0\n"),
    ("e", ".m | to_entries | fi", "0\n1\n2\n"),
    ("e", "to_entries | .[0] | fi", "0\n0\n0\n"),
    ("e", ".m | to_entries | .[0] | fi", "0\n1\n2\n"),
    ("e", "keys | fi", "0\n0\n0\n"),
    ("e", ".m | keys | fi", "0\n0\n0\n"),
    ("e", "with_entries(.) | fi", "0\n0\n0\n"),
    ("e", ".m | with_entries(.) | fi", "0\n0\n0\n"),
    ("e", "map(.) | fi", "0\n0\n0\n"),
    ("e", ".l | map(.) | fi", "0\n0\n2\n"),
    ("e", ".m | map(.) | fi", "0\n0\n2\n"),
    ("e", ".l | sort | fi", "0\n1\n2\n"),
    ("e", ".l | reverse | fi", "0\n1\n2\n"),
    ("e", ".l | unique | fi", "0\n1\n2\n"),
    ("e", "sort_keys(.) | fi", "0\n1\n2\n"),
    ("e", ".m | sort_keys(.) | fi", "0\n1\n2\n"),
    ("e", ".a | [] | fi", "0\n1\n2\n"),
    ("e", ".a | {} | fi", "0\n0\n0\n"),
    ("e", ".a | {\"x\": 1} | fi", "0\n1\n2\n"),
    ("e", ".a | {\"x\": 1} | [] | fi", "0\n0\n0\n"),
    ("e", ". | fi", "0\n1\n2\n"),
    ("e", ".a | fi", "0\n1\n2\n"),
    ("e", ".l[] | fi", "0\n0\n1\n"),
    ("e", "select(.a > 1) | fi", "1\n2\n"),
    ("e", "1 + .a | fi", "0\n0\n0\n"),
    ("e", ".a + 1 | fi", "0\n1\n2\n"),
    ("e", "(.a, 5) + 1 | fi", "0\n0\n1\n0\n2\n0\n"),
    ("e", "(5, .a) + 1 | fi", "0\n0\n0\n1\n0\n2\n"),
    ("e", ". == . | fi", "0\n0\n0\n"),
    ("e", ".a == 2 | fi", "0\n1\n2\n"),
    ("e", ".a != 2 | fi", "0\n1\n2\n"),
    ("e", "(.a and true) | fi", "0\n1\n2\n"),
    ("e", "(true and .a) | fi", "0\n0\n0\n"),
    ("e", ".a as $x | $x | fi", "0\n1\n2\n"),
    ("e", ".a as $x | 5 | $x | fi", "0\n1\n2\n"),
    ("e", ". as $x | 5 | $x | fi", "0\n1\n2\n"),
    ("e", "5 as $x | .a | $x | fi", "0\n0\n0\n"),
    ("ea", "length | fi", "0\n0\n0\n"),
    ("ea", ".l | length | fi", "0\n1\n2\n"),
    ("ea", "tag | fi", "0\n0\n0\n"),
    ("ea", ".a | tag | fi", "0\n1\n2\n"),
    ("ea", "type | fi", "0\n0\n0\n"),
    ("ea", ".a | type | fi", "0\n1\n2\n"),
    ("ea", "kind | fi", "0\n0\n0\n"),
    ("ea", ".a | kind | fi", "0\n1\n2\n"),
    ("ea", "style | fi", "0\n0\n0\n"),
    ("ea", ".a | style | fi", "0\n1\n2\n"),
    ("ea", "anchor | fi", "0\n0\n0\n"),
    ("ea", ".a | anchor | fi", "0\n1\n2\n"),
    ("ea", "line | fi", "0\n0\n0\n"),
    ("ea", ".a | line | fi", "0\n1\n2\n"),
    ("ea", "column | fi", "0\n0\n0\n"),
    ("ea", ".a | column | fi", "0\n1\n2\n"),
    ("ea", "document_index | fi", "0\n0\n0\n"),
    ("ea", ".a | document_index | fi", "0\n1\n2\n"),
    ("ea", "filename | fi", "0\n0\n0\n"),
    ("ea", ".a | filename | fi", "0\n1\n2\n"),
    ("ea", "tostring | fi", "0\n0\n0\n"),
    ("ea", ".a | tostring | fi", "0\n1\n2\n"),
    ("ea", "to_json | fi", "0\n0\n0\n"),
    ("ea", ".a | to_json | fi", "0\n1\n2\n"),
    ("ea", "@json | fi", "0\n0\n0\n"),
    ("ea", ".a | @json | fi", "0\n1\n2\n"),
    ("ea", "has(\"a\") | fi", "0\n0\n0\n"),
    ("ea", ".m | has(\"x\") | fi", "0\n1\n2\n"),
    ("ea", "not | fi", "0\n0\n0\n"),
    ("ea", ".a | not | fi", "0\n1\n2\n"),
    ("ea", "path | fi", "0\n0\n0\n"),
    ("ea", ".a | path | fi", "0\n1\n2\n"),
    ("ea", "to_entries | fi", "0\n0\n0\n"),
    ("ea", ".m | to_entries | fi", "0\n1\n2\n"),
    ("ea", "to_entries | .[0] | fi", "0\n0\n0\n"),
    ("ea", ".m | to_entries | .[0] | fi", "0\n1\n2\n"),
    ("ea", "keys | fi", "0\n0\n0\n"),
    ("ea", ".m | keys | fi", "0\n0\n0\n"),
    ("ea", "with_entries(.) | fi", "0\n0\n0\n"),
    ("ea", ".m | with_entries(.) | fi", "0\n0\n0\n"),
    ("ea", "map(.) | fi", "0\n0\n0\n"),
    ("ea", ".l | map(.) | fi", "0\n0\n2\n"),
    ("ea", ".m | map(.) | fi", "0\n0\n2\n"),
    ("ea", ".l | sort | fi", "0\n1\n2\n"),
    ("ea", ".l | reverse | fi", "0\n1\n2\n"),
    ("ea", ".l | unique | fi", "0\n1\n2\n"),
    ("ea", "sort_keys(.) | fi", "0\n1\n2\n"),
    ("ea", ".m | sort_keys(.) | fi", "0\n1\n2\n"),
    ("ea", ".a | [] | fi", "0\n1\n2\n"),
    ("ea", ".a | {} | fi", "0\n"),
    ("ea", ".a | {\"x\": 1} | fi", "0\n1\n2\n"),
    ("ea", ".a | {\"x\": 1} | [] | fi", "0\n0\n0\n"),
    ("ea", ". | fi", "0\n1\n2\n"),
    ("ea", ".a | fi", "0\n1\n2\n"),
    ("ea", ".l[] | fi", "0\n0\n1\n"),
    ("ea", "select(.a > 1) | fi", "1\n2\n"),
    ("ea", "1 + .a | fi", "0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("ea", ".a + 1 | fi", "0\n0\n0\n1\n1\n1\n2\n2\n2\n"),
    ("ea", "(.a, 5) + 1 | fi", "0\n0\n0\n1\n1\n1\n2\n2\n2\n0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("ea", "(5, .a) + 1 | fi", "0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n1\n1\n1\n2\n2\n2\n"),
    ("ea", ". == . | fi", "0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("ea", ".a == 2 | fi", "0\n0\n0\n1\n1\n1\n2\n2\n2\n"),
    ("ea", ".a != 2 | fi", "0\n0\n0\n1\n1\n1\n2\n2\n2\n"),
    ("ea", "(.a and true) | fi", "0\n0\n0\n1\n1\n1\n2\n2\n2\n"),
    ("ea", "(true and .a) | fi", "0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("ea", ".a as $x | $x | fi", "0\n1\n2\n"),
    ("ea", ".a as $x | 5 | $x | fi", "0\n1\n2\n"),
    ("ea", ". as $x | 5 | $x | fi", "0\n1\n2\n"),
    ("ea", "5 as $x | .a | $x | fi", "0\n0\n0\n"),
    ("e", "(.a, 5) as $x | $x | fi", "0\n0\n1\n0\n2\n0\n"),
    ("e", "(5, .a) as $x | $x | fi", "0\n0\n0\n1\n0\n2\n"),
];

/// (`e` or `ea`, filter, yq's stdout under `-o=json -I=0`) over two multi-document files
/// (`a: 1\n---\na: 2\n` and `a: 3\n---\na: 4\n`).
#[rustfmt::skip]
const MULTIDOC_ROWS: &[(&str, &str, &str)] = &[
    ("e", "5 | di", "0\n0\n0\n0\n"),
    ("e", "5 | fi", "0\n0\n0\n0\n"),
    ("e", "5 | filename", "\"\"\n\"\"\n\"\"\n\"\"\n"),
    ("e", "(.a, 5) | di", "0\n0\n1\n0\n0\n0\n1\n0\n"),
    ("e", "(.a, 5) | fi", "0\n0\n0\n0\n1\n0\n1\n0\n"),
    ("e", "(.a, 5) | filename", "\"@DIR@/m1.yaml\"\n\"\"\n\"@DIR@/m1.yaml\"\n\"\"\n\"@DIR@/m2.yaml\"\n\"\"\n\"@DIR@/m2.yaml\"\n\"\"\n"),
    ("e", "[.] | di", "0\n0\n0\n0\n"),
    ("e", "[.] | .[0] | di", "0\n0\n0\n0\n"),
    ("e", "length | di", "0\n0\n0\n0\n"),
    ("e", ".a | length | di", "0\n1\n0\n1\n"),
    ("e", "keys | di", "0\n0\n0\n0\n"),
    ("e", ".a as $x | 5 | $x | di", "0\n1\n0\n1\n"),
    ("e", ".a as $x | 5 | $x | fi", "0\n0\n1\n1\n"),
    ("e", ".a as $x | 5 | $x | filename", "\"@DIR@/m1.yaml\"\n\"@DIR@/m1.yaml\"\n\"@DIR@/m2.yaml\"\n\"@DIR@/m2.yaml\"\n"),
    ("ea", "5 | di", "0\n0\n0\n0\n"),
    ("ea", "5 | fi", "0\n0\n0\n0\n"),
    ("ea", "5 | filename", "\"\"\n\"\"\n\"\"\n\"\"\n"),
    ("ea", "(.a, 5) | di", "0\n1\n0\n1\n0\n0\n0\n0\n"),
    ("ea", "(.a, 5) | fi", "0\n0\n1\n1\n0\n0\n0\n0\n"),
    ("ea", "(.a, 5) | filename", "\"@DIR@/m1.yaml\"\n\"@DIR@/m1.yaml\"\n\"@DIR@/m2.yaml\"\n\"@DIR@/m2.yaml\"\n\"\"\n\"\"\n\"\"\n\"\"\n"),
    ("ea", "[.] | di", "0\n"),
    ("ea", "[.] | .[0] | di", "0\n"),
    ("ea", "length | di", "0\n0\n0\n0\n"),
    ("ea", ".a | length | di", "0\n1\n0\n1\n"),
    ("ea", "keys | di", "0\n0\n0\n0\n"),
    ("ea", ".a as $x | 5 | $x | di", "0\n1\n0\n1\n"),
    ("ea", ".a as $x | 5 | $x | fi", "0\n0\n1\n1\n"),
    ("ea", ".a as $x | 5 | $x | filename", "\"@DIR@/m1.yaml\"\n\"@DIR@/m1.yaml\"\n\"@DIR@/m2.yaml\"\n\"@DIR@/m2.yaml\"\n"),
];

#[test]
fn per_node_origin_sparse_files_7180() -> Result<()> {
    run_rows(&["a: 1\n", "c: 3\n", "e: 5\n"], "f", SPARSE_ROWS)
}

#[test]
fn per_node_origin_operators_and_builtins_7180() -> Result<()> {
    run_rows(
        &[
            "a: 1\nl: [1, 2]\nm: {x: 1}\n",
            "a: 2\nl: [3]\nm: {y: 2}\n",
            "a: 3\nl: []\nm: {}\n",
        ],
        "r",
        RICH_ROWS,
    )
}

#[test]
fn per_node_origin_multidoc_files_7180() -> Result<()> {
    run_rows(
        &["a: 1\n---\na: 2\n", "a: 3\n---\na: 4\n"],
        "m",
        MULTIDOC_ROWS,
    )
}

/// (`e` or `ea`, filter, yq's stdout under `-o=json -I=0`) over three files with `a`, `b`, `l`
/// (including empty `[]`), ISO timestamps `t`, and unix seconds `u`: cross-document `$var`
/// origin isolation, empty-source `as` retries, `filter(...)` detachment, and datetime builtins.
#[rustfmt::skip]
const CROSS_DOC_AND_FILTER_ROWS: &[(&str, &str, &str)] = &[
    ("e", ".a as $x | ($x as $y | .b | fi)", "0\n1\n2\n"),
    ("e", ".a as $x | ($x + fi)", "1\n3\n5\n"),
    ("e", ".a as $x | ($x + .b) | fi", "0\n1\n2\n"),
    ("e", ".a as $x | {} | ($x, 5) | fi", "0\n0\n1\n0\n2\n0\n"),
    ("e", ".a as $x | [.] | $x | fi", "0\n1\n2\n"),
    ("e", ".a as $x | ($x and .b) | fi", "0\n1\n2\n"),
    ("e", ".a as $x | (.b and $x) | fi", "0\n1\n2\n"),
    ("e", "(select(false) | 5) as $x | .a | fi", "0\n1\n2\n"),
    ("e", "(select(false) | 5) as $x | $x | fi", "0\n0\n0\n"),
    ("e", ".l | filter(. > 0) | fi", "0\n0\n0\n"),
    ("e", ".u | from_unix | fi", "0\n1\n2\n"),
    ("e", ".t | to_unix | fi", "0\n1\n2\n"),
    ("e", ".t | tz(\"UTC\") | fi", "0\n1\n2\n"),
    ("e", ".t | format_datetime(\"2006\") | fi", "0\n1\n2\n"),
    ("ea", ".a as $x | ($x as $y | .b | fi)", "0\n1\n2\n0\n1\n2\n0\n1\n2\n"),
    ("ea", ".a as $x | ($x + fi)", "1\n2\n3\n2\n3\n4\n3\n4\n5\n"),
    ("ea", ".a as $x | ($x + .b) | fi", "0\n0\n0\n1\n1\n1\n2\n2\n2\n"),
    ("ea", ".a as $x | {} | ($x, 5) | fi", "0\n0\n1\n0\n2\n0\n"),
    ("ea", ".a as $x | [.] | $x | fi", "0\n1\n2\n"),
    ("ea", ".a as $x | ($x and .b) | fi", "0\n0\n0\n1\n1\n1\n2\n2\n2\n"),
    ("ea", ".a as $x | (.b and $x) | fi", "0\n1\n2\n0\n1\n2\n0\n1\n2\n"),
    ("ea", "(select(false) | 5) as $x | .a | fi", "0\n1\n2\n"),
    ("ea", "(select(false) | 5) as $x | $x | fi", "0\n"),
    ("ea", ".l | filter(. > 0) | fi", "0\n0\n0\n"),
    ("ea", ".u | from_unix | fi", "0\n1\n2\n"),
    ("ea", ".t | to_unix | fi", "0\n1\n2\n"),
    ("ea", ".t | tz(\"UTC\") | fi", "0\n1\n2\n"),
    ("ea", ".t | format_datetime(\"2006\") | fi", "0\n1\n2\n"),
];

#[test]
fn cross_doc_vars_filter_and_datetime_origin_7180() -> Result<()> {
    run_rows(
        &[
            "a: 1\nb: 10\nl: [1, 2]\nt: \"2024-01-01T00:00:00Z\"\nu: 1704067200\n",
            "a: 2\nb: 20\nl: [3]\nt: \"2024-01-02T00:00:00Z\"\nu: 1704153600\n",
            "a: 3\nb: 30\nl: []\nt: \"2024-01-03T00:00:00Z\"\nu: 1704240000\n",
        ],
        "c",
        CROSS_DOC_AND_FILTER_ROWS,
    )?;
    run_rows(
        &["1704067200\n", "1704153600\n", "1704240000\n"],
        "u",
        &[("e", "from_unix | fi", "0\n0\n0\n")],
    )?;
    run_rows(
        &[
            "\"2024-01-01T00:00:00Z\"\n",
            "\"2024-01-02T00:00:00Z\"\n",
            "\"2024-01-03T00:00:00Z\"\n",
        ],
        "t",
        &[
            ("e", "to_unix | fi", "0\n0\n0\n"),
            ("e", "tz(\"UTC\") | fi", "0\n0\n0\n"),
            ("e", "format_datetime(\"2006\") | fi", "0\n0\n0\n"),
        ],
    )?;
    // Nested `as` inside another `as`'s source expression: outer body keeps outer document origin.
    #[rustfmt::skip]
    const NESTED_AS_SOURCE_ROWS: &[(&str, &str, &str)] = &[
        ("e", "(1 | . as $x | .) as $y | fi", "0\n1\n"),
        ("e", "(1 | . as $x | .) as $y | .a | fi", "0\n1\n"),
        ("e", "(1 | . as $x | .) as $y | filename", "\"@DIR@/n1.yaml\"\n\"@DIR@/n2.yaml\"\n"),
        ("e", "(1 | . as $x | .) as $y | $y | fi", "0\n0\n"),
        ("ea", "(1 | . as $x | .) as $y | fi", "0\n1\n0\n1\n"),
        ("ea", "(1 | . as $x | .) as $y | .a | fi", "0\n1\n0\n1\n"),
        ("ea", "(1 | . as $x | .) as $y | filename", "\"@DIR@/n1.yaml\"\n\"@DIR@/n2.yaml\"\n\"@DIR@/n1.yaml\"\n\"@DIR@/n2.yaml\"\n"),
        ("ea", "(1 | . as $x | .) as $y | $y | fi", "0\n0\n"),
    ];
    run_rows(&["a: 1\n", "a: 2\n"], "n", NESTED_AS_SOURCE_ROWS)
}

/// (`e` or `ea`, filter, yq's stdout under `-o=json -I=0`) over scalar-root files (`5` and
/// `6\n---\n7`): root `[.] | .[0]` detaches to `0`, while pass-through, arithmetic, `$var`,
/// union, and `select` preserve non-zero `fi`/`di`/`filename` across files and documents.
#[rustfmt::skip]
const SCALAR_DOC_ROWS: &[(&str, &str, &str)] = &[
    ("e", "[.] | .[0] | fi", "0\n0\n0\n"),
    ("e", "[.] | .[0] | di", "0\n0\n0\n"),
    ("e", "[.] | .[0] | filename", "\"\"\n\"\"\n\"\"\n"),
    ("e", ". | fi", "0\n1\n1\n"),
    ("e", ". | di", "0\n0\n1\n"),
    ("e", ". | filename", "\"@DIR@/s1.yaml\"\n\"@DIR@/s2.yaml\"\n\"@DIR@/s2.yaml\"\n"),
    ("e", ". + 1 | fi", "0\n1\n1\n"),
    ("e", ". + 1 | di", "0\n0\n1\n"),
    ("e", ". as $x | 9 | $x | fi", "0\n1\n1\n"),
    ("e", ". as $x | 9 | $x | di", "0\n0\n1\n"),
    ("e", ". as $x | 9 | $x | filename", "\"@DIR@/s1.yaml\"\n\"@DIR@/s2.yaml\"\n\"@DIR@/s2.yaml\"\n"),
    ("e", "(., 9) | fi", "0\n0\n1\n0\n1\n0\n"),
    ("e", "(., 9) | di", "0\n0\n0\n0\n1\n0\n"),
    ("e", "select(. > 5) | fi", "1\n1\n"),
    ("e", "select(. > 5) | di", "0\n1\n"),
    ("ea", "[.] | .[0] | fi", "0\n"),
    ("ea", "[.] | .[0] | di", "0\n"),
    ("ea", "[.] | .[0] | filename", "\"\"\n"),
    ("ea", ". | fi", "0\n1\n1\n"),
    ("ea", ". | di", "0\n0\n1\n"),
    ("ea", ". | filename", "\"@DIR@/s1.yaml\"\n\"@DIR@/s2.yaml\"\n\"@DIR@/s2.yaml\"\n"),
    ("ea", ". + 1 | fi", "0\n0\n0\n1\n1\n1\n1\n1\n1\n"),
    ("ea", ". + 1 | di", "0\n0\n0\n0\n0\n0\n1\n1\n1\n"),
    ("ea", ". as $x | 9 | $x | fi", "0\n1\n1\n"),
    ("ea", ". as $x | 9 | $x | di", "0\n0\n1\n"),
    ("ea", ". as $x | 9 | $x | filename", "\"@DIR@/s1.yaml\"\n\"@DIR@/s2.yaml\"\n\"@DIR@/s2.yaml\"\n"),
    ("ea", "(., 9) | fi", "0\n1\n1\n0\n0\n0\n"),
    ("ea", "(., 9) | di", "0\n0\n1\n0\n0\n0\n"),
    ("ea", "select(. > 5) | fi", "1\n1\n"),
    ("ea", "select(. > 5) | di", "0\n1\n"),
];

/// (`e` or `ea`, filter, yq's stdout under `-o=json -I=0`) over three mapping files (`a: 1\nb: 10`,
/// `a: 2\nb: 20`, `a: 3\nb: 30`): root `[.a, .b] | .[1] | fi` detaches to `0`, while non-root
/// collects, multi-entry objects with literal siblings, and detaching `select(fi == 1)` keep
/// non-zero `fi`/`filename`.
#[rustfmt::skip]
const COLLECT_AND_SELECT_ORIGIN_ROWS: &[(&str, &str, &str)] = &[
    ("e", "[.a, .b] | .[1] | fi", "0\n0\n0\n"),
    ("ea", "[.a, .b] | .[1] | fi", "0\n"),
    ("e", ".a | [.] | .[0] | fi", "0\n1\n2\n"),
    ("ea", ".a | [.] | .[0] | fi", "0\n1\n2\n"),
    ("e", ".a | [., .] | .[1] | fi", "0\n1\n2\n"),
    ("ea", ".a | [., .] | .[1] | fi", "0\n1\n2\n"),
    ("e", ".a | [.] | .[0] | filename", "\"@DIR@/k1.yaml\"\n\"@DIR@/k2.yaml\"\n\"@DIR@/k3.yaml\"\n"),
    ("ea", ".a | [.] | .[0] | filename", "\"@DIR@/k1.yaml\"\n\"@DIR@/k2.yaml\"\n\"@DIR@/k3.yaml\"\n"),
    ("e", "select(fi == 1) | fi", "1\n"),
    ("ea", "select(fi == 1) | fi", "1\n"),
    ("e", "select(fi == 1) | .a | fi", "1\n"),
    ("ea", "select(fi == 1) | .a | fi", "1\n"),
    ("e", "{\"k1\": 5, \"k2\": fi}", "{\"k1\":5,\"k2\":0}\n{\"k1\":5,\"k2\":1}\n{\"k1\":5,\"k2\":2}\n"),
    ("ea", "{\"k1\": 5, \"k2\": fi}", "{\"k1\":5,\"k2\":0}\n{\"k1\":5,\"k2\":1}\n{\"k1\":5,\"k2\":2}\n"),
    ("e", "{\"k1\": 5, \"k2\": .a} | fi", "0\n1\n2\n"),
    ("ea", "{\"k1\": 5, \"k2\": .a} | fi", "0\n1\n2\n"),
];

#[test]
fn scalar_documents_and_nonzero_collect_origin_7180() -> Result<()> {
    run_rows(&["5\n", "6\n---\n7\n"], "s", SCALAR_DOC_ROWS)?;
    run_rows(
        &["a: 1\nb: 10\n", "a: 2\nb: 20\n", "a: 3\nb: 30\n"],
        "k",
        COLLECT_AND_SELECT_ORIGIN_ROWS,
    )
}
