//! #4712: the elements of a `group_by`'s groups and of a flattened list, and the values that a
//! `with_entries` hands on, keep their nodes for `line`, `column`, comments, `style` and `anchor`.
//!
//! Every expected line was captured from yq v4.53.3 (`-o=json -I=0`).

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = r#"name: app
items:
  # head three
  - id: 3 # three
    g: x
    t: [x, y]
  - id: 1
    g: "y" # na
    t: [z]
  - &two {id: 2, g: 'x', t: []} # two
nums:
  - [5, 6] # pair
  - 0x3 # k
  - [4, [7]] # q
m:
  # hb
  b: 1 # one
  c: &cc {d: 'q', e: [1, 2]}
  # hf
  "f": "s" # sf
  g:
    # hh
    h: !!str 5 # hc
    i: |
      x
    # foot i
dup: {a: 1, b: 2, a: 3}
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
fn the_groups_of_group_by_keep_their_nodes() -> Result<()> {
    check(&[
        (".items | group_by(.g) | .[] | .[] | line", &["4", "10", "7"]),
        (".items | group_by(.g) | .[] | .[] | [line, column, line_comment, head_comment, style, anchor, tag, key, path]", &[r#"[4,5,"","head three","","","!!map",0,["items",0,0]]"#, r#"[10,5,"two","","flow","two","!!map",1,["items",0,1]]"#, r#"[7,5,"","","","","!!map",0,["items",1,0]]"#]),
        (".items | group_by(.g) | .[] | .[] | select(line > 5) | .id", &["2", "1"]),
        (".items | group_by(.g) | .[0][1].g | [line, column, style, path]", &[r#"[10,21,"single",["items",0,1,"g"]]"#]),
        (".items | group_by(.g) | .[-1][-1] | [line, column]", &["[7,5]"]),
        (".items | group_by(.g) | .[] | map(line)", &["[4,10]", "[7]"]),
        (".items | group_by(.g) | .[] | [.[] | line]", &["[4,10]", "[7]"]),
        (".items | group_by(.g) | .[] | sort_by(.id) | .[0] | line", &["10", "7"]),
        (".items | group_by(.g) | .[] | filter(line > 5) | length", &["1", "1"]),
        (".items | group_by(.g) | flatten | .[] | line", &["4", "10", "7"]),
        (r#".items | group_by(.g) | .[] | {"g": .[0].g, "l": (.[0] | line)}"#, &[r#"{"g":"x","l":4}"#, r#"{"g":"y","l":7}"#]),
        (".items | group_by(line) | .[] | .[0] | line", &["4", "7", "10"]),
        (".items | group_by(.t | length) | .[] | .[0].t | [line, style]", &[r#"[6,"flow"]"#, r#"[9,"flow"]"#, r#"[10,"flow"]"#]),
    ])
}

#[test]
fn a_flattened_list_keeps_its_nodes() -> Result<()> {
    check(&[
        (
            ".nums | flatten | .[] | line",
            &["12", "12", "13", "14", "14"],
        ),
        (
            ".nums | flatten | .[] | [., line, column, line_comment, style, key, path]",
            &[
                r#"[5,12,6,"","",0,["nums",0]]"#,
                r#"[6,12,9,"","",1,["nums",1]]"#,
                r#"[3,13,5,"k","",2,["nums",2]]"#,
                r#"[4,14,6,"","",3,["nums",3]]"#,
                r#"[7,14,10,"","",4,["nums",4]]"#,
            ],
        ),
        (
            ".nums | flatten(1) | .[-1] | [line, column, style, path]",
            &[r#"[14,9,"flow",["nums",4]]"#],
        ),
        (
            ".nums | flatten(1) | .[-1][0] | [line, path]",
            &[r#"[14,["nums",4,0]]"#],
        ),
        (
            ".nums | flatten(0) | .[] | [line, line_comment]",
            &[r#"[12,"pair"]"#, r#"[13,"k"]"#, r#"[14,"q"]"#],
        ),
        (".nums | flatten | .[] | select(line > 13)", &["4", "7"]),
        (".nums | flatten | map(line)", &["[12,12,13,14,14]"]),
        (
            ".nums | flatten | sort | .[] | line",
            &["13", "14", "12", "12", "14"],
        ),
    ])
}

#[test]
fn with_entries_keeps_the_nodes_of_its_values() -> Result<()> {
    check(&[
        (".m | with_entries(.) | .b | line", &["17"]),
        (".m | with_entries(.) | .[] | [line, column, line_comment, head_comment, foot_comment, style, anchor, key, path]", &[r#"[17,6,"one","","","","","b",["b"]]"#, r#"[18,6,"","","","flow","cc","c",["c"]]"#, r#"[20,8,"sf","","","double","","f",["f"]]"#, r#"[23,5,"","","","","","g",["g"]]"#]),
        (".m | with_entries(.) | .g.h | [line, column, line_comment, style, tag, key, path]", &[r#"[23,8,"hc","tagged","!!str","h",["g","h"]]"#]),
        (".m | with_entries(.) | .c.e | .[] | [line, column]", &["[18,23]", "[18,26]"]),
        (".m | with_entries(.) | .[] | select(line > 17) | path", &[r#"["c"]"#, r#"["f"]"#, r#"["g"]"#]),
        (".m | with_entries(.) | map(line)", &["[17,18,20,23]"]),
        (".m | with_entries(.) | map_values(line)", &[r#"{"b":17,"c":18,"f":20,"g":23}"#]),
        (r#".m | with_entries(select(.key != "b")) | .[] | [line, column, line_comment, style, anchor, key, path]"#, &[r#"[18,6,"","flow","cc","c",["c"]]"#, r#"[20,8,"sf","double","","f",["f"]]"#, r#"[23,5,"","","","g",["g"]]"#]),
        (r#".m | with_entries(select(.value | tag == "!!map")) | .[] | [line, anchor, path]"#, &[r#"[18,"cc",["c"]]"#, r#"[23,"",["g"]]"#]),
        (r#".m | with_entries(select(.key != "b") | select(.key != "f")) | .[] | line"#, &["18", "23"]),
        (r#".m | with_entries(.key |= "z" + .) | .[] | [line, column, line_comment, style, anchor, key, path]"#, &[r#"[17,6,"one","","","zb",["zb"]]"#, r#"[18,6,"","flow","cc","zc",["zc"]]"#, r#"[20,8,"sf","double","","zf",["zf"]]"#, r#"[23,5,"","","","zg",["zg"]]"#]),
        (r#".m | with_entries(.key = "z" + .key) | .zc.d | [line, column, style]"#, &[r#"[18,14,"single"]"#]),
        (r#".m | with_entries(.key += "_") | .c_.e | .[] | line"#, &["18", "18"]),
        ("with_entries(.) | .m.b | line", &["17"]),
        (r#"with_entries(select(.key == "nums")) | .nums | .[] | line"#, &["12", "13", "14"]),
        ("with_entries(.) | .items[1].g | line_comment", &[r#""na""#]),
    ])
}

#[test]
fn a_comma_after_the_stage_keeps_the_nodes() -> Result<()> {
    check(&[
        (".m | with_entries(.) | (.b, .c) | line", &["17", "18"]),
        (
            ".m | with_entries(.) | (.b, .c) | [line, column, line_comment, style, anchor]",
            &[r#"[17,6,"one","",""]"#, r#"[18,6,"","flow","cc"]"#],
        ),
        (
            ".m | with_entries(.) | (.b, .zz, .c.e[1]) | line",
            &["17", "0", "18"],
        ),
        (".m | with_entries(.) | (., .c) | line", &["0", "18"]),
        (
            ".m | with_entries(.) | (.b, .c) | (line, column)",
            &["17", "18", "6", "6"],
        ),
        (
            ".m | with_entries(.) | (.b, .c) | select(line > 17)",
            &[r#"{"d":"q","e":[1,2]}"#],
        ),
        (
            r#".m | with_entries(select(.key != "b")) | (.b, .c, .g.h) | line"#,
            &["0", "18", "23"],
        ),
        (
            r#".m | with_entries(.key |= "z" + .) | (.zb, .zc) | line"#,
            &["17", "18"],
        ),
        (".m | (with_entries(.), .) | .b | line", &["17", "17"]),
        ("with_entries(.) | (.m, .items[1]) | line", &["17", "7"]),
        (
            ".items | group_by(.g) | (.[0][1], .[1][0]) | line",
            &["10", "7"],
        ),
        (".nums | flatten | (.[0], .[3]) | line", &["12", "14"]),
    ])
}

#[test]
fn what_was_right_is_unchanged() -> Result<()> {
    check(&[
        (".items | group_by(.g) | line", &["0"]),
        (".items | group_by(.g) | .[] | [line, column, style, key, path]", &[r#"[0,0,"",0,["items",0]]"#, r#"[0,0,"",1,["items",1]]"#]),
        (".items | group_by(.g) | .[5] | line", &["0"]),
        (".items | group_by(.g) | .[0][7] | line", &["0"]),
        (".items | group_by(.g) | .[0][0].zz | line", &["0"]),
        (".items | group_by(.g) | .[] | select(line == 0) | length", &["2", "1"]),
        (".items | group_by(.g) | .[] | .[] | select(line > 90) | 3", &["3"]),
        (".items | group_by(.g) | .[] | (line, 3)", &["0", "0", "3", "3"]),
        (".nums | flatten | [line, column, style, key, path]", &[r#"[12,3,"","nums",["nums"]]"#]),
        (".nums | flatten | .[9] | line", &["0"]),
        (".m | with_entries(.) | [line, column, line_comment, head_comment, style, anchor, path]", &[r#"[0,0,"","","","",[]]"#]),
        (".m | with_entries(.) | .zz | line", &["0"]),
        (r#".m | with_entries(select(.key == "nope")) | .b | line"#, &["0"]),
        (r#".m | with_entries(.key |= "z" + .) | .b | line"#, &["0"]),
        (".zz | with_entries(.) | (.b, .c) | [line, path]", &["[]"]),
        (".m | with_entries(.) | (.b, .c) | tag", &[r#""!!int""#, r#""!!map""#]),
        (".m | with_entries(.) | to_entries | .[] | line", &["0", "0", "0", "0"]),
        (".m | with_entries(.) | select(line == 0) | .b", &["1"]),
    ])
}

/// The groups themselves are printed as before, with what their elements were written with.
#[test]
fn a_group_is_printed_as_it_was() -> Result<()> {
    let filter = ".items | group_by(.g) | .[] | select(line == 0)";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        r#"# head three
- id: 3 # three
  g: x
  t: [x, y]
- &two {id: 2, g: 'x', t: []} # two
- id: 1
  g: "y" # na
  t: [z]
"#
    );
    Ok(())
}

/// A key written twice has two nodes for one field, so its values stay without one.
#[test]
fn a_repeated_key_takes_no_node_of_another_entry() -> Result<()> {
    let filter = ".dup | with_entries(select(.value > 1)) | .[] | [., line]";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!(code, 0, "{stderr}");
    // yq v4.53.3 answers 27 for both.
    assert_eq!(stdout, "[2,0]\n[3,0]\n");
    Ok(())
}
