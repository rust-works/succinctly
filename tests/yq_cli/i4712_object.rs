//! #4712: the first field of a mapping the filter constructs is the document's node as it is, for
//! `line`, `column`, comments, `style` and `anchor`.
//!
//! Every expected line was captured from yq v4.53.3 (`-o=json -I=0`), but for `other_constructions_have_no_node`'s.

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
    t: [a, b]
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
fn the_first_field_of_a_mapping_literal_is_the_node_it_was_read_from() -> Result<()> {
    check(&[
        (r#"{"a": .m.b} | .a | line"#, &["4"]),
        (
            r#"{"a": .m.b} | .a | [line, column, line_comment, style, anchor]"#,
            &[r#"[4,6,"one","",""]"#],
        ),
        (r#"{"a": .m} | .a.b | line"#, &["4"]),
        (r#"{"a": .m} | .a.c.e[1] | [line, column]"#, &["[5,22]"]),
        (
            r#"{"a": .m} | .a.c | [line, column, style]"#,
            &[r#"[5,6,"flow"]"#],
        ),
        (
            r#"{"a": .m} | .a[] | [line, key, path]"#,
            &[
                r#"[4,"b",["a","b"]]"#,
                r#"[5,"c",["a","c"]]"#,
                r#"[6,"f",["a","f"]]"#,
            ],
        ),
        (
            r#"{"a": .m} | .a | .[] | select(line > 4) | key"#,
            &[r#""c""#, r#""f""#],
        ),
        (r#"{"a": .} | .a.m.b | line"#, &["4"]),
        (r#"{"a": .n} | .a | [line, column]"#, &["[14,4]"]),
        (r#"{"a": .s} | .a | [line, column]"#, &["[15,4]"]),
        (
            r#"{"a": .items[1]} | .a.g | [line, line_comment, style]"#,
            &[r#"[12,"na","double"]"#],
        ),
        (r#"{"a": .items} | .a[1].id | line"#, &["11"]),
        (r#"{"a": .items} | .a[] | line"#, &["8", "11"]),
        (r#"{"a": (.m | .b)} | .a | line"#, &["4"]),
        (r#".m | {"a": .b} | .a | line"#, &["4"]),
        (r#".m | {"a": .} | .a.f | [line, column]"#, &["[6,8]"]),
        (r#".items[] | {"i": .id} | .i | line"#, &["8", "11"]),
        (
            r#".items[] | {"i": .id, "g": .g} | .i | [line, line_comment]"#,
            &[r#"[8,"three"]"#, r#"[11,""]"#],
        ),
        (
            r#".items[] | {"i": .id, "g": .g} | select(.i | line > 9) | .g"#,
            &[r#""y""#],
        ),
        (
            r#".items[] | {"i": .id, "t": .t[]} | .i | line"#,
            &["8", "8"],
        ),
    ])
}

#[test]
fn a_later_field_has_no_line() -> Result<()> {
    check(&[
        (r#"{"a": .m.b, "z": .name} | .[] | line"#, &["4", "0"]),
        (
            r#"{"a": .m.b, "z": .name} | .z | [line, column]"#,
            &["[0,0]"],
        ),
        (r#"{"z": 1, "a": .m} | .a.b | line"#, &["0"]),
        (r#"{"a": .m, "z": .items} | .a.c.d | line"#, &["5"]),
        (r#"{"a": .m, "z": .items} | [.[] | line]"#, &["[4,0]"]),
        (
            r#"{"a": .m.b, "z": .name} | map_values(line)"#,
            &[r#"{"a":4,"z":0}"#],
        ),
        (r#"{"a": .m.b, "z": .name} | map(line)"#, &["[4,0]"]),
    ])
}

#[test]
fn a_read_inside_a_stage_answers_too() -> Result<()> {
    check(&[
        (r#"{"a": .m.b} | {"l": (.a | line)}"#, &[r#"{"l":4}"#]),
        (r#"{"a": .m.b} | (.a | line) + 1"#, &["5"]),
        (r#"{"a": .m.b} | "line \(.a | line)""#, &[r#""line 4""#]),
        (r#"{"a": .m.b} | .a | line | tostring"#, &[r#""4""#]),
        (r#"{"a": .m.b} | select(.a | line == 4)"#, &[r#"{"a":1}"#]),
        (r#"{"a": .m.b} | .a | select(line > 99) | [line]"#, &["[]"]),
    ])
}

#[test]
fn what_was_right_is_unchanged() -> Result<()> {
    check(&[
        (r#"{"a": .m.b} | line"#, &["0"]),
        (
            r#"{"a": .m.b} | [line, column, style, path]"#,
            &[r#"[0,0,"",[]]"#],
        ),
        (r#"{"a": .m.b} | keys | .[] | line"#, &["0"]),
        (r#"{"a": .m.b} | .a | key | line"#, &["0"]),
        (r#"{"a": .m.b} | .a | tag | line"#, &["0"]),
        (r#"{"a": .m.b} | .a | tostring | line"#, &["0"]),
        (r#"{"a": .m.b} | .q | line"#, &["0"]),
        (r#"{"a": .m.nope} | .a | line"#, &["0"]),
        (r#"{"a": .m.nope, "z": .m.b} | .z | line"#, &["0"]),
        (r#"{"a": 1, "z": .m.b} | .[] | line"#, &["0", "0"]),
        (
            r#"{"a": .items[0].id, "b": .items[0].id.x} | .a | line"#,
            &[],
        ),
        (r#"{"a": .items[0]} | .a + {"id": 9} | .id | line"#, &["0"]),
        (r#"{"a": .items[0]} | . + {"a": 9} | .a | line"#, &["0"]),
        (
            r#".items[] | {"i": .id} | select(.i | line > 9) | {"k": 1} | .k | . + 1"#,
            &["2"],
        ),
        (
            r#"{"a": .items[0]} | {"z": 1, "b": .a} | .b.id | line"#,
            &["0"],
        ),
        (r#"{"a": .m.b, "z": .name} | .a"#, &["1"]),
    ])
}

/// Two fields for one key leave the node of the first with the comments of the last, and a value
/// made of a node keeps some of its metadata, by rules of its own. Such reads stay without a node,
/// where yq answers a line.
#[test]
fn other_constructions_have_no_node() -> Result<()> {
    check(&[
        (r#"{"a": .m.b, "a": .name} | .a | line"#, &["0"]),
        (r#"{"a": .m.b + 1} | .a | line"#, &["0"]),
        (r"{(.name): .m.b} | .app | line", &["0"]),
        (r#"{"a": .items[0]} | .a * {"id": 9} | .id | line"#, &["0"]),
        (
            r#"{"a": .m.b, "z": .name} | [.z, (.a | line)]"#,
            &[r#"["app",0]"#],
        ),
    ])
}

/// A stage that puts the node in a value of its own (`map(.)`, `[.w]`, `{"k": .w}`) keeps its tag,
/// quotes and comments in YAML output, and so does a node that the pipe steps to after a read.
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
    const PIPE: &str = r#".items[] | {"i": .id, "t": .u, "w": .w}"#;
    let mut wrong = Vec::new();
    for (rest, expected) in [
        (
            r#"select(.i | line_comment == "") | .t | map(.)"#,
            r#"# hu
- !foo a # ua
- "b"
['c', !bar d]
"#,
        ),
        (
            r#"select(.i | line_comment == "") | [.w]"#,
            r#"- !foo "s" # ws
- 'q' # wq
"#,
        ),
        (
            r#"select(.i | line_comment == "") | {"k": .w}"#,
            r#"k: !foo "s" # ws
k: 'q' # wq
"#,
        ),
        (
            r"select(.i | line > 7) | .t",
            r"['c', !bar d]
",
        ),
        (
            r"select(.i | line > 1)",
            r#"i: 1
t:
  # hu
  - !foo a # ua
  - "b"
w: !foo "s" # ws
i: 2
t: ['c', !bar d]
w: 'q' # wq
"#,
        ),
        (
            r"select(.i | line < 7) | .t",
            r#"# hu
- !foo a # ua
- "b"
"#,
        ),
        (
            r#"select(.i | line > 7) | {"k": 1}"#,
            r"k: 1
",
        ),
        (
            r"select(.i | line > 7) | .t | [line, length]",
            r"- 0
- 2
",
        ),
    ] {
        let filter = format!("{PIPE} | {rest}");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(&filter, DOC, &[])?;
        if code != 0 || stdout != expected {
            wrong.push(format!(
                "{filter}: {stdout:?}, expected {expected:?} {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
