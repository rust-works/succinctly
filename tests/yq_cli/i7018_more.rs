//! #7018 remainder: `map` flow style and `!!seq` across tags, `ea`, bindings, `+`, `group_by`, and writes.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    ("[.a | map(.)]", &[], "a: !!seq\n  - 1\n  - 2\n", "- !!seq\n  - 1\n  - 2\n"),
    (".a | map(map(. == 1))", &[], "a:\n  - !!seq [1, 2]\n  - !foo {x: 1}\n", "- !!seq [true, false]\n- !!seq [true]\n"),
    (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: !!seq [1, 2]\n", "\"x: !!seq [1, 2]\\n\"\n"),
    (".y = ({\"x\": (.a | map(.))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: !!seq\n  - 1\n", "\"x: !!seq\\n  - 1\\n\"\n"),
    (".y = ({\"x\": (.a | map(select(. > 5)))} | to_yaml) | .y", &["-o=json", "-I=0"], "a: !!seq\n  - 1\n", "\"x: !!seq []\\n\"\n"),
    (".a | map(.)", &["ea"], "a: !foo {x: 1}\n", "!!seq [1]\n"),
    (".a | map(.)", &["ea"], "a: [1, 2]\n---\na: [3, 4]\n", "[1, 2]\n[3, 4]\n"),
    ("[.a | map(.)]", &["ea"], "a: !!seq [1, 2]\n", "- !!seq [1, 2]\n"),
    (".b | map(.)", &["ea"], "a: &x [1, 2]\nb: *x\n", "- 1\n- 2\n"),
    (".c = (.a | map(.))", &["ea"], "a: [1, 2]\n", "a: [1, 2]\nc: [1, 2]\n"),
    (".a |= map(. + 1)", &["ea"], "a: {x: 1, y: 2}\n", "a: [2, 3]\n"),
    (".a | map(.)", &["ea", "-P"], "a: !!seq [1, 2]\n", "- 1\n- 2\n"),
    ("map(. + [3])", &["ea"], "- [1, 2]\n", "- [1, 2, 3]\n"),
    ("group_by(.)", &[], "- [b, a]\n- 1\n", "- - [b, a]\n- - 1\n"),
    ("map(. + \"s\")", &[], "- [1, 2]\n", "- [1, 2, s]\n"),
    ("[.a | map(. + [3])]", &[], "a:\n  - [1, 2]\n", "- - [1, 2, 3]\n"),
    ("[.a | map(. + \"s\")]", &[], "a:\n  - [1, 2]\n", "- - [1, 2, s]\n"),
    ("(.a | map(.)) + [3]", &[], "a: !foo [1, 2]\n", "!!seq [1, 2, 3]\n"),
    ("(.a | map(select(. > 5))) + \"s\"", &[], "a: [1, 2]\n", "- s\n"),
    (".a | map(.)", &[], "a: {x: # c\n 1, y: 2}\n", "[1, # c\n  2]\n"),
    (".a | map(.) | map(.)", &[], "a: [1, # c\n  2]\n", "[1, # c\n  2]\n"),
    ("(.a | map(.)) as $m | $m | map(. == 1)", &[], "a: !!seq [1, 2]\n", "!!seq [true, false]\n"),
    ("(.a | map(.)) as $m | $m | map(. == 1)", &["ea"], "a: !!seq [1, 2]\n", "!!seq [true, false]\n"),
    (".a as $m | $m | map(. == 1)", &[], "a: !foo {x: 1}\n", "!!seq [true]\n"),
    (".b as $m | $m | map(. == 1)", &[], "a: &x [1, 2]\nb: *x\n", "- true\n- false\n"),
    ("(.a | map(.)) | .[0:1]", &[], "a: !!seq [1, 2]\n", "- 1\n"),
    (".c = (.a | map(. == 1))", &[], "a: [1, 2]\n", "a: [1, 2]\nc: [true, false]\n"),
    (".c = (.a | map(. == 1))", &[], "a: !foo {x: 1}\n", "a: !foo {x: 1}\nc: !!seq [true]\n"),
    (".a |= map(. + 1)", &[], "a: !!map {x: 1, y: 2}\n", "a: !!seq [2, 3]\n"),
    (".a |= map(. + 1)", &[], "a: !!str []\n", "a: !!str []\n"),
    (".a |= map(. + 1)", &[], "a: !!map []\n", "a: !!map []\n"),
    (".a |= map(. + 1)", &[], "a: !!map {}\n", "a: !!map {}\n"),
    (".a |= map(. + 1)", &[], "a: !!str \"hello\"\n", "a: !!str \"hello\"\n"),
    (".a |= map(. + 1)", &[], "a: !foo {x: 1, y: 2}\n", "a: !foo [2, 3]\n"),
    (".a |= map(select(. > 5))", &[], "a: !!map {x: 1}\n", "a: !!seq []\n"),
    (".b |= map(. + 1)", &[], "a: &x [1, 2]\nb: *x\n", "a: &x [1, 2]\nb:\n  - 2\n  - 3\n"),
    (".a |= map(. + 1) | .b |= map(. + 1)", &[], "a: [1, 2]\nx: &x [3, 4]\nb: *x\n", "a: [2, 3]\nx: &x [3, 4]\nb:\n  - 4\n  - 5\n"),
    (". |= map(. + 1)", &[], "!foo {x: 1, y: 2}\n", "!foo [2, 3]\n"),
    ("(.a | map(select(. > 5))) as $m | $m | map(. == 1)", &[], "a: !!seq [1, 2]\n", "!!seq []\n"),
    ("(.a | map(select(. > 5))) as $m | $m | map(. == 1)", &["ea"], "a: !!seq [1, 2]\n", "!!seq []\n"),
    (".a as $m | $m | map(. == 1)", &[], "a: !foo []\n", "!foo []\n"),
    (".a as $m | $m | map(. == 1)", &[], "a: !!seq []\n", "!!seq []\n"),
    ("(.a + [3]) | map(.)", &[], "a: !foo [1, 2]\n", "!!seq [1, 2, 3]\n"),
    ("(.a + [3]) | map(.)", &["ea"], "a: !foo [1, 2]\n", "!!seq [1, 2, 3]\n"),
    (".c = (.a | map(. + \"s\"))", &[], "a: [1, 2]\n", "a: [1, 2]\nc: [1s, 2s]\n"),
    ("{\"x\": (.a | map(. == 1))}", &["-P"], "a: !!seq [1, 2]\n", "x:\n  - true\n  - false\n"),
    ("[.a | map(.)]", &["ea", "-P"], "a: !!seq [1, 2]\n", "- - 1\n  - 2\n"),
];

#[test]
fn map_flow_style_and_seq_tag_more_7018() -> Result<()> {
    for &(filter, args, doc, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} {args:?}"
        );
    }
    Ok(())
}
