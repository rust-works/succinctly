//! #9009: after #9004 a write that replaces an alias decides by the node it writes, but a value
//! read through a variable or a pass-through stage was not told apart and kept the alias, so a
//! later write through the position still reached the anchor. yq reads `$x` as the node it was
//! bound from (`.b as $x | .c = $x` detaches `c`, `.c as $x | .c = $x` keeps it), and `select` and
//! `[x][0]` hand on `x`'s node. Every row is captured from yq v4.53.3 as `yq -o=json -I0 FILTER`
//! (or plain `yq FILTER` for the YAML rows) over the document it names.

use anyhow::Result;

use crate::run_yq_stdin;

/// The document a row names.
fn doc(name: &str) -> &'static str {
    match name {
        "map" => "b: &b\n  d: 1\n  e: 2\nc: *b\n",
        "two" => "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\n",
        "relink" => "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\nx: 5\n",
        "seq" => "b: &b {d: 1}\nl: [{d: 1}, *b]\n",
        other => panic!("no document {other}"),
    }
}

/// `document: filter -> yq's output`, one row a line.
const ROWS: &str = r#"
map: .b as $x | .c = $x | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .b as $x | .c = $x | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":1,"e":2}}
map: .c as $x | .c = $x | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
two: .c2 as $x | .c = $x | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
relink: .c2 as $x | .x = $x | .x.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":{"d":9,"e":2}}
relink: .x as $x | .c = $x | .c = 7 | .b.d = 9 -> {"b":{"d":9,"e":2},"c":7,"c2":{"d":9,"e":2},"x":5}
map: .c = (.b | select(true)) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c = (.c | select(true)) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c = (.b | select(true) | select(.d == 1)) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c = [.b][0] | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c = [.c][0] | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c = ([.b] | .[0]) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .b as $x | .c = ($x | select(true)) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c as $x | .c = [$x][0] | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .b.d as $x | .c.d = $x | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
seq: .l[0] as $x | del(.l[0]) | .y = $x | .y.d = 9 -> {"b":{"d":1},"l":[{"d":1}],"y":{"d":9}}
seq: .l[1] as $x | .y = $x | .y.d = 9 -> {"b":{"d":9},"l":[{"d":1},{"d":9}],"y":{"d":9}}
map: .c = (.b | .d | select(true)) | .b.d = 9 -> {"b":{"d":9,"e":2},"c":1}
two: .b as $x | .c |= $x | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2}}
two: .c2 as $x | .c |= $x | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
two: .c2 as $x | .y = $x | .y.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"y":{"d":9,"e":2}}
two: .b as $x | .y = $x | .y.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":1,"e":2},"c2":{"d":1,"e":2},"y":{"d":9,"e":2}}
two: .c2 as $x | .c2 = {"d": 1, "e": 2} | .c = $x | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2}}
"#;

#[test]
fn test_yq_rebind_through_variable_or_pass_through_9009() -> Result<()> {
    for row in ROWS.trim().lines() {
        let (name, rest) = row.split_once(": ").expect("a document name");
        let (filter, want) = rest.rsplit_once(" -> ").expect("an output");
        let (out, code) = run_yq_stdin(filter, doc(name), &["-o=json", "-I0"])?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter} over {name}");
    }
    Ok(())
}

/// The YAML yq prints: a position rebound to a copy of the anchor is expanded, one rebound to an
/// alias node stays (or becomes) an alias.
#[test]
fn test_yq_rebind_through_variable_presentation_9009() -> Result<()> {
    let expanded = "b: &b\n  d: 1\n  e: 2\nc:\n  d: 1\n  e: 2\n";
    for filter in [
        ".b as $x | .c = $x",
        ".c = (.b | select(true))",
        ".c = [.b][0]",
    ] {
        let (out, code) = run_yq_stdin(filter, doc("map"), &[])?;
        assert_eq!((out.as_str(), code), (expanded, 0), "{filter}");
    }
    // Detached, `c` takes `b`'s comments and drops its own, as a write under it no longer
    // reaches `b`.
    let (out, code) = run_yq_stdin(
        ".b as $x | .c = $x | .c.d = 9",
        "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\n",
        &[],
    )?;
    assert_eq!(
        (out.as_str(), code),
        ("b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\n", 0)
    );
    let (out, code) = run_yq_stdin(".c as $x | .c = $x", doc("map"), &[])?;
    assert_eq!((out.as_str(), code), (doc("map"), 0));
    // `[x][0]` over an `x` that yields nothing writes `null`, no alias.
    let (out, code) = run_yq_stdin(".x = [.c | select(false)][0]", "b: &b null\nc: *b\n", &[])?;
    assert_eq!((out.as_str(), code), ("b: &b null\nc: *b\nx: null\n", 0));
    let (out, code) = run_yq_stdin(".c2 as $x | .x = $x", doc("relink"), &[])?;
    assert_eq!(
        (out.as_str(), code),
        ("b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\nx: *b\n", 0)
    );
    Ok(())
}
