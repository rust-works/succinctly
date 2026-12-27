//! #9645: a write that selects by `line` or `column` where an earlier stage added nodes beside others,
//! wrote through `..`, or stands in the same `|=`, `with` or binding. The nodes whose position is not
//! known read as line `0`, so `select(line < 4)` took them too.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `a`'s items are on lines 2, 3, 5 and 7, `b`'s on 9 and 10, `m`'s members on 12 and 14, and `n` is
/// on 15.
const DOC: &str = "a:\n  - 3\n  - 1\n\n  - 2\n\n  - 2\nb:\n  - x: 2\n  - x: 1\nm:\n  p: 1\n  q:\n    r: 2\nn: 0\nd: [[5],\n  [6]]\n";
const REFUSED: &str = "cannot select what to write by line or column here";

fn refused(filters: &[&str]) -> Result<()> {
    for filter in filters {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_eq!((code, out.as_str()), (1, ""), "{filter}: {err}");
        assert!(err.contains(REFUSED), "{filter}: {err}");
    }
    Ok(())
}

/// yq v4.53.3 keeps a node in each that was deleted or written over here.
#[test]
#[rustfmt::skip]
fn a_write_does_not_take_added_nodes_9645() -> Result<()> {
    refused(&[
        ".a += .b | del(.a[] | select(line < 4))", ".a += .n | del(.a[] | select(line <= 3))",
        ".a += [.n] | (.a[] | select(line < 4)) = 9", ".a += .b | del(.a[] | select(line != 3))",
        ".a += .b | del(.a[] | select(3 > line))", ".a += .b | del(.a[] | select((line) < (4)))",
        ".a += .b | del(.a[] | select(column < 3))", ".a += .b | del(.a[] | select(line < 3 or . == 1))",
        ".a *= .b | del(.a[] | select(line < 4))", ".a *=+ .b | del(.a[] | select(line < 4))",
        ".a |= . *+ [.[0]] | del(.a[] | select(line < 2))", ".m | . * .q * {\"s\": [.p]} | del(.s[] | select(line < 3))",
        ".m += .m.q | del(.m[] | select(line < 13))", ".m *= {\"q\": .b} | del(.m.q[] | select(line < 4))",
        ". += {\"k\": .m} | del(.[] | select(line < 3))", ". += {\"k\": {\"j\": .m}} | del(.k[] | select(line < 3))",
        ". += {(.n | tostring): .m} | del(.[] | select(line < 3))", ".b as $x | .a += $x | del(.a[] | select(line < 4))",
        // Lost-position selections fail closed immediately (yq v4.53.3 deletes `b[0]` on line 9
        // for `.a += .b | del(.a[] | select(line == 9))`, which a line-0 heuristic missed).
        ".a += .b | del(.a[] | select(line == 9))", ".a += .b | del(.a[] | select(line == 3))",
        ".a += .b | del(.a[] | select(line > 1 and line < 4))", ".a += .b | (.a[] | select(line == 3 or line == 5)) = 9",
        ".a += .b | del(.a[] | select(line > 9 and . == 2))", ".a += .b | del(.a[] | select(3 == line))",
        ".a += .b | (.a[] | select(4 < line and 6 > line)) = 9", ".a += .b | del(.a[] | select(2 <= line and 3 >= line))",
        ".a += .b | with(.a[]; select(line < 4) | . = 0)", ".a += .b | with(.a[]; select(line == 9) | . = 0)",
        ".a += .b | .a[] |= (select(line < 4) | . = 0)", ".a | . += . | .[] |= (select(line < 4) | . = 0)",
    ])
}

/// yq v4.53.3 keeps a node in each that was deleted or written over here.
#[test]
#[rustfmt::skip]
fn a_write_does_not_take_unknown_nodes_through_a_descent_9645() -> Result<()> {
    refused(&[
        ".n = .b | (.n | .. | select(line < 9)) = 0",
        "(.. | select(tag == \"!!seq\")) |= sort | del(.d[] | select(line < 3))",
        "(.. | select(tag == \"!!seq\")) |= . + [9] | del(.a[] | select(line < 3))",
        "(.. | select(tag == \"!!seq\")) += [.n] | del(.a[] | select(line < 3))",
        "(.. | select(tag == \"!!seq\")) -= [1] | del(.a[] | select(line < 3))",
        ".m.p as $i | .a[$i:] | del(.[] | select(line < 4))",
    ])
}

/// yq v4.53.3 keeps a node in each that was deleted or written over here.
#[test]
#[rustfmt::skip]
fn a_nested_write_does_not_select_by_unknown_positions_9645() -> Result<()> {
    refused(&[
        ".a |= (reverse | del(.[] | select(line < 3)))", ".a |= reverse | .a |= del(.[] | select(line < 3))",
        ".a |= (.[0] = 9 | reverse | del(.[] | select(line < 5)))",
        ".m |= (.p = 5 | .q |= (to_entries | del(.[].value | select(line < 3))))",
        "with(.a; . |= reverse | del(.[] | select(line < 3)))", "with(.; .a |= sort | (.a[] | select(line < 3)) = 0)",
        ". as $x | .a |= reverse | del(.a[] | select(line < 3))", ".a |= reverse | . as $x | del(.a[] | select(line < 3))",
        ".a |= (. as $x | sort | del(.[] | select(line < 3)))", ".b as $x | .new = $x | del(.new[] | select(line < 4))",
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_write_that_cannot_take_unknown_nodes_still_runs_9645() -> Result<()> {
    for (filter, want) in [
        // Other nodes than those added.
        (".a += .b | del(.m[] | select(line < 13)) | .m", r#"{"q":{"r":2}}"#),
        (r#". += {"k": .m} | del(.b[] | select(line < 10)) | .b"#, r#"[{"x":1}]"#),
        // yq puts a member that a merge adds on line 0 too.
        (r#". *= {"k": .m} | del(.k | select(line == 0)) | has("k")"#, "false"),
        // So a member of a merged mapping is refused only from the step below it on.
        (".m *= .m.q | del(.m.p | select(line < 12)) | .m", r#"{"p":1,"q":{"r":2},"r":2}"#),
        (".m *= .m.q | del(.m.p | select(line < 13)) | .m", r#"{"q":{"r":2},"r":2}"#),
        (".m *= .m.q | del(.m.r | select(line < 12)) | .m", r#"{"p":1,"q":{"r":2}}"#),
        (".m *= .m.q | del(.m.q.r | select(line < 9))", r#"{"a":[3,1,2,2],"b":[{"x":2},{"x":1}],"m":{"p":1,"q":{"r":2},"r":2},"n":0,"d":[[5],[6]]}"#),
        // Fresh literals really have line 0 in yq; rebuilt scalars keep line 0 on read-only queries.
        (".a += [9] | with(.a[]; select(line == 0) | . = 0) | .a", "[3,1,2,2,0]"), (".a += [-1] | with(.a[]; select(line == 0) | . = 0) | .a", "[3,1,2,2,0]"),
        (".a | . += [9] | .[] |= (select(line == 2) | . = 0)", "[0,1,2,2,9]"), (".a = 1 | length | line", "0"), (".a += [1] | .a | length | line", "0"),
        (".a += [9] | .a | reverse | line", "0"), (".a += .b | (.m[] | select(line == 12)) = 2 | .m.p", "2"),
        // The write does not run.
        (".zz[] |= (reverse | del(.[] | select(line < 3))) | .zz", "[]"),
        (".a[] |= (select(false) | reverse | del(.[] | select(line < 3))) | .a", "[3,1,2,2]"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_eq!((code, out.trim_end()), (0, want), "{filter}: {err}");
    }
    Ok(())
}

/// Calls the library evaluator directly to cover `update_pos` (#9645).
#[test]
#[rustfmt::skip]
fn lost_positions_direct_evaluator_9645() {
    use succinctly::jq::{eval_generic::{eval_with_cursor_using, GenericResult}, parse_with_mode_and_extensions, ParserMode, YqSemantics};
    use succinctly::yaml::YamlIndex;
    let (b, i) = (DOC.as_bytes(), YamlIndex::build(DOC.as_bytes()).expect("yaml"));
    let doc = i.root(b).first_child().expect("doc");
    let eval = |f: &str| eval_with_cursor_using::<YqSemantics, _>(&parse_with_mode_and_extensions(f, ParserMode::Yq, true).expect("parse"), doc);
    for f in [".new = .m | del(.new[] | select(line < 13))", ".new += .b | del(.new[] | select(line < 4))", ".new.k = .m | del(.new.k[] | select(line < 13))", ".new = .m | .new.k = .b | del(.new[] | select(line < 13))", ".a = {} | .a += .m | del(.a[] | select(line < 13))", ".a = [] | .a += .b | del(.a[] | select(line < 4))", ".a += .b | (.a[] | select(line < 4)) |= 0", ".a += .b | .a[4] = 9 | del(.a[4] | select(line == 0))", ".b[5] = .m | del(.b[5][] | select(line < 13))", ".a -= [1] | del(.a[] | select(line < 3))", ".m += .m.q | del(.m[] | select(line < 13))", ".m *= {\"q\": .b} | del(.m.q[] | select(line < 4))", ". += {(.n | tostring): .m} | del(.[] | select(line < 3))", ".a |= reverse | del(.a[] | select(line == 3))", ".a |= (reverse | del(.[] | select(line < 3)))", ".m |= with_entries(.) | del(.m.q[] | select(line < 15))", ".a *= .b | del(.a[] | select(line < 3))", ".a += .b | .a[] |= (try select(line < 4) | . = 0)", ".a += .b | del(.a[5] | select(line == 0))", ".m | . * .q * {\"s\": [.p]} | del(.s[] | select(line < 3))", ".a |= reverse | del((.b[], .a[]) | select(line < 3))", ".a |= reverse | del(.[\"a\"][] | select(line < 3))", ".a |= reverse | del(.[\"a*\"][] | select(line < 3))", ".a |= reverse | del(.a[1:][] | select(line < 3))", ".a |= reverse | .a | reverse | del(.[] | select(line < 3))", ".m |= with_entries(.) | .m.q | . + {\"k\": 1} | del(.[] | select(line < 15))", ".a | reverse | del(.[] | select(line < 3))", ".a[1:] | del(.[] | select(line < 4))", ".m.p as $i | .a[$i:] | del(.[] | select(line < 4))", ".a | [.[]] | . * [1] | del(.[] | select(line < 3))", ".a | map(.) | del(.[] | select(line < 3))", ".a | filter(. != 1) | del(.[] | select(line < 3))", ".a | map(.) | with(.[]; select(line < 3) | . = 0)", ".a | sort | del(.[] | select(line < 3))", ".a | group_by(.) | del(.[][] | select(line < 4))", ".a | map_values(.) | del(.[] | select(line < 3))", "{\"k\": .m} | del(.[] | select(line < 3))"] {
        assert!(matches!(eval(f), GenericResult::Error(e) if e.message.contains(REFUSED)), "{f}");
    }
    // Fresh assign clears `LOST_POS` to `(0, 0)` (yq keeps `n`'s line here).
    for (f, want) in [(".a += [.n] | .a[4] = 9 | del(.a[4] | select(line == 0)) | .a | length", "4"), (".a[1] = 7 | (.a[] | select(column == 5)) = 1 | .a", "[1,1,1,1]"), (".a |= reverse | [.a[] | line]", "[0,0,0,0]"), (".a += .b | del(.m[] | select(line == 12)) | .m | keys", "[\"q\"]"), (".a | [1, 2] | del(.[] | select(line == 0))", "[]"), (".m | {\"k\": 1} | del(.[] | select(line == 0))", "{}"), ("[ .a | length ] | del(.[] | select(line == 0))", "[]"), (".a | map(5) | del(.[] | select(line == 0))", "[]")] {
        assert_eq!(eval(f).collect_owned::<YqSemantics>().expect("ok").iter().map(succinctly::jq::OwnedValue::to_json).collect::<Vec<_>>(), [want], "{f}");
    }
}
