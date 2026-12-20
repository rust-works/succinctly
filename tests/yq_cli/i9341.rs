//! #9341: after a computed key over a comma, `parent` followed by a stage that reads no position
//! printed nothing and succeeded: `(.m.aa, .m.ab)[.r] | parent | keys`. Every expected output was
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "m: {aa: {n: 1, a1: 2}, ab: {n: 3, a1: 4}}\nr: n\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("(.m.aa, .m.ab)[.r] | parent | keys", "[\"n\",\"a1\"]\n[\"n\",\"a1\"]\n"),
    ("((.m.aa, .m.ab)[.r] | parent) | keys", "[\"n\",\"a1\"]\n[\"n\",\"a1\"]\n"),
    ("(.m.aa, .m.ab)[.r] | parent | . | keys", "[\"n\",\"a1\"]\n[\"n\",\"a1\"]\n"),
    ("(.m.aa, .m.ab)[.r] | parent(1) | keys", "[\"n\",\"a1\"]\n[\"n\",\"a1\"]\n"),
    ("(.m.aa, .m.ab)[.r] | parent | parent | keys", "[\"aa\",\"ab\"]\n[\"aa\",\"ab\"]\n"),
    ("(.m.aa, .m.ab)[.r] | parent | .a1 | type", "\"!!int\"\n\"!!int\"\n"),
    ("(.m.aa, .m.ab)[.r] | parent | length", "2\n2\n"),
    ("(.m.aa, .m.ab)[.r] | parent | tag", "\"!!map\"\n\"!!map\"\n"),
    ("(.m.aa, .m.ab)[.r] | parent | style", "\"flow\"\n\"flow\"\n"),
    ("(.m.aa, .m.ab)[.r] | parent | has(\"n\")", "true\ntrue\n"),
    ("(.m.aa, .m.ab)[.r] | parent | sort_keys(.)", "{\"a1\":2,\"n\":1}\n{\"a1\":4,\"n\":3}\n"),
    ("(.m.aa, .m.ab)[.r] | parent | select(true) | keys", "[\"n\",\"a1\"]\n[\"n\",\"a1\"]\n"),
    ("[(.m.aa, .m.ab)[.r] | parent | keys]", "[[\"n\",\"a1\"],[\"n\",\"a1\"]]\n"),
    ("(.m.aa, .m.ab)[(\"n\", \"a1\")] | parent | length", "2\n2\n2\n2\n"),
    // The walk would detach a `//` or `as` target, so these stay off it.
    ("(.m.aa // .m.ab)[.r] | parent(2) | keys", "[\"aa\",\"ab\"]\n"),
    ("(.m.aa // .m.ab)[.r] | parent | parent | keys", "[\"aa\",\"ab\"]\n"),
    ("(.zz // .m.ab)[.r] | parent(2) | keys", "[\"aa\",\"ab\"]\n"),
    ("(.m | .aa // .ab)[.r] | parent(2) | keys", "[\"aa\",\"ab\"]\n"),
    ("(.m.aa as $v | $v)[.r] | parent(2) | keys", "[\"aa\",\"ab\"]\n"),
    ("(.m.aa // .m.ab)[.r] | parent | keys", "[\"n\",\"a1\"]\n"),
    ("(.m.aa // .m.ab)[.r] | parent(1) | keys", "[\"n\",\"a1\"]\n"),
    ("(.m.aa // .m.ab).n | parent(2) | keys", "[\"aa\",\"ab\"]\n"),
];

const MARKED: &str = "m:\n  aa: &q {n: 1, a1: 2}\n  ab:\n    n: 3\n    a1: 4\nr: n\n";

/// (filter, stdout), over a document with an anchor and lines to lose.
#[rustfmt::skip]
const MARKED_ROWS: &[(&str, &str)] = &[
    ("(.m.aa // .m.ab)[.r] | parent | line", "2\n"),
    ("(.m.aa // .m.ab)[.r] | parent | anchor", "\"q\"\n"),
    ("(.m.aa // .m.ab)[.r] | parent | .a1 | line", "2\n"),
    ("(.m.aa as $v | $v)[.r] | parent | anchor", "\"q\"\n"),
    ("(.m.aa, .m.ab)[.r] | parent | anchor", "\"q\"\n\"\"\n"),
    ("(.m.aa, .m.ab)[.r] | parent | line | . + 1", "3\n5\n"),
];

/// A plain key keeps the route that carries the key's own quoting.
#[test]
fn parent_after_a_plain_key_keeps_its_key_quoting_9341() -> Result<()> {
    let input = "m:\n  aa: {\"n\": 1, a1: 2}\n";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".m.aa.n | parent | keys", input, &[])?;
    assert_eq!((stdout.as_str(), code), ("- \"n\"\n- a1\n", 0), "{stderr}");
    Ok(())
}

#[test]
fn parent_after_a_computed_key_keeps_the_node_metadata_9341() -> Result<()> {
    for (filter, expected) in MARKED_ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, MARKED, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn parent_after_a_computed_key_over_a_comma_keeps_its_position_9341() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
