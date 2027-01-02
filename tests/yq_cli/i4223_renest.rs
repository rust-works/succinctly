//! #4223: `..` / `...` stop at the alias nodes that `flatten`, `flatten(n)` and `group_by(f)` hand
//! on. Every expected value was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

const DOC: &str = "\
q: &q {k: 2}
l: &l [1, 2]
z:
  - *q
  - [*q, [*l, 5]]
  - {k: 1, w: *q}
  - []
n: &n 2
h:
  - {k: *n}
  - {k: 2}
  - {k: \"n\"}
  - {}
  - *q
s: [*q, q, \"\", {k: 1}, [1]]
b: {c: *q}
";

const ROWS: &[(&str, &str)] = &[
    (".z | flatten | [..] | length", "8"),
    (
        ".z | flatten | [.. | kind]",
        r#"["seq","alias","alias","alias","scalar","map","scalar","alias"]"#,
    ),
    (
        ".z | flatten | [.. | tag]",
        r#"["!!seq","","","","!!int","!!map","!!int",""]"#,
    ),
    (
        ".z | flatten | [.. | path]",
        r#"[["z"],["z",0],["z",1],["z",2],["z",3],["z",4],["z",4,"k"],["z",4,"w"]]"#,
    ),
    (
        ".z | flatten | [... | kind]",
        r#"["seq","alias","alias","alias","scalar","map","scalar","scalar","scalar","alias"]"#,
    ),
    (
        ".z | flatten | .. | kind",
        "\"seq\"\n\"alias\"\n\"alias\"\n\"alias\"\n\"scalar\"\n\"map\"\n\"scalar\"\n\"alias\"",
    ),
    (
        ".z | flatten(1) | [.. | kind]",
        r#"["seq","alias","alias","seq","alias","scalar","map","scalar","alias"]"#,
    ),
    (
        ".z | flatten(1) | [.. | path]",
        r#"[["z"],["z",0],["z",1],["z",2],["z",2,0],["z",2,1],["z",3],["z",3,"k"],["z",3,"w"]]"#,
    ),
    (
        ".z | flatten(0) | [.. | kind]",
        r#"["seq","alias","seq","alias","seq","alias","scalar","map","scalar","alias","seq"]"#,
    ),
    (
        ".z | reverse | flatten | [.. | kind]",
        r#"["seq","map","scalar","alias","alias","alias","scalar","alias"]"#,
    ),
    (
        ".z | flatten | reverse | [.. | kind]",
        r#"["seq","map","scalar","alias","scalar","alias","alias","alias"]"#,
    ),
    (
        ".z | flatten | map(.) | [.. | kind]",
        r#"["seq","alias","alias","alias","scalar","map","scalar","alias"]"#,
    ),
    (
        "[.q, .b.c, [.b.c]] | flatten | [.. | kind]",
        r#"["seq","map","scalar","alias","alias"]"#,
    ),
    (
        "[.q, .b.c, [.b.c]] | flatten | [.. | path]",
        r#"[[],[0],[0,"k"],[1],[2]]"#,
    ),
    (
        "[1, [2]] | flatten | [.. | kind]",
        r#"["seq","scalar","scalar"]"#,
    ),
    (
        r#"{"a": (.z | flatten)} | [.. | kind]"#,
        r#"["map","seq","alias","alias","alias","scalar","map","scalar","alias"]"#,
    ),
    (
        ".s | group_by(.) | [.. | kind]",
        r#"["seq","seq","alias","scalar","seq","scalar","map","scalar","seq","scalar"]"#,
    ),
    (
        ".s | group_by(.) | [.. | path]",
        r#"[["s"],["s",0],["s",0,0],["s",0,1],["s",1],["s",1,0],["s",1,1],["s",1,1,"k"],["s",1,2],["s",1,2,0]]"#,
    ),
    (".h | group_by(.k) | [..] | length", "12"),
    (
        ".h | group_by(.k) | [.. | kind]",
        r#"["seq","seq","map","alias","map","scalar","seq","map","scalar","alias","seq","map"]"#,
    ),
    (
        ".h | group_by(.k) | [.. | tag]",
        r#"["!!seq","!!seq","!!map","","!!map","!!str","!!seq","!!map","!!int","","!!seq","!!map"]"#,
    ),
    (
        ".h | group_by(.k) | [.. | path]",
        r#"[["h"],["h",0],["h",0,0],["h",0,0,"k"],["h",0,1],["h",0,1,"k"],["h",1],["h",1,0],["h",1,0,"k"],["h",1,1],["h",2],["h",2,0]]"#,
    ),
    (
        ".h | group_by(.k) | [... | kind]",
        r#"["seq","seq","map","scalar","alias","map","scalar","scalar","seq","map","scalar","scalar","alias","seq","map"]"#,
    ),
    (
        ".h | group_by(.k) | flatten | [.. | kind]",
        r#"["seq","map","alias","map","scalar","map","scalar","alias","map"]"#,
    ),
    (
        ".h | reverse | group_by(.k) | [.. | kind]",
        r#"["seq","seq","alias","map","scalar","seq","map","seq","map","scalar","map","alias"]"#,
    ),
    (
        ".h | group_by(kind) | [.. | kind]",
        r#"["seq","seq","map","alias","map","scalar","map","scalar","map","seq","alias"]"#,
    ),
    (
        r#"{"a": (.h | group_by(.k))} | [.. | kind]"#,
        r#"["map","seq","seq","map","alias","map","scalar","seq","map","scalar","alias","seq","map"]"#,
    ),
];

#[test]
fn descent_after_flatten_and_group_by_stops_at_aliases_4223() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, DOC, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*expected, 0), "{filter}");
    }
    // The YAML route, which carries presentation handles beside the members.
    let (stdout, code) = run_yq_stdin(".z | flatten | [.. | kind]", DOC, &[])?;
    let kinds = "- seq\n- alias\n- alias\n- alias\n- scalar\n- map\n- scalar\n- alias";
    assert_eq!((stdout.trim_end(), code), (kinds, 0));
    Ok(())
}

#[test]
fn refusals_of_flatten_and_group_by_before_a_descent_4223() -> Result<()> {
    for filter in [
        ".b | flatten | [..]",
        ".b | group_by(.) | [..]",
        r#".h | group_by(error("e")) | [..]"#,
    ] {
        let (_, _, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_ne!(code, 0, "{filter}");
    }
    // A string depth parses only under `--jq-extensions` (#10284), and is refused on running.
    let args = [JSON, &["--jq-extensions"]].concat();
    let (_, _, code) = run_yq_stdin_with_stderr(r#".z | flatten("a") | [..]"#, DOC, &args)?;
    assert_ne!(code, 0);
    Ok(())
}
