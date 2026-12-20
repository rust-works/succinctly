//! #9239: a write whose new value is a `null` from elsewhere is spelled as that `null` was, not as
//! the node it replaced. Every output is yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: ~\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n";

/// `(filter, output)` over [`DOC`].
const WRITES: &[(&str, &str)] = &[
    (
        ".a |= .b",
        "a: null\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n",
    ),
    (
        ".a |= null",
        "a: null\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n",
    ),
    (
        "(.a, .b) = null",
        "a: null\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n",
    ),
    (
        ".a = .c",
        "a: Null\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n",
    ),
    (".b |= .a", "a: ~\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n"),
    (
        ". += {\"a\": null}",
        "a: null\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n",
    ),
    (
        ". += {\"a\": .c}",
        "a: Null\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n",
    ),
    (
        ". *= {\"a\": .c}",
        "a: Null\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n",
    ),
    (
        ".c as $v | . += {\"a\": $v}",
        "a: Null\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n",
    ),
    (
        ".m *= {\"x\": .c}",
        "a: ~\nb: null\nc: Null\nm: {x: Null}\nl: [~, 1]\n",
    ),
    (
        ".m *= {\"x\": null}",
        "a: ~\nb: null\nc: Null\nm: {x: null}\nl: [~, 1]\n",
    ),
    // `|=` reads its right side inside the node it updates, so `.c` is a new null here and
    // `parent.c` is the document's.
    (
        ".l[0] |= .c",
        "a: ~\nb: null\nc: Null\nm: {x: ~}\nl: [null, 1]\n",
    ),
    (
        ".a |= parent.c",
        "a: Null\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n",
    ),
    (
        "with(.m; .x = null)",
        "a: ~\nb: null\nc: Null\nm: {x: null}\nl: [~, 1]\n",
    ),
    // A null the write did not replace keeps its text.
    (".a |= .", "a: ~\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n"),
    (".. |= .", "a: ~\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n"),
    (
        ".l[1] = 2",
        "a: ~\nb: null\nc: Null\nm: {x: ~}\nl: [~, 2]\n",
    ),
    (".a *= .c", "a: ~\nb: null\nc: Null\nm: {x: ~}\nl: [~, 1]\n"),
];

#[test]
fn a_null_written_over_a_null_brings_its_own_spelling_9239() -> Result<()> {
    for (filter, want) in WRITES {
        let (stdout, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

/// A `*` merge prints the right node's spelling, of a null, a boolean or a float; `*n` keeps the left
/// one's unless that is a null.
#[test]
fn a_merge_prints_the_right_nodes_spelling_9239() -> Result<()> {
    for (left, right, merged, only_new) in [
        ("~", "null", "null", "null"),
        ("null", "~", "~", "~"),
        ("Null", "", "", ""),
        ("True", "true", "true", "True"),
        ("+2.0", "2.0", "2.0", "+2.0"),
    ] {
        let line = |text: &str| {
            if text.is_empty() {
                "y:\n".to_string()
            } else {
                format!("y: {text}\n")
            }
        };
        let doc = format!("a:\n  {}b:\n  {}", line(left), line(right));
        for (filter, want) in [(".a * .b", merged), (".a *n .b", only_new)] {
            let (stdout, code) = run_yq_stdin(filter, &doc, &[])?;
            assert_eq!(
                (stdout, code),
                (line(want), 0),
                "{left:?} {right:?} {filter}"
            );
        }
    }
    let (stdout, code) = run_yq_stdin(".a * {\"y\": null}", "a:\n  y: ~\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("y: null\n", 0));
    Ok(())
}

/// `x * null` is `x` and `null + x` is `x`, text included.
#[test]
fn null_arithmetic_hands_back_the_spelled_operand_9239() -> Result<()> {
    for (filter, want) in [
        (".a * null", "~\n"),
        (".a * .c", "~\n"),
        (".c * null", "Null\n"),
        (".a as $v | [$v * null]", "- ~\n"),
        (".a as $v | [null + $v]", "- ~\n"),
        (".a + .c", "Null\n"),
        (".a + null", "null\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}
