//! #8439: two yq-mode reads that differed from yq v4.53.3.
//!
//! - An element reached through a slice has the slice as its `parent`: over `a: [1, 2, 3]`,
//!   `[.a[1:][] | parent | length]` is `[2,2]`. A pipe whose position-reading stage was followed
//!   by a stage that reads none (`length`, `type`, `+`, `select`), or whose position read sat
//!   inside such a stage (`(parent | length)`), lost the position at the slice and answered
//!   nothing.
//! - yq reads a computed index key read-only (`traverseArrayOperator` evaluates it through
//!   `ReadOnlyClone`), so a key lookup in it that finds nothing is no key, and a key with no
//!   output splats the target: `.a[.zz]` is `1`, `2`, `3`, for reads, `=`, `|=`, `del`, `path`,
//!   `key` and `parent`. A key that is there and `null` still raises. The target is read first,
//!   and a bare field target the context lacks is created there, so `.zz[.zz]` reads that `null`.
//!   Under `--eval-all` yq reads the key over the whole document list, and the key keeps its old
//!   reading.
//!
//! Every yq row was captured from yq v4.53.3 (Homebrew, `-o=json -I=0` unless noted), and the
//! jq-mode rows from jq 1.7.1.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "a: [1, 2, 3]\nb: null\nm: {x: 1, y: 2}\nk: 1\ns: x\n";
const NESTED: &str = "c: [[1, 2], [3]]\nm: {x: {p: 1}, y: {p: 2}}\nk: 0\n";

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

/// `parent` after a slice is the slice, whatever reads it afterwards.
#[test]
fn parent_after_a_slice_is_the_slice_8439() -> Result<()> {
    check(
        DOC,
        &[
            ("[.a[1:][] | parent | length]", "[2,2]\n"),
            (".a[1:][0] | parent | length", "2\n"),
            ("[.a[1:][] | parent | type]", "[\"!!seq\",\"!!seq\"]\n"),
            ("[.a[1:][] | parent | keys]", "[[0,1],[0,1]]\n"),
            (".a[1:][0] | parent | . + [9]", "[2,3,9]\n"),
            (".a[1:][0] | parent | map(. * 2)", "[4,6]\n"),
            (".a[1:][0] | parent | select(true)", "[2,3]\n"),
            ("[.a[2:][] | parent | length]", "[1]\n"),
            (".a[-2:][0] | parent | length", "2\n"),
            (".a[:2][1] | parent | tag", "\"!!seq\"\n"),
            (".a[1:] | .[0] | parent | length", "2\n"),
            ("[.a[1:][1:][] | parent | length]", "[1]\n"),
            ("[.a[1:][] | parent | parent | length]", "[5,5]\n"),
            ("[.a[1:][] | parent | . as $p | $p | length]", "[2,2]\n"),
            // The read inside a stage that computes.
            ("[.a[1:][] | (parent | length)]", "[2,2]\n"),
            (".a[1:][] | [parent | length]", "[2]\n[2]\n"),
            (".a[1:][] | select((parent | length) == 2)", "2\n3\n"),
            ("[.a[1:][] | [key, (parent | length)]]", "[[0,2],[1,2]]\n"),
            ("[.a[1:][] | (parent | parent | length)]", "[5,5]\n"),
            (
                "[.a[1:][] | {\"k\": key, \"p\": parent}]",
                "[{\"k\":0,\"p\":[2,3]},{\"k\":1,\"p\":[2,3]}]\n",
            ),
            (".a[1:][] | (key | tostring)", "\"0\"\n\"1\"\n"),
            ("[.a[1:][1:][] | (parent | length)]", "[1]\n"),
            // Already right before, and kept: the bare reads, and an element of the document.
            ("[.a[1:][] | parent]", "[[2,3],[2,3]]\n"),
            ("[.a[1:][] | path]", "[[\"a\",0],[\"a\",1]]\n"),
            ("[.a[1:][] | key]", "[0,1]\n"),
            ("[.a[] | parent | length]", "[3,3,3]\n"),
            ("[.a[] | (parent | length)]", "[3,3,3]\n"),
        ],
    )
}

/// A field step between the slice's element and `parent` (the rows a review of #8441 found):
/// `parent` of `.x` is the element, and its own `parent` the slice, then the document.
#[test]
fn parent_after_a_field_of_a_slice_element_8439() -> Result<()> {
    check(
        "b: [{x: 1}, {x: 2}, {x: 3}]\nk: 1\n",
        &[
            (".b[1:][0].x | parent | length", "1\n"),
            (".b | .[1:] | .[0] | .x | parent | length", "1\n"),
            (".b[(length - 2):][0].x | parent | length", "1\n"),
            (".k as $i | .b[$i:][0].x | parent | length", "1\n"),
            (".b[-1:][0].x | parent | length", "1\n"),
            (".b[1:][0] | parent | length", "2\n"),
            (".b[1:][0].x | parent | keys", "[\"x\"]\n"),
            (".b[1:][0].x | parent | parent | length", "2\n"),
            (".b[1:] | parent | keys", "[\"b\",\"k\"]\n"),
            (".b[1:][0] | parent | parent | keys", "[\"b\",\"k\"]\n"),
            ("[.b[1:][].x | parent | length]", "[1,1]\n"),
            ("[.b[1:][] | .x | (parent | length)]", "[1,1]\n"),
            // Already right before.
            (".b[1:][0].x | parent | [length]", "[1]\n"),
            (".b[1:][0].x | parent | .x", "2\n"),
        ],
    )
}

/// The same on the YAML printer, and on the route `-P` takes.
#[test]
fn parent_after_a_slice_prints_as_yq_does_8439() -> Result<()> {
    for args in [&[][..], &["-P"][..]] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr("[.a[1:][] | parent | length]", DOC, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("- 2\n- 2\n", "", 0),
            "{args:?}"
        );
    }
    Ok(())
}

/// A key with a lookup that finds nothing is no key, and no key splats the target.
#[test]
fn an_index_key_that_finds_nothing_splats_the_target_8439() -> Result<()> {
    check(
        DOC,
        &[
            // The issue's own row: `.[0]` of the root mapping finds no key `0`.
            (".a[.[0]]", "1\n2\n3\n"),
            (".a[.[0] | tostring]", "1\n2\n3\n"),
            (".a[.[\"0\"]]", "1\n2\n3\n"),
            (".[.[0]]", "[1,2,3]\nnull\n{\"x\":1,\"y\":2}\n1\n\"x\"\n"),
            (".a[.zz]", "1\n2\n3\n"),
            ("[.a[.zz]]", "[1,2,3]\n"),
            (".a[.zz.yy]", "1\n2\n3\n"),
            (".a[.zz[0]]", "1\n2\n3\n"),
            (".a[.zz | length]", "1\n2\n3\n"),
            (".a[(.zz | key)]", "1\n2\n3\n"),
            (".a[(.zz | path | length)]", "1\n2\n3\n"),
            (".a[(.zz, .zz)]", "1\n2\n3\n"),
            (".a[.b.yy]", "1\n2\n3\n"),
            (".a[.m.zz]", "1\n2\n3\n"),
            (".a[.zz]?", "1\n2\n3\n"),
            (".a[.zz] // 7", "1\n2\n3\n"),
            (".a[.zz] | length", "1\n1\n1\n"),
            (".a[.zz][1:]", "[]\n[]\n[]\n"),
            (".a[.zz] as $x ireduce(0; . + $x)", "6\n"),
            (".a[1:][.zz]", "2\n3\n"),
            (".m[.zz]", "1\n2\n"),
            (".s[.zz]", ""),
            // Each key that is found still indexes, and only those.
            (".a[(.k, .zz)]", "2\n"),
            (".a[.k]", "2\n"),
            (".a[.a[0]]", "2\n"),
            (".m[.s]", "1\n"),
            (".m[.b]", "null\n"),
            // The target is read as written: an absent target is null, and a computed key that
            // finds something reads it.
            (".zz[.k]", "null\n"),
            ("[.[.zz]]", "[[1,2,3],null,{\"x\":1,\"y\":2},1,\"x\"]\n"),
        ],
    )?;
    check(
        NESTED,
        &[
            (".c[.zz][.zz]", "1\n2\n3\n"),
            (".c[.zz][.k]", "1\n3\n"),
            (".c[.k][.zz]", "1\n2\n"),
            (
                "[.c[.zz][.zz] | path]",
                "[[\"c\",0,0],[\"c\",0,1],[\"c\",1,0]]\n",
            ),
            (".m[.zz].p", "1\n2\n"),
            ("[.m[.zz] | key]", "[\"x\",\"y\"]\n"),
        ],
    )
}

/// The writes and the position reads take the same keys.
#[test]
fn an_index_key_that_finds_nothing_writes_every_child_8439() -> Result<()> {
    let rest = ",\"b\":null,\"m\":{\"x\":1,\"y\":2},\"k\":1,\"s\":\"x\"}\n";
    let a = |arr: &str| format!("{{\"a\":{arr}{rest}");
    check(
        DOC,
        &[
            (".a[.[0]] = 9", &a("[9,9,9]")),
            ("[.a[.[0]] | path]", "[[\"a\",0],[\"a\",1],[\"a\",2]]\n"),
            (".a[.zz] = 9", &a("[9,9,9]")),
            (".a[.zz] |= . + 1", &a("[2,3,4]")),
            (".a[.zz] += 1", &a("[2,3,4]")),
            (".a[.zz.yy] |= 5", &a("[5,5,5]")),
            ("del(.a[.zz])", &a("[]")),
            ("with(.a[.zz]; . = 0)", &a("[0,0,0]")),
            (".a[(.k, .zz)] = 7", &a("[1,7,3]")),
            (
                ".m[.zz] = 9",
                "{\"a\":[1,2,3],\"b\":null,\"m\":{\"x\":9,\"y\":9},\"k\":1,\"s\":\"x\"}\n",
            ),
            (
                "del(.m[.zz])",
                "{\"a\":[1,2,3],\"b\":null,\"m\":{},\"k\":1,\"s\":\"x\"}\n",
            ),
            ("[.a[.zz] | path]", "[[\"a\",0],[\"a\",1],[\"a\",2]]\n"),
            (".a[.zz] | key", "0\n1\n2\n"),
            (".a[.zz] | parent", "[1,2,3]\n[1,2,3]\n[1,2,3]\n"),
            ("[.a[.zz] | parent | length]", "[3,3,3]\n"),
            (".a[(.k, .zz)] | key", "1\n"),
            (".a[.zz]? | key", "0\n1\n2\n"),
            (".a[1:][.zz] | key", "0\n1\n"),
            ("[.a[.zz] | select(key > 0)]", "[2,3]\n"),
            ("[.m[.zz] | path]", "[[\"m\",\"x\"],[\"m\",\"y\"]]\n"),
            (".m[.zz] | key", "\"x\"\n\"y\"\n"),
            // A key with no output at all already splatted; its position reads now do too.
            (
                "[.a[select(false)] | path]",
                "[[\"a\",0],[\"a\",1],[\"a\",2]]\n",
            ),
            (".a[select(false)] | key", "0\n1\n2\n"),
            (".a[select(false)] | parent", "[1,2,3]\n[1,2,3]\n[1,2,3]\n"),
        ],
    )?;
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a[.zz] = 9", DOC, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "a: [9, 9, 9]\nb: null\nm: {x: 1, y: 2}\nk: 1\ns: x\n",
            "",
            0
        )
    );
    Ok(())
}

/// A key that is there and `null`, or an out-of-range array read (which yq creates even
/// read-only), is a `null` key, and indexing an array with it raises, as in yq (whose wording
/// differs, see `docs/compliance/yq/limitations.md`).
#[test]
fn a_null_index_key_still_raises_8439() -> Result<()> {
    for filter in [
        ".a[.b]",
        ".a[.a[5]]",
        ".a[(.zz // null)]",
        ".a[[.zz][0]]",
        ".a[.b] = 1",
        ".a[.b] | key",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "Error: Cannot index array with null\n", 1),
            "{filter}"
        );
    }
    Ok(())
}

/// jq mode reads the key as jq does: an absent key is `null`, and `null` does not index an array.
#[test]
fn jq_mode_keeps_the_null_key_8439() -> Result<()> {
    let json = "{\"a\":[1,2,3],\"m\":{\"x\":1},\"k\":1}";
    for (filter, out, err) in [
        (
            ".a[.zz]",
            "",
            "jq: error (at <stdin>:0): Cannot index array with null\n",
        ),
        (
            "[path(.a[.zz])]",
            "",
            "jq: error (at <stdin>:0): Cannot index array with null\n",
        ),
        (
            ".a[.zz] = 9",
            "",
            "jq: error (at <stdin>:0): Cannot index array with null\n",
        ),
        (
            ".m[.zz]",
            "",
            "jq: error (at <stdin>:0): Cannot index object with null\n",
        ),
        ("[.a[empty]]", "[]\n", ""),
        ("[.a[1:][] | length]", "[2,3]\n", ""),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, json, &["-c"])?;
        let want_code = if err.is_empty() { 0 } else { 5 };
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, err, want_code),
            "{filter}"
        );
    }
    Ok(())
}

/// yq evaluates the target of `E[K]` before the key, and its read of a missing field creates the
/// field in the mapping it reads, so a key that reads the field a bare target just created finds
/// `null` there, and indexes by it.
#[test]
fn a_key_reads_the_field_its_bare_target_creates_8439() -> Result<()> {
    let doc = "a: 1\nx: {}\nl: [{}, {w: 2}]\nq: 5\n";
    let with =
        |tail: &str| format!("{{\"a\":1,\"x\":{{}},\"l\":[{{}},{{\"w\":2}}],\"q\":5{tail}}}\n");
    check(
        doc,
        &[
            (".zz[.zz]", "null\n"),
            ("[.zz[.zz]] | length", "1\n"),
            (".zz[.zz, .zz]", "null\nnull\n"),
            (".zz[(.zz | key)]", "null\n"),
            (".zz[length]", "null\n"),
            (".zz[.zz] = 1", &with(",\"zz\":{\"null\":1}")),
            (".zz[.zz] |= 1", &with(",\"zz\":{\"null\":1}")),
            (".zz[.zz] += 1", &with(",\"zz\":{\"null\":1}")),
            (".zz[(.zz | key)] = 1", &with(",\"zz\":{\"zz\":1}")),
            (".b[.b] = 1", &with(",\"b\":{\"null\":1}")),
            (
                ".zz[length] = 1",
                &with(",\"zz\":[null,null,null,null,null,1]"),
            ),
            (".x | (.w[.w] = 1)", "{\"w\":{\"null\":1}}\n"),
            (
                ".l[] |= (.w[.w] = 1)",
                "{\"a\":1,\"x\":{},\"l\":[{\"w\":{\"null\":1}},{\"w\":2}],\"q\":5}\n",
            ),
            ("del(.zz[.zz])", &with("")),
            (".a[.a] = 1", &with("")),
            // A target that is not one bare field step creates nothing the key can read.
            (".x.w[.x.w]", ""),
            (".zz.q[.zz]", ""),
            (".zz[.yy]", ""),
            (".q[.zz]", ""),
        ],
    )?;
    for root in ["null\n", "~\n"] {
        check(
            root,
            &[
                (".zz[.zz]", "null\n"),
                (".zz[.zz] = 1", "{\"zz\":{\"null\":1}}\n"),
            ],
        )?;
    }
    Ok(())
}

/// Under `--eval-all` yq reads the key once over the whole document list (`.a[.zz] = 9` over these
/// two files is `[9,2,3]` and `[9,5]`), where the per-document splat would write every element of
/// the first. There a key that finds nothing keeps its old reading, `null`, and indexing an array
/// with it raises rather than writing the wrong elements (`docs/compliance/yq/limitations.md`).
/// The collects match yq, whose key there is read per document.
#[test]
fn an_index_key_under_eval_all_refuses_rather_than_splatting_8439() -> Result<()> {
    let files = ["a: [1, 2, 3]\nk: 1\n", "a: [4, 5]\nzz: 0\n"]
        .iter()
        .map(|text| {
            let mut file = NamedTempFile::new()?;
            write!(file, "{text}")?;
            Ok(file)
        })
        .collect::<Result<Vec<_>>>()?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    let args = ["--eval-all", "-o=json", "-I=0"];
    for filter in [
        ".a[.zz] = 9",
        ".a[.k] = 9",
        ".a[.zz]",
        ".a[.k] |= . + 1",
        "del(.a[.zz])",
    ] {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "Error: Cannot index array with null\n", 1),
            "{filter}"
        );
    }
    for (filter, out) in [
        ("[.a[.zz]]", "[1,2,3,4]\n"),
        (
            "[.a[.zz] | path]",
            "[[\"a\",0],[\"a\",1],[\"a\",2],[\"a\",0]]\n",
        ),
        ("[.a[.zz] | key]", "[0,1,2,0]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A position read after a slice is one step per element, not a copy of the sliced sequence per
/// element: at 20000 elements every shape here takes about a second on a debug build, and the
/// bound leaves a wide margin for a loaded machine.
#[test]
fn a_position_read_after_a_slice_is_linear_8439() -> Result<()> {
    let n: usize = 20_000;
    let doc: String = std::iter::once("a:\n".to_string())
        .chain((0..n).map(|i| format!("  - {{id: {i}, v: [1, 2]}}\n")))
        .collect();
    let mut file = NamedTempFile::new()?;
    write!(file, "{doc}")?;
    for filter in [
        ".a[1:][] | (parent | length)",
        ".a[1:][] | [parent | length]",
        ".a[1:][] | select((parent | length) > 0) | .id",
        ".a[1:][] | .id | (parent | length)",
        ".a | .[1:] | .[] | (parent | length)",
    ] {
        let started = std::time::Instant::now();
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-o=json", "-I=0"])?;
        let elapsed = started.elapsed();
        assert_eq!(
            (stdout.lines().count(), code),
            (n - 1, 0),
            "{filter}: {stderr}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(30),
            "{filter} took {elapsed:?}"
        );
    }
    Ok(())
}
