//! #6547: `del`, `delpaths`, `pick` and `omit` read the type of each key from the mapping itself,
//! so that the rules of #8726 (yq never deletes a key that is an integer) and #8262 (`pick` and
//! `omit` compare key nodes) also hold on a mapping that a filter built.
//! Expected values are yq v4.53.3's.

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
