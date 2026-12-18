//! #8262: yq's `omit` and `pick` on a mapping find a key by comparing key *nodes*
//! (`recursiveNodeEqual`): the same tag, then the same text. So `omit([0x0])` removes a plain
//! `0x0` key (an `!!int`) and keeps a quoted `"0x0"`, and `omit(["0x0"])` does the reverse.
//! Every row is a live yq v4.53.3 capture.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_stdin};

const JSON: &[&str] = &["-o=json", "-I0"];
const EA_JSON: &[&str] = &["ea", "-o=json", "-I0"];
const SPEC_JSON: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I0"];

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

/// A write ahead of the call in the same pipe, written back to the file.
#[test]
fn in_place_after_a_leading_write_8262() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    write!(file, "x: 0\nm: {{0x0: a, \"0x0\": b, 1: c, \"1\": d}}\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", ".x = 1 | .m |= omit([1])"])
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
        "x: 1\nm: {0x0: a, \"0x0\": b, \"1\": d}\n"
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

/// A non-list, empty, or mapping keys expression follows yq's `keysNode.Content` for both `omit`
/// and `pick` (matching yq v4.53.3), while scalar/alias `pick` targets and key errors still error.
#[test]
fn no_list_of_keys_is_unchanged_8262() -> Result<()> {
    let doc =
        "m: {0x0: a, \"0x0\": b, 1: c, k: d}\ns: [10, 20, 30]\nbase: &b {0x0: a, k: d}\nr: *b\n";
    for (filter, expected) in [
        (
            ".m | omit(\"k\")",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"k\":\"d\"}\n",
        ),
        (
            ".m | omit(empty)",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"k\":\"d\"}\n",
        ),
        (
            ".m | omit(\"k\")?",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"k\":\"d\"}\n",
        ),
        (
            ".m | omit(empty)?",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"k\":\"d\"}\n",
        ),
        (".m | pick(\"k\")", "{}\n"),
        (".m | pick(1)", "{}\n"),
        (".m | pick(null)", "{}\n"),
        (".m | pick({})", "{}\n"),
        (".m | pick(empty)", "{}\n"),
        (".m | pick(select(false))", "{}\n"),
        (".m | pick(\"k\")?", "{}\n"),
        (".m | pick(empty)?", "{}\n"),
        (
            ".m | pick({\"0x0\": 0x0})",
            "{\"0x0\":\"b\",\"0x0\":\"a\"}\n",
        ),
        (".s | pick(\"k\")", "[]\n"),
        (".s | pick(1)", "[]\n"),
        (".s | pick(null)", "[]\n"),
        (".s | pick(select(false))", "[]\n"),
        (".s | pick({\"0\": 1})", "[10,20]\n"),
        (
            ".m | pick([(\"k\" | . style = \"double\")])",
            "{\"k\":\"d\"}\n",
        ),
        (".m | pick([(\"k\" | . alias = \"x\")])", "{}\n"),
        (".base |= pick([0x0]) | .r", "{\"0x0\":\"a\"}\n"),
    ] {
        let got = run_yq_stdin(filter, doc, &["--jq-extensions", "-o=json", "-I0"])?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    for (filter, expected) in [
        (".m | omit(error(\"boom\"))", "Error: boom\n"),
        (".m | pick(error(\"boom\"))", "Error: boom\n"),
        (
            ".m | pick([(\"k\" | . style = \"bogus\")])",
            "Error: unknown style bogus\n",
        ),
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
    for filter in [".r | pick([0x0])", ".r |= pick([0x0])", "5 | pick(\"k\")"] {
        let (_, code) = run_yq_stdin(filter, doc, JSON)?;
        assert_ne!(code, 0, "{filter}");
    }
    for filter in [
        "[.m | omit(error(\"x\"))?] | .[]",
        "[.m | pick(error(\"x\"))?] | .[]",
    ] {
        let got = run_yq_stdin(filter, doc, &["--jq-extensions", "-o=json", "-I0"])?;
        assert_eq!(got, (String::new(), 0), "{filter}");
    }
    // jq mode keeps rejecting non-path `pick` strings and returns `null` for `pick(empty)`
    // (verified live against jq 1.7.1).
    let (_, code) = run_jq_stdin(".m | pick(\"k\")", "{\"m\":{\"k\":1}}", &["-c"])?;
    assert_ne!(code, 0, "jq pick(\"k\") must stay an error");
    let got = run_jq_stdin(".m | pick(empty)", "{\"m\":{\"k\":1}}", &["-c"])?;
    assert_eq!(got, ("null\n".to_string(), 0), "jq pick(empty)");
    Ok(())
}

/// Key lists computed from the document (slices, `keys`, `+`, `from_yaml`, `from_json`,
/// variable arrays, and `select`-filtered streams) preserve tag and spelling (#8262).
#[test]
fn computed_key_lists_preserve_tags_and_spellings_8262() -> Result<()> {
    let doc = "m: {true: v0, TRUE: v1, 0x0: a, \"0x0\": b, 1: c, \"1\": d, 1.0: f, k: v2}\n\
         l: [x, TRUE, 0x0, \"1\"]\n";
    for (filter, expected) in [
        (
            ".l[1:] as $k | .m | omit($k)",
            "{\"true\":\"v0\",\"0x0\":\"b\",\"1\":\"c\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".l[1:] as $k | .m | pick($k)",
            "{\"TRUE\":\"v1\",\"0x0\":\"a\",\"1\":\"d\"}\n",
        ),
        (
            ".l as $l | .m | omit($l[1:])",
            "{\"true\":\"v0\",\"0x0\":\"b\",\"1\":\"c\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".l as $l | .m | omit($l[-2:])",
            "{\"true\":\"v0\",\"TRUE\":\"v1\",\"0x0\":\"b\",\"1\":\"c\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".l as $l | .m | omit($l[:2])",
            "{\"true\":\"v0\",\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".l as $l | .m | omit($l[10:])",
            "{\"true\":\"v0\",\"TRUE\":\"v1\",\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".l as $l | .m | omit($l[0:0])",
            "{\"true\":\"v0\",\"TRUE\":\"v1\",\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".m | omit(keys | .[1:3])",
            "{\"true\":\"v0\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".m | omit(keys[1:3])",
            "{\"true\":\"v0\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".m | omit([keys[2]])",
            "{\"true\":\"v0\",\"TRUE\":\"v1\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".l[1] as $a | .l[2] as $b | .m | omit([$a, $b])",
            "{\"true\":\"v0\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".l[2] as $a | .m | omit([$a, \"k\"])",
            "{\"true\":\"v0\",\"TRUE\":\"v1\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"1.0\":\"f\"}\n",
        ),
        (
            ".l as $l | .m | omit($l + [\"k\"])",
            "{\"true\":\"v0\",\"0x0\":\"b\",\"1\":\"c\",\"1.0\":\"f\"}\n",
        ),
        (
            ".m | omit([0x0] + [\"k\"])",
            "{\"true\":\"v0\",\"TRUE\":\"v1\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"1.0\":\"f\"}\n",
        ),
        (
            ".m | omit(\"[0x0, \\\"1\\\"]\" | from_yaml)",
            "{\"true\":\"v0\",\"TRUE\":\"v1\",\"0x0\":\"b\",\"1\":\"c\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".m | omit(\"[1.0, 0]\" | from_json)",
            "{\"true\":\"v0\",\"TRUE\":\"v1\",\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"k\":\"v2\"}\n",
        ),
        (
            ".l as $l | .m | omit([$l[] | select(. != \"x\")])",
            "{\"true\":\"v0\",\"0x0\":\"b\",\"1\":\"c\",\"1.0\":\"f\",\"k\":\"v2\"}\n",
        ),
        (
            ".l as $l | .m | pick($l)",
            "{\"TRUE\":\"v1\",\"0x0\":\"a\",\"1\":\"d\"}\n",
        ),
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

/// Mappings rebuilt before `omit`/`pick` (`|=`, post-write, chained calls, constructed int keys,
/// and `--eval-all` / `ea`) keep each key's original tag and text (#8262).
#[test]
fn rebuilt_mappings_keep_key_tag_and_text_8262() -> Result<()> {
    let doc = "m: {0x0: a, \"0x0\": b, 1: c, \"1\": d}\nl: [x, 0x0, \"1\"]\n";
    for (filter, expected) in [
        (
            ".m |= omit([0x0])",
            "{\"m\":{\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\"},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".m |= omit([\"0x0\"])",
            "{\"m\":{\"0x0\":\"a\",\"1\":\"c\",\"1\":\"d\"},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".m |= pick([0x0])",
            "{\"m\":{\"0x0\":\"a\"},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".m |= pick([\"0x0\"])",
            "{\"m\":{\"0x0\":\"b\"},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".x = 1 | .m | omit([0x0])",
            "{\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\"}\n",
        ),
        (
            ".m.z = 9 | .m | omit([0x0])",
            "{\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"z\":9}\n",
        ),
        (
            ".m |= (.z = 9 | omit([0x0]))",
            "{\"m\":{\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"z\":9},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".m |= (omit([0x0]) | omit([\"0x0\"]))",
            "{\"m\":{\"1\":\"c\",\"1\":\"d\"},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".m |= (pick([0x0, \"0x0\"]) | omit([0x0]))",
            "{\"m\":{\"0x0\":\"b\"},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".m |= omit(keys | .[0:1])",
            "{\"m\":{\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\"},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".l[1:] as $k | .m |= omit($k)",
            "{\"m\":{\"0x0\":\"b\",\"1\":\"c\"},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".l[1:] as $k | .m |= pick($k)",
            "{\"m\":{\"0x0\":\"a\",\"1\":\"d\"},\"l\":[\"x\",0,\"1\"]}\n",
        ),
        (
            ".x = 1 | {0: \"a\", \"1\": \"b\"} | omit([0])",
            "{\"1\":\"b\"}\n",
        ),
        (
            ".m[2] = \"e\" | .m | omit([2])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\"}\n",
        ),
        (
            ".m[2] = \"e\" | .m | omit([\"2\"])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"2\":\"e\"}\n",
        ),
        (
            ".m |= (. + {2: \"e\"}) | .m | omit([2])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\"}\n",
        ),
        (
            ".m |= (. + {2: \"e\"}) | .m | omit([\"2\"])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"2\":\"e\"}\n",
        ),
        (
            ".m += {2: \"e\"} | .m | omit([2])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\"}\n",
        ),
        (
            ".m += {2: \"e\"} | .m | omit([\"2\"])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"2\":\"e\"}\n",
        ),
        (
            ".m += {2: \"e\"} | .m | omit([0x0])",
            "{\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"2\":\"e\"}\n",
        ),
        (
            ".m *= {2: \"e\"} | .m | omit([2])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\"}\n",
        ),
        (
            ".m *= {2: \"e\"} | .m | omit([\"2\"])",
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"2\":\"e\"}\n",
        ),
        (
            ".m *= {2: \"e\"} | .m | omit([0x0])",
            "{\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"2\":\"e\"}\n",
        ),
        (
            ".m += {0x0: \"over\"} | .m | omit([0x0])",
            "{\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }

    let doc_left_add = "m: {0x0: a, k: b}\n";
    for (filter, expected) in [
        (
            ".m |= ({2: \"e\"} + .) | .m | omit([0x0])",
            "{\"2\":\"e\",\"k\":\"b\"}\n",
        ),
        (
            ".m |= ({2: \"e\"} + .) | .m | omit([\"0x0\"])",
            "{\"2\":\"e\",\"0x0\":\"a\",\"k\":\"b\"}\n",
        ),
        (
            ".m |= ({2: \"e\"} + .) | .m | omit([2])",
            "{\"0x0\":\"a\",\"k\":\"b\"}\n",
        ),
        (
            ".m |= ({2: \"e\"} + .) | .m | omit([\"2\"])",
            "{\"2\":\"e\",\"0x0\":\"a\",\"k\":\"b\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, doc_left_add, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }

    for (del_doc, filter, expected) in [
        (
            "m: {1: c, k: 2}\n",
            ".m | del(.[1]) | omit([1])",
            "{\"k\":2}\n",
        ),
        (
            "m: {1: c, k: 2}\n",
            ".m | del(.[1]) | omit([\"1\"])",
            "{\"1\":\"c\",\"k\":2}\n",
        ),
        (
            "m: {0x0: a, k: 2}\n",
            ".m | del(.[\"0x0\"]) | omit([0x0])",
            "{\"k\":2}\n",
        ),
        (
            "m: {0x0: a, k: 2}\n",
            ".m | del(.[\"0x0\"]) | omit([\"0x0\"])",
            "{\"0x0\":\"a\",\"k\":2}\n",
        ),
        (
            "m: {1: c, \"1\": d}\n",
            ".m | del(.[\"1\"]) | omit([1])",
            "{}\n",
        ),
        (
            "m: {\"1\": d, 1: c}\n",
            ".m | del(.[\"1\"]) | omit([1])",
            "{\"1\":\"d\"}\n",
        ),
        (
            "m: {\"1\": d, 1: c}\n",
            ".m | del(.[\"1\"]) | omit([\"1\"])",
            "{\"1\":\"c\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, del_doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{del_doc} | {filter}");
    }

    let ea_docs = "m: {0x0: a, \"0x0\": b, k: c}\n---\nm: {0x0: d, \"0x0\": e, k: f}\n";
    for (filter, expected) in [
        (
            ".m | omit([0x0])",
            "{\"0x0\":\"b\",\"k\":\"c\"}\n{\"0x0\":\"e\",\"k\":\"f\"}\n",
        ),
        (".m | pick([0x0])", "{\"0x0\":\"a\"}\n{\"0x0\":\"d\"}\n"),
        (
            ".m | omit([(keys | .[0])])",
            "{\"0x0\":\"b\",\"k\":\"c\"}\n{\"0x0\":\"e\",\"k\":\"f\"}\n",
        ),
        (
            ".m | pick([(keys | .[0])])",
            "{\"0x0\":\"a\"}\n{\"0x0\":\"d\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, ea_docs, EA_JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "ea {filter}");
    }
    Ok(())
}

/// Some shapes still match a key by its text alone, as before this issue, among them a literal
/// mapping at the head of the pipe and `|=` under `ea` over two or more documents, where yq
/// v4.53.3 answers `{"1":"b"}`, the whole mapping, and `0x0: a` removed from each document.
/// Pinned so that closing a gap is seen (#9146).
#[test]
fn some_rebuilt_mappings_still_match_by_text_8262() -> Result<()> {
    for (filter, expected) in [
        (
            "{0: \"a\", \"1\": \"b\"} | omit([0])",
            "{\"0\":\"a\",\"1\":\"b\"}\n",
        ),
        (
            "{0: \"a\", \"1\": \"b\"} | omit([\"0\"])",
            "{\"1\":\"b\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, "x: 1\n", JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    // Also a mapping bound to a variable after a write, rebuilt by `to_entries`/`from_entries` or
    // a construction, or written to after it was navigated to. yq omits `1: c` in each.
    let doc = "x: 0\nm: {0x0: a, \"0x0\": b, 1: c, \"1\": d}\n";
    let all = "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\"}\n";
    for filter in [
        ".x = 1 | .m as $v | $v | omit([1])",
        ".m | to_entries | from_entries | omit([1])",
        "{\"q\": .m} | .q | omit([1])",
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (all.to_string(), 0), "{filter}");
    }
    let got = run_yq_stdin(".m | .x = 1 | omit([1])", doc, JSON)?;
    let with_x = "{\"0x0\":\"a\",\"0x0\":\"b\",\"1\":\"c\",\"1\":\"d\",\"x\":1}\n";
    assert_eq!(got, (with_x.to_string(), 0));
    let docs = "m: {0x0: a, \"0x0\": b, k: c}\n---\nm: {0x0: d, \"0x0\": e, k: f}\n";
    let got = run_yq_stdin(".m |= omit([0x0])", docs, EA_JSON)?;
    let whole = concat!(
        "{\"m\":{\"0x0\":\"a\",\"0x0\":\"b\",\"k\":\"c\"}}\n",
        "{\"m\":{\"0x0\":\"d\",\"0x0\":\"e\",\"k\":\"f\"}}\n",
    );
    assert_eq!(got, (whole.to_string(), 0));
    Ok(())
}

/// Mappings with `<<` merge keys (plain and quoted, default and `--yaml-fix-merge-anchor-to-spec`),
/// alias keys, collection keys, and uncertain custom-tagged keys match yq v4.53.3 (#8262).
#[test]
fn merge_alias_collection_and_custom_keys_8262() -> Result<()> {
    let merge_doc = "base: &b\n  k: 1\nm:\n  <<: *b\n  0x0: a\n  \"0x0\": b\n  z: 2\n";
    for (filter, flags, expected) in [
        (
            ".m | omit([\"<<\"])",
            JSON,
            "{\"k\":1,\"0x0\":\"b\",\"z\":2}\n",
        ),
        (".m | pick([\"<<\"])", JSON, "{}\n"),
        (
            ".m | omit([0x0])",
            JSON,
            "{\"k\":1,\"0x0\":\"b\",\"z\":2}\n",
        ),
        (
            ".m | omit([\"0x0\"])",
            JSON,
            "{\"k\":1,\"0x0\":\"a\",\"z\":2}\n",
        ),
        (".m | omit(keys)", JSON, "{}\n"),
        (".m | pick(keys)", JSON, "{\"k\":1,\"0x0\":\"b\",\"z\":2}\n"),
        (
            ".m | omit(keys | .[0:1])",
            JSON,
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"z\":2}\n",
        ),
        (
            ".m | omit([0x0])",
            SPEC_JSON,
            "{\"k\":1,\"0x0\":\"b\",\"z\":2}\n",
        ),
        (
            ".m | omit([\"z\"])",
            SPEC_JSON,
            "{\"k\":1,\"0x0\":\"a\",\"0x0\":\"b\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, merge_doc, flags)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter} {flags:?}");
    }

    // Quoted `<<` is tagged `!!str`, so `omit(["<<"])` removes it and `pick(["<<"])` keeps it.
    let quoted_merge = "b: &b {x: 1}\nn:\n  \"<<\": *b\n  0x0: a\n  \"0x0\": b\n  c: 2\n";
    for (filter, flags, expected) in [
        (".n | omit([\"c\"])", JSON, "{\"x\":1,\"0x0\":\"b\"}\n"),
        (
            ".n | omit([0x0])",
            JSON,
            "{\"x\":1,\"0x0\":\"b\",\"c\":2}\n",
        ),
        (
            ".n | omit([\"0x0\"])",
            JSON,
            "{\"x\":1,\"0x0\":\"a\",\"c\":2}\n",
        ),
        (
            ".n | omit([\"<<\"])",
            JSON,
            "{\"0x0\":\"a\",\"0x0\":\"b\",\"c\":2}\n",
        ),
        (".n | pick([\"<<\"])", JSON, "{\"x\":1}\n"),
        (
            ".n | omit([\"c\"])",
            SPEC_JSON,
            "{\"<<\":{\"x\":1},\"0x0\":\"a\",\"0x0\":\"b\"}\n",
        ),
        (
            ".n | omit([0x0])",
            SPEC_JSON,
            "{\"<<\":{\"x\":1},\"0x0\":\"b\",\"c\":2}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, quoted_merge, flags)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter} {flags:?}");
    }

    // Alias keys never match any listed key (not even another reference to the same anchor).
    let alias_doc = "a: &ak k\nm:\n  *ak : va\n  k: vb\n  0x0: vc\n";
    for (filter, expected) in [
        (".m | omit([\"k\"])", "{\"k\":\"va\",\"0x0\":\"vc\"}\n"),
        (".m | pick([\"k\"])", "{\"k\":\"vb\"}\n"),
        (
            ".a as $x | .m | omit([$x])",
            "{\"k\":\"va\",\"0x0\":\"vc\"}\n",
        ),
        (".m | omit([0x0])", "{\"k\":\"va\",\"k\":\"vb\"}\n"),
    ] {
        let got = run_yq_stdin(filter, alias_doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }

    // Collection keys match recursively by tag and text (`recursiveNodeEqual`).
    let coll_doc =
        "m:\n  ? [1, 0x0]\n  : v1\n  ? [1, \"0x0\"]\n  : v2\n  ? {a: 1}\n  : v3\n  k: v4\n";
    for (filter, expected) in [
        (
            ".m | omit([[1, 0x0]])",
            "{\"\":\"v2\",\"\":\"v3\",\"k\":\"v4\"}\n",
        ),
        (
            ".m | omit([[1, \"0x0\"]])",
            "{\"\":\"v1\",\"\":\"v3\",\"k\":\"v4\"}\n",
        ),
        (
            ".m | omit([{\"a\": 1}])",
            "{\"\":\"v1\",\"\":\"v2\",\"k\":\"v4\"}\n",
        ),
        (
            ".m | pick([[1, 0x0], \"k\"])",
            "{\"\":\"v1\",\"k\":\"v4\"}\n",
        ),
        (".m | pick([{\"a\": 1}])", "{\"\":\"v3\"}\n"),
    ] {
        let got = run_yq_stdin(filter, coll_doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }

    // Uncertain custom-tagged keys follow yq's `guessTagFromCustomType` YAML re-parse.
    let custom_doc = "m:\n  !foo \"a: b\": v1\n  !foo \"# c\": v2\n  !foo \"[1]\": v3\n  \
                      !foo \"\": v4\n  !foo \" 1 \": v5\n  !foo \"\\\"1\\\"\": v6\n  \
                      !foo \"*x\": v7\n  k: v8\n";
    for (filter, expected) in [
        (
            ".m | omit([null])",
            "{\"a: b\":\"v1\",\"[1]\":\"v3\",\"\":\"v4\",\" 1 \":\"v5\",\"\\\"1\\\"\":\"v6\",\"*x\":\"v7\",\"k\":\"v8\"}\n",
        ),
        (".m | pick([null])", "{}\n"),
        (
            ".m | omit([\"\\\"1\\\"\"])",
            "{\"a: b\":\"v1\",\"# c\":\"v2\",\"[1]\":\"v3\",\"\":\"v4\",\" 1 \":\"v5\",\"*x\":\"v7\",\"k\":\"v8\"}\n",
        ),
        (
            ".m | omit([\" 1 \", \"\", \"*x\"])",
            "{\"a: b\":\"v1\",\"# c\":\"v2\",\"[1]\":\"v3\",\"\":\"v4\",\" 1 \":\"v5\",\"\\\"1\\\"\":\"v6\",\"*x\":\"v7\",\"k\":\"v8\"}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, custom_doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}
