//! #8495: in yq v4.53.3, a slice calls `CreateReplacement` on its target node, inheriting the
//! target's `Parent` (and leaving `Document = 0`, `FileIndex = 0`, `Filename = ""`). A slice of a
//! nested sequence (`.a[1:]`, `.[1] | .[1:]`) inherits the target's parent and keeps the document's
//! `document_index`, `file_index`, and `filename`; a slice of a document's root sequence (`.[1:]`)
//! has `Parent == nil`, so the slice and its members answer `0` for `document_index`/`di` and
//! `file_index`/`fi`, and `""` for `filename` (while keeping each member's `line`, `line_comment`,
//! and `key` under the slice). Stepping through an alias member dereferences back to its anchor in
//! the original document tree, restoring the document's origin.
//!
//! Every expected output was captured live from Homebrew yq v4.53.3 (`-o=json -I=0`).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

/// Issue #8495's two-document root sequence with line comments.
const D2: &str = "- x # ex\n- y # why\n---\n- z\n- w # dub\n";

/// Second file for multi-file tests.
const D2_FILE2: &str = "- p # pee\n- q # cue\n---\n- r\n- s # ess\n";

/// Nested sequences under `a` across two documents.
const NESTED_DOC1: &str =
    "a:\n  - 1 # one\n  - 2 # two\n  - 3 # three\n---\na:\n  - x # ex\n  - y # why\n";
const NESTED_DOC2: &str = "a:\n  - m\n  - n\n";

/// Root sequences containing mappings and nested sequences.
const MAP_IN_ROOT: &str = "- a: 1 # a1\n- b: 2 # b2\n---\n- a: 3 # a3\n- b: 4 # b4\n";
const SEQ_IN_ROOT: &str =
    "- [10, 20, 30]\n- [40, 50, 60]\n---\n- [70, 80, 90]\n- [100, 110, 120]\n";

/// Root sequences containing anchored mappings and aliases.
const ALIAS_DOC1: &str = "- &a\n  k: 1\n- *a\n---\n- &b\n  k: 2\n- *b\n";
const ALIAS_DOC2: &str = "- &c\n  k: 3\n- *c\n---\n- &d\n  k: 4\n- *d\n";
const NESTED_ALIAS_DOC: &str = "- &a\n  k: 1\n- m: *a\n---\n- &b\n  k: 2\n- m: *b\n";
const ALIAS_OFFSET_DOC: &str = "- &a\n  k: 1\n- z\n- *a\n---\n- &b\n  k: 2\n- z\n- *b\n";
const ARRAY_ALIAS_DOC: &str = "- &a [10, 20]\n- *a\n---\n- &b [30, 40]\n- *b\n";

fn json(filter: &str, input: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])
}

#[test]
fn root_sequence_slice_document_index_is_zero_8495() -> Result<()> {
    for (filter, expected) in [
        (".[1:] | document_index", "0\n0\n"),
        (".[1:] | di", "0\n0\n"),
        (".[1:] | .[] | document_index", "0\n0\n"),
        (".[1:] | .[] | di", "0\n0\n"),
        ("[.[1:] | .[] | document_index]", "[0]\n[0]\n"),
        (
            ".[1:] | .[] | [key, line, line_comment, document_index]",
            "[0,2,\"why\",0]\n[0,5,\"dub\",0]\n",
        ),
        (
            ".[1:] | .[0] | [key, line, line_comment, document_index]",
            "[0,2,\"why\",0]\n[0,5,\"dub\",0]\n",
        ),
        (
            ".[1:] | .[0] | [line, line_comment, document_index]",
            "[2,\"why\",0]\n[5,\"dub\",0]\n",
        ),
        (".[1:] | .[0] | document_index", "0\n0\n"),
        (".[1:][0] | document_index", "0\n0\n"),
        (
            ".[1:][0] | [key, line, document_index]",
            "[0,2,0]\n[0,5,0]\n",
        ),
        (
            ".[-1:] | .[0] | [key, line, document_index]",
            "[0,2,0]\n[0,5,0]\n",
        ),
        (".[-1:] | .[0] | [line, document_index]", "[2,0]\n[5,0]\n"),
        (".[-1:][0] | document_index", "0\n0\n"),
        (
            ".[:] | .[] | [key, line, document_index]",
            "[0,1,0]\n[1,2,0]\n[0,4,0]\n[1,5,0]\n",
        ),
        (
            ".[0:2] | .[] | [key, line, document_index]",
            "[0,1,0]\n[1,2,0]\n[0,4,0]\n[1,5,0]\n",
        ),
        (".[5:6] | document_index", "0\n0\n"),
        (".[5:6] | .[] | document_index", ""),
        // Computed bounds (including bounds that read `document_index` before detaching).
        (".[(1+0):] | .[] | document_index", "0\n0\n"),
        (
            ".[(1+0):] | .[] | [key, line, document_index]",
            "[0,2,0]\n[0,5,0]\n",
        ),
        (".[(1+0):] | .[0] | document_index", "0\n0\n"),
        (
            ".[length - 1:] | .[0] | [line, document_index]",
            "[2,0]\n[5,0]\n",
        ),
        (
            ".[length - 1:] | .[] | [key, line, document_index]",
            "[0,2,0]\n[0,5,0]\n",
        ),
        (
            ".[(document_index):] | .[] | [., document_index]",
            "[\"x\",0]\n[\"y\",0]\n[\"w\",0]\n",
        ),
        // Chained slices.
        (
            ".[0:2] | .[1:] | .[] | [key, line, document_index]",
            "[0,2,0]\n[0,5,0]\n",
        ),
        (".[0:2] | .[1:] | .[] | document_index", "0\n0\n"),
        (
            ".[0:2] | .[1:] | .[0] | [key, line, document_index]",
            "[0,2,0]\n[0,5,0]\n",
        ),
        (".[0:2] | .[1:] | .[0] | document_index", "0\n0\n"),
        (".[0:2][1:] | .[] | document_index", "0\n0\n"),
        (".[0:2][1:][0] | document_index", "0\n0\n"),
        // Parenthesized pipes, recursion, map, parent, key, path, length, select, unions, root var.
        (
            "(. | .[1:]) | .[] | [., key, line, document_index]",
            "[\"y\",0,2,0]\n[\"w\",0,5,0]\n",
        ),
        (
            "(. | .[1:]) | .[0] | [., line, document_index]",
            "[\"y\",2,0]\n[\"w\",5,0]\n",
        ),
        (
            ".[1:] | .. | [., document_index]",
            "[[\"y\"],0]\n[\"y\",0]\n[[\"w\"],0]\n[\"w\",0]\n",
        ),
        (".[1:] | map(document_index)", "[0]\n[0]\n"),
        (".[1:] | .[0] | parent | document_index", "0\n0\n"),
        (".[1:] | .[0] | key | document_index", "0\n0\n"),
        (".[1:] | .[0] | path | document_index", "0\n0\n"),
        (".[1:] | length | document_index", "0\n0\n"),
        (
            ".[1:] | .[0] | select(document_index == 0)",
            "\"y\"\n\"w\"\n",
        ),
        (".[1:] | .[0] | select(document_index == 1)", ""),
        (
            "select(document_index == 1) | .[1:] | .[] | [., document_index]",
            "[]\n[\"w\",0]\n",
        ),
        (
            "[document_index, (.[1:] | .[0] | document_index), document_index]",
            "[0,0,0]\n[1,0,1]\n",
        ),
        ("(., .[1:]) | document_index", "0\n0\n1\n0\n"),
        (".[1:] | (document_index, file_index)", "0\n0\n0\n0\n"),
        (
            ". as $r | $r[1:] | .[] | [., document_index]",
            "[\"y\",0]\n[\"w\",0]\n",
        ),
        // Non-slice controls keep each document's number.
        (
            ".[] | [key, document_index]",
            "[0,0]\n[1,0]\n[0,1]\n[1,1]\n",
        ),
        (".[1] | document_index", "0\n1\n"),
    ] {
        let (stdout, stderr, code) = json(filter, D2)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn root_slice_nested_members_and_string_root_slice_8495() -> Result<()> {
    for (doc, filter, expected) in [
        (
            MAP_IN_ROOT,
            ".[1:] | .[] | .b | [., line, document_index]",
            "[2,2,0]\n[4,5,0]\n",
        ),
        (
            MAP_IN_ROOT,
            ".[1:] | .[0] | .b | [., line, document_index]",
            "[2,2,0]\n[4,5,0]\n",
        ),
        (
            MAP_IN_ROOT,
            ".[1:] | .[0].b | [., line, document_index]",
            "[2,2,0]\n[4,5,0]\n",
        ),
        (
            MAP_IN_ROOT,
            ".[0:2] | .[] | .[] | [., key, line, document_index]",
            "[1,\"a\",1,0]\n[2,\"b\",2,0]\n[3,\"a\",4,0]\n[4,\"b\",5,0]\n",
        ),
        (
            SEQ_IN_ROOT,
            ".[1:] | .[0] | .[1:] | .[] | [., document_index]",
            "[50,0]\n[60,0]\n[110,0]\n[120,0]\n",
        ),
        (
            SEQ_IN_ROOT,
            ".[1:] | .[0] | .[1:] | document_index",
            "0\n0\n",
        ),
        (
            SEQ_IN_ROOT,
            ".[1:] | .[0] | .[1] | [., document_index]",
            "[50,0]\n[110,0]\n",
        ),
        // Slicing a non-root element keeps the document number.
        (
            SEQ_IN_ROOT,
            ".[1] | .[1:] | .[] | [., document_index]",
            "[50,0]\n[60,0]\n[110,1]\n[120,1]\n",
        ),
        (SEQ_IN_ROOT, ".[1] | .[1:] | document_index", "0\n1\n"),
        // Root string slice detaches too.
        (
            "\"hello\"\n---\n\"world\"\n",
            ".[1:] | [., document_index]",
            "[\"ello\",0]\n[\"orld\",0]\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn root_slice_multi_file_and_eval_all_8495() -> Result<()> {
    let mut f1 = NamedTempFile::new()?;
    let mut f2 = NamedTempFile::new()?;
    write!(f1, "{D2}")?;
    write!(f2, "{D2_FILE2}")?;
    let paths = [f1.path(), f2.path()];

    for (filter, expected) in [
        (".[1:] | document_index", "0\n0\n0\n0\n"),
        (".[1:] | file_index", "0\n0\n0\n0\n"),
        (".[1:] | fi", "0\n0\n0\n0\n"),
        (".[1:] | filename", "\"\"\n\"\"\n\"\"\n\"\"\n"),
        (
            ".[1:] | .[] | [., document_index, file_index, filename]",
            "[\"y\",0,0,\"\"]\n[\"w\",0,0,\"\"]\n[\"q\",0,0,\"\"]\n[\"s\",0,0,\"\"]\n",
        ),
        (
            ".[1:] | .[0] | [., document_index, file_index, filename]",
            "[\"y\",0,0,\"\"]\n[\"w\",0,0,\"\"]\n[\"q\",0,0,\"\"]\n[\"s\",0,0,\"\"]\n",
        ),
        (
            ".[1:] | .[] | [., key, document_index, file_index, filename]",
            "[\"y\",0,0,0,\"\"]\n[\"w\",0,0,0,\"\"]\n[\"q\",0,0,0,\"\"]\n[\"s\",0,0,0,\"\"]\n",
        ),
        // Non-slice controls keep document and file index.
        (
            ".[1] | [., document_index, file_index]",
            "[\"y\",0,0]\n[\"w\",1,0]\n[\"q\",0,1]\n[\"s\",1,1]\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "no-ea: {filter}"
        );
    }

    for (filter, expected) in [
        (".[1:] | document_index", "0\n0\n0\n0\n"),
        (".[1:] | file_index", "0\n0\n0\n0\n"),
        (".[1:] | filename", "\"\"\n\"\"\n\"\"\n\"\"\n"),
        (
            ".[1:] | .[] | [., document_index, file_index]",
            "[\"y\",0,0]\n[\"w\",0,0]\n[\"q\",0,0]\n[\"s\",0,0]\n",
        ),
        (
            ".[1:] | .[0] | [., document_index, file_index]",
            "[\"y\",0,0]\n[\"w\",0,0]\n[\"q\",0,0]\n[\"s\",0,0]\n",
        ),
        (
            ".[1:] | .[] | [., key, document_index, file_index]",
            "[\"y\",0,0,0]\n[\"w\",0,0,0]\n[\"q\",0,0,0]\n[\"s\",0,0,0]\n",
        ),
        (
            ".[1:] | (document_index, file_index)",
            "0\n0\n0\n0\n0\n0\n0\n0\n",
        ),
        ("(., .[1:]) | document_index", "0\n1\n0\n1\n0\n0\n0\n0\n"),
    ] {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &["ea", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "ea: {filter}"
        );
    }
    Ok(())
}

#[test]
fn nested_sequence_slice_keeps_document_and_file_index_8495() -> Result<()> {
    let mut fn1 = NamedTempFile::new()?;
    let mut fn2 = NamedTempFile::new()?;
    write!(fn1, "{NESTED_DOC1}")?;
    write!(fn2, "{NESTED_DOC2}")?;
    let paths = [fn1.path(), fn2.path()];

    for (filter, expected) in [
        (".a[1:] | document_index", "0\n1\n0\n"),
        (".a[1:] | file_index", "0\n0\n1\n"),
        (
            ".a[1:] | .[] | [., document_index, file_index]",
            "[2,0,0]\n[3,0,0]\n[\"y\",1,0]\n[\"n\",0,1]\n",
        ),
        (
            ".a[1:] | .[0] | [., document_index, file_index]",
            "[2,0,0]\n[\"y\",1,0]\n[\"n\",0,1]\n",
        ),
        (
            ".a | .[1:] | .[] | [., document_index, file_index]",
            "[2,0,0]\n[3,0,0]\n[\"y\",1,0]\n[\"n\",0,1]\n",
        ),
        (
            ".a | .[1:] | .[0] | [., document_index, file_index]",
            "[2,0,0]\n[\"y\",1,0]\n[\"n\",0,1]\n",
        ),
        (".a | .[1:] | document_index", "0\n1\n0\n"),
        (
            ".a[1:] | .[] | [key, line, document_index, file_index]",
            "[0,3,0,0]\n[1,4,0,0]\n[0,8,1,0]\n[0,3,0,1]\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn root_slice_alias_member_reattaches_on_dereference_8495() -> Result<()> {
    let mut fa1 = NamedTempFile::new()?;
    let mut fa2 = NamedTempFile::new()?;
    write!(fa1, "{ALIAS_DOC1}")?;
    write!(fa2, "{ALIAS_DOC2}")?;
    let p1 = fa1.path().to_str().expect("utf-8 temp path");
    let p2 = fa2.path().to_str().expect("utf-8 temp path");
    let paths = [fa1.path(), fa2.path()];

    // At the alias node itself, origin stays detached.
    let (stdout, stderr, code) = run_yq_files(
        ".[1:] | .[] | [., document_index, file_index, filename]",
        &paths,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "[{\"k\":1},0,0,\"\"]\n[{\"k\":2},0,0,\"\"]\n[{\"k\":3},0,0,\"\"]\n[{\"k\":4},0,0,\"\"]\n",
            "",
            0,
        )
    );

    // Stepping into `.k` through `*a`/`*b`/`*c`/`*d` jumps back to the anchor in the document tree.
    let expected_deref =
        format!("[1,0,0,\"{p1}\"]\n[2,1,0,\"{p1}\"]\n[3,0,1,\"{p2}\"]\n[4,1,1,\"{p2}\"]\n");
    for filter in [
        ".[1:] | .[0] | .k | [., document_index, file_index, filename]",
        "(.[1:] | .[0] | .k) | [., document_index, file_index, filename]",
    ] {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected_deref.as_str(), "", 0),
            "{filter}"
        );
    }

    // Non-alias element stays detached; alias element re-attaches.
    let expected_mixed = format!(
        "[1,0,0,\"\"]\n[1,0,0,\"{p1}\"]\n[2,0,0,\"\"]\n[2,1,0,\"{p1}\"]\n[3,0,0,\"\"]\n[3,0,1,\"{p2}\"]\n[4,0,0,\"\"]\n[4,1,1,\"{p2}\"]\n"
    );
    let (stdout, stderr, code) = run_yq_files(
        ".[0:2] | .[] | .k | [., document_index, file_index, filename]",
        &paths,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (expected_mixed.as_str(), "", 0)
    );

    // Re-attaching inside a sub-expression does not leak out to sibling expressions.
    let (stdout, stderr, code) = run_yq_files(
        ".[1:] | .[0] | [., (.k | document_index), document_index]",
        &paths,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "[{\"k\":1},0,0]\n[{\"k\":2},1,0]\n[{\"k\":3},0,0]\n[{\"k\":4},1,0]\n",
            "",
            0,
        )
    );

    // Array alias inside root sequence.
    let (stdout, stderr, code) = json(
        ".[0:2] | .[] | .[0] | [., document_index, line]",
        ARRAY_ALIAS_DOC,
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("[10,0,1]\n[10,0,1]\n[30,0,4]\n[30,1,4]\n", "", 0)
    );
    Ok(())
}

#[test]
fn root_slice_unions_depth_optional_and_origin_preservation_8495() -> Result<()> {
    for (doc, filter, expected) in [
        // Ambient NodeOrigin fields survive detachment and alias re-attachment inside unions.
        (
            ALIAS_DOC1,
            ".[1:] | .[0] | ((.k | . + 0 | document_index), 1)",
            "0\n1\n1\n1\n",
        ),
        // Depth > 1 inside root-slice members stays detached across unions and computed slices.
        (
            MAP_IN_ROOT,
            ".[1:] | .[0] | .b | (., document_index)",
            "2\n0\n4\n0\n",
        ),
        (
            MAP_IN_ROOT,
            ".[1:] | .[] | .b | (., document_index)",
            "2\n0\n4\n0\n",
        ),
        (
            MAP_IN_ROOT,
            ".[1:] | .[0] | (.b | (., document_index))",
            "2\n0\n4\n0\n",
        ),
        (
            MAP_IN_ROOT,
            ".[(1+0):] | .[0] | .b | (., document_index)",
            "2\n0\n4\n0\n",
        ),
        // Optional `?` steps preserve root-slice detachment.
        (
            D2,
            ".[1:] | .[0]? | (., document_index)",
            "\"y\"\n0\n\"w\"\n0\n",
        ),
        (
            D2,
            ".[1:] | .[]? | (., document_index)",
            "\"y\"\n0\n\"w\"\n0\n",
        ),
        (
            D2,
            ".[1:]? | (., document_index)",
            "[\"y\"]\n0\n[\"w\"]\n0\n",
        ),
        // Mixed alias / non-alias unions re-attach only the dereferenced alias branches.
        (
            ALIAS_DOC1,
            ".[1:] | .[] | (.k, .) | document_index",
            "0\n0\n1\n0\n",
        ),
        (
            ALIAS_DOC1,
            ".[1:] | .[0] | (.k, .k) | document_index",
            "0\n0\n1\n1\n",
        ),
        (
            ALIAS_DOC1,
            ".[0:2] | .[] | .k | (document_index, file_index)",
            "0\n0\n0\n0\n0\n1\n0\n0\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }

    // Depth > 1 under `--eval-all` stays detached too.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".[1:] | .[0] | .b | (., document_index)",
        MAP_IN_ROOT,
        &["ea", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("2\n4\n0\n0\n", "", 0)
    );

    // Multi-file union re-attachment preserves file_index and filename.
    let mut fa1 = NamedTempFile::new()?;
    let mut fa2 = NamedTempFile::new()?;
    write!(fa1, "{ALIAS_DOC1}")?;
    write!(fa2, "{ALIAS_DOC2}")?;
    let p1 = fa1.path().to_str().expect("utf-8 temp path");
    let p2 = fa2.path().to_str().expect("utf-8 temp path");
    let paths = [fa1.path(), fa2.path()];
    let expected =
        format!("[0,0,\"{p1}\"]\n1\n[1,0,\"{p1}\"]\n1\n[0,1,\"{p2}\"]\n1\n[1,1,\"{p2}\"]\n1\n");
    let (stdout, stderr, code) = run_yq_files(
        ".[1:] | .[0] | ((.k | . + 0 | [document_index, file_index, filename]), 1)",
        &paths,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (expected.as_str(), "", 0)
    );
    Ok(())
}

#[test]
fn root_slice_bound_variables_preserve_their_own_origin_8495() -> Result<()> {
    for (filter, expected) in [
        // Bound attached variable `$orig` does not inherit downstream root-slice detachment.
        (
            ".[0] as $orig | .[1:] | .[0] | [$orig | document_index, document_index]",
            "[0,0]\n[1,0]\n",
        ),
        (
            ".[0] as $orig | .[1:] | .[] | [$orig | document_index, document_index]",
            "[0,0]\n[1,0]\n",
        ),
        (
            ".[0] as $orig | .[1:] | .[($orig | document_index)] | [., document_index]",
            "[\"y\",0]\n[null,0]\n",
        ),
        // Bound detached variable `$s` stays detached without detaching ambient `.`.
        (
            ".[1:] as $s | [document_index, ($s | document_index), ($s[0] | document_index)]",
            "[0,0,0]\n[1,0,0]\n",
        ),
        (".[1:] as $s | $s | document_index", "0\n0\n"),
        (
            ".[1:] as $s | $s | .[] | [., document_index]",
            "[\"y\",0]\n[\"w\",0]\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, D2)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn root_slice_compound_and_nested_alias_reattachment_8495() -> Result<()> {
    for (doc, filter, expected) in [
        (
            NESTED_ALIAS_DOC,
            ".[1:] | .[0] | .m.k | document_index",
            "0\n1\n",
        ),
        (
            NESTED_ALIAS_DOC,
            ".[1:] | .[] | .m.k | document_index",
            "0\n1\n",
        ),
        (
            NESTED_ALIAS_DOC,
            ".[1:] | .[0] | (.m | .k) | document_index",
            "0\n1\n",
        ),
        (
            NESTED_ALIAS_DOC,
            ".[1:] | .[0].m.k | document_index",
            "0\n1\n",
        ),
        (
            ALIAS_DOC1,
            ".[1:] | .[0] | (.k | .) | document_index",
            "0\n1\n",
        ),
        (
            ALIAS_DOC1,
            ".[1:] | .[0] | (.k | [key, document_index])",
            "[\"k\",0]\n[\"k\",1]\n",
        ),
        (ALIAS_DOC1, ".[1:] | (.[0] | .k | document_index)", "0\n1\n"),
        (
            ALIAS_DOC1,
            ".[1:][(0+0)][(\"k\" + \"\")] | document_index",
            "0\n1\n",
        ),
        (
            ALIAS_DOC1,
            ".[1:] | .[0] | (\"k\" as $k | .[$k]) | document_index",
            "0\n1\n",
        ),
        (
            ALIAS_DOC1,
            ".[0:2] | .[1:] | .[0] | .k | document_index",
            "0\n1\n",
        ),
        (
            ALIAS_DOC1,
            ".[0:2] | .[1:] | .[] | .k | document_index",
            "0\n1\n",
        ),
        (
            ALIAS_OFFSET_DOC,
            ".[1:] | .[1] | (.k | [key, path, document_index])",
            "[\"k\",[0,\"k\"],0]\n[\"k\",[0,\"k\"],1]\n",
        ),
        (
            ALIAS_OFFSET_DOC,
            ".[1:] | .[1] | [key, path, document_index]",
            "[1,[1],0]\n[1,[1],0]\n",
        ),
        (
            ARRAY_ALIAS_DOC,
            ".[1:][(0+0)][(0+0)] | document_index",
            "0\n1\n",
        ),
        (
            ARRAY_ALIAS_DOC,
            ".[1:] | .[0] | (.[0] | .) | document_index",
            "0\n1\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }

    let mut fa1 = NamedTempFile::new()?;
    let mut fa2 = NamedTempFile::new()?;
    write!(fa1, "{ALIAS_DOC1}")?;
    write!(fa2, "{ALIAS_DOC2}")?;
    let p1 = fa1.path().to_str().expect("utf-8 temp path");
    let p2 = fa2.path().to_str().expect("utf-8 temp path");
    let paths = [fa1.path(), fa2.path()];
    let expected = format!("[0,\"{p1}\"]\n[0,\"{p1}\"]\n[1,\"{p2}\"]\n[1,\"{p2}\"]\n");
    let (stdout, stderr, code) = run_yq_files(
        ".[1:] | .[0] | (.k | [file_index, filename])",
        &paths,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (expected.as_str(), "", 0)
    );
    Ok(())
}

#[test]
fn root_slice_non_pipe_wrappers_and_write_rhs_8495() -> Result<()> {
    for (doc, filter, expected) in [
        // Alternative `//`, `as`, and binary operators preserve detachment from root slices.
        (D2, "(false // (.[1:] | .[])) | document_index", "0\n0\n"),
        (D2, "(false // .[1:]) | document_index", "0\n0\n"),
        (D2, "(false // .[1:][(0+0)]) | document_index", "0\n0\n"),
        (D2, "(1 as $i | .[$i:]) | document_index", "0\n0\n"),
        (D2, "(. as $r | $r[1:]) | document_index", "0\n0\n"),
        (D2, "(.[1:] + [\"q\"]) | document_index", "0\n0\n"),
        (D2, "(.[1:] == [\"y\"]) | document_index", "0\n0\n"),
        // Non-slice binary controls keep the document's number.
        (D2, "(.[0] + \"!\") | document_index", "0\n1\n"),
        (D2, "(.[0] == \"x\") | document_index", "0\n1\n"),
        // Root-level `=` and `|=` RHS/filter slices detach.
        (
            D2,
            ".[0] = (.[1:] | .[0] | document_index)",
            "[0,\"y\"]\n[0,\"w\"]\n",
        ),
        (D2, ". |= (.[1:] | .[0] | document_index)", "0\n0\n"),
        (
            D2,
            ".[0] = (.[1:] | document_index)",
            "[0,\"y\"]\n[0,\"w\"]\n",
        ),
        (
            D2,
            ".[0] = (.[1:] | .[] | document_index)",
            "[0,\"y\"]\n[0,\"w\"]\n",
        ),
        // Non-root `|=` and nested `=`/`|=` controls do not detach.
        (
            D2,
            ".[0] |= (.[1:] | document_index)",
            "[0,\"y\"]\n[1,\"w\"]\n",
        ),
        (
            NESTED_DOC1,
            ".a |= (.[1:] | .[0] | document_index)",
            "{\"a\":0}\n{\"a\":1}\n",
        ),
        (
            NESTED_DOC1,
            ".a[0] = (.a[1:] | .[0] | document_index)",
            "{\"a\":[0,2,3]}\n{\"a\":[1,\"y\"]}\n",
        ),
        (
            NESTED_DOC1,
            ".a | (.[0] = (.[1:] | .[0] | document_index))",
            "[0,2,3]\n[1,\"y\"]\n",
        ),
        (
            NESTED_DOC1,
            ".a | (. |= (.[1:] | .[0] | document_index))",
            "0\n1\n",
        ),
        (
            NESTED_DOC1,
            ".a[0:2] | .[1:] | .[0] | document_index",
            "0\n1\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn root_slice_owned_route_chained_slices_child_builtins_and_slurp_8495() -> Result<()> {
    const SEQ_SINGLE: &str = "- [10, 20, 30]\n- [40, 50, 60]\n";
    const SEQ_IN_ROOT: &str =
        "- [10, 20, 30]\n- [40, 50, 60]\n---\n- [70, 80, 90]\n- [100, 110, 120]\n";
    const NESTED_PAIR: &str = "a: [1, 2]\n---\na: [3, 4]\n";
    const D1: &str = "- x\n- y\n";

    // Pinned against Homebrew yq v4.53.3:
    for (doc, filter, expected) in [
        // Chained yq slices on the owned `eval_pipe` route must consume all fused stages once.
        (
            SEQ_SINGLE,
            ".[0] = (.[0:2] | .[1:] | .[0])",
            "[[40,50,60],[40,50,60]]\n",
        ),
        (
            SEQ_SINGLE,
            ".[0] = (.[0:2] | .[1:] | .[0] | length)",
            "[3,[40,50,60]]\n",
        ),
        (D1, ".[0] = (.[0:2] | .[1:] | .[0])", "[\"y\",\"y\"]\n"),
        (
            SEQ_IN_ROOT,
            ".[0] = (.[0:2] | .[1:] | .[0] | document_index)",
            "[0,[40,50,60]]\n[0,[100,110,120]]\n",
        ),
        // Child-evaluating builtins in `eval.rs` step below the document root so slicing a child
        // does not detach its origin; slicing the root before `map` still detaches.
        (
            SEQ_IN_ROOT,
            ". |= map(.[1:] | document_index)",
            "[0,0]\n[1,1]\n",
        ),
        (
            SEQ_IN_ROOT,
            ".[0] = map(.[1:] | document_index)",
            "[[0,0],[40,50,60]]\n[[1,1],[100,110,120]]\n",
        ),
        (
            NESTED_PAIR,
            ". |= map_values(.[1:] | document_index)",
            "{\"a\":0}\n{\"a\":1}\n",
        ),
        (
            SEQ_IN_ROOT,
            ". |= any_c((.[1:] | document_index) == 1)",
            "false\ntrue\n",
        ),
        (
            SEQ_IN_ROOT,
            ". |= all_c((.[1:] | document_index) == 1)",
            "false\ntrue\n",
        ),
        (
            SEQ_IN_ROOT,
            ".[0] = (.[1:] | map(.[1:] | document_index))",
            "[[0],[40,50,60]]\n[[0],[100,110,120]]\n",
        ),
        (
            SEQ_IN_ROOT,
            ".[0] = [.. | select(tag == \"!!seq\") | .[1:] | document_index]",
            "[[0,0,0],[40,50,60]]\n[[0,1,1],[100,110,120]]\n",
        ),
        (
            D2,
            ". |= select((.[1:] | document_index) == 0)",
            "[\"x\",\"y\"]\n[\"z\",\"w\"]\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }

    // Under `--slurp` (ambient `node_origin == None`), toggling detachment around a bound root
    // slice or binary op must restore `None` rather than exposing a synthetic `file: 0` origin.
    let mut f1 = NamedTempFile::new()?;
    write!(f1, "{D1}")?;
    let paths = [f1.path()];
    for (filter, expected) in [
        ("filename", "\"\"\n"),
        (".[1:] as $s | filename", "\"\"\n"),
        (
            ".[0] as $orig | .[1:] | [$orig | filename, filename]",
            "[\"\",\"\"]\n",
        ),
        ("(.[1:] + [\"q\"]) | filename", "\"\"\n"),
    ] {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &["--slurp", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "slurp {filter}"
        );
    }
    Ok(())
}
