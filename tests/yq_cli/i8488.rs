//! #8488: a yq slice's elements keep their original node metadata (`line`, `column`,
//! `line_comment`, `head_comment`, `foot_comment`, `anchor`, `alias`, `style`, `tag`, `kind`,
//! `type`) and slice-relative position (`key`, `path`, `parent`) outside a bare head-of-pipe
//! slice: across unions/commas, parenthesised slices, chained slices, `select` + alias child
//! navigation, `parent | .[0]` / `parent | .[$k]` (including YAML output), `map`/`map_values`/
//! `with_entries`/`to_entries`, slice variable bindings (`as $s`), and collected sequences of
//! slices (`[.a[1:], .a[2:]]`).
//!
//! Every expected output is captured live from pinned `yq` v4.53.3, except YAML-output alias rows
//! pinned to agreement with `.a[i]` / `.a[1:] | .[]` under rule 4(a) (#8500).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Sequence with an anchored mapping, comments, an alias, a tagged scalar, a flow sequence, and an
/// alias to the sequence itself (same fixture as `i8444_slice_member.rs`).
const SEQ: &str = "k: 1\nj: 3\na: &arr\n  - &one {p: 1} # line of one\n  # head of two\n  - two # line of two\n  - *one # line of alias\n  - !!str 3 # tagged\n  - [3, 4]\n  # foot of a\nc: *arr\n";

/// Document with anchor, head/line/foot comments, tagged scalar, double-quoted scalar, and alias
/// (same fixture as `i8515.rs`).
const DOC: &str = "k: 1\na:\n  - 0\n  # head of one\n  - &one {p: 1} # line of one\n  # foot of one\n\n  - !!str 7 # tagged\n  - \"dq\" # quoted\n  - *one\nc: x\n";

/// Minimal commented sequence from the #8496 / #8488 `parent | .[$k]` reports.
const DOC8496: &str = "a:\n  - v0 # c0\n  - v1 # c1\n  - [x, y]\n  - v3\n";

/// String fixture for verifying string slices keep detached scalar metadata (`0`/`""`).
const STR_DOC: &str = "s: \"abcdef\"\n";

fn json(filter: &str, input: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])
}

/// Parenthesised slices, chained slices, and unions/commas over slices keep element metadata and
/// slice-relative positions (#8488 shapes 1–4).
#[test]
fn paren_chained_and_comma_slices_keep_element_metadata_8488() -> Result<()> {
    for (doc, filter, expected) in [
        // Shape 1: comma after iterated slice (branch-major union order).
        (
            SEQ,
            ".a[1:] | .[] | ([key, line], 5)",
            "[0,6]\n[1,7]\n[2,8]\n[3,9]\n5\n5\n5\n5\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | (line, line_comment)",
            "6\n7\n8\n9\n\"line of two\"\n\"line of alias\"\n\"tagged\"\n\"\"\n",
        ),
        // Shape 2: parenthesised slice at head of pipe or index target.
        (
            DOC,
            "(.a[1:]) | .[0] | [anchor, line_comment, head_comment, line, column]",
            "[\"one\",\"line of one\",\"head of one\",5,5]\n",
        ),
        (
            DOC,
            "(.a[1:]) | .[0] | [anchor, line_comment, head_comment, foot_comment, line, column, style, tag, kind]",
            "[\"one\",\"line of one\",\"head of one\",\"foot of one\",5,5,\"flow\",\"!!map\",\"map\"]\n",
        ),
        (
            DOC,
            "((.a[1:])) | .[0] | [line, line_comment, anchor]",
            "[5,\"line of one\",\"one\"]\n",
        ),
        (
            DOC,
            "(.a[1:])[0] | [anchor, line_comment, line]",
            "[\"one\",\"line of one\",5]\n",
        ),
        (
            DOC,
            "(.a[1:])[.k] | [line, line_comment, tag, style]",
            "[8,\"tagged\",\"!!str\",\"tagged\"]\n",
        ),
        (
            DOC,
            "(.a[1:]) | .[] | [key, line, line_comment]",
            "[0,5,\"line of one\"]\n[1,8,\"tagged\"]\n[2,9,\"quoted\"]\n[3,10,\"\"]\n",
        ),
        // Shape 3: chained slice of a slice (with and without path-context getters).
        (
            DOC,
            ".a[1:][1:] | .[0] | [line, line_comment, anchor]",
            "[8,\"tagged\",\"\"]\n",
        ),
        (
            DOC,
            ".a[1:][1:][0] | [line, line_comment]",
            "[8,\"tagged\"]\n",
        ),
        (
            DOC,
            ".a[1:] | .[1:] | .[0] | [line, line_comment]",
            "[8,\"tagged\"]\n",
        ),
        (
            DOC,
            ".a[1:][1:] | .[] | [line, line_comment]",
            "[8,\"tagged\"]\n[9,\"quoted\"]\n[10,\"\"]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[-2:] | .[] | [key, line, line_comment]",
            "[0,8,\"tagged\"]\n[1,9,\"\"]\n",
        ),
        (
            SEQ,
            ".a[1:3] | .[] | [key, line, line_comment]",
            "[0,6,\"line of two\"]\n[1,7,\"line of alias\"]\n",
        ),
        // Shape 4: comma of slices.
        (
            SEQ,
            "(.a[1:], .a[2:]) | .[] | [key, line]",
            "[0,6]\n[1,7]\n[2,8]\n[3,9]\n[0,7]\n[1,8]\n[2,9]\n",
        ),
        (
            DOC,
            "(.a[1:], .a[2:]) | .[0] | [line, line_comment]",
            "[5,\"line of one\"]\n[8,\"tagged\"]\n",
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

/// `select` + alias child navigation and slice `parent` + literal/computed index keep element
/// metadata, anchor jumps, and slice positions (#8488 shapes 5–6).
#[test]
fn select_alias_and_parent_reindexing_keep_element_metadata_8488() -> Result<()> {
    for (doc, filter, expected) in [
        // Shape 5: `select` + child navigation through an alias element in a slice.
        (
            SEQ,
            ".a[1:] | .[] | select(key == 1) | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | select(key == 1) | .p | parent | [path, line, anchor]",
            "[[\"a\",0],4,\"one\"]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | select(key == 1) | .missing | [path, line]",
            "[[\"a\",0,\"missing\"],0]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | select(key == 1) | [tag, kind, alias, style, line, line_comment]",
            "[\"\",\"alias\",\"one\",\"\",7,\"line of alias\"]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | select(key == 2) | [tag, kind, style, line, line_comment]",
            "[\"!!str\",\"scalar\",\"tagged\",8,\"tagged\"]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | select(key == 1) | .p = 99 | [.p, line]",
            "[99,7]\n",
        ),
        // Shape 6: `parent` of a slice element re-indexed by literal or computed key.
        (
            SEQ,
            ".a[1:] | .[] | [key, line, (parent | .[0] | line)]",
            "[0,6,6]\n[1,7,6]\n[2,8,6]\n[3,9,6]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | [key, line, (parent | .[-1] | line)]",
            "[0,6,9]\n[1,7,9]\n[2,8,9]\n[3,9,9]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | [key, line, (parent | .[9] | line)]",
            "[0,6,0]\n[1,7,0]\n[2,8,0]\n[3,9,0]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[3] | .[] | [path, line, (parent | length)]",
            "[[\"a\",3,0],9,2]\n[[\"a\",3,1],9,2]\n",
        ),
        (SEQ, ".a[1:] | .[3] | .[0] | parent | line", "9\n"),
        (
            DOC8496,
            "[.a[1:] | .[] | key as $k | parent | .[$k] | line]",
            "[3,4,5]\n",
        ),
        (
            DOC8496,
            "[.a[1:] | .[] | key as $k | parent | .[$k] | line_comment]",
            "[\"c1\",\"\",\"\"]\n",
        ),
        (DOC8496, "[.a[1:] | 1 as $k | .[$k] | line]", "[4]\n"),
        (
            SEQ,
            ".a[1:] | .[] | key as $k | parent | .[$k] | [key, path]",
            "[0,[\"a\",0]]\n[1,[\"a\",1]]\n[2,[\"a\",2]]\n[3,[\"a\",3]]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | key as $k | parent | .[$k] | [key, tag, kind, alias, style, line, line_comment]",
            "[0,\"!!str\",\"scalar\",\"two\",\"\",6,\"line of two\"]\n[1,\"\",\"alias\",\"one\",\"\",7,\"line of alias\"]\n[2,\"!!str\",\"scalar\",\"3\",\"tagged\",8,\"tagged\"]\n[3,\"!!seq\",\"seq\",\"\",\"flow\",9,\"\"]\n",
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

/// Slices flowing through `map`, `map_values`, `with_entries`, `to_entries`, `$s` variable
/// bindings, and collected sequences `[.a[1:], .a[2:]]` keep element metadata (#8488 shape 7).
#[test]
fn map_entries_var_and_collected_slices_keep_element_metadata_8488() -> Result<()> {
    for (doc, filter, expected) in [
        // `map`, `map_values`, `with_entries` over slices (with and without path-context reads).
        (
            SEQ,
            ".a[1:] | map([key, line])",
            "[[0,6],[1,7],[2,8],[3,9]]\n",
        ),
        (
            SEQ,
            ".a[1:] | map([key, path, line])",
            "[[0,[\"a\",0],6],[1,[\"a\",1],7],[2,[\"a\",2],8],[3,[\"a\",3],9]]\n",
        ),
        (
            SEQ,
            ".a[1:] | map([key, tag, kind, type, alias, style, line, line_comment])",
            "[[0,\"!!str\",\"scalar\",\"!!str\",\"two\",\"\",6,\"line of two\"],[1,\"\",\"alias\",\"\",\"one\",\"\",7,\"line of alias\"],[2,\"!!str\",\"scalar\",\"!!str\",\"3\",\"tagged\",8,\"tagged\"],[3,\"!!seq\",\"seq\",\"!!seq\",\"\",\"flow\",9,\"\"]]\n",
        ),
        (
            SEQ,
            ".a[1:] | map(select(key == 1) | .p | [path, line])",
            "[[[\"a\",0,\"p\"],4]]\n",
        ),
        (SEQ, ".a[1:] | map(line)", "[6,7,8,9]\n"),
        (
            SEQ,
            ".a[1:] | map(line_comment)",
            "[\"line of two\",\"line of alias\",\"tagged\",\"\"]\n",
        ),
        (SEQ, ".a[1:] | map_values(line)", "[6,7,8,9]\n"),
        (
            SEQ,
            ".a[1:] | with_entries(.value = (.value | line))",
            "{\"0\":6,\"1\":7,\"2\":8,\"3\":9}\n",
        ),
        (SEQ, ".a[1:] | .[3] | map(line)", "[9,9]\n"),
        // `to_entries` over slices and live sequences.
        (
            SEQ,
            ".a[1:] | to_entries | .[] | (.value | line)",
            "6\n7\n8\n9\n",
        ),
        (
            SEQ,
            ".a[1:] | to_entries | .[] | [.key, (.value | tag), (.value | kind), (.value | alias), (.value | line)]",
            "[0,\"!!str\",\"scalar\",\"two\",6]\n[1,\"\",\"alias\",\"one\",7]\n[2,\"!!str\",\"scalar\",\"3\",8]\n[3,\"!!seq\",\"seq\",\"\",9]\n",
        ),
        (
            SEQ,
            ".a[1:] | to_entries | .[0].value | [key, path, line, line_comment]",
            "[\"value\",[\"a\",0,\"value\"],6,\"line of two\"]\n",
        ),
        (
            SEQ,
            ".a[1:] | to_entries | .[1].value | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | to_entries | .[] | (.value | [key, path, line, line_comment])",
            "[\"value\",[\"a\",0,\"value\"],6,\"line of two\"]\n[\"value\",[\"a\",1,\"value\"],7,\"line of alias\"]\n[\"value\",[\"a\",2,\"value\"],8,\"tagged\"]\n[\"value\",[\"a\",3,\"value\"],9,\"\"]\n",
        ),
        (
            SEQ,
            ".a | to_entries | .[] | (.value | [line, line_comment])",
            "[4,\"line of one\"]\n[6,\"line of two\"]\n[7,\"line of alias\"]\n[8,\"tagged\"]\n[9,\"\"]\n",
        ),
        // Bound slice variables (`as $s`) and bound slice elements (`as $x`).
        (
            SEQ,
            ".a[1:] as $s | $s | .[] | [key, path, line, line_comment, alias]",
            "[0,[\"a\",0],6,\"line of two\",\"two\"]\n[1,[\"a\",1],7,\"line of alias\",\"one\"]\n[2,[\"a\",2],8,\"tagged\",\"3\"]\n[3,[\"a\",3],9,\"\",\"\"]\n",
        ),
        (
            SEQ,
            ".a[1:] as $s | $s | .[1] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] as $s | $s | [line, line_comment]",
            "[0,\"\"]\n",
        ),
        (
            SEQ,
            ".a[1:] as $s | $s[0] | [line, line_comment, head_comment]",
            "[6,\"line of two\",\"head of two\"]\n",
        ),
        (
            SEQ,
            ".a[1:] as $s | $s[1:] | .[0] | [key, path, line, line_comment]",
            "[0,[\"a\",0],7,\"line of alias\"]\n",
        ),
        (
            SEQ,
            ".k as $i | .a[$i:] as $s | $s | .[] | [key, line, line_comment]",
            "[0,6,\"line of two\"]\n[1,7,\"line of alias\"]\n[2,8,\"tagged\"]\n[3,9,\"\"]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | . as $x | $x | [key, line, line_comment]",
            "[0,6,\"line of two\"]\n[1,7,\"line of alias\"]\n[2,8,\"tagged\"]\n[3,9,\"\"]\n",
        ),
        // Shadowed slice bindings interacting with `Expr::YqAsWithOuter` (#8963 + #8488).
        (
            SEQ,
            "1 as $s | .a[1:] as $s | $s | .[] | [key, line, line_comment]",
            "[0,6,\"line of two\"]\n[1,7,\"line of alias\"]\n[2,8,\"tagged\"]\n[3,9,\"\"]\n",
        ),
        (
            SEQ,
            ".a[1:] as $s | .missing as $s | $s | .[] | [key, line, line_comment]",
            "[0,6,\"line of two\"]\n[1,7,\"line of alias\"]\n[2,8,\"tagged\"]\n[3,9,\"\"]\n",
        ),
        // Collected sequences of slices `[.a[1:], .a[2:]]`.
        (
            SEQ,
            "[.a[1:], .a[2:]] | .[] | .[] | [key, path, line, line_comment, alias]",
            "[0,[0,0],6,\"line of two\",\"two\"]\n[1,[0,1],7,\"line of alias\",\"one\"]\n[2,[0,2],8,\"tagged\",\"3\"]\n[3,[0,3],9,\"\",\"\"]\n[0,[1,0],7,\"line of alias\",\"one\"]\n[1,[1,1],8,\"tagged\",\"3\"]\n[2,[1,2],9,\"\",\"\"]\n",
        ),
        (
            SEQ,
            "[.a[1:], .a[2:]] | .[] | .[] | [line, line_comment]",
            "[6,\"line of two\"]\n[7,\"line of alias\"]\n[8,\"tagged\"]\n[9,\"\"]\n[7,\"line of alias\"]\n[8,\"tagged\"]\n[9,\"\"]\n",
        ),
        (
            SEQ,
            "[.a[1:], .a[2:]] | .[0] | map(line)",
            "[6,7,8,9]\n",
        ),
        (
            SEQ,
            "[.a[1:], .a[2:]] | .[0] | .[1] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            "[.a[1:], .a[2:]] | .[0] | .[1] | parent | .[0] | [key, path, line, line_comment]",
            "[0,[0,0],6,\"line of two\"]\n",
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

/// Edge cases: slicing an unexploded alias (`.c[1:]`), out-of-bounds slices (`.a[10:]`),
/// string slices (`(.s[1:4])`), synthetic index `key` clearing `meta_cursor`, multi-doc
/// `document_index` through `$s[$k]`, and single evaluation of side-effectful slice binds.
#[test]
fn slice_edge_cases_alias_oob_and_string_8488() -> Result<()> {
    const MAP_DOC: &str = "a:\n  b: 1\n  c: 2\n";
    const MULTI_ROOT: &str = "- x\n- y\n---\n- z\n- w\n";
    const MULTI_FIELD: &str = "a: [x, y]\n---\na: [z, w]\n";
    for (doc, filter, expected) in [
        (SEQ, ".c[1:] | map([key, line])", "[]\n"),
        (SEQ, ".c[1:] | to_entries | .[] | (.value | line)", ""),
        (SEQ, ".a[10:] | map([key, line])", "[]\n"),
        (DOC, "(.a[10:]) | .[0] | [line, line_comment]", "[0,\"\"]\n"),
        (
            STR_DOC,
            "(.s[1:4]) | [., line, line_comment]",
            "[\"bcd\",0,\"\"]\n",
        ),
        // Synthetic slice-index `key` must not leak the element's `meta_cursor` into later reads.
        (SEQ, ".a[1:] | .[] | key | (. + 1) | line", "0\n0\n0\n0\n"),
        (SEQ, ".a[1:] | map(key | (. + 1) | line)", "[0,0,0,0]\n"),
        (SEQ, ".a[1:] | map(key | . = 99 | line)", "[0,0,0,0]\n"),
        // Real mapping key nodes keep their key line (including when value is on the next line).
        (MAP_DOC, ".a | map(key | (. + \"x\") | line)", "[2,3]\n"),
        (
            "a:\n  b:\n    x: 1\n  c:\n    x: 2\n",
            ".a | map(key | (. + \"x\") | line)",
            "[2,4]\n",
        ),
        (DOC8496, ".a[1:] as $s | 1 as $k | $s[$k] | line", "4\n"),
        // Root vs non-root slice `document_index` detachment through `$s[$k]`.
        (
            MULTI_ROOT,
            ".[1:] as $s | 0 as $k | [document_index, ($s | document_index), ($s[$k] | document_index)]",
            "[0,0,0]\n[1,0,0]\n",
        ),
        (
            MULTI_FIELD,
            ".a[1:] as $s | 0 as $k | [document_index, ($s | document_index), ($s[$k] | document_index)]",
            "[0,0,0]\n[1,1,1]\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    // Side-effectful slice bind sources must evaluate once even when the slice yields no live
    // members (string slice, unexploded alias slice, or error after `debug`); `debug` is a
    // `--jq-extensions` builtin in yq mode.
    for (doc, filter, expected) in [
        (STR_DOC, ".s[(1 | debug):] as $s | $s", "\"bcdef\"\n"),
        (SEQ, ".c[(1 | debug):] as $s | $s", "[]\n"),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0", "--jq-extensions"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
        assert_eq!(
            stderr.matches("DEBUG").count(),
            1,
            "{filter}: stderr={stderr:?}"
        );
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.a[(1 | debug):] | .[error(\"boom\")]) as $s | $s",
        SEQ,
        &["-o=json", "-I=0", "--jq-extensions"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    assert_eq!(
        stderr.matches("DEBUG").count(),
        1,
        "error slice bind ran debug more than once: stderr={stderr:?}"
    );
    Ok(())
}

/// YAML output of parenthesised slices, chained slices, bound slices, and `parent | .[$k]`
/// preserves node presentation (anchor, style, comments, and rule 4(a) sound alias rendering)
/// identically to the direct node / slice-iteration reads (#8488).
#[test]
fn slice_element_yaml_output_preserves_node_presentation_8488() -> Result<()> {
    let (direct_one, _, _) = run_yq_stdin_with_stderr(".a[1]", DOC, &[])?;
    assert!(
        direct_one.contains("&one {p: 1} # line of one\n"),
        "{direct_one}"
    );
    for filter in [
        "(.a[1:]) | .[0]",
        ".a[0:][1:] | .[0]",
        ".a[0:][1:] | .[0] | select(.p == 1)",
        ".a[0:] | .[1:] | .[0] | select(.p == 1)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (direct_one.as_str(), "", 0),
            "{filter}"
        );
    }
    // Single or chained slice followed by `reverse` keeps flow-sequence presentation matching
    // `.a[4] | reverse`.
    let (direct_rev, _, _) = run_yq_stdin_with_stderr(".a[4] | reverse", SEQ, &[])?;
    for filter in [
        ".a[1:] | .[-1] | reverse",
        ".a[1:] | .[1:] | .[-1] | reverse",
    ] {
        let (sliced_rev, stderr, code) = run_yq_stdin_with_stderr(filter, SEQ, &[])?;
        assert_eq!(
            (sliced_rev.as_str(), stderr.as_str(), code),
            (direct_rev.as_str(), "", 0),
            "{filter}"
        );
    }
    // Under a variable binding (`as $s`), `$s[0]` takes the DOM route (keeping head/foot comments
    // too), matching the same DOM-route read without a slice (`1 as $i | .a[$i]`).
    let (dom_one, _, _) = run_yq_stdin_with_stderr("1 as $i | .a[$i]", DOC, &[])?;
    assert!(dom_one.contains("&one {p: 1} # line of one\n"), "{dom_one}");
    let (var_one, stderr, code) = run_yq_stdin_with_stderr(".a[1:] as $s | $s[0]", DOC, &[])?;
    assert_eq!(
        (var_one.as_str(), stderr.as_str(), code),
        (dom_one.as_str(), "", 0),
        ".a[1:] as $s | $s[0]"
    );
    for filter in [".a[1:][1:] | .[0]", ".a[1:] | .[1:] | .[0]"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("7\n", "", 0),
            "{filter}"
        );
    }
    // `parent | .[$k]` over `.a[1:] | .[]` prints each element identically to a DOM-route slice
    // iteration (`0 as $_ | .a[1:] | .[]`), preserving flow style and comments and expanding lone
    // `*one` under rule 4(a).
    let (dom_iter, _, _) = run_yq_stdin_with_stderr("0 as $_ | .a[1:] | .[]", SEQ, &[])?;
    assert!(dom_iter.contains("[3, 4]"), "{dom_iter}");
    let (reindexed, stderr, code) =
        run_yq_stdin_with_stderr(".a[1:] | .[] | key as $k | parent | .[$k]", SEQ, &[])?;
    assert_eq!(
        (reindexed.as_str(), stderr.as_str(), code),
        (dom_iter.as_str(), "", 0),
        ".a[1:] | .[] | key as $k | parent | .[$k]"
    );
    Ok(())
}
