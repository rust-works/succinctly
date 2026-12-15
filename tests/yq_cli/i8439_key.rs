//! #8439: a computed index key reads what yq's does.
//!
//! - yq's lexer joins a `.name` step (and a `.[`) to what precedes it with its `.` operator, which
//!   binds looser than a bracket's traversal, so the key of `.x.a[K]` reads `.x`'s output: over
//!   `x: {a: [5, 6], i: 1}` and `i: 0`, `.x.a[.i]` is `6`, where `.x["a"][.i]` and `(.x.a)[.i]`
//!   read the root and are `5`.
//! - yq reads the key read-only (`traverseArrayOperator` evaluates it through `ReadOnlyClone`), so
//!   a key lookup in it that finds nothing is no key, and a key with no output splats the target:
//!   over `a: [1, 2, 3]`, `.a[.zz]` is `1`, `2`, `3`, for reads, `=`, `|=`, `del`, `with`, `path`,
//!   `key` and `parent`. A key that is there and `null` still raises.
//! - The target is read first, and a bare field target the context lacks (or a `null` context) is
//!   created there as `null`, so `.zz[.zz]` reads that `null`.
//! - Under `--eval-all` yq reads the key over the whole document list: over several documents a key
//!   some document reads output from keeps main's reading.
//!
//! Every yq row was captured from yq v4.53.3 (Homebrew, `-o=json -I=0` unless noted), and the
//! jq-mode rows from jq 1.7.1.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

/// The document most rows read.
const DOC: &str = "a: [1, 2, 3]\nb: null\nm: {x: 1, y: 2}\nk: 1\ns: x\n";

/// A document with a key at each level, and a mapping with a merge key.
const NESTED: &str = "x: {a: [5, 6], i: 1}\ni: 0\nl: [{}, {w: 2}]\np: {q: {a: [7, 8], i: 1}}\n\
                      b: &b {k: 1}\nc: {<<: *b, a: [1, 2, 3]}\n";

/// `NESTED` as yq's `-o=json -I=0` prints it, without its closing brace.
const NESTED_JSON: &str = "{\"x\":{\"a\":[5,6],\"i\":1},\"i\":0,\"l\":[{},{\"w\":2}],\
                           \"p\":{\"q\":{\"a\":[7,8],\"i\":1}},\"b\":{\"k\":1},\
                           \"c\":{\"k\":1,\"a\":[1,2,3]}";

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

/// `NESTED` with `tail` added inside its closing brace, as yq prints it.
fn nested_with(tail: &str) -> String {
    format!("{NESTED_JSON}{tail}}}\n")
}

/// `NESTED` with the first `from` in it replaced by `to`, as yq prints it.
fn nested_replaced(from: &str, to: &str) -> String {
    NESTED_JSON.replacen(from, to, 1) + "}\n"
}

/// `NESTED` with its `x` replaced by `x`, as yq prints it.
fn nested_with_x(x: &str) -> String {
    nested_replaced("{\"a\":[5,6],\"i\":1}", x)
}

/// The key of `E.f[K]` reads the context the last field step reads from.
#[test]
fn an_index_key_reads_the_context_of_its_field_step_8439() -> Result<()> {
    check(
        NESTED,
        &[
            (".x.a[.i]", "6\n"),
            (".x | .a[.i]", "6\n"),
            (".x.a[0:][.i]", "6\n"),
            (".p.q.a[.i]", "8\n"),
            (".p | .q.a[.i]", "8\n"),
            (".x.a[.i][.i]", ""),
            // A bracket, a parenthesis or the term itself is not a field step: the key reads the root.
            (".x[\"a\"][.i]", "5\n"),
            ("(.x.a)[.i]", "5\n"),
            (".x[.i]", "null\n"),
            (".x.a[.zz]", "5\n6\n"),
            (".x.a[.[0]]", "5\n6\n"),
            ("[.x.a[.i] | path]", "[[\"x\",\"a\",1]]\n"),
            (".x.a[.i] | key", "1\n"),
            (".x.a[.i] | parent", "[5,6]\n"),
            ("[.x.a[.zz] | path]", "[[\"x\",\"a\",0],[\"x\",\"a\",1]]\n"),
            (".x.a[.i] = 9", &nested_with_x("{\"a\":[5,9],\"i\":1}")),
            (".x.a[.i] |= . + 1", &nested_with_x("{\"a\":[5,7],\"i\":1}")),
            (".x.a[.i] += 1", &nested_with_x("{\"a\":[5,7],\"i\":1}")),
            ("del(.x.a[.i])", &nested_with_x("{\"a\":[5],\"i\":1}")),
            (
                "with(.x.a[.i]; . = 0)",
                &nested_with_x("{\"a\":[5,0],\"i\":1}"),
            ),
            (".x.a[.zz] = 9", &nested_with_x("{\"a\":[9,9],\"i\":1}")),
            (".p.q.a[.i] = 9", &nested_replaced("[7,8]", "[7,9]")),
        ],
    )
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
            (".zz[.k]", "null\n"),
            ("[.[.zz]]", "[[1,2,3],null,{\"x\":1,\"y\":2},1,\"x\"]\n"),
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
            (".a[.b.c] = 1", &a("[1,1,1]")),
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

/// yq evaluates the target of `E[K]` before the key, and its read of a missing field creates the
/// field in the mapping it reads (a `null` context becomes that mapping), so a key that reads the
/// field a bare target just created finds `null` there, and indexes by it. A chain's last field
/// step is such a target.
#[test]
fn a_key_reads_the_field_its_target_creates_8439() -> Result<()> {
    check(
        NESTED,
        &[
            (".zz?[.zz]", "null\n"),
            (".x.zz[.zz]", "null\n"),
            (".zz[(.zz | tag)]", "null\n"),
            (".zz[length]", "null\n"),
            (".zz[keys[0]]", "null\n"),
            (".c.a[length - 3]", "3\n"),
            (".zz[.zz] = 1", &nested_with(",\"zz\":{\"null\":1}")),
            (".zz[.zz] |= 1", &nested_with(",\"zz\":{\"null\":1}")),
            (".zz[.zz] += 1", &nested_with(",\"zz\":{\"null\":1}")),
            (".zz?[.zz] = 1", &nested_with(",\"zz\":{\"null\":1}")),
            ("del(.zz[.zz])", &nested_with("")),
            (
                ".x.zz[.zz] = 1",
                &nested_with_x("{\"a\":[5,6],\"i\":1,\"zz\":{\"null\":1}}"),
            ),
            (
                ".x.y.zz[.zz] = 1",
                &nested_with_x("{\"a\":[5,6],\"i\":1,\"y\":{\"zz\":{\"null\":1}}}"),
            ),
            (
                ".x.zz[(.zz | key)] = 1",
                &nested_with_x("{\"a\":[5,6],\"i\":1,\"zz\":{\"zz\":1}}"),
            ),
            (
                ".x.w[.w] = 1",
                &nested_with_x("{\"a\":[5,6],\"i\":1,\"w\":{\"null\":1}}"),
            ),
            (
                ".l[0].w[.w] = 1",
                &nested_replaced("[{},", "[{\"w\":{\"null\":1}},"),
            ),
            (
                ".l[].w[.w] = 1",
                &nested_replaced("[{},", "[{\"w\":{\"null\":1}},"),
            ),
            // `length` and `keys` count the created field.
            (
                ".zz[length] = 1",
                &nested_with(",\"zz\":[null,null,null,null,null,null,null,1]"),
            ),
            (
                ".zz[(keys | length)] = 1",
                &nested_with(",\"zz\":[null,null,null,null,null,null,null,1]"),
            ),
            (
                ".zz[(keys | .[-1])] = 1",
                &nested_with(",\"zz\":{\"zz\":1}"),
            ),
            // `keys[i]` on each side of the created key, which is the last.
            (".zz[keys[0]] = 1", &nested_with(",\"zz\":{\"x\":1}")),
            (".zz[keys[6]] = 1", &nested_with(",\"zz\":{\"zz\":1}")),
            (".zz[keys[7]] = 1", &nested_with(",\"zz\":{\"null\":1}")),
            (".zz[keys[8]] = 1", &nested_with(",\"zz\":{\"null\":1}")),
            (".zz[keys[-1]] = 1", &nested_with(",\"zz\":{\"zz\":1}")),
            (".zz[keys[-2]] = 1", &nested_with(",\"zz\":{\"c\":1}")),
            (".zz[(keys | .[-2])] = 1", &nested_with(",\"zz\":{\"c\":1}")),
            (
                ".zz[(keys[0] | length)] = 1",
                &nested_with(",\"zz\":[null,1]"),
            ),
            (
                ".zz[(keys | length) - 1] = 1",
                &nested_with(",\"zz\":[null,null,null,null,null,null,1]"),
            ),
            (
                ".x.zz[keys[2]] = 1",
                &nested_with_x("{\"a\":[5,6],\"i\":1,\"zz\":{\"zz\":1}}"),
            ),
            (".x.zz[keys[3]]", "null\n"),
            (
                ".c | .w[length] = 1",
                "{\"k\":1,\"a\":[1,2,3],\"w\":[null,null,null,1]}\n",
            ),
            (
                ".c.w[length] = 1",
                &nested_replaced("[1,2,3]}", "[1,2,3],\"w\":[null,null,null,1]}"),
            ),
            (
                ".c.w[keys[-1]] = 1",
                &nested_replaced("[1,2,3]}", "[1,2,3],\"w\":{\"w\":1}}"),
            ),
            // An update writes at the key its first read found.
            (
                ".zz[(.zz | tag)] |= 1",
                &nested_with(",\"zz\":{\"!!null\":1}"),
            ),
            (".zz[.zz // \"d\"] |= 1", &nested_with(",\"zz\":{\"d\":1}")),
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

/// yq's `=` reads its left side a second time, read-only, over the document its first read created
/// fields in, and writes where that read lands: a key that reads the created field's tag, type or
/// length, or reads it with `//`, lands elsewhere (yq: `.zz[(.zz | tag)] = 1` is
/// `zz: {"!!null": null}`, `.zz[(.zz | length)] = 1` is `zz: [null, 1]`). Since #8466 `=` re-reads
/// the left side when the second pass stays reachable, matching yq's `zz: [null, 1]` for length,
/// while the first three keep the first read's key per ADR-0018 rule 4(b) because matching yq
/// would discard the write (`docs/compliance/yq/limitations.md`).
#[test]
fn an_assignment_writes_at_the_key_its_first_read_found_8439() -> Result<()> {
    check(
        NESTED,
        &[
            (
                ".zz[(.zz | tag)] = 1",
                &nested_with(",\"zz\":{\"!!null\":1}"),
            ),
            (
                ".zz[(.zz | type)] = 1",
                &nested_with(",\"zz\":{\"!!null\":1}"),
            ),
            (".zz[.zz // \"d\"] = 1", &nested_with(",\"zz\":{\"d\":1}")),
            (".zz[(.zz | length)] = 1", &nested_with(",\"zz\":[null,1]")),
        ],
    )
}

/// `-i` keeps the comments and the anchors around what the key writes, and a write through an
/// alias reaches the anchored node, as in yq.
#[test]
fn an_index_key_write_in_place_keeps_comments_and_anchors_8439() -> Result<()> {
    let doc = "# top comment\nx: {a: [5, 6], i: 1} # x line\nbase: &anc\n  - 1 # one\n  - 2\n\
               ref: *anc\nk: 1\n";
    for (filter, want) in [
        (
            ".base[.zz] = 9",
            "# top comment\nx: {a: [5, 6], i: 1} # x line\nbase: &anc\n  - 9 # one\n  - 9\n\
             ref: *anc\nk: 1\n",
        ),
        (
            ".x.a[.i] = 7",
            "# top comment\nx: {a: [5, 7], i: 1} # x line\nbase: &anc\n  - 1 # one\n  - 2\n\
             ref: *anc\nk: 1\n",
        ),
        (
            ".x.zz[.zz] = 1",
            "# top comment\nx: {a: [5, 6], i: 1, zz: {null: 1}} # x line\nbase: &anc\n  - 1 # one\n\
             \x20 - 2\nref: *anc\nk: 1\n",
        ),
        (
            "del(.base[.zz])",
            "# top comment\nx: {a: [5, 6], i: 1} # x line\nbase: &anc []\nref: *anc\nk: 1\n",
        ),
        (
            ".base[.k] |= . + 10",
            "# top comment\nx: {a: [5, 6], i: 1} # x line\nbase: &anc\n  - 1 # one\n  - 12\n\
             ref: *anc\nk: 1\n",
        ),
        (
            ".ref[.zz] = 3",
            "# top comment\nx: {a: [5, 6], i: 1} # x line\nbase: &anc\n  - 3 # one\n  - 3\n\
             ref: *anc\nk: 1\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{doc}")?;
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0), "{filter}");
        assert_eq!(std::fs::read_to_string(file.path())?, want, "{filter}");
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".base[.zz]", doc, &["-o=json"])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("1\n2\n", "", 0));
    Ok(())
}

/// Files for the `--eval-all` rows, kept alive by the caller.
fn files(texts: &[&str]) -> Result<Vec<NamedTempFile>> {
    texts
        .iter()
        .map(|text| {
            let mut file = NamedTempFile::new()?;
            write!(file, "{text}")?;
            Ok(file)
        })
        .collect()
}

fn check_files(texts: &[&str], args: &[&str], rows: &[(&str, &str, &str, i32)]) -> Result<()> {
    let files = files(texts)?;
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

/// Under `--eval-all` over one or several documents a computed key that finds nothing across the
/// context list splats the target, matching yq v4.53.3 (#8439, #8497).
#[test]
fn an_index_key_under_eval_all_splats_over_one_document_8439() -> Result<()> {
    let args = ["--eval-all", "-o=json", "-I=0"];
    check_files(
        &["a: [1, 2, 3]\nk: 1\n"],
        &args,
        &[
            (".a[.zz]", "1\n2\n3\n", "", 0),
            (".a[.zz] = 9", "{\"a\":[9,9,9],\"k\":1}\n", "", 0),
            (".a[.zz] |= . + 1", "{\"a\":[2,3,4],\"k\":1}\n", "", 0),
            ("del(.a[.zz])", "{\"a\":[],\"k\":1}\n", "", 0),
            (".a[(.k, .zz)]", "2\n", "", 0),
            (".a[.zz] | key", "0\n1\n2\n", "", 0),
            (
                "[.a[.zz] | path]",
                "[[\"a\",0],[\"a\",1],[\"a\",2]]\n",
                "",
                0,
            ),
            (
                ".zz[.zz] = 1",
                "{\"a\":[1,2,3],\"k\":1,\"zz\":{\"null\":1}}\n",
                "",
                0,
            ),
        ],
    )?;
    check_files(
        &["a: [1, 2, 3]\n", "a: [4, 5]\n"],
        &args,
        &[
            (".a[.zz]", "1\n2\n3\n4\n5\n", "", 0),
            (".a[.zz] = 9", "{\"a\":[9,9,9]}\n{\"a\":[9,9]}\n", "", 0),
            ("del(.a[.zz])", "{\"a\":[]}\n{\"a\":[]}\n", "", 0),
            (".a[(.k, .zz)]", "1\n2\n3\n4\n5\n", "", 0),
            ("[.a[.zz]]", "[1,2,3,4,5]\n", "", 0),
            (
                ".zz[.zz] = 1",
                "{\"a\":[1,2,3],\"zz\":{\"null\":1}}\n{\"a\":[4,5],\"zz\":{\"null\":1}}\n",
                "",
                0,
            ),
        ],
    )
}

/// Under `--eval-all` over several documents yq reads top-level computed index keys once over the
/// whole document list (`.a[.zz] = 9` over these two files writes `[9,2,3]` and `[9,5]` from the
/// second document's `zz: 0`), while `[...]` runs per document (#8439, #8497). Without `--eval-all`
/// each document reads its own key, as in yq.
#[test]
fn an_index_key_under_eval_all_refuses_rather_than_splatting_8439() -> Result<()> {
    let texts = ["a: [1, 2, 3]\nk: 1\n", "a: [4, 5]\nzz: 0\n"];
    let rows = [
        (
            ".a[.zz] = 9",
            "{\"a\":[9,2,3],\"k\":1}\n{\"a\":[9,5],\"zz\":0}\n",
            "",
            0,
        ),
        (
            ".a[.k] = 9",
            "{\"a\":[1,9,3],\"k\":1}\n{\"a\":[4,9],\"zz\":0}\n",
            "",
            0,
        ),
        (".a[.zz]", "1\n4\n", "", 0),
        (
            ".a[.k] |= . + 1",
            "{\"a\":[1,3,3],\"k\":1}\n{\"a\":[4,6],\"zz\":0}\n",
            "",
            0,
        ),
        (
            "del(.a[.zz])",
            "{\"a\":[2,3],\"k\":1}\n{\"a\":[5],\"zz\":0}\n",
            "",
            0,
        ),
        ("[.a[.zz]]", "[1,2,3,4]\n", "", 0),
        (
            "[.a[.zz] | path]",
            "[[\"a\",0],[\"a\",1],[\"a\",2],[\"a\",0]]\n",
            "",
            0,
        ),
        (".a[.zz]?", "1\n4\n", "", 0),
    ];
    check_files(&texts, &["--eval-all", "-o=json", "-I=0"], &rows)?;
    check_files(
        &["a: [1, 2, 3]\nk: 1\n---\na: [4, 5]\nzz: 0\n"],
        &["--eval-all", "-o=json", "-I=0"],
        &rows,
    )?;
    let plain = [
        (".a[.zz]", "1\n2\n3\n4\n", "", 0),
        (
            ".a[.zz] = 9",
            "{\"a\":[9,9,9],\"k\":1}\n{\"a\":[9,5],\"zz\":0}\n",
            "",
            0,
        ),
        (
            "del(.a[.zz])",
            "{\"a\":[],\"k\":1}\n{\"a\":[5],\"zz\":0}\n",
            "",
            0,
        ),
        (".a[(.k, .zz)]", "2\n4\n", "", 0),
        (".a[.k]", "2\n4\n5\n", "", 0),
        (
            ".a[.k] = 9",
            "{\"a\":[1,9,3],\"k\":1}\n{\"a\":[9,9],\"zz\":0}\n",
            "",
            0,
        ),
    ];
    check_files(&texts, &["-o=json", "-I=0"], &plain)?;
    check_files(
        &["a: [1, 2, 3]\nk: 1\n---\na: [4, 5]\nzz: 0\n"],
        &["-o=json", "-I=0"],
        &plain,
    )
}

/// Under `--eval-all` over several documents yq reads fan-out and nested-path index keys over the
/// first node of the whole document list (over `E1` and `E2`, `.l[].a[.i] = 9` writes `E2`'s
/// `[5,9]` and `[7,9]` by `E1`'s `i: 1`, and `ea '.l[].a[.i]'` is `2 4 6 8`), while `[...]`,
/// `{...}`, `select`, `with`, and `|=` bodies read per document (#8439, #8497). Over one document
/// `ea` is a plain run, and without `--eval-all` each document is its own run, as in yq.
#[test]
fn a_key_under_eval_all_over_several_documents_reads_as_main_did_8439() -> Result<()> {
    const E1: &str = "l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}]\n";
    const E2: &str = "l: [{a: [5, 6], i: 0}, {a: [7, 8]}]\n";
    const E3: &str = "l: [{a: [5, 6]}, {a: [7, 8]}]\n";
    const H1: &str = "x: {a: [5, 6], i: 1}\ni: 0\n";
    const H4: &str = "x: {a: [7, 8], i: 0}\n";
    let ea = ["--eval-all", "-o=json", "-I=0"];
    check_files(
        &[E1, E2],
        &ea,
        &[
            (
                ".l[].a[.i] = 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n{\"l\":[{\"a\":[5,9],\"i\":0},{\"a\":[7,9]}]}\n",
                "",
                0,
            ),
            (
                ".l[].a[.i] |= 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n{\"l\":[{\"a\":[5,9],\"i\":0},{\"a\":[7,9]}]}\n",
                "",
                0,
            ),
            (
                "del(.l[].a[.i])",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]}\n{\"l\":[{\"a\":[5],\"i\":0},{\"a\":[7]}]}\n",
                "",
                0,
            ),
            (".l[].a[.i]", "2\n4\n6\n8\n", "", 0),
            (
                "with(.l[].a[.i]; . = 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n{\"l\":[{\"a\":[5,9],\"i\":0},{\"a\":[7,9]}]}\n",
                "",
                0,
            ),
            ("[.l[].a[.i]]", "[2,4,5,7]\n", "", 0),
            (
                "[.l[].a[.i] = 9]",
                "[{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]},{\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}]\n",
                "",
                0,
            ),
            (
                ".l[0].a[.i] = 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,4],\"i\":0}]}\n{\"l\":[{\"a\":[5,9],\"i\":0},{\"a\":[7,8]}]}\n",
                "",
                0,
            ),
            (".l[0].a[.i]", "2\n6\n", "", 0),
            ("[.l[].a[.i]] as $v | $v", "[2,4,5,7]\n", "", 0),
            (
                "select(.l[].a[.i] == 2)",
                "{\"l\":[{\"a\":[1,2],\"i\":1},{\"a\":[3,4],\"i\":0}]}\n",
                "",
                0,
            ),
            (
                "{\"y\": .l[].a[.i]}",
                "{\"y\":2}\n{\"y\":4}\n{\"y\":5}\n{\"y\":7}\n",
                "",
                0,
            ),
            (
                "with(.l; .[].a[.i] = 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n{\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}\n",
                "",
                0,
            ),
            (". as $d | $d.l[].a[.i]", "2\n4\n5\n7\n", "", 0),
            (".l as $l | $l[].a[.i]", "2\n4\n5\n7\n", "", 0),
            (
                ".l[].a[.l[0].i] = 9",
                "{\"l\":[{\"a\":[9,9],\"i\":1},{\"a\":[9,9],\"i\":0}]}\n{\"l\":[{\"a\":[9,9],\"i\":0},{\"a\":[9,9]}]}\n",
                "",
                0,
            ),
            (
                ".l[].a[0] = 9",
                "{\"l\":[{\"a\":[9,2],\"i\":1},{\"a\":[9,4],\"i\":0}]}\n{\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}\n",
                "",
                0,
            ),
        ],
    )?;
    check_files(
        &[E2, E1],
        &ea,
        &[
            (
                ".l[].a[.i] = 9",
                "{\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}\n{\"l\":[{\"a\":[9,2],\"i\":1},{\"a\":[9,4],\"i\":0}]}\n",
                "",
                0,
            ),
            (
                "del(.l[].a[.i])",
                "{\"l\":[{\"a\":[6],\"i\":0},{\"a\":[8]}]}\n{\"l\":[{\"a\":[2],\"i\":1},{\"a\":[4],\"i\":0}]}\n",
                "",
                0,
            ),
            ("[.l[].a[.i]]", "[5,7,2,4]\n", "", 0),
        ],
    )?;
    check_files(
        &[E1, E3],
        &ea,
        &[
            (
                ".l[].a[.i] = 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n{\"l\":[{\"a\":[5,9]},{\"a\":[7,9]}]}\n",
                "",
                0,
            ),
            (
                "del(.l[].a[.i])",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]}\n{\"l\":[{\"a\":[5]},{\"a\":[7]}]}\n",
                "",
                0,
            ),
        ],
    )?;
    check_files(
        &[E3, E1],
        &ea,
        &[(
            "del(.l[].a[.i])",
            "{\"l\":[{\"a\":[]},{\"a\":[]}]}\n{\"l\":[{\"a\":[],\"i\":1},{\"a\":[],\"i\":0}]}\n",
            "",
            0,
        )],
    )?;
    // Two documents of one file are the same list.
    check_files(
        &["- {a: [1, 2], i: 1}\n- {a: [3, 4], i: 0}\n---\n- {a: [5, 6], i: 0}\n- {a: [7, 8]}\n"],
        &ea,
        &[
            (
                ".[] |= (.[].a[.i] = 9)",
                "",
                "Error: Cannot index array with string \"a\"\n",
                1,
            ),
            (
                ".[].a[.i] = 9",
                "[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]\n[{\"a\":[5,9],\"i\":0},{\"a\":[7,9]}]\n",
                "",
                0,
            ),
        ],
    )?;
    // One node per document after `.x`: the key reads the first document's `.x` (#8497).
    check_files(
        &[H1, H4],
        &ea,
        &[
            (
                ".x.a[.i] = 9",
                "{\"x\":{\"a\":[5,9],\"i\":1},\"i\":0}\n{\"x\":{\"a\":[7,9],\"i\":0}}\n",
                "",
                0,
            ),
            (
                "del(.x.a[.i])",
                "{\"x\":{\"a\":[5],\"i\":1},\"i\":0}\n{\"x\":{\"a\":[7],\"i\":0}}\n",
                "",
                0,
            ),
            (".x.a[.i]", "6\n8\n", "", 0),
        ],
    )?;
    // One document under `--eval-all` is a plain run.
    check_files(&[E1], &ea, &[(".l[].a[.i]", "2\n4\n", "", 0)])?;
    check_files(&[H1], &ea, &[(".x.a[.i]", "6\n", "", 0)])?;
    // Without `--eval-all` each document is its own run, in yq as here.
    let plain = ["-o=json", "-I=0"];
    check_files(
        &[E1, E2],
        &plain,
        &[
            (".l[].a[.i]", "2\n4\n5\n7\n", "", 0),
            (
                ".l[].a[.i] = 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n{\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}\n",
                "",
                0,
            ),
            (
                "del(.l[].a[.i])",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]}\n{\"l\":[{\"a\":[6],\"i\":0},{\"a\":[8]}]}\n",
                "",
                0,
            ),
        ],
    )?;
    check_files(&[H1, H4], &plain, &[(".x.a[.i]", "6\n7\n", "", 0)])
}

/// jq mode reads the key as jq does: from the chain's input, an absent key is `null`, and `null`
/// does not index an array (jq 1.7.1).
#[test]
fn jq_mode_keeps_its_index_keys_8439() -> Result<()> {
    let json = "{\"a\":[1,2,3],\"m\":{\"x\":1},\"k\":1,\"x\":{\"a\":[5,6],\"i\":1},\"i\":0}";
    let error = |what: &str| format!("jq: error (at <stdin>:0): Cannot index {what} with null\n");
    for (filter, out, err) in [
        (".a[.zz]", "", error("array")),
        ("[path(.a[.zz])]", "", error("array")),
        (".a[.zz] = 9", "", error("array")),
        ("[.a[(.k, .zz)]]", "", error("array")),
        (".m[.zz]", "", error("object")),
        (".zz[.zz]", "", error("null")),
        ("[.a[empty]]", "[]\n", String::new()),
        (".x.a[.i]", "5\n", String::new()),
        ("(.x.a)[.i]", "5\n", String::new()),
        (".x[\"a\"][.i]", "5\n", String::new()),
        (".x | .a[.i]", "6\n", String::new()),
        (
            ".x.a[.i] = 9",
            "{\"a\":[1,2,3],\"m\":{\"x\":1},\"k\":1,\"x\":{\"a\":[9,6],\"i\":1},\"i\":0}\n",
            String::new(),
        ),
        (
            ".zz[length] = 1",
            "{\"a\":[1,2,3],\"m\":{\"x\":1},\"k\":1,\"x\":{\"a\":[5,6],\"i\":1},\"i\":0,\
             \"zz\":[null,null,null,null,null,1]}\n",
            String::new(),
        ),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, json, &["-c"])?;
        let want_code = if err.is_empty() { 0 } else { 5 };
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, err.as_str(), want_code),
            "{filter}"
        );
    }
    Ok(())
}

/// A computed key after a `.name` step or a `.` is its own traversal of the stage before it, and
/// `omit` still reads such a key over a variable as the node it names (#8266): an alias item
/// matches no index.
#[test]
fn an_index_key_into_a_variable_keeps_the_node_8439() -> Result<()> {
    check(
        "s: [a, b, c]\ni: [&a 1, *a]\nl: [*a]\nm: {k: [&z 0, *z, *a]}\n",
        &[
            (
                ".i as $l | 1 as $j | .s | omit([$l.[$j]])",
                "[\"a\",\"b\",\"c\"]\n",
            ),
            (
                ".i as $l | 0 as $j | .s | omit([$l.[$j]])",
                "[\"a\",\"c\"]\n",
            ),
            (
                ".m as $m | 1 as $j | .s | omit([$m.k[$j]])",
                "[\"a\",\"b\",\"c\"]\n",
            ),
            (
                ".m as $m | 0 as $j | .s | omit([$m.k[$j]])",
                "[\"b\",\"c\"]\n",
            ),
            (
                ".m as $m | 0 as $j | .s | omit([$m.k.[$j]])",
                "[\"b\",\"c\"]\n",
            ),
        ],
    )
}

/// yq evaluates a traversal over the whole list of nodes the stages before it answer, reads the
/// key once over that list, read-only, and indexes every node's target with the first node's
/// keys: `.l[].a[.i]` reads the first element's `i` for every element.
#[test]
fn a_key_after_a_fan_out_reads_the_first_node_8439() -> Result<()> {
    let doc =
        "l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}, {a: [5, 6], i: 1}]\nm: [{}, {w: [7, 8]}]\n\
               s: [1, {a: [1, 2], i: 1}]\nx: {a: [5, 6], i: 1}\ny: {a: [7, 8], i: 0}\ni: 0\n";
    let rest =
        ",\"m\":[{},{\"w\":[7,8]}],\"s\":[1,{\"a\":[1,2],\"i\":1}],\"x\":{\"a\":[5,6],\"i\":1},\
                \"y\":{\"a\":[7,8],\"i\":0},\"i\":0}\n";
    let with_l = |l: &str| format!("{{\"l\":{l}{rest}");
    check(
        doc,
        &[
            (".l[].a[.i]", "2\n4\n6\n"),
            (".l[]?.a[.i]", "2\n4\n6\n"),
            (".l[1:][].a[.i]", "3\n5\n"),
            (".l[].a[(.i, 0)]", "2\n1\n4\n3\n6\n5\n"),
            ("[.l[].a[.zz]]", "[1,2,3,4,5,6]\n"),
            (
                "[.l[].a[.i] | path]",
                "[[\"l\",0,\"a\",1],[\"l\",1,\"a\",1],[\"l\",2,\"a\",1]]\n",
            ),
            ("[.l[].a[.i] | key]", "[1,1,1]\n"),
            ("[.l[].a[.i] | parent]", "[[1,2],[3,4],[5,6]]\n"),
            ("[.s[].a[.i]]", "[1,2]\n"),
            ("[.m[].w[length]]", "[null,8]\n"),
            (
                ".l[].a[.i] = 9",
                &with_l("[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0},{\"a\":[5,9],\"i\":1}]"),
            ),
            (
                ".l[].a[.i] |= . + 10",
                &with_l("[{\"a\":[1,12],\"i\":1},{\"a\":[3,14],\"i\":0},{\"a\":[5,16],\"i\":1}]"),
            ),
            (
                "del(.l[].a[.i])",
                &with_l("[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0},{\"a\":[5],\"i\":1}]"),
            ),
            (
                ".m[].w[length] = 1",
                "{\"l\":[{\"a\":[1,2],\"i\":1},{\"a\":[3,4],\"i\":0},{\"a\":[5,6],\"i\":1}],\
                 \"m\":[{\"w\":[null,1]},{\"w\":[7,1]}],\"s\":[1,{\"a\":[1,2],\"i\":1}],\
                 \"x\":{\"a\":[5,6],\"i\":1},\"y\":{\"a\":[7,8],\"i\":0},\"i\":0}\n",
            ),
            (
                "(.x, .y).a[.i] = 0",
                "{\"l\":[{\"a\":[1,2],\"i\":1},{\"a\":[3,4],\"i\":0},{\"a\":[5,6],\"i\":1}],\
                 \"m\":[{},{\"w\":[7,8]}],\"s\":[1,{\"a\":[1,2],\"i\":1}],\
                 \"x\":{\"a\":[5,0],\"i\":1},\"y\":{\"a\":[7,0],\"i\":0},\"i\":0}\n",
            ),
            // A prefix with no effect runs twice, `select` included.
            ("[(.l[] | select(.i >= 0)).a[.i]]", "[2,4,6]\n"),
            ("[(.l[] | select(.i == 0), .x).a[.i]]", "[3,5]\n"),
            // One node before the traversal: its own key, as before.
            ("[.x, .y][1].a[.i]", "7\n"),
            ("{\"a\": [3, 4], \"i\": 1}.a[.i]", "4\n"),
            ("[.l[] | select(.i == 1)] | .[1].a[.i]", "6\n"),
        ],
    )?;
    // A prefix that calls a function cannot be run again, so a key that reads its input raises
    // rather than reading each node's own (yq has no `def`; succinctly's own extension surface).
    for filter in ["def f: .l[]; (f).a[.i]", "def f: .; [(.l[] | f).a[.i]]"] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, doc, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (
                "",
                "Error: succinctly yq: an index key after a stage that may answer several nodes \
                 reads yq's first node, which this stage cannot be run again to find\n",
                1
            ),
            "{filter}"
        );
    }
    // A key that reads no input needs no first node.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "def f: .l[]; [(f).a[0]]",
        doc,
        &["--jq-extensions", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("[1,3,5]\n", "", 0)
    );
    Ok(())
}

/// A key that reaches the context again through `parent` reads the field the target created
/// there, and a key built on `has` sees it too.
#[test]
fn a_key_that_reaches_the_context_again_reads_the_created_field_8439() -> Result<()> {
    let doc = "b: 1\na: 2\n";
    let with = |zz: &str| format!("{{\"b\":1,\"a\":2,\"zz\":{zz}}}\n");
    check(
        doc,
        &[
            (".zz[(.b | parent | .zz)] = 1", &with("{\"null\":1}")),
            (".zz[(.b | parent | .zz)] |= 1", &with("{\"null\":1}")),
            (".zz[(.b | parent | .zz)] += 1", &with("{\"null\":1}")),
            (".zz[(.a | parent).zz] = 1", &with("{\"null\":1}")),
            ("[.zz[(.b | parent | .zz)]]", "[null]\n"),
            (".zz[(.zz | key)] = 1", &with("{\"zz\":1}")),
            (".zz[has(\"zz\")] = 1", &with("{\"true\":1}")),
            (".zz[has(\"b\")] = 1", &with("{\"true\":1}")),
            (".zz[has(\"q\")] = 1", &with("{\"false\":1}")),
            ("[.zz[has(\"zz\")]]", "[null]\n"),
            (".zz[to_entries | length] = 1", &with("[null,null,null,1]")),
            (".zz[keys[-3]] = 1", &with("{\"b\":1}")),
            (".zz[keys[-2]] = 1", &with("{\"a\":1}")),
        ],
    )?;
    // The created key counts in an out-of-range read's error too.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".zz[keys[-4]] = 1", doc, &["-o=json", "-I=0"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: index [-4] out of range, array size is 3\n", 1)
    );
    Ok(())
}

/// A key read in place, or over a copy, is kept with the mapping it was read over and read again
/// over another: two mappings of different sizes in one run answer their own key counts.
#[test]
fn a_kept_key_is_read_again_over_another_mapping_8439() -> Result<()> {
    check(
        "l: [{a: 1}, {a: 1, b: 2}, {a: 1}]\n",
        &[
            (
                "[.l[0].zz[keys[]], .l[1].zz[keys[]], .l[0].zz[keys[]]] | length",
                "7\n",
            ),
            (
                "[.l[0].zz[(.zz | key)], .l[1].zz[(keys[] | select(. != \"zz\"))], \
                 .l[0].zz[(keys[] | select(. != \"zz\"))]] | length",
                "4\n",
            ),
            (
                "[.l[0].zz[to_entries[] | .key], .l[1].zz[to_entries[] | .key]] | length",
                "5\n",
            ),
        ],
    )
}

/// A key that reads the created field over a large mapping, once per element of a loop over it,
/// reads one copy of the mapping (or none), and evaluates a key that reads only its input once: at
/// 20000 elements each shape here takes about a second on a debug build, where a copy per element
/// took minutes.
#[test]
fn a_created_field_key_read_in_a_loop_is_linear_8439() -> Result<()> {
    let n: usize = 20_000;
    let doc: String = std::iter::once("k0: 1\nk1: 2\na:\n".to_string())
        .chain((0..n).map(|i| format!("  - {i}\n")))
        .collect();
    let mut file = NamedTempFile::new()?;
    write!(file, "{doc}")?;
    for filter in [
        ".a[] as $i | .zz[has(\"zz\")]",
        ".a[] as $i | .zz[(.zz | key)]",
        ".a[] as $i | .zz[(.zz | parent | length)]",
        ".a[] as $i | .zz[(.[] | select(. == 1))]",
        ".a[] as $i | .zz[to_entries | length]",
        ".a[] as $i | .zz[$i | tostring]",
        ".a[] as $i | .zz[length]",
    ] {
        let started = std::time::Instant::now();
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-o=json", "-I=0"])?;
        let elapsed = started.elapsed();
        assert_eq!((stdout.lines().count(), code), (n, 0), "{filter}: {stderr}");
        assert!(
            elapsed < std::time::Duration::from_secs(30),
            "{filter} took {elapsed:?}"
        );
    }
    Ok(())
}
