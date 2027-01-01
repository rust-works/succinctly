//! #10189: a quoted date is a `!!str` to yq, whose `min` and `max` compare it as text with a string
//! that is no date, where a plain date in the same place is refused. A date *element* reads the
//! running pick as a time however it is quoted. Every row is `yq -o=json -I=0 FILTER` on the
//! document, captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// (document, filter, yq's stdout, yq's stderr, yq's exit status).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str, &str, i32)] = &[
    ("l: [\"2024-01-02\", latest, main]\n", ".l | min", "\"2024-01-02\"\n", "", 0),
    ("l: [\"2024-01-02\", latest, main]\n", ".l | max", "\"main\"\n", "", 0),
    ("l: ['2024-01-02', latest, main]\n", ".l | min", "\"2024-01-02\"\n", "", 0),
    ("l: ['2024-01-02', latest, main]\n", ".l | max", "\"main\"\n", "", 0),
    ("l: [2024-01-02, latest, main]\n", ".l | min", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [2024-01-02, latest, main]\n", ".l | max", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l:\n  - |-\n    2024-01-02\n  - zz\n", ".l | min", "\"2024-01-02\"\n", "", 0),
    ("l:\n  - |-\n    2024-01-02\n  - zz\n", ".l | max", "\"zz\"\n", "", 0),
    ("l: [!!str 2024-01-02, zz]\n", ".l | min", "\"2024-01-02\"\n", "", 0),
    ("l: [!!str 2024-01-02, zz]\n", ".l | max", "\"zz\"\n", "", 0),
    ("l: [!!timestamp \"2024-01-02\", zz]\n", ".l | min", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [!!timestamp \"2024-01-02\", zz]\n", ".l | max", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [!foo \"2024-01-02\", zz]\n", ".l | min", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [!foo \"2024-01-02\", zz]\n", ".l | max", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [! \"2024-01-02\", zz]\n", ".l | min", "\"2024-01-02\"\n", "", 0),
    ("l: [! \"2024-01-02\", zz]\n", ".l | max", "\"zz\"\n", "", 0),
    ("l: [! 2024-01-02, zz]\n", ".l | min", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [! 2024-01-02, zz]\n", ".l | max", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [&x \"2024-01-02\", zz]\n", ".l | min", "\"2024-01-02\"\n", "", 0),
    ("l: [&x \"2024-01-02\", zz]\n", ".l | max", "\"zz\"\n", "", 0),
    ("l: [\"2024-01-02T00:00:00Z\", zz]\n", ".l | min", "\"2024-01-02T00:00:00Z\"\n", "", 0),
    ("l: [\"2024-01-02T00:00:00Z\", zz]\n", ".l | max", "\"zz\"\n", "", 0),
    ("l: [\"2024-01-02\", 2024-01-03, zz]\n", ".l | min", "\"2024-01-02\"\n", "", 0),
    ("l: [\"2024-01-02\", 2024-01-03, zz]\n", ".l | max", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [\"2024-01-02\", 2024-01-01, zz]\n", ".l | min", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [\"2024-01-02\", 2024-01-01, zz]\n", ".l | max", "\"zz\"\n", "", 0),
    ("l: [latest, \"2024-01-02\"]\n", ".l | min", "", "Error: parsing time \"latest\" as \"2006-01-02\": cannot parse \"latest\" as \"2006\"\n", 1),
    ("l: [latest, \"2024-01-02\"]\n", ".l | max", "", "Error: parsing time \"latest\" as \"2006-01-02\": cannot parse \"latest\" as \"2006\"\n", 1),
    ("l: [\"2024-01-02\", latest, 3]\n", ".l | min", "", "Error: !!int not yet supported for comparison\n", 1),
    ("l: [\"2024-01-02\", latest, 3]\n", ".l | max", "", "Error: !!int not yet supported for comparison\n", 1),
    ("l: [\"2024-01-02\", ~, zz]\n", ".l | min", "\"2024-01-02\"\n", "", 0),
    ("l: [\"2024-01-02\", ~, zz]\n", ".l | max", "\"zz\"\n", "", 0),
    ("l: [\"2024-01-02\", \"2024\"]\n", ".l | min", "\"2024\"\n", "", 0),
    ("l: [\"2024-01-02\", \"2024\"]\n", ".l | max", "\"2024-01-02\"\n", "", 0),
    ("l: [\"2024-01-02\", \"\"]\n", ".l | min", "\"\"\n", "", 0),
    ("l: [\"2024-01-02\", \"\"]\n", ".l | max", "\"2024-01-02\"\n", "", 0),
    ("l: [\"2024-01-02\", latest, \"2024-01-03\"]\n", ".l | min", "\"2024-01-02\"\n", "", 0),
    ("l: [\"2024-01-02\", latest, \"2024-01-03\"]\n", ".l | max", "", "Error: parsing time \"latest\" as \"2006-01-02\": cannot parse \"latest\" as \"2006\"\n", 1),
    ("[\"2024-01-02\", latest, main]\n", "min", "\"2024-01-02\"\n", "", 0),
    ("[\"2024-01-02\", latest, main]\n", "max", "\"main\"\n", "", 0),
    ("l: [[1], [\"2024-01-02\", zz]]\n", ".l[1] | max", "\"zz\"\n", "", 0),
    ("l: [\"2024-01-02\", abc]\n---\nl: [2024-01-02, abc]\n", ".l | max", "\"abc\"\n", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [12-Jun-2011, zz]\n", "with_dtf(\"02-Jan-2006\"; .l | max)", "\"zz\"\n", "", 0),
    ("l: [\"12-Jun-2011\", zz]\n", "with_dtf(\"02-Jan-2006\"; .l | max)", "\"zz\"\n", "", 0),
    ("l: [!!timestamp 12-Jun-2011, zz]\n", "with_dtf(\"02-Jan-2006\"; .l | max)", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [2024-01-02, zz]\n", "with_dtf(\"02-Jan-2006\"; .l | max)", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [\"2024-01-02\", zz]\n", "with_dtf(\"02-Jan-2006\"; .l | max)", "\"zz\"\n", "", 0),
    ("l: [2024-01-02, latest, main]\n", "[.l[]] | max", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [2024-01-02, latest, main]\n", ".l |= max", "", "Error: !!str not yet supported for comparison\n", 1),
    ("l: [2024-01-02, latest, main]\n", "del(.l | max)", "", "Error: !!str not yet supported for comparison\n", 1),
    ("{a: 2024-01-02, b: zz}\n", "max", "", "Error: !!str not yet supported for comparison\n", 1),
];

#[test]
fn a_quoted_date_pick_compares_as_text_10189() -> Result<()> {
    for (document, filter, stdout, stderr, code) in ROWS {
        let (out, err, got) = run_yq_stdin_with_stderr(filter, document, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), got),
            (*stdout, *stderr, *code),
            "{document:?} | {filter}"
        );
    }
    Ok(())
}

/// A JSON string is a `!!str` too.
#[test]
fn a_json_date_pick_compares_as_text_10189() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(
        ".l | max",
        "{\"l\": [\"2024-01-02\", \"zz\"]}",
        &["-p=json", "-o=json", "-I=0"],
    )?;
    assert_eq!((out.as_str(), err.as_str(), code), ("\"zz\"\n", "", 0));
    Ok(())
}
