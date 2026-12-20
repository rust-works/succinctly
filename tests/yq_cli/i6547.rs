//! #6547: `del`, `delpaths`, `pick`, `omit`, `keys`, `key`, `to_entries` and `with_entries` read the
//! type of each key from the mapping itself, so that the rules of #8726 (yq never deletes a key that
//! is an integer) and #8262 (`pick` and `omit` compare key nodes) also hold on a mapping that a
//! filter built. Expected values are yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I0"];

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, expected) in rows {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (format!("{expected}\n"), 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// `pick` and `omit` compare a key by its type and text, on a mapping that a filter built as well.
#[test]
#[rustfmt::skip]
fn pick_and_omit_read_the_type_of_a_built_mappings_keys_6547() -> Result<()> {
    let doc = "m: {1: a, \"2\": b}\n";
    let words = "m: {true: a, \"true\": b, null: c, \"null\": d}\n";
    check(&[
        (doc, ".m | pick([\"1\"])", "{}"),
        (doc, ".m | pick([1]) | pick([1])", r#"{"1":"a"}"#),
        (doc, ".m | pick([1,\"2\"]) | del(.[])", r#"{"1":"a"}"#),
        ("m: {1: a, \"1\": b}\n", ".m | pick([\"1\"]) | omit([1])", r#"{"1":"b"}"#),
        (words, ".m + {} | omit([true])", r#"{"true":"b","null":"c","null":"d"}"#),
        (words, ".m + {} | omit([null])", r#"{"true":"a","true":"b","null":"d"}"#),
        ("m: {1.5: a, \"1.5\": b}\n", "[.m] | .[0] | omit([1.5])", r#"{"1.5":"b"}"#),
        ("m: {!t 1: a, \"1\": b}\n", "[.m] | .[0] | omit([1])", r#"{"1":"b"}"#),
        ("k: &a 1\nm: {*a : x, \"1\": b}\n", "[.m] | .[0] | omit([1])", r#"{"1":"x","1":"b"}"#),
    ])
}

/// A key that a path write creates is a string where the path names it, and a number where the
/// path has a number.
#[test]
#[rustfmt::skip]
fn a_created_key_has_the_type_of_its_step_6547() -> Result<()> {
    check(&[
        ("m: {1: a}\n", ".m[\"2\"] = 3 | .m | omit([2])", r#"{"1":"a","2":3}"#),
        ("m: {1: a}\n", ".m[2] = 3 | .m | omit([2])", r#"{"1":"a"}"#),
        ("m: {}\n", ".m.true = 1 | .m | omit([\"true\"])", "{}"),
        ("m: {}\n", ".m.true = 1 | .m | omit([true])", r#"{"true":1}"#),
        ("m: {}\n", ".m[\"1.5\"] = 1 | .m | omit([\"1.5\"])", "{}"),
        ("m: {}\n", ".m[\"<<\"] = {\"z\":1} | .m | omit([\"<<\"])", "{}"),
    ])
}

/// `keys`, `to_entries` and `with_entries` hand on a key of a built mapping as what it is.
#[test]
#[rustfmt::skip]
fn keys_of_a_built_mapping_are_typed_6547() -> Result<()> {
    let doc = "m: {1: a, \"2\": b, 1.5: c, \"1.5\": d}\n";
    let two = "m: {1: a, \"2\": b}\n";
    let entries = concat!(
        r#"[{"key":1,"value":"a"},{"key":"2","value":"b"},"#,
        r#"{"key":1.5,"value":"c"},{"key":"1.5","value":"d"}]"#,
    );
    check(&[
        (doc, ".m + {} | keys", r#"[1,"2",1.5,"1.5"]"#),
        (doc, ".m + {} | to_entries", entries),
        (two, ".m + {} | with_entries(.value = .key)", r#"{"1":1,"2":"2"}"#),
        (two, ".m + {} | keys | contains([1])", "true"),
        ("x: 1\n", "{(1): 0, \"2\": 0} | keys", r#"[1,"2"]"#),
        ("x: 1\n", "{(1): 0, \"2\": 0} | to_entries", r#"[{"key":1,"value":0},{"key":"2","value":0}]"#),
        ("m: {}\n", ".m[1] = 1 | .m[\"2\"] = 2 | .m | keys", r#"[1,"2"]"#),
        (two, ".m + {} | keys | .[0]", "1"),
        (two, ".m + {} | keys | .[]", "1\n\"2\""),
        (two, ".m + {} | [keys | .[] | tag]", r#"["!!int","!!str"]"#),
        (two, "[.m] | .[0] | keys | length", "2"),
        (two, ".m + {} | keys | .[0] + 1", "2"),
        (two, ".m + {} | to_entries | .[0].key + 1", "2"),
        (two, ".m as $x | $x | keys", r#"[1,"2"]"#),
        (two, "{\"k\": .m} | .k | to_entries | .[].key", "1\n\"2\""),
        (two, ".m + {} | to_entries | from_entries", r#"{"1":"a","2":"b"}"#),
        (two, ".m + {} | with_entries(select(.key == 1))", r#"{"1":"a"}"#),
        (two, ".m + {} | with_entries(.key |= . + 1)", r#"{"2":"a","21":"b"}"#),
        ("1.0: e\n", ". + {} | keys", "[1.0]"),
        ("1e3: e\n", ". + {} | keys", "[1e3]"),
        ("!!str 1: a\n", ". + {} | keys", r#"["1"]"#),
        ("{\"1\": 0}", ". + {} | keys", r#"["1"]"#),
    ])
}

/// `key` on a member of a built mapping is the typed key.
#[test]
#[rustfmt::skip]
fn key_of_a_built_mappings_member_is_typed_6547() -> Result<()> {
    let doc = "m: {1: a, \"2\": b}\n";
    check(&[
        (doc, ".m + {} | [.[] | key]", r#"[1,"2"]"#),
        (doc, ".m + {} | [.[] | key | tag]", r#"["!!int","!!str"]"#),
        (doc, ".m + {} | .[1] | key", "1"),
        (doc, ".m + {} | .[\"2\"] | key", r#""2""#),
        (doc, ".m + {} | map_values(key)", r#"{"1":1,"2":"2"}"#),
        (doc, ".m as $x | [$x[] | key]", r#"[1,"2"]"#),
        (doc, "[.m] | .[0] | [.[] | key]", r#"[1,"2"]"#),
        (doc, "{\"k\": .m} | [.k[] | key]", r#"[1,"2"]"#),
        (doc, ".m[3] = 5 | [.m[] | key]", r#"[1,"2",3]"#),
        (doc, ".m[\"4\"] = 5 | [.m[] | key]", r#"[1,"2","4"]"#),
        (doc, ".m + {} | .[] | select(key == 1)", r#""a""#),
        (doc, ".m + {} | [.[] | key + 1]", r#"[2,"21"]"#),
        (doc, "del(.m[\"2\"]) | [.m[] | key]", "[1]"),
        (doc, ".m |= sort_keys(.) | [.m[] | key]", r#"[1,"2"]"#),
    ])
}

/// What a mapping's keys have in common says nothing of a key it lacks: `.["3"]` is a string step.
#[test]
#[rustfmt::skip]
fn key_of_an_absent_member_of_a_built_mapping_6547() -> Result<()> {
    let doc = "m: {1: a, \"2\": b, k: c}\n";
    check(&[
        (doc, ".m + {} | .[\"3\"] | key", r#""3""#),
        (doc, ".m + {} | .[\"4\"] | key | tag", r#""!!str""#),
        (doc, ".m + {} | .[\"1.5\"] | key", r#""1.5""#),
        (doc, "{\"z\": .m} | .z[\"3\"] | key", r#""3""#),
        (doc, ".m | .q = 1 | .[\"3\"] | key", r#""3""#),
        (doc, ".m + {} | .[\"1\"] | key", "1"),
    ])
}

/// A number key keeps its comments and its spelling through a listing, however it is written.
#[test]
fn an_oddly_spelled_number_key_keeps_its_comments_6547() -> Result<()> {
    let entries = "\"k\": 5 # c\n01: a # d\n1_0: b # e\n0x1: c # f\n";
    let doc = format!("m:\n  {}", entries.trim_end().replace('\n', "\n  "));
    for filter in [".m | with_entries(.)", ".m + {} | with_entries(.)"] {
        let (out, code) = run_yq_stdin(filter, &doc, &[])?;
        assert_eq!((out.as_str(), code), (entries, 0), "{filter}");
    }
    Ok(())
}
