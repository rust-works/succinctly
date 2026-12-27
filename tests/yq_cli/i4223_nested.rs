//! #4223: `..` / `...` stop at alias nodes across nested constructions, parenthesized/chained
//! reorderings, and post-write documents. Live-verified against `yq` v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
const JQ_EXT: &[&str] = &["--jq-extensions", "-o=json", "-I=0"];
const DOC_MAIN: &str = "anchors:\n  base: &b {p: 1, q: 2}\n  copy: *b\nm:\n  <<: *b\n  r: 3\n";
const SEQ_DOC: &str = "anchors:\n  base: &b {p: 1, q: 2}\n  copy: *b\ns:\n  - *b\n  - 9\n  - 10\nm:\n  - *b\n  - {p: 1}\n  - {p: 0}\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((stdout.trim_end(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn nested_paren_and_post_write_descent_stop_at_aliases_4223() -> Result<()> {
    let x1_kind = r#"["map","map","map","scalar","scalar","alias","map","alias","scalar","scalar"]"#;
    let base_kind = r#"["map","map","map","scalar","scalar","alias","map","alias","scalar"]"#;
    check(JSON, DOC_MAIN, &[
        (r#"{"a": {"b": .anchors.copy}} | [..] | length"#, "3"), (r#"{"a": {"b": .anchors.copy}} | [.. | kind]"#, r#"["map","map","alias"]"#), (r#"{"a": {"b": .anchors.copy}} | [.. | tag]"#, r#"["!!map","!!map",""]"#),
        (r#"{"a": {"b": .anchors.copy}} | [.. | key]"#, r#"["a","b"]"#), (r#"{"a": {"b": .anchors.copy}} | [.. | path]"#, r#"[[],["a"],["a","b"]]"#), (r#"{"a": {"b": .anchors.copy}} | [.. | parent | kind]"#, r#"["map","map"]"#),
        (r#"{"a": {"b": .anchors.copy}} | [.. | parent | path]"#, r#"[[],["a"]]"#), (r#"{"a": {"b": .anchors.copy}} | [...] | length"#, "5"), (r#"{"a": {"b": .anchors.copy}} | [.. | select(tag == "!!int")]"#, "[]"),
        (r#"{"a": {"b": .anchors.copy}} | [.. | select(kind == "alias")] | length"#, "1"), (r#"{"a": {"b": .anchors.copy}} | [.. | line]"#, "[0,0,3]"), (r#"{"a": {"b": .anchors.copy}} | .."#, "{\"a\":{\"b\":{\"p\":1,\"q\":2}}}\n{\"b\":{\"p\":1,\"q\":2}}\n{\"p\":1,\"q\":2}"),
        (r#"{"a": {"b": .anchors.copy}} | .a | [.. | kind]"#, r#"["map","alias"]"#), (r#"{"a": {"b": .anchors.copy}} | .a | [.. | path]"#, r#"[["a"],["a","b"]]"#), ("[[.anchors.copy]] | [..] | length", "3"),
        ("[[.anchors.copy]] | [.. | kind]", r#"["seq","seq","alias"]"#), ("[[.anchors.copy]] | [.. | path]", "[[],[0],[0,0]]"), (r#"{"a": [.anchors.copy]} | [..] | length"#, "3"),
        (r#"{"a": [.anchors.copy]} | [.. | kind]"#, r#"["map","seq","alias"]"#), (r#"{"a": [.anchors.copy]} | [.. | path]"#, r#"[[],["a"],["a",0]]"#), (r#"[.anchors.copy, {"k": .anchors.copy}] | [..] | length"#, "4"),
        (r#"[.anchors.copy, {"k": .anchors.copy}] | [.. | kind]"#, r#"["seq","alias","map","alias"]"#), (r#"[.anchors.copy, {"k": .anchors.copy}] | [.. | path]"#, r#"[[],[0],[1],[1,"k"]]"#), (r#"{"a": {"b": 1, "b": .anchors.copy}} | [.. | kind]"#, r#"["map","map","alias"]"#),
        (r#"{"a": {"b": (.anchors.base, .anchors.copy)}} | [.. | kind]"#, "[\"map\",\"map\",\"map\",\"scalar\",\"scalar\"]\n[\"map\",\"map\",\"alias\"]"), (r#"{"a": .anchors.copy, "a": {"y": 2}} | [.. | kind]"#, r#"["map","map","scalar"]"#), (r#"{"a": {"x": 1}, "a": .anchors.copy} | [.. | kind]"#, r#"["map","alias"]"#),
        (r#"{"a": {"x": 1}, "a": {"y": 2}} | [..] | length"#, "4"), (r#"{"a": {"b": [.anchors.copy, 2]}} | [.. | kind]"#, r#"["map","map","seq","alias","scalar"]"#), (r#"{"a": .anchors.copy} | [.. | path]"#, r#"[[],["a"]]"#),
        (".anchors | [.copy] | [.. | path]", r#"[["anchors"],["anchors",0]]"#), (r#".anchors.copy as $x | {"a": {"b": $x}} | [.. | kind]"#, r#"["map","map","alias"]"#), ("(.anchors | to_entries) | [.[] | ..] | length", "8"),
        ("(.anchors | to_entries) | [.. | path]", r#"[["anchors"],["anchors",0],["anchors",0,"key"],["anchors",0,"value"],["anchors",0,"value","p"],["anchors",0,"value","q"],["anchors",1],["anchors",1,"key"],["anchors",1,"value"]]"#),
        ("(.anchors | to_entries | reverse) | [.. | kind]", r#"["seq","map","scalar","alias","map","scalar","map","scalar","scalar"]"#),
        (".x = 1 | [..] | length", "10"), (".x = 1 | [.. | kind]", x1_kind), (".x = 1 | [.. | tag]", r#"["!!map","!!map","!!map","!!int","!!int","","!!map","","!!int","!!int"]"#), (".x = 1 | [.. | key]", r#"["anchors","base","p","q","copy","m","<<","r","x"]"#),
        (r#".x = 1 | [.. | path | join(".")]"#, r#"["","anchors","anchors.base","anchors.base.p","anchors.base.q","anchors.copy","m","m.<<","m.r","x"]"#), (".x = 1 | [.. | parent | kind]", r#"["map","map","map","map","map","map","map","map","map"]"#), (".x = 1 | [...] | length", "19"),
        (r#".x = 1 | [.. | select(tag == "!!int")]"#, "[1,2,3,1]"), ("[.x = 1 | ..] | length", "10"), ("[.x = 1 | .. | kind]", x1_kind), (".x = 1 | .y = 2 | [..] | length", "11"), ("(.x = 1 | .y = 2) | [..] | length", "11"),
        (".anchors.base.p = 9 | [..] | length", "9"), (".anchors.base.p = 9 | [.. | kind]", base_kind), (".anchors.copy = 5 | [..] | length", "9"), (".anchors.copy = 5 | [.. | kind]", r#"["map","map","map","scalar","scalar","scalar","map","alias","scalar"]"#),
        (".anchors.copy.p = 9 | [..] | length", "9"), (".anchors.copy.p = 9 | [.. | kind]", base_kind), ("del(.anchors.base.q) | [..] | length", "8"), ("del(.m.r) | [..] | length", "8"), (".m.r = 9 | .m | [..] | length", "3"),
        ("with(.anchors; .z = 1) | [..] | length", "10"), (".anchors | .z = 1 | [..] | length", "6"), (".anchors | .z = 1 | [.. | kind]", r#"["map","map","scalar","scalar","alias","scalar"]"#), (r#".anchors | .z = 1 | [.. | path | join(".")]"#, r#"["anchors","anchors.base","anchors.base.p","anchors.base.q","anchors.copy","anchors.z"]"#),
        (".m | .r = 9 | [.. | kind]", r#"["map","alias","scalar"]"#), (".anchors.copy | .p = 9 | [.. | kind]", r#"["alias"]"#), (".anchors | del(.base.q) | [.. | kind]", r#"["map","map","scalar","alias"]"#),
        (r#"{"a": select(false), "b": 2} | [..]"#, r#"[{"b":2},2]"#), (r#"{"x": 1, "a": .anchors.copy} | [.. | kind]"#, r#"["map","scalar","alias"]"#), (r#"{"a": {"b": .anchors.copy}} | [.. | di]"#, "[0,0,0]"),
        (r#"{("b"): .anchors.base.p} | [..] | length"#, "2"), ("(.anchors.base | sort) | [..] | length", "3"),
    ])?;
    check(JSON, SEQ_DOC, &[
        ("(.s | reverse) | [.. | kind]", r#"["seq","scalar","scalar","alias"]"#), ("(.s | reverse) | [.. | tag]", r#"["!!seq","!!int","!!int",""]"#), ("(.s | reverse) | [.. | key]", r#"["s",0,1,2]"#),
        ("(.s | reverse) | [.. | path]", r#"[["s"],["s",0],["s",1],["s",2]]"#), ("(.s | reverse) | [.. | parent | kind]", r#"["map","seq","seq","seq"]"#), ("(.s | reverse) | [.. | line]", "[0,7,6,5]"),
        ("(.s | sort) | [..] | length", "4"), ("(.m | sort_by(.p)) | [.. | kind]", r#"["seq","map","scalar","alias","map","scalar"]"#), ("(.s | unique) | [.. | kind]", r#"["seq","alias","scalar","scalar"]"#),
        ("(.m | unique_by(.p)) | [.. | kind]", r#"["seq","alias","map","scalar"]"#), ("(.s | reverse | .[0:2]) | [..] | length", "3"), ("(.s | reverse | .[1:3]) | [.. | kind]", r#"["seq","scalar","alias"]"#),
        ("(.s | reverse | .[1:3]) | [.. | path]", r#"[["s"],["s",0],["s",1]]"#), ("(.s | reverse | .[1:3] | reverse) | [.. | kind]", r#"["seq","alias","scalar"]"#), (r#"{"a": (.s | reverse)} | [.. | kind]"#, r#"["map","seq","scalar","scalar","alias"]"#),
        ("[.s | reverse] | [.. | kind]", r#"["seq","seq","scalar","scalar","alias"]"#),
        (".s[1] = 99 | [.. | kind]", r#"["map","map","map","scalar","scalar","alias","seq","alias","scalar","scalar","seq","alias","map","scalar","map","scalar"]"#),
        (".s[0] = 99 | [.. | kind]", r#"["map","map","map","scalar","scalar","alias","seq","scalar","scalar","scalar","seq","alias","map","scalar","map","scalar"]"#), ("(.s | reverse | .[0:2] | sort) | [.. | kind]", r#"["seq","scalar","scalar"]"#),
    ])?;
    check(&[], DOC_MAIN, &[(r#"{"a": {"b": .anchors.copy}} | [.. | kind]"#, "- map\n- map\n- alias"), (".x = 1 | [.. | kind]", "- map\n- map\n- map\n- scalar\n- scalar\n- alias\n- map\n- alias\n- scalar\n- scalar")])?;
    check(JQ_EXT, DOC_MAIN, &[(r#"limit(1; {"a": {"b": (.anchors.base, .anchors.copy)}} | (.. | kind))"#, r#""map""#)])?;
    check(JQ_EXT, SEQ_DOC, &[("label $x | (.m | sort_by(break $x)) | [..]", "")])?;
    for (fl, doc, f) in [(JSON, DOC_MAIN, r#"{"a": error("e")} | [..]"#), (JSON, SEQ_DOC, r#".m | sort_by(error("e")) | [..]"#), (JSON, DOC_MAIN, ".anchors | reverse | [..]"), (JQ_EXT, SEQ_DOC, "(.m | sort_by(halt_error(1))) | [..]")] {
        assert_ne!(run_yq_stdin_with_stderr(f, doc, fl)?.2, 0, "{f}");
    }
    Ok(())
}
