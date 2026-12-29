//! #8488: an element of a slice keeps its node through a stage that rebuilds the list: `reverse`,
//! the sorts, `group_by`, `unique`, `flatten`, `map`, `filter` and `[...]`.
//!
//! Every expected line was captured from yq v4.53.3 (`-o=json -I=0`).

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

/// An alias, a tag, comments and a flow sequence among the elements.
const ALIASES: &str = concat!(
    "k: 1\n",
    "j: 3\n",
    "a: &arr\n",
    "  - &one {p: 1} # line of one\n",
    "  # head of two\n",
    "  - two # line of two\n",
    "  - *one # line of alias\n",
    "  - !!str 3 # tagged\n",
    "  - [3, 4]\n",
    "  # foot of a\n",
    "c: *arr\n",
);

/// The same shapes with no alias in the document.
const PLAIN: &str = concat!(
    "k: 1\n",
    "j: 3\n",
    "a: # head\n",
    "  - {p: 1} # line of one\n",
    "  # head of two\n",
    "  - two # line of two\n",
    "  - {p: 2} # line of three\n",
    "  - !!str 3 # tagged\n",
    "  - [3, 4]\n",
    "  # foot of a\n",
    "z: 9\n",
);

fn check(doc: &str, rows: &[(&str, &[&str])]) -> Result<()> {
    for (filter, lines) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        let got: Vec<&str> = stdout.lines().collect();
        assert_eq!(&got, lines, "{filter}");
    }
    Ok(())
}

#[test]
fn a_rebuilt_slice_keeps_its_nodes_beside_an_alias() -> Result<()> {
    check(ALIASES, &[
        (".a[1:] | reverse | .[] | [key, line, line_comment, path]", &[r#"[0,9,"",["a",0]]"#, r#"[1,8,"tagged",["a",1]]"#, r#"[2,7,"line of alias",["a",2]]"#, r#"[3,6,"line of two",["a",3]]"#]),
        (".a[1:] | sort | .[] | [key, line]", &["[0,9]", "[1,8]", "[2,7]", "[3,6]"]),
        (".a[1:] | sort_by(tag) | .[] | [line, line_comment, style, tag, kind, key, path]", &[r#"[7,"line of alias","","","alias",0,["a",0]]"#, r#"[9,"","flow","!!seq","seq",1,["a",1]]"#, r#"[6,"line of two","","!!str","scalar",2,["a",2]]"#, r#"[8,"tagged","tagged","!!str","scalar",3,["a",3]]"#]),
        (".a[1:] | group_by(tag) | .[] | [key, path, (.[] | line)]", &[r#"[0,["a",0],6,8]"#, r#"[1,["a",1],7]"#, r#"[2,["a",2],9]"#]),
        (".a[1:] | unique | .[] | [key, line]", &["[0,6]", "[1,7]", "[2,8]", "[3,9]"]),
        (".a[1:] | unique_by(tag) | .[] | [key, line, line_comment]", &[r#"[0,6,"line of two"]"#, r#"[1,7,"line of alias"]"#, r#"[2,9,""]"#]),
        (".a[1:] | flatten | .[] | [key, line]", &["[0,6]", "[1,7]", "[2,8]", "[3,9]", "[4,9]"]),
        (".a[1:] | map(.) | .[] | [line, line_comment, style, tag, kind, key, path]", &[r#"[6,"line of two","","!!str","scalar",0,[0]]"#, r#"[7,"line of alias","","","alias",1,[1]]"#, r#"[8,"tagged","tagged","!!str","scalar",2,[2]]"#, r#"[9,"","flow","!!seq","seq",3,[3]]"#]),
        (".a[1:] | map(select(line > 6)) | .[] | [key, line, path]", &["[0,7,[0]]", "[1,8,[1]]", "[2,9,[2]]"]),
        (".a[1:] | [.[] | select(line > 6)] | .[] | [key, line]", &["[0,7]", "[1,8]", "[2,9]"]),
        (".a[1:] | [.[2], .[0]] | .[] | [line, line_comment, style, tag, kind, key, path]", &[r#"[8,"tagged","tagged","!!str","scalar",0,["a",0]]"#, r#"[6,"line of two","","!!str","scalar",1,["a",1]]"#]),
        (".a[1:] | [.[0], 5] | .[] | line", &["6", "0"]),
        (".a[1:] | [[.[0]]] | .[0] | .[0] | line", &["6"]),
        (".a[1:] | reverse | map(line)", &["[9,8,7,6]"]),
        (".a[1:] | reverse | .[] | select(line < 8)", &[r#"{"p":1}"#, r#""two""#]),
        (".a[1:] | filter(line > 6)", &[r#"[{"p":1},"3",[3,4]]"#]),
        (r#".a[1:] | filter(line_comment == "tagged")"#, &[r#"["3"]"#]),
        (".a[1:] | filter(line > 6) | length", &["3"]),
        (".a[1:] | filter(line > 6) | .[] | [line, line_comment, style, tag, kind, key, path]", &[r#"[7,"line of alias","","","alias",0,[0]]"#, r#"[8,"tagged","tagged","!!str","scalar",1,[1]]"#, r#"[9,"","flow","!!seq","seq",2,[2]]"#]),
        (".a[1:] | reverse | filter(line > 6)", &[r#"[[3,4],"3",{"p":1}]"#]),
        (".a[1:] as $s | $s | filter(line > 6)", &[r#"[{"p":1},"3",[3,4]]"#]),
        (".a[1:] | to_entries | filter(.value | line == 7) | .[] | .key", &["1"]),
        (".a[1:] | to_entries | map(select(.key == 1)) | .[] | .value | line", &["7"]),
    ])
}

#[test]
fn a_rebuilt_slice_keeps_its_nodes() -> Result<()> {
    check(PLAIN, &[
        (".a[1:] | reverse | .[] | [key, line, line_comment, path]", &[r#"[0,9,"",["a",0]]"#, r#"[1,8,"tagged",["a",1]]"#, r#"[2,7,"line of three",["a",2]]"#, r#"[3,6,"line of two",["a",3]]"#]),
        (".a[1:] | sort | .[] | [key, line]", &["[0,7]", "[1,9]", "[2,8]", "[3,6]"]),
        (".a[1:] | sort_by(tag) | .[] | [line, line_comment, style, tag, kind, key, path]", &[r#"[7,"line of three","flow","!!map","map",0,["a",0]]"#, r#"[9,"","flow","!!seq","seq",1,["a",1]]"#, r#"[6,"line of two","","!!str","scalar",2,["a",2]]"#, r#"[8,"tagged","tagged","!!str","scalar",3,["a",3]]"#]),
        (".a[1:] | group_by(tag) | .[] | [key, path, (.[] | line)]", &[r#"[0,["a",0],6,8]"#, r#"[1,["a",1],7]"#, r#"[2,["a",2],9]"#]),
        (".a[1:] | unique | .[] | [key, line]", &["[0,6]", "[1,7]", "[2,8]", "[3,9]"]),
        (".a[1:] | unique_by(tag) | .[] | [key, line, line_comment]", &[r#"[0,6,"line of two"]"#, r#"[1,7,"line of three"]"#, r#"[2,9,""]"#]),
        (".a[1:] | flatten | .[] | [key, line]", &["[0,6]", "[1,7]", "[2,8]", "[3,9]", "[4,9]"]),
        (".a[1:] | map(.) | .[] | [line, line_comment, style, tag, kind, key, path]", &[r#"[6,"line of two","","!!str","scalar",0,[0]]"#, r#"[7,"line of three","flow","!!map","map",1,[1]]"#, r#"[8,"tagged","tagged","!!str","scalar",2,[2]]"#, r#"[9,"","flow","!!seq","seq",3,[3]]"#]),
        (".a[1:] | map(select(line > 6)) | .[] | [key, line, path]", &["[0,7,[0]]", "[1,8,[1]]", "[2,9,[2]]"]),
        (".a[1:] | [.[] | select(line > 6)] | .[] | [key, line]", &["[0,7]", "[1,8]", "[2,9]"]),
        (".a[1:] | [.[2], .[0]] | .[] | [line, line_comment, style, tag, kind, key, path]", &[r#"[8,"tagged","tagged","!!str","scalar",0,["a",0]]"#, r#"[6,"line of two","","!!str","scalar",1,["a",1]]"#]),
        (".a[1:] | [.[0], 5] | .[] | line", &["6", "0"]),
        (".a[1:] | [[.[0]]] | .[0] | .[0] | line", &["6"]),
        (".a[1:] | reverse | map(line)", &["[9,8,7,6]"]),
        (".a[1:] | reverse | .[] | select(line < 8)", &[r#"{"p":2}"#, r#""two""#]),
        (".a[1:] | filter(line > 6)", &[r#"[{"p":2},"3",[3,4]]"#]),
        (r#".a[1:] | filter(line_comment == "tagged")"#, &[r#"["3"]"#]),
        (".a[1:] | filter(line > 6) | length", &["3"]),
        (".a[1:] | filter(line > 6) | .[] | [line, line_comment, style, tag, kind, key, path]", &[r#"[7,"line of three","flow","!!map","map",0,[0]]"#, r#"[8,"tagged","tagged","!!str","scalar",1,[1]]"#, r#"[9,"","flow","!!seq","seq",2,[2]]"#]),
        (".a[1:] | reverse | filter(line > 6)", &[r#"[[3,4],"3",{"p":2}]"#]),
        (".a[1:] as $s | $s | filter(line > 6)", &[r#"[{"p":2},"3",[3,4]]"#]),
        (".a[1:] | to_entries | filter(.value | line == 7) | .[] | .key", &["1"]),
        (".a[1:] | to_entries | map(select(.key == 1)) | .[] | .value | line", &["7"]),
    ])
}

#[test]
fn a_rebuilt_list_is_no_node_and_an_empty_stage_still_fills_it() -> Result<()> {
    check(
        PLAIN,
        &[
            (
                ".a[1:] | [.[] | select(line > 90) | 3] | .[0] | line",
                &["0"],
            ),
            (
                ".a[1:] | [.[] | select(line < 5) | 3] | .[] | [., line]",
                &["[3,0]"],
            ),
            (
                ".a[1:] | map(select(line < 5) | 3) | .[] | [., line]",
                &["[3,0]"],
            ),
            (".a[1:] | map(.) | line", &["0"]),
            (
                ".a[1:] | [.[0]] | [line, line_comment, style, tag]",
                &[r#"[0,"","","!!seq"]"#],
            ),
            (".a[9:] | filter(line > 1)", &["[]"]),
        ],
    )
}
