//! #5450: a list or mapping that `map` builds around `key` (`map({"k": key})`), or around the
//! items of `to_entries` and `keys`, keeps each key's quoting, anchor, tag and comments, and the
//! presentation of the values beside it. Every expected output but the repeated-key decline was
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "\"c\": 1 # lc\n# hb\n&z 'a': 2\n# foot a\n\n!foo \"b\": 3 # lb\nplain: 4\n";
const NESTED: &str = "m: !m\n  \"web\": {\"on\": true}\n  'db': # dc\n    p: \"x\" # pc\n";
const FLOW: &str = "{\"c\": 1, 'a': \"x\"}\n";

fn check(input: &str, args: &[&str], filter: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!((out.as_str(), code), (want, 0), "`{filter}`");
    Ok(())
}

#[test]
fn test_mapping_built_around_a_key_keeps_its_presentation_5450() -> Result<()> {
    let keys = "- k: \"c\"\n- k: &z 'a'\n  # foot a\n\n  # hb\n- k: !foo \"b\"\n- k: plain\n";
    for filter in [
        "map({\"k\": key})",
        "map(({\"k\": (key)}))",
        "to_entries | map({\"k\": .key})",
        "keys | map({\"k\": .})",
    ] {
        check(DOC, &[], filter, keys)?;
    }
    let pairs = "- k: \"c\"\n  v: 1 # lc\n- k: &z 'a'\n  # foot a\n\n  # hb\n  v: 2\n\
                 - k: !foo \"b\"\n  v: 3 # lb\n- k: plain\n  v: 4\n";
    for filter in [
        "map({\"k\": key, \"v\": .})",
        "to_entries | map({\"k\": .key, \"v\": .value})",
    ] {
        check(DOC, &[], filter, pairs)?;
    }
    check(
        DOC,
        &["-o=json", "-I=0"],
        "map({\"k\": key, \"v\": .})",
        "[{\"k\":\"c\",\"v\":1},{\"k\":\"a\",\"v\":2},{\"k\":\"b\",\"v\":3},{\"k\":\"plain\",\"v\":4}]\n",
    )
}

#[test]
fn test_list_built_around_a_key_keeps_its_presentation_5450() -> Result<()> {
    check(
        DOC,
        &[],
        "map([key])",
        "- - \"c\"\n- # hb\n  - &z 'a'\n  # foot a\n- - !foo \"b\"\n- - plain\n",
    )?;
    let pairs = "- - \"c\"\n  - 1 # lc\n- # hb\n  - &z 'a'\n  # foot a\n\n  - 2\n\
                 - - !foo \"b\"\n  - 3 # lb\n- - plain\n  - 4\n";
    check(DOC, &[], "map([key, .])", pairs)?;
    check(DOC, &[], "to_entries | map([.key, .value])", pairs)
}

/// The mapping's own style and tag, a navigation in front, and a read below the member.
#[test]
fn test_key_builds_over_nested_tagged_and_flow_mappings_5450() -> Result<()> {
    for (filter, want) in [
        (
            ".m | map({\"k\": key, \"v\": .})",
            "!!seq\n- k: \"web\"\n  v:\n    \"on\": true\n- k: 'db' # dc\n  v:\n    p: \"x\" # pc\n",
        ),
        (
            ".m | map({\"k\": key, \"p\": .p})",
            "!!seq\n- k: \"web\"\n  p: null\n- k: 'db' # dc\n  p: \"x\" # pc\n",
        ),
        (
            ".m | map([key, .])",
            "!!seq\n- - \"web\"\n  - {\"on\": true}\n- - 'db' # dc\n  - p: \"x\" # pc\n",
        ),
        (
            ".m | to_entries | map({\"k\": .key, \"p\": .value.p})",
            "- k: \"web\"\n  p: null\n- k: 'db' # dc\n  p: \"x\" # pc\n",
        ),
    ] {
        check(NESTED, &[], filter, want)?;
    }
    for (filter, want) in [
        (
            "map({\"k\": key, \"v\": .})",
            "[{k: \"c\", v: 1}, {k: 'a', v: \"x\"}]\n",
        ),
        (
            "map({\"n\": {\"k\": key}, \"l\": [key, \"z\"]})",
            "[{n: {k: \"c\"}, l: [\"c\", z]}, {n: {k: 'a'}, l: ['a', z]}]\n",
        ),
        (
            "to_entries | map({\"k\": .key, \"v\": .value})",
            "- k: \"c\"\n  v: 1\n- k: 'a'\n  v: \"x\"\n",
        ),
    ] {
        check(FLOW, &[], filter, want)?;
    }
    Ok(())
}

#[test]
fn test_entries_built_around_a_key_round_trip_5450() -> Result<()> {
    for filter in [
        "map({\"key\": key, \"value\": .}) | from_entries",
        "to_entries | map({\"key\": .key, \"value\": .value}) | from_entries",
    ] {
        check(DOC, &[], filter, DOC)?;
    }
    Ok(())
}

/// `to_entries` lists a repeated key each time, with its own quoting; `map` lists it once, where
/// yq prints the last key's quotes and the replay declines.
#[test]
fn test_key_builds_over_a_repeated_key_5450() -> Result<()> {
    let doc = "\"a\": 1\n'b': 2\n'a': 3\n";
    check(
        doc,
        &[],
        "to_entries | map({\"k\": .key})",
        "- k: \"a\"\n- k: 'b'\n- k: 'a'\n",
    )?;
    check(doc, &[], "map({\"k\": key})", "- k: a\n- k: b\n")
}
