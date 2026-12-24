//! #4712: a write whose target selects by `line` or `column`, after an earlier write or `del`.
//! Each position was `0` there, so the write chose the wrong nodes.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `a`'s elements are on lines 2, 3, 5 and 7, and `m`'s members on 10, 12 and 15.
const DOC: &str = "a:\n  - 1\n  - x: 2\n    y: 3\n  - [4,\n     5]\n  - 6\nb: 0\nm:\n  p: 1\n  q:\n    r: 2\n    s: [7,\n      8]\n  t: 9\n";
const SEQ: &str = "- 1\n- 2\n- 3\n";
const KEYS: &str = "m:\n  a*: 1\n  ab: 2\n  1: 3\n  c: 4\nb: 0\n";
const ALIAS: &str = "k: &q 1 # k\na:\n  - *q\n  - 2 # c2\n  - 3 # c3\nb: 0\n";
const COMMENTS: &str = "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 0\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        let got = (code, out.trim_end());
        assert_eq!(got, (0, *want), "{filter}: {err}");
    }
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_write_selects_by_the_lines_an_earlier_one_left_4712() -> Result<()> {
    check(JSON, DOC, &[
        ("del(.a[0]) | del(.a[] | select(line < 2)) | .a", r#"[{"x":2,"y":3},[4,5],6]"#),
        ("del(.a[0]) | del(.a[] | select(line > 3)) | .a", r#"[{"x":2,"y":3}]"#),
        ("del(.a[0]) | del(.a[] | select(line > 3)) | .a[] | line", "3"),
        ("del(.a[0]) | del(.a[] | select(line == 3 | not)) | .a", r#"[{"x":2,"y":3}]"#),
        ("del(.a[0]) | (.a[] | select(line > 3)) = 9 | .a", r#"[{"x":2,"y":3},9,9]"#),
        ("del(.a[0]) | (.a[] | select(line == 3)) = (.b | line) | .a", "[8,[4,5],6]"),
        ("del(.a[0]) | (.a[] | select(line == 3) | .x) = 9 | .a", r#"[{"x":9,"y":3},[4,5],6]"#),
        ("del(.a[0]) | (.a[] | select(line == 3) | .new) = 9 | .a[0]", r#"{"x":2,"y":3,"new":9}"#),
        (".a | del(.[0]) | (.[] | select(line == 3)) = 9", "[9,[4,5],6]"),
        (".b = 2 | (.a[] | select(line == 2 or line == 3)) = 9 | .a", "[9,9,[4,5],6]"),
        (".a[1] = 7 | (.a[] | select(column == 5)) = 1 | .a", "[1,1,1,1]"),
        (".a += [9] | (.a[] | select(line == 0)) = 1 | .a", r#"[1,{"x":2,"y":3},[4,5],6,1]"#),
        // What is below a selected node goes with it.
        (".b = 2 | (.. | select(line == 3)) = 9 | .a", "[1,9,[4,5],6]"),
        (r#".b = 2 | (.a | .. | select(line >= 2)) = {"n": 1} | .a"#, r#"{"n":1}"#),
        (".b = 2 | del(.. | select(line >= 12)) | .m", r#"{"p":1}"#),
        // Nothing is selected: only what the steps before the selection miss is created.
        (".b = 2 | (.a[] | select(line == 99)) = 9 | .a", r#"[1,{"x":2,"y":3},[4,5],6]"#),
        (".b = 2 | (.zz[] | select(line == 3)) = 9 | .zz", "[]"),
        (".b = 2 | .a[-1] | line", "7"),
        (".a += [9] | .a[-1] | line", "0"),
    ])?;
    check(JSON, KEYS, &[
        (".b = 2 | (.m[] | select(line == 4)) = 9 | .m", r#"{"a*":1,"ab":2,"1":9,"c":4}"#),
        (".b = 2 | del(.m[] | select(line == 5)) | .m", r#"{"a*":1,"ab":2,"1":3}"#),
    ])?;
    check(JSON, SEQ, &[("del(.[0]) | del(.[] | select(line == 3))", "[2]")])?;
    let docs = "a: [1, 5]\nb: 0\n---\na: [2, 5]\nb: 0\n";
    check(JSON, docs, &[("del(.a[1]) | del(.a[] | select(line == 4)) | .a", "[1]\n[]")])?;
    let json = "{\"a\":[1,2,3]}";
    let flags = &["-p=json", "-o=json", "-I=0"];
    check(flags, json, &[("del(.a[0]) | del(.a[] | select(line == 0)) | .a", "[]")])?;
    let filter = r#"del(.a[0]) | (.a[] | select(line == error("boom"))) = 9"#;
    let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("boom"), "{err}");
    Ok(())
}

/// `|=`, `+=`, `-=`, `*=` and `with` after writes of a scalar over a scalar. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn an_update_selects_by_line_after_a_scalar_write_4712() -> Result<()> {
    check(JSON, DOC, &[
        (".b = 5 | (.a[] | select(line == 3)) |= 9", r#"{"a":[1,9,[4,5],6],"b":5,"m":{"p":1,"q":{"r":2,"s":[7,8]},"t":9}}"#),
        (".b = 5 | (.a[] | select(line == 7)) |= . + 1 | .a", r#"[1,{"x":2,"y":3},[4,5],7]"#),
        (".b = 5 | (.a[] | select(line == 7)) += 9 | .a", r#"[1,{"x":2,"y":3},[4,5],15]"#),
        (".b = 5 | (.a[] | select(line == 7)) -= 2 | .a", r#"[1,{"x":2,"y":3},[4,5],4]"#),
        (".b = 5 | (.a[] | select(line == 7)) *= 2 | .a", r#"[1,{"x":2,"y":3},[4,5],12]"#),
        (".b = 5 | with(.a[] | select(line == 3); .x = 9 | .y += 1) | .a", r#"[1,{"x":9,"y":4},[4,5],6]"#),
        (".b = 5 | with(.a[] | select(line > 3); . = 9) | .a", r#"[1,{"x":2,"y":3},9,9]"#),
        (".b = 5 | with(.a[] | select(line == 2); .x = 9) | .a", r#"[1,{"x":2,"y":3},[4,5],6]"#),
        // Conditions that a line of `0` would meet.
        (".b = 5 | (.a[] | select(line < 2)) |= 9 | .a", r#"[1,{"x":2,"y":3},[4,5],6]"#),
        (".b = 5 | (.a[] | select(line < 5)) |= 9 | .a", "[9,9,[4,5],6]"),
        (".b = 5 | (.a[] | select(line != 3)) |= 9 | .a", r#"[9,{"x":2,"y":3},9,9]"#),
        (".b = 5 | (.a[] | select(line == 3 | not)) |= 9 | .a", r#"[9,{"x":2,"y":3},9,9]"#),
        (".b = 5 | (.a[] | select(line != 3 and line != 5)) += 1 | .a", r#"[2,{"x":2,"y":3},[4,5],7]"#),
        (".b = 5 | (.a[] | select(line > 2) | select(line < 7)) |= 1 | .a", "[1,1,1,6]"),
        (".b = 5 | (.a[] | select(. == 6 and line == 7)) |= 9 | .a", r#"[1,{"x":2,"y":3},[4,5],9]"#),
        (".b = 5 | (.a[] | select(column == 5)) |= 1 | .a", "[1,1,1,1]"),
        // Members of a mapping, and a field alone.
        (".m.p = 5 | (.m[] | select(line != 10)) |= 9 | .m", r#"{"p":5,"q":9,"t":9}"#),
        (".b = 5 | (.b | select(line == 8)) |= . + 1 | .b", "6"),
        // More than one write before, and writes after.
        (r#".b = "s" | . | .m.q.r = true | (.a[] | select(line == 3)) |= 9 | .a"#, "[1,9,[4,5],6]"),
        (".b = 5 | (.a[] | select(line == 3)) |= 9 | del(.a[] | select(line == 7)) | .a", "[1,9,[4,5]]"),
        (".b = 5 | (.a[] | select(line == 5)) += 1 | del(.a[][] | select(line < 2)) | .a", r#"[1,{"x":2,"y":3},[4,5],6]"#),
    ])
}

/// Updates that still run as written, each position being `0`: yq selects by line in each.
#[test]
#[rustfmt::skip]
fn an_update_outside_the_listed_shapes_runs_as_written_4712() -> Result<()> {
    let left = r#"[1,{"x":2,"y":3},[4,5],6]"#;
    check(JSON, DOC, &[
        // What comes before is not a scalar written over a scalar.
        (".new = 5 | (.a[] | select(line == 3)) |= 9 | .a", left),
        (".m.q = 5 | (.a[] | select(line == 3)) |= 9 | .a", left),
        (".b = null | (.a[] | select(line == 3)) |= 9 | .a", left),
        (".b |= 5 | (.a[] | select(line == 3)) |= 9 | .a", left),
        (".b = 5 | (.a[] | select(line == 7)) |= 9 | (.a[] | select(line == 3)) |= 9 | .a", r#"[1,{"x":2,"y":3},[4,5],9]"#),
        (".b = 5 | select(.b == 5) | (.a[] | select(line == 3)) |= 9 | .a", left),
        ("select(.b == 0) | .b = 5 | (.a[] | select(line == 3)) |= 9 | .a", left),
        (". as $x | .b = 5 | (.a[] | select(line == 3)) |= 9 | .a", left),
        (".b = 5 | . as $x | (.a[] | select(line == 3)) |= 9 | .a", left),
        // The right side.
        (".b = 5 | (.a[] | select(line == 7)) |= line | .a", left),
        (r#".b = 5 | (.a[] | select(line == 3)) |= {"z": 1} | .a"#, left),
        (".b = 5 | (.a[] | select(line == 5)) |= . + 1 | .a", left),
        (".b = 5 | with(.a[] | select(line == 3); .[] = 1) | .a", left),
        (".b = 5 | (.a[] | select(line == 7)) += .b | .a", left),
        // The target.
        (".b = 5 | (.. | select(line == 3)) |= 9 | .a", left),
        (".b = 5 | (.a[] | select(line == 3) | .x) |= 9 | .a", left),
        (".b = 5 | (.a[3] | select(line == 7)) |= 9 | .a", left),
        (".b = 5 | (.a[] | select(line == 7 and tag == \"!!int\")) |= 9 | .a", left),
    ])?;
    let repeated = "m:\n  x: 1\n  x: 2\nb: 0\n";
    check(JSON, repeated, &[(".b = 5 | (.m[] | select(line == 3)) |= 9 | .m.x", "2")])?;
    let merged = "m:\n  <<: {x: 1}\n  y: 2\nb: 0\n";
    check(JSON, merged, &[(".b = 5 | (.m[] | select(line == 3)) |= 9 | .m.y", "2")])
}

/// The nodes of an input that is not YAML have no line in yq. Captured from yq v4.53.3.
#[test]
fn an_update_by_line_over_another_format_4712() -> Result<()> {
    let filter = |cond: &str| format!(".r.b = 5 | (.r.a[] | select({cond})) |= 9 | .r.a");
    for (format, doc, kept) in [
        ("-p=toml", "[r]\nb = 0\na = [1,\n 2]\n", "[1,2]"),
        (
            "-p=xml",
            "<r>\n<b>0</b>\n<a>1</a>\n<a>2</a>\n</r>\n",
            r#"["1","2"]"#,
        ),
        (
            "-p=props",
            "r.b = 0\nr.a.0 = 1\nr.a.1 = 2\n",
            r#"["1","2"]"#,
        ),
    ] {
        let flags = &[format, "-o=json", "-I=0"];
        check(flags, doc, &[(filter("line > 0").as_str(), kept)])?;
        check(flags, doc, &[(filter("line == 0").as_str(), "[9,9]")])?;
    }
    // Text that one document decodes does not change how the next is read.
    let docs = "b: 0\na: [1]\n---\nb: 0\na: [1]\n";
    let decodes = r#".b = 5 | (.a[] | select(line > 0)) |= 9 | .c = ("x = 1" | from_props) | .a"#;
    check(JSON, docs, &[(decodes, "[9]\n[9]")])
}

/// The comments stay with the nodes that are left. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_write_selected_by_line_keeps_each_comment_on_its_node_4712() -> Result<()> {
    check(&[], COMMENTS, &[
        ("del(.a[0]) | del(.a[] | select(line < 2))", "# h\na:\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 0"),
        ("del(.a[0]) | del(.a[] | select(line == 6))", "# h\na:\n  # two\n  - 2 # c2\nb: 0"),
        ("del(.a[0]) | del(.a[] | select(line == 5))", "# h\na:\n  - 3 # c3\nb: 0"),
        (".b = 0 | del(.a[1] | select(line == 5))", "# h\na:\n  # one\n  - 1 # c1\n  - 3 # c3\nb: 0"),
        ("del(.a[0]) | (.a[] | select(line == 6)) = 9", "# h\na:\n  # two\n  - 2 # c2\n  - 9 # c3\nb: 0"),
        (".b = 0 | (.a[] | select(line == 6)) |= 9", "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 9 # c3\nb: 0"),
        (".b = 0 | (.a[] | select(line != 6)) += 1", "# h\na:\n  # one\n  - 2 # c1\n  # two\n  - 3 # c2\n  - 3 # c3\nb: 0"),
        (".b = 0 | with(.a[] | select(line == 6); . = 9)", "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 9 # c3\nb: 0"),
    ])
}

/// Targets that still run as written, each position being `0`. yq selects most of them by line.
#[test]
#[rustfmt::skip]
fn a_target_that_literal_paths_may_not_spell_runs_as_written_4712() -> Result<()> {
    let left = r#"[{"x":2,"y":3},[4,5],6]"#;
    check(JSON, DOC, &[
        ("del(.a[0]) | (.a[] | select(line == 3)) |= 9 | .a", left),
        ("del(.a[0]) | (.a[] | select(line == 7)) += 9 | .a", left),
        ("del(.a[0]) | del(.a[]? | select(line == 3)) | .a", left),
        ("del(.a[0]) | del((.a[], .b) | select(line == 3)) | .a", left),
        ("del(.a[0]) | del(.a[1:] | .[] | select(line == 5)) | .a", left),
        ("del(.a[0]) | (.. | select(line == 3) | .x) = 9 | .a", left),
        ("del(.a[0]) | (.a[] | select(line == 7) | .x) = 9 | .a", left),
        ("del(.a[0]) | del(.. | select(line >= 1)) | .a", left),
        ("del(.a[0]) | del(.a[-1] | select(line == 7)) | .a", left),
        (r#"del(.a[0]) | (.a | .. | .[] | select(line >= 2)) = {"z": 1} | .a"#, left),
    ])?;
    check(JSON, KEYS, &[
        (".b = 2 | (.m[] | select(line == 2)) = 9 | .m", r#"{"a*":1,"ab":2,"1":3,"c":4}"#),
    ])?;
    // The comment passes follow no index after a `del`, so they lose the first one here, as for a
    // condition on the value: in yq the comments are `two`, `c2` and `c3`.
    let shifted = "# h\na:\n  # one\n  - 2 # c1\n  # two\n  - 3 # c2\nb: 0";
    check(&[], COMMENTS, &[("del(.a[0]) | del(.a[0] | select(line == 6))", shifted)])?;
    let aliased = ALIAS.trim_end();
    check(&[], ALIAS, &[(".b = 0 | (.a[] | select(line == 4)) = 9", aliased)])?;
    // More nodes than the positions of a document are kept for.
    let large = format!("a:\n{}", "  - 1\n".repeat(70_000));
    check(JSON, &large, &[("del(.a[0]) | del(.a[] | select(line > 3)) | .a | length", "69999")])
}
