//! #8523: under `--eval-all` (`ea`), an element indexed out of a slice of a sequence now reads
//! its source node (so `line` and `column` resolve to the element's source position, matching
//! `ea '.a[1] | ...'`), while the source resolver distinguishes an alias target in the original
//! YAML so a slice of an alias stays empty and reads no node.
//!
//! Every expected value was captured live from Homebrew `yq` v4.53.3, except the general
//! `--eval-all` reindexed-copy gap for comments and anchors (noted inline).

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_stdin_with_stderr;

/// `DOC` of `tests/yq_cli/i8515.rs`: `a[1]` is `&one {p: 1} # line of one` on line 5 col 5,
/// `a[2]` is `!!str 7` on line 8 col 5, `a[3]` is `"dq"` on line 9 col 5, `a[4]` is `*one` on
/// line 10 col 5.
const DOC: &str = "k: 1\na:\n  - 0\n  # head of one\n  - &one {p: 1} # line of one\n  # foot of one\n\n  - !!str 7 # tagged\n  - \"dq\" # quoted\n  - *one\nc: x\n";

/// A sequence and an alias to it (`a` anchored on lines 4..=7, `b: *s` on line 8).
const ALIAS_DOC: &str =
    "k: 1\nn: 2\na: &s\n  - x # c0\n  - 'x' # c1\n  - \"x\" # c2\n  - x # c3\nb: *s\nc: z\n";

fn ea_json(filter: &str, input: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, input, &["ea", "-o=json", "-I=0"])
}

/// Both headline rows from #8523: `ea '.a[1:] | .[0] | [line, line_comment, anchor]'` now agrees
/// with `ea '.a[1] | [line, line_comment, anchor]'` on `line` (`5`, matching yq v4.53.3; comments
/// and anchors remain `""` under the general `--eval-all` reindexed-copy gap), and every slice
/// spelling resolves `[line, column]` to yq v4.53.3's exact coordinates.
#[test]
fn eval_all_slice_index_reads_source_position_8523() -> Result<()> {
    // Issue #8523's two comparison rows (yq v4.53.3: `[5,"line of one","one"]` for both;
    // `--eval-all` drops comments/anchors for `.a[1]` too, and now preserves `line` for both).
    let plain = ea_json(".a[1] | [line, line_comment, anchor]", DOC)?;
    let sliced = ea_json(".a[1:] | .[0] | [line, line_comment, anchor]", DOC)?;
    assert_eq!(plain, ("[5,\"\",\"\"]\n".to_string(), String::new(), 0));
    assert_eq!(sliced, plain);

    for (filter, expected) in [
        (".a[1:] | .[0] | [line, column]", "[5,5]"),
        (".a[1:][0] | [line, column]", "[5,5]"),
        (".a | .[1:] | .[0] | [line, column]", "[5,5]"),
        (".k as $i | .a[$i:] | .[0] | [line, column]", "[5,5]"),
        (".a[1:] | .[0].p | [line, column]", "[5,14]"),
        (".a[1:] | .[0] | .p | [line, column]", "[5,14]"),
        (".a[1:] | .[-1] | [line, column]", "[10,5]"),
        (".a[1:] | .[-1].p | [line, column]", "[5,14]"),
        (".a[-4:] | .[0] | [line, column]", "[5,5]"),
        (".a[-3:][1] | [line, column]", "[9,5]"),
        (".a[-2:] | .[-2] | [line, column]", "[9,5]"),
        (".a[1:3] | .[1] | [line, column]", "[8,5]"),
        (".a[1:3] | .[2] | [line, column]", "[0,0]"),
        (".a[1:3] | .[-1] | [line, column]", "[8,5]"),
        (".a[1:][.k] | [line, column]", "[8,5]"),
        (".k as $i | .a[1:] | .[$i] | [line, column]", "[8,5]"),
        (".k as $i | .a[1:] | .[($i + 1)] | [line, column]", "[9,5]"),
        (".a[1:] | .[0] | [., line, file_index]", r#"[{"p":1},5,0]"#),
        (".a[1:] | .[0] | [., line, path]", r#"[{"p":1},5,["a",0]]"#),
        (".a[1:] | .[0] | [., line, key]", r#"[{"p":1},5,0]"#),
    ] {
        let (stdout, stderr, code) = ea_json(filter, DOC)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{expected}\n").as_str(), "", 0),
            "{filter}"
        );
    }

    // Negative index before the slice start still raises yq's out-of-range error.
    let (stdout, stderr, code) = ea_json(".a[1:] | .[-9] | line", DOC)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: index [-9] out of range, array size is 4\n", 1)
    );

    // A document containing `*` inside a string (so the cheap byte pre-scan sees `*`) but no real
    // YAML aliases still resolves its sequence slice element's position.
    let star_string = "note: \"a * b\"\na:\n  - 0\n  - 1\n  - 2\n";
    for filter in [
        ".a[1:] | .[0] | [., line, column]",
        ".a[1:][0] | [., line, column]",
    ] {
        let (stdout, stderr, code) = ea_json(filter, star_string)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("[1,4,5]\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Under `--eval-all`, a slice of an alias node stays empty (`[]`) and an element indexed out of
/// it is `null` with no source node, while the anchored sequence itself still resolves its source
/// position.
#[test]
fn eval_all_slice_of_alias_reads_empty_and_no_node_8523() -> Result<()> {
    for (filter, expected) in [
        (".b[1:] | .[0] | [., line, column]", "[null,0,0]"),
        (".b[1:][0] | [., line, column]", "[null,0,0]"),
        (".b | .[1:] | .[0] | [., line, column]", "[null,0,0]"),
        (
            ".k as $i | .b[$i:] | .[0] | [., line, column]",
            "[null,0,0]",
        ),
        (
            ".b[1:][(1 + 1)] | [., line, column, document_index]",
            "[null,0,0,0]",
        ),
        (".b[1:] | .[0] | [., line, file_index]", "[null,0,0]"),
        (".b[1:] | .[0] | [., line, path]", r#"[null,0,["b",0]]"#),
        (".b[1:] | .[0] | [., line, key]", "[null,0,0]"),
        // Non-alias sequence and direct alias index both resolve the anchor element's position.
        (".a[1:] | .[0] | [., line, column]", r#"["x",5,5]"#),
        (".b[1] | [., line, column]", r#"["x",5,5]"#),
    ] {
        let (stdout, stderr, code) = ea_json(filter, ALIAS_DOC)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{expected}\n").as_str(), "", 0),
            "{filter}"
        );
    }

    // Iterating a slice of an alias emits nothing (not the anchor's elements).
    let (stdout, stderr, code) = ea_json(".b[1:] | .[] | line", ALIAS_DOC)?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));

    // Negative indices into a slice of an alias raise against array size 0.
    for (filter, error) in [
        (
            ".b[1:] | .[-1] | line",
            "Error: index [-1] out of range, array size is 0\n",
        ),
        (
            ".b[1:] | .[-9] | line",
            "Error: index [-9] out of range, array size is 0\n",
        ),
    ] {
        let (stdout, stderr, code) = ea_json(filter, ALIAS_DOC)?;
        assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", error, 1));
    }

    // Without `--eval-all`, path-context reads over a slice of an alias also see `null` (not the
    // expanded anchor element).
    for (filter, expected) in [
        (".b[1:] | .[0] | [., line, file_index]", "[null,0,0]"),
        (".b[1:] | .[0] | [., line, path]", r#"[null,0,["b",0]]"#),
        (".b[1:] | .[0] | [., line, key]", "[null,0,0]"),
        (
            ".k as $i | .b[$i:] | .[0] | [., line, file_index]",
            "[null,0,0]",
        ),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, ALIAS_DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{expected}\n").as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Nested sequence slices, sequence-element aliases (inline and bare-dash), alias-in-alias, and
/// merge-key sequences under `--eval-all`.
#[test]
fn eval_all_nested_and_indirect_alias_slices_8523() -> Result<()> {
    let nested = "x: &x\n  - 100\n  - 200\n  - 300\na:\n  - sub: [0]\n  - sub:\n      - 10\n      - 20\n      - 30\n    aliased: *x\n";
    for (filter, expected) in [
        (
            ".a[1:] | .[0].sub[1:] | .[0] | [., line, column]",
            "[20,9,9]",
        ),
        (
            ".a[1:] | .[0] | .sub[1:] | .[0] | [., line, column]",
            "[20,9,9]",
        ),
        (
            ".a[1:] | .[0].aliased[1:] | .[0] | [., line, column]",
            "[null,0,0]",
        ),
        (
            ".a[1:] | .[0] | .aliased[1:] | .[0] | [., line, column]",
            "[null,0,0]",
        ),
        (
            ".a[1:] | .[0] | .aliased[1] | [., line, column]",
            "[200,3,5]",
        ),
    ] {
        let (stdout, stderr, code) = ea_json(filter, nested)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{expected}\n").as_str(), "", 0),
            "{filter}"
        );
    }

    // Inline and bare-dash sequence items holding an alias to a sequence.
    let inline_elem_alias = "a: &s\n  - 10\n  - 20\n  - 30\nb:\n  - *s\n";
    let bare_elem_alias = "a: &s\n  - 10\n  - 20\n  - 30\nb:\n  -\n    *s\n";
    for doc in [inline_elem_alias, bare_elem_alias] {
        for (filter, expected) in [
            (".b[0][1:] | .[0] | [., line, column]", "[null,0,0]"),
            (".b[0][1:][0] | [., line, column]", "[null,0,0]"),
            (".b[0] | .[1:] | .[0] | [., line, column]", "[null,0,0]"),
            (".b[0][1] | [., line, column]", "[20,3,5]"),
        ] {
            let (stdout, stderr, code) = ea_json(filter, doc)?;
            assert_eq!(
                (stdout.as_str(), stderr.as_str(), code),
                (format!("{expected}\n").as_str(), "", 0),
                "{filter}"
            );
        }
    }

    // Merge key: non-alias sequences inherited through `<<: *base` resolve their source positions,
    // while an inherited alias stays empty under slice.
    let merge_doc = "base: &base\n  a:\n    - 10\n    - 20\n    - 30\n  b: &s\n    - 1\n    - 2\n    - 3\n  c: *s\nchild:\n  <<: *base\n";
    for (filter, expected) in [
        (".child.a[1:] | .[0] | [., line, column]", "[20,4,7]"),
        (".child.b[1:] | .[0] | [., line, column]", "[2,8,7]"),
        (".child.c[1:] | .[0] | [., line, column]", "[null,0,0]"),
        (".child.c[1] | [., line, column]", "[2,8,7]"),
    ] {
        let (stdout, stderr, code) = ea_json(filter, merge_doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{expected}\n").as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Multi-document streams, multi-file `--eval-all` (including header comment and mixed alias/
/// non-alias files), and JSON input.
#[test]
fn eval_all_multi_doc_and_multi_file_slice_positions_8523() -> Result<()> {
    let multi_doc = format!("{DOC}---\n{ALIAS_DOC}");
    for (filter, expected) in [
        (
            ".a[1:] | .[0] | [line, column, document_index]",
            "[5,5,0]\n[17,5,1]\n",
        ),
        (
            ".b[1:] | .[0] | [., line, column, document_index]",
            "[null,0,0,0]\n[null,0,0,1]\n",
        ),
        (
            "select(di == 0) | .a[1:] | .[0] | [line, column, document_index]",
            "[5,5,0]\n",
        ),
        (
            "select(di == 1) | .a[1:] | .[0] | [line, column, document_index]",
            "[17,5,1]\n",
        ),
        (
            "select(di == 1) | .b[1:] | .[0] | [., line, column, document_index]",
            "[null,0,0,1]\n",
        ),
    ] {
        let (stdout, stderr, code) = ea_json(filter, &multi_doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }

    // Two YAML files: file 0 has a header comment and no aliases; file 1 has an anchored sequence
    // and an alias to it.
    let mut f1 = NamedTempFile::new()?;
    write!(f1, "# header\n\na:\n  - 10\n  - 20\n  - 30\n")?;
    let mut f2 = NamedTempFile::new()?;
    write!(f2, "a: &s\n  - 100\n  - 200\n  - 300\nb: *s\n")?;
    let p1 = f1.path().to_str().expect("utf-8 temp path");
    let p2 = f2.path().to_str().expect("utf-8 temp path");
    for (filter, expected) in [
        (
            ".a[1:] | .[0] | [., line, column, file_index]",
            "[20,3,5,0]\n[200,3,5,1]\n",
        ),
        (
            ".b[1:] | .[0] | [., line, column, file_index]",
            "[null,0,0,0]\n[null,0,0,1]\n",
        ),
        (
            "select(fi == 0) | .a[1:] | .[0] | [., line, column]",
            "[20,3,5]\n",
        ),
        (
            "select(fi == 1) | .a[1:] | .[0] | [., line, column]",
            "[200,3,5]\n",
        ),
        (
            "select(fi == 1) | .b[1:] | .[0] | [., line, column]",
            "[null,0,0]\n",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "ea", "-o=json", "-I=0", filter, p1, p2])
            .stdin(Stdio::null())
            .output()?;
        assert_eq!(
            (
                String::from_utf8_lossy(&output.stdout).as_ref(),
                String::from_utf8_lossy(&output.stderr).as_ref(),
                output.status.code().unwrap_or(-1),
            ),
            (expected, "", 0),
            "{filter}"
        );
    }

    // JSON input keeps `[0, 0]` for `line` and `column` under `ea`.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".a[1:] | .[0] | [., line, column]",
        "{\"a\":[0,1,2]}\n",
        &["ea", "-p=json", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("[1,0,0]\n", "", 0)
    );
    Ok(())
}

/// Alias detection under `--eval-all` does not depend on whether `line`/`column` appears in the
/// filter (#8523 review): every slice, `length`, and `keys` query over an alias produces the same
/// value/error with or without an unreachable `(select(false) | line)` branch, and computed-bound
/// path-context slices (`.b[(1+0):] | .[0] | [., line, file_index]`) also see the alias as empty.
#[test]
fn eval_all_alias_handling_is_independent_of_position_builtins_8523() -> Result<()> {
    let seq_alias = "a: &s\n  - 10\n  - 20\n  - 30\nb: *s\n";
    for (filter, expected) in [
        (".b[1:] | .[0] | [., file_index]", "[null,0]\n"),
        (".b[1:] | .[0] | [., path]", "[null,[\"b\",0]]\n"),
        (".b[1:] | .[0] | [., key]", "[null,0]\n"),
        ("[.b[1:] | .[0]]", "[null]\n"),
        ("1 as $i | .b[$i:] | .[0]", "null\n"),
        (".b | length", "0\n"),
        (".b[(1+0):] | .[0] | [., file_index]", "[null,0]\n"),
        (".b[(1+0):] | .[0] | [., line, file_index]", "[null,0,0]\n"),
        (".a[(1+0):] | .[0] | [., line, file_index]", "[20,3,0]\n"),
    ] {
        let bare = ea_json(filter, seq_alias)?;
        assert_eq!(
            (bare.0.as_str(), bare.1.as_str(), bare.2),
            (expected, "", 0),
            "{filter}"
        );
        let with_dead_line = ea_json(&format!("((select(false) | line), ({filter}))"), seq_alias)?;
        assert_eq!(with_dead_line, bare, "dead line changed {filter}");
    }

    // `.b | keys` raises on the unexploded alias both without and with a dead `line` branch
    // (same error as plain `succinctly yq '.b | keys'`).
    let keys_plain = run_yq_stdin_with_stderr(".b | keys", seq_alias, &["-o=json", "-I=0"])?;
    let keys_ea = ea_json(".b | keys", seq_alias)?;
    let keys_ea_dead = ea_json("((select(false) | line), (.b | keys))", seq_alias)?;
    assert_eq!(keys_ea.2, 1);
    assert_eq!(keys_ea, keys_plain);
    assert_eq!(keys_ea_dead, keys_ea);

    // String alias sliced with `path` stays empty (`[]`) with or without `line`.
    let str_alias = "s: &s \"abcdef\"\nas: *s\n";
    for (filter, expected) in [
        (".as[1:3] | [., path]", "[[],[\"as\"]]\n"),
        (".as[1:3] | [., line, path]", "[[],0,[\"as\"]]\n"),
        (".s[1:3] | [., path]", "[\"bc\",[\"s\"]]\n"),
    ] {
        let bare = ea_json(filter, str_alias)?;
        assert_eq!(
            (bare.0.as_str(), bare.1.as_str(), bare.2),
            (expected, "", 0),
            "{filter}"
        );
        let with_dead_line = ea_json(&format!("((select(false) | line), ({filter}))"), str_alias)?;
        assert_eq!(with_dead_line, bare, "dead line changed {filter}");
    }

    // Chained slices under `--eval-all` (#8495 + #8523): sequence slices resolve the element's
    // source position, alias slices stay empty, and root-sequence slices detach `document_index`
    // while keeping `line`.
    for (filter, expected) in [
        (".a[1:][1:] | .[0] | [., line, column]", "[30,4,5]\n"),
        (".a[1:] | .[1:] | .[0] | [., line, column]", "[30,4,5]\n"),
        (".b[1:][1:] | .[0] | [., line]", "[null,0]\n"),
        (".b[1:] | .[1:] | .[0] | [., line]", "[null,0]\n"),
    ] {
        let (stdout, stderr, code) = ea_json(filter, seq_alias)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    let root_multi = "- 10\n- 20\n- 30\n---\n- 100\n- 200\n- 300\n";
    for filter in [
        ".[1:][1:] | .[0] | [., line, document_index]",
        ".[1:] | .[1:] | .[0] | [., line, document_index]",
    ] {
        let (stdout, stderr, code) = ea_json(filter, root_multi)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("[30,3,0]\n[300,7,0]\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}
