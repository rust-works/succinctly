//! #8262: yq's `omit` and `pick` on a mapping find a key by comparing key *nodes*
//! (`recursiveNodeEqual`): the same tag, then the same text. So `omit([0x0])` removes a plain
//! `0x0` key (an `!!int`) and keeps a quoted `"0x0"`, and `omit(["0x0"])` does the reverse.
//! Every row is a live yq v4.53.3 capture.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I0"];

/// The issue's rows.
#[test]
fn a_key_is_matched_by_its_tag_and_text_8262() -> Result<()> {
    let doc = "m: {0x0: a, k: c}\nn: {0: a, \"0\": b}\n";
    for (filter, expected) in [
        (".m | omit([0x0])", "{\"k\":\"c\"}\n"),
        (".m | omit([\"0x0\"])", "{\"0x0\":\"a\",\"k\":\"c\"}\n"),
        (".n | omit([0])", "{\"0\":\"b\"}\n"),
        (".n | omit([\"0\"])", "{\"0\":\"a\"}\n"),
        (".n | pick([0])", "{\"0\":\"a\"}\n"),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn mixed_key_spellings_8262() -> Result<()> {
    let doc =
        "m:\n  0x0: a\n  \"0x0\": b\n  !!str 1: c\n  1: d\n  01: e\n  true: f\n  \"~\": g\n  \
               ~: h\n  k: i\n";
    let all = "\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"01\":\"e\",\"true\":\"f\",\
               \"~\":\"g\",\"~\":\"h\",\"k\":\"i\"";
    for (filter, removed) in [
        (".m | omit([0x0])", "\"0x0\":\"a\","),
        (".m | omit([\"0x0\"])", "\"0x0\":\"b\","),
        (".m | omit([1])", "\"1\":\"d\","),
        (".m | omit([\"1\"])", "\"1\":\"c\","),
        // `01` and `true` are an `!!int` and a `!!bool` key: their strings match neither.
        (".m | omit([\"true\", \"01\"])", ""),
        (".m | omit([null])", "\"~\":\"h\","),
        (".m | omit([\"~\"])", "\"~\":\"g\","),
    ] {
        let expected = format!("{{{}}}\n", all.replacen(removed, "", 1));
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected, 0), "{filter}");
    }
    for (filter, expected) in [
        (
            ".m | omit([01, true])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"~\":\"g\",\"~\":\"h\",\"k\":\"i\"}\n",
        ),
        (
            ".m | omit([1 + 0, \"k\"])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"01\":\"e\",\"true\":\"f\",\"~\":\"g\",\"~\":\"h\"}\n",
        ),
        (".m | pick([0x0])", "{\"0x0\":\"a\"}\n"),
        (".m | pick([\"0x0\", 1])", "{\"0x0\":\"b\",\"1\":\"d\"}\n"),
        (".m | pick([1, \"1\", 1])", "{\"1\":\"d\",\"1\":\"c\",\"1\":\"d\"}\n"),
        (".m | pick([null, \"~\"])", "{\"~\":\"h\",\"~\":\"g\"}\n"),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// A `keys` list keeps each key's own node.
#[test]
fn a_list_from_the_document_8262() -> Result<()> {
    let doc = "m: {0x0: a, \"0x0\": b, 1: c}\n";
    for (filter, expected) in [
        (".m | omit(keys)", "{}\n"),
        (
            ".m | pick(keys)",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// The YAML route that keeps the document's comments and quoting (#6906) uses the same rule.
#[test]
fn the_comment_keeping_route_matches_the_same_way_8262() -> Result<()> {
    let doc = "0x0: a # ca\n\"0x1\": b # cb\n1: c # cc\n\"2\": d # cd\nk: e\n";
    for (filter, expected) in [
        ("omit([0x0, \"0x1\"])", "1: c # cc\n\"2\": d # cd\nk: e\n"),
        ("omit([\"0x0\", 0x1])", doc),
        ("omit([1, \"2\", \"k\"])", "0x0: a # ca\n\"0x1\": b # cb\n"),
        ("omit([\"1\", 2])", doc),
        ("pick([2, \"k\", 1])", "k: e\n1: c # cc\n"),
        ("pick([\"2\", 0x0])", "\"2\": d # cd\n0x0: a # ca\n"),
    ] {
        let got = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn in_place_over_several_documents_8262() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    write!(file, "0x0: a # keep\n\"0x1\": b\n1: c\n---\n\"0x0\": x\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", "omit([0x0, \"0x1\", \"1\"])"])
        .arg(file.path())
        .stdin(Stdio::null())
        .output()?;
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "1: c\n---\n\"0x0\": x\n"
    );
    Ok(())
}

/// The keys come from the argument's first output, however it is computed.
#[test]
fn the_first_output_of_the_argument_8262() -> Result<()> {
    let doc = "m: {0x0: a, k: b}\nl: [0x0, k]\n";
    for (filter, expected) in [
        (".m | omit(([0x0], [\"k\"]))", "{\"k\":\"b\"}\n"),
        (".m | pick(([0x0], [\"k\"]))", "{\"0x0\":\"a\"}\n"),
        (
            ".m | omit([.[] | select(. == \"b\")])",
            "{\"0x0\":\"a\",\"k\":\"b\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// A non-list or empty keys expression keeps every member for `omit` (matching yq v4.53.3 since
/// #8266), stays refused for `pick`, and an error still surfaces.
#[test]
fn no_list_of_keys_is_unchanged_8262() -> Result<()> {
    let doc = "m: {0x0: a, k: b}\n";
    for (filter, expected) in [
        (".m | omit(\"k\")", "{\"0x0\":\"a\",\"k\":\"b\"}\n"),
        (".m | omit(empty)", "{\"0x0\":\"a\",\"k\":\"b\"}\n"),
        (".m | omit(\"k\")?", "{\"0x0\":\"a\",\"k\":\"b\"}\n"),
        (".m | omit(empty)?", "{\"0x0\":\"a\",\"k\":\"b\"}\n"),
    ] {
        let got = run_yq_stdin(filter, doc, &["--jq-extensions", "-o=json", "-I0"])?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    for (filter, expected) in [
        (
            ".m | pick(\"k\")",
            "Error: pick: argument must be an array of keys\n",
        ),
        (".m | omit(error(\"boom\"))", "Error: boom\n"),
        (".m | pick(error(\"boom\"))", "Error: boom\n"),
    ] {
        let (stdout, stderr, code) =
            crate::run_yq_stdin_with_stderr(filter, doc, &["--jq-extensions", "-o=json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str()),
            ("", expected),
            "{filter}"
        );
        assert_ne!(code, 0, "{filter}");
    }
    for filter in [
        "[.m | omit(error(\"x\"))?] | .[]",
        "[.m | pick(error(\"x\"))?] | .[]",
    ] {
        let got = run_yq_stdin(filter, doc, &["--jq-extensions", "-o=json", "-I0"])?;
        assert_eq!(got, (String::new(), 0), "{filter}");
    }
    Ok(())
}

/// A list computed from the document holds nodes that lost their spelling (`TRUE` hands on as
/// `true`), so it keeps the string match: the bool matches no key.
#[test]
fn a_computed_list_keeps_the_old_meaning_8262() -> Result<()> {
    let doc = "m: {true: v0, k: v1}\nl: [x, TRUE]\n";
    for (filter, expected) in [
        (
            ".l[1:] as $k | .m | omit($k)",
            "{\"true\":\"v0\",\"k\":\"v1\"}\n",
        ),
        (".l[1:] as $k | .m | pick($k)", "{}\n"),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// A quoted `<<` key with an alias value is expanded on output, so the mapping keeps the old route.
#[test]
fn a_quoted_merge_key_8262() -> Result<()> {
    let doc = "b: &b {x: 1}\nn:\n  \"<<\": *b\n  c: 2\n";
    let got = run_yq_stdin(".n | omit([\"c\"])", doc, JSON)?;
    assert_eq!(got, ("{\"x\":1}\n".to_string(), 0));
    Ok(())
}

/// A document sequence read in place keeps each item's own node: a plain `0x0` is an `!!int`, a
/// quoted `"1"` a string, `!!int 0x1` misses the quoted `"0x1"` key, and a custom tag reads as what
/// its text resolves to.
#[test]
fn a_document_sequence_in_place_8262() -> Result<()> {
    let doc = "0x0: a\n\"0x1\": b\n1: c\nl: [0x0, \"1\", !!int 0x1, !foo 1]\n";
    for (filter, expected) in [
        ("omit(.l)", "{\"0x1\":\"b\",\"l\":[0,\"1\",1,1]}\n"),
        ("pick(.l)", "{\"0x0\":\"a\",\"1\":\"c\"}\n"),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// Verbatim and custom key tags, float keys and literals, and listed collections.
#[test]
fn tags_floats_and_collections_8262() -> Result<()> {
    let doc =
        "m:\n  !<tag:yaml.org,2002:str> 5: a\n  !<!foo> 7: b\n  1.0: c\n  !!float 1: d\n  k: e\n";
    for (filter, expected) in [
        (
            ".m | omit([\"5\", 7])",
            "{\"1.0\":\"c\",\"1\":\"d\",\"k\":\"e\"}\n",
        ),
        (
            ".m | omit([1.0])",
            "{\"5\":\"a\",\"7\":\"b\",\"1\":\"d\",\"k\":\"e\"}\n",
        ),
        (
            ".m | omit([0.5 + 0.5])",
            "{\"5\":\"a\",\"7\":\"b\",\"1.0\":\"c\",\"k\":\"e\"}\n",
        ),
        (
            ".m | omit([[1], {\"a\": 1}, \"k\"])",
            "{\"5\":\"a\",\"7\":\"b\",\"1.0\":\"c\",\"1\":\"d\"}\n",
        ),
        (
            ".m | pick([5, \"5\", 7, 1.0])",
            "{\"5\":\"a\",\"7\":\"b\",\"1.0\":\"c\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// A document sequence's alias and collection items match no key; a tagged quoted item is its tag.
#[test]
fn document_items_that_are_no_plain_scalar_8262() -> Result<()> {
    let doc = "x: &a 1\nk: a\n1: b\n2: c\n\"3\": d\nl: [*a, [1], !!int \"2\", \"3\"]\n";
    for (filter, expected) in [
        (
            "omit(.l)",
            "{\"x\":1,\"k\":\"a\",\"1\":\"b\",\"l\":[1,[1],2,\"3\"]}\n",
        ),
        ("pick(.l)", "{\"2\":\"c\",\"3\":\"d\"}\n"),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// The comment-keeping route skips a listed collection and reads an alias key as no match.
#[test]
fn the_comment_keeping_route_skips_what_matches_no_key_8262() -> Result<()> {
    for (doc, filter, expected) in [
        (
            "k: a # ck\n\"3\": d # c3\n",
            "pick([[\"x\"], \"k\", 3])",
            "k: a # ck\n",
        ),
        (
            "a: &x k # ca\n*x : v # cv\nb: 1 # cb\n",
            "omit([\"b\"])",
            "a: &x k # ca\n*x : v # cv\n",
        ),
    ] {
        let got = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}
