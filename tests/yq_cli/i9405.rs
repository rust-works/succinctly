//! #9405: yq's XML decoder gives a comment before the root element to the document's first key, where
//! a comment above a YAML document belongs to the document. `-o=props` and `-o=kyaml` print the two
//! in different places (`props` prints none above a key whose value is a mapping), and so do
//! `head_comment`, `to_entries` and a filter that moves the document.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const A: &str = "<!-- h --><a><b>2</b></a>";
const B: &str = "<!-- h -->\n<a>1</a>\n";
const C: &str = "<?xml version=\"1.0\"?>\n<!-- h -->\n<a><b>2</b><c>3</c></a>\n<!-- f -->\n";
const D: &str = "<!-- h1 -->\n<!-- h2 -->\n<a x=\"1\"><b>2</b></a>\n";

/// `(document, flags, filter, what yq prints)`.
#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    (A, &[], ".", "# h\na:\n  b: \"2\"\n"),
    (A, &["-o=props"], ".", "a.b = 2\n"),
    (A, &["-o=kyaml"], ".", "{\n  # h\n  a: {\n    b: \"2\",\n  },\n}\n"),
    (A, &["-o=xml"], ".", "<!-- h -->\n<a>\n  <b>2</b>\n</a>\n"),
    (B, &[], ".", "# h\na: \"1\"\n"),
    (B, &["-o=props"], ".", "# h\na = 1\n"),
    (B, &["-o=kyaml"], ".", "{\n  # h\n  a: \"1\",\n}\n"),
    (B, &["-o=xml"], ".", "<!-- h -->\n<a>1</a>\n"),
    (C, &[], ".", "# h\n+p_xml: version=\"1.0\"\na:\n  b: \"2\"\n  c: \"3\"\n# f\n"),
    (C, &["-o=props"], ".", "# h\n+p_xml = version=\"1.0\"\na.b = 2\na.c = 3\n"),
    (C, &["-o=kyaml"], ".", "{\n  # h\n  \"+p_xml\": \"version=\\\"1.0\\\"\",\n  a: {\n    b: \"2\",\n    c: \"3\",\n  },\n  # f\n}\n"),
    (C, &["-o=xml"], ".", "<?xml version=\"1.0\"?>\n<!-- h -->\n<a>\n  <b>2</b>\n  <c>3</c>\n</a><!-- f -->\n"),
    (D, &[], ".", "# h1   h2\na:\n  +@x: \"1\"\n  b: \"2\"\n"),
    (D, &["-o=props"], ".", "a.+@x = 1\na.b = 2\n"),
    (D, &["-o=kyaml"], ".", "{\n  # h1   h2\n  a: {\n    \"+@x\": \"1\",\n    b: \"2\",\n  },\n}\n"),
    (D, &["-o=xml"], ".", "<!-- h1   h2 -->\n<a x=\"1\">\n  <b>2</b>\n</a>\n"),
    (A, &[], ". | headComment", "\n"),
    (A, &[], ".a | key | headComment", "h\n"),
    (A, &[], "[.]", "- # h\n  a:\n    b: \"2\"\n"),
    (A, &[], "{\"r\": .}", "r:\n  # h\n  a:\n    b: \"2\"\n"),
    (A, &[], "to_entries", "- key: a\n  # h\n  value:\n    b: \"2\"\n"),
    (A, &[], "del(.a)", "{}\n"),
    (A, &[], ". headComment=\"n\"", "# n\n# h\na:\n  b: \"2\"\n"),
    (A, &[], "(.a | key) headComment=\"n\"", "# n\na:\n  b: \"2\"\n"),
    (A, &[], ".z = 1", "# h\na:\n  b: \"2\"\nz: 1\n"),
    (A, &[], "@props", "a.b = 2\n\n"),
    (A, &["-o=props"], ".z = 1", "a.b = 2\nz = 1\n"),
    (A, &["-o=kyaml"], "{\"r\": .}", "{\n  r: {\n    # h\n    a: {\n      b: \"2\",\n    },\n  },\n}\n"),
    (C, &["-o=kyaml"], "sort_keys(.)", "{\n  # h\n  \"+p_xml\": \"version=\\\"1.0\\\"\",\n  a: {\n    b: \"2\",\n    c: \"3\",\n  },\n  # f\n}\n"),
    (A, &["ea", "-o=props"], ".", "a.b = 2\n"),
    (A, &["ea", "-o=kyaml"], ".", "{\n  # h\n  a: {\n    b: \"2\",\n  },\n}\n"),
];

#[test]
fn a_comment_before_the_xml_root_is_the_first_keys_9405() -> Result<()> {
    let mut wrong = Vec::new();
    for (document, flags, filter, expected) in ROWS {
        let mut args = flags.to_vec();
        args.push("-p=xml");
        let (stdout, code) = run_yq_stdin(filter, document, &args)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter} over {document:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code})"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// `-o=props` prints a first key's head comment that `to_entries` moved to the entry's `value` key
/// above `0.value`, or not at all under a mapping, where yq prints it first (#9489). yq v4.53.3 prints
/// `# h\n0.key = a\n0.value = 1\n` and `# h\n0.key = a\n0.value.b = 2\n`.
#[test]
fn props_prints_the_moved_comment_above_the_value_until_9489() -> Result<()> {
    for (document, expected) in [
        (B, "0.key = a\n\n# h\n0.value = 1\n"),
        (A, "0.key = a\n0.value.b = 2\n"),
    ] {
        let (stdout, code) = run_yq_stdin("to_entries", document, &["-p=xml", "-o=props"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{document:?}");
    }
    Ok(())
}
