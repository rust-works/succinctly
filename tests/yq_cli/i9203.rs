//! #9203: a plain mapping key that ends in a colon (`a :: 1` is the key `a :`) printed as
//! written on the streaming route, where yq's emitter reads the colon before the end of the key as
//! a `:` before a blank and single-quotes the key (`'a :': 1`). Every row was captured from yq
//! v4.53.3 as `yq .`.

use anyhow::Result;

use crate::run_yq_stdin;

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (input, expected) in rows {
        let (stdout, code) = run_yq_stdin(".", input, &[])?;
        assert_eq!((stdout.as_str(), code), (*expected, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn a_plain_key_ending_in_a_colon_is_single_quoted_9203() -> Result<()> {
    check(&[
        ("a :: 1\n", "'a :': 1\n"),
        ("a:: 1\n", "'a:': 1\n"),
        (":: 1\n", "':': 1\n"),
        ("a :: 1 # c\nb: 2\n", "'a :': 1 # c\nb: 2\n"),
        (
            "k:\n  a b :: &x\n    c: 1\n",
            "k:\n  'a b :': &x\n    c: 1\n",
        ),
        ("- a :: 1\n  b: 2\n", "- 'a :': 1\n  b: 2\n"),
    ])
}

#[test]
fn a_flow_key_ending_in_a_colon_is_single_quoted_9203() -> Result<()> {
    check(&[
        ("{a :: 1}\n", "{'a :': 1}\n"),
        ("k: {a :: 1, b: 2}\n", "k: {'a :': 1, b: 2}\n"),
    ])
}

/// The result of a filter that keeps the source's keys prints them the same way.
#[test]
fn a_key_ending_in_a_colon_is_quoted_in_a_built_result_9203() -> Result<()> {
    let (stdout, code) = run_yq_stdin("[.]", "a :: 1\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("- 'a :': 1\n", 0));
    let (stdout, code) = run_yq_stdin("keys", "a :: 1\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("- 'a :'\n", 0));
    Ok(())
}

/// A key that merely holds a colon, or was quoted, prints as it did.
#[test]
fn keys_without_a_trailing_colon_are_unchanged_9203() -> Result<()> {
    check(&[
        ("a:b: 1\n", "a:b: 1\n"),
        ("'a:': 1\n", "'a:': 1\n"),
        ("\"a :\": 1\n", "\"a :\": 1\n"),
    ])
}

/// A tagged key too, on a plain result and under `keys` (reviewer's find on #9211).
#[test]
fn a_tagged_key_ending_in_a_colon_is_single_quoted_9203() -> Result<()> {
    check(&[("!!str a :: 1\n", "!!str 'a :': 1\n")])?;
    let (stdout, code) = run_yq_stdin("keys", "!!str a :: 1\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("- !!str 'a :'\n", 0));
    Ok(())
}
