//! #9176: a traversal that starts with a `.`, straight after a zero-argument operator written with
//! empty parentheses (`from_entries().b`), traverses the operator's answer. succinctly refused it.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = r#"e: [{key: b, value: 7}, {key: k, value: [8, 9]}]
j: '{"b": 1, "k": [2, 3]}'
y: "b: 1\nk: [2, 3]"
l: [x, z]
p: "b = 4"
t: {b: 5}
"#;

fn answers(filter: &str, expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    Ok(())
}

#[test]
fn a_dot_after_empty_parentheses_traverses_the_answer_9176() -> Result<()> {
    answers(".e | from_entries().b", "7\n")?;
    answers(".e | from_entries() .b", "7\n")?;
    answers(".e | from_entries()()  .b", "7\n")?;
    answers(".e | from_entries (  # c\n) .b", "7\n")?;
    answers(".e | from_entries().\"b\"", "7\n")?;
    answers(".e | from_entries().[\"b\"]", "7\n")?;
    answers(".e | from_entries().k[1]", "9\n")?;
    answers(".e | from_entries().k[]", "8\n9\n")?;
    answers(".e | from_entries().zz", "null\n")?;
    answers(".y | from_yaml().k[0]", "2\n")?;
    answers(".j | from_json().k.[1]", "3\n")?;
    answers(".p | from_props().b", "\"4\"\n")?;
    answers(".l | array_to_map().[1]", "\"z\"\n")
}

/// The traversal binds to the operator, tighter than any binary operator after or before it.
#[test]
fn the_traversal_binds_to_the_operator_9176() -> Result<()> {
    answers(".e | from_entries().b + 1", "8\n")?;
    answers(".e | 1 + from_entries().b", "8\n")?;
    answers(".e | from_entries().k | length", "2\n")?;
    answers(".e | from_entries().b, 3", "7\n3\n")?;
    answers(".e | from_entries().b as $x | $x + 1", "8\n")?;
    answers("{\"a\": (.e | from_entries().b)}", "{\"a\":7}\n")?;
    answers("[.t | length().b]", "[]\n")
}

/// A key of a scalar is nothing.
#[test]
fn a_key_of_a_scalar_answer_is_nothing_9176() -> Result<()> {
    for op in [
        "length",
        "tag",
        "kind",
        "key",
        "style",
        "line",
        "not",
        "now",
        "is_key",
        "to_string",
        "file_index",
        "document_index",
        "to_props",
        "to_json",
        "tojson",
        "to_yaml",
        "toyaml",
        "to_xml",
        "toxml",
        "@json",
        "@yaml",
    ] {
        answers(&format!(".t | {op}().b"), "")?;
    }
    answers(".l | any().b", "")?;
    answers(".t | @json().\"b\"", "")
}

/// Read-only `root().b` traverses the document root; writes through it stay refused.
#[test]
fn read_only_root_dot_traversal_9176() -> Result<()> {
    answers(".t | root().t.b", "5\n")?;
    answers(".t | root().b", "null\n")?;
    answers(".t | root().l[1]", "\"z\"\n")?;
    answers("root().t.b", "5\n")?;
    answers(".z = (.t | root().t.b) | .z", "5\n")?;
    answers(".t | root().t.b + 1", "6\n")
}

/// The operator still runs, so its own refusal of the input is raised.
#[test]
fn the_operator_still_refuses_its_input_9176() -> Result<()> {
    for (filter, message) in [
        (".t | any().b", "any only supports arrays, was !!map"),
        (".t | trim().b", "cannot trim !!map"),
        (
            ".t | from_entries().b",
            "from entries only runs against arrays",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains(message), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn an_update_through_the_traversal_9176() -> Result<()> {
    let filter = ".e |= from_entries().k | .e";
    answers(filter, "[8,9]\n")?;
    let (stdout, code) = run_yq_stdin("del(.t | length().b) | .t", DOC, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), ("{\"b\":5}\n", 0));
    Ok(())
}

/// Shapes yq reads another way, or refuses, stay refused.
#[test]
fn what_is_not_modelled_stays_refused_9176() -> Result<()> {
    for filter in [
        // Writes through `root().b` would be dropped here where yq makes them.
        "del(.t | root().b)",
        "(.t | root().t.b) = 9",
        "(.t | root().t.b) |= . + 1",
        "root().t.b = 9",
        "eval(\".t | root().b\")",
        // Refused by yq too.
        ".t | root.b",
        ".t | to_json(0).b",
        ".t | to_yaml(2).b",
        ".t | to_xml(2).b",
        ".t | length.b",
        ".t | @json.b",
        ".t | length().",
        ".t | length()..",
        ".t | length(). b",
        ".t | env().b",
        ".t | add().b",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}
