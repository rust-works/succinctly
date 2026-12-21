//! #7354: follow-up to #7292 covering (1) path-yielding `.[]` and `..` (`path`, `key`, `parent`,
//! `line`, `select(...) | path`, `.. | path`, `... | path`) collapsing collection keys and plain
//! `""` keys onto the first slot with the last field, and (2) merged mappings combining `<<`,
//! plain/quoted `""`, and collection keys keeping chronological overwrite order under both
//! default (legacy) and `--yaml-fix-merge-anchor-to-spec` modes. Every expected stdout row below
//! was captured live from pinned `yq` v4.53.3 (`-o=json -I=0`), except the documented #2664 `key`
//! spelling (`""` where yq prints the collection node `[2]`) and #2519's materializing collision
//! guard (`tojson` / `[.]` / `map_values(first)`).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC_JSON: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

const PATH_ROWS: &[(&str, &str, &str)] = &[
    (
        "? [1]\n: p\n? [2]\n: q\nr: 1\n",
        "[.[] | path]",
        "[[\"\"],[\"r\"]]\n",
    ),
    (
        "? [1]\n: p\n? [2]\n: q\nr: 1\n",
        "(.[] | path)",
        "[\"\"]\n[\"r\"]\n",
    ),
    (
        "? [1]\n: p\n? [2]\n: q\nr: 1\n",
        "[.[] | select(.) | path]",
        "[[\"\"],[\"r\"]]\n",
    ),
    ("? [1]\n: p\n? [2]\n: q\nr: 1\n", "[.[] | line]", "[4,5]\n"),
    (
        "? [1]\n: p\n? [2]\n: q\nr: 1\n",
        "[.[] | parent | path]",
        "[[],[]]\n",
    ),
    (
        "? [1]\n: p\n? [2]\n: q\nr: 1\n",
        "[.[] | parent | length]",
        "[3,3]\n",
    ),
    (
        "? [1]\n: p\n? [2]\n: q\nr: 1\n",
        "[.. | path]",
        "[[],[\"\"],[\"r\"]]\n",
    ),
    ("? [1]\n: p\n? [2]\n: q\nr: 1\n", "[.. | line]", "[1,4,5]\n"),
    (
        "? [1]\n: p\n? {a: 1}\n: s\n? [2]\n: q\nr: 1\n",
        "[.[] | path]",
        "[[\"\"],[\"r\"]]\n",
    ),
    (
        "? [1]\n: p\n? {a: 1}\n: s\n? [2]\n: q\nr: 1\n",
        "[.[] | line]",
        "[6,7]\n",
    ),
    (
        "\"\": a\n? [1]\n: b\nr: 1\n",
        "[.[] | path]",
        "[[\"\"],[\"r\"]]\n",
    ),
    ("\"\": a\n? [1]\n: b\nr: 1\n", "[.[] | line]", "[3,4]\n"),
    (
        "\"\": a\n? [1]\n: b\nr: 1\n",
        "[.. | path]",
        "[[],[\"\"],[\"r\"]]\n",
    ),
    (
        "? [1]\n: a\n\"\": b\nr: 1\n",
        "[.[] | path]",
        "[[\"\"],[\"r\"]]\n",
    ),
    (
        "? [1]\n: a\n\"\": b\nr: 1\n",
        "[.[] | key]",
        "[\"\",\"r\"]\n",
    ),
    ("? [1]\n: a\n\"\": b\nr: 1\n", "[.[] | line]", "[3,4]\n"),
    (
        "? [1]\n: a\n\"\": b\nr: 1\n",
        "[... | path]",
        "[[],[\"\"],[\"\"],[\"r\"],[\"r\"]]\n",
    ),
    (
        "\"\": a\n? [1]\n: b\n\"\": c\nr: 1\n",
        "[.[] | path]",
        "[[\"\"],[\"r\"]]\n",
    ),
    (
        "\"\": a\n? [1]\n: b\n\"\": c\nr: 1\n",
        "[.[] | key]",
        "[\"\",\"r\"]\n",
    ),
    (
        "\"\": a\n? [1]\n: b\n\"\": c\nr: 1\n",
        "[.[] | line]",
        "[4,5]\n",
    ),
    (
        "? [1]\n: a\n\"\": b\n? [2]\n: c\nr: 1\n",
        "[.[] | path]",
        "[[\"\"],[\"r\"]]\n",
    ),
    (
        "? [1]\n: a\n\"\": b\n? [2]\n: c\nr: 1\n",
        "[.[] | line]",
        "[5,6]\n",
    ),
    (
        "a: 1\n? [1]\n: p\nb: 2\n? [2]\n: q\n",
        "[.[] | path]",
        "[[\"a\"],[\"\"],[\"b\"]]\n",
    ),
    (
        "a: 1\n? [1]\n: p\nb: 2\n? [2]\n: q\n",
        "[.[] | line]",
        "[1,6,4]\n",
    ),
    (
        "o:\n  ? [1]\n  : p\n  ? [2]\n  : q\n  r: 1\n",
        "[.o[] | path]",
        "[[\"o\",\"\"],[\"o\",\"r\"]]\n",
    ),
    (
        "o:\n  ? [1]\n  : p\n  ? [2]\n  : q\n  r: 1\n",
        "[.o[] | line]",
        "[5,6]\n",
    ),
    (
        "o:\n  ? [1]\n  : p\n  ? [2]\n  : q\n  r: 1\n",
        "[.o[] | parent | path]",
        "[[\"o\"],[\"o\"]]\n",
    ),
    (
        "? [1]\n: [10, 20]\n? [2]\n: [30, 40]\nr: 1\n",
        "[.[] | .[] | path]",
        "[[\"\",0],[\"\",1]]\n",
    ),
    (
        "? [1]\n: [10, 20]\n? [2]\n: [30, 40]\nr: 1\n",
        "[.[] | .[] | parent | path]",
        "[[\"\"],[\"\"]]\n",
    ),
    // Alias keys naming collections stay distinct even when another key or collection key collapses.
    (
        "a: &x [1]\nb: &y [2]\n*x : 1\n*y : 2\n? [3]\n: p\n? [4]\n: q\n",
        "[.[]]",
        "[[1],[2],1,2,\"q\"]\n",
    ),
    (
        "a: &x [1]\nb: &y [2]\n*x : 1\n*y : 2\n? [3]\n: p\n? [4]\n: q\n",
        "map(.)",
        "[[1],[2],1,2,\"q\"]\n",
    ),
    (
        "a: &x [1]\nb: &y [2]\n*x : 1\n*y : 2\n? [3]\n: p\n? [4]\n: q\n",
        "[.[] | line]",
        "[1,2,3,4,8]\n",
    ),
    (
        "a: &x [1]\nb: &y [2]\n*x : 1\n*y : 2\n? [3]\n: p\n? [4]\n: q\n",
        "[.[] | path] | length",
        "5\n",
    ),
    (
        "a: &x [1]\nb: &y [2]\n*x : 1\n*y : 2\nc: 3\nc: 4\n",
        "[.[]]",
        "[[1],[2],1,2,4]\n",
    ),
    (
        "a: &x [1]\nb: &y [2]\n*x : 1\n*y : 2\nc: 3\nc: 4\n",
        "map(.)",
        "[[1],[2],1,2,4]\n",
    ),
    (
        "a: &x [1]\nb: &y [2]\n*x : 1\n*y : 2\nc: 3\nc: 4\n",
        "[.[] | path] | length",
        "5\n",
    ),
];

const MERGE_ROWS: &[(&str, &str, &str)] = &[
    (
        "m: &m {zz: 1}\n\"\": 0\n<<: *m\n? [1]\n: p\n\"\": 1\n",
        "[.[]]",
        "[{\"zz\":1},1,1]\n",
    ),
    (
        "m: &m {zz: 1}\n\"\": 0\n<<: *m\n? [1]\n: p\n\"\": 1\n",
        "map(.)",
        "[{\"zz\":1},1,1]\n",
    ),
    (
        "m: &m {zz: 1}\n\"\": 0\n<<: *m\n? [1]\n: p\n\"\": 1\n",
        "[.[] | path]",
        "[[\"m\"],[\"\"],[\"m\",\"zz\"]]\n",
    ),
    (
        "m: &m {zz: 1}\n\"\": 0\n<<: *m\n? [1]\n: p\n\"\": 1\n",
        "[.[] | line]",
        "[1,6,1]\n",
    ),
    (
        "\"\": 0\n<<: {a: 1}\n\"\": p\n? [1]\n: 1\n\"\": 5\n",
        "[.[]]",
        "[5,1]\n",
    ),
    (
        "\"\": 0\n<<: {a: 1}\n\"\": p\n? [1]\n: 1\n\"\": 5\n",
        "map(.)",
        "[5,1]\n",
    ),
    (
        "\"\": 0\n<<: {a: 1}\n\"\": p\n? [1]\n: 1\n\"\": 5\n",
        "[.[] | line]",
        "[6,2]\n",
    ),
    (
        "\"\": 0\n<<: {a: 1}\n\"\": 5\n? [1]\n: 1\n",
        "[.[]]",
        "[1,1]\n",
    ),
    (
        "\"\": 0\n<<: {a: 1}\n\"\": 5\n? [1]\n: 1\n",
        "[.[] | line]",
        "[5,2]\n",
    ),
    ("? [1]\n: 0\n<<: {a: 1}\n\"\": 5\n", "[.[]]", "[5,1]\n"),
    (
        "? [1]\n: 0\n<<: {a: 1}\n\"\": 5\n",
        "[.[] | line]",
        "[4,3]\n",
    ),
    ("? [1]\n: 0\n<<: {a: 1}\n? [2]\n: 5\n", "[.[]]", "[5,1]\n"),
    (
        "? [1]\n: p\n\"\": 0\n<<: {a: 1}\n? [1]\n: q\n",
        "[.[]]",
        "[\"q\",1]\n",
    ),
    (
        "? [1]\n: p\n\"\": 0\n<<: {a: 1}\n? [1]\n: q\n",
        "[.[] | line]",
        "[6,4]\n",
    ),
    (
        "? [1]\n: p\n? [2]\n: m\n<<: {a: 1}\n? [1]\n: q\n",
        "[.[]]",
        "[\"q\",1]\n",
    ),
    (
        "? [1]\n: p\n? [2]\n: m\n<<: {a: 1}\n? [1]\n: q\n",
        "[.[] | line]",
        "[7,5]\n",
    ),
    (
        "\"\": 0\n<<: {a: 1}\n? [1]\n: 1\n'': 5\n",
        "[.[]]",
        "[5,1]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : 0\n  a: 1\no:\n  <<: *m\n  \"\": 5\n  ? [2]\n  : 9\n",
        ".o | [.[]]",
        "[9,1]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : 0\n  a: 1\no:\n  <<: *m\n  ? [2]\n  : 9\n  \"\": 5\n",
        ".o | [.[]]",
        "[5,1]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : 9\n  a: 1\no:\n  \"\": 0\n  <<: *m\n",
        ".o | [.[]]",
        "[9,1]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : 9\n  a: 1\no:\n  \"\": 0\n  <<: *m\n",
        ".o | [.[] | path]",
        "[[\"m\",\"\"],[\"m\",\"a\"]]\n",
    ),
    (
        "m: &m\n  \"\": 9\n  a: 1\no:\n  ? [1]\n  : 0\n  <<: *m\n",
        ".o | [.[]]",
        "[9,1]\n",
    ),
    (
        "m: &m\n  \"\": 9\n  a: 1\no:\n  ? [1]\n  : 0\n  <<: *m\n",
        ".o | [.[] | path]",
        "[[\"m\",\"\"],[\"m\",\"a\"]]\n",
    ),
    (
        "m1: &m1\n  ? [1]\n  : 1\n  a: 10\nm2: &m2\n  \"\": 2\n  b: 20\no:\n  <<: [*m1, *m2]\n",
        ".o | [.[]]",
        "[2,10,20]\n",
    ),
    (
        "m1: &m1\n  ? [1]\n  : 1\n  a: 10\nm2: &m2\n  \"\": 2\n  b: 20\no:\n  <<: [*m1, *m2]\n",
        ".o | [.[] | path]",
        "[[\"m2\",\"\"],[\"m1\",\"a\"],[\"m2\",\"b\"]]\n",
    ),
    (
        "m1: &m1\n  \"\": 0\n  a: 1\nm2: &m2\n  <<: *m1\n  ? [1]\n  : 2\n  \"\": 3\no:\n  <<: *m2\n  b: 4\n",
        ".o | [.[]]",
        "[3,1,4]\n",
    ),
    (
        "m1: &m1\n  \"\": 0\n  a: 1\nm2: &m2\n  <<: *m1\n  ? [1]\n  : 2\n  \"\": 3\no:\n  <<: *m2\n  b: 4\n",
        ".o | [.[] | path]",
        "[[\"m2\",\"\"],[\"m1\",\"a\"],[\"o\",\"b\"]]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : x\n  zz: 1\no:\n  \"\": 0\n  <<: *m\n  ? [2]\n  : p\n  \"\": 1\n",
        "[.. | path]",
        "[[],[\"m\"],[\"m\",\"\"],[\"m\",\"zz\"],[\"o\"],[\"o\",\"\"],[\"o\",\"<<\"]]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : x\n  zz: 1\no:\n  \"\": 0\n  <<: *m\n  ? [2]\n  : p\n  \"\": 1\n",
        ".o | [.[]]",
        "[1,1]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : x\n  zz: 1\no:\n  \"\": 0\n  <<: *m\n  ? [2]\n  : p\n  \"\": 1\n",
        ".o | [.[] | path]",
        "[[\"o\",\"\"],[\"m\",\"zz\"]]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : x\n  zz: 1\no:\n  \"\": 0\n  <<: *m\n  ? [2]\n  : p\n  \"\": 1\n",
        ".o | [.[] | line]",
        "[10,4]\n",
    ),
    // Merge source itself holding both `""` and a collection key, in either order.
    (
        "m: &m\n  \"\": 1\n  ? [1]\n  : 2\no:\n  <<: *m\n  a: 3\n",
        ".o | [.[]]",
        "[2,3]\n",
    ),
    (
        "m: &m\n  \"\": 1\n  ? [1]\n  : 2\no:\n  <<: *m\n  a: 3\n",
        ".o | [.[] | path]",
        "[[\"m\",\"\"],[\"o\",\"a\"]]\n",
    ),
    (
        "m: &m\n  \"\": 1\n  ? [1]\n  : 2\no:\n  <<: *m\n  a: 3\n",
        ".o | [.[] | line]",
        "[4,7]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : 2\n  \"\": 1\no:\n  <<: *m\n  a: 3\n",
        ".o | [.[]]",
        "[1,3]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : 2\n  \"\": 1\no:\n  <<: *m\n  a: 3\n",
        ".o | [.[] | path]",
        "[[\"m\",\"\"],[\"o\",\"a\"]]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : 2\n  \"\": 1\no:\n  <<: *m\n  a: 3\n",
        ".o | [.[] | line]",
        "[4,7]\n",
    ),
];

const SPEC_MERGE_ROWS: &[(&str, &str, &str)] = &[
    (
        "m: &m {zz: 1}\n\"\": 0\n<<: *m\n? [1]\n: p\n\"\": 1\n",
        "[.[]]",
        "[1,{\"zz\":1},1]\n",
    ),
    (
        "m: &m {zz: 1}\n\"\": 0\n<<: *m\n? [1]\n: p\n\"\": 1\n",
        "[.[] | path]",
        "[[\"m\",\"zz\"],[\"m\"],[\"\"]]\n",
    ),
    (
        "\"\": 0\n<<: {a: 1}\n\"\": p\n? [1]\n: 1\n\"\": 5\n",
        "[.[]]",
        "[1,5]\n",
    ),
    (
        "? [1]\n: p\n\"\": 0\n<<: {a: 1}\n? [1]\n: q\n",
        "[.[]]",
        "[1,\"q\"]\n",
    ),
    (
        "m: &m\n  ? [1]\n  : 9\n  a: 1\no:\n  \"\": 0\n  <<: *m\n",
        ".o | [.[]]",
        "[0,1]\n",
    ),
    (
        "m: &m\n  \"\": 9\n  a: 1\no:\n  ? [1]\n  : 0\n  <<: *m\n",
        ".o | [.[]]",
        "[0,1]\n",
    ),
    (
        "m1: &m1\n  ? [1]\n  : 1\n  a: 10\nm2: &m2\n  \"\": 2\n  b: 20\no:\n  <<: [*m1, *m2]\n",
        ".o | [.[]]",
        "[1,20,10]\n",
    ),
    (
        "m1: &m1\n  ? [1]\n  : 1\n  a: 10\nm2: &m2\n  \"\": 2\n  b: 20\no:\n  <<: [*m1, *m2]\n",
        ".o | [.[] | path]",
        "[[\"m1\",\"\"],[\"m2\",\"b\"],[\"m1\",\"a\"]]\n",
    ),
];

#[test]
fn test_path_yielding_iterate_collapses_collection_keys_7354() -> Result<()> {
    for &(document, filter, stdout) in PATH_ROWS {
        let (out, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!(
            (out.as_str(), code),
            (stdout, 0),
            "{filter} on {document:?}"
        );
    }

    // `key` collapses to two entries, the surviving collection key as its node (#8734), and
    // streaming `.[] | parent` emits two copies of the mapping rather than three.
    let doc = "? [1]\n: p\n? [2]\n: q\nr: 1\n";
    let (out, code) = run_yq_stdin("[.[] | key]", doc, JSON)?;
    assert_eq!((out.as_str(), code), ("[[2],\"r\"]\n", 0));

    let (out, stderr, code) = run_yq_stdin_with_stderr(".[] | parent", doc, &[])?;
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(out.matches("r: 1").count(), 2, "stdout: {out:?}");
    Ok(())
}

#[test]
fn test_merged_mapping_with_empty_and_collection_keys_order_7354() -> Result<()> {
    for &(document, filter, stdout) in MERGE_ROWS {
        let (out, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!(
            (out.as_str(), code),
            (stdout, 0),
            "{filter} on {document:?}"
        );
    }
    for &(document, filter, stdout) in SPEC_MERGE_ROWS {
        let (out, code) = run_yq_stdin(filter, document, SPEC_JSON)?;
        assert_eq!(
            (out.as_str(), code),
            (stdout, 0),
            "spec {filter} on {document:?}"
        );
    }
    Ok(())
}

/// #3467 rendering invariants stay intact: `views_differ` forces `MergeView::Rendering` /
/// `MergeView::JsonRendering` to keep separate `by_identity` entries whenever a merged mapping
/// holds a collection key, so `to_entries` lists both and materializing routes keep both entries
/// (step 5e of ADR-0034, #6547) rather than letting `""` overwrite `? [1]`.
#[test]
fn test_merged_collection_key_rendering_guard_preserved_7354() -> Result<()> {
    let doc = "m: &m\n  ? [1]\n  : x\no:\n  <<: *m\n  \"\": 0\n";
    let (out, stderr, code) = run_yq_stdin_with_stderr(".o | to_entries | length", doc, &[])?;
    assert_eq!((out.as_str(), code), ("2\n", 0), "stderr: {stderr}");

    for (filter, expected) in [
        (".o | tojson", "{\n  \"\": \"x\",\n  \"\": 0\n}\n\n"),
        (".o | [.]", "- ? [1]\n  : x\n  \"\": 0\n"),
        (".o | map_values(.)", "? [1]\n: x\n\"\": 0\n"),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (expected, 0),
            "{filter}: stderr={stderr}"
        );
    }

    // Bare `first` is only accepted without a leading `|` in yq mode; running `map_values(first)`
    // at the root hits `yq_map_values_of_document` and must still see both rendered entries.
    let root_doc = "m: &m\n  ? [1]\n  : x\n<<: *m\n\"\": 0\n";
    let (out, stderr, code) = run_yq_stdin_with_stderr("map_values(first)", root_doc, &[])?;
    assert_eq!(code, 0, "map_values(first): stderr={stderr}");
    assert!(
        out.contains("? [1]\n: x\n") && out.contains("\": 0\n"),
        "map_values(first): expected both rendered entries, got: {out:?}"
    );
    Ok(())
}
