//! #4712: a variable's node in the first field of a mapping the filter constructs is the document's
//! node as it is, for `line`, `column`, comments and `style`, as a navigation's is
//! (`i4712_object.rs`, `i4712_map_object.rs`).
//!
//! Every expected line was captured from yq v4.53.3, but for `other_variables_have_no_node`'s.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = r#"name: app # nm
m:
  # hb
  b: 1 # one
  c: {d: 'q', e: [1, 2]}
  "f": "s" # sf
items:
  - id: 3 # three
    g: x
    t: [a, !foo b]
  - id: 1
    g: "y" # na
    t: []
n: ~
s: !foo 7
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
fn the_first_field_is_the_node_of_the_variable() -> Result<()> {
    check(&[
        (r#".m.b as $v | {"i": $v} | .i | line"#, &["4"]),
        (
            r#".m.b as $v | {"i": $v} | .i | [line, column, line_comment, style, anchor]"#,
            &[r#"[4,6,"one","",""]"#],
        ),
        (
            r#".m.f as $v | {"i": $v, "g": .n} | .i | [line, line_comment, style]"#,
            &[r#"[6,"sf","double"]"#],
        ),
        (
            r#".m as $v | {"i": $v} | .i.c.e[1] | [line, column]"#,
            &["[5,22]"],
        ),
        (
            r#".m as $v | {"i": $v} | .i[] | [line, key, path]"#,
            &[
                r#"[4,"b",["i","b"]]"#,
                r#"[5,"c",["i","c"]]"#,
                r#"[6,"f",["i","f"]]"#,
            ],
        ),
        (r#".m as $v | {"i": $v.b} | .i | line"#, &["4"]),
        (
            r#".m as $v | {"i": ($v | .c.d)} | .i | [line, column, style]"#,
            &[r#"[5,10,"single"]"#],
        ),
        (
            r#".items as $v | {"i": $v[1]} | .i.g | [line, line_comment, style]"#,
            &[r#"[12,"na","double"]"#],
        ),
        (
            r#".items as $v | {"i": $v[1].g} | .i | [line, line_comment, style]"#,
            &[r#"[12,"na","double"]"#],
        ),
        (r#". as $v | {"i": $v} | .i.m.b | line"#, &["4"]),
        (r#".n as $v | {"i": $v} | .i | [line, column]"#, &["[14,4]"]),
        (
            r#"(.items[] | select(.id == 1)) as $v | {"i": $v} | .i.g | line"#,
            &["12"],
        ),
        (r#".m.b as $v | $v as $w | {"i": $w} | .i | line"#, &["4"]),
        (r#".items[].id as $v | {"i": $v} | .i | line"#, &["8", "11"]),
        (
            r#".items[] | .id as $v | {"i": $v} | .i | line"#,
            &["8", "11"],
        ),
    ])
}

/// The node can be outside the input of the construction, and is one node for all of a `map`.
#[test]
fn the_node_can_be_outside_the_input() -> Result<()> {
    check(&[
        (
            r#".m.b as $v | .items[] | {"i": $v, "g": .g} | .i | [line, line_comment]"#,
            &[r#"[4,"one"]"#, r#"[4,"one"]"#],
        ),
        (
            r#".m as $v | .items[1] | {"i": $v, "g": .g} | .i.c.d | [line, column, style]"#,
            &[r#"[5,10,"single"]"#],
        ),
        (
            r#".m as $v | .items[1] | {"i": $v} | .i[] | select(line > 4)"#,
            &[r#"{"d":"q","e":[1,2]}"#, r#""s""#],
        ),
        (
            r#".m.b as $v | .items | map({"i": $v, "g": .g}) | .[] | .i | line"#,
            &["4", "4"],
        ),
        (
            r#".items as $v | .items[0].t | map({"i": $v[1].g}) | .[] | .i | [line, line_comment]"#,
            &[r#"[12,"na"]"#, r#"[12,"na"]"#],
        ),
        (
            r#".m.b as $v | .items | map({"i": .id, "g": $v}) | .[] | [.[] | line]"#,
            &["[8,0]", "[11,0]"],
        ),
        (
            r#".m as $v | .items | map({"i": .id, "g": $v.b}) | .[] | .i | line"#,
            &["8", "11"],
        ),
    ])
}

#[test]
fn a_later_stage_reads_the_node() -> Result<()> {
    check(&[
        (
            r#".m.b as $v | {"i": $v, "z": $v} | [.[] | line]"#,
            &["[4,0]"],
        ),
        (
            r#".items[] as $v | {"i": $v.id, "g": $v.g} | select(.i | line > 9) | .g"#,
            &[r#""y""#],
        ),
        (
            r#".items[] | .id as $v | {"i": $v, "g": .g} | select(.i | line > 9) | .g"#,
            &[r#""y""#],
        ),
        (r#".m.b as $v | [{"i": $v} | .i | line]"#, &["[4]"]),
        (
            r#".m.b as $v | {"i": $v} | {"l": (.i | line)}"#,
            &[r#"{"l":4}"#],
        ),
        (
            r#".m.b as $v | {"i": $v} | "at \(.i | line)""#,
            &[r#""at 4""#],
        ),
        (
            r#".m.b as $v | {"i": $v} | select(.i | line == 4)"#,
            &[r#"{"i":1}"#],
        ),
    ])
}

#[test]
fn what_was_right_is_unchanged() -> Result<()> {
    check(&[
        (r#".m.b as $v | {"i": $v} | line"#, &["0"]),
        (
            r#".m.b as $v | {"i": $v} | [line, column, style, path]"#,
            &[r#"[0,0,"",[]]"#],
        ),
        (r#".m.b as $v | {"z": 1, "i": $v} | .i | line"#, &["0"]),
        (
            r#".items[] as $v | {"i": $v.id, "g": $v.g} | .g | line"#,
            &["0", "0"],
        ),
        (r#"5 as $v | {"i": $v} | .i | [line, column]"#, &["[0,0]"]),
        (r#".m.b as $v | {"i": $v} | .i | tostring | line"#, &["0"]),
        (r#".m.b as $v | {"i": $v} | .q | line"#, &["0"]),
        (r#".m.nope as $v | {"i": $v} | .i | line"#, &[]),
        (r#".m as $v | {"i": $v.nope} | .i | line"#, &["0"]),
        (r#".m.b as $v | {"i": $v} | .i | key"#, &[r#""i""#]),
        (r#".m.b as $v | {"i": $v} | .i + 1"#, &["2"]),
        (
            r#".m as $v | .items[1] | {"i": $v} | .i.c"#,
            &[r#"{"d":"q","e":[1,2]}"#],
        ),
    ])
}

/// A variable bound to a computed or constructed value, or stepped into from its end, and one that is
/// bound inside a `map`. yq answers a line in each of these.
#[test]
fn other_variables_have_no_node() -> Result<()> {
    check(&[
        (r#"(.m.b + 1) as $v | {"i": $v} | .i | line"#, &["0"]),
        (r#"[.m.b] as $v | {"i": $v} | .i[0] | line"#, &["0"]),
        (r#".items as $v | {"i": $v[-1]} | .i | line"#, &["0"]),
        (
            r#".items | map(.id as $v | {"i": $v}) | .[] | .i | line"#,
            &["0", "0"],
        ),
    ])
}

#[test]
fn yaml_output_keeps_tags_quotes_and_comments() -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in [
        (
            r#".items[] | .id as $v | {"i": $v, "t": .t} | select(.i | line > 7)"#,
            r"i: 3 # three
t: [a, !foo b]
i: 1
t: []
",
        ),
        (
            r#".items[] | .id as $v | {"i": $v, "t": .t} | select(.i | line > 7) | .t"#,
            r"[a, !foo b]
[]
",
        ),
        (
            r#".items[] as $v | {"i": $v, "t": $v.t} | select(.i | line > 7)"#,
            r#"i:
  id: 3 # three
  g: x
  t: [a, !foo b]
t: [a, !foo b]
i:
  id: 1
  g: "y" # na
  t: []
t: []
"#,
        ),
        (
            r#".items[] as $v | {"i": $v} | .i | select(line > 7)"#,
            r#"id: 3 # three
g: x
t: [a, !foo b]
id: 1
g: "y" # na
t: []
"#,
        ),
        (
            r#".m as $v | .items[] | {"i": $v, "g": .g} | select(.i | line > 1)"#,
            r#"i:
  # hb
  b: 1 # one
  c: {d: 'q', e: [1, 2]}
  "f": "s" # sf
g: x
i:
  # hb
  b: 1 # one
  c: {d: 'q', e: [1, 2]}
  "f": "s" # sf
g: "y" # na
"#,
        ),
        (
            r#".m as $v | .items[] | {"i": $v, "g": .g} | .i | select(line > 1)"#,
            r#"# hb
b: 1 # one
c: {d: 'q', e: [1, 2]}
"f": "s" # sf
# hb
b: 1 # one
c: {d: 'q', e: [1, 2]}
"f": "s" # sf
"#,
        ),
        (
            r#".m as $v | .items | map({"i": $v, "g": .g}) | .[] | select(.i | line > 1)"#,
            r#"i:
  # hb
  b: 1 # one
  c: {d: 'q', e: [1, 2]}
  "f": "s" # sf
g: x
i:
  # hb
  b: 1 # one
  c: {d: 'q', e: [1, 2]}
  "f": "s" # sf
g: "y" # na
"#,
        ),
        (
            r#".m as $v | .items[1] | {"i": $v, "g": .g} | select(.i | line >= 0)"#,
            r#"i:
  # hb
  b: 1 # one
  c: {d: 'q', e: [1, 2]}
  "f": "s" # sf
g: "y" # na
"#,
        ),
        (
            r#".m as $v | {"i": $v} | .i | select(line >= 0)"#,
            r#"# hb
b: 1 # one
c: {d: 'q', e: [1, 2]}
"f": "s" # sf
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
