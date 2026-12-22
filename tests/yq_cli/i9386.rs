//! #9386: reads after a parenthesised `as` binding that differed once PR #9383 (#9350) hoisted
//! later stages into the binding (`key | key`, `(.x | keys | .[]) | parent | key`, update-body
//! `line == 1`), and non-node-by-node stages (`[key]`, `"\(key)"`, `,`, `//`, `ireduce`) and
//! exact node getters (`tag`, `kind`) after a parenthesised `as` binding. Every expected output
//! was captured live from yq v4.53.3 (except the `--jq-extensions` `any`/`all` rows).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "x: {a: s, b: \"q\", c: 2020-01-01, d: !custom hi}\nm:\n  c:\n    a: 1\nl:\n  - 10\n  - 20\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    // Three regressions introduced by PR #9383 (#9350).
    ("((.x.a) as $k | .m.c.a | select(style == \"\")) | key | key", ""),
    ("((.x.a) as $k | .m.c.zz | select(style == \"\")) | key | key", ""),
    (".m.c.zz | select(style == \"\") | key | key", ""),
    (".m.c.zz | select(style == \"\") | key | is_key", "true\n"),
    ("((.x | keys | .[]) as $k | $k | select(anchor == \"\")) | parent | key", ""),
    ("(.x | keys | .[]) as $k | $k | select(anchor == \"\") | parent | key", ""),
    ("((.l | keys | .[]) as $k | $k | select(anchor == \"\")) | path", "[0]\n[1]\n"),
    (
        ". |= ([(line as $j | (.l | length) as $k | .l[] | select(tag != \"!!map\" and line < 9)) | select(line == 1) | select(path | length > 1) | path])",
        "[]\n",
    ),
    // Non-node-by-node stages after a parenthesised `as` binding: `[key]`, `"\(key)"`, `,`, `//`, `ireduce`.
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"double\")) | [key]", "[\"b\"]\n"),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"\")) | [key]", "[\"a\"]\n"),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"flow\")) | [key]", "[]\n"),
    ("(\"a\" as $k | .x.*) | select(line == 1) | [key]", "[\"a\"]\n[\"b\"]\n[\"c\"]\n[\"d\"]\n"),
    ("(\"a\" as $k | .x.*) | select(line == 99) | [key]", "[]\n"),
    ("(\"a\" as $k | .x.*) | select(style == \"\") | [key]", "[\"a\"]\n[\"c\"]\n"),
    ("(\"a\" as $k | .x) | .[\"a*\"] | key", "\"a\"\n"),
    ("(\"a\" as $k | .x) | [.*, key]", "[\"s\",\"q\",\"2020-01-01\",\"hi\",\"x\"]\n"),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"double\")) | \"\\(key)\"", "\"b\"\n"),
    ("(\"a\" as $k | .x.*) | select(line == 1) | \"\\(key)\"", "\"a\"\n\"b\"\n\"c\"\n\"d\"\n"),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"flow\")) | \"\\(key)\"", "\"\"\n"),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"double\")) | (key, .)", "\"b\"\n\"q\"\n"),
    ("((\"a\",\"c\") as $k | .x[$k] | select(style == \"\")) | (key, tag)", "\"a\"\n\"c\"\n\"!!str\"\n\"!!timestamp\"\n"),
    ("(\"a\" as $k | .x.*) | select(line == 1) | (key, style)", "\"a\"\n\"b\"\n\"c\"\n\"d\"\n\"\"\n\"double\"\n\"\"\n\"tagged\"\n"),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"double\")) | (key // \"none\")", "\"b\"\n"),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"flow\")) | (key // \"none\")", ""),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"double\")) | . as $v ireduce (\"\"; . + ($v | key))", "\"b\"\n"),
    ("((\"a\",\"b\") as $k | .x[$k] | select(style == \"double\")) | (. as $v ireduce (.; $v)) | key", "\"b\"\n"),
    ("((\"a\",\"c\") as $k | .x[$k] | select(style == \"\")) | (. as $v ireduce (.; $v)) | key", "\"c\"\n"),
    // Exact node getters (`tag`, `kind`) and nested/shadowed shapes on the owned-identity route.
    ("((\"a\",\"b\",\"c\",\"d\") as $k | .x[$k] | select(tag == \"!!timestamp\")) | [key]", "[\"c\"]\n"),
    ("((\"a\",\"b\",\"c\",\"d\") as $k | .x[$k] | select(tag == \"!custom\")) | [key, tag]", "[\"d\",\"!custom\"]\n"),
    ("(\"a\" as $k | .x.*) | select(tag == \"!!timestamp\") | key", "\"c\"\n"),
    ("((\"a\",\"b\",\"c\",\"d\") as $k | .x[$k] | select(style == \"\")) | tag | path", "[\"x\",\"a\"]\n[\"x\",\"c\"]\n"),
    ("((\"a\",\"b\",\"c\",\"d\") as $k | .x[$k] | select(style == \"\")) | select(key == \"c\") | tag", "\"!!timestamp\"\n"),
    ("((\"a\",\"b\",\"c\",\"d\") as $k | .x[$k] | select(style == \"\")) | select(key == \"c\") | [tag, kind]", "[\"!!timestamp\",\"scalar\"]\n"),
    ("(\"a\" as $k | .x) | map(tag) | path", "[]\n"),
    ("(\"a\" as $k | .x) | map(select(style == \"\") | key)", "[\"a\",\"c\"]\n"),
    ("[((\"a\",\"b\") as $k | .x[$k] | select(style == \"double\")) | [key]]", "[[\"b\"]]\n"),
    ("[((\"a\",\"b\") as $k | .x[$k] | select(style == \"flow\")) | [key]]", "[[]]\n"),
    ("\"z\" as $k | ((\"a\",\"b\") as $k | .x[$k] | select(style == \"double\")) | [key, $k]", "[\"b\",\"z\"]\n"),
    (".x | ((\"a\",\"b\") as $k | .[$k] | select(style == \"double\")) | [key]", "[\"b\"]\n"),
    (".x | ((.b | select(style == \"\")) | key)", ""),
    (".x | (.b | [style, key])", "[\"double\",\"b\"]\n"),
    // Computed `as` bindings followed by `select(...) | key` keep the computed value, not pre-computation cursor.
    ("(.m.c.a | . + 10) as $v | $v | select(. == 1) | key", ""),
    ("(.m.c.a | . + 10) as $v | $v | select(. == 11) | key", "\"a\"\n"),
    ("(.x.b | length) as $v | $v | select(style == \"double\") | key", ""),
    ("(.x.b | length) as $v | $v | select(. == 1) | key", "\"b\"\n"),
    ("(.x.b | [.]) as $v | $v | select(tag == \"!!str\") | key", ""),
    ("(.x.b | [.]) as $v | $v | select(tag == \"!!seq\") | key", "\"b\"\n"),
];

const ANCHORED_KEYS: &str = "x:\n  &ka \"a\": 1\n  b: 2\n";

#[rustfmt::skip]
const ANCHORED_KEY_ROWS: &[(&str, &str)] = &[
    ("((.x | keys | .[]) as $k | $k | select(anchor == \"\")) | parent | key", ""),
    ("((.x | keys | .[]) as $k | $k | select(anchor == \"\")) | path", "[1]\n"),
    ("((.x | keys | .[]) as $k | $k | select(anchor == \"ka\")) | path", "[0]\n"),
    ("((.x | keys | .[]) as $k | $k | select(style == \"double\")) | path", "[0]\n"),
    ("(.x | keys | .[]) as $k | $k | select(anchor == \"\") | parent | key", ""),
    ("(.x | keys | .[]) as $k | $k | select(anchor == \"\") | path", "[1]\n"),
    (".x | keys | .[] | key | line", "0\n0\n"),
];

const MERGE_KEYS: &str = "base: &b\n  &ka a: 1\nx:\n  &km <<: *b\n  b: 2\n";

#[rustfmt::skip]
const MERGE_KEY_ROWS: &[(&str, &str)] = &[
    ("((.x | keys | .[]) as $k | $k | select(anchor == \"ka\")) | path", ""),
    ("((.x | keys | .[]) as $k | $k | select(anchor == \"\")) | parent | key", ""),
];

const ALIAS_DOC: &str = "x: {a: s}\nbase: &b {a: 1}\nm:\n  c: *b\n";

#[rustfmt::skip]
const ALIAS_ROWS: &[(&str, &str)] = &[
    ("((.x.a) as $k | .m.c.a | select(style == \"\")) | key | key", ""),
    (".m.c.a | select(style == \"\") | key | key", ""),
    (".m.c.a | select(style == \"\") | key | path", "[\"base\",\"a\"]\n"),
];

const TAGGED_SEQ: &str = "l:\n  - a\n  - 2020-01-01\n  - !custom hi\n  - b\n";

#[rustfmt::skip]
const TAGGED_SEQ_ROWS: &[(&str, &str)] = &[
    ("(\"a\" as $k | .l) | select(key == \"l\") | any_c(tag == \"!custom\")", "true\n"),
    ("(\"a\" as $k | .l) | select(key == \"l\") | any_c(tag == \"!!int\")", "false\n"),
    ("(\"a\" as $k | .l) | any_c(tag == \"!custom\") | [., tag, line, key]", "[true,\"!!bool\",0,\"l\"]\n"),
    ("(\"a\" as $k | .l) | any_c(tag == \"!!int\") | [., tag, line, key]", "[false,\"!!bool\",0,\"l\"]\n"),
    ("(\"a\" as $k | .l) | any_c(tag == \"!custom\") | [., key]", "[true,\"l\"]\n"),
    ("(\"a\" as $k | .l) | all_c(tag == \"!!str\") | [., key]", "[false,\"l\"]\n"),
    ("(\"a\" as $k | .l) | unique_by(tag) | [., key]", "[[\"a\",\"2020-01-01\",\"hi\"],\"l\"]\n"),
    ("(\"a\" as $k | .l) | unique_by(tag) | path", "[\"l\"]\n"),
];

#[rustfmt::skip]
const TAGGED_SEQ_JQ_EXT_ROWS: &[(&str, &str)] = &[
    ("(\"a\" as $k | .l) | any(.[]; tag == \"!custom\") | [., key]", "[true,\"l\"]\n"),
    ("(\"a\" as $k | .l) | all(.[]; tag == \"!!str\") | [., key]", "[false,\"l\"]\n"),
    ("(\"a\" as $k | .l) | any(tag == \"!custom\") | [., key]", "[true,\"l\"]\n"),
    ("(\"a\" as $k | .l) | all(tag == \"!!str\") | [., key]", "[false,\"l\"]\n"),
];

#[test]
fn reads_after_parenthesised_as_binding_match_yq_9386() -> Result<()> {
    for (doc, rows) in [
        (DOC, ROWS),
        (ANCHORED_KEYS, ANCHORED_KEY_ROWS),
        (MERGE_KEYS, MERGE_KEY_ROWS),
        (ALIAS_DOC, ALIAS_ROWS),
        (TAGGED_SEQ, TAGGED_SEQ_ROWS),
    ] {
        for (filter, expected) in rows {
            let (stdout, stderr, code) =
                run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
            assert_eq!(
                (stdout.as_str(), code),
                (*expected, 0),
                "{filter}: {stderr}"
            );
        }
    }
    for (filter, expected) in TAGGED_SEQ_JQ_EXT_ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, TAGGED_SEQ, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(\"a\" as $k | .l[1]) | error(tag) | path",
        TAGGED_SEQ,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1), "error(tag): {stderr}");
    assert!(stderr.contains("!!timestamp"), "error(tag): {stderr}");
    Ok(())
}
