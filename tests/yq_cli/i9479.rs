//! #9479: under `path`, `key`, or `parent` (and in positioned/slice `select` routes), a `select`
//! whose condition reads an absent key through another stage (`tag`, `length`, `not`, `style`,
//! `key`, ...) kept nodes yq drops. yq evaluates every `select` condition read-only (#6130), so an
//! absent key yields nothing instead of `null`. Every expected output was captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"a":{"n":4,"k":{"p":1}},"b":{"n":6}}"#;
const DOC_NULL: &str = r#"{"a":{"zz":null,"n":4},"b":{"n":6}}"#;
const DOC_ARR: &str = r#"[{"n":4,"k":{"p":1}},{"n":6}]"#;
const DOC_LIST: &str = r#"{"x":[{"n":4},{"n":6}]}"#;
const DOC_LIST_NULL: &str = r#"{"x":[{"zz":null,"n":4},{"n":6}]}"#;
const DOC_ALIAS: &str = "base: &b\n  n: 4\nx:\n  - *b\n  - n: 6\n";

#[rustfmt::skip]
const ABSENT_STAGES: &[(&str, &str)] = &[
    (r#"[.[] | select(.zz | tag == "!!null") | path]"#, "[]"),
    ("[.[] | select(.zz | length == 0) | path]", "[]"),
    ("[.[] | select(.zz == null) | path]", r#"[["a"],["b"]]"#),
    ("[.[] | select(.zz != null) | path]", "[]"),
    (r#"[.[] | select(.zz | type == "!!null") | path]"#, "[]"),
    (r#"[.[] | select(.zz | kind == "scalar") | path]"#, "[]"),
    ("[.[] | select(.zz | not) | path]", "[]"),
    ("[.[] | select(.zz | . == null) | path]", "[]"),
    ("[.[] | select(.zz | . != null) | path]", "[]"),
    ("[.[] | select(.zz | . // true) | path]", "[]"),
    ("[.[] | select(.zz // true) | path]", r#"[["a"],["b"]]"#),
    (r#"[.[] | select(.zz | tostring == "null") | path]"#, "[]"),
    ("[.[] | select(.zz | is_key == false) | path]", "[]"),
    (r#"[.[] | select(.zz | has("x") | not) | path]"#, "[]"),
    (r#"[.[] | select(has("zz") | not) | path]"#, r#"[["a"],["b"]]"#),
    (r#"[.[] | select((.zz | tag) == "!!null") | path]"#, "[]"),
    ("[.[] | select((.zz | tag) == null) | path]", r#"[["a"],["b"]]"#),
    ("[.[] | select((.zz | length) == 0) | path]", "[]"),
    ("[.[] | select((.zz | length) == null) | path]", r#"[["a"],["b"]]"#),
    (r#"[.[] | select(.zz.yy | tag == "!!null") | path]"#, "[]"),
    (r#"[.[] | select(.k.zz | tag == "!!null") | path]"#, "[]"),
    (r#"[.[] | select(.["zz"] | tag == "!!null") | path]"#, "[]"),
    (r#"[.[] | select(.["zz"] == null) | path]"#, r#"[["a"],["b"]]"#),
    (r#"[.[] | select(.[0] | tag == "!!null") | path]"#, "[]"),
    ("[.[] | select(.[0] == null) | path]", r#"[["a"],["b"]]"#),
    (r#"[.[] | select(.[true] | tag == "!!null") | path]"#, "[]"),
    (r#"[.[] | select(.[null] | tag == "!!null") | path]"#, "[]"),
    ("[.[] | select(.zz[-1]) | path]", "[]"),
    (r#"[.[] | select(.zz[-1] | tag == "!!null") | path]"#, "[]"),
    (r#"[.[] | select(.zz as $v | $v | tag == "!!null") | path]"#, "[]"),
    ("[.[] | select(.zz as $v | $v == null) | path]", r#"[["a"],["b"]]"#),
    ("[.[] | select(.zz as $v | true) | path]", r#"[["a"],["b"]]"#),
    (r#"[.[] | select(select(.zz | tag == "!!null")) | path]"#, "[]"),
    (r#"[.[] | select(true) | select(.zz | tag == "!!null") | path]"#, "[]"),
    (r#"[.[] | select((.zz | tag == "!!null") or (.n == 6)) | path]"#, r#"[["b"]]"#),
    (r#"[.[] | select((.zz | tag == "!!null") and (.n == 6)) | path]"#, "[]"),
    (r#"[.[] | select((.zz | tag == "!!null"), (.n == 6)) | path]"#, r#"[["b"]]"#),
    (r#"[.[] | select(.zz | style == "") | path]"#, "[]"),
    ("[.[] | select(.zz | line == 0) | path]", "[]"),
    (r#"[.[] | select(.zz | key == "zz") | path]"#, "[]"),
    (r#"[.[] | select(.zz | path == ["a","zz"]) | path]"#, "[]"),
    (r#"[.[] | select(.zz | parent | tag == "!!map") | path]"#, "[]"),
];

#[rustfmt::skip]
const REEMIT_AND_GETTERS: &[(&str, &str)] = &[
    ("[.[] | select(.zz | true) | path]", r#"[["a"],["b"]]"#),
    ("[.[] | select(.zz | false) | path]", "[]"),
    ("[.[] | select(.zz | 1) | path]", r#"[["a"],["b"]]"#),
    ("[.[] | select(.zz | length | true) | path]", r#"[["a"],["b"]]"#),
    ("[.[] | select(.zz | length | false) | path]", "[]"),
    ("[.[] | select(.zz | [.] | length == 0) | path]", r#"[["a"],["b"]]"#),
    ("[.[] | select([.zz] | length == 0) | path]", r#"[["a"],["b"]]"#),
    ("[.[] | select(.zz | [key]) | path]", r#"[["a"],["b"]]"#),
    (r#"[.[] | select(.zz | key == "zz" | true) | path]"#, r#"[["a"],["b"]]"#),
    (r#"[.[] | select(.zz | tag == "!!null") | key]"#, "[]"),
    ("[.[] | select(.zz | length == 0) | key]", "[]"),
    (r#"[.[] | select(.zz | tag == "!!null") | parent]"#, "[]"),
    (r#"[.[] | select(.zz | tag == "!!null") | parent | path]"#, "[]"),
    (r#"[.[] | select(.zz | tag == "!!null") | path | length]"#, "[]"),
    ("[.[] | select(.zz == null) | path | length]", "[1,1]"),
    (r#"[.[] | select(.zz | tag == "!!null") | line]"#, "[]"),
    (r#"[.[] | select(.zz | tag == "!!null") | .n | path]"#, "[]"),
    (r#"[select(.zz | tag == "!!null") | .a | path]"#, "[]"),
    ("[select(.zz == null) | .a | path]", r#"[["a"]]"#),
    (r#"[.a | select(.zz | tag == "!!null") | path]"#, "[]"),
    (r#"[.a | select(.k | tag == "!!map") | path]"#, r#"[["a"]]"#),
    (r#"[.[] | select(.k | tag == "!!map") | path]"#, r#"[["a"]]"#),
    (r#"[.[] | select(.k | tag == "!!map") | key]"#, r#"["a"]"#),
    (r#"[.[] | select(.k | tag == "!!map") | parent | path]"#, "[[]]"),
    (r#"[.[] | select(.k | tag == "!!map") | parent | keys]"#, r#"[["a","b"]]"#),
    (r#"[.[] | select(.k | tag == "!!map") | .missing | path]"#, r#"[["a","missing"]]"#),
    (r#"[.[] | select(.k | tag == "!!map") | .missing | key]"#, r#"["missing"]"#),
    (r#"[.[] | select(.k.p | tag == "!!int") | path]"#, r#"[["a"]]"#),
    (r#"[.zz | select(tag == "!!null") | path]"#, r#"[["zz"]]"#),
    (r#"[.zz | select(.yy | tag == "!!null") | path]"#, "[]"),
    ("[.zz | select(.yy | true) | path]", r#"[["zz"]]"#),
    ("[.zz | select(.yy | [.] | length == 0) | path]", r#"[["zz"]]"#),
    (r#"[.[] | .zz | select(tag == "!!null") | path]"#, r#"[["a","zz"],["b","zz"]]"#),
    (r#"[.[] | .zz | select(.yy | tag == "!!null") | path]"#, "[]"),
    (r#"[(.a, .b) | select(.zz | tag == "!!null") | path]"#, "[]"),
    ("[(.a, .b) | select(.zz == null) | path]", r#"[["a"],["b"]]"#),
    (r#"[.[] | select(.zz | tag == "!!null") | (key, path)]"#, "[]"),
    ("[.[] | select(.zz == null) | (key, path)]", r#"["a","b",["a"],["b"]]"#),
];

#[rustfmt::skip]
const PRESENT_NULL_ROWS: &[(&str, &str)] = &[
    (r#"[.[] | select(.zz | tag == "!!null") | path]"#, r#"[["a"]]"#),
    ("[.[] | select(.zz | length == 0) | path]", r#"[["a"]]"#),
    ("[.[] | select(.zz == null) | path]", r#"[["a"],["b"]]"#),
    ("[.[] | select(.zz | not) | path]", r#"[["a"]]"#),
    ("[.[] | select(.zz | . == null) | path]", r#"[["a"]]"#),
    (r#"[.[] | select(.zz | style == "") | path]"#, r#"[["a"]]"#),
    (r#"[.[] | select(.zz | key == "zz") | path]"#, r#"[["a"]]"#),
];

#[rustfmt::skip]
const SLICE_AND_POSITIONED_ROWS: &[(&str, &str, &str)] = &[
    (DOC_ARR, r#"[.[] | select(.zz | tag == "!!null") | path]"#, "[]"),
    (DOC_ARR, "[.[] | select(.zz == null) | path]", "[[0],[1]]"),
    (DOC_ARR, r#"[.[0:] | .[] | select(.zz | tag == "!!null") | path]"#, "[]"),
    (DOC_ARR, r#"[.[0:] | .[] | select(.k | tag == "!!map") | path]"#, "[[0]]"),
    (DOC_LIST, r#"[.x[0:][] | select(.zz | tag == "!!null") | path]"#, "[]"),
    (DOC_LIST, r#"[.x[0:][] | select(.zz | tag == "!!null") | (key, path)]"#, "[]"),
    (DOC_LIST, "[.x[0:][] | select(.zz == null) | (key, path)]", r#"[0,1,["x",0],["x",1]]"#),
    (DOC_LIST, r#"[.x[0:][] | select(.zz | style == "") | (key, path)]"#, "[]"),
    (DOC_LIST, "[.x[0:][] | select(.zz | line == 0) | (key, path)]", "[]"),
    (DOC_LIST, r#"[.x[0:][] | select(.zz | key == "zz") | (key, path)]"#, "[]"),
    (DOC_LIST, r#"[.x[0:][] | select(.zz | path == ["x",0,"zz"]) | (key, path)]"#, "[]"),
    (DOC_LIST, r#"[.x[0:][] | select(.zz | parent | tag == "!!map") | (key, path)]"#, "[]"),
    (DOC_LIST, "[.x[0:][] | select(.zz | [key]) | (key, path)]", r#"[0,1,["x",0],["x",1]]"#),
    (DOC_LIST, r#"[.x[0:][] | select(.zz | key == "zz" | true) | (key, path)]"#, r#"[0,1,["x",0],["x",1]]"#),
    (DOC_LIST, r#"[.x[0:][] | select(.zz | style == "" | true) | (key, path)]"#, r#"[0,1,["x",0],["x",1]]"#),
    (DOC_LIST, "[.x[0:] | select(.[0].zz | true) | (key, path)]", r#"["x",["x"]]"#),
    (DOC_LIST, "[.x[0:] | select(.[0].zz | true) | path]", r#"[["x"]]"#),
    (DOC_LIST, r#"[.x[0:] | select(.[0].zz | style == "" | true) | (key, path)]"#, r#"["x",["x"]]"#),
    (DOC_LIST, "[.x[0:] | select(.[0].zz | [.] | length == 0) | (key, path)]", r#"["x",["x"]]"#),
    (DOC_LIST, "[.x[0:] | select(.[0].zz | [.] | length == 0) | path]", r#"[["x"]]"#),
    (DOC_LIST, r#"[.x[0:] | select(.[0].zz | key == "zz") | (key, path)]"#, "[]"),
    (DOC_LIST, "[.x[0:] | select(.[0].zz | [key]) | (key, path)]", r#"["x",["x"]]"#),
    (DOC_LIST, r#"[.x[0:][] | select(.n | select(key == "nope") | true) | (key, path)]"#, r#"[0,1,["x",0],["x",1]]"#),
    (DOC_LIST, r#"[.x[0:][] | select(.n | select(key == "nope") | [key]) | (key, path)]"#, r#"[0,1,["x",0],["x",1]]"#),
    (DOC_LIST, r#"[.x[0:][] | select(.n | select(key == "n") | false) | (key, path)]"#, "[]"),
    (DOC_LIST, r#"[.x[0:][] | select(.n | select(key == "n") | true | select(false)) | (key, path)]"#, "[]"),
    (r#"{"x":{"a":[1]},"y":{"a":[]}}"#, ".[] | [.a[]] | .[] | [key]", "[0]"),
    (r#"{"x":{"a":[]},"y":{"a":[]}}"#, ".[] | [.a[]] | .[] | key | true", "true"),
    (r#"{"x":[1],"y":[]}"#, "(.x[0:], .y[0:]) | .[] | [key]", "[0]"),
    (r#"{"x":[],"y":[]}"#, "(.x[0:], .y[0:]) | .[] | [key]", "[]"),
    (DOC_LIST_NULL, r#"[.x[0:][] | select(.zz | style == "") | (key, path)]"#, r#"[0,["x",0]]"#),
    (DOC_LIST_NULL, r#"[.x[0:][] | select(.zz | key == "zz") | (key, path)]"#, r#"[0,["x",0]]"#),
    ("[[1],[2]]", r#"[.[] | select(.[5] | tag == "!!null") | path]"#, "[[0],[1]]"),
    ("[[1],[2]]", "[.[] | select(.[5] | length == 0) | path]", "[[0],[1]]"),
    ("null", r#"[select(.zz | tag == "!!null") | path]"#, "[]"),
    ("null", r#"[select(tag == "!!null") | path]"#, "[[]]"),
    (DOC_ALIAS, r#".x[0:] |= (select(.[0].zz | tag == "!!null") | .[0].n = 9)"#, r#"{"base":{"n":4},"x":[{"n":4},{"n":6}]}"#),
    (DOC_ALIAS, ".x[0:] |= (select(.[0].zz == null) | .[0].n = 9)", r#"{"base":{"n":9},"x":[{"n":9},{"n":6}]}"#),
];

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn select_absent_key_through_stage_drops_nodes_under_path_9479() -> Result<()> {
    check(DOC, ABSENT_STAGES)
}

#[test]
fn select_reemit_and_other_position_getters_match_yq_9479() -> Result<()> {
    check(DOC, REEMIT_AND_GETTERS)
}

#[test]
fn present_null_key_is_kept_under_path_9479() -> Result<()> {
    check(DOC_NULL, PRESENT_NULL_ROWS)
}

#[test]
fn slice_positioned_array_and_alias_select_conditions_read_only_9479() -> Result<()> {
    for (doc, filter, expected) in SLICE_AND_POSITIONED_ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn select_empty_context_error_reemit_still_raises_under_path_9479() -> Result<()> {
    for (doc, filter) in [
        (
            DOC,
            r#"[.[] | select((.zz | tag == "!!null") | error("boom")) | path]"#,
        ),
        (DOC, r#"[.zz | select(.yy | error("boom")) | path]"#),
        (
            DOC_LIST,
            r#"[.x[0:] | select(.[0].zz | error("boom")) | (key, path)]"#,
        ),
        (
            DOC_LIST,
            r#"[.x[0:] | select(.[0].zz | style == "" | error("boom")) | (key, path)]"#,
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}\n{stderr}");
        assert!(stderr.contains("boom"), "{filter}\n{stderr}");
    }
    Ok(())
}
