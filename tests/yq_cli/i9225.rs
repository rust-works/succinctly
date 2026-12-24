//! #9225: `keys -o=json` reads a tagged key's text through its tag, as yq does. Expected values
//! are yq v4.53.3's.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_rows(filter: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(input, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {input:?}");
    }
    Ok(())
}

#[test]
fn a_core_tag_types_a_key_it_does_not_spell_9225() -> Result<()> {
    assert_rows(
        "keys",
        &[
            ("!!bool 1: 1\n", "[false]\n"),
            ("!!bool abc: 1\n", "[false]\n"),
            ("!!bool True: 1\n", "[true]\n"),
            ("!!bool \"1\": 1\n", "[false]\n"),
            ("!<tag:yaml.org,2002:bool> 1: 1\n", "[false]\n"),
            ("&a !!bool 1: 1\n", "[false]\n"),
            ("!!null 1: 1\n", "[null]\n"),
            ("!!null abc: 1\n", "[null]\n"),
            ("!!float 1: 1\n", "[1.0]\n"),
            ("!!float 012: 1\n", "[12.0]\n"),
            ("!!int -0: 1\n", "[0]\n"),
            ("!!int 012: 1\n", "[12]\n"),
        ],
    )?;
    assert_rows(".a | keys", &[("a:\n  !!bool 1: 2\n", "[false]\n")])
}

#[test]
fn a_local_tag_types_a_key_by_its_text_9225() -> Result<()> {
    assert_rows(
        "keys",
        &[
            ("!t True: 1\n", "[true]\n"),
            ("!t ~: 1\n", "[null]\n"),
            ("!t 1: 1\n", "[1]\n"),
            ("!t abc: 1\n", "[\"abc\"]\n"),
            ("!t yes: 1\n", "[\"yes\"]\n"),
        ],
    )
}

#[test]
fn a_string_tag_and_a_non_scalar_tag_leave_the_text_9225() -> Result<()> {
    assert_rows(
        "keys",
        &[
            ("!!str 1: 1\n", "[\"1\"]\n"),
            ("!!binary 1: 1\n", "[\"1\"]\n"),
            ("!!map 1: 1\n", "[\"1\"]\n"),
        ],
    )
}

#[test]
fn a_tagged_key_beside_others_is_indented_9225() -> Result<()> {
    let (out, code) = run_yq_stdin("keys", "!!bool 1: 1\n2: 3\n", &["-o=json"])?;
    assert_eq!((out.as_str(), code), ("[\n  false,\n  2\n]\n", 0));
    Ok(())
}

#[test]
fn text_its_tag_cannot_read_is_an_error_9225() -> Result<()> {
    for (input, want) in [
        (
            "!!int 1.5: 1\n",
            "strconv.ParseInt: parsing \"1.5\": invalid syntax",
        ),
        (
            "!!float abc: 1\n",
            "strconv.ParseFloat: parsing \"abc\": invalid syntax",
        ),
    ] {
        let (_, stderr, code) = run_yq_stdin_with_stderr("keys", input, JSON)?;
        assert_ne!(code, 0, "{input:?}");
        assert!(stderr.contains(want), "{input:?}: {stderr}");
    }
    Ok(())
}
