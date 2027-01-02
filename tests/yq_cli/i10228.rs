//! #10228: `--eval-all` read a date-like string of a JSON document as `!!timestamp`, so a `select` by
//! tag dropped it and the string builtins refused it.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const ONE: &str = "{\"d\":\"2020-01-01\",\"n\":1}\n";
const TWO: &str = "{\"d\":\"2020-01-01\",\"n\":1}\n{\"d\":\"z\",\"n\":2}\n";
const LIST: &str = "[{\"d\":\"2020-01-01\",\"n\":1},{\"d\":\"z\",\"n\":2}]\n";
const ROOT: &str = "\"2020-01-01T10:00:00Z\"\n";

/// (stdin, filter, yq's stdout).
#[rustfmt::skip]
const JSON: &[(&str, &str, &str)] = &[
    (ONE, ".d | tag", "\"!!str\"\n"),
    (ONE, ".d | type", "\"!!str\"\n"),
    (ONE, "with_entries(select(.value | tag == \"!!str\"))", "{\"d\":\"2020-01-01\"}\n"),
    (ONE, "to_entries | map(.value | tag)", "[\"!!str\",\"!!int\"]\n"),
    (ONE, "[.. | tag]", "[\"!!map\",\"!!str\",\"!!int\"]\n"),
    (ONE, "[.. | select(tag == \"!!str\")]", "[\"2020-01-01\"]\n"),
    (ONE, ". as $x | $x.d | tag", "\"!!str\"\n"),
    (ONE, ".d as $x | [$x | tag]", "[\"!!str\"]\n"),
    (ONE, ".d | parent | .d | tag", "\"!!str\"\n"),
    (ONE, ".d | split(\"-\")", "[\"2020\",\"01\",\"01\"]\n"),
    (ONE, ".d | sub(\"-\", \"\")", "\"20200101\"\n"),
    (ONE, ".d | test(\"^20\")", "true\n"),
    (ONE, ".d | upcase", "\"2020-01-01\"\n"),
    (ONE, ".d | trim", "\"2020-01-01\"\n"),
    (ONE, ".d | @base64", "\"MjAyMC0wMS0wMQ==\"\n"),
    (ONE, ".d | @uri", "\"2020-01-01\"\n"),
    (ONE, ".d[0:4]", "\"2020\"\n"),
    (ONE, ".d = \"2021-02-03\" | .d | tag", "\"!!str\"\n"),
    (ONE, ".d |= split(\"-\")", "{\"d\":[\"2020\",\"01\",\"01\"],\"n\":1}\n"),
    (ONE, "[.d] | map(tag)", "[\"!!str\"]\n"),
    (TWO, ".d | tag", "\"!!str\"\n\"!!str\"\n"),
    (TWO, "[.[] | tag]", "[\"!!str\",\"!!int\",\"!!str\",\"!!int\"]\n"),
    (TWO, "select(.d | tag == \"!!str\") | .n", "1\n2\n"),
    (TWO, ". as $i ireduce ({}; . * $i) | .d", "\"z\"\n"),
    (LIST, "map(select(.d | tag == \"!!str\"))", "[{\"d\":\"2020-01-01\",\"n\":1},{\"d\":\"z\",\"n\":2}]\n"),
    (LIST, "filter(.d | tag == \"!!str\")", "[{\"d\":\"2020-01-01\",\"n\":1},{\"d\":\"z\",\"n\":2}]\n"),
    (LIST, "group_by(.d | tag)", "[[{\"d\":\"2020-01-01\",\"n\":1},{\"d\":\"z\",\"n\":2}]]\n"),
    (LIST, "unique_by(.d | tag) | length", "1\n"),
    (LIST, "any_c(.d | tag == \"!!timestamp\")", "false\n"),
    (LIST, "map(.d | split(\"-\"))", "[[\"2020\",\"01\",\"01\"],[\"z\"]]\n"),
    (ROOT, "tag", "\"!!str\"\n"),
    (ROOT, "split(\"T\")", "[\"2020-01-01\",\"10:00:00Z\"]\n"),
];

fn check(rows: &[(&str, &str, &str)], args: &[&str]) -> Result<()> {
    for (stdin, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, stdin, args)?;
        assert_eq!(
            (code, out.as_str()),
            (0, *want),
            "{filter} over {stdin:?}: {err}"
        );
    }
    Ok(())
}

#[test]
fn a_json_string_is_no_timestamp_under_eval_all_10228() -> Result<()> {
    check(JSON, &["ea", "-p", "json", "-o", "json", "-I0"])
}

/// A plain date of a YAML document still is one.
#[test]
fn a_yaml_date_is_still_a_timestamp_under_eval_all_10228() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        ("d: 2020-01-01\n", ".d | tag", "\"!!timestamp\"\n"),
        ("d: 2020-01-01\n", "with_entries(select(.value | tag == \"!!str\"))", "{}\n"),
    ];
    check(&rows, &["ea", "-o", "json", "-I0"])?;
    let (out, err, code) =
        run_yq_stdin_with_stderr(".d | split(\"-\")", "d: 2020-01-01\n", &["ea"])?;
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(
        err.contains("cannot split !!timestamp, can only split strings"),
        "{err}"
    );
    Ok(())
}
