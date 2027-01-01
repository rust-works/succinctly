//! #10132: a text that is decoded, edited and encoded again ends without a line break if it had none.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = r#"y: "a: 1\nb: 2"
n: "a: 1\nb: 2\n"
j: '{"a": 1}'
x: <a>1</a>
l: "- 3\n- 1"
b: eTogMQ==
z: 5
"#;

fn answers(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout, code),
            (format!("{expected}\n"), 0),
            "{filter} on {input}"
        );
    }
    Ok(())
}

const CODECS: &[(&str, &str)] = &[
    (".y | from_yaml | .a = 2 | to_yaml", r#""a: 2\nb: 2""#),
    (".n | from_yaml | .a = 2 | to_yaml", r#""a: 2\nb: 2\n""#),
    (".y | from_yaml | to_yaml", r#""a: 1\nb: 2""#),
    (".y | from_yaml | @yaml", r#""a: 1\nb: 2""#),
    (".y | (from_yaml) | (to_yaml)", r#""a: 1\nb: 2""#),
    (".y | from_yaml | to_yaml(4)", r#""a: 1\nb: 2""#),
    (
        ".y | from_yaml | to_json",
        r#""{\n  \"a\": 1,\n  \"b\": 2\n}""#,
    ),
    (
        ".y | from_yaml | tojson(1)",
        r#""{\n \"a\": 1,\n \"b\": 2\n}""#,
    ),
    (".y | from_yaml | @props", r#""a = 1\nb = 2""#),
    (".y | from_yaml | to_xml", r#""<a>1</a>\n<b>2</b>""#),
    (".j | from_json | .a = 2 | to_json", r#""{\n  \"a\": 2\n}""#),
    (".j | fromjson | .a = 2 | tojson", r#""{\n  \"a\": 2\n}""#),
    (".x | from_xml | .a = 2 | to_xml", r#""<a>2</a>""#),
    (".x | @xmld | @xml", r#""<a>1</a>""#),
    (".y | from_props | to_props", r#""a = 1\nb = 2""#),
    (".b | @base64d | to_json", r#""\"y: 1\"""#),
    (
        ".b | @base64d | from_yaml | .y = 2 | to_yaml | @base64",
        r#""eTogMg==""#,
    ),
    (".z | from_yaml | to_yaml", r#""5""#),
    (r#".y | from_yaml | to_yaml | . + "x""#, r#""a: 1\nb: 2x""#),
    (
        "(.y, .n) | from_yaml | to_yaml",
        "\"a: 1\\nb: 2\"\n\"a: 1\\nb: 2\\n\"",
    ),
    (".y | from_yaml | to_yaml | to_json", r#""\"a: 1\\nb: 2\"""#),
];

/// Each only changes the decoded node, or computes on it.
const EDITS: &[(&str, &str)] = &[
    (".y | from_yaml | .a |= . + 1 | to_yaml", r#""a: 2\nb: 2""#),
    (".y | from_yaml | .a += 1 | to_yaml", r#""a: 2\nb: 2""#),
    (
        r#".y | from_yaml | . *= {"c": 3} | to_yaml"#,
        r#""a: 1\nb: 2\nc: 3""#,
    ),
    (
        r#".y | from_yaml | . * {"c": 3} | to_yaml"#,
        r#""a: 1\nb: 2\nc: 3""#,
    ),
    (
        r#".y | from_yaml | . + {"c": 3} | to_yaml"#,
        r#""a: 1\nb: 2\nc: 3""#,
    ),
    (
        ".y | from_yaml | (.a = 3 | .b = 4) | to_yaml",
        r#""a: 3\nb: 4""#,
    ),
    (
        ".y | from_yaml | (.a, .b) |= 7 | to_yaml",
        r#""a: 7\nb: 7""#,
    ),
    (
        ".y | from_yaml | with(.a; . = 3) | to_yaml",
        r#""a: 3\nb: 2""#,
    ),
    (".y | from_yaml | del(.a) | to_yaml", r#""b: 2""#),
    (
        ".y | from_yaml | sort_keys(..) | to_yaml",
        r#""a: 1\nb: 2""#,
    ),
    (
        ".y | from_yaml | select(.a == 1) | to_yaml",
        r#""a: 1\nb: 2""#,
    ),
    (r#".y | from_yaml | pick(["a"]) | to_yaml"#, r#""a: 1""#),
    (r#".y | from_yaml | omit(["a"]) | to_yaml"#, r#""b: 2""#),
    (
        ".y | from_yaml | map_values(. + 1) | to_yaml",
        r#""a: 2\nb: 3""#,
    ),
    (
        ".y | from_yaml | to_entries | to_yaml",
        r#""- key: a\n  value: 1\n- key: b\n  value: 2""#,
    ),
    (".y | from_yaml | length | to_yaml", r#""2""#),
    (".y | from_yaml | explode(.) | to_yaml", r#""a: 1\nb: 2""#),
    (
        r#".y | from_yaml | ... comments="" | to_yaml"#,
        r#""a: 1\nb: 2""#,
    ),
    (
        ".y | from_yaml | .c = (.a | to_yaml) | to_yaml",
        r#""a: 1\nb: 2\nc: |\n  1""#,
    ),
    (r#".y | from_yaml | . = "" | to_yaml"#, r#""\"\"""#),
    (r#".y | from_yaml | . = "x\n" | to_yaml"#, r#""|\n  x""#),
    (".l | from_yaml | sort | to_json", r#""[\n  1,\n  3\n]""#),
    (".l | from_yaml | reverse | to_json", r#""[\n  1,\n  3\n]""#),
    (".l | from_yaml | unique | to_json", r#""[\n  3,\n  1\n]""#),
    (".l | from_yaml | flatten | to_json", r#""[\n  3,\n  1\n]""#),
    (
        ".l | from_yaml | . + [5] | to_json",
        r#""[\n  3,\n  1,\n  5\n]""#,
    ),
    (r#".y | from_yaml | . = "" | @props"#, r#""\n""#),
    (
        r#".y | from_yaml | .c = "x\n\n" | to_yaml"#,
        r#""a: 1\nb: 2\nc: |+\n  x\n\n""#,
    ),
];

/// What is encoded is another node than the one that was decoded.
const ELSEWHERE: &[(&str, &str)] = &[
    (".y | from_yaml | .a | to_yaml", r#""1\n""#),
    (r#".y | from_yaml | {"q": .a} | to_yaml"#, r#""q: 1\n""#),
    (".y | from_yaml | keys | to_yaml", r#""- a\n- b\n""#),
    (
        r#".y | from_yaml * {"c": 3} | to_yaml"#,
        r#""a: 1\nb: 2\nc: 3\n""#,
    ),
    (".y | from_yaml as $v | $v | to_yaml", r#""a: 1\nb: 2\n""#),
    ("(.y | from_yaml) | to_yaml", r#""a: 1\nb: 2\n""#),
    (".y |= from_yaml | .y | to_yaml", r#""a: 1\nb: 2\n""#),
    (
        ".y | from_yaml | with_entries(.) | to_yaml",
        r#""a: 1\nb: 2\n""#,
    ),
    (
        r#".y | from_yaml | {"c": 3} + . | to_yaml"#,
        r#""c: 3\na: 1\nb: 2\n""#,
    ),
    (".y | key | from_yaml | to_yaml", r#""y\n""#),
    (".y | to_yaml", r#""\"a: 1\\nb: 2\"\n""#),
    (".y | from_yaml | (.a, .b) | to_yaml", "\"1\\n\"\n\"2\\n\""),
    (".y | from_yaml | .a | parent | key | to_yaml", r#""y\n""#),
];

const WRITES: &[(&str, &str)] = &[
    (
        ".y |= (from_yaml | .a = 2 | to_yaml)",
        r#"{"y":"a: 2\nb: 2","n":"a: 1\nb: 2\n"}"#,
    ),
    (
        ".n |= (from_yaml | .a = 2 | to_yaml)",
        r#"{"y":"a: 1\nb: 2","n":"a: 2\nb: 2\n"}"#,
    ),
    (
        ".y = (.y | from_yaml | .a = 2 | to_yaml)",
        r#"{"y":"a: 2\nb: 2","n":"a: 1\nb: 2\n"}"#,
    ),
    (
        ".[] |= (from_yaml | .a = 2 | to_yaml)",
        r#"{"y":"a: 2\nb: 2","n":"a: 2\nb: 2\n"}"#,
    ),
    (
        "with(.y; . |= (from_yaml | .a = 2 | to_yaml))",
        r#"{"y":"a: 2\nb: 2","n":"a: 1\nb: 2\n"}"#,
    ),
    (
        "[.[] | from_yaml | to_yaml]",
        r#"["a: 1\nb: 2","a: 1\nb: 2\n"]"#,
    ),
    (
        r#"{"r": (.y | from_yaml | to_yaml)}"#,
        r#"{"r":"a: 1\nb: 2"}"#,
    ),
    (
        "map_values(from_yaml | to_yaml)",
        r#"{"y":"a: 1\nb: 2","n":"a: 1\nb: 2\n"}"#,
    ),
    (
        r#".n = "" | .y |= (from_yaml | to_yaml)"#,
        r#"{"y":"a: 1\nb: 2","n":""}"#,
    ),
];

#[test]
fn every_codec_pair_follows_the_source_text_10132() -> Result<()> {
    answers(DOC, CODECS)
}

#[test]
fn edits_keep_the_decoded_node_10132() -> Result<()> {
    answers(DOC, EDITS)
}

#[test]
fn another_node_keeps_its_line_break_10132() -> Result<()> {
    answers(DOC, ELSEWHERE)
}

#[test]
fn writes_follow_each_source_text_10132() -> Result<()> {
    answers(r#"{"y":"a: 1\nb: 2","n":"a: 1\nb: 2\n"}"#, WRITES)
}

/// yq forgets what the first stage of the program decoded.
#[test]
fn the_first_stage_of_the_program_10132() -> Result<()> {
    answers(
        "'a: 1'\n",
        &[
            ("from_yaml | to_yaml", r#""a: 1\n""#),
            ("(from_yaml | .a = 2) | to_yaml", r#""a: 2\n""#),
            (r#""z", (from_yaml | to_yaml)"#, "\"z\"\n\"a: 1\\n\""),
            (". | from_yaml | to_yaml", r#""a: 1""#),
            (". |= (from_yaml | to_yaml)", r#""a: 1""#),
            ("[from_yaml | to_yaml]", r#"["a: 1"]"#),
            (r#"(from_yaml | to_yaml) + "x""#, r#""a: 1x""#),
        ],
    )
}

#[test]
fn block_scalars_keep_their_header_and_comment_10132() -> Result<()> {
    let doc = "# top\ny: |- # note\n  a: 1\n  b: 2\nn: |\n  a: 1\n";
    for (filter, expected) in [
        (
            ".y |= (from_yaml | .a = 2 | to_yaml)",
            "# top\ny: |- # note\n  a: 2\n  b: 2\nn: |\n  a: 1\n",
        ),
        (
            ".n |= (from_yaml | .a = 2 | to_yaml)",
            "# top\ny: |- # note\n  a: 1\n  b: 2\nn: |\n  a: 2\n",
        ),
        (".y | from_yaml | to_yaml", "a: 1\nb: 2\n"),
        (".n | from_yaml | to_yaml", "a: 1\n\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
