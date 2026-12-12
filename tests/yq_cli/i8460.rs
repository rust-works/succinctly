//! #8460: `parent` (and sibling path-context reads) after a slice across unions (comma of slices,
//! `(., parent)` branch-major unions, nested commas, `--eval-all`) and alias targets, matching
//! Homebrew yq v4.53.3 (`-o=json -I=0` unless noted).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "a: [1, 2, 3]\nb: [10, 20, 30, 40]\nk: 1\nn: null\n";
const OBJ_DOC: &str = "a: [1, 2, 3]\nb: [{x: 1}, {x: 2}, {x: 3}]\nk: 1\n";
const COMMENT_DOC: &str = "\
a:
  - 1 # c1
  - 2 # c2
  - 3 # c3
b:
  - 10
  - 20
  - 30 # c30
  - 40 # c40
";
const ALIAS_DOC: &str = "\
x: &x [5, 6, 7]
d: *x
a: [1, 2, 3]
e: [*x, [8, 9]]
m: &m {p: 1}
f: [*m, {p: 2}]
k: 1
";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

fn check_ea(docs: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    check_ea_args(docs, &[], rows)
}

fn check_ea_args(docs: &[&str], extra_args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let mut files = Vec::with_capacity(docs.len());
    for doc in docs {
        let mut f = NamedTempFile::new()?;
        write!(f, "{doc}")?;
        files.push(f);
    }
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    let mut args = vec!["--eval-all", "-o=json", "-I=0"];
    args.extend_from_slice(extra_args);
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "ea {extra_args:?} {filter}"
        );
    }
    Ok(())
}

/// 1. Comma of slices preserves each slice's parent, index, path, and live element metadata.
#[test]
fn comma_of_slices_preserves_slice_parent_8460() -> Result<()> {
    check(
        DOC,
        &[
            (
                "(.a[1:][], .b[2:][]) | parent",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            ("(.a[1:][], .b[2:][]) | (parent | length)", "2\n2\n2\n2\n"),
            ("(.a[1:][], .b[2:][]) | parent | length", "2\n2\n2\n2\n"),
            (
                "(.a[1:][], .b[2:][]) | parent(0)",
                "2\n3\n30\n40\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | parent(1)",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | parent(2) | keys",
                "[\"a\",\"b\",\"k\",\"n\"]\n[\"a\",\"b\",\"k\",\"n\"]\n[\"a\",\"b\",\"k\",\"n\"]\n[\"a\",\"b\",\"k\",\"n\"]\n",
            ),
            ("(.a[1:][], .b[2:][]) | parent(3)", ""),
            (
                "(.a[1:][], .b[2:][]) | path",
                "[\"a\",0]\n[\"a\",1]\n[\"b\",0]\n[\"b\",1]\n",
            ),
            ("(.a[1:][], .b[2:][]) | key", "0\n1\n0\n1\n"),
            (
                "(.a[(1+0):][], .b[(1+1):][]) | parent",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                ".k as $i | (.a[$i:][], .b[($i+1):][]) | parent",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "(.a[1:] | .[], .b[2:] | .[]) | parent",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "(.a[1:] | .[], .b[2:] | .[]) | (parent | length)",
                "2\n2\n2\n2\n",
            ),
            ("(.a[1:][0], .b[2:][0]) | parent", "[2,3]\n[30,40]\n"),
            ("(.a[1:][0], .b[2:][0]) | (parent | length)", "2\n2\n"),
            (
                "(.a[1:], .b[2:]) | parent | keys",
                "[\"a\",\"b\",\"k\",\"n\"]\n[\"a\",\"b\",\"k\",\"n\"]\n",
            ),
            (
                "(.a[1:], .b[2:]) | .[] | parent",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | (., parent)",
                "2\n3\n30\n40\n[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | [., parent]",
                "[2,[2,3]]\n[3,[2,3]]\n[30,[30,40]]\n[40,[30,40]]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | {\"v\": ., \"p\": parent}",
                "{\"v\":2,\"p\":[2,3]}\n{\"v\":3,\"p\":[2,3]}\n{\"v\":30,\"p\":[30,40]}\n{\"v\":40,\"p\":[30,40]}\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | (parent, .)",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n2\n3\n30\n40\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | (., parent) | key",
                "0\n1\n0\n1\n\"a\"\n\"a\"\n\"b\"\n\"b\"\n",
            ),
            (
                "(.a[], .b[2:][]) | parent",
                "[1,2,3]\n[1,2,3]\n[1,2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "(.a[1:][], .b[]) | parent",
                "[2,3]\n[2,3]\n[10,20,30,40]\n[10,20,30,40]\n[10,20,30,40]\n[10,20,30,40]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | select(true) | parent",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | select(. > 2) | parent",
                "[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | select(key == 0) | parent",
                "[2,3]\n[30,40]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | select(key == 0) | (., parent)",
                "2\n30\n[2,3]\n[30,40]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | (. as $v | parent)",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "[(.a[1:][], .b[2:][]) | parent]",
                "[[2,3],[2,3],[30,40],[30,40]]\n",
            ),
            (
                ". | [(.a[1:][], .b[2:][]) | (., parent)]",
                "[2,3,30,40,[2,3],[2,3],[30,40],[30,40]]\n",
            ),
            (
                ". | [((.a[1:][], .b[2:][]) | (., parent)) | key]",
                "[0,1,0,1,\"a\",\"a\",\"b\",\"b\"]\n",
            ),
            (
                ". | [(.a[1:][], .b[2:][]) | (., parent)][0]",
                "2\n",
            ),
            (
                "((.a[1:][], .b[2:][]), .a[:1][]) | parent",
                "[2,3]\n[2,3]\n[30,40]\n[30,40]\n[1]\n",
            ),
            (
                "(.a[-2:][], .b[:-1][]) | parent",
                "[2,3]\n[2,3]\n[10,20,30]\n[10,20,30]\n[10,20,30]\n",
            ),
            (
                "(.a[1:][1:][], .b[1:][1:][]) | parent",
                "[3]\n[30,40]\n[30,40]\n",
            ),
            ("(.a[10:][], .b[2:][]) | parent", "[30,40]\n[30,40]\n"),
            ("(.a[10:][], .b[10:][]) | parent", ""),
            ("(.a[1:][], .n[1:][]) | parent", "[2,3]\n[2,3]\n"),
        ],
    )?;
    check(
        COMMENT_DOC,
        &[
            ("(.a[1:][], .b[2:][]) | line", "3\n4\n8\n9\n"),
            (
                "(.a[1:][], .b[2:][]) | line_comment",
                "\"c2\"\n\"c3\"\n\"c30\"\n\"c40\"\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | (line_comment, parent)",
                "\"c2\"\n\"c3\"\n\"c30\"\n\"c40\"\n[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | (line, parent)",
                "3\n4\n8\n9\n[2,3]\n[2,3]\n[30,40]\n[30,40]\n",
            ),
            ("(.a[1:][], .b[2:][]) | parent | line", "0\n0\n0\n0\n"),
            (
                "(.a[1:], .b[1:]) | .[] | [key, line]",
                "[0,3]\n[1,4]\n[0,7]\n[1,8]\n[2,9]\n",
            ),
        ],
    )
}

/// 2. `(., parent)` and sibling unions after a slice run branch-major and keep the slice parent.
#[test]
fn union_after_slice_is_branch_major_and_keeps_slice_parent_8460() -> Result<()> {
    check(
        OBJ_DOC,
        &[
            (".a[1:][] | (., parent)", "2\n3\n[2,3]\n[2,3]\n"),
            ("[.a[1:][] | (., parent)]", "[2,3,[2,3],[2,3]]\n"),
            (". | [.a[1:][] | (., parent)]", "[2,3,[2,3],[2,3]]\n"),
            (".a[1:] | [.[] | (., parent)]", "[2,3,[2,3],[2,3]]\n"),
            (".a[1:][] | (parent, .)", "[2,3]\n[2,3]\n2\n3\n"),
            ("[.a[1:][] | (parent, .)]", "[[2,3],[2,3],2,3]\n"),
            (".a[1:][] | [., parent]", "[2,[2,3]]\n[3,[2,3]]\n"),
            (".a[1:][] | (key, parent)", "0\n1\n[2,3]\n[2,3]\n"),
            (
                ".a[1:][] | (path, parent)",
                "[\"a\",0]\n[\"a\",1]\n[2,3]\n[2,3]\n",
            ),
            (".a[1:][] | (., parent | length)", "2\n3\n2\n2\n"),
            (".a[1:][] | (., (parent | length))", "2\n3\n2\n2\n"),
            (".a[1:][] | (., key)", "2\n3\n0\n1\n"),
            (".a[1:][] | (., path)", "2\n3\n[\"a\",0]\n[\"a\",1]\n"),
            (".a[1:][] | (., parent) | length", "1\n1\n2\n2\n"),
            (".a[1:][] | (., parent) | key", "0\n1\n\"a\"\n\"a\"\n"),
            (
                ".a[1:][] | (., parent) | path",
                "[\"a\",0]\n[\"a\",1]\n[\"a\"]\n[\"a\"]\n",
            ),
            (".a[1:][] | (parent, parent(2)) | length", "2\n2\n3\n3\n"),
            (".a[1:][] | (., (parent | .[]))", "2\n3\n2\n3\n2\n3\n"),
            (
                ".a[1:][] | (., (key, parent))",
                "2\n3\n0\n1\n[2,3]\n[2,3]\n",
            ),
            ("[.a[1:][] | (., (key, parent))]", "[2,3,0,1,[2,3],[2,3]]\n"),
            (
                ".a[1:][] | (., . + 1) | path",
                "[\"a\",0]\n[\"a\",1]\n[\"a\",0]\n[\"a\",1]\n",
            ),
            (".a[1:][] | (., . + 1) | key", "0\n1\n0\n1\n"),
            (
                ".a[1:][] | (., . + 1) | parent",
                "[2,3]\n[2,3]\n[2,3]\n[2,3]\n",
            ),
            (".a[1:][0] | (., parent)", "2\n[2,3]\n"),
            (".a[1:][0] | (parent, .)", "[2,3]\n2\n"),
            (".a[(1+0):][] | (., parent)", "2\n3\n[2,3]\n[2,3]\n"),
            (".k as $i | .a[$i:][] | (., parent)", "2\n3\n[2,3]\n[2,3]\n"),
            (".a[1:] | .[] | (., parent)", "2\n3\n[2,3]\n[2,3]\n"),
            (".a[1:][1:][] | (., parent)", "3\n[3]\n"),
            (".a[1:][] | select(key == 0) | (., parent)", "2\n[2,3]\n"),
            (".b[1:][].x | (., parent)", "2\n3\n{\"x\":2}\n{\"x\":3}\n"),
            (
                ".b[1:][].x | (., parent, parent(2))",
                "2\n3\n{\"x\":2}\n{\"x\":3}\n[{\"x\":2},{\"x\":3}]\n[{\"x\":2},{\"x\":3}]\n",
            ),
            (".b[1:][].x | (., (parent | length))", "2\n3\n1\n1\n"),
            (".b[1:][].x | (., (parent(2) | length))", "2\n3\n2\n2\n"),
            (
                ".k as $i | .b[$i:][].x | (., parent)",
                "2\n3\n{\"x\":2}\n{\"x\":3}\n",
            ),
            (
                "(.a[1:][], .b[1:][].x) | (., parent)",
                "2\n3\n2\n3\n[2,3]\n[2,3]\n{\"x\":2}\n{\"x\":3}\n",
            ),
            ("(.a[1:][], .b[1:][].x) | (parent | length)", "2\n2\n1\n1\n"),
            (
                "(.a[1:][], .b[1:][]) | select(key == 0) | (., parent)",
                "2\n{\"x\":2}\n[2,3]\n[{\"x\":2},{\"x\":3}]\n",
            ),
            ("(.b[1:][], .b[2:][]) | .x | parent | length", "1\n1\n1\n"),
            // Non-slice baseline inside `[...]` through a pipe.
            (
                ". | [.a[] | (., parent)]",
                "[1,2,3,[1,2,3],[1,2,3],[1,2,3]]\n",
            ),
            (
                ".b[].x | (., parent)",
                "1\n2\n3\n{\"x\":1}\n{\"x\":2}\n{\"x\":3}\n",
            ),
            // `with_dtf` scope wrapping a union after a slice preserves the slice position.
            (
                ".a[1:][] | with_dtf(\"2006\"; (., parent))",
                "2\n3\n[2,3]\n[2,3]\n",
            ),
            (
                ".b[1:][].x | with_dtf(\"2006\"; (., parent))",
                "2\n3\n{\"x\":2}\n{\"x\":3}\n",
            ),
            (
                ".a[1:][] | with_dtf(\"2006\"; .) | parent",
                "[2,3]\n[2,3]\n",
            ),
        ],
    )?;
    check(
        COMMENT_DOC,
        &[
            (".a[1:][] | (., line)", "2\n3\n3\n4\n"),
            (".a[1:][] | (., (parent | line))", "2\n3\n0\n0\n"),
            (
                ".a[1:][] | (line_comment, parent)",
                "\"c2\"\n\"c3\"\n[2,3]\n[2,3]\n",
            ),
            (".a[1:] | .[] | ([key, line], 5)", "[0,3]\n[1,4]\n5\n5\n"),
        ],
    )?;
    // Root-sequence slices and built values.
    check(
        "[1, 2, 3, 4]\n",
        &[
            (
                "(.[1:][], .[2:][]) | parent",
                "[2,3,4]\n[2,3,4]\n[2,3,4]\n[3,4]\n[3,4]\n",
            ),
            ("(.[1:][], .[2:][]) | (parent | length)", "3\n3\n3\n2\n2\n"),
            (
                ".[1:][] | (., parent)",
                "2\n3\n4\n[2,3,4]\n[2,3,4]\n[2,3,4]\n",
            ),
            (".[1:][] | (., parent(2))", "2\n3\n4\n"),
            (
                ".[1:][] | (key, path, parent)",
                "0\n1\n2\n[0]\n[1]\n[2]\n[2,3,4]\n[2,3,4]\n[2,3,4]\n",
            ),
        ],
    )?;
    check(
        "null\n",
        &[
            (
                "[1, 2, 3] | (.[1:][], .[2:][]) | parent",
                "[2,3]\n[2,3]\n[3]\n",
            ),
            ("[1, 2, 3] | .[1:][] | (., parent)", "2\n3\n[2,3]\n[2,3]\n"),
            (
                "{\"a\": [1, 2, 3], \"b\": [10, 20, 30]} | (.a[1:][], .b[1:][]) | parent",
                "[2,3]\n[2,3]\n[20,30]\n[20,30]\n",
            ),
            (
                "{\"a\": [1, 2, 3]} | .a[1:][] | (., parent)",
                "2\n3\n[2,3]\n[2,3]\n",
            ),
        ],
    )
}

/// Alias targets slice to empty (emitting nothing for `.d[1:][] | parent`) and alias elements
/// inside slices keep anchor navigation through unions.
#[test]
fn alias_targets_and_alias_elements_with_slice_unions_8460() -> Result<()> {
    check(
        ALIAS_DOC,
        &[
            (".d[1:]", "[]\n"),
            (".d[1:][]", ""),
            (".d[1:][] | parent", ""),
            (".d[1:][] | (parent | length)", ""),
            (".d[1:][] | parent | length", ""),
            (".d[1:][] | (., parent)", ""),
            (".d[(1+0):][] | parent", ""),
            ("(.a[1:][], .d[1:][]) | parent", "[2,3]\n[2,3]\n"),
            ("(.d[1:][], .a[1:][]) | parent", "[2,3]\n[2,3]\n"),
            ("(.d[1:][], .a[1:][]) | (., parent)", "2\n3\n[2,3]\n[2,3]\n"),
            (".e[0][1:][] | parent", ""),
            (".e[0:][0][1:][] | parent", ""),
            (
                ".e[0:][] | (., parent)",
                "[5,6,7]\n[8,9]\n[[5,6,7],[8,9]]\n[[5,6,7],[8,9]]\n",
            ),
            (
                ".f[0:][] | .p | (., parent, path)",
                "1\n2\n{\"p\":1}\n{\"p\":2}\n[\"m\",\"p\"]\n[\"f\",1,\"p\"]\n",
            ),
            (
                "(.f[0:][0], .f[0:][1]) | .p | (., parent, path)",
                "1\n2\n{\"p\":1}\n{\"p\":2}\n[\"m\",\"p\"]\n[\"f\",1,\"p\"]\n",
            ),
            (
                "(.f[0:][0], .f[0:][1]) | select(key == 0) | .p | path",
                "[\"m\",\"p\"]\n",
            ),
            (".x[1:][] | parent", "[6,7]\n[6,7]\n"),
            (".d[] | parent", "[5,6,7]\n[5,6,7]\n[5,6,7]\n"),
        ],
    )
}

/// 4. `--eval-all` single-doc, multi-doc, root-sequence, and alias cases.
#[test]
fn eval_all_slice_unions_and_aliases_8460() -> Result<()> {
    let d1 = "a: [1, 2, 3]\nb: [10, 20, 30, 40]\nc: [{x: 1}, {x: 2}, {x: 3}]\n";
    let d2 = "a: [4, 5, 6]\nb: [50, 60, 70, 80]\nc: [{x: 4}, {x: 5}, {x: 6}]\n";
    check_ea(
        &[d1, d2],
        &[
            (
                "(.a[1:][], .b[2:][]) | parent",
                "[2,3]\n[2,3]\n[5,6]\n[5,6]\n[30,40]\n[30,40]\n[70,80]\n[70,80]\n",
            ),
            (
                "(.a[1:][], .b[2:][]) | (parent | length)",
                "2\n2\n2\n2\n2\n2\n2\n2\n",
            ),
            (
                ".a[1:][] | (., parent)",
                "2\n3\n5\n6\n[2,3]\n[2,3]\n[5,6]\n[5,6]\n",
            ),
            (
                "[.a[1:][] | (., parent)]",
                "[2,3,[2,3],[2,3],5,6,[5,6],[5,6]]\n",
            ),
            (
                ".c[1:][].x | (., parent)",
                "2\n3\n5\n6\n{\"x\":2}\n{\"x\":3}\n{\"x\":5}\n{\"x\":6}\n",
            ),
            (
                ".c[1:][].x | (., (parent | length))",
                "2\n3\n5\n6\n1\n1\n1\n1\n",
            ),
        ],
    )?;
    // Multi-document YAML in one file: `document_index` tracks each document across slice unions.
    let multi = format!("{d1}---\n{d2}");
    check_ea(
        &[&multi],
        &[
            (
                "(.a[1:][], .b[2:][]) | (parent, document_index)",
                "[2,3]\n[2,3]\n[5,6]\n[5,6]\n[30,40]\n[30,40]\n[70,80]\n[70,80]\n0\n0\n1\n1\n0\n0\n1\n1\n",
            ),
            (
                ".a[1:][] | (document_index, parent)",
                "0\n0\n1\n1\n[2,3]\n[2,3]\n[5,6]\n[5,6]\n",
            ),
        ],
    )?;
    // Root-sequence slices under `--eval-all` stay detached (`document_index == 0`).
    check_ea(
        &["[1, 2, 3, 4]\n", "[10, 20, 30, 40]\n"],
        &[
            (
                "(.[1:][], .[2:][]) | parent",
                "[2,3,4]\n[2,3,4]\n[2,3,4]\n[20,30,40]\n[20,30,40]\n[20,30,40]\n[3,4]\n[3,4]\n[30,40]\n[30,40]\n",
            ),
            (
                ".[1:][] | (., parent, document_index)",
                "2\n3\n4\n20\n30\n40\n[2,3,4]\n[2,3,4]\n[2,3,4]\n[20,30,40]\n[20,30,40]\n[20,30,40]\n0\n0\n0\n0\n0\n0\n",
            ),
        ],
    )?;
    // Aliases under `--eval-all`.
    check_ea(
        &[ALIAS_DOC],
        &[
            (".d[1:][] | parent", ""),
            ("(.a[1:][], .d[1:][]) | parent", "[2,3]\n[2,3]\n"),
            (
                "(.f[0:][0], .f[0:][1]) | .p | (., parent, path)",
                "1\n2\n{\"p\":1}\n{\"p\":2}\n[\"m\",\"p\"]\n[\"f\",1,\"p\"]\n",
            ),
            (
                "(.f[0:][0], .f[0:][1]) | select(key == 0) | .p | path",
                "[\"m\",\"p\"]\n",
            ),
        ],
    )
}

/// Multi-file `--eval-all`: ancestor `base_cache` must distinguish cursors from different files
/// sharing a `bp_pos`, and non-`Union` list stages (`Collect`, `Binary`, `Alternative`, ...)
/// preceding a trailing slice run must preserve slice positions.
#[test]
fn eval_all_cross_file_base_cache_and_list_stages_8460() -> Result<()> {
    let f1 = "a: [1, 2, 3]\nb: [10, 20, 30, 40]\nx: 100\n";
    let f2 = "a: [4, 5, 6]\nb: [50, 60, 70, 80]\nx: 200\n";
    let j1 = "{\"a\":[1,2,3],\"b\":[10,20,30,40],\"x\":100}\n";
    let j2 = "{\"a\":[4,5,6],\"b\":[50,60,70,80],\"x\":200}\n";

    let binary_parent_out = format!(
        "{}{}{}{}{}",
        "[2,3,10,20,30,40]\n".repeat(6),
        "[2,3,50,60,70,80]\n".repeat(6),
        "[5,6,10,20,30,40]\n".repeat(6),
        "[5,6,50,60,70,80]\n".repeat(6),
        "[30,40]\n[30,40]\n[70,80]\n[70,80]\n",
    );
    let binary_nested_union_out = format!(
        "{}{}{}{}{}{}{}{}{}",
        "[2,3,10,20,30,40]\n".repeat(6),
        "[2,3,50,60,70,80]\n".repeat(6),
        "[5,6,10,20,30,40]\n".repeat(6),
        "[5,6,50,60,70,80]\n".repeat(6),
        "[3,10,20,30,40]\n".repeat(5),
        "[3,50,60,70,80]\n".repeat(5),
        "[6,10,20,30,40]\n".repeat(5),
        "[6,50,60,70,80]\n".repeat(5),
        "[30,40]\n[30,40]\n[70,80]\n[70,80]\n",
    );
    let rows: &[(&str, &str)] = &[
        (
            "(.a[1:][], .a[2:][]) | (parent(2).x + 1)",
            "101\n101\n201\n201\n101\n201\n",
        ),
        (
            "(.a[1:][], .b[2:][]) | (. + parent(2).x)",
            "102\n103\n205\n206\n130\n140\n270\n280\n",
        ),
        (
            "(.a[1:][], .a[2:][]) | select(parent(2).x == 200) | parent",
            "[5,6]\n[5,6]\n[6]\n",
        ),
        (
            "(.a[1:][], .a[2:][]) | select(parent(2).x == 100) | parent",
            "[2,3]\n[2,3]\n[3]\n",
        ),
        (
            "([1, 2, 3] | .[1:][], .b[2:][]) | parent",
            "[2,3,1,2,3]\n[2,3,1,2,3]\n[2,3,1,2,3]\n[2,3,1,2,3]\n[2,3,1,2,3]\n[30,40]\n[30,40]\n[70,80]\n[70,80]\n",
        ),
        (
            "([1, 2, 3] | .[1:][], .b[2:][]) | (., parent)",
            "2\n3\n1\n2\n3\n30\n40\n70\n80\n[2,3,1,2,3]\n[2,3,1,2,3]\n[2,3,1,2,3]\n[2,3,1,2,3]\n[2,3,1,2,3]\n[30,40]\n[30,40]\n[70,80]\n[70,80]\n",
        ),
        (
            "([.a] | .[0][1:][], .b[2:][]) | parent",
            "[2,3]\n[2,3]\n[30,40]\n[30,40]\n[70,80]\n[70,80]\n",
        ),
        (
            "((.a + .b) | .[1:][], .b[2:][]) | parent",
            &binary_parent_out,
        ),
        (
            "((.missing // .a) | .[1:][], .b[2:][]) | parent",
            "[2,3]\n[2,3]\n[5,6]\n[5,6]\n[2,3]\n[2,3]\n[5,6]\n[5,6]\n[30,40]\n[30,40]\n[70,80]\n[70,80]\n",
        ),
        (
            "((.a + .b) | (.[1:][], .[2:][]), .b[2:][]) | parent",
            &binary_nested_union_out,
        ),
    ];

    check_ea(&[f1, f2], rows)?;
    check_ea_args(&[j1, j2], &["-p=json"], rows)?;

    // Separate YAML and JSON indices get distinct `document_token()` values even when `same_node`
    // matches on `bp_pos`, keeping `base_cache` isolated across files under `--eval-all`.
    use succinctly::jq::document::DocumentCursor;
    let yi1 = succinctly::yaml::YamlIndex::build(f1.as_bytes())?;
    let yi2 = succinctly::yaml::YamlIndex::build(f2.as_bytes())?;
    let yc1 = yi1.root(f1.as_bytes());
    let yc2 = yi2.root(f2.as_bytes());
    assert_eq!(yc1.document_token(), yc1.document_token());
    assert_ne!(yc1.document_token(), yc2.document_token());

    let ji1 = succinctly::json::JsonIndex::build(j1.as_bytes());
    let ji2 = succinctly::json::JsonIndex::build(j2.as_bytes());
    let jc1 = ji1.root(j1.as_bytes());
    let jc2 = ji2.root(j2.as_bytes());
    assert_eq!(jc1.document_token(), jc1.document_token());
    assert_ne!(jc1.document_token(), jc2.document_token());
    Ok(())
}

/// 5. Errors inside slice unions / `select` propagate cleanly and discard earlier branch outputs.
#[test]
fn errors_in_slice_unions_propagate_cleanly_8460() -> Result<()> {
    for filter in [
        "(.a[1:][], error(\"e\")) | parent",
        ".a[1:][] | (., error(\"e\"))",
        ".a[1:][] | select(error(\"e\")) | (., parent)",
        "(.a[1:][], .b[2:][]) | select(if key == 1 then error(\"e\") else true end) | parent",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}

/// 6. Slice-union position reads remain linear in the slice size (shared ancestor decode cache).
#[test]
fn slice_union_position_reads_are_linear_8460() -> Result<()> {
    let n: usize = 20_000;
    let mut doc = String::from("a:\n");
    for i in 0..n {
        doc.push_str(&format!("  - {i}\n"));
    }
    doc.push_str("b:\n");
    for i in 0..n {
        doc.push_str(&format!("  - {i}\n"));
    }
    let mut file = NamedTempFile::new()?;
    write!(file, "{doc}")?;
    for (filter, expected_lines) in [
        (
            "(.a[1:][], .b[2:][]) | (parent | length)",
            (n - 1) + (n - 2),
        ),
        (".a[1:][] | (., (parent | length))", 2 * (n - 1)),
    ] {
        let started = std::time::Instant::now();
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-o=json", "-I=0"])?;
        let elapsed = started.elapsed();
        assert_eq!(
            (stdout.lines().count(), code),
            (expected_lines, 0),
            "{filter}: {stderr}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(30),
            "{filter} took {elapsed:?}"
        );
    }
    Ok(())
}
