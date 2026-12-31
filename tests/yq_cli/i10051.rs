//! #10051: a plain date (or `0b11`) copied or merged over a quoted string stays what it is. The value
//! holds both as strings, so the copy took it for one and kept the target's quotes, which turned the
//! date into a `!!str`. Every row was captured from yq v4.53.3.

use anyhow::Result;
use std::process::{Command, Stdio};

use crate::{run_yq_files, run_yq_stdin};

/// (input, filter, yq's output).
const ROWS: &[(&str, &str, &str)] = &[
    (
        "released: \"TBD\"\ntag_date: 2024-06-01\n",
        ".released = .tag_date",
        "released: 2024-06-01\ntag_date: 2024-06-01\n",
    ),
    (
        "a: 'T' # keep\nb: 2024-06-01T10:00:00Z\n",
        ".a = .b",
        "a: 2024-06-01T10:00:00Z # keep\nb: 2024-06-01T10:00:00Z\n",
    ),
    ("a: \"T\"\nb: 0b11\n", ".a = .b", "a: 0b11\nb: 0b11\n"),
    (
        "a: !!str T\nb: 2024-06-01\n",
        ".a = .b",
        "a: 2024-06-01\nb: 2024-06-01\n",
    ),
    (
        "a: !foo \"T\"\nb: 2024-06-01\n",
        ".a = .b",
        "a: !foo 2024-06-01\nb: 2024-06-01\n",
    ),
    // One type on both sides: the target keeps its quotes and its tag.
    (
        "a: !!timestamp \"2020-01-01\"\nb: 2024-06-01\n",
        ".a = .b",
        "a: !!timestamp \"2024-06-01\"\nb: 2024-06-01\n",
    ),
    (
        "a: 'T'\nb: \"2024-06-01\"\n",
        ".a = .b",
        "a: '2024-06-01'\nb: \"2024-06-01\"\n",
    ),
    (
        "a: \"T\"\nb: !!str 2024-06-01\n",
        ".a = .b",
        "a: \"2024-06-01\"\nb: !!str 2024-06-01\n",
    ),
    (
        "- \"x\"\n- 2024-06-01\n",
        ".[0] = .[1]",
        "- 2024-06-01\n- 2024-06-01\n",
    ),
    (
        "base: {a: \"T\"}\nover: {a: 2024-06-01}\n",
        ".base * .over",
        "{a: 2024-06-01}\n",
    ),
    (
        "base: {a: \"T\"}\nover: {a: 0b11}\n",
        ".base * .over",
        "{a: 0b11}\n",
    ),
    (
        "base: {a: 'T'}\nover: {a: \"2024-06-01\"}\n",
        ".base * .over",
        "{a: '2024-06-01'}\n",
    ),
    (
        "base: {a: \"T\"}\nover: {a: 2024-06-01}\n",
        ".base *= .over",
        "base: {a: 2024-06-01}\nover: {a: 2024-06-01}\n",
    ),
    // A string the filter wrote is no date.
    (
        "base: {a: \"T\"}\n",
        ".base * {\"a\": \"2024-06-01\"}",
        "{a: \"2024-06-01\"}\n",
    ),
    (
        "base: {a: \"T\"}\n",
        ".base *= {\"a\": \"2024-06-01\"}",
        "base: {a: \"2024-06-01\"}\n",
    ),
];

#[test]
fn a_plain_date_copied_over_a_quoted_string_stays_a_date_10051() -> Result<()> {
    for (input, filter, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

/// The string an earlier stage wrote is copied as one. Only the copy's line is compared.
#[test]
fn a_date_shaped_string_of_an_earlier_stage_stays_a_string_10051() -> Result<()> {
    for filter in [
        ".c = \"2024-06-01\" | .a = .c",
        ".c = \"2024-06-01\" | . * {\"a\": .c}",
    ] {
        let (stdout, code) = run_yq_stdin(filter, "a: \"T\"\nc: 1\n", &[])?;
        assert_eq!(
            (stdout.lines().next(), code),
            (Some("a: \"2024-06-01\""), 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn a_plain_date_merged_from_another_file_stays_a_date_10051() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (one, two) = (dir.path().join("1.yaml"), dir.path().join("2.yaml"));
    std::fs::write(&one, "a: \"T\"\n")?;
    std::fs::write(&two, "a: 2024-06-01\n")?;
    for filter in [
        "select(fi == 0) * select(fi == 1)",
        ". as $i ireduce ({}; . * $i)",
    ] {
        let (stdout, stderr, code) = run_yq_files(filter, &[&one, &two], &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("a: 2024-06-01\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `env(NAME)` reads its text as YAML, so an unquoted date is a date and a quoted one is a string.
#[test]
fn a_date_from_the_environment_stays_a_date_10051() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.yaml");
    std::fs::write(&file, "a: \"T\"\n")?;
    for (filter, expected) in [
        (".a = env(I10051_DATE)", "a: 2024-06-01\n"),
        (".a |= env(I10051_DATE)", "a: 2024-06-01\n"),
        (".a = env(I10051_QUOTED)", "a: \"2024-06-01\"\n"),
        (".a = strenv(I10051_DATE)", "a: \"2024-06-01\"\n"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", filter])
            .arg(&file)
            .env("I10051_DATE", "2024-06-01")
            .env("I10051_QUOTED", "\"2024-06-01\"")
            .stdin(Stdio::null())
            .output()?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.as_str(),
                output.status.code()
            ),
            (expected, Some(0)),
            "{filter}"
        );
    }
    Ok(())
}
