//! #8497: under `--eval-all` (`ea`) over several documents, computed index keys follow yq v4.53.3's
//! per-construct context model:
//!
//! - At the top level (`EvaluateTogether: true`) — including reads, `=`, `|=`, compound writes
//!   (`+=`, `-=`, `*=`), `del`, metadata writes, `as` sources, binary ops, `//`, `and`/`or`, and
//!   `ireduce` — a direct computed key (`.a[.k]`, `.a[.zz]`) reads across the whole document list
//!   (read-only, with `EvaluateTogether` cleared inside the key), while a key after a field step or
//!   fan-out (`.x.a[.i]`, `.l[].a[.i]`, `.l[] | .a[.i]`) reads the first node across all documents.
//! - Inside per-document / per-candidate constructs (`[...]`, `{...}`, `select(...)`, `with` / `|=`
//!   update bodies, `map(...)`, and `. as $d | $d...`), the computed key reads each document's own
//!   sub-context.
//! - Single-document `--eval-all`, plain multi-document runs, and `jq` mode stay untouched.
//!
//! Every yq row below was captured live from yq v4.53.3 (`ea -o=json -I=0` unless noted), and every
//! jq-mode row from jq 1.7.1.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

const E0: &str = "l: []\n";
const E1: &str = "l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}]\n";
const E2: &str = "l: [{a: [5, 6], i: 0}, {a: [7, 8]}]\n";
const K1: &str = "a: [1, 2]\nk: 0\n";
const K2: &str = "a: [3, 4]\nk: 1\n";
const H1: &str = "x: {a: [5, 6], i: 1}\ni: 0\n";
const H4: &str = "x: {a: [7, 8], i: 0}\n";
const H5: &str = "x: {a: [7, 8], i: 1}\ni: 1\n";
const Z1: &str = "a: [1, 2, 3]\n";
const Z2: &str = "a: [4, 5]\n";
const P1: &str = "a: [1, 2, 3]\nk: 1\n";
const P2: &str = "a: [4, 5]\nzz: 0\n";

fn check_files(texts: &[&str], args: &[&str], rows: &[(&str, &str, &str, i32)]) -> Result<()> {
    let files: Vec<NamedTempFile> = texts
        .iter()
        .map(|text| {
            let mut file = NamedTempFile::new()?;
            write!(file, "{text}")?;
            Ok(file)
        })
        .collect::<Result<_>>()?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    for (filter, out, err, want_code) in rows {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, *err, *want_code),
            "{filter} over {texts:?} with {args:?}"
        );
    }
    Ok(())
}

/// Every row from #8497's issue table (rows 1–14), captured live against yq v4.53.3.
#[test]
fn issue_8497_matrix_matches_yq_v4_53_3() -> Result<()> {
    let ea = ["--eval-all", "-o=json", "-I=0"];
    // Rows 1, 2, 6, 7, 9, 10, 11, 12, 13 over E1, E2
    check_files(
        &[E1, E2],
        &ea,
        &[
            ("[.l[].a[.i]]", "[2,4,5,7]\n", "", 0),
            ("[.l[].a[.i]] as $v | $v", "[2,4,5,7]\n", "", 0),
            (
                ".l[].a[.i] = 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5,9],\"i\":0},{\"a\":[7,9]}]}\n",
                "",
                0,
            ),
            (".l[].a[.i]", "2\n4\n6\n8\n", "", 0),
            (
                "{\"y\": .l[].a[.i]}",
                "{\"y\":2}\n{\"y\":4}\n{\"y\":5}\n{\"y\":7}\n",
                "",
                0,
            ),
            (". as $d | $d.l[].a[.i]", "2\n4\n5\n7\n", "", 0),
            (".l as $l | $l[].a[.i]", "2\n4\n5\n7\n", "", 0),
            (
                "with(.l; .[].a[.i] = 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}\n",
                "",
                0,
            ),
            (
                ".[] |= (.[].a[.i] = 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}\n",
                "",
                0,
            ),
        ],
    )?;
    // Rows 3, 4 over K1, K2
    check_files(
        &[K1, K2],
        &ea,
        &[
            (".a[.k]", "1\n2\n3\n4\n", "", 0),
            (
                ".a[.k] = 9",
                "{\"a\":[9,9],\"k\":0}\n{\"a\":[9,9],\"k\":1}\n",
                "",
                0,
            ),
        ],
    )?;
    // Rows 5, 8 over H1, H5 and H1, H4
    check_files(&[H1, H5], &ea, &[(".x.a[.i]", "6\n8\n", "", 0)])?;
    check_files(&[H1, H4], &ea, &[(".x.a[.i]", "6\n8\n", "", 0)])?;
    // Row 14 over Z1, Z2 (absent key across all docs splats)
    check_files(
        &[Z1, Z2],
        &ea,
        &[
            (".a[.zz]", "1\n2\n3\n4\n5\n", "", 0),
            (".a[.zz] = 9", "{\"a\":[9,9,9]}\n{\"a\":[9,9]}\n", "", 0),
        ],
    )
}

/// Writes (`|=`, `+=`, `del`, `line_comment =`, `style =`, key renames), explicit pipes, `map`,
/// `select`, `with`, and `as` variants over multiple documents.
#[test]
fn eval_all_writes_pipes_select_map_and_as_8497() -> Result<()> {
    let ea = ["--eval-all", "-o=json", "-I=0"];
    check_files(
        &[E1, E2],
        &ea,
        &[
            (
                "del(.l[].a[.i])",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5],\"i\":0},{\"a\":[7]}]}\n",
                "",
                0,
            ),
            (
                ".l[].a[.i] |= . + 10",
                "{\"l\":[{\"a\":[1,12],\"i\":1},{\"a\":[3,14],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5,16],\"i\":0},{\"a\":[7,18]}]}\n",
                "",
                0,
            ),
            (
                ".l[].a[.i] += 10",
                "{\"l\":[{\"a\":[1,12],\"i\":1},{\"a\":[3,14],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5,16],\"i\":0},{\"a\":[7,18]}]}\n",
                "",
                0,
            ),
            (
                "select(.l[].a[.i] == 5)",
                "{\"l\":[{\"a\":[5,6],\"i\":0},{\"a\":[7,8]}]}\n",
                "",
                0,
            ),
            ("select(.l[].a[.i] == 6)", "", "", 0),
            (".l[] | .a[.i]", "2\n4\n6\n8\n", "", 0),
            ("[.l[] | .a[.i]]", "[2,4,5,7]\n", "", 0),
            (".l | map(.a[.i])", "[2,4]\n[5,7]\n", "", 0),
            (
                ".l[] | .a[.i] = 9",
                "{\"a\":[1,9],\"i\":1}\n{\"a\":[9,4],\"i\":0}\n\
                 {\"a\":[9,6],\"i\":0}\n{\"a\":[9,9]}\n",
                "",
                0,
            ),
            (
                ".l[] | .a[.i] |= . + 10",
                "{\"a\":[1,12],\"i\":1}\n{\"a\":[3,14],\"i\":0}\n\
                 {\"a\":[5,16],\"i\":0}\n{\"a\":[7,18]}\n",
                "",
                0,
            ),
            (
                ".l[] | del(.a[.i])",
                "{\"a\":[1],\"i\":1}\n{\"a\":[3],\"i\":0}\n\
                 {\"a\":[5],\"i\":0}\n{\"a\":[7]}\n",
                "",
                0,
            ),
            (
                ".l |= map(.a[.i] |= . + 10)",
                "{\"l\":[{\"a\":[1,12],\"i\":1},{\"a\":[3,14],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[15,6],\"i\":0},{\"a\":[17,8]}]}\n",
                "",
                0,
            ),
            (
                ".l |= map(del(.a[.i]))",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[6],\"i\":0},{\"a\":[8]}]}\n",
                "",
                0,
            ),
            ("(.l[].a[.i]) as $v | $v", "2\n4\n6\n8\n", "", 0),
            (".l[] as $x | $x.a[.i]", "2\n3\n5\n7\n8\n", "", 0),
            (
                ".x = .l[].a[.i]",
                "{\"l\":[{\"a\":[1,2],\"i\":1},{\"a\":[3,4],\"i\":0}],\"x\":8}\n\
                 {\"l\":[{\"a\":[5,6],\"i\":0},{\"a\":[7,8]}],\"x\":8}\n",
                "",
                0,
            ),
            (
                ".l[].a[.i] = .l[0].i",
                "{\"l\":[{\"a\":[1,0],\"i\":1},{\"a\":[3,0],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5,0],\"i\":0},{\"a\":[7,0]}]}\n",
                "",
                0,
            ),
            ("select(fi == 1) | .l[].a[.i]", "5\n7\n", "", 0),
            (
                "select(fi == 0 or fi == 1) | .l[].a[.i]",
                "2\n4\n6\n8\n",
                "",
                0,
            ),
            ("with_dtf(\"2006\"; .l[].a[.i])", "2\n4\n6\n8\n", "", 0),
            (
                ".l[].a[.i] | path",
                "[\"l\",0,\"a\",1]\n[\"l\",1,\"a\",1]\n[\"l\",0,\"a\",1]\n[\"l\",1,\"a\",1]\n",
                "",
                0,
            ),
            (".l[].a[.i] | key", "1\n1\n1\n1\n", "", 0),
            (".l[].a[.i] | fi", "0\n0\n1\n1\n", "", 0),
            (
                "[.l[].a[.i] | path]",
                "[[\"l\",0,\"a\",1],[\"l\",1,\"a\",1],[\"l\",0,\"a\",0],[\"l\",1,\"a\",0]]\n",
                "",
                0,
            ),
            (
                "with(.l[]; .a[.i] = 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[9,4],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,9]}]}\n",
                "",
                0,
            ),
        ],
    )?;

    check_files(
        &[K1, K2],
        &ea,
        &[
            (
                "del(.a[.k])",
                "{\"a\":[],\"k\":0}\n{\"a\":[],\"k\":1}\n",
                "",
                0,
            ),
            (
                ".a[.k] |= . + 10",
                "{\"a\":[11,12],\"k\":0}\n{\"a\":[13,14],\"k\":1}\n",
                "",
                0,
            ),
            (
                ".a[.k] += 10",
                "{\"a\":[11,12],\"k\":0}\n{\"a\":[13,14],\"k\":1}\n",
                "",
                0,
            ),
            ("[.a[.k]]", "[1,4]\n", "", 0),
            ("{\"y\": .a[.k]}", "{\"y\":1}\n{\"y\":4}\n", "", 0),
            (". as $d | $d.a[.k]", "1\n4\n", "", 0),
            ("(.a) as $a | $a[.k]", "1\n2\n3\n4\n", "", 0),
            ("(.a[.k]) as $v | $v", "1\n2\n3\n4\n", "", 0),
            ("select(.a[.k] == 4)", "{\"a\":[3,4],\"k\":1}\n", "", 0),
            ("select(.a[.k] == 3)", "", "", 0),
            ("select(fi == 1) | .a[.k]", "4\n", "", 0),
            (
                "with(.; .a[.k] = 9)",
                "{\"a\":[9,2],\"k\":0}\n{\"a\":[3,9],\"k\":1}\n",
                "",
                0,
            ),
            (
                ". |= (.a[.k] = 9)",
                "{\"a\":[9,2],\"k\":0}\n{\"a\":[3,9],\"k\":1}\n",
                "",
                0,
            ),
            (
                ".a[.k] = .k",
                "{\"a\":[1,1],\"k\":0}\n{\"a\":[1,1],\"k\":1}\n",
                "",
                0,
            ),
            (
                ".a[.k] = (.k + 10)",
                "{\"a\":[11,11],\"k\":0}\n{\"a\":[11,11],\"k\":1}\n",
                "",
                0,
            ),
            (
                ".x = .a[.k]",
                "{\"a\":[1,2],\"k\":0,\"x\":4}\n{\"a\":[3,4],\"k\":1,\"x\":4}\n",
                "",
                0,
            ),
            (
                ".a[.k] | path",
                "[\"a\",0]\n[\"a\",1]\n[\"a\",0]\n[\"a\",1]\n",
                "",
                0,
            ),
            (".a[.k] | key", "0\n1\n0\n1\n", "", 0),
            (".a[.k] | fi", "0\n0\n1\n1\n", "", 0),
            (".a[.k] | . + 100", "101\n102\n103\n104\n", "", 0),
            (".a[.k] + 10", "11\n11\n12\n12\n13\n13\n14\n14\n", "", 0),
            ("with_dtf(\"2006\"; .a[.k])", "1\n2\n3\n4\n", "", 0),
        ],
    )?;

    // Key renames with computed index keys over mappings
    let m1 = "m: {x: 1, y: 2}\nk: x\n";
    let m2 = "m: {x: 3, y: 4}\nk: y\n";
    check_files(
        &[m1, m2],
        &ea,
        &[
            (".m[.k]", "1\n2\n3\n4\n", "", 0),
            ("[.m[.k]]", "[1,4]\n", "", 0),
            (
                ".m[.k] = 9",
                "{\"m\":{\"x\":9,\"y\":9},\"k\":\"x\"}\n{\"m\":{\"x\":9,\"y\":9},\"k\":\"y\"}\n",
                "",
                0,
            ),
            (
                "del(.m[.k])",
                "{\"m\":{},\"k\":\"x\"}\n{\"m\":{},\"k\":\"y\"}\n",
                "",
                0,
            ),
            (
                "(.m[.k] | key) |= . + \"_\"",
                "{\"m\":{\"x_\":1,\"y_\":2},\"k\":\"x\"}\n{\"m\":{\"x_\":3,\"y_\":4},\"k\":\"y\"}\n",
                "",
                0,
            ),
        ],
    )?;
    // Non-colliding key rename: `m2_nok` inherits `"x"` from `m1` across the document list.
    let m2_nok = "m: {x: 3, y: 4}\n";
    check_files(
        &[m1, m2_nok],
        &ea,
        &[(
            "(.m[.k] | key) = \"z\"",
            "{\"m\":{\"z\":1,\"y\":2},\"k\":\"x\"}\n{\"m\":{\"z\":3,\"y\":4}}\n",
            "",
            0,
        )],
    )?;
    // Colliding key rename across `"x"` and `"y"` both renaming to `"z"` hits #6089's refusal.
    {
        let mut f1 = NamedTempFile::new()?;
        write!(f1, "{m1}")?;
        let mut f2 = NamedTempFile::new()?;
        write!(f2, "{m2}")?;
        let (stdout, stderr, code) =
            run_yq_files("(.m[.k] | key) = \"z\"", &[f1.path(), f2.path()], &ea)?;
        assert_eq!(stdout, "");
        assert_eq!(code, 1);
        assert!(
            stderr.contains("the mapping already has that key (#6089)"),
            "unexpected stderr: {stderr}"
        );
    }

    // Supported metadata writes (`line_comment =`, `style =`) resolve computed keys over the whole
    // document list and pad short arrays to the resolved index across all documents.
    let pad_l1 = "l: [{a: [1, 2, 3], i: 2}, {a: [4], i: 0}]\n";
    let pad_l2 = "l: [{a: [5], i: 0}]\n";
    check_files(
        &[pad_l1, pad_l2],
        &ea,
        &[
            (
                ".l[].a[.i] line_comment = \"hi\"",
                "{\"l\":[{\"a\":[1,2,3],\"i\":2},{\"a\":[4,null,null],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5,null,null],\"i\":0}]}\n",
                "",
                0,
            ),
            (
                ".l[].a[.i] style = \"double\"",
                "{\"l\":[{\"a\":[1,2,3],\"i\":2},{\"a\":[4,null,null],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5,null,null],\"i\":0}]}\n",
                "",
                0,
            ),
        ],
    )?;
    let pad_k1 = "a: [1]\nk: 2\n";
    let pad_k2 = "a: [3]\nk: 0\n";
    check_files(
        &[pad_k1, pad_k2],
        &ea,
        &[
            (
                ".a[.k] line_comment = \"hi\"",
                "{\"a\":[1,null,null],\"k\":2}\n{\"a\":[3,null,null],\"k\":0}\n",
                "",
                0,
            ),
            (
                ".a[.k] style = \"double\"",
                "{\"a\":[1,null,null],\"k\":2}\n{\"a\":[3,null,null],\"k\":0}\n",
                "",
                0,
            ),
        ],
    )?;

    // Filtered pipe LHS that narrows to one document still resolves its computed key and evaluates
    // the RHS over the whole document list (`assign_together`), plus `as` preserves node cursor
    // metadata (`key`) even when `$v` is referenced after a pipe stage.
    let ok1 = "ok: true\na: [1, 2]\ni: 1\nx: 10\n";
    let ok2 = "ok: false\na: [3, 4]\ni: 0\nx: 20\n";
    check_files(
        &[ok1, ok2],
        &ea,
        &[(
            "(select(.ok) | .a[.i]) = .x",
            "{\"ok\":true,\"a\":[1,20],\"i\":1,\"x\":10}\n\
             {\"ok\":false,\"a\":[3,4],\"i\":0,\"x\":20}\n",
            "",
            0,
        )],
    )?;
    check_files(
        &["a: 10\n", "a: 20\n"],
        &ea,
        &[(".a as $v | . | $v | key", "\"a\"\n\"a\"\n", "", 0)],
    )?;

    // Arithmetic / collect inside the key clears EvaluateTogether inside the key context
    let a1 = "a: [10, 20, 30]\nk: 0\n";
    let a2 = "a: [40, 50, 60]\nk: 1\n";
    check_files(
        &[a1, a2],
        &ea,
        &[
            (".a[.k + 1]", "20\n30\n50\n60\n", "", 0),
            (
                ".a[.k + 1] = 9",
                "{\"a\":[10,9,9],\"k\":0}\n{\"a\":[40,9,9],\"k\":1}\n",
                "",
                0,
            ),
            (
                ".a[(.k, .k + 1)]",
                "10\n20\n20\n30\n40\n50\n50\n60\n",
                "",
                0,
            ),
            (".a[[.k] | length]", "20\n20\n50\n50\n", "", 0),
        ],
    )
}

/// Reversed file order, multi-doc in one file (`---`), empty first doc, nested `.x.a[.i]`,
/// chained `.a[.i].b[.j]`, partial missing keys, created-field keys, null keys, and `-i`.
#[test]
fn eval_all_order_multidoc_nested_chained_created_and_inplace_8497() -> Result<()> {
    let ea = ["--eval-all", "-o=json", "-I=0"];

    // Reversed file order E2, E1 (first node has i: 0)
    check_files(
        &[E2, E1],
        &ea,
        &[
            (".l[].a[.i]", "5\n7\n1\n3\n", "", 0),
            (
                ".l[].a[.i] = 9",
                "{\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}\n\
                 {\"l\":[{\"a\":[9,2],\"i\":1},{\"a\":[9,4],\"i\":0}]}\n",
                "",
                0,
            ),
            ("[.l[].a[.i]]", "[5,7,2,4]\n", "", 0),
        ],
    )?;

    // Empty first document list E0, E2 -> first node comes from E2
    check_files(
        &[E0, E2],
        &ea,
        &[
            (".l[].a[.i]", "5\n7\n", "", 0),
            (
                ".l[].a[.i] = 9",
                "{\"l\":[]}\n{\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}\n",
                "",
                0,
            ),
        ],
    )?;

    // Multi-document stream in one file (`---`) matches two files identically
    let multi = format!("{E1}---\n{E2}");
    check_files(
        &[&multi],
        &ea,
        &[
            (".l[].a[.i]", "2\n4\n6\n8\n", "", 0),
            (
                ".l[].a[.i] = 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5,9],\"i\":0},{\"a\":[7,9]}]}\n",
                "",
                0,
            ),
            ("[.l[].a[.i]]", "[2,4,5,7]\n", "", 0),
        ],
    )?;

    // Nested `.x.a[.i]` vs `(.x.a)[.i]` and `.x | .a[.i]`
    check_files(
        &[H1, H4],
        &ea,
        &[
            (".x.a[.i]", "6\n8\n", "", 0),
            (".x | .a[.i]", "6\n8\n", "", 0),
            (
                ".x.a[.i] = 9",
                "{\"x\":{\"a\":[5,9],\"i\":1},\"i\":0}\n{\"x\":{\"a\":[7,9],\"i\":0}}\n",
                "",
                0,
            ),
            (
                ".x | .a[.i] = 9",
                "{\"a\":[5,9],\"i\":1}\n{\"a\":[9,8],\"i\":0}\n",
                "",
                0,
            ),
            (
                ".x | .a[.i] |= . + 10",
                "{\"a\":[5,16],\"i\":1}\n{\"a\":[7,18],\"i\":0}\n",
                "",
                0,
            ),
            (
                ".x | del(.a[.i])",
                "{\"a\":[5],\"i\":1}\n{\"a\":[7],\"i\":0}\n",
                "",
                0,
            ),
            (
                ".x.a[.i] | path",
                "[\"x\",\"a\",1]\n[\"x\",\"a\",1]\n",
                "",
                0,
            ),
            (".x.a[.i] | key", "1\n1\n", "", 0),
            (".x.a[.i] | fi", "0\n1\n", "", 0),
            ("[.x.a[.i]]", "[6,7]\n", "", 0),
            ("(.x.a)[.i]", "5\n7\n", "", 0),
        ],
    )?;
    check_files(&[H4, H1], &ea, &[(".x | .a[.i]", "7\n5\n", "", 0)])?;
    check_files(&[H1, H5], &ea, &[("(.x.a)[.i]", "5\n6\n7\n8\n", "", 0)])?;

    // Chained computed keys `.a[.i].b[.j]`
    let c1 = "a: [{b: [10, 20], j: 1}, {b: [30, 40], j: 0}]\ni: 0\n";
    let c2 = "a: [{b: [50, 60], j: 0}, {b: [70, 80], j: 1}]\ni: 1\n";
    check_files(
        &[c1, c2],
        &ea,
        &[
            (".a[.i].b[.j]", "20\n40\n60\n80\n", "", 0),
            (
                ".a[.i].b[.j] = 9",
                "{\"a\":[{\"b\":[10,9],\"j\":1},{\"b\":[30,9],\"j\":0}],\"i\":0}\n\
                 {\"a\":[{\"b\":[50,9],\"j\":0},{\"b\":[70,9],\"j\":1}],\"i\":1}\n",
                "",
                0,
            ),
            (
                "del(.a[.i].b[.j])",
                "{\"a\":[{\"b\":[10],\"j\":1},{\"b\":[30],\"j\":0}],\"i\":0}\n\
                 {\"a\":[{\"b\":[50],\"j\":0},{\"b\":[70],\"j\":1}],\"i\":1}\n",
                "",
                0,
            ),
            ("[.a[.i].b[.j]]", "[20,80]\n", "", 0),
        ],
    )?;
    check_files(
        &[c2, c1],
        &ea,
        &[(".a[.i].b[.j]", "80\n60\n40\n20\n", "", 0)],
    )?;

    // Partial missing keys and created-field keys
    let l1 = "b: 1\n";
    let l2 = "c: 2\nd: 3\n";
    check_files(
        &[P1, P2],
        &ea,
        &[
            (".a[.zz]", "1\n4\n", "", 0),
            (".a[.zz]?", "1\n4\n", "", 0),
            (
                ".zz[.zz] = 1",
                "{\"a\":[1,2,3],\"k\":1,\"zz\":{\"null\":1,\"0\":1}}\n\
                 {\"a\":[4,5],\"zz\":0}\n",
                "",
                0,
            ),
            (
                "with(.; .a[.zz] = 9)",
                "{\"a\":[9,9,9],\"k\":1}\n{\"a\":[9,5],\"zz\":0}\n",
                "",
                0,
            ),
        ],
    )?;
    check_files(
        &[l1, l2],
        &ea,
        &[
            (
                ".zz[length] = 1",
                "{\"b\":1,\"zz\":[null,null,1,1]}\n{\"c\":2,\"d\":3,\"zz\":[null,null,1,1]}\n",
                "",
                0,
            ),
            (
                ".zz[keys[-1]] = 1",
                "{\"b\":1,\"zz\":{\"zz\":1}}\n{\"c\":2,\"d\":3,\"zz\":{\"zz\":1}}\n",
                "",
                0,
            ),
            (".zz[.zz]", "null\nnull\nnull\nnull\n", "", 0),
            ("del(.zz[length])", "{\"b\":1}\n{\"c\":2,\"d\":3}\n", "", 0),
        ],
    )?;

    // Explicit null key raises across both documents; `?` suppresses both null keys and errors
    // raised inside the key expression itself while keeping valid keys.
    let kn = "a: [1, 2]\nk: null\n";
    check_files(
        &[kn, K2],
        &ea,
        &[
            (".a[.k]", "", "Error: Cannot index array with null\n", 1),
            (".a[.k]?", "2\n4\n", "", 0),
        ],
    )?;
    let ke1 = "a: [1, 2]\nk: 1\n";
    let ke2 = "a: [3, 4]\nk: {sub: 0}\n";
    check_files(&[ke1, ke2], &ea, &[(".a[.k.sub]?", "1\n3\n", "", 0)])?;

    // In-place `ea -i` writes all updated documents into the first file
    let mut f1 = NamedTempFile::new()?;
    write!(f1, "{E1}")?;
    let mut f2 = NamedTempFile::new()?;
    write!(f2, "{E2}")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args([
            "yq",
            "ea",
            "-i",
            "-o=json",
            "-I=0",
            ".l[].a[.i] = 9",
            f1.path().to_str().expect("utf-8 temp path"),
            f2.path().to_str().expect("utf-8 temp path"),
        ])
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(f1.path())?,
        "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n\
         {\"l\":[{\"a\":[5,9],\"i\":0},{\"a\":[7,9]}]}\n"
    );
    assert_eq!(std::fs::read_to_string(f2.path())?, E2);
    Ok(())
}

/// Control: single-document `--eval-all` keeps matching plain yq, and `jq` mode is untouched.
#[test]
fn single_doc_eval_all_and_jq_mode_isolation_8497() -> Result<()> {
    let ea = ["--eval-all", "-o=json", "-I=0"];
    check_files(
        &[E1],
        &ea,
        &[
            (".l[].a[.i]", "2\n4\n", "", 0),
            ("[.l[].a[.i]]", "[2,4]\n", "", 0),
            (
                ".l[].a[.i] = 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n",
                "",
                0,
            ),
        ],
    )?;
    check_files(
        &[K1],
        &ea,
        &[
            (".a[.k]", "1\n", "", 0),
            (".a[.k] = 9", "{\"a\":[9,2],\"k\":0}\n", "", 0),
        ],
    )?;

    // Plain single-document yq keeps cursor metadata (`key`) on a bound variable inside a union
    // even after intermediate stages replace the context list with owned values.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".a as $v | (1, 2) | ($v | key, .)",
        "a: 10\n",
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("\"a\"\n1\n2\n", "", 0)
    );

    // `jq` mode (captured live from jq 1.7.1) keeps jq's per-value generator semantics.
    let jq_stream = "{\"a\":[1,2],\"k\":0}\n{\"a\":[3,4],\"k\":1}\n";
    let jq_list = "{\"l\":[{\"a\":[1,2],\"i\":1},{\"a\":[3,4],\"i\":0}]}\n";
    for (doc, filter, want_out, want_err, want_code) in [
        (jq_stream, ".a[.k]", "1\n4\n", "", 0),
        (
            jq_stream,
            ".a[.k] = 9",
            "{\"a\":[9,2],\"k\":0}\n{\"a\":[3,9],\"k\":1}\n",
            "",
            0,
        ),
        (jq_list, "[.l[] | .a[.i]]", "[2,3]\n", "", 0),
        (
            "{\"x\":{\"a\":[5,6],\"i\":1},\"i\":0}",
            ".x.a[.i]",
            "5\n",
            "",
            0,
        ),
        (
            "{\"a\":[1,2,3]}",
            ".a[.zz]",
            "",
            "jq: error (at <stdin>:0): Cannot index array with null\n",
            5,
        ),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, doc, &["-c"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want_out, want_err, want_code),
            "jq {filter}"
        );
    }
    Ok(())
}
