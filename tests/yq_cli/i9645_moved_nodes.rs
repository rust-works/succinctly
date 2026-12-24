//! #9645: a write that selects by `line` or `column` among nodes an earlier stage moved, copied or
//! rebuilt. Each position read as `0`, so `select(line < 3)` took every one of them.

use anyhow::Result;

use crate::{run_yq_file, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `a`'s items are on lines 2, 3, 5 and 7, `b`'s on 9 and 10, and `m`'s members on 12 and 14.
const DOC: &str = "a:\n  - 3\n  - 1\n\n  - 2\n\n  - 2\nb:\n  - x: 2\n  - x: 1\nm:\n  p: 1\n  q:\n    r: 2\nn: 0\nd: [[5],\n  [6]]\n";
const REFUSED: &str = "cannot select what to write by line or column here";

fn refused(filter: &str, doc: &str, flags: &[&str]) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
    assert_eq!((code, out.as_str()), (1, ""), "{filter}: {err}");
    assert!(err.contains(REFUSED), "{filter}: {err}");
    Ok(())
}

/// yq v4.53.3 selects by the lines the nodes had in the input in each.
#[test]
#[rustfmt::skip]
fn a_write_does_not_select_by_unknown_positions_9645() -> Result<()> {
    for filter in [
        ".a |= reverse | del(.a[] | select(line < 3))", ".a |= sort | (.a[] | select(line != 3)) = 0",
        ".a |= sort_by(.) | (.a[] | select(line == 3 | not)) |= 0", ".a |= map(select(. != 1)) | del(.a[] | select(line < 4))",
        ".a |= map([.]) | del(.a[][] | select(line < 4))", ".new = .m | (.new[] | select(line < 11)) |= 0",
        ".a -= [1] | del(.a[] | select(line < 3))", ".a |= . + [9] | del(.a[] | select(column < 3))", ".a |= (. // []) | del(.a[] | select(line < 3))",
        ".a |= group_by(.) | del(.a[][] | select(line < 4))", ".a |= to_entries | del(.a[].value | select(line < 3))",
        ".a |= .[1:] | with(.a[] | select(line < 4); . = 0)", ".a |= [.[1], .[0]] | (.a[] | select(line < 3)) += 1",
        ".a = (.a | filter(. != 1)) | del(.a[] | select(line < 3))", r#".new = {"k": .m, "j": 1} | del(.new[] | select(line < 3))"#,
        ".new = (.zz // .m) | del(.new[] | select(line < 3))", ".a |= reverse | del(.a[]? | select(line < 3))",
        ".a |= reverse | del((.b[], .a[]) | select(line < 3))", ".a |= reverse | del(.. | select(line < 3))",
        r#".a |= reverse | del(.["a"][] | select(line < 3))"#, ".a |= reverse | del(.a[1:][] | select(line < 3))",
        r#".a |= reverse | del(.["a*"][] | select(line < 3))"#, ".a |= (.[1] = 9 | reverse) | del(.a[] | select(line < 3))",
        ". |= (.a |= reverse) | del(.a[] | select(line < 3))", ".a |= reverse | select(.n == 0) | del(.a[] | select(line < 3))",
        ".a |= reverse | del(.a | select(.[0] == 9)) | del(.a[] | select(line < 3))", ".new = .m? | del(.new[] | select(line < 13))",
        ".b[1] = .m | del(.b[0]) | del(.b[0][] | select(line < 13))", ".a | reverse | del(.[] | select(line < 3))", ".a[1:] | del(.[] | select(line < 4))",
        ".a | [.[]] | . * [1] | del(.[] | select(line < 3))",
    ] {
        refused(filter, DOC, JSON)?;
    }
    refused(".a |= reverse | del(.a[] | select(line < 3))", DOC, &[])?;
    refused(".a |= reverse | del(.a[] | select(line < 3))", DOC, &["--eval-all"])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_write_among_known_positions_still_selects_9645() -> Result<()> {
    for (filter, want) in [
        // Other nodes than the ones that moved, or the node that holds them.
        (".a |= reverse | del(.b[] | select(line < 10)) | .b", r#"[{"x":1}]"#),
        (r#".a |= reverse | del(.a | select(line == 2)) | has("a")"#, "false"),
        (".new = .m | del(.m[] | select(line < 13)) | [.m, .new]", r#"[{"q":{"r":2}},{"p":1,"q":{"r":2}}]"#),
        (".new = [1] | .b[0] = .m | del(.a[] | select(line == 3)) | .a", "[3,2,2]"),
        // A node written over keeps its place.
        (".a[0] = .m.p | del(.a[] | select(line == 3)) | .a", "[1,2,2]"),
        (".a[] |= . + 1 | del(.a[] | select(line == 3)) | .a", "[4,3,3]"),
        (".n = .m.p | del(.. | select(line == 3)) | .a", "[3,2,2]"),
        (".n -= 1 | del(.. | select(line == 3)) | .a", "[3,2,2]"),
        ("(.n, .m.p) = .m.q.r | del(.a[] | select(line == 3)) | .a", "[3,2,2]"),
        (r#".m *= {"p": 9} | del(.m[] | select(line == 12)) | .m"#, r#"{"q":{"r":2}}"#),
        (".m |= sort_keys(.) | del(.m[] | select(line == 12)) | .m", r#"{"q":{"r":2}}"#),
        // `+=` and a merge leave the nodes that were there.
        (r#". += {"k": .n} | del(.a[] | select(line < 4)) | .a"#, "[2,2]"),
        (".m *= .m.q | del(.m[] | select(line == 12)) | .m", r#"{"q":{"r":2},"r":2}"#),
        (r#".m |= . * {"z": .q} | del(.m[] | select(line == 12)) | .m"#, r#"{"q":{"r":2},"z":{"r":2}}"#),
        // What a literal or a function builds is on line 0 in yq too.
        (".a += [9] | del(.a[] | select(line == 0)) | .a", "[3,1,2,2]"),
        (".a += [.b | length] | del(.a[] | select(line == 0)) | .a", "[3,1,2,2]"),
        (".a |= map(5) | del(.a[] | select(line == 0)) | .a", "[]"),
        (".n += (.b | length) | (.a[] | select(line != 3)) = 0 | .a", "[0,1,0,0]"),
        // The nodes that moved are gone.
        (".a |= reverse | .a = [1, 2] | del(.a[] | select(line > 0)) | .a", "[1,2]"),
        (".a |= reverse | del(.a) | del(.b[] | select(line == 9)) | .b", r#"[{"x":1}]"#),
        // The write does not run.
        ("select(.n == 9) | .a |= reverse | del(.a[] | select(line < 3))", ""),
        (r#"select(.n == 9) | .a |= reverse | del(.a[] | select(line < 3)) | "x""#, r#""x""#),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_eq!((code, out.trim_end()), (0, want), "{filter}: {err}");
    }
    // Every node of a JSON input is on line 0 in yq.
    let flags = &["-p=json", "-o=json", "-I=0"];
    let filter = ".a |= reverse | del(.a[] | select(line < 3))";
    let (out, err, code) = run_yq_stdin_with_stderr(filter, r#"{"a":[1,2]}"#, flags)?;
    assert_eq!((code, out.trim_end()), (0, r#"{"a":[]}"#), "{err}");
    Ok(())
}

#[test]
fn a_refused_write_leaves_the_file_9645() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("in.yaml");
    std::fs::write(&path, DOC)?;
    let filter = ".a |= reverse | del(.a[] | select(line < 3))";
    let (_, code) = run_yq_file(filter, path.to_str().expect("utf-8"), &["-i"])?;
    assert_eq!((code, std::fs::read_to_string(&path)?.as_str()), (1, DOC));
    Ok(())
}
