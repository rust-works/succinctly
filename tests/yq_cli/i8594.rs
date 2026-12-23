//! #8594: a plain scalar such as `1_000` or `0X2A` is a number in yq and was a string here, so
//! `-i '.v += 1'` on `v: 1_000` wrote `1_0001`. Every row is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, flags, stdout)`.
type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);

fn check(rows: &[Row]) -> Result<()> {
    for (doc, filter, flags, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, 0),
            "{doc:?} {filter} {flags:?}"
        );
    }
    Ok(())
}

const JSON: &[&str] = &["-o=json", "-I0"];

#[test]
fn test_go_yaml_number_spellings_are_numbers_8594() -> Result<()> {
    for (spelling, tag, json, plus_one) in [
        ("1_000", "!!int", "1000", "1001"),
        ("-1_000", "!!int", "-1000", "-999"),
        ("+1_000", "!!int", "1000", "1001"),
        ("0x1_0", "!!int", "16", "0x11"),
        // yq reads a leading `0` with underscores as decimal, not octal.
        ("0_17", "!!int", "17", "18"),
        ("0o1_7", "!!int", "15", "0o20"),
        ("0X2A", "!!int", "42", "0x2B"),
        ("0x_2A", "!!int", "42", "0x2B"),
        ("1_", "!!int", "1", "2"),
        ("1__0", "!!int", "10", "11"),
        ("-_1", "!!int", "-1", "0"),
        ("2024_01_02", "!!int", "20240102", "20240103"),
        ("1_000.5", "!!float", "1000.5", "1001.5"),
        (".5_0", "!!float", "0.5", "1.5"),
        ("0_8", "!!float", "8.0", "9"),
        ("08_0", "!!float", "80.0", "81"),
    ] {
        let doc = format!("a: {spelling}\n");
        for (filter, flags, want) in [
            (".a | tag", &[][..], tag),
            (".a", JSON, json),
            (".a + 1", &[][..], plus_one),
        ] {
            let (stdout, code) = run_yq_stdin(filter, &doc, flags)?;
            assert_eq!(
                (stdout.as_str(), code),
                (format!("{want}\n").as_str(), 0),
                "{spelling} {filter}"
            );
        }
    }
    Ok(())
}

/// yq tags these as numbers or leaves them strings, and calculates with none of them.
/// Underscore-run floats (`1__0.5`, `1.5_`, `1_e5`) now fail as `ParseFloat` in `i7141.rs`.
#[test]
fn test_spellings_yq_cannot_calculate_with_stay_strings_8594() -> Result<()> {
    for spelling in ["0b101", "0O17", "-0x2A", "+0o17", "-0X2A", "_1", "1_000:00"] {
        let doc = format!("a: {spelling}\n");
        let (stdout, code) = run_yq_stdin(".a", &doc, JSON)?;
        assert_eq!(
            (stdout.as_str(), code),
            (format!("\"{spelling}\"\n").as_str(), 0),
            "{spelling}"
        );
    }
    Ok(())
}

#[test]
fn test_a_write_keeps_the_spelling_of_an_underscored_number_8594() -> Result<()> {
    check(&[
        ("v: 1_000\n", ".v += 1", &[], "v: 1001\n"),
        ("v: 1_000\n", ".v | select(. > 100)", &[], "1_000\n"),
        ("v: 1_000\n", ".w = .v", &[], "v: 1_000\nw: 1_000\n"),
        ("v: 1_000.5\n", ".v = .v", &[], "v: 1_000.5\n"),
        ("v: 1_000.5\n", ".zz = 1", &[], "v: 1_000.5\nzz: 1\n"),
        ("v: 1e1_0\n", ". as $x | $x", &[], "v: 1e1_0\n"),
        ("v: -.5_0\n", ".", &["-P"], "v: -.5_0\n"),
        ("v: 0_8\n", ".zz = 1", &[], "v: 0_8\nzz: 1\n"),
        ("v: 0X2A\n", ".zz = 1", &[], "v: 0X2A\nzz: 1\n"),
        ("v: 1_000\n", ".v | to_string", &[], "1_000\n"),
    ])
}

/// A string spelled like one of these is quoted, so that yq reads it back as a string.
#[test]
fn test_a_string_that_reads_as_a_number_is_quoted_8594() -> Result<()> {
    check(&[
        ("b: 1\n", ".b = \"1_000\"", &[], "b: \"1_000\"\n"),
        ("b: 1\n", ".b = \"0X2A\"", &[], "b: \"0X2A\"\n"),
        ("b: 1\n", ".b = \"1_000.5\"", &[], "b: \"1_000.5\"\n"),
        ("a: \"1_000\"\n", ".", &[], "a: \"1_000\"\n"),
        ("a: \"1_000\"\n", ".a | tag", &[], "!!str\n"),
        (
            "{\"a\":\"1_000\"}\n",
            ".",
            &["-p=json", "-o=yaml"],
            "a: \"1_000\"\n",
        ),
    ])
}

#[test]
fn test_transcoded_inputs_read_the_spellings_too_8594() -> Result<()> {
    check(&[
        ("a = 1_000\n", ".", &["-p=toml", "-o=yaml"], "a: 1_000\n"),
        ("a = 1_000\n", ".a + 1", &["-p=toml", "-o=yaml"], "1001\n"),
        // A properties value is a string in yq, so `+` joins it.
        (
            "a = 1_000\n",
            ".a + 1",
            &["-p=props", "-o=yaml"],
            "1_0001\n",
        ),
        ("k\n1_000\n", ".[0].k + 1", &["-p=csv", "-o=yaml"], "1001\n"),
    ])
}

/// The `env` and `from_yaml` readers parse their text as a document.
#[test]
fn test_from_yaml_reads_the_spellings_8594() -> Result<()> {
    check(&[
        ("a: \"1_000\"\n", ".a | from_yaml | tag", &[], "!!int\n"),
        ("a: \"1_000\"\n", ".a | from_yaml + 1", &[], "1001\n"),
    ])
}

/// An explicit `!!int` reads `0X` as the untagged spelling does.
#[test]
fn test_an_int_tag_reads_the_upper_case_hex_prefix_8594() -> Result<()> {
    check(&[
        ("a: !!int 0X2A\n", ".", &["-P"], "a: 0X2A\n"),
        ("a: !!int 0X2A\n", ".a + 1", &[], "0x2B\n"),
    ])
}

/// Removing a tag leaves the spelling, not the number's printed form.
#[test]
fn test_removing_a_tag_keeps_the_spelling_8594() -> Result<()> {
    check(&[
        ("a: !!str 1_000\n", ".a tag=\"\"", &[], "a: 1_000\n"),
        ("a: !!str 0X2A\n", ".a tag=\"\"", &[], "a: 0X2A\n"),
        ("a: !!float 1_000.5\n", ".a tag=\"\"", &[], "a: 1_000.5\n"),
        ("a: !!str 1_000\n", ".a tag=\"\" | .a", &[], "1_000\n"),
    ])
}

/// `-P` keeps the tag on a spelling its tag's parser refuses, which bare would be quoted.
#[test]
fn test_pretty_print_keeps_a_number_tag_on_text_8594() -> Result<()> {
    check(&[
        ("a: !!float 0X2A\n", ".", &["-P"], "a: !!float 0X2A\n"),
        ("a: !!float 1_\n", ".", &["-P"], "a: !!float 1_\n"),
        ("a: !!int 1_000.5\n", ".", &["-P"], "a: !!int 1_000.5\n"),
    ])
}
