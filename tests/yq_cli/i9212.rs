//! #9212: `keys` (and `key`, `to_entries`) over a mapping key that carries an explicit tag
//! (`!t 1: 1`, `!!int 1: 1`) gave the string `"1"` under `-o=json`, where yq resolves the key's
//! text as it does an untagged key's (`1: 1` is `[1]`) and prints the number. A local tag, `!!int`,
//! `!!bool` and `!!null` leave the text to the ordinary resolution; `!!str` keeps it a string.
//! Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn check(filter: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (input, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} on {input:?}"
        );
    }
    Ok(())
}

#[test]
fn keys_resolves_a_tagged_number_looking_key_9212() -> Result<()> {
    check(
        "keys",
        &[
            ("!t 1: 1\n", "[1]\n"),
            ("!!int 1: 1\n", "[1]\n"),
            ("!t -3: 1\n", "[-3]\n"),
            ("!!int 0: 1\n", "[0]\n"),
            ("!t 1.5: 1\n", "[1.5]\n"),
            ("!x:y 7: 1\n", "[7]\n"),
        ],
    )
}

#[test]
fn keys_resolves_a_tagged_bool_or_null_key_9212() -> Result<()> {
    check(
        "keys",
        &[
            ("!t true: 1\n", "[true]\n"),
            ("!!bool true: 1\n", "[true]\n"),
            ("!t null: 1\n", "[null]\n"),
            ("!!null null: 1\n", "[null]\n"),
        ],
    )
}

#[test]
fn a_tagged_key_that_reads_as_text_stays_a_string_9212() -> Result<()> {
    check(
        "keys",
        &[
            ("!t abc: 1\n", "[\"abc\"]\n"),
            ("!!str 1: 1\n", "[\"1\"]\n"),
            ("!!str true: 1\n", "[\"true\"]\n"),
            ("!!binary 1: 1\n", "[\"1\"]\n"),
            ("!!timestamp 1: 1\n", "[\"1\"]\n"),
        ],
    )
}

#[test]
fn key_and_to_entries_resolve_a_tagged_key_the_same_way_9212() -> Result<()> {
    check(
        ".[] | key",
        &[("!t 1: 1\n", "1\n"), ("!!str 1: 1\n", "\"1\"\n")],
    )?;
    check(
        "to_entries",
        &[
            ("!t 1: 1\n", "[{\"key\":1,\"value\":1}]\n"),
            ("!!int 1: 1\n", "[{\"key\":1,\"value\":1}]\n"),
            ("!!str 1: 1\n", "[{\"key\":\"1\",\"value\":1}]\n"),
        ],
    )
}

#[test]
fn a_tagged_key_still_prints_its_tag_as_yaml_9212() -> Result<()> {
    for (input, expected) in [
        ("!t 1: 1\n", "- !t 1\n"),
        ("!!int 1: 1\n", "- !!int 1\n"),
        ("!!str 1: 1\n", "- !!str 1\n"),
    ] {
        let (stdout, code) = run_yq_stdin("keys", input, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{input:?}");
    }
    Ok(())
}
