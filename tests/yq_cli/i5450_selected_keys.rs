//! #5450: `map(select(c) | key)`, and a `select` in front of a list or mapping that `map` builds
//! around a key, keep the presentation of the keys that pass. The expected outputs were captured
//! from yq v4.53.3, but for the shapes left to the plain route (`_declined_`).

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "\"c\": {on: true, p: \"x\"} # lc\n# hb\n&z 'a': {on: true} # va\n# foot a\n\n\
                   !foo \"b\": {on: false} # lb\nplain: {on: true, p: 2}\n";
const NESTED: &str = "m: !m\n  \"web\": {on: true}\n  'db': # dc\n    on: true\n    p: \"x\" # pc\n  \"off\": {p: 1}\n";

fn check(input: &str, args: &[&str], filter: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!((out.as_str(), code), (want, 0), "`{filter}`");
    Ok(())
}

#[test]
fn test_selected_keys_keep_their_presentation_5450() -> Result<()> {
    let on = "- \"c\"\n# hb\n- &z 'a'\n# foot a\n\n- plain\n";
    for (filter, want) in [
        ("map(select(.on) | key)", on),
        ("map((select(.on) | (key)))", on),
        (
            "map(select(key != \"a\") | key)",
            "- \"c\"\n- !foo \"b\"\n- plain\n",
        ),
        (
            "map(select(key == \"a\" or .p == 2) | key)",
            "# hb\n- &z 'a'\n# foot a\n\n- plain\n",
        ),
        (
            "map(select(key | test(\"^[ab]\")) | key)",
            "# hb\n- &z 'a'\n# foot a\n\n- !foo \"b\"\n",
        ),
        ("map(select(.zz) | key)", "[]\n"),
        ("map(select(.on) | key) | .[1]", "a\n"),
    ] {
        check(DOC, &[], filter, want)?;
    }
    check(
        DOC,
        &["-o=json", "-I=0"],
        "map(select(.on) | key)",
        "[\"c\",\"a\",\"plain\"]\n",
    )?;
    check(
        "{\"c\": {on: true}, 'a': {on: true}, \"d\": {}}\n",
        &[],
        "map(select(.on) | key)",
        "[\"c\", 'a']\n",
    )?;
    check(
        "\"p\": 1\n'q': 2\nr: 3\n",
        &[],
        "map(select(. > 1) | key)",
        "- 'q'\n- r\n",
    )
}

#[test]
fn test_builds_behind_a_select_keep_key_presentation_5450() -> Result<()> {
    for (filter, want) in [
        (
            "map(select(.on) | {\"k\": key, \"p\": .p})",
            "- k: \"c\"\n  p: \"x\"\n- k: &z 'a'\n  # foot a\n\n  # hb\n  p: null\n\
             - k: plain\n  p: 2\n",
        ),
        (
            "map(select(.on) | [key])",
            "- - \"c\"\n- # hb\n  - &z 'a'\n  # foot a\n- - plain\n",
        ),
        (
            "map(select(key == \"c\") | {\"v\": .})",
            "- v: {on: true, p: \"x\"} # lc\n",
        ),
        (
            "to_entries | map(select(.value.on) | {\"k\": .key})",
            "- k: \"c\"\n- k: &z 'a'\n  # foot a\n\n  # hb\n- k: plain\n",
        ),
        (
            "to_entries | map(select(.key != \"a\") | [.key, .value.p])",
            "- - \"c\"\n  - \"x\"\n- - !foo \"b\"\n  - null\n- - plain\n  - 2\n",
        ),
    ] {
        check(DOC, &[], filter, want)?;
    }
    Ok(())
}

/// Behind a navigation, and written back with `|=`, which keeps the mapping's own tag.
#[test]
fn test_selected_keys_of_a_nested_mapping_5450() -> Result<()> {
    for (filter, want) in [
        (
            ".m | map(select(.on) | key)",
            "!!seq\n- \"web\"\n- 'db' # dc\n",
        ),
        (
            ".m | map(select(.on) | {\"k\": key, \"p\": .p})",
            "!!seq\n- k: \"web\"\n  p: null\n- k: 'db' # dc\n  p: \"x\" # pc\n",
        ),
        (
            ".m | map(select(.on) | [key, .p])",
            "!!seq\n- - \"web\"\n  - null\n- - 'db' # dc\n  - \"x\" # pc\n",
        ),
        (
            ".m |= map(select(.on) | key)",
            "m: !m\n  - \"web\"\n  - 'db' # dc\n",
        ),
        (
            ".m |= map(select(.on) | {\"k\": key})",
            "m: !m\n  - k: \"web\"\n  - k: 'db' # dc\n",
        ),
        (".m |= map(select(.zz) | key)", "m: !m []\n"),
    ] {
        check(NESTED, &[], filter, want)?;
    }
    Ok(())
}

/// yq's `[key]` over no member at all is one empty list, and a sequence's `key` is an index.
#[test]
fn test_select_without_key_nodes_5450() -> Result<()> {
    check(DOC, &[], "map(select(.zz) | [key])", "- []\n")?;
    check(
        "- 5\n- 1\n- 7\n",
        &[],
        "map(select(. > 4) | key)",
        "- 0\n- 2\n",
    )
}

/// The other branches of a comma stay on the streaming route, which prints their nodes as written:
/// a `<<` with a mapping of its own, an alias used as a key. JSON output is the same either way.
#[test]
fn test_selected_keys_leave_other_comma_branches_alone_5450() -> Result<()> {
    let json = &["-o=json", "-I=0"];
    let merge = "<<: {x: 5}\ny: 7\n";
    for filter in ["., map(select(true) | key)", "., map(select(. != 9) | key)"] {
        check(merge, json, filter, "{\"y\":7}\n[\"x\",\"y\"]\n")?;
        check(merge, &[], filter, "!!merge <<: {x: 5}\ny: 7\n- x\n- y\n")?;
    }
    check(merge, json, "map(select(true) | key)", "[\"x\",\"y\"]\n")?;
    check(merge, &[], "map(select(true) | key)", "- x\n- y\n")?;
    let alias = "k: &a z\n*a : 1\n\"q\": 2\n";
    check(
        alias,
        json,
        "., map(select(true) | key)",
        "{\"k\":\"z\",\"z\":1,\"q\":2}\n[\"k\",\"z\",\"q\"]\n",
    )?;
    // yq lists the keys as `*a` and `"q"`.
    check(
        alias,
        &[],
        "., map(select(true) | key)",
        "k: &a z\n*a : 1\n\"q\": 2\n- k\n- z\n- q\n",
    )
}

/// yq quotes the keys here; a second `select` and a repeated key are left to the plain route.
#[test]
fn test_other_selected_keys_declined_5450() -> Result<()> {
    check(
        "\"a\": {on: 1, p: 1}\n'b': {on: 1}\n",
        &[],
        "map(select(.on) | select(.p) | key)",
        "- a\n",
    )?;
    check(
        "\"a\": 1\n'b': 2\n'a': 3\n",
        &[],
        "map(select(. > 1) | key)",
        "- a\n- b\n",
    )
}
