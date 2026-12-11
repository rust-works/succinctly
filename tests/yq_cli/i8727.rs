//! #8727: `key` hands on the node of a `!!str` or locally tagged string key, so its `line`,
//! `column` and `tag` are the key's own. Expected values are yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

fn assert_rows(filter: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for &(input, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {input:?}");
    }
    Ok(())
}

#[test]
fn a_tagged_string_key_has_its_own_line_and_column_8727() -> Result<()> {
    assert_rows(
        ".[] | key | [line, column]",
        &["-o=json", "-I=0"],
        &[
            ("!!str k: 1\n", "[1,1]\n"),
            ("? !t k\n: 2\n", "[1,3]\n"),
            ("!!str \"k\": 1\n", "[1,1]\n"),
            ("!!str 1: x\n", "[1,1]\n"),
            ("a: 1\n!t k: 2\n", "[1,1]\n[2,1]\n"),
        ],
    )
}

#[test]
fn a_tagged_key_keeps_its_tag_8727() -> Result<()> {
    assert_rows(
        ".[] | key | tag",
        &["-o=json", "-I=0"],
        &[
            ("!!str k: 1\n", "\"!!str\"\n"),
            ("!t k: 1\n", "\"!t\"\n"),
            ("!!str 1: x\n", "\"!!str\"\n"),
        ],
    )
}

#[test]
fn a_tagged_key_is_printed_as_its_node_8727() -> Result<()> {
    assert_rows(
        "[.[] | key]",
        &[],
        &[
            ("!!str k: 1\n", "- !!str k\n"),
            ("!t k: 1\n", "- !t k\n"),
            ("!!str 1: x\n", "- !!str 1\n"),
        ],
    )
}

#[test]
fn a_tagged_key_still_reads_as_its_text_8727() -> Result<()> {
    assert_rows(
        "[.[] | key | . + \"z\"]",
        &["-o=json", "-I=0"],
        &[
            ("!!str k: 1\n", "[\"kz\"]\n"),
            ("!t k: 1\n", "[\"kz\"]\n"),
            ("!!str 1: x\n", "[\"1z\"]\n"),
        ],
    )
}

#[test]
fn a_tagged_key_in_a_built_array_reads_as_its_text_8727() -> Result<()> {
    assert_rows(
        ".a | [.[] | key]",
        &["-o=json", "-I=0"],
        &[
            ("a: {!!str k: 1}\n", "[\"k\"]\n"),
            ("a:\n  !t k: 1\n", "[\"k\"]\n"),
        ],
    )
}

#[test]
fn a_tagged_key_beside_another_result_reads_as_its_text_8727() -> Result<()> {
    assert_rows(
        "[.[] | (key, 1)]",
        &["-o=json", "-I=0"],
        &[
            ("!!str k: 1\n", "[\"k\",1]\n"),
            ("!t k: 1\n", "[\"k\",1]\n"),
        ],
    )
}

#[test]
fn a_tagged_key_among_index_keys_reads_as_its_text_8727() -> Result<()> {
    assert_rows(
        "[.. | key]",
        &["-o=json", "-I=0"],
        &[
            ("a: [1]\n!!str k: 2\n", "[\"a\",0,\"k\"]\n"),
            ("a: [1]\n!t k: 2\n", "[\"a\",0,\"k\"]\n"),
        ],
    )
}

#[test]
fn key_after_navigation_reads_the_tagged_node_8727() -> Result<()> {
    assert_rows(
        ".a.k | key | [line, column]",
        &["-o=json", "-I=0"],
        &[
            ("a:\n  !!str k: 1\n", "[2,3]\n"),
            ("a: {!t k: 1}\n", "[1,5]\n"),
        ],
    )
}
