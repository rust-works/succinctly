//! `pick`, `pivot`, `shuffle`, `to_number` and `from_unix` of an alias node in a write (#8519).
//!
//! yq reads the alias node, which has no tag, and refuses it. Every answer is yq v4.53.3's; its
//! messages also name the node's path (`(b)`, `[b]`, `path t`), which is empty here.

use crate::{run_yq_file, run_yq_stdin_with_stderr};
use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

const DOC: &str = "a: &x [1, 2, 3]\nb: *x\no: &o {p: 1, k: *x}\nq: *o\nw: &w \"12\"\nt: *w\nm: {k: *x, l: [*x, 3]}\nc: z\ni: 5\n";

const JSON: &[&str] = &["-o=json", "-I=0"];

const PICK: &str = "Error: cannot pick indices from type  ()";
const PIVOT: &str = "Error: cannot pivot node of type ";
const SHUFFLE: &str = "Error: node at path [] is not an array (it's a )";
const NUMBER: &str = "Error: cannot convert node at path  of tag  to number";
const UNIX: &str = "Error: from_unix only works on numbers, found  instead";

#[test]
fn an_alias_node_is_refused_in_a_write_8519() -> Result<()> {
    for (filter, want) in [
        (".c = (.b | pick([0]))", PICK),
        (".c = (.b | pick(select(false)))", PICK),
        (r#".c = (.b | pick(error("boom")))"#, "Error: boom"),
        (r#".c = (.q | pick(["p"]))"#, PICK),
        (".c = [.m.l[] | pick([0])]", PICK),
        (".i += (.b | pick([0]))", PICK),
        (".m |= (.k | pick([0]))", PICK),
        ("with(.m; .z = (.k | pick([0])))", PICK),
        (".b as $v | .c = ($v | pick([0]))", PICK),
        (".i = 1 | .c = (.b | pick([0]))", PICK),
        (".c = (.b | pivot)", PIVOT),
        (".b |= pivot", PIVOT),
        (".b as $v | .c = ($v | pivot)", PIVOT),
        (".c = (.b | shuffle)", SHUFFLE),
        (".b |= shuffle", SHUFFLE),
        (".c = (.t | to_number)", NUMBER),
        (".c = (.b | to_number)", NUMBER),
        (".t |= to_number", NUMBER),
        (".t as $v | .c = ($v | to_number)", NUMBER),
        (".i += (.t | to_number)", NUMBER),
        (".c = (.t | from_unix)", UNIX),
        (".t |= from_unix", UNIX),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let got = (out.as_str(), err.lines().next().unwrap_or(""), code);
        assert_eq!(got, ("", want, 1), "{filter}");
    }
    Ok(())
}

/// Recorded in `limitations.md`: a stage that reads after a write runs on the written document,
/// where `pick` of an alias has its older message.
#[test]
fn pick_after_a_write_keeps_its_older_message_8519() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(".i = 1 | .b | pick([0])", DOC, JSON)?;
    let got = (out.as_str(), err.lines().next().unwrap_or(""), code);
    let want = "Error: pick: input must be an object or array";
    assert_eq!(got, ("", want, 1));
    Ok(())
}

/// Nodes that are no alias, and positions a write rebound, are read as before.
#[test]
fn a_node_that_is_no_alias_is_read_8519() -> Result<()> {
    for (filter, want) in [
        (".c = (.a | pick([0])) | .c", "[1]"),
        (r#".c = (.o | pick(["p"])) | .c"#, r#"{"p":1}"#),
        (".c = (.o | pick([.k | kind])) | .c", "{}"),
        (".c = (.a | pick([.[0] | length])) | .c", "[2]"),
        (".c = (.b[1:] | pick([0])) | .c", "[]"),
        (".b = [7, 8] | .c = (.b | pick([0])) | .c", "[7]"),
        (".b = [7, 8] | .b | pick([0])", "[7]"),
        (".c = (select(false) | .b | pivot) | .c", r#""z""#),
        (".c = (.a | shuffle | length) | .c", "3"),
        (".c = (.w | to_number) | .c", "12"),
        (".w |= to_number | .t", "12"),
        (r#".t = "7" | .c = (.t | to_number) | .c"#, "7"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let got = (out.trim_end(), err.as_str(), code);
        assert_eq!(got, (want, "", 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_refused_write_leaves_the_file_8519() -> Result<()> {
    for filter in [".c = (.b | pick([0]))", ".t |= to_number"] {
        let mut file = NamedTempFile::new()?;
        file.write_all(DOC.as_bytes())?;
        let (out, code) = run_yq_file(filter, file.path().to_str().unwrap(), &["-i"])?;
        let after = std::fs::read_to_string(file.path())?;
        assert_eq!(
            (out.as_str(), code, after.as_str()),
            ("", 1, DOC),
            "{filter}"
        );
    }
    Ok(())
}

const PORTS: &str = "web: {port: &p \"80\"}\napi: {port: *p}\n";
const PAIR: &str = "w: &w \"12\"\nt: *w\n";

/// yq's `select` compares the alias's name, so it does not pass the alias on to `to_number`.
#[test]
fn a_select_that_yq_does_not_pass_does_not_raise_8519() -> Result<()> {
    for (doc, filter, want) in [
        (
            PORTS,
            r#".[].port |= (select(. == "80") | to_number)"#,
            r#"{"web":{"port":80},"api":{"port":80}}"#,
        ),
        (
            PORTS,
            r#".. |= (select(. == "80") | to_number)"#,
            r#"{"web":{"port":80},"api":{"port":80}}"#,
        ),
        (
            PORTS,
            r#"with(.[]; .port |= (select(. == "80") | to_number))"#,
            r#"{"web":{"port":80},"api":{"port":80}}"#,
        ),
        (
            PORTS,
            r#"(.[].port | select(. == "80")) |= to_number"#,
            r#"{"web":{"port":80},"api":{"port":80}}"#,
        ),
        (
            PORTS,
            r#"(.. | select(tag == "!!str")) |= to_number"#,
            r#"{"web":{"port":80},"api":{"port":80}}"#,
        ),
        (
            PAIR,
            r#".[] |= (select(. == "12") | to_number)"#,
            r#"{"w":12,"t":12}"#,
        ),
        (
            PAIR,
            r#"(.w, .t) |= (select(. == "12") | to_number)"#,
            r#"{"w":12,"t":12}"#,
        ),
        (
            PAIR,
            r#".[] |= (select(. == "1*") | to_number)"#,
            r#"{"w":12,"t":12}"#,
        ),
        (
            PAIR,
            r#".[] |= (select(. == 12 or . == "12") | to_number)"#,
            r#"{"w":12,"t":12}"#,
        ),
        (
            PAIR,
            r#".[] |= (select(test("^[0-9]+$")) | to_number)"#,
            r#"{"w":12,"t":12}"#,
        ),
        (
            PAIR,
            r#"with(.[]; select(. == "12") | . = to_number)"#,
            r#"{"w":12,"t":12}"#,
        ),
        (
            PAIR,
            r#".[] |= (select(tag == "!!str") | to_number)"#,
            r#"{"w":12,"t":12}"#,
        ),
        (
            PAIR,
            r#".[] |= (select(kind == "scalar") | to_number)"#,
            r#"{"w":12,"t":12}"#,
        ),
        (
            PAIR,
            ".[] |= (select(length == 2) | to_number)",
            r#"{"w":12,"t":12}"#,
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, JSON)?;
        let got = (out.trim_end(), err.as_str(), code);
        assert_eq!(got, (want, "", 0), "{filter}");
    }
    Ok(())
}

/// A condition on what an alias node itself answers passes it on, and `to_number` raises.
#[test]
fn a_select_on_the_alias_node_passes_it_on_8519() -> Result<()> {
    for filter in [
        r#".t |= (select(kind == "alias") | to_number)"#,
        ".t |= (select((tag | length) == 0) | to_number)",
        r#".c = (.t | select(kind == "alias") | to_number)"#,
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, PAIR, JSON)?;
        let got = (out.as_str(), err.lines().next().unwrap_or(""), code);
        assert_eq!(got, ("", NUMBER, 1), "{filter}");
    }
    Ok(())
}

/// `keys` and `sort` raise behind any condition, as they did before `pick` and the others joined.
#[test]
fn keys_and_sort_raise_behind_a_comparison_8519() -> Result<()> {
    for (filter, want) in [
        (
            ".c = (.b | select(.[0] == 1) | keys)",
            "Error: cannot get keys of , keys only works for maps and arrays",
        ),
        (
            ".c = (.b | select(.[0] == 1) | sort)",
            "Error: node at path [] is not an array or map (it's a )",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let got = (out.as_str(), err.lines().next().unwrap_or(""), code);
        assert_eq!(got, ("", want, 1), "{filter}");
    }
    Ok(())
}

/// Recorded in `limitations.md`: yq takes an alias of a `null` as true and writes `null`, and
/// raises for the plain `null`.
#[test]
fn an_alternative_keeps_the_anchors_value_8519() -> Result<()> {
    let doc = "a: &x [1]\nb: *x\nn: &n\nu: *n\n";
    for left in [".u", ".n"] {
        let filter = format!(".c = ({left} // (.b | pick([0]))) | .c");
        let (out, err, code) = run_yq_stdin_with_stderr(&filter, doc, JSON)?;
        let got = (out.trim_end(), err.as_str(), code);
        assert_eq!(got, ("[1]", "", 0), "{filter}");
    }
    Ok(())
}
