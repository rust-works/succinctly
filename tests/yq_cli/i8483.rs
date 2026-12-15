//! #8483: an alias element of a slice or collected sequence answers `alias` (and every other node
//! metadata/position getter) as yq v4.53.3 does, keeps `*name # line_comment` whenever its anchor
//! precedes it in the emitted YAML output, and when the anchor is outside the result expands
//! soundly under rule 4(a) (`docs/compliance/yq/limitations.md`) while keeping the alias's own
//! line comment across both the M2 streaming and DOM routes.
//!
//! Every JSON metadata row and in-scope YAML row was captured live from `yq` v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// `SEQ` fixture from `tests/yq_cli/i8444_slice_member.rs` and issue #8483.
const SEQ: &str = "k: 1\nj: 3\na: &arr\n  - &one {p: 1} # line of one\n  # head of two\n  - two # line of two\n  - *one # line of alias\n  - !!str 3 # tagged\n  - [3, 4]\n  # foot of a\nc: *arr\n";

/// Scalar alias element inside a sequence.
const SCALAR_ALIAS: &str =
    "a:\n  - &s \"hello\" # line of s\n  - two # line of two\n  - *s # line of scalar alias\n";

/// Block-mapping alias element inside a sequence.
const BLOCK_MAP_ALIAS: &str =
    "a:\n  - &m\n    p: 1\n    q: 2\n  - two # line of two\n  - *m # line of map alias\n";

/// Flow-sequence alias element inside a sequence.
const SEQ_ALIAS: &str =
    "a:\n  - &q [10, 20] # line of q\n  - two # line of two\n  - *q # line of seq alias\n";

fn assert_yaml_and_roundtrip(
    doc: &str,
    filter: &str,
    want_yaml: &str,
    want_json: &str,
) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (want_yaml, "", 0),
        "{filter}"
    );
    let (json, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
    assert_eq!(
        (json.as_str(), stderr.as_str(), code),
        (want_json, "", 0),
        "{filter} -o=json"
    );
    let (read_back, stderr, code) = run_yq_stdin_with_stderr(".", &stdout, &["-o=json", "-I=0"])?;
    assert_eq!(
        (read_back.as_str(), stderr.as_str(), code),
        (want_json, "", 0),
        "{filter} read back"
    );
    Ok(())
}

#[test]
fn alias_read_through_slice_and_collected_sequence_matches_yq_8483() -> Result<()> {
    for (doc, filter, want) in [
        (SEQ, ".a[1:] | .[1] | alias", "\"one\"\n"),
        (SEQ, ".k as $i | .a[$i:][1] | alias", "\"one\"\n"),
        (SEQ, "[.a[1:][]] | .[1] | alias", "\"one\"\n"),
        (SEQ, "[.a[]] | .[2] | alias", "\"one\"\n"),
        (SEQ, "[.a[1], .a[2]] | .[1] | alias", "\"one\"\n"),
        (SEQ, "[.a[1], 99, .a[2]] | .[2] | alias", "\"one\"\n"),
        (SEQ, "[.a[1], 99, .a[2]] | .[1] | alias", "\"99\"\n"),
        (SEQ, ".a[0:] | .[2] | alias", "\"one\"\n"),
        (SEQ, ".a[1:][1] | alias", "\"one\"\n"),
        (SEQ, ".c[1:] | .[1] | alias", "\"null\"\n"),
        (SEQ, ".a[1:] | .[-3] | alias", "\"one\"\n"),
        (SEQ, "[.a[]] | .[-3] | alias", "\"one\"\n"),
        (SEQ, "[.a[1:][]] | .[-3] | alias", "\"one\"\n"),
        (SEQ, "[.a[1], .a[2]] | .[-1] | alias", "\"one\"\n"),
        (SEQ, ".k as $i | [.a[]] | .[$i + 1] | alias", "\"one\"\n"),
        (
            SEQ,
            ".k as $i | [.a[]] | .[$i:] | .[1] | alias",
            "\"one\"\n",
        ),
        (
            SEQ,
            ".k as $i | [.a[]] | .[($i + 0):] | .[1] | alias",
            "\"one\"\n",
        ),
        (SEQ, ".k as $i | [.a[$i:][]] | .[1] | alias", "\"one\"\n"),
        (
            SEQ,
            ".k as $i | [.a[1], .a[2]] | .[$i] | alias",
            "\"one\"\n",
        ),
        (
            SEQ,
            ".k as $i | [.a[1], 99, .a[2]] | .[$i + 1] | alias",
            "\"one\"\n",
        ),
        // Non-alias elements: scalars answer their node text, containers answer `""`.
        (SEQ, ".a[1:] | .[0] | alias", "\"two\"\n"),
        (SEQ, ".a[1:] | .[2] | alias", "\"3\"\n"),
        (SEQ, ".a[1:] | .[3] | alias", "\"\"\n"),
        (SEQ, "[.a[]] | .[0] | alias", "\"\"\n"),
        (SEQ, "[.a[]] | .[4] | alias", "\"\"\n"),
        // Scalar, block-mapping, and sequence alias elements.
        (
            SCALAR_ALIAS,
            ".a[1:] | .[1] | [alias, line, line_comment, kind]",
            "[\"s\",4,\"line of scalar alias\",\"alias\"]\n",
        ),
        (
            SCALAR_ALIAS,
            "[.a[]] | .[2] | [alias, line, line_comment, kind]",
            "[\"s\",4,\"line of scalar alias\",\"alias\"]\n",
        ),
        (
            SCALAR_ALIAS,
            "[.a[1], .a[2]] | .[1] | [alias, line, line_comment, kind]",
            "[\"s\",4,\"line of scalar alias\",\"alias\"]\n",
        ),
        (
            BLOCK_MAP_ALIAS,
            ".a[1:] | .[1] | [alias, line, line_comment, kind]",
            "[\"m\",6,\"line of map alias\",\"alias\"]\n",
        ),
        (
            BLOCK_MAP_ALIAS,
            "[.a[]] | .[2] | [alias, line, line_comment, kind]",
            "[\"m\",6,\"line of map alias\",\"alias\"]\n",
        ),
        (
            BLOCK_MAP_ALIAS,
            "[.a[1], .a[2]] | .[1] | [alias, line, line_comment, kind]",
            "[\"m\",6,\"line of map alias\",\"alias\"]\n",
        ),
        (
            SEQ_ALIAS,
            ".a[1:] | .[1] | [alias, line, line_comment, kind]",
            "[\"q\",4,\"line of seq alias\",\"alias\"]\n",
        ),
        (
            SEQ_ALIAS,
            "[.a[]] | .[2] | [alias, line, line_comment, kind]",
            "[\"q\",4,\"line of seq alias\",\"alias\"]\n",
        ),
        (
            SEQ_ALIAS,
            "[.a[1], .a[2]] | .[1] | [alias, line, line_comment, kind]",
            "[\"q\",4,\"line of seq alias\",\"alias\"]\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn metadata_and_path_getters_on_slice_and_collected_sequence_alias_8483() -> Result<()> {
    for (filter, want) in [
        (
            ".a[1:] | .[1] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",1,[\"a\",1]]\n",
        ),
        (
            ".k as $i | .a[$i:][1] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",1,[\"a\",1]]\n",
        ),
        (
            "[.a[]] | .[2] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",2,[2]]\n",
        ),
        (
            "[.a[1:][]] | .[1] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",1,[1]]\n",
        ),
        (
            "[.a[1], .a[2]] | .[1] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",1,[1]]\n",
        ),
        (
            "[.a[]][2] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",2,[2]]\n",
        ),
        (
            ".a | [.[]] | .[2] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",2,[\"a\",2]]\n",
        ),
        (
            ".a[1:] | [.[]] | .[1] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",1,[\"a\",1]]\n",
        ),
        (
            "[.a[]] | .[1:] | .[1] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",1,[1]]\n",
        ),
        (
            ".k as $i | [.a[]] | .[$i + 1] | [anchor, alias, line, column, tag, style, head_comment, line_comment, foot_comment, key, path]",
            "[\"\",\"one\",7,5,\"\",\"\",\"\",\"line of alias\",\"\",2,[2]]\n",
        ),
        (
            "[.a[]] | .[2] | parent | .[0] | [key, anchor, line_comment]",
            "[0,\"one\",\"line of one\"]\n",
        ),
        (
            "[.a[1], .a[2]] | .[1] | parent | .[0] | [key, line_comment]",
            "[0,\"line of two\"]\n",
        ),
        ("[.a[]] | .[2] | .p | [path, line]", "[[\"a\",0,\"p\"],4]\n"),
        (
            "[.a[1], .a[2]] | .[1] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        ("[.a[]] | .[] | select(key == 2) | alias", "\"one\"\n"),
        (
            ".k as $i | [.a[]] | .[$i + 1] | [alias, key, path]",
            "[\"one\",2,[2]]\n",
        ),
        (
            ".k as $i | [.a[]] | .[$i:] | .[1] | [alias, key, path]",
            "[\"one\",1,[1]]\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, SEQ, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn in_scope_anchor_preserves_alias_and_comment_in_slice_and_collected_seq_8483() -> Result<()> {
    let full_seq_yaml = "- &one {p: 1} # line of one\n# head of two\n- two # line of two\n- *one # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n";
    let full_seq_json = "[{\"p\":1},\"two\",{\"p\":1},\"3\",[3,4]]\n";
    for filter in [".a[0:]", "[.a[]]"] {
        assert_yaml_and_roundtrip(SEQ, filter, full_seq_yaml, full_seq_json)?;
    }
    assert_yaml_and_roundtrip(
        SEQ,
        "[.a[0], .a[2]]",
        "- &one {p: 1} # line of one\n- *one # line of alias\n",
        "[{\"p\":1},{\"p\":1}]\n",
    )?;
    for (doc, filter, yaml, json) in [
        (
            SCALAR_ALIAS,
            ".a[0:]",
            "- &s \"hello\" # line of s\n- two # line of two\n- *s # line of scalar alias\n",
            "[\"hello\",\"two\",\"hello\"]\n",
        ),
        (
            SCALAR_ALIAS,
            "[.a[0], .a[2]]",
            "- &s \"hello\" # line of s\n- *s # line of scalar alias\n",
            "[\"hello\",\"hello\"]\n",
        ),
        (
            BLOCK_MAP_ALIAS,
            ".a[0:]",
            "- &m\n  p: 1\n  q: 2\n- two # line of two\n- *m # line of map alias\n",
            "[{\"p\":1,\"q\":2},\"two\",{\"p\":1,\"q\":2}]\n",
        ),
        (
            BLOCK_MAP_ALIAS,
            "[.a[0], .a[2]]",
            "- &m\n  p: 1\n  q: 2\n- *m # line of map alias\n",
            "[{\"p\":1,\"q\":2},{\"p\":1,\"q\":2}]\n",
        ),
        (
            SEQ_ALIAS,
            ".a[0:]",
            "- &q [10, 20] # line of q\n- two # line of two\n- *q # line of seq alias\n",
            "[[10,20],\"two\",[10,20]]\n",
        ),
        (
            SEQ_ALIAS,
            "[.a[0], .a[2]]",
            "- &q [10, 20] # line of q\n- *q # line of seq alias\n",
            "[[10,20],[10,20]]\n",
        ),
    ] {
        assert_yaml_and_roundtrip(doc, filter, yaml, json)?;
    }
    Ok(())
}

/// Under rule 4(a) (`docs/compliance/yq/limitations.md`), yq prints a dangling `*one # line of
/// alias` when `&one` is outside the emitted document, which neither tool can read back.
/// succinctly expands the alias soundly while keeping the alias's own line comment and target
/// flow style across both M2 streaming and DOM routes.
#[test]
fn out_of_scope_alias_expands_soundly_keeping_line_comment_and_flow_style_8483() -> Result<()> {
    for filter in [
        ".a[2]",
        ".a[1:] | .[1]",
        ".a[1:] | .[1] | .",
        ".a[1:][1]",
        ".a[1:] | .[-3]",
        ".a[1:] | .[] | select(key == 1)",
        ".k as $i | .a[$i:][1]",
        "[.a[1:][]] | .[1]",
        "[.a[1:][]] | .[1] | .",
        "[.a[]] | .[2]",
        "[.a[]] | .[2] | .",
        "[.a[]] | .[] | select(key == 2)",
        "[.a[1], .a[2]] | .[1]",
        "[.a[1], .a[2]] | .[1] | .",
        ".k as $i | [.a[]] | .[$i + 1]",
        ".k as $i | [.a[]] | .[$i:] | .[1]",
        ".k as $i | [.a[1], .a[2]] | .[$i]",
    ] {
        assert_yaml_and_roundtrip(SEQ, filter, "{p: 1} # line of alias\n", "{\"p\":1}\n")?;
    }

    // Flow-sequence, block-mapping, and scalar alias targets as standalone results.
    for filter in [
        ".a[1:] | .[1]",
        ".a[1:] | .[1] | .",
        "[.a[]] | .[2]",
        "[.a[1], .a[2]] | .[1]",
    ] {
        assert_yaml_and_roundtrip(
            SEQ_ALIAS,
            filter,
            "[10, 20] # line of seq alias\n",
            "[10,20]\n",
        )?;
        assert_yaml_and_roundtrip(
            BLOCK_MAP_ALIAS,
            filter,
            "p: 1\nq: 2\n# line of map alias\n",
            "{\"p\":1,\"q\":2}\n",
        )?;
        assert_yaml_and_roundtrip(SCALAR_ALIAS, filter, "hello\n", "\"hello\"\n")?;
    }

    // Whole slice / collected sequence omitting the anchor expands soundly without dangling `*one`.
    assert_yaml_and_roundtrip(
        SEQ,
        ".a[1:]",
        "# head of two\n- two # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        "[\"two\",{\"p\":1},\"3\",[3,4]]\n",
    )?;
    assert_yaml_and_roundtrip(
        SEQ,
        "[.a[1], .a[2]]",
        "# head of two\n- two # line of two\n- p: 1\n  # line of alias\n",
        "[\"two\",{\"p\":1}]\n",
    )?;
    assert_yaml_and_roundtrip(
        SCALAR_ALIAS,
        ".a[1:]",
        "- two # line of two\n- \"hello\" # line of scalar alias\n",
        "[\"two\",\"hello\"]\n",
    )?;
    assert_yaml_and_roundtrip(
        SEQ_ALIAS,
        ".a[1:]",
        "- two # line of two\n- [10, 20] # line of seq alias\n",
        "[\"two\",[10,20]]\n",
    )?;
    assert_yaml_and_roundtrip(
        BLOCK_MAP_ALIAS,
        ".a[1:]",
        "- two # line of two\n- {p: 1, q: 2} # line of map alias\n",
        "[\"two\",{\"p\":1,\"q\":2}]\n",
    )?;
    Ok(())
}
