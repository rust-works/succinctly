//! #4712: an element of a whole list keeps its node through `sort`, `sort_by`, `reverse`, `unique`,
//! `unique_by` and a `map` that picks nodes, as an element of a slice does (#8488).
//!
//! Every expected line was captured from yq v4.53.3 (`-o=json -I=0`).

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = r#"name: app
items:
  # head three
  - id: 3 # three
    n: "c"
    t: [x, y]
  - id: 1
    n: a # na
    t: [z]
  - &two {id: 2, n: 'b', t: []} # two
nums:
  - 5
  - 0x3 # k
  - 4
strs: [b, "a", 'c']
"#;

fn check(rows: &[(&str, &[&str])]) -> Result<()> {
    for (filter, lines) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        let got: Vec<&str> = stdout.lines().collect();
        assert_eq!(&got, lines, "{filter}");
    }
    Ok(())
}

#[test]
fn a_sorted_list_keeps_its_nodes() -> Result<()> {
    check(&[
        (
            ".items | sort_by(.id) | .[] | line",
            &["7", "10", "4"],
        ),
        (
            ".items | sort_by(.id) | .[0] | line",
            &["7"],
        ),
        (
            ".items | sort_by(.id) | .[-1] | [line, column]",
            &["[4,5]"],
        ),
        (
            ".items | sort_by(.id) | .[] | [line, column, style, line_comment, head_comment, tag, key, path]",
            &[r#"[7,5,"","","","!!map",0,["items",0]]"#, r#"[10,5,"flow","two","","!!map",1,["items",1]]"#, r#"[4,5,"","","head three","!!map",2,["items",2]]"#],
        ),
        (
            ".items | sort_by(.id) | .[0].n | [line, column, line_comment, style, key, path]",
            &[r#"[8,8,"na","","n",["items",0,"n"]]"#],
        ),
        (
            ".items | sort_by(.id) | .[] | .n | line",
            &["8", "10", "5"],
        ),
        (
            ".items | sort_by(.id) | .[] | .n | key | line",
            &["8", "10", "5"],
        ),
        (
            ".items | sort_by(.id) | .[] | select(line > 5) | .n",
            &[r#""a""#, r#""b""#],
        ),
        (
            r#".items | sort_by(.id) | .[] | .n | select(line > 0) | key + "z""#,
            &[r#""nz""#, r#""nz""#, r#""nz""#],
        ),
        (
            ".items | sort_by(.id) | map(line)",
            &["[7,10,4]"],
        ),
        (
            ".items | sort_by(.id) | filter(line > 5) | length",
            &["2"],
        ),
        (
            ".items | sort_by(.id) | (.[0], .[1]) | line",
            &["7", "10"],
        ),
        (
            ".items | sort_by(.id) | reverse | .[] | line",
            &["4", "10", "7"],
        ),
        (
            ".items | sort_by(.id) | .[1:] | .[] | line",
            &["10", "4"],
        ),
        (
            ".nums | sort | .[] | [., line, line_comment]",
            &[r#"[3,13,"k"]"#, r#"[4,14,""]"#, r#"[5,12,""]"#],
        ),
        (
            ".strs | sort | .[] | [line, column, style]",
            &[r#"[15,11,"double"]"#, r#"[15,8,""]"#, r#"[15,16,"single"]"#],
        ),
        (
            ".items | reverse | .[] | [line, line_comment]",
            &[r#"[10,"two"]"#, r#"[7,""]"#, r#"[4,""]"#],
        ),
        (
            ".items | unique_by(.n) | .[] | [line, line_comment]",
            &[r#"[4,""]"#, r#"[7,""]"#, r#"[10,"two"]"#],
        ),
    ])
}

#[test]
fn a_mapped_list_keeps_the_nodes_it_picks() -> Result<()> {
    check(&[
        (".items | map(select(.id > 1)) | .[] | line", &["4", "10"]),
        (
            ".items | map(select(.id > 1)) | .[] | [line, key, path, line_comment]",
            &[r#"[4,0,[0],""]"#, r#"[10,1,[1],"two"]"#],
        ),
        (
            ".items | map(select(.id > 1)) | .[] | select(line > 5) | .n",
            &[r#""b""#],
        ),
        (
            ".items | map(select(.id > 1)) | sort_by(.id) | .[] | line",
            &["10", "4"],
        ),
        (
            ".items | map(.n) | .[] | [., line, line_comment, style]",
            &[
                r#"["c",5,"","double"]"#,
                r#"["a",8,"na",""]"#,
                r#"["b",10,"","single"]"#,
            ],
        ),
        (".items | map(.n) | sort | .[] | line", &["8", "10", "5"]),
        (
            ".items | map(.t[0]) | .[] | [., line]",
            &[r#"["x",6]"#, r#"["z",9]"#, "[null,0]"],
        ),
        (
            ".items[0] | map(.) | .[] | [line, key, path]",
            &["[4,0,[0]]", "[5,1,[1]]", "[6,2,[2]]"],
        ),
    ])
}

#[test]
fn what_was_right_is_unchanged() -> Result<()> {
    check(&[
        (".items | sort_by(.id) | line", &["4"]),
        (".items | sort_by(.id) | .[0] | parent | line", &["4"]),
        (".items | sort_by(.id) | .[] | key | line", &["0", "0", "0"]),
        (
            ".items | map(select(.id > 1)) | [line, style, path]",
            &[r#"[0,"",[]]"#],
        ),
        (
            ".items | map(.zz) | .[] | [., line]",
            &["[null,0]", "[null,0]", "[null,0]"],
        ),
        (
            ".items | sort_by(.id) | select(line > 0) | key",
            &[r#""items""#],
        ),
        (
            r#".items | sort_by(.id) | select(line > 0) | key + "z""#,
            &[r#""itemsz""#],
        ),
        (
            ".items | sort_by(.id) | select(line > 0) | key | upcase",
            &[r#""ITEMS""#],
        ),
        (
            ".items | sort_by(.id) | select(line > 0) | key | length",
            &["5"],
        ),
        (
            r#".items | reverse | select(line_comment == "") | key + "z""#,
            &[r#""itemsz""#],
        ),
        (".items | map(tag) | .[] | line", &["0", "0", "0"]),
        (".items | sort_by(.id) | .[5] | line", &["0"]),
        (
            "(.items | sort_by(.id) | .[0] | select(line < 90)) as $i | $i | [.n, key]",
            &[r#"["a",0]"#],
        ),
        (
            r#"[(.items | sort_by(.id) | .[0] | select(line < 90)) | {"k": key, "n": .n}]"#,
            &[r#"[{"k":0,"n":"a"}]"#],
        ),
    ])
}
