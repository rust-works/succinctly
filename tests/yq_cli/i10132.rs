//! #10132: a text that is decoded, edited and encoded again ends without a line break if it had none.
//! Every expected output was captured from yq v4.53.3, but for the ones marked as a difference.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

const DOC: &str = r#"y: "a: 1\nb: 2"
n: "a: 1\nb: 2\n"
j: '{"a": 1}'
x: <a>1</a>
l: "- 3\n- 1"
b: eTogMQ==
z: 5
"#;

const PAIR: &str = r#"{"y":"a: 1\nb: 2","n":"a: 1\nb: 2\n"}"#;

fn answers(input: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (stdout, code),
            (format!("{expected}\n"), 0),
            "{args:?} {filter} on {input}"
        );
    }
    Ok(())
}

const CODECS: &[(&str, &str)] = &[
    ("[.y | from_yaml | to_yaml]", r#"["a: 1\nb: 2"]"#),
    ("[.n | from_yaml | to_yaml]", r#"["a: 1\nb: 2\n"]"#),
    ("[.y | from_yaml | @yaml]", r#"["a: 1\nb: 2"]"#),
    ("[.y | (from_yaml) | (to_yaml)]", r#"["a: 1\nb: 2"]"#),
    ("[.y | from_yaml | to_yaml(4)]", r#"["a: 1\nb: 2"]"#),
    (
        "[.y | from_yaml | to_json]",
        r#"["{\n  \"a\": 1,\n  \"b\": 2\n}"]"#,
    ),
    ("[.y | from_yaml | to_json(0)]", r#"["{\"a\":1,\"b\":2}"]"#),
    ("[.y | from_yaml | @props]", r#"["a = 1\nb = 2"]"#),
    ("[.y | from_yaml | to_xml]", r#"["<a>1</a>\n<b>2</b>"]"#),
    (
        "[.j | from_json | .a = 2 | to_json]",
        r#"["{\n  \"a\": 2\n}"]"#,
    ),
    (
        "[.j | fromjson | .a = 2 | tojson]",
        r#"["{\n  \"a\": 2\n}"]"#,
    ),
    ("[.x | from_xml | .a = 2 | to_xml]", r#"["<a>2</a>"]"#),
    ("[.x | @xmld | @xml]", r#"["<a>1</a>"]"#),
    ("[.y | from_props | to_props]", r#"["a = 1\nb = 2"]"#),
    ("[.b | @base64d | to_json]", r#"["\"y: 1\""]"#),
    (
        "[.b | @base64d | from_yaml | .y = 2 | to_yaml]",
        r#"["y: 2"]"#,
    ),
    ("[.z | from_yaml | to_yaml]", r#"["5"]"#),
    (r#"[.y | from_yaml | . = "" | @props]"#, r#"["\n"]"#),
    (
        r#"[.y | from_yaml | .c = "x\n\n" | to_yaml]"#,
        r#"["a: 1\nb: 2\nc: |+\n  x\n\n"]"#,
    ),
    ("[.l | from_yaml | sort | to_yaml]", r#"["- 1\n- 3"]"#),
    ("[.l | from_yaml | reverse | to_yaml]", r#"["- 1\n- 3"]"#),
    ("[.l | from_yaml | unique | to_yaml]", r#"["- 3\n- 1"]"#),
    ("[.l | from_yaml | flatten | to_yaml]", r#"["- 3\n- 1"]"#),
    (
        "[.y | from_yaml | to_yaml | to_json]",
        r#"["\"a: 1\\nb: 2\""]"#,
    ),
];

/// Each only changes the decoded node, or computes on it. The expected text is JSON-escaped.
const EDITS: &[(&str, &str)] = &[
    (".a |= . + 1", r"a: 2\nb: 2"),
    (r#". *= {"c": 3}"#, r"a: 1\nb: 2\nc: 3"),
    (r#". + {"c": 3}"#, r"a: 1\nb: 2\nc: 3"),
    ("(.a = 3 | .b = 4)", r"a: 3\nb: 4"),
    ("with(.a; . = 3)", r"a: 3\nb: 2"),
    ("del(.a)", "b: 2"),
    ("sort_keys(..)", r"a: 1\nb: 2"),
    ("select(.a == 1)", r"a: 1\nb: 2"),
    (r#"pick(["a"])"#, "a: 1"),
    (r#"omit(["a"])"#, "b: 2"),
    ("map_values(. + 1)", r"a: 2\nb: 3"),
    ("to_entries", r"- key: a\n  value: 1\n- key: b\n  value: 2"),
    ("length", "2"),
    ("explode(.)", r"a: 1\nb: 2"),
    (".c = (.a | to_yaml)", r"a: 1\nb: 2\nc: |\n  1"),
];

/// What is encoded is another node than the one that was decoded.
const ELSEWHERE: &[(&str, &str)] = &[
    ("[.y | from_yaml | .a | to_yaml]", r#"["1\n"]"#),
    (r#"[.y | from_yaml | {"q": .a} | to_yaml]"#, r#"["q: 1\n"]"#),
    ("[.y | from_yaml | keys | to_yaml]", r#"["- a\n- b\n"]"#),
    (
        r#"[.y | from_yaml * {"c": 3} | to_yaml]"#,
        r#"["a: 1\nb: 2\nc: 3\n"]"#,
    ),
    (
        "[.y | from_yaml as $v | $v | to_yaml]",
        r#"["a: 1\nb: 2\n"]"#,
    ),
    (
        r#"[.y | from_yaml | {"c": 3} + . | to_yaml]"#,
        r#"["c: 3\na: 1\nb: 2\n"]"#,
    ),
    ("[.y | key | from_yaml | to_yaml]", r#"["y\n"]"#),
    ("[.y | to_yaml]", r#"["\"a: 1\\nb: 2\"\n"]"#),
    ("[(.y | from_yaml) | to_yaml]", r#"["a: 1\nb: 2\n"]"#),
    (".y |= from_yaml | [.y | to_yaml]", r#"["a: 1\nb: 2\n"]"#),
];

const PLACES: &[(&str, &str)] = &[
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
        r#"{"r": (.y | from_yaml | to_yaml)}"#,
        r#"{"r":"a: 1\nb: 2"}"#,
    ),
    (
        "map_values(from_yaml | to_yaml)",
        r#"{"y":"a: 1\nb: 2","n":"a: 1\nb: 2\n"}"#,
    ),
    (
        ".y | from_yaml | to_json",
        r#""{\n  \"a\": 1,\n  \"b\": 2\n}""#,
    ),
    (r#".y | from_yaml | to_yaml | . + "x""#, r#""a: 1\nb: 2x""#),
];

/// yq forgets what the first stage of the program decoded.
const FIRST_STAGE: &[(&str, &str)] = &[
    ("from_yaml | to_yaml", r#""a: 1\n""#),
    ("from_yaml | to_json", r#""{\n  \"a\": 1\n}\n""#),
    ("(from_yaml | .a = 2) | to_json", r#""{\n  \"a\": 2\n}\n""#),
    (
        r#""z", (from_yaml | to_json)"#,
        "\"z\"\n\"{\\n  \\\"a\\\": 1\\n}\\n\"",
    ),
];

/// A difference: yq writes no line break at the end of these, but this reads no text at the root.
const DOCUMENT: &[(&str, &str)] = &[
    (". | from_yaml | to_json", r#""{\n  \"a\": 1\n}\n""#),
    ("[from_yaml | to_json]", r#"["{\n  \"a\": 1\n}\n"]"#),
    ("(from_yaml | to_json) // 1", r#""{\n  \"a\": 1\n}\n""#),
    (". |= (from_yaml | to_yaml)", r#""a: 1\n""#),
];

/// A difference: yq writes no line break at the end of these. The style, tags and integer keys stay.
const LAST_STAGE: &[(&str, &str)] = &[
    (".y | from_yaml | to_yaml", "{1: [2, '3'], k: !!str 4}\n"),
    (".y | from_yaml | .k = 5 | @yaml", "{1: [2, '3'], k: 5}\n"),
];

/// A path to delete stays one, whatever it decodes.
const DELETED: &[(&str, &str)] = &[
    ("del(.y | from_yaml | to_yaml) | .z", "5"),
    ("del(.y, (.n | from_yaml | to_json)) | .z", "5"),
];

#[test]
fn a_text_follows_the_one_it_was_decoded_from_10132() -> Result<()> {
    for rows in [CODECS, ELSEWHERE, DELETED] {
        answers(DOC, JSON, rows)?;
    }
    for (edit, expected) in EDITS {
        let filter = format!("[.y | from_yaml | {edit} | to_yaml]");
        let expected = format!("[\"{expected}\"]");
        answers(DOC, JSON, &[(filter.as_str(), expected.as_str())])?;
    }
    answers(PAIR, JSON, PLACES)
}

#[test]
fn the_document_itself_10132() -> Result<()> {
    answers("'a: 1'\n", JSON, FIRST_STAGE)?;
    answers("'a: 1'\n", JSON, DOCUMENT)
}

#[test]
fn a_program_that_ends_with_to_yaml_10132() -> Result<()> {
    let doc = "y: \"{1: [2, '3'], k: !!str 4}\"\n";
    answers(doc, &[], LAST_STAGE)
}

#[test]
fn every_document_of_an_eval_all_is_answered_once_10132() -> Result<()> {
    let ea = &["ea", "-o=json", "-I=0"];
    answers(
        "'a: 1'\n---\n'b: 1'\n",
        ea,
        &[(
            "from_yaml | to_json(1)",
            "\"{\\n \\\"a\\\": 1\\n}\\n\"\n\"{\\n \\\"b\\\": 1\\n}\\n\"",
        )],
    )?;
    answers(
        "y: 'a: 1'\n---\ny: 'b: 1'\n",
        ea,
        &[
            (
                ".y |= (from_yaml | to_yaml)",
                "{\"y\":\"a: 1\"}\n{\"y\":\"b: 1\"}",
            ),
            (
                ".y | from_yaml | to_json",
                "\"{\\n  \\\"a\\\": 1\\n}\"\n\"{\\n  \\\"b\\\": 1\\n}\"",
            ),
        ],
    )
}

/// A difference: yq decodes the alias's name there, so its `z` is `k`, and adds no line break to the
/// second. The edits run once for each node, and `document_index` is the last document's.
#[test]
fn an_edit_runs_once_and_reads_its_own_document_10132() -> Result<()> {
    let edit = ".[] |= (from_yaml | .a += 1 | to_yaml)";
    let aliased = "y: &k \"a: 1\"\nz: *k\n";
    answers(aliased, &[], &[(edit, "y: &k \"a: 2\"\nz: *k")])?;
    let index = ".y = (.y | from_yaml | .a = document_index | to_yaml)";
    let answer = "{\"y\":\"a: 1\\n\"}\n{\"y\":\"a: 1\\n\"}";
    let docs = "y: 'a: 1'\n---\ny: 'a: 2'\n";
    answers(docs, &["ea", "-o=json", "-I=0"], &[(index, answer)])
}

#[test]
fn block_scalars_keep_their_header_and_comment_10132() -> Result<()> {
    answers(
        "# top\ny: |- # note\n  a: 1\n  b: 2\nn: |\n  a: 1\n",
        &[],
        &[
            (
                ".y |= (from_yaml | .a = 2 | to_yaml)",
                "# top\ny: |- # note\n  a: 2\n  b: 2\nn: |\n  a: 1",
            ),
            (
                ".n |= (from_yaml | .a = 2 | to_yaml)",
                "# top\ny: |- # note\n  a: 1\n  b: 2\nn: |\n  a: 2",
            ),
        ],
    )
}
