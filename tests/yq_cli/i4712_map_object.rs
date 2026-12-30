//! #4712: the first field of each mapping that a `map` constructs is the document's node as it is, as
//! in a mapping constructed without one (`i4712_object.rs`).
//!
//! Every expected line was captured from yq v4.53.3, but for `other_maps_have_no_node`'s.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = r#"items:
  # hh
  - id: 3 # three
    g: x
    t: [a, 'b']
  - id: 1
    g: "y" # na
    t: []
fl: [{id: 7, g: 'k'}, {id: 8}]
odd:
  - id: 1
  - {id: {x: 2}}
  - id: ~
mm:
  p: {id: 4}
"#;

fn check(rows: &[(&str, &[&str])]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, lines) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        let got: Vec<&str> = stdout.lines().collect();
        if code != 0 || got != *lines {
            wrong.push(format!("{filter}: {got:?}, expected {lines:?} {stderr}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn the_first_field_of_each_mapping_is_the_node_it_was_read_from() -> Result<()> {
    check(&[
        (r#".items | map({"i": .id}) | .[] | .i | line"#, &["3", "6"]),
        (
            r#".items | map({"i": .id, "g": .g}) | .[].i | [line, column, line_comment, style]"#,
            &[r#"[3,9,"three",""]"#, r#"[6,9,"",""]"#],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[1].i | line"#,
            &["6"],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[-1] | .i | line"#,
            &["6"],
        ),
        (
            r#".items | map({"i": .g, "n": .id + 1}) | .[] | .i | [line, line_comment, style]"#,
            &[r#"[4,"",""]"#, r#"[7,"na","double"]"#],
        ),
        (
            r#".items | map({"i": .t, "n": (.t | length)}) | .[] | .i | [line, style, length]"#,
            &[r#"[5,"flow",2]"#, r#"[8,"flow",0]"#],
        ),
        (
            r#".items | map({"i": .t, "s": "x"}) | .[0].i[] | [line, column, style]"#,
            &[r#"[5,9,""]"#, r#"[5,12,"single"]"#],
        ),
        (
            r#".items | map({"i": ., "z": (.zz // "x")}) | .[] | .i.t | line"#,
            &["5", "8"],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[] | .i | [line, key, path]"#,
            &[r#"[3,"i",[0,"i"]]"#, r#"[6,"i",[1,"i"]]"#],
        ),
        (
            r#".items | map({"i": .t[0]}) | .[] | .i | line"#,
            &["5", "0"],
        ),
        (
            r#".items[0].t | map({"i": .}) | .[].i | [line, column, style]"#,
            &[r#"[5,9,""]"#, r#"[5,12,"single"]"#],
        ),
        (
            r#".fl | map({"i": .id, "g": .g}) | .[] | .i | [line, column]"#,
            &["[9,11]", "[9,28]"],
        ),
        (
            r#".odd | map({"i": .id}) | .[] | .i | line"#,
            &["11", "12", "13"],
        ),
    ])
}

#[test]
fn a_stage_after_the_map_reads_the_node() -> Result<()> {
    check(&[
        (
            r#".items | map({"i": .id, "g": .g}) | .[] | select(.i | line > 3)"#,
            &[r#"{"i":1,"g":"y"}"#],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[] | select(.i | line > 3) | .g"#,
            &[r#""y""#],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[] | select(.i | line_comment == "three") | .g"#,
            &[r#""x""#],
        ),
        (
            r#".items | map({"i": .id}) | .[] | .i | select(line > 3) | key"#,
            &[r#""i""#],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[] | {"g": (.g | length), "l": (.i | line)}"#,
            &[r#"{"g":1,"l":3}"#, r#"{"g":1,"l":6}"#],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[] | "at \(.i | line)""#,
            &[r#""at 3""#, r#""at 6""#],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[] | [.[] | line]"#,
            &["[3,0]", "[6,0]"],
        ),
    ])
}

#[test]
fn what_was_right_is_unchanged() -> Result<()> {
    check(&[
        (
            r#".items | map({"i": .id}) | [line, column, tag]"#,
            &[r#"[0,0,"!!seq"]"#],
        ),
        (
            r#".items | map({"i": .id}) | .[] | [line, column, style, tag, path]"#,
            &[r#"[0,0,"","!!map",[0]]"#, r#"[0,0,"","!!map",[1]]"#],
        ),
        (
            r#".items | map({"i": .id}) | .[] | .i | key | line"#,
            &["0", "0"],
        ),
        (
            r#".items | map({"i": .id}) | .[] | .i | tostring | line"#,
            &["0", "0"],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[] | .g | line"#,
            &["0", "0"],
        ),
        (
            r#".items | map({"i": .zz, "n": 5}) | .[] | .i | line"#,
            &["0", "0"],
        ),
        (r#".items | map({"i": .id}) | .[7].i | line"#, &["0"]),
        (
            r#".items | map({"i": .id}) | .[0].i | parent | line"#,
            &["0"],
        ),
        (
            r#".items | map({"i": .id, "g": .g}) | .[] | select(.i | line > 99) | .g"#,
            &[],
        ),
        (
            r#".items | map({"i": .id, "n": .id.x}) | .[] | .i | line"#,
            &[],
        ),
    ])
}

/// A `map` whose mappings are not one of each element, over a mapping, or read by another `map`.
/// yq answers a line in each of these.
#[test]
fn other_maps_have_no_node() -> Result<()> {
    check(&[
        (
            r#".items | map({"i": .id, "g": .t[]}) | .[] | .i | line"#,
            &["0", "0"],
        ),
        (
            r#".odd | map({"i": .id, "x": .id.x}) | .[] | .i | line"#,
            &["0", "0"],
        ),
        (
            r#".odd | map({"i": .id.x, "n": .id}) | .[] | .n | line"#,
            &["0", "0", "0"],
        ),
        (r#".mm | map({"i": .id}) | .[] | .i | line"#, &["0"]),
        (r#".items | map({"i": .id}) | map(.i | line)"#, &["[0,0]"]),
    ])
}

#[test]
fn yaml_output_keeps_tags_quotes_and_comments() -> Result<()> {
    const DOC: &str = r#"items:
  - id: 1
    u:
      # hu
      - !foo a # ua
      - "b"
    w: !foo "s" # ws
  - id: 2
    u: ['c', !bar d]
    w: 'q' # wq
"#;
    let mut wrong = Vec::new();
    for (filter, expected) in [
        (
            r#".items | map({"i": .id, "t": .u, "w": .w}) | .[] | select(.i | line > 7)"#,
            r"i: 2
t: ['c', !bar d]
w: 'q' # wq
",
        ),
        (
            r#".items | map({"i": .id, "t": .u, "w": .w}) | .[] | select(.i | line < 7)"#,
            r#"i: 1
t:
  # hu
  - !foo a # ua
  - "b"
w: !foo "s" # ws
"#,
        ),
        (
            r#".items | map({"i": .u, "w": .w}) | .[] | .i | select(line > 7)"#,
            r"['c', !bar d]
",
        ),
        (
            r#".items | map({"i": .id, "t": .u}) | .[] | select(.i | line < 7) | .t"#,
            r#"# hu
- !foo a # ua
- "b"
"#,
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        if code != 0 || stdout != expected {
            wrong.push(format!(
                "{filter}: {stdout:?}, expected {expected:?} {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_document_that_is_a_sequence() -> Result<()> {
    let filter = r#"map({"i": .id}) | .[] | select(.i | line > 1) | .i"#;
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "- id: 3\n- id: 1\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("1\n", 0), "{stderr}");
    Ok(())
}
