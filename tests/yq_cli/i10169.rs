//! #10169: a whole float the filter computes over JSON input keeps its `.0` in JSON output, as it
//! does over YAML input. Every expected value is captured live from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

const DOC: &str = r#"{"a":4,"b":1.50,"c":4.0,"e":1e20,"l":[3.0,1.5,2]}"#;

/// `(filter, output)` of a value the filter computes: yq's float arithmetic answers a `!!float`.
#[rustfmt::skip]
const COMPUTED: &[(&str, &str)] = &[
    (".a *= 1.5", r#"{"a":6.0,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".a * 1.5", "6.0"),
    (".a / 2", "2.0"),
    (".b + 0.5", "2.0"),
    (".b += .b", r#"{"a":4,"b":3.0,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".b |= . * 2", r#"{"a":4,"b":3.0,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".b -= .b", r#"{"a":4,"b":0.0,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".a *= 300000.5", r#"{"a":1.200002e+06,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".e * 1", "1e+20"),
    (".l[] *= 2", r#"{"a":4,"b":1.5,"c":4,"e":1e+20,"l":[6,3.0,4]}"#),
    (".l[] |= . * 1.0", r#"{"a":4,"b":1.5,"c":4,"e":1e+20,"l":[3.0,1.5,2.0]}"#),
    (".l + [.b * 2]", "[3,1.5,2,3.0]"),
    ("[.b * 2, .c]", "[3.0,4]"),
    (r#"{"x": .b * 2}"#, r#"{"x":3.0}"#),
    ("(.b * 2) as $x | .q = $x", r#"{"a":4,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2],"q":3.0}"#),
    (".l[] as $x ireduce (0.5; . + $x)", "7.0"),
    ("0 * -1.5", "-0.0"),
    ("with(.a; . *= 1.5)", r#"{"a":6.0,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".a *= 1.5 | .a += 0", r#"{"a":6.0,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".a *= 1.5 | .q = .a", r#"{"a":6.0,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2],"q":6.0}"#),
    (".a *= 1.5 | .l = [.a, .c] | .l | sort", "[4,6.0]"),
    (".a *= 1.5 | .a | . * 1", "6.0"),
    (".a * 1.5, .c", "6.0\n4"),
    ("[.a / 2] | @json", r#""[2.0]""#),
];

/// `(filter, output)` of a whole float the document holds: an integer to yq's JSON decoder, so it
/// has no `.0`, moved or used in integer arithmetic.
#[rustfmt::skip]
const DOCUMENT: &[(&str, &str)] = &[
    (".", r#"{"a":4,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".c", "4"),
    (".c * 1", "4"),
    (".c + 1", "5"),
    (".c % 3", "1"),
    (".q = .c", r#"{"a":4,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2],"q":4}"#),
    (".l | sort", "[1.5,2,3]"),
    (".l | map(. * 1)", "[3,1.5,2]"),
    (".l | unique", "[3,1.5,2]"),
    (".l[] as $x ireduce (0; . + $x)", "6.5"),
    (".c | to_number", "4"),
    (".c as $x | [$x]", "[4]"),
    ("to_entries", r#"[{"key":"a","value":4},{"key":"b","value":1.5},{"key":"c","value":4},{"key":"e","value":1e+20},{"key":"l","value":[3,1.5,2]}]"#),
    ("with_entries(.)", r#"{"a":4,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".a *= 1.3", r#"{"a":5.2,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
    (".l += [.c]", r#"{"a":4,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2,4]}"#),
    (".c |= .", r#"{"a":4,"b":1.5,"c":4,"e":1e+20,"l":[3,1.5,2]}"#),
];

/// The cursor route, the DOM route and `--eval-all` answer alike.
#[test]
fn a_computed_whole_float_keeps_its_point_over_json_input_10169() -> Result<()> {
    for (filter, want) in COMPUTED.iter().chain(DOCUMENT) {
        for route in [&[][..], &["-P"], &["--eval-all"]] {
            let args = [&["-p=json", "-o=json", "-I=0"][..], route].concat();
            let (out, code) = run_yq_stdin(filter, DOC, &args)?;
            assert_eq!(code, 0, "`{filter}` {route:?}: {out:?}");
            assert_eq!(out.trim_end_matches('\n'), *want, "`{filter}` {route:?}");
        }
    }
    Ok(())
}

#[test]
fn pretty_yaml_and_inplace_output_of_json_input_10169() -> Result<()> {
    let (out, code) = run_yq_stdin(
        ".a *= 1.5 | pick([\"a\", \"c\"])",
        DOC,
        &["-p=json", "-o=json"],
    )?;
    assert_eq!(
        (out.as_str(), code),
        ("{\n  \"a\": 6.0,\n  \"c\": 4\n}\n", 0)
    );

    // YAML output tags the float instead, as before.
    #[rustfmt::skip]
    let yaml: &[(&str, &str)] = &[
        (".a *= 1.5", "a: !!float 6\nb: 1.5\nc: 4\ne: 1e+20\nl:\n  - 3\n  - 1.5\n  - 2\n"),
        (".b * 2", "3\n"),
        ("[.c, .b * 2]", "- 4\n- !!float 3\n"),
    ];
    for (filter, want) in yaml {
        let (out, code) = run_yq_stdin(filter, DOC, &["-p=json", "-o=yaml"])?;
        assert_eq!((out.as_str(), code), (*want, 0), "`{filter}`");
    }

    let mut file = NamedTempFile::with_suffix(".json")?;
    write!(file, "{{\"a\": 4.0, \"b\": 4}}")?;
    let path = file.path().to_str().expect("temp path is UTF-8");
    let (out, code) = run_yq_file(".b *= 1.5", path, &["-i", "-I=0"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(
        std::fs::read_to_string(path)?.trim_end(),
        "{\"a\":4,\"b\":6.0}"
    );
    Ok(())
}
