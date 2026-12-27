//! #7018 final slice: `to_yaml`, `to_yaml(N)`, `@yaml`, `tostring`, and string interpolation
//! over `--eval-all`, bound-variable, and write-RHS `map` results, plus multi-doc `ea |= map`.
//! Every expected output is captured from yq v4.53.3.

use crate::{run_yq_files, run_yq_stdin_with_stderr};
use anyhow::Result;
use std::io::Write as _;

#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    // `--eval-all` + `to_yaml` / `to_yaml(N)` / `@yaml` / `tostring` / interpolation / `@props`
    ("(.a | map(.)) | to_yaml", &["ea"], "a: [1, 2]\n", "[1, 2]\n\n"), ("(.a | map(.)) | to_yaml", &["ea"], "a: {x: 1, y: 2}\n", "[1, 2]\n\n"), ("(.a | map(.)) | to_yaml", &["ea"], "a: !!seq [1, 2]\n", "!!seq [1, 2]\n\n"), ("(.a | map(.)) | to_yaml", &["ea"], "a: !foo {x: 1}\n", "!!seq [1]\n\n"),
    ("(.a | map(.)) | to_yaml", &["ea"], "a: !!seq\n  - 1\n", "!!seq\n- 1\n\n"), ("(.a | map(select(. > 5))) | to_yaml", &["ea"], "a: !!seq\n  - 1\n", "!!seq []\n\n"), ("(.a | map(.)) | to_yaml", &["ea"], "a: !foo []\n", "!foo []\n\n"), ("(.a | map(.)) | to_yaml", &["ea"], "a: &x []\n", "&x []\n\n"),
    ("(.a | map(.)) | to_yaml", &["ea"], "a: []\n", "[]\n\n"), ("(.a | map(.)) | to_yaml", &["ea"], "a: {}\n", "{}\n\n"), ("(.a | map(.)) | to_yaml", &["ea"], "a: 1\n", "1\n\n"), ("(.a | map(. + 1) | .[0]) | to_yaml", &["ea", "-o=json", "-I=0"], "a: [1, 2]\n", "\"2\\n\"\n"),
    ("(.b | map(.)) | to_yaml", &["ea"], "a: &x !!seq [1, 2]\nb: *x\n", "- 1\n- 2\n\n"), ("(.b | map(.)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: &x !foo []\nb: *x\n", "\"*x\\n\"\n"), ("(.a | map(.)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: [1, 2]\n", "\"[1, 2]\\n\"\n"), ("(.a | map(.)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [1, 2]\\n\"\n"),
    ("(.a | map(.)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: !foo {x: 1}\n", "\"!!seq [1]\\n\"\n"), ("(.a | map(.)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: !!seq\n  - 1\n", "\"!!seq\\n- 1\\n\"\n"), ("(.a | map(.)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: ['foo', 'bar']\n", "\"['foo', 'bar']\\n\"\n"), ("(.a | map(.)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: [1, 2] # lc\n", "\"[1, 2]\\n\"\n"),
    ("(.a | map(.)) | to_yaml", &["ea", "-o=json", "-I=0"], "a:\n  - 1\n  - 2\n", "\"- 1\\n- 2\\n\"\n"), ("{\"x\": (.a | map(.))} | to_yaml(4)", &["ea", "-o=json", "-I=0"], "a: !!seq\n  - 1\n", "\"x: !!seq\\n    - 1\\n\"\n"), ("(.a | map(.)) | @yaml", &["ea", "-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [1, 2]\\n\"\n"), ("(.a | map(.)) | tostring", &["ea", "-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [1, 2]\"\n"),
    ("(.a | map(.)) | tostring", &["ea", "-o=json", "-I=0"], "a: !foo []\n", "\"!foo []\"\n"), ("\"\\(.a | map(.))\"", &["ea", "-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [1, 2]\"\n"), ("{\"x\": (.a | map(.))} | @props", &["ea", "-o=json", "-I=0"], "a: [1, 2]\n", "\"x.0 = 1\\nx.1 = 2\\n\"\n"), ("(.a | map(.)) | to_yaml", &["ea", "-P"], "a: !!seq [1, 2]\n", "!!seq [1, 2]\n\n"),
    ("(.a | map(.)) | tostring", &["ea", "-P"], "a: !!seq [1, 2]\n", "!!seq [1, 2]\n"), ("(.a | map(.)) | to_yaml", &["ea"], "a: [1, 2]\n---\na: !!seq [3, 4]\n", "[1, 2]\n\n!!seq [3, 4]\n\n"), ("(.a | map(.)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: [1, 2]\n---\na: !!seq [3, 4]\n", "\"[1, 2]\\n\"\n\"!!seq [3, 4]\\n\"\n"), ("(.a | map(. + 1, . + 2)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: !!seq [1]\n", "\"!!seq [2, 3]\\n\"\n"),
    // Bound-variable `map` + `to_yaml` / `@yaml` / `tostring` / interpolation
    ("(.a as $m | $m | map(. == 1)) | to_yaml", &[], "a: [1, 2]\n", "[true, false]\n\n"), ("(.a as $m | $m | map(. == 1)) | to_yaml", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [true, false]\\n\"\n"), ("(.a as $m | $m | map(. == 1)) | to_yaml", &["-o=json", "-I=0"], "a: !foo {x: 1}\n", "\"!!seq [true]\\n\"\n"), ("(.a as $m | $m | map(. == 1)) | to_yaml", &["-o=json", "-I=0"], "a: !!seq\n  - 1\n", "\"!!seq\\n- true\\n\"\n"),
    ("(.a as $m | $m | map(. == 1)) | to_yaml", &["-o=json", "-I=0"], "a: !foo []\n", "\"!foo []\\n\"\n"), ("(.a as $m | $m | map(. == 1)) | to_yaml", &["-o=json", "-I=0"], "a: 1\n", "\"1\\n\"\n"), ("(.b as $m | $m | map(. == 1)) | to_yaml", &["-o=json", "-I=0"], "a: &x !!seq [1, 2]\nb: *x\n", "\"- true\\n- false\\n\"\n"), ("(.a as $m | $m | map(. == 1)) | @yaml", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [true, false]\\n\"\n"),
    ("(.a as $m | $m | map(. == 1)) | tostring", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [true, false]\"\n"), (".a as $m | \"\\($m | map(. == 1))\"", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [true, false]\"\n"), (".a as $m | \"\\($m | map(. == 1))\"", &["-o=json", "-I=0"], "a: !foo []\n", "\"!foo []\"\n"), (".b as $m | \"\\($m | map(. == 1))\"", &["-o=json", "-I=0"], "a: &x !!seq [1, 2]\nb: *x\n", "\"- true\\n- false\"\n"),
    (".a as $m | {\"x\": ($m | map(. == 1))} | to_yaml", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"x: !!seq [true, false]\\n\"\n"), ("(.a | map(.)) as $m | $m | map(. == 1) | to_yaml", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [true, false]\\n\"\n"), ("(.a as $m | $m | map(. == 1)) | to_yaml", &["ea", "-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [true, false]\\n\"\n"), ("(.a as $m | $m | map(. == 1)) | to_yaml", &["-P"], "a: !!seq [1, 2]\n", "!!seq [true, false]\n\n"),
    // Top-level interpolation & write-RHS / update `map` + YAML encoders
    ("\"\\(.a | map(.))\"", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [1, 2]\"\n"), ("\"\\(. | map(.))\"", &["-o=json", "-I=0"], "# head\n[1, 2]\n", "\"[1, 2]\"\n"), ("\"\\(. | map(.))\"", &["-o=json", "-I=0"], "# head\n!foo []\n", "\"# head\\n!foo []\"\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &[], "a: [1, 2]\n", "x: [1, 2]\n\n"),
    (".y = ({\"x\": (.a | map(.))} | to_yaml)", &[], "a: [1, 2]\n", "a: [1, 2]\ny: |\n  x: [1, 2]\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"x: !!seq [1, 2]\\n\"\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: !foo {x: 1}\n", "\"x: !!seq [1]\\n\"\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: !!seq\n  - 1\n", "\"x: !!seq\\n  - 1\\n\"\n"),
    (".y = ({\"x\": (.a | map(select(. > 5)))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: !!seq\n  - 1\n", "\"x: !!seq []\\n\"\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml(4)) | .y", &["-o=json", "-I=0"], "a: !!seq\n  - 1\n", "\"x: !!seq\\n    - 1\\n\"\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: ['foo', 'bar']\n", "\"x: ['foo', 'bar']\\n\"\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: [[1, 2]]\n", "\"x: [[1, 2]]\\n\"\n"),
    (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["-o=json", "-I=0"], "a:\n  - 1\n", "\"x:\\n  - 1\\n\"\n"), (".y = ({\"x\": .a, \"z\": (.b | map(.))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: !foo [1, 2]\nb: !bar [3, 4]\n", "\"x: !foo [1, 2]\\nz: !!seq [3, 4]\\n\"\n"), (".y = ((.a | map(.)) | to_yaml) | .y", &["-o=json", "-I=0"], "a: !foo []\n", "\"!foo []\\n\"\n"), (".y = ((.a | map(.)) | @yaml) | .y", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [1, 2]\\n\"\n"),
    (".y = ((.a | map(.)) | tostring) | .y", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [1, 2]\"\n"), (".y = \"\\(.a | map(.))\" | .y", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [1, 2]\"\n"), (".y = ((.a | map(.[])) | to_yaml) | .y", &["-o=json", "-I=0"], "a: [['foo', 'bar']]\n", "\"['foo', 'bar']\\n\"\n"), (".y = ((.a | map(. + 1, . + 2)) | to_yaml) | .y", &["-o=json", "-I=0"], "a: [1]\n", "\"[2, 3]\\n\"\n"),
    (".y = (.a as $m | $m | map(. == 1) | to_yaml) | .y", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"!!seq [true, false]\\n\"\n"), (".y = ((.b | map(.)) | to_yaml) | .y", &["-o=json", "-I=0"], "a: &x !!seq [1, 2]\nb: *x\n", "\"- 1\\n- 2\\n\"\n"), (".y = ((.b | map(.)) | to_yaml) | .y", &["-o=json", "-I=0"], "a: &x !foo []\nb: *x\n", "\"*x\\n\"\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["-P"], "a: !!seq [1, 2]\n", "x: !!seq [1, 2]\n\n"),
    (".a |= (map(.) | to_yaml)", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "{\"a\":\"!!seq [1, 2]\\n\"}\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["ea", "-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"x: !!seq [1, 2]\\n\"\n"), (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["ea"], "a: [1, 2]\n---\na: !!seq [3, 4]\n", "x: !!seq [3, 4]\n\n---\nx: !!seq [3, 4]\n\n"), ("(.a | map(. + 1, . + 2)) | to_yaml", &["-o=json", "-I=0"], "a: !foo []\n", "\"!foo []\\n\"\n"),
    // Multi-doc `ea` update with `map` (#4380 + #7018)
    (".a |= map(. + 1)", &["ea"], "a: [1, 2]\nb: [9]\n---\na: {x: 3}\nb: [8]\n", "a: [2, 3]\nb: [9]\n---\na: [4]\nb: [8]\n"),
];

#[test]
fn map_to_yaml_and_ea_final_7018() -> Result<()> {
    for &(f, a, d, e) in ROWS {
        let (o, err, c) = run_yq_stdin_with_stderr(f, d, a)?;
        assert_eq!((o.as_str(), err.as_str(), c), (e, "", 0), "{f} {a:?}");
    }
    let (mut f1, mut f2) = (
        tempfile::NamedTempFile::new()?,
        tempfile::NamedTempFile::new()?,
    );
    f1.write_all(b"a: !!seq [1, 2]\n")?;
    f2.write_all(b"a: [3, 4]\n")?;
    let (o, err, c) = run_yq_files(
        "(.a | map(.)) | to_yaml",
        &[f1.path(), f2.path()],
        &["ea", "-i", "-o=json", "-I=0"],
    )?;
    assert_eq!((o.as_str(), err.as_str(), c), ("", "", 0));
    assert_eq!(
        std::fs::read_to_string(f1.path())?,
        "\"!!seq [1, 2]\\n\"\n\"[3, 4]\\n\"\n"
    );
    Ok(())
}
