//! #10254: yq reads the steps written after `del(X)` as part of what it deletes, so `del(X).k`
//! is `del((X).k)`; here it replaced the document with `.k` of the result, and `-i` wrote that.
//! Every expected output is a live yq v4.53.3 capture.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("del(.m).a", "m: {b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m) .a", "m: {b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m).b.c", "m: {a: 1, b: {d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m)[\"a\"]", "m: {b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m).\"a\"", "m: {b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m).a?", "m: {b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m).a.z", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.zz).a", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.zz)[0]", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.s)[0]", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 2}, 3]\n"),
    ("del(.s) [0]", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 2}, 3]\n"),
    ("del(.s).[0]", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 2}, 3]\n"),
    ("del(.s)[-1]", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}]\n"),
    ("del(.s)[0]?", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 2}, 3]\n"),
    ("del(.s)[0].a", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{}, {a: 2}, 3]\n"),
    ("del(.s)[]", "m: {a: 1, b: {c: 2, d: 3}}\ns: []\n"),
    ("del(.s)[].a", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{}, {}, 3]\n"),
    ("del(.s)[0:1]", "m: {a: 1, b: {c: 2, d: 3}}\n"),
    ("del(.s)[1:]", "m: {a: 1, b: {c: 2, d: 3}}\n"),
    ("del(.s)[.m.a]", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 1}, 3]\n"),
    ("del(.m).*", "m: {}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m).b.*", "m: {a: 1, b: {}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m).[]", "m: {}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m)[].c", "m: {a: 1, b: {d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m).b[]", "m: {a: 1, b: {}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m, .s)[0]", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 2}, 3]\n"),
    ("del(.m | .b).c", "m: {a: 1, b: {d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m // .s).a", "m: {b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m + .m).a", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m | select(.a == 1)).a", "m: {b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(select(.m.a == 1)).m", "s: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.s[]).a", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{}, {}, 3]\n"),
    ("del(.).m", "s: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.)[0]", "m: {a: 1, b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    (".m |= del(.).a", "m: {b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    (".m |= del(.b).c", "m: {a: 1, b: {d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m).a | .m", "{b: {c: 2, d: 3}}\n"),
    ("[del(.m).a]", "- m: {b: {c: 2, d: 3}}\n  s: [{a: 1}, {a: 2}, 3]\n"),
    ("del(.m).a | del(.s)[0]", "m: {b: {c: 2, d: 3}}\ns: [{a: 2}, 3]\n"),
    ("(del(.m)).a", "null\n"),
];

#[test]
fn a_step_after_del_is_part_of_what_it_deletes_10254() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn a_step_after_del_reaches_an_anchored_node_10254() -> Result<()> {
    let doc = "# h\na: &x {k: 1, j: 2} # c\nb: *x\n";
    for filter in ["del(.b).k", "del(.b)[\"k\"]"] {
        let (stdout, _, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            ("# h\na: &x {j: 2} # c\nb: *x\n", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn in_place_keeps_the_rest_of_the_file_10254() -> Result<()> {
    let dir = TempDir::new()?;
    let file = dir.path().join("d.yaml");
    std::fs::write(&file, DOC)?;
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", "del(.m).a"])
        .arg(&file)
        .status()?;
    assert!(status.success());
    assert_eq!(
        std::fs::read_to_string(&file)?,
        "m: {b: {c: 2, d: 3}}\ns: [{a: 1}, {a: 2}, 3]\n"
    );
    Ok(())
}

/// yq refuses each of these too.
#[test]
fn a_suffix_yq_refuses_is_refused_10254() -> Result<()> {
    for filter in ["del(.m) . a", "del(.m) . [0]", "del(.m)?.a"] {
        let (stdout, _, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

#[test]
fn jq_mode_still_pipes_the_result_10254() -> Result<()> {
    let (stdout, code) = run_jq_stdin("del(.m).a", "{\"m\":{\"a\":1,\"b\":2}}", &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("null\n", 0));
    Ok(())
}
