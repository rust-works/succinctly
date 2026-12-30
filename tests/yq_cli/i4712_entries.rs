//! #4712: a `with_entries` that both drops entries and writes keys, and one over a sequence, hand on
//! the nodes of the values for `line`, `column`, comments, `style` and `anchor`.
//!
//! Every expected line was captured from yq v4.53.3 (`-o=json -I=0`), but for the last test's.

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
m:
  # hb
  b: 1 # one
  c: &cc {d: 'q', e: [1, 2]}
  # hf
  "f": "s" # sf
  g:
    # hh
    h: !!str 5 # hc
dup: {a: 1, b: 2, a: 3}
odd:
  -
  - # late
    k: 1
  - - 7
    - 8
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
fn a_body_that_drops_entries_and_writes_keys_keeps_the_nodes() -> Result<()> {
    check(&[
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | .[] | [line, column, line_comment, style, anchor, key, path]"#,
            &[
                r#"[14,6,"","flow","cc","C",["C"]]"#,
                r#"[16,8,"sf","double","","F",["F"]]"#,
                r#"[19,5,"","","","G",["G"]]"#,
            ],
        ),
        (
            r#".m | with_entries(.key |= "z" + . | select(.key != "zb")) | .[] | [line, column, line_comment, style, anchor, key, path]"#,
            &[
                r#"[14,6,"","flow","cc","zc",["zc"]]"#,
                r#"[16,8,"sf","double","","zf",["zf"]]"#,
                r#"[19,5,"","","","zg",["zg"]]"#,
            ],
        ),
        (
            r#".m | with_entries(.key |= upcase | select(.key != "B")) | .G.h | [line, column, line_comment]"#,
            &[r#"[19,8,"hc"]"#],
        ),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | .C.e | .[] | [line, column]"#,
            &["[14,23]", "[14,26]"],
        ),
        (
            r#".m | with_entries(select(.value | line > 15) | .key |= "x" + .) | .[] | [line, key]"#,
            &[r#"[16,"xf"]"#, r#"[19,"xg"]"#],
        ),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase | select(.key != "G") | .key += "1") | .[] | [line, key]"#,
            &[r#"[14,"C1"]"#, r#"[16,"F1"]"#],
        ),
        (
            r#".m | with_entries(. | select(.key != "b") | . | .key |= upcase | .) | .[] | line"#,
            &["14", "16", "19"],
        ),
        (
            r#".m | with_entries(select(.key == "b") | .key = "c") | .c | [., line]"#,
            &["[1,13]"],
        ),
        (
            r#".m | with_entries(select(.key == "c") | .key = "b") | .b | line"#,
            &["14"],
        ),
        (
            r#".m | with_entries(select(.key == ("b", "c")) | .key |= "z" + .) | .[] | line"#,
            &["13", "14"],
        ),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | (.C, .G) | line"#,
            &["14", "19"],
        ),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | .[] | select(line > 15) | key"#,
            &[r#""F""#, r#""G""#],
        ),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | map_values(line)"#,
            &[r#"{"C":14,"F":16,"G":19}"#],
        ),
        (
            r#"with_entries(select(.key == "m") | .key = "n") | .n.b | line"#,
            &["13"],
        ),
    ])
}

#[test]
fn a_sequence_keeps_the_nodes_of_its_elements() -> Result<()> {
    check(&[
        (
            ".items | with_entries(.) | .[] | [line, column, line_comment, style, anchor, key]",
            &[
                r#"[4,5,"","","",0]"#,
                r#"[7,5,"","","",1]"#,
                r#"[10,5,"two","flow","two",2]"#,
            ],
        ),
        (".items | with_entries(.) | .[1] | line", &["7"]),
        (r#".items | with_entries(.) | .["1"] | line"#, &["7"]),
        (
            ".items | with_entries(.) | .[].g | [line, line_comment]",
            &[r#"[5,""]"#, r#"[8,"na"]"#, r#"[10,""]"#],
        ),
        (".items | with_entries(.) | map(line)", &["[4,7,10]"]),
        (
            ".items | with_entries(.) | (.[0], .[2]) | line",
            &["4", "10"],
        ),
        (
            ".items | with_entries(.) | .[] | select(line > 5) | .id",
            &["1", "2"],
        ),
        (
            ".items | with_entries(select(.key > 0)) | .[] | [line, key]",
            &["[7,1]", "[10,2]"],
        ),
        (
            ".items | with_entries(select(.value.id > 1)) | .[] | line",
            &["4", "10"],
        ),
        (
            r#".items | with_entries(.key |= "i" + tostring) | .[] | [line, key, path]"#,
            &[
                r#"[4,"i0",["i0"]]"#,
                r#"[7,"i1",["i1"]]"#,
                r#"[10,"i2",["i2"]]"#,
            ],
        ),
        (
            r#".items | with_entries(.key |= "i" + tostring) | .i1.g | line"#,
            &["8"],
        ),
        (
            ".items | with_entries(.key = .value.id) | .[] | [line, key]",
            &["[4,3]", "[7,1]", "[10,2]"],
        ),
        (
            r#".items | with_entries(select(.key > 0) | .key |= "i" + tostring) | .[] | [line, key, path]"#,
            &[r#"[7,"i1",["i1"]]"#, r#"[10,"i2",["i2"]]"#],
        ),
        (
            ".items | with_entries(.key = .value.id | select(.key > 1)) | .[] | [line, key]",
            &["[4,3]", "[10,2]"],
        ),
        (
            ".odd | with_entries(.) | .[] | [line, column]",
            &["[22,4]", "[24,5]", "[25,5]"],
        ),
        (
            ".odd | with_entries(.) | .[2][1] | [line, column]",
            &["[26,7]"],
        ),
        (
            ".items | with_entries(.) | .[] | (line, 3)",
            &["4", "7", "10", "3", "3", "3"],
        ),
        (
            ".items | with_entries(.) | .[] | .t[0] | line",
            &["6", "9", "0"],
        ),
    ])
}

#[test]
fn what_was_right_is_unchanged() -> Result<()> {
    check(&[
        (
            r#".m | with_entries(select(.key == "nope") | .key = "x") | .x | line"#,
            &["0"],
        ),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | [line, column, style]"#,
            &[r#"[0,0,""]"#],
        ),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | .c | line"#,
            &["0"],
        ),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | .zz | line"#,
            &["0"],
        ),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | .[] | tag"#,
            &[r#""!!map""#, r#""!!str""#, r#""!!map""#],
        ),
        (
            ".items | with_entries(.) | [line, column, style, key]",
            &[r#"[0,0,""]"#],
        ),
        (".items | with_entries(.) | .[7] | line", &["0"]),
        (
            ".items | with_entries(.) | .[] | tag",
            &[r#""!!map""#, r#""!!map""#, r#""!!map""#],
        ),
        (
            ".items | with_entries(.) | select(line == 0) | keys",
            &["[0,1,2]"],
        ),
        (".items[2].t | with_entries(.) | [.[] | line]", &["[]"]),
        (
            r#".m | with_entries(select(.key != "b") | .key |= upcase) | select(line == 0)"#,
            &[r#"{"C":{"d":"q","e":[1,2]},"F":"s","G":{"h":"5"}}"#],
        ),
        (
            ".items | with_entries(.) | to_entries | .[] | line",
            &["0", "0", "0"],
        ),
    ])
}

/// Two entries for one key leave no telling which node a field is, so they stay without one, where
/// yq answers the line of a node.
#[test]
fn two_entries_for_one_key_have_no_node() -> Result<()> {
    check(&[
        (
            r#".m | with_entries(select(.key != "b") | .key = "x") | .[] | line"#,
            &["0"],
        ),
        (
            r#".m | with_entries(.key = "x" | select(.value == 1)) | .[] | line"#,
            &["0"],
        ),
        (
            r#".dup | with_entries(select(.value > 1) | .key |= "z" + .) | .[] | [., line]"#,
            &["[2,0]", "[3,0]"],
        ),
    ])
}
