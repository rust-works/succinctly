//! #10091: a string the filter writes whose text reads as another YAML type (a date, `0b11`, `-0x1`)
//! is quoted, as yq quotes it. It was written bare, so it read back as a timestamp or a number. A
//! plain date of the document, or one `env(NAME)` reads, stays plain. Every expected value was
//! captured from yq v4.53.3.

use anyhow::Result;
use std::process::Command;

use crate::run_yq_stdin;

const DOC: &str = "n: 1\np: 2020-02-02\nq: \"2020-02-02\"\n";

/// (input, filter, yq's output).
const WRITTEN: &[(&str, &str, &str)] = &[
    (
        DOC,
        ".n = \"2027-01-01\"",
        "n: \"2027-01-01\"\np: 2020-02-02\nq: \"2020-02-02\"\n",
    ),
    (
        DOC,
        ".z = \"2027-01-01\"",
        "n: 1\np: 2020-02-02\nq: \"2020-02-02\"\nz: \"2027-01-01\"\n",
    ),
    // The text of the plain date it replaces, now a string.
    (
        "p: 2020-02-02\n",
        ".p = \"2020-02-02\"",
        "p: \"2020-02-02\"\n",
    ),
    ("n: 1\n", ".n |= \"2027-01-01\"", "n: \"2027-01-01\"\n"),
    ("n: 1\n", ".n = \"0b11\"", "n: \"0b11\"\n"),
    ("n: 1\n", ".n = \"-0x1\"", "n: \"-0x1\"\n"),
    (
        "n: 1\n",
        ".n = \"2027-01-01T01:02:03Z\"",
        "n: \"2027-01-01T01:02:03Z\"\n",
    ),
    (
        "# h\nn: 1 # c\n",
        ".n = \"2027-01-01\"",
        "# h\nn: \"2027-01-01\" # c\n",
    ),
    (
        "- 1\n- 2\n",
        ".[] = \"2027-01-01\"",
        "- \"2027-01-01\"\n- \"2027-01-01\"\n",
    ),
    (
        "a: [1, 2]\n",
        ".a[0] = \"2027-01-01T01:02:03Z\"",
        "a: [\"2027-01-01T01:02:03Z\", 2]\n",
    ),
    (
        "n: 1\n---\nn: 2\n",
        ".n = \"2027-01-01\"",
        "n: \"2027-01-01\"\n---\nn: \"2027-01-01\"\n",
    ),
    // Constructors.
    ("n: 1\n", "{\"d\": \"2027-01-01\"}", "d: \"2027-01-01\"\n"),
    (
        "n: 1\n",
        "[\"2027-01-01\", \"0b11\", \"-0x1\"]",
        "- \"2027-01-01\"\n- \"0b11\"\n- \"-0x1\"\n",
    ),
    (
        "n: 1\n",
        ".z = {\"d\": \"2027-01-01\"}",
        "n: 1\nz:\n  d: \"2027-01-01\"\n",
    ),
    (
        DOC,
        "[.p, \"2027-01-01\"]",
        "- 2020-02-02\n- \"2027-01-01\"\n",
    ),
];

/// What stays bare: a plain date that is copied or left alone, a date calculated from one, a text
/// that is no other type, and a string whose tag the filter takes away.
const BARE: &[(&str, &str, &str)] = &[
    (
        DOC,
        ".n = .p",
        "n: 2020-02-02\np: 2020-02-02\nq: \"2020-02-02\"\n",
    ),
    (
        DOC,
        ".z = .p",
        "n: 1\np: 2020-02-02\nq: \"2020-02-02\"\nz: 2020-02-02\n",
    ),
    ("p: 0b11\n", ".z = .p", "p: 0b11\nz: 0b11\n"),
    ("p: 2020-02-02\n", ".z = 1", "p: 2020-02-02\nz: 1\n"),
    ("p: 2020-02-02\n", "{\"k\": .p}", "k: 2020-02-02\n"),
    (
        "p: 2020-02-02\n",
        ".z = .p + \"24h\"",
        "p: 2020-02-02\nz: 2020-02-03T00:00:00Z\n",
    ),
    (
        "n: 1\n",
        ".n = (\"2027-01-01\" | from_yaml)",
        "n: 2027-01-01\n",
    ),
    ("n: 1\n", ".n = \"2027-13-01\"", "n: 2027-13-01\n"),
    ("n: 1\n", "\"2027-01-01\"", "2027-01-01\n"),
    (
        "n: 1\n",
        ".n = \"2027-01-01\" | .n tag = \"!!timestamp\"",
        "n: 2027-01-01\n",
    ),
    (
        "n: 1\n",
        ".n = \"2027-01-01\" | .n tag = \"\"",
        "n: 2027-01-01\n",
    ),
    (
        "a: !!timestamp \"2020-02-02\"\n",
        ".a style = \"\"",
        "a: 2020-02-02\n",
    ),
];

#[test]
fn a_date_shaped_string_the_filter_writes_is_quoted_10091() -> Result<()> {
    for (input, filter, expected) in WRITTEN.iter().chain(BARE) {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn pretty_print_quotes_only_the_written_string_10091() -> Result<()> {
    let input = "a: 2020-02-02\nb: {c: 2020-02-02}\n";
    let expected = "a: 2020-02-02\nb:\n  c: 2020-02-02\nd: \"2027-01-01\"\n";
    let (stdout, code) = run_yq_stdin(".d = \"2027-01-01\"", input, &["-P"])?;
    assert_eq!((stdout.as_str(), code), (expected, 0));
    Ok(())
}

/// `strenv(NAME)` is a string whatever the variable holds, and `env(NAME)` is what its text reads as.
#[test]
fn strenv_is_a_string_and_env_is_a_date_10091() -> Result<()> {
    for (filter, expected) in [
        (".n = strenv(D_10091)", "n: \"2027-01-01\"\n"),
        (".n |= strenv(D_10091)", "n: \"2027-01-01\"\n"),
        (".z = strenv(D_10091)", "n: 1\nz: \"2027-01-01\"\n"),
        (".n = env(D_10091)", "n: 2027-01-01\n"),
        (".z = env(D_10091)", "n: 1\nz: 2027-01-01\n"),
        (
            "{\"d\": strenv(D_10091), \"e\": env(D_10091)}",
            "d: \"2027-01-01\"\ne: 2027-01-01\n",
        ),
        ("strenv(D_10091)", "2027-01-01\n"),
    ] {
        let mut file = tempfile::NamedTempFile::new()?;
        std::io::Write::write_all(&mut file, b"n: 1\n")?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", filter])
            .arg(file.path())
            .env("D_10091", "2027-01-01")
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
