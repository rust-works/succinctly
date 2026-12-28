//! #9337: a `with` or `|=` body that holds a metadata write beside a write whose value reads the node.
//! The body was not run as stages of the filter, so the writes after the metadata write were dropped
//! (`-o=json`) or the filter was refused (YAML output). So was a position read after a metadata write
//! of a navigated node, and one in a metadata `|=`.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n";

#[rustfmt::skip]
const YAML: &[(&str, &str)] = &[
    ("with(.a; . style=\"\" | .m = key)", "a:\n  n: 1\n  o: {p: 2}\n  m: a\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; .n = 9 | . style=\"\" | .m = key)", "a:\n  n: 9\n  o: {p: 2}\n  m: a\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; . style=\"\" | .m = .n)", "a:\n  n: 1\n  o: {p: 2}\n  m: 1\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    (".a |= (. style=\"\" | .m = key)", "a:\n  n: 1\n  o: {p: 2}\n  m: a\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    (".a |= (. = .o | . style=\"\")", "a:\n  p: 2\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; . line_comment=\"x\" | .n |= key)", "a: {n: n, o: {p: 2}} # x\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; . style=\"\" | .m += key)", "a:\n  n: 1\n  o: {p: 2}\n  m: a\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; del(.n) | . style=\"\")", "a:\n  o: {p: 2}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; . style=\"\", .m = key)", "a:\n  n: 1\n  o: {p: 2}\n  m: a\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; .m = .n | . line_comment=\"x\" | .q = .m)", "a: {n: 1, o: {p: 2}, m: 1, q: 1} # x\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; .n line_comment = .o.p)", "a: {n: 1, # 2\n  o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; .n line_comment = (key, \"y\"))", "a: {n: 1, # a\n  o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; .n line_comment |= . + \"z\")", "a: {n: 1, # 1z\n  o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a.o; . style=\"\" | .k = (parent | .n))", "a: {n: 1, o: {p: 2, k: 1}}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.zz; . line_comment=\"x\" | .m = path)", "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\nzz:\n  m:\n    - zz\n"),
    ("with(.m[]; . line_comment = key)", "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1} # x\n  y: {n: 2} # y\n"),
    ("with(.m[]; .n line_comment = .n)", "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1, # 1\n}\n  y: {n: 2, # 2\n}\n"),
    ("with(.m[]; .n line_comment = (parent | keys | .[1]))", "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1, # y\n}\n  y: {n: 2, # y\n}\n"),
    ("with(.m[]; . style=\"\" | .k = key)", "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x:\n    n: 1\n    k: x\n  y:\n    n: 2\n    k: y\n"),
    ("with(.a; .o | . line_comment=\"x\" | .q = key)", "a: {n: 1, o: {p: 2, q: o} # x\n}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; select(.n == 1) | .n = 2 | . style=\"\")", "a:\n  n: 2\n  o: {p: 2}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.m[]; select(.n == 1) | .n line_comment=\"x\")", "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1, # x\n}\n  y: {n: 2}\n"),
    ("with(.m[]; select(key == \"y\") | . style=\"\" | . line_comment = key)", "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y:\n    n: 2\n"),
    ("with(.a; . style=\"\" | select(key == \"a\") | .m = 1)", "a:\n  n: 1\n  o: {p: 2}\n  m: 1\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; . style=\"\" | .o | .q = key)", "a:\n  n: 1\n  o: {p: 2, q: o}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    ("with(.a; . style=\"\" | .n)", "a:\n  n: 1\n  o: {p: 2}\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    (".a line_comment |= key", "a: {n: 1, o: {p: 2}} # a\nl: [3, 4]\nm:\n  x: {n: 1}\n  y: {n: 2}\n"),
    (".m[] line_comment |= key", "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1} # x\n  y: {n: 2} # y\n"),
    (".m[].n line_comment |= (parent | key)", "a: {n: 1, o: {p: 2}}\nl: [3, 4]\nm:\n  x: {n: 1, # x\n}\n  y: {n: 2, # y\n}\n"),
];

#[rustfmt::skip]
const JSON: &[(&str, &str)] = &[
    ("with(.a; . style=\"flow\" | .m = key)", "{\"a\":{\"n\":1,\"o\":{\"p\":2},\"m\":\"a\"},\"l\":[3,4],\"m\":{\"x\":{\"n\":1},\"y\":{\"n\":2}}}\n"),
    ("with(.a; .n = 9 | . style=\"flow\" | .m = key)", "{\"a\":{\"n\":9,\"o\":{\"p\":2},\"m\":\"a\"},\"l\":[3,4],\"m\":{\"x\":{\"n\":1},\"y\":{\"n\":2}}}\n"),
    ("with(.a; .n tag=\"!!str\" | .m = key)", "{\"a\":{\"n\":\"1\",\"o\":{\"p\":2},\"m\":\"a\"},\"l\":[3,4],\"m\":{\"x\":{\"n\":1},\"y\":{\"n\":2}}}\n"),
    (".a | . style=\"flow\" | .m = key", "{\"n\":1,\"o\":{\"p\":2},\"m\":\"a\"}\n"),
    (".a | . style=\"flow\" | [key, path]", "[\"a\",[\"a\"]]\n"),
    (".a | .n style=\"double\" | .n | key", "\"n\"\n"),
    (".a | . line_comment=\"x\" | parent | keys", "[\"a\",\"l\",\"m\"]\n"),
    (".l[] | . style=\"double\" | [., key]", "[3,0]\n[4,1]\n"),
    (".a | . style=\"flow\" | select(key == \"a\") | .m = 1", "{\"n\":1,\"o\":{\"p\":2},\"m\":1}\n"),
];

fn check(flags: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn a_body_with_a_metadata_write_keeps_its_other_writes_9337() -> Result<()> {
    check(&[], YAML)
}

#[test]
fn a_position_read_after_a_metadata_write_is_answered_9337() -> Result<()> {
    check(&["-o=json", "-I=0"], JSON)
}

/// What the rewrite does not state as stages is refused, and nothing is printed.
#[test]
fn a_body_that_is_no_chain_of_stages_stays_refused_9337() -> Result<()> {
    for filter in [
        "with(.a; . as $x | . style=\"\" | .m = $x.n)",
        "with(.a; del(.) | . style=\"\")",
        "with(.a; select(parent | .a) | . line_comment=\"x\")",
        "with(.m[]; . style=\"\" | .k = (parent | keys))",
        "with(.m[]; .[] line_comment = key)",
        ".a |= (.o | . style=\"\")",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(
            stderr.contains("only supported as a pipe stage"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
