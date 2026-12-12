//! #8515: an element read by index out of a yq slice (`.a[1:] | .[0]`, `.a[1:][0]`,
//! `.k as $i | .a[$i:] | .[0]`) is the element's own node, as `.a[1]` is: yq's slice is a new
//! sequence of the original element nodes. The fused read (#4195, #8453) converted the element
//! to a value, so `line`, `column`, the comments, the anchor, `style` and `tag` read `0` or empty
//! unless the program also read `path`, `key` or `parent` (#8486), and a write of the element
//! elsewhere lost its style and comments.
//!
//! Every expected value is captured from yq v4.53.3 (Homebrew), except where a row says it pins
//! the anchor-soundness rule (rule 4(a), #8500).

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_stdin_with_stderr;

/// An element with an anchor, head, line and foot comments and flow style, a tagged scalar, a
/// double-quoted one and an alias.
const DOC: &str = "k: 1\na:\n  - 0\n  # head of one\n  - &one {p: 1} # line of one\n  # foot of one\n\n  - !!str 7 # tagged\n  - \"dq\" # quoted\n  - *one\nc: x\n";

/// Every node read the issue names.
const READS: &str =
    "[anchor, line_comment, head_comment, foot_comment, line, column, style, tag, kind]";

/// What yq reads of each element of `.a[1:]`.
const ONE: &str = r#"["one","line of one","head of one","foot of one",5,5,"flow","!!map","map"]"#;
const TAGGED: &str = r#"["","tagged","","",8,5,"tagged","!!str","scalar"]"#;
const QUOTED: &str = r#"["","quoted","","",9,5,"double","!!str","scalar"]"#;
const ALIAS: &str = r#"["","","","",10,5,"","","alias"]"#;

fn json(filter: &str, input: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])
}

/// `.[k]` after a slice, in the pipe and the chain spelling, with a negative and a computed `k`
/// and computed bounds, reads the element's node.
#[test]
fn an_element_read_by_index_out_of_a_slice_is_its_node_8515() -> Result<()> {
    for (filter, expected) in [
        (format!(".a[1:] | .[0] | {READS}"), ONE),
        (format!(".a[1:][0] | {READS}"), ONE),
        (format!(".k as $i | .a[$i:] | .[0] | {READS}"), ONE),
        (format!(".a[(length - 4):] | .[0] | {READS}"), ONE),
        (format!(".a[1:] | .[2] | {READS}"), QUOTED),
        (format!(".a[1:] | .[-1] | {READS}"), ALIAS),
        (format!(".a[1:][.k] | {READS}"), TAGGED),
        (format!(".k as $i | .a[1:] | .[$i] | {READS}"), TAGGED),
        (format!(".k as $i | .a[1:] | .[($i + 1)] | {READS}"), QUOTED),
        // A negative start names the element counted in the window.
        (format!(".a[-4:] | .[0] | {READS}"), ONE),
        (format!(".a[-3:][1] | {READS}"), QUOTED),
        (format!(".a[-2:] | .[-2] | {READS}"), QUOTED),
        // Without the slice, for comparison.
        (format!(".a[1] | {READS}"), ONE),
    ] {
        let (stdout, stderr, code) = json(&filter, DOC)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{expected}\n").as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A step below the element reads the node below it, in both spellings.
#[test]
fn a_step_below_an_element_of_a_slice_reads_its_node_8515() -> Result<()> {
    for filter in [
        ".a[1:] | .[0] | .p | [line, column]",
        ".a[1:] | .[0].p | [line, column]",
    ] {
        let (stdout, stderr, code) = json(filter, DOC)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("[5,14]\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// An index past the end of the slice is `null`, and one before its start is yq's error.
#[test]
fn an_index_out_of_the_slice_is_null_or_raises_8515() -> Result<()> {
    for filter in [
        ".a[1:] | .[9]",
        ".a[1:3] | .[2]",
        ".a[1:3][2]",
        ".k as $i | .a[1:] | .[$i * 9]",
    ] {
        let (stdout, stderr, code) = json(filter, DOC)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("null\n", "", 0),
            "{filter}"
        );
    }
    for (filter, error) in [
        (
            ".a[1:] | .[-9]",
            "Error: index [-9] out of range, array size is 4\n",
        ),
        (
            ".k as $i | .a[1:] | .[$i - 9]",
            "Error: index [-8] out of range, array size is 4\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, DOC)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", error, 1),
            "{filter}"
        );
    }
    Ok(())
}

/// Printed, the element is its node with its comments, anchor and style, as `.a[1]` is, and
/// takes the route `.a[1]` takes. yq also prints the head and foot comments around the mapping;
/// the streaming route drops those for `.a[1]` too (#8498), so the rows pin agreement with
/// `.a[1]` and the part both routes print.
#[test]
fn an_element_of_a_slice_prints_as_its_node_8515() -> Result<()> {
    let (direct, _, _) = run_yq_stdin_with_stderr(".a[1]", DOC, &[])?;
    assert!(direct.contains("&one {p: 1} # line of one\n"), "{direct}");
    for (filter, expected) in [
        (".a[1:] | .[0]", direct.as_str()),
        (".a[1:][0]", direct.as_str()),
        (".a | .[1:] | .[0]", direct.as_str()),
        (".a[1:][1]", "7\n"),
        (".a[1:] | .[2]", "dq\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    // yq prints `*one`, whose anchor is not in the output, which neither tool reads back: the
    // element is written as its node, as `.a[4]` writes the same alias node (rule 4(a), #8492).
    // The chain, the pipe and a computed index print it alike. Under a variable binding the
    // element prints as the same read without the slice does (`.k as $i | .a[$i + 3]`).
    for (filter, without_slice) in [
        (".a[1:] | .[-1]", ".a[4]"),
        (".a[1:][-1]", ".a[4]"),
        (".a[1:][3]", ".a[4]"),
        (".k as $i | .a[1:] | .[$i + 2]", ".k as $i | .a[$i + 3]"),
    ] {
        let (plain, _, _) = run_yq_stdin_with_stderr(without_slice, DOC, &[])?;
        let (direct, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (direct.as_str(), stderr.as_str(), code),
            (plain.as_str(), "", 0),
            "{filter}"
        );
    }
    let (plain, _, _) = run_yq_stdin_with_stderr(".a[4]", DOC, &[])?;
    assert_eq!(plain, "{p: 1} # line of one\n");
    Ok(())
}

/// The element is not checked before it is read, as `.a[1]`'s is not: an element that does not
/// decode answers what `.a[1]` answers. yq rejects the document when it loads it; these rows pin
/// only the agreement of the two spellings.
#[test]
fn an_element_that_does_not_decode_reads_as_the_plain_index_8515() -> Result<()> {
    let doc = "a: [0, [1, \"\\q\"]]\n";
    for (filter, without_slice) in [
        (".a[1:] | .[0] | length", ".a[1] | length"),
        (".a[1:][0] | length", ".a[1] | length"),
        (".a[1:] | .[0] | .[0]", ".a[1] | .[0]"),
    ] {
        let expected = run_yq_stdin_with_stderr(without_slice, doc, &[])?;
        let actual = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(actual, expected, "{filter}");
    }
    Ok(())
}

/// The fused read prints the node in every spelling, its anchor declared with it (#4195's
/// document, whose test compares the fused and the slice-then-read spellings by value).
#[test]
fn an_element_of_a_slice_prints_its_anchor_in_every_fused_spelling_8515() -> Result<()> {
    let doc = "- a: 1\n  a: 2 # kept?\n- &x {b: 3}\n- *x\n# trailing\n- [4, 5]\n";
    for filter in [
        ".[1:][0]",
        ".[1:] | .[0]",
        "1 as $i | .[$i:][0]",
        "1 as $i | .[$i:] | .[0]",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("&x {b: 3}\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A document whose element yq writes back cleanly.
const WRITE_DOC: &str = "k: 1\na:\n  - 0\n  - &one {p: 1} # line of one\n  - \"dq\" # quoted\n  - !!str 7 # tagged\nc: x\n";
const WRITE_HEAD: &str =
    "k: 1\na:\n  - 0\n  - &one {p: 1} # line of one\n  - \"dq\" # quoted\n  - !!str 7 # tagged\n";

/// `succinctly yq -i <filter> <file>` over `input`: (the file afterwards, exit code).
fn in_place(filter: &str, input: &str) -> Result<(String, i32)> {
    let mut file = NamedTempFile::new()?;
    write!(file, "{input}")?;
    let path = file.path().to_str().expect("utf-8 temp path");
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", filter, path])
        .stdin(Stdio::null())
        .output()?;
    Ok((
        std::fs::read_to_string(path)?,
        output.status.code().unwrap_or(-1),
    ))
}

/// Written elsewhere with `-i`, the element keeps its style, tag and line comment, and the file
/// reads back to yq's value. The write copies the node the slice's window names: counted from a
/// negative start, inside a slice of a slice, and not the element past a bounded slice's end,
/// which reads `null`. (A write under `.k as $i | ...` keeps no presentation with or without a
/// slice, a gap of its own.)
#[test]
fn an_element_of_a_slice_written_in_place_keeps_its_presentation_8515() -> Result<()> {
    const ONE_C: &str = "c: {p: 1} # line of one\n";
    const DQ_C: &str = "c: \"dq\" # quoted\n";
    for (filter, c, value) in [
        (".c = (.a[1:] | .[0])", ONE_C, r#"{"p":1}"#),
        (".c = (.a[1:][0])", ONE_C, r#"{"p":1}"#),
        (".c = (.a[1:] | .[1])", DQ_C, r#""dq""#),
        (".c = (.a[1:][2])", "c: !!str 7 # tagged\n", r#""7""#),
        (".c = (.a[1:] | .[-1])", "c: !!str 7 # tagged\n", r#""7""#),
        (".c = (.a[3:] | .[])", "c: !!str 7 # tagged\n", r#""7""#),
        (".c = (.a[-3:] | .[0])", ONE_C, r#"{"p":1}"#),
        (".c = (.a[-3:][1])", DQ_C, r#""dq""#),
        (".c = (.a[-2:] | .[-2])", DQ_C, r#""dq""#),
        (".c = (.a[1:][1:] | .[0])", DQ_C, r#""dq""#),
        (".c = (.a[1:] | .[5])", "c: null\n", "null"),
        (".c = (.a[1:3] | .[2])", "c: null\n", "null"),
    ] {
        let (file, code) = in_place(filter, WRITE_DOC)?;
        assert_eq!(
            (file.as_str(), code),
            (format!("{WRITE_HEAD}{c}").as_str(), 0),
            "{filter}"
        );
        let (stdout, stderr, code) = json(".", &file)?;
        let read_back = format!("{{\"k\":1,\"a\":[0,{{\"p\":1}},\"dq\",\"7\"],\"c\":{value}}}\n");
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (read_back.as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A sequence that is an alias, with elements whose styles and comments differ (#8518 review).
const ALIAS_DOC: &str =
    "k: 1\nn: 2\na: &s\n  - x # c0\n  - 'x' # c1\n  - \"x\" # c2\n  - x # c3\nb: *s\nc: z\n";

/// yq slices an alias node's own content, which is empty, so an element read out of it is no
/// node, under `--eval-all` too, where the document is a copy with the alias expanded.
#[test]
fn an_element_of_a_slice_of_an_alias_is_no_node_under_eval_all_8515() -> Result<()> {
    for filter in [
        ".b[1:][0] | [line, line_comment, document_index]",
        ".b[1:] | .[0] | [line, line_comment, document_index]",
        ".b | .[1:] | .[0] | [line, line_comment, document_index]",
        ".k as $i | .b[1:] | .[$i] | [line, line_comment, document_index]",
        ".b[1:][(1 + 1)] | [line, line_comment, document_index]",
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, ALIAS_DOC, &["ea", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("[0,\"\",0]\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `=` copies no presentation from a slice of an alias: yq's slice of it names no node. (yq writes
/// `c: null`, where succinctly still writes the anchor's value, a gap of the write route.)
#[test]
fn a_write_from_a_slice_of_an_alias_copies_no_presentation_8515() -> Result<()> {
    for filter in [
        ".c = (.b[1:] | .[0])",
        ".c = (.b[1:][1])",
        ".c = (.b[-2:] | .[0])",
        ".c = (.b | .[1:] | .[0])",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, ALIAS_DOC, &[])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        let c = stdout
            .lines()
            .find(|line| line.starts_with("c:"))
            .unwrap_or("");
        assert!(
            !c.contains('#') && !c.contains('\'') && !c.contains('"'),
            "{filter}: {c}"
        );
    }
    Ok(())
}

/// A string that does not decode has no type to answer: `type` and `tag` raise its decode failure,
/// in the slice spelling and the plain index alike, where both answered `!!null` and
/// `select(type == "!!null")` picked the string (#8515's review). yq rejects the whole document
/// when it loads it (`found unknown escape character`, `found invalid Unicode character escape
/// code`); `kind` and `style`, which the node answers without decoding, still answer.
#[test]
fn a_string_that_does_not_decode_has_no_type_8515() -> Result<()> {
    let bad_escape = "k: 1\na:\n  - 0\n  - \"\\q\"\n  - [1, \"\\q\"]\n  - 3\n";
    let surrogate = "a: [0, \"\\ud800\", 2]\n";
    let json = ["-o=json", "-I=0"];
    for doc in [bad_escape, surrogate] {
        for read in [
            "type",
            "tag",
            "[tag, kind, line]",
            "select(type == \"!!null\") | \"isnull\"",
            "select(tag == \"!!null\") | \"isnull\"",
            "tag == \"!!str\"",
        ] {
            let plain = run_yq_stdin_with_stderr(&format!(".a[1] | {read}"), doc, &json)?;
            assert_eq!(plain.0, "", "{read}");
            assert!(plain.1.starts_with("Error: "), "{read}: {}", plain.1);
            assert_eq!(plain.2, 1, "{read}");
            for spelling in [".a[1:] | .[0]", ".a[1:][0]", ".a | .[1:] | .[0]"] {
                let sliced = run_yq_stdin_with_stderr(&format!("{spelling} | {read}"), doc, &json)?;
                assert_eq!(sliced, plain, "{spelling} | {read}");
            }
        }
        // #8801: invalid double-quoted YAML escapes are rejected at parse time in yq mode, so
        // `[kind, style]` also fails at parse time now, matching yq v4.53.3.
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(".a[1:] | .[0] | [kind, style]", doc, &json)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
        assert!(
            stderr.contains("found unknown escape character"),
            "{stderr:?}"
        );
    }
    Ok(())
}
