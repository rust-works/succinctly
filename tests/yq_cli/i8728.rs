//! #8728: yq pads and vivifies as it walks each stage of each `del()` target in sequence,
//! resolving later targets over the document that earlier targets padded, keeping slots on array
//! constructors (`[]`, `[1]`), evaluating empty-context stages (`error("z")`), and treating
//! missing-key lookups as empty context rather than synthesizing `null`.
//!
//! All yq expected outputs are captured live from Homebrew `yq v4.53.3`; all jq expected outputs
//! are captured live from `/usr/bin/jq` 1.7.1.

use std::io::Write;
use std::process::Command;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

fn assert_yq_json(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (want, 0),
            "{filter} over {input:?} (stderr={err:?})"
        );
    }
    Ok(())
}

fn assert_yq_err(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, needle) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), code),
            ("", 1),
            "{filter} over {input:?} expected error containing {needle:?}, stderr={err:?}"
        );
        assert!(
            err.contains(needle),
            "{filter} over {input:?}: expected stderr to contain {needle:?}, got {err:?}"
        );
    }
    Ok(())
}

/// Every repro row from issue #8728 and its follow-up comment.
#[test]
fn issue_8728_repro_rows() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    assert_yq_json(&[
        (
            one,
            "del(.a | select(true) | .[3] | select(false))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            one,
            "del((.a[3], .a[5]) | select(false))",
            r#"{"a":[1,null,null,null,null,null]}"#,
        ),
        (one, "del(.a[3] | [])", r#"{"a":[1,null,null]}"#),
        (one, "del(.a | [])", "{}"),
        (
            r#"{"b":1}"#,
            "del(.a[1:] | .q | select(false))",
            r#"{"b":1}"#,
        ),
        (
            one,
            "del((.a[3] | select(false)), .a[0])",
            r#"{"a":[null,null,null]}"#,
        ),
        (
            one,
            "del(.a[-1], (.a[3] | select(false)))",
            r#"{"a":[null,null,null]}"#,
        ),
    ])?;

    assert_yq_err(&[
        (r#"{"a":[]}"#, r#"del(.a[] | error("z"))"#, "z"),
        (
            one,
            "del(.a[3][-1] | select(false))",
            "index [-1] out of range",
        ),
        (one, r#"del(.a[3][1:][] | error("z"))"#, "z"),
    ])?;
    Ok(())
}

/// Padding across `select`, comma lists, dynamic/computed indices, `//`, and `as`.
#[test]
fn sequential_walk_padding_neighbors_8728() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    assert_yq_json(&[
        (one, "del(.a | select(false) | .[3])", one),
        (
            one,
            "del(.a[3] | select(false) | .[5])",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            one,
            "del(.a[3] | select(true) | .[5] | select(false))",
            r#"{"a":[1,null,null,[null,null,null,null,null,null]]}"#,
        ),
        (
            one,
            "del((.a[3] | select(false)), .a[-1])",
            r#"{"a":[1,null,null]}"#,
        ),
        (
            one,
            "del((.a[3] | select(false)), .a[2])",
            r#"{"a":[1,null,null]}"#,
        ),
        (
            one,
            "del((.a[3] | select(false)), .a[5])",
            r#"{"a":[1,null,null,null,null]}"#,
        ),
        (
            one,
            "del(.a[5], (.a[3] | select(false)))",
            r#"{"a":[1,null,null,null,null]}"#,
        ),
        (
            one,
            "del(.a | (.[3], .[5]) | select(false))",
            r#"{"a":[1,null,null,null,null,null]}"#,
        ),
        (
            one,
            "del(.a[3] | select(false), .a[5] | select(false))",
            r#"{"a":[1,null,null,null,null,null]}"#,
        ),
        (
            one,
            "3 as $i | del(.a | select(true) | .[$i] | select(false))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            one,
            "del(3 as $i | .a[$i] | select(false))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            one,
            "del(.a[1+2] | select(false))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            one,
            "del((.a[3] // .a[5]) | select(false))",
            r#"{"a":[1,null,null,null,null,null]}"#,
        ),
        (one, "del((.a[0] // .a[3]) | select(false))", one),
        (
            r#"{"a":[null]}"#,
            "del((.a[0] // .a[3]) | select(false))",
            r#"{"a":[null,null,null,null]}"#,
        ),
        (
            one,
            "del((.a[3] | parent) | select(false))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (one, "del(.a[3] | parent)", "{}"),
        (
            one,
            "del(.a[3] | parent | .[0])",
            r#"{"a":[null,null,null]}"#,
        ),
    ])
}

/// Array constructors keep the navigated node's slot (CreateReplacement), while `{}` is parentless
/// and empty-context `[]` acts as a parentless stop.
#[test]
fn array_constructor_slot_keeping_8728() -> Result<()> {
    let ab = r#"{"a":[1],"b":2}"#;
    assert_yq_json(&[
        (ab, "del(.a | [1])", r#"{"b":2}"#),
        (ab, "del(.a | [1, 2])", r#"{"b":2}"#),
        (ab, "del(.a | [.])", r#"{"b":2}"#),
        (ab, "del(.a | {} )", ab),
        (ab, "del(.a[3] | [1])", r#"{"a":[1,null,null],"b":2}"#),
        (ab, "del(.a[3] | {})", r#"{"a":[1,null,null,null],"b":2}"#),
        (ab, "del(. | [])", ab),
        (ab, "del(.a | [] | [])", r#"{"b":2}"#),
        (ab, "del(.a | [] | length)", r#"{"b":2}"#),
        (ab, "del(.a | [] | tostring)", r#"{"b":2}"#),
        (ab, "del(.a | [1] | select(length == 1))", r#"{"b":2}"#),
        (ab, "del(.a | [1] | select(length == 0))", ab),
        (ab, "del(.a | [1] | .[0])", ab),
        (
            ab,
            "del(.a[3] | [] | select(false))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            ab,
            "del(.a[3] | [] | select(true))",
            r#"{"a":[1,null,null],"b":2}"#,
        ),
        // Empty-context `[]` is a parentless stop; empty-context `tostring` is nothing.
        (
            ab,
            "del(.b, (.a[3] | select(false) | []))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            ab,
            "del(.b, (.a[3] | select(false) | tostring))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            ab,
            "del((.a[3] | select(false) | []), .b)",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (r#"{"b":2}"#, "del(.b, (.a | []))", r#"{"b":2}"#),
        (r#"{"b":2}"#, "del((.a | []), .b)", "{}"),
        // Indexing into a constructed array produces a detached child (not a parentless stop).
        (ab, "del(.b, (.a | [1] | .[0]))", r#"{"a":[1]}"#),
    ])?;

    assert_yq_err(&[
        (ab, r#"del(.a | [error("z")])"#, "z"),
        (ab, "del(.a | [] | .q | select(false))", "array"),
        (
            ab,
            "del(.a[3] | [] | .[-1] | select(false))",
            "index [-1] out of range",
        ),
    ])?;
    Ok(())
}

/// Missing keys vs existing `null`/padded nodes for slices, negative indices, and empty-context errors.
#[test]
fn missing_vs_existing_nodes_and_empty_context_errors_8728() -> Result<()> {
    assert_yq_json(&[
        (r#"{"b":1}"#, "del(.a[-1] | select(false))", r#"{"b":1}"#),
        (r#"{"b":1}"#, "del(.a[0][-1] | select(false))", r#"{"b":1}"#),
        (
            r#"{"b":1}"#,
            "del(.a | select(true) | .[1:] | .q | select(false))",
            r#"{"b":1}"#,
        ),
        (
            r#"{"a":[1]}"#,
            "del(.a[3].b[1:] | .q | select(false))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            r#"{"a":[1]}"#,
            "del(.a[3].b[-1] | select(false))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            r#"{"a":"hi"}"#,
            "del(.a[1:] | .q | select(false))",
            r#"{"a":"hi"}"#,
        ),
        (
            r#"{"a":"hi"}"#,
            "del(.a[1:][-1] | select(false))",
            r#"{"a":"hi"}"#,
        ),
    ])?;

    assert_yq_err(&[
        (
            r#"{"a":null}"#,
            "del(.a[-1] | select(false))",
            "index [-1] out of range",
        ),
        (
            r#"{"a":[1]}"#,
            "del(.a[3] | .[-1] | select(false))",
            "index [-1] out of range",
        ),
        (
            r#"{"a":[1]}"#,
            "del(.a[3][1:][-1] | select(false))",
            "index [-1] out of range",
        ),
        (r#"{"a":null}"#, "del(.a[1:] | .q | select(false))", "array"),
        (
            r#"{"a":[1]}"#,
            "del(.a[3][1:] | .q | select(false))",
            "array",
        ),
        (r#"{"a":[]}"#, r#"del(.a[] | .b | error("z"))"#, "z"),
        (
            r#"{"a":[]}"#,
            r#"del(.a[] | select(false) | error("z"))"#,
            "z",
        ),
        (
            r#"{"a":[1]}"#,
            r#"del(.a[3] | select(false) | error("z"))"#,
            "z",
        ),
        (r#"{"b":1}"#, r#"del(.a[1:] | .q | error("z"))"#, "z"),
    ])?;
    Ok(())
}

/// Alias documents pad through anchors and aliases alike and keep `&anchor`/`*alias` in YAML output.
#[test]
fn alias_documents_pad_and_preserve_anchors_8728() -> Result<()> {
    let alias_doc = "a: &a [1]\nb: *a\n";
    assert_yq_json(&[
        (
            alias_doc,
            "del(.a[3] | select(false))",
            r#"{"a":[1,null,null,null],"b":[1,null,null,null]}"#,
        ),
        (
            alias_doc,
            "del(.b[3] | select(false))",
            r#"{"a":[1,null,null,null],"b":[1,null,null,null]}"#,
        ),
        (
            alias_doc,
            "del((.b[3] | select(false)), .a[0])",
            r#"{"a":[null,null,null],"b":[null,null,null]}"#,
        ),
        (
            alias_doc,
            "del((.a[3] | select(false)), .b[0])",
            r#"{"a":[null,null,null],"b":[null,null,null]}"#,
        ),
        (
            alias_doc,
            "del(.b[3] | [])",
            r#"{"a":[1,null,null],"b":[1,null,null]}"#,
        ),
        (alias_doc, "del(.b | [])", r#"{"a":[1]}"#),
        (alias_doc, "del(.a | [])", r#"{"b":[1]}"#),
        (
            alias_doc,
            "del((.b[3] | select(false)), .a)",
            r#"{"b":[1,null,null,null]}"#,
        ),
        (
            alias_doc,
            "del(.a, (.b[3] | select(false)))",
            r#"{"b":[1,null,null,null]}"#,
        ),
        (
            "a: &a [1]\nb: *a\nc: [1]\n",
            "del(.c[3] | select(false))",
            r#"{"a":[1],"b":[1],"c":[1,null,null,null]}"#,
        ),
        (
            "a: &a null\nb: *a\n",
            "del(.b[] | select(false))",
            r#"{"a":[],"b":[]}"#,
        ),
    ])?;

    assert_yq_err(&[
        (
            alias_doc,
            "del(.a[3][-1] | select(false))",
            "index [-1] out of range",
        ),
        (
            alias_doc,
            "del(.b[3][-1] | select(false))",
            "index [-1] out of range",
        ),
        ("a: &a []\nb: *a\n", r#"del(.a[] | error("z"))"#, "z"),
    ])?;

    // YAML presentation keeps anchors, aliases, and comments.
    let (yaml_out, code) = run_yq_stdin("del(.b[3] | select(false))", alias_doc, &[])?;
    assert_eq!(code, 0);
    assert_eq!(yaml_out, "a: &a [1, null, null, null]\nb: *a\n");

    let (comment_out, code) = run_yq_stdin(
        "del(.a[3] | select(false))",
        "# head\na: [1] # inline\n",
        &[],
    )?;
    assert_eq!(code, 0);
    assert_eq!(comment_out, "# head\na: [1, null, null, null] # inline\n");

    // In-place `-i` and `--eval-all` (`ea`).
    let mut file = NamedTempFile::new()?;
    write!(file, "{alias_doc}")?;
    let status = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", "del((.b[3] | select(false)), .a[0])"])
        .arg(file.path())
        .status()?;
    assert!(status.success());
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "a: &a [null, null, null]\nb: *a\n"
    );

    let (ea_out, code) = run_yq_stdin(
        "del(.a | select(true) | .[3] | select(false))",
        "a: [1]\n---\na: [2]\n",
        &["ea", "-o=json", "-I=0"],
    )?;
    assert_eq!(code, 0);
    assert_eq!(
        ea_out,
        "{\"a\":[1,null,null,null]}\n{\"a\":[2,null,null,null]}\n"
    );
    Ok(())
}

/// `succinctly jq` stays untouched and follows jq 1.7.1 on all 10 shapes.
#[test]
fn jq_mode_stays_untouched_8728() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    for (input, filter, want) in [
        (one, "del(.a | select(true) | .[3] | select(false))", one),
        (one, "del((.a[3], .a[5]) | select(false))", one),
        (r#"{"a":[]}"#, r#"del(.a[] | error("z"))"#, r#"{"a":[]}"#),
        (
            r#"{"b":1}"#,
            "del(.a[1:] | .q | select(false))",
            r#"{"b":1}"#,
        ),
        (one, "del((.a[3] | select(false)), .a[0])", r#"{"a":[]}"#),
        (one, "del(.a[-1], (.a[3] | select(false)))", r#"{"a":[]}"#),
        (one, "del(.a[3][-1] | select(false))", one),
    ] {
        let (out, code) = run_jq_stdin(filter, input, &["-c"])?;
        assert_eq!(
            (out.trim_end(), code),
            (want, 0),
            "jq {filter} over {input:?}"
        );
    }
    for (input, filter) in [
        (one, "del(.a[3] | [])"),
        (one, "del(.a | [])"),
        (one, r#"del(.a[3][1:][] | error("z"))"#),
    ] {
        let (out, code) = run_jq_stdin(filter, input, &["-c"])?;
        assert_eq!((out.as_str(), code), ("", 5), "jq {filter} over {input:?}");
    }
    Ok(())
}
