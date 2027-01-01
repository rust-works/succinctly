//! #10190: yq's `@csv` and `@tsv` drop the trailing newlines of a scalar input, and only those.
//! Every expected output is what yq v4.53.3 prints (`-o=json -I=0`, or `-o=csv` and `-o=tsv`).

use anyhow::Result;

use crate::run_yq_stdin;

/// (document, the JSON string both `@csv` and `@tsv` give for `.t`).
const ROWS: &[(&str, &str)] = &[
    ("t: |\n  a\n  b\n", "\"a\\nb\"\n"),
    ("t: |+\n  a\n\n\n", "\"a\"\n"),
    ("t: >\n  a\n", "\"a\"\n"),
    ("t: \"a\\n\\n\\n\"\n", "\"a\"\n"),
    ("t: \"\\n\\n\"\n", "\"\"\n"),
    ("t: \"\\na\\n b\\n\"\n", "\"\\na\\n b\"\n"),
    ("t: \"a\\r\\n\"\n", "\"a\\r\"\n"),
    ("t: \"a\\n\\r\"\n", "\"a\\n\\r\"\n"),
    ("t: \"a \\n\"\n", "\"a \"\n"),
    ("t: \"a,b\\n\"\n", "\"a,b\"\n"),
    ("t: !foo \"a\\n\"\n", "\"a\"\n"),
];

#[test]
fn csv_and_tsv_chomp_a_scalar_input_10190() -> Result<()> {
    for &(document, expected) in ROWS {
        for filter in [".t | @csv", ".t | @tsv"] {
            let (output, code) = run_yq_stdin(filter, document, &["-o=json", "-I=0"])?;
            assert_eq!(code, 0, "{filter} over {document:?}");
            assert_eq!(output, expected, "{filter} over {document:?}");
        }
    }
    Ok(())
}

/// A newline inside a record's quoted field stays, trailing or not.
#[test]
fn a_record_field_keeps_its_newline_10190() -> Result<()> {
    for filter in ["@csv", "@tsv"] {
        let (output, code) = run_yq_stdin(filter, "[\"a\\n\"]\n", &["-o=json", "-I=0"])?;
        assert_eq!(
            (output.as_str(), code),
            ("\"\\\"a\\n\\\"\"\n", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// The output formats write the scalar's text as it is, then a line end.
#[test]
fn csv_and_tsv_output_keeps_the_newlines_10190() -> Result<()> {
    for format in ["-o=csv", "-o=tsv"] {
        let (output, code) = run_yq_stdin(".", "\"a\\nb\\n\\n\"\n", &[format])?;
        assert_eq!((output.as_str(), code), ("a\nb\n\n\n", 0), "{format}");
    }
    Ok(())
}
