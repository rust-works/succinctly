//! #10106: a write that selects by node metadata goes to the key the document has. It was resolved to
//! a path, which names `0x1F` as `31`, and added that key. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

/// (input, filter, yq's output).
const WRITES: &[(&str, &str, &str)] = &[
    // The spellings of an integer key.
    (
        "0x1F: x\nb: 2020-01-01\n",
        "(.[] | select(tag == \"!!str\")) = \"z\"",
        "0x1F: z\nb: 2020-01-01\n",
    ),
    (
        "0o17: x\nb: 2020-01-01\n",
        "(.[] | select(tag == \"!!str\")) = \"z\"",
        "0o17: z\nb: 2020-01-01\n",
    ),
    (
        "+5: x\nb: 2020-01-01\n",
        "(.[] | select(tag == \"!!str\")) = \"z\"",
        "+5: z\nb: 2020-01-01\n",
    ),
    (
        "1_0: x\nb: 2020-01-01\n",
        "(.[] | select(tag == \"!!str\")) = \"z\"",
        "1_0: z\nb: 2020-01-01\n",
    ),
    (
        "01: x\nb: 2020-01-01\n",
        "(.[] | select(tag == \"!!str\")) = \"z\"",
        "01: z\nb: 2020-01-01\n",
    ),
    (
        "-0: x\nb: 2020-01-01\n",
        "(.[] | select(tag == \"!!str\")) = \"z\"",
        "-0: z\nb: 2020-01-01\n",
    ),
    (
        "0x1_F: x\nb: 2020-01-01\n",
        "(.[] | select(tag == \"!!str\")) = \"z\"",
        "0x1_F: z\nb: 2020-01-01\n",
    ),
    // Beside the key the value names.
    (
        "31: 1\n0x1F: y\nb: 2020-01-01\n",
        "(.[] | select(tag == \"!!str\")) = \"z\"",
        "31: 1\n0x1F: z\nb: 2020-01-01\n",
    ),
    (
        "31: x\n0x1F: y\nb: 2020-01-01\n",
        "(.[] | select(tag == \"!!str\")) = \"z\"",
        "31: z\n0x1F: z\nb: 2020-01-01\n",
    ),
    (
        "0x1F: \"x\"\n31: \"y\"\n01: \"w\"\n",
        "(.[] | select(style == \"double\")) |= . + \"1\"",
        "0x1F: \"x1\"\n31: \"y1\"\n01: \"w1\"\n",
    ),
    // A spelled key on the way, and below it.
    (
        "0x1F: {01: x, b: 2020-01-01}\n",
        "(.. | select(tag == \"!!str\")) = \"z\"",
        "0x1F: {01: z, b: 2020-01-01}\n",
    ),
    (
        "0x1F: [x, 2020-01-01]\n",
        "(.[][] | select(tag == \"!!str\")) |= . + \"z\"",
        "0x1F: [xz, 2020-01-01]\n",
    ),
    (
        "0x1F: {\"a\": \"x\"}\n",
        "(.[] | select(line == 1) | .n) = \"z\"",
        "0x1F: {\"a\": \"x\", n: z}\n",
    ),
    (
        "a: &q {0x1F: \"x\", b: y}\nc: *q\n",
        "(.c[] | select(style == \"double\")) = \"z\"",
        "a: &q {0x1F: \"z\", b: y}\nc: *q\n",
    ),
    // A custom tag, and the metadata writes.
    (
        "0x1F: !foo x\nb: y\n",
        "(.[] | select(tag == \"!foo\")) = \"z\"",
        "0x1F: !foo z\nb: y\n",
    ),
    (
        "0x1F: !foo x\nb: y\n",
        "(.[\"0x1F\"] | select(tag == \"!foo\")) = \"z\"",
        "0x1F: !foo z\nb: y\n",
    ),
    (
        "0x1F: \"x\"\nb: y\n",
        "(.[] | select(style == \"double\")) style = \"single\"",
        "0x1F: 'x'\nb: y\n",
    ),
    (
        "0x1F: \"x\"\nb: y\n",
        "(.[] | select(style == \"double\")) line_comment = \"c\"",
        "0x1F: \"x\" # c\nb: y\n",
    ),
    (
        "0x1F: \"x\"\nb: y\n",
        "(.[] | select(style == \"double\") | key) = \"k\"",
        "k: \"x\"\nb: y\n",
    ),
    // `del()` keeps the key itself, as yq does, and goes through one.
    (
        "0x1F: x\nb: 2020-01-01\n",
        "del(.[] | select(tag == \"!!str\"))",
        "0x1F: x\nb: 2020-01-01\n",
    ),
    (
        "0x1F: {a: x, b: 2020-01-01}\n",
        "del(.[][] | select(tag == \"!!str\"))",
        "0x1F: {b: 2020-01-01}\n",
    ),
    (
        "0x1F: [x, 2020-01-01]\n",
        "del(.[][] | select(tag == \"!!str\"))",
        "0x1F: [2020-01-01]\n",
    ),
    (
        "0x1F: {a: \"x\"}\n31: {a: \"y\"}\n",
        "del(.[] | select(line == 1) | .a)",
        "0x1F: {}\n31: {a: \"y\"}\n",
    ),
    (
        "01: \"x\"\n\"1\": y\nc: \"w\"\n",
        "del(.[] | select(style == \"double\"))",
        "01: \"x\"\n\"1\": y\n",
    ),
    // Inside an update.
    (
        "0x1F: {a: \"x\", b: y}\n",
        ".[] |= del(.[] | select(style == \"double\"))",
        "0x1F: {b: y}\n",
    ),
    (
        "0x1F: [x, 2020-01-01]\n",
        ".[] |= map(select(tag == \"!!str\"))",
        "0x1F: [x]\n",
    ),
    (
        "0x1F:\n  01: x\n  b: 2020-01-01\n",
        ".[] |= map(select(tag == \"!!str\"))",
        "0x1F:\n  - x\n",
    ),
    (
        "0x1F: null\nb:\n  a: \"x\"\n",
        ".[] |= ((.a | select(style == \"double\")) = 9)",
        "0x1F:\n  a: null\nb:\n  a: 9\n",
    ),
    // A condition that reads `path` reads the value of a key, not its text.
    (
        "0x1F: \"x\"\nb: \"y\"\n",
        "(.[] | select(style == \"double\" and (path | .[0]) != 31)) = \"z\"",
        "0x1F: \"x\"\nb: \"z\"\n",
    ),
    // Such a key is met, and not the one selected, or not the step that is written.
    ("0x1F: \"x\"\n5: \"y\"\n", "(.[] | select((path | .[0]) < 10 and style == \"double\")) = \"z\"", "0x1F: \"x\"\n5: \"z\"\n"),
    ("0x1F: \"x\"\n5: [\"y\", w]\n", "(.[] | select((path | .[0]) < 10 and kind == \"seq\")) |= map(select(style == \"double\"))", "0x1F: \"x\"\n5: [\"y\"]\n"),
    ("a:\n  0x1F: \"x\"\n  5: y\n", ".a |= map(select((path | .[1]) < 10 and line == 3))", "a:\n  - y\n"),
    ("5: [\"x\", y]\n0x1F: [\"x\", y]\n", ".[] |= map(select((path | .[0]) < 10 and style == \"double\"))", "5: [\"x\"]\n0x1F: []\n"),
    ("0x1F: [\"x\", y]\n", ".[] |= map(select(style == \"double\" and (path | .[0]) < 100))", "0x1F: [\"x\"]\n"),
];

#[test]
fn a_selected_node_is_written_under_its_own_key() -> Result<()> {
    for (input, filter, want) in WRITES {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {input:?}");
    }
    Ok(())
}

/// Where the condition selects the node by the value of its key, the write is refused, where yq
/// makes it: it added `31: z`, or put a `null` in the list.
#[test]
fn a_node_selected_by_the_value_of_its_key_is_refused() -> Result<()> {
    for (input, filter) in [
        (
            "0x1F: \"x\"\nb: \"y\"\n",
            "(.[] | select(style == \"double\" and (path | .[0]) == 31)) = \"z\"",
        ),
        (
            "a:\n  0x1F: \"x\"\n  5: y\n",
            ".a |= map(select((path | .[1]) < 100 and line == 2))",
        ),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(
            stderr.contains("could not be resolved"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
