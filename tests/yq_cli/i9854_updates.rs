//! #9854: after a write that adds a key or an item, `|=`, `with` and the compound assignments read
//! every `line` as `0`, so `select(line == 0)` took each node and any other condition took none.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// `a`'s members are on lines 3 and 4, `d` on 5, and `s`'s items on 7 and 8.
const DOC: &str = "x: &k 1\na:\n  b: 1\n  c: 2\nd: 5\ns:\n  - 1\n  - 2\n";
/// yq puts the items of `a` on lines 3, 5 and 6: a comment above an item belongs to it.
const COMMENTS: &str = "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\nb: 0\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((code, out.trim_end()), (0, *want), "{filter}: {err}");
    }
    Ok(())
}

/// Captured from yq v4.53.3: an added node is on line `0`, and every other node keeps its own.
#[test]
#[rustfmt::skip]
fn an_update_selects_by_line_after_any_write_9854() -> Result<()> {
    check(&["-o=json", "-I=0"], DOC, &[
        (".s += [9] | (.s[] | select(line == 0)) |= 7", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,7]}"#),
        (".s += [9] | (.s[] | select(line != 0)) |= 7", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[7,7,9]}"#),
        (".s += [9] | (.s[] | select(line == 0)) += 1", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,10]}"#),
        (".s += [9] | with(.s[] | select(line == 0); . = 7)", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,7]}"#),
        (".new = 5 | (.a[] | select(line == 0)) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2],"new":5}"#),
        (".new = 5 | (.a[] | select(line == 4)) |= 9", r#"{"x":1,"a":{"b":1,"c":9},"d":5,"s":[1,2],"new":5}"#),
        (".new = 5 | (.a[] | select(line == 4)) *= 3", r#"{"x":1,"a":{"b":1,"c":6},"d":5,"s":[1,2],"new":5}"#),
        (".zz += 5 | (.[] | select(line == 0)) |= 7", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2],"zz":7}"#),
        (".zz += 5 | (.[] | select(line == 0)) |= . + 1", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2],"zz":6}"#),
        (r#".new = {"p": 1} | (.new[] | select(line == 0)) -= 3"#, r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2],"new":{"p":-2}}"#),
        (".a.z = 1 | (.a[] | select(line < 4)) |= 9", r#"{"x":1,"a":{"b":9,"c":2,"z":9},"d":5,"s":[1,2]}"#),
        (r#".a.b = {"q": 7} | (.a[] | select(line == 0)) |= 9"#, r#"{"x":1,"a":{"b":{"q":7},"c":2},"d":5,"s":[1,2]}"#),
        (r#".a *= {"b": 3, "n": 4} | (.a[] | select(line == 0)) |= 9"#, r#"{"x":1,"a":{"b":3,"c":2,"n":9},"d":5,"s":[1,2]}"#),
        (".a[] += 3 | (.a[] | select(line == 0)) |= 9", r#"{"x":1,"a":{"b":4,"c":5},"d":5,"s":[1,2]}"#),
        (".d |= 6 | (.a[] | select(line == 0)) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":6,"s":[1,2]}"#),
        (".d = null | (.d | select(line == 5)) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":9,"s":[1,2]}"#),
        ("del(.s[0]) | (.s[] | select(line < 8)) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[2]}"#),
        ("del(.s[0]) | (.s[] | select(line == 8)) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[9]}"#),
        ("del(.a) | (.s[] | select(line > 7)) += 9", r#"{"x":1,"d":5,"s":[1,11]}"#),
        ("with(.a; .n = 9 | del(.b)) | (.a[] | select(line < 4)) |= 7", r#"{"x":1,"a":{"c":2,"n":7},"d":5,"s":[1,2]}"#),
        (".new = .a | (.a[] | select(line < 4)) |= 7", r#"{"x":1,"a":{"b":7,"c":2},"d":5,"s":[1,2],"new":{"b":1,"c":2}}"#),
        (".d = 6 | (.a[] | select(line == 3)) |= . + 1 | (.a[] | select(line == 4)) |= . + 1", r#"{"x":1,"a":{"b":2,"c":3},"d":6,"s":[1,2]}"#),
        (".d = 6 | select(.d == 6) | (.a[] | select(line == 3)) |= 9", r#"{"x":1,"a":{"b":9,"c":2},"d":6,"s":[1,2]}"#),
        (".d = 6 | . as $x | (.a[] | select(line == 3)) |= 9", r#"{"x":1,"a":{"b":9,"c":2},"d":6,"s":[1,2]}"#),
        (". as $x | .d = 6 | (.a[] | select(line == 3)) |= 9", r#"{"x":1,"a":{"b":9,"c":2},"d":6,"s":[1,2]}"#),
        (".a | .z = 1 | (.[] | select(line == 0)) |= 9", r#"{"b":1,"c":2,"z":9}"#),
        ("[.a.z = 1 | (.a[] | select(line == 0)) |= 9]", r#"[{"x":1,"a":{"b":1,"c":2,"z":9},"d":5,"s":[1,2]}]"#),
        (".new = 5 | (.zz.y | select(line == 3)) |= 9", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2],"new":5,"zz":{"y":null}}"#),
        (".s += [1] | del(.s[] | select(line == 0) | select(. == 1))", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2]}"#),
        (".new = 5 | (.a[] | select(line > 0) | select(. == 1)) = 3", r#"{"x":1,"a":{"b":3,"c":2},"d":5,"s":[1,2],"new":5}"#),
        (".new = 5 | (.a[] | select(line > 0) | select(. == 1)) |= 3", r#"{"x":1,"a":{"b":3,"c":2},"d":5,"s":[1,2],"new":5}"#),
        (".s += [1] | (.s[] | select(line == 0) | select(. == 1)) += 6", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2,7]}"#),
    ])
}

/// The comments stay with their items. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn an_update_selected_by_line_keeps_the_comments_9854() -> Result<()> {
    check(&[], COMMENTS, &[
        (".a += [4] | (.a[] | select(line == 0)) |= 1", "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 3 # c3\n  - 1\nb: 0"),
        (".a += [4] | (.a[] | select(line == 6)) += 1", "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 4 # c3\n  - 4\nb: 0"),
        ("del(.a[0]) | (.a[] | select(line == 6)) |= 9", "# h\na:\n  # two\n  - 2 # c2\n  - 9 # c3\nb: 0"),
        ("del(.a[0]) | (.a[] | select(line < 6)) += 9", "# h\na:\n  # two\n  - 11 # c2\n  - 3 # c3\nb: 0"),
        ("del(.a[0]) | with(.a[] | select(line < 6); . = 9)", "# h\na:\n  # two\n  - 9 # c2\n  - 3 # c3\nb: 0"),
        (".new = 4 | (.a[] | select(line == 6)) |= 1", "# h\na:\n  # one\n  - 1 # c1\n  # two\n  - 2 # c2\n  - 1 # c3\nb: 0\nnew: 4"),
    ])
}

/// An index from the end, or a slice, after a write changed how many items there are. Captured
/// from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_later_index_names_the_node_it_names_in_the_value_9854() -> Result<()> {
    let doc = "a:\n  - 1\n  - 2\n  - 3\nb: 0\n";
    check(&["-o=json", "-I=0"], doc, &[
        (".a += [9] | del(.a[-2]) | (.a[] | select(line == 4)) |= 77", r#"{"a":[1,2,9],"b":0}"#),
        (".a += [9] | del(.a[-2]) | (.a[] | select(line == 3)) = 77", r#"{"a":[1,77,9],"b":0}"#),
        (".a += [9] | del(.a[-1]) | (.a[] | select(line == 0)) |= 77", r#"{"a":[1,2,3],"b":0}"#),
        (".a += [9] | del(.a[-1]) | del(.a[] | select(line == 4))", r#"{"a":[1,2],"b":0}"#),
        (".a += [8, 9] | del(.a[-3]) | (.a[] | select(line > 0)) += 70", r#"{"a":[71,72,8,9],"b":0}"#),
        (".a[4] = 9 | del(.a[-3]) | (.a[] | select(line == 4)) |= 77", r#"{"a":[1,2,null,9],"b":0}"#),
        (".a[4] = 9 | del(.a[-3]) | del(.a[] | select(line == 0))", r#"{"a":[1,2],"b":0}"#),
        (".a[4] |= 9 | del(.a[-3]) | (.a[] | select(line == 0)) |= 77", r#"{"a":[1,2,77,77],"b":0}"#),
        (".a[4] += 9 | del(.a[-3]) | (.a[] | select(line > 0)) |= 77", r#"{"a":[77,77,null,9],"b":0}"#),
        (".a[4].x = 9 | del(.a[-4]) | (.a[] | select(line > 0)) |= 77", r#"{"a":[77,77,null,{"x":9}],"b":0}"#),
        ("with(.a; . += [9]) | del(.a[-2]) | (.a[] | select(line > 0)) |= 77", r#"{"a":[77,77,9],"b":0}"#),
        ("with(.a; .[4] = 9) | del(.a[-3]) | (.a[] | select(line > 0)) |= 77", r#"{"a":[77,77,null,9],"b":0}"#),
        (".a | . + [9] | del(.[-2]) | (.[] | select(line > 0)) |= 77", r"[77,77,9]"),
        (".a *=+ [9] | (.a[] | select(line == 0)) |= 77", r#"{"a":[1,2,3,77],"b":0}"#),
        (".a *=+ [9] | del(.a[-2]) | del(.a[] | select(line == 0))", r#"{"a":[1,2],"b":0}"#),
        ("del(.a[1:]) | (.a | select(line == 0)) |= 77", r#"{"b":0,"a":77}"#),
        ("del(.a[1:]) | (.a | select(line == 1)) = 77", r#"{"b":0,"a":null}"#),
        ("del(.a[1:]) | .a = [7] | (.a | select(line == 0)) |= 77", r#"{"b":0,"a":77}"#),
    ])
}

/// A sequence that a write made longer than it was read, by a `del` or a selection past its end
/// among others, and one deleted by a slice. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn items_past_the_end_have_no_line_9854() -> Result<()> {
    let doc = "a:\n  - 1\n  - 2\n  - 3\nb: 0\ne: []\nn:\n  - [1, 2]\n  - 5\n";
    check(&["-o=json", "-I=0"], doc, &[
        ("del(.a[4]) | .a[] | line", "2\n3\n4\n0"),
        ("del(.a[0], .a[5]) | [.a[] | line]", "[3,4,0,0]"),
        ("del(.a[4]) | (.a[] | select(line == 0)) |= 7 | .a", "[1,2,3,7]"),
        ("(.a[3] | select(. != null)) |= 3 | [.a[] | line]", "[2,3,4,0]"),
        ("(.a[3] | select(. != null)) |= 3 | (.a[] | select(line == 3)) = 7 | .a", "[1,7,3,null]"),
        (".a.3 = 9 | [.a[] | line]", "[2,3,4,0]"),
        (".a.3 = 9 | (.a[] | select(line == 0)) |= 7 | .a", "[1,2,3,7]"),
        ("del(.a.2) | [.a[] | line]", "[2,3]"),
        ("del(.a.0) | (.a[] | select(line == 3)) |= 7 | .a", "[7,3]"),
        (".a = [1] | .a *=+ [2] | del(.a[] | select(line == 0)) | .a", "[]"),
        (".e *=d [3] | (.e[] | select(line == 0)) |= 7 | .e", "[7]"),
        (".e *=+ [3] | del(.e[] | select(line == 0)) | .e", "[]"),
        ("del(.n[0][0:1]) | [.n[] | line]", "[9]"),
        ("del(.n[0][0:1]) | (.n[] | select(line == 8)) |= 7 | .n", "[5]"),
        (".a[5].x = 9 | del(.a[-6]) | (.a[] | select(line > 0)) |= 7 | .a", r#"[7,7,null,null,{"x":9}]"#),
    ])
}

/// Which items are left is not known in each, so the write is refused. yq v4.53.3 selects by the
/// lines the items had.
#[test]
#[rustfmt::skip]
fn a_write_among_items_that_do_not_pair_up_is_refused_9854() -> Result<()> {
    let doc = "a:\n  - 1\n  - [2, 3]\n  - 4\nb: 0\n";
    for filter in [
        "del(.a[5], .a[-1]) | del(.a[] | select(line == 0))",
        ".a *=n [9] | (.a[] | select(line == 0)) |= 9", ".a *=d [9] | del(.a[] | select(line == 0))",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((code, out.as_str()), (1, ""), "{filter}: {err}");
        assert!(err.contains("cannot select what to write by line or column here"), "{filter}: {err}");
    }
    Ok(())
}

/// A sequence of more items than positions are kept for: a write that selects by line runs as
/// written, each line in its target being `0`, and is not refused. yq selects by the real lines.
#[test]
#[rustfmt::skip]
fn a_write_over_a_large_sequence_runs_as_written_9854() -> Result<()> {
    let doc = format!("a:\n{}", "  - 1\n".repeat(70_000));
    check(&["-o=json", "-I=0"], &doc, &[
        ("del(.a[0]) | (.a[] | select(line > 3)) |= 9 | .a[1:] | .[0]", "1"),
        (".a += [2] | (.a[] | select(line > 3)) |= 9 | .a[5]", "1"),
        ("del(.a[0]) | .a[0] | line", "3"),
        (".a += [2] | .a[1] | line", "3"),
    ])
}
