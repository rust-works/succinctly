//! #4136: a mapping key that a bracket expression creates from a string that reads as a bool, a null,
//! a float or a date is quoted, so that it reads back as the string (rows captured live from pinned
//! yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin;

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let got = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((got.0.as_str(), got.1), (expected, 0), "{filter} on {doc}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn string_literal_path_keys_are_quoted_4136() -> Result<()> {
    check(&[
        ("a: x\n", ".m[(\"true\")] = 1", "a: x\nm:\n  \"true\": 1\n"),
        ("a: x\n", ".m[(\"true\")] |= 1", "a: x\nm:\n  \"true\": 1\n"),
        ("a: x\n", ".m[(\"true\")] += 1", "a: x\nm:\n  \"true\": 1\n"),
        ("a: x\n", "{} | .[(\"true\")] = 1", "\"true\": 1\n"),
        ("a: x\n", ".m[(\"~\")] = 1", "a: x\nm:\n  \"~\": 1\n"),
        ("a: x\n", ".m[(\"tr\" + \"ue\")] = 1", "a: x\nm:\n  \"true\": 1\n"),
        ("a: x\n", ".m[(\"2020-01-01\")] = 1", "a: x\nm:\n  \"2020-01-01\": 1\n"),
        ("a: x\n", ".m[(\"1.50\")].x = 1", "a: x\nm:\n  \"1.50\":\n    x: 1\n"),
        ("a: x\n", ".m[(\"true\", \"x\")] = 1", "a: x\nm:\n  \"true\": 1\n  x: 1\n"),
        ("a: x\n", "(.m[(\"true\")], .m[\"null\"]) |= 1", "a: x\nm:\n  \"true\": 1\n  \"null\": 1\n"),
        ("a: x\n", "(.m[\"null\"], .m[(\"true\")]) = 1", "a: x\nm:\n  \"null\": 1\n  \"true\": 1\n"),
        ("a: x\n", "(.m[(\"true\")] // .m.x) = 1", "a: x\nm:\n  \"true\": null\n  x: 1\n"),
        ("a: x\n", ".m[\"null\"][(\"true\")] = 1", "a: x\nm:\n  \"null\":\n    \"true\": 1\n"),
        ("a: x\n", ".m[(\"true\")][\"null\"] = 1", "a: x\nm:\n  \"true\":\n    \"null\": 1\n"),
        ("a: x\n", ".m[\"null\"][(\"true\")] |= 1", "a: x\nm:\n  \"null\":\n    \"true\": 1\n"),
        ("a: x\n", "(.m | .[(\"true\")][\"1.5\"]) = 1", "a: x\nm:\n  \"true\":\n    \"1.5\": 1\n"),
        ("a: x\n", ".m[(\"true\")][1] = 3", "a: x\nm:\n  \"true\":\n    - null\n    - 3\n"),
        ("a: x\n", ".m[(\"true\")] |= select(. == 1)", "a: x\nm:\n  \"true\": null\n"),
        ("a: x\n", "with(.m[(\"true\")]; . = 1)", "a: x\nm:\n  \"true\": 1\n"),
        ("a: x\n", ".l[0][(\"true\")] = 1", "a: x\nl:\n  - \"true\": 1\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn string_variable_path_keys_are_quoted_4136() -> Result<()> {
    check(&[
        ("a: x\n", "\"true\" as $k | .m[$k] = 1", "a: x\nm:\n  \"true\": 1\n"),
        ("a: x\n", "\"true\" as $k | .m[$k] |= 1", "a: x\nm:\n  \"true\": 1\n"),
        ("a: x\n", "\"2020-01-01\" as $k | {} | .[$k] = 1", "\"2020-01-01\": 1\n"),
        ("a: x\n", "(\"true\", \"x\") as $k ireduce ({}; .[$k] = 1)", "\"true\": 1\nx: 1\n"),
        ("a: x\n", "(\"true\", \"x\") as $k ireduce ({\"m\": {}}; .m[$k] = 1)", "m:\n  \"true\": 1\n  x: 1\n"),
        ("a: x\n", "(\"true\", \"x\") as $k ireduce ({}; .m[$k] += 1)", "m:\n  \"true\": 1\n  x: 1\n"),
        ("a: x\n", "(\"a\", \"b\") as $k ireduce ({\"a\": {}, \"b\": {}}; .[$k][\"true\"] = 1)", "a:\n  \"true\": 1\nb:\n  \"true\": 1\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn computed_string_path_keys_are_quoted_4136() -> Result<()> {
    check(&[
        ("b: true\nt: x\n", ".m[.b | tostring] = 1", "b: true\nt: x\nm:\n  \"true\": 1\n"),
        ("b: true\nt: x\n", ".m[\"\\(.b)\"] = 1", "b: true\nt: x\nm:\n  \"true\": 1\n"),
        ("b: true\nt: x\n", ".m[.b | tostring | trim] = 1", "b: true\nt: x\nm:\n  \"true\": 1\n"),
        ("b: true\nt: x\n", ".m[[\"true\"] | join(\"\")] = 1", "b: true\nt: x\nm:\n  \"true\": 1\n"),
        ("b: true\nt: x\n", ".m[\"xtrue\" | sub(\"x\", \"\")] = 1", "b: true\nt: x\nm:\n  \"true\": 1\n"),
        ("b: true\nt: x\n", ".m[\"TRUE\" | downcase] |= 1", "b: true\nt: x\nm:\n  \"true\": 1\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn document_string_path_keys_are_quoted_4136() -> Result<()> {
    check(&[
        ("t: \"true\"\nd: \"2020-01-01\"\n", ".m[.t] = 1", "t: \"true\"\nd: \"2020-01-01\"\nm:\n  \"true\": 1\n"),
        ("t: \"true\"\nd: \"2020-01-01\"\n", ".m[.t] |= 1", "t: \"true\"\nd: \"2020-01-01\"\nm:\n  \"true\": 1\n"),
        ("t: \"true\"\nd: \"2020-01-01\"\n", ".m[.d] = 1", "t: \"true\"\nd: \"2020-01-01\"\nm:\n  \"2020-01-01\": 1\n"),
        ("t: \"true\"\nd: \"2020-01-01\"\n", ".m[.t][.d] = 1", "t: \"true\"\nd: \"2020-01-01\"\nm:\n  \"true\":\n    \"2020-01-01\": 1\n"),
    ])
}

/// `keys` gives a plain bool key as its text (#2802), which must not turn into a string here.
#[test]
#[rustfmt::skip]
fn path_keys_that_are_no_strings_stay_bare_4136() -> Result<()> {
    check(&[
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", ".m[.b] = 1", "a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\nm:\n  true: 1\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", ".m[.d] = 1", "a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\nm:\n  2020-01-01: 1\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", ".m[~] = 1", "a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\nm:\n  ~: 1\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", ".m[(~)] = 1", "a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\nm:\n  ~: 1\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", ".m[~][(\"true\")] = 1", "a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\nm:\n  ~:\n    \"true\": 1\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", ".m[(\"true\")][.b] = 1", "a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\nm:\n  \"true\":\n    true: 1\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", ".m[.k | keys | .[0]] = 1", "a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\nm:\n  true: 1\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", "(.k | keys | .[0]) as $k | .m[$k] = 1", "a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\nm:\n  true: 1\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", "(.k | keys | .[]) as $k ireduce ({}; .[$k] = 1)", "true: 1\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", ".k[(\"true\")] = 2", "a: x\nb: true\nd: 2020-01-01\nk: {true: 2}\n"),
        ("a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\n", ".b as $k | .m[$k] = 1", "a: x\nb: true\nd: 2020-01-01\nk: {true: 1}\nm:\n  true: 1\n"),
        ("k: {true: 1, a: 2, null: 3}\n", "(.k | to_entries | .[]) as $e ireduce ({}; .[$e.key] = $e.value)", "true: 1\na: 2\nnull: 3\n"),
        ("k: {true: 1, a: 2, null: 3}\n", "(.k | keys | .[]) as $k ireduce ({}; .[$k] = 1)", "true: 1\na: 1\nnull: 1\n"),
        ("k: {true: 1, a: 2, null: 3}\n", ".m[.k | keys | .[]] = 1", "k: {true: 1, a: 2, null: 3}\nm:\n  true: 1\n  a: 1\n  null: 1\n"),
    ])
}
