//! #8694: `to_yaml` and `@yaml` of a value written below its key or dash keep the comment lines
//! above it, which yq holds as the node's head comment. Expected values are yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, path, want) in rows {
        for encoder in ["to_yaml", "@yaml"] {
            let filter = format!("{path} | {encoder}");
            let (out, code) = run_yq_stdin(&filter, input, &["-o=json", "-I=0"])?;
            assert_eq!((out.as_str(), code), (want, 0), "{filter} over {input:?}");
        }
    }
    Ok(())
}

#[test]
fn comment_above_a_value_below_its_key_8694() -> Result<()> {
    assert_rows(&[
        ("a:\n  # h\n  x\nb: 2\n", ".a", "\"# h\\nx\\n\"\n"),
        ("a:\n  # h\n  [1]\nb: 2\n", ".a", "\"# h\\n[1]\\n\"\n"),
        (
            "a:\n  # h1\n  # h2\n\n  x\n",
            ".a",
            "\"# h1\\n# h2\\nx\\n\"\n",
        ),
        (
            "a:\n  # h\n\n  # i\n  x\n",
            ".a",
            "\"# h\\n\\n# i\\nx\\n\"\n",
        ),
        ("a: # l\n  # h\n  x\n", ".a", "\"# h\\nx\\n\"\n"),
        // The blanks after a comment stay, and a CRLF's `\r` does not.
        ("a:\n  # h  \n  x\n", ".a", "\"# h  \\nx\\n\"\n"),
        ("a:\r\n  # h\r\n  x\r\n", ".a", "\"# h\\nx\\n\"\n"),
        ("a: &q\n  # h\n  x\n", ".a", "\"# h\\n&q x\\n\"\n"),
        ("a:\n  &q\n  # h\n  x\n", ".a", "\"# h\\n&q x\\n\"\n"),
        (
            "k: 1\n# own\na:\n  # h\n  x\n# foot\nb: 2\n",
            ".a",
            "\"# h\\nx\\n\"\n",
        ),
        ("z: &z 1\na:\n  # h\n  *z\n", ".a", "\"# h\\n*z\\n\"\n"),
        ("{a:\n  # h\n  x}\n", ".a", "\"# h\\nx\\n\"\n"),
        ("[\n  # h\n  x]\n", ".[0]", "\"# h\\nx\\n\"\n"),
    ])
}

#[test]
fn comment_above_a_value_below_its_dash_8694() -> Result<()> {
    assert_rows(&[
        ("- \n  # h\n  x\n", ".[0]", "\"# h\\nx\\n\"\n"),
        ("- # h\n  x\n", ".[0]", "\"# h\\nx\\n\"\n"),
        ("# above\n-\n  # h\n  x\n", ".[0]", "\"# h\\nx\\n\"\n"),
        ("# above\n-\n  # h\n  [1]\n", ".[0]", "\"# h\\n[1]\\n\"\n"),
        ("- # d\n  # h\n  x\n- 2\n", ".[0]", "\"# d\\n# h\\nx\\n\"\n"),
    ])
}

#[test]
fn a_value_on_its_keys_line_takes_no_comment_from_above_8694() -> Result<()> {
    assert_rows(&[
        ("# own\na: x\nb: 2\n", ".b", "\"2\\n\"\n"),
        ("a: x\n  # f\nb: 2\n", ".a", "\"x\\n\"\n"),
    ])
}

#[test]
fn a_line_printed_elsewhere_is_not_repeated_8694() -> Result<()> {
    assert_rows(&[
        // `# h` is the item's foot, and stays below it.
        (
            "- 0\n-\n  # h\n\n  # i\n  x\n",
            ".[1]",
            "\"# i\\nx\\n# h\\n\"\n",
        ),
        // The first entry of this one holds the line, and prints it inside, once (yq writes it
        // above the collection).
        ("{a:\n  # h\n  [1]}\n", ".a", "\"[\\n  # h\\n  1]\\n\"\n"),
        // The index records no comment here at all.
        ("{a:\n  # h\n  []}\n", ".a", "\"# h\\n[]\\n\"\n"),
        // The pair of a flow sequence keeps its comment inside.
        (
            "[\n  # h\n  k: v]\n",
            ".[0]",
            "\"{\\n  # h\\n  k: v}\\n\"\n",
        ),
    ])
}

#[test]
fn a_key_or_a_line_of_a_string_takes_nothing_from_above_8694() -> Result<()> {
    assert_rows(&[
        ("x: 1\n# head\n\na: 2\n", ".a | key", "\"a\\n\"\n"),
        ("[\"a\n# b\",\n x]\n", ".[1]", "\"x\\n\"\n"),
        ("[\"a\n# b\",\n [1]]\n", ".[1]", "\"[1]\\n\"\n"),
        ("[\"a,\n# b,\",\n x]\n", ".[1]", "\"x\\n\"\n"),
    ])
}
