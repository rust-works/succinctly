//! #9363: a computed key over `//` or `as` walked a detached copy of what the target yields, so
//! climbing two or more levels printed nothing and succeeded: `(.m.aa // .m.ab)[.r] | parent(2)`.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "m:\n  aa: &x {n: 1, a1: 2} # aa line\n  ab: {n: 3, a1: 4}\nr: n\nf: false\nl: [{n: 5}, {n: 6}]\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("(.m.aa // .m.ab)[.r] | parent(2) | path", "[\"m\"]\n"),
    ("(.m.aa // .m.ab)[.r] | parent | parent | path", "[\"m\"]\n"),
    ("(.m.aa // .m.ab)[.r] | parent(2) | key", "\"m\"\n"),
    ("(.m.aa // .m.ab)[.r] | [parent(2) | path]", "[[\"m\"]]\n"),
    ("[(.m.aa // .m.ab)[.r] | parent(2)] | length", "1\n"),
    ("(.zz // .m.ab)[.r] | parent(2) | path", "[\"m\"]\n"),
    ("(.f // .m.ab)[\"n\"] | parent(2) | path", "[\"m\"]\n"),
    ("((.m.aa // .m.ab))[.r] | parent(2) | path", "[\"m\"]\n"),
    ("(.m.aa // .m.ab | .)[.r] | parent(2) | path", "[\"m\"]\n"),
    ("(.m.aa // .m.ab, .m.ab)[.r] | parent(2) | path", "[\"m\"]\n[\"m\"]\n"),
    ("(.l[] // .m.ab)[.r] | parent(2) | path", "[\"l\"]\n[\"l\"]\n"),
    (".m | (.aa // .ab)[.n] | parent(2) | path", "[\"m\"]\n[\"m\"]\n"),
    ("(.m.aa as $v | $v)[.r] | parent(2) | path", "[\"m\"]\n"),
    ("(.m.aa as $v | $v)[.r] | parent(2) | keys", "[\"aa\",\"ab\"]\n"),
    ("(.m[] as $v | $v)[.r] | parent(2) | key", "\"m\"\n\"m\"\n"),
    ("(.m | .aa as $v | $v)[.r] | parent(2) | path", "[\"m\"]\n"),
    // The nodes keep what only a document node has.
    ("(.m.aa // .m.ab)[.r] | parent | anchor", "\"x\"\n"),
    ("(.m.aa // .m.ab)[.r] | parent | line_comment", "\"aa line\"\n"),
    ("(.m.aa // .m.ab)[.r] | line", "2\n"),
    // A built value is still a root of its own.
    ("(.f // {\"n\": 9})[.r] | parent | path", "[]\n"),
    ("(.m.zz // {\"n\": 9})[.r] | parent(2) | path", ""),
];

#[test]
fn a_computed_key_over_alternative_or_as_keeps_the_nodes_position_9363() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DOC, &["-o", "json", "-I", "0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn an_error_from_the_target_is_still_raised_9363() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.m.zz // error(\"e\"))[.r] | parent(2) | path",
        DOC,
        &["-o", "json", "-I", "0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert!(stderr.contains("Error: e"), "{stderr}");
    Ok(())
}
