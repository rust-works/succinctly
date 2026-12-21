//! #9472: a `tag =` write over a scalar written with a non-canonical bool or null spelling
//! (`True`, `TRUE`, `False`, `FALSE`, `Null`, `NULL`, `~`, `""`) under a tag that did not read it
//! as that type (`!!int`, `!!float`, `!!str`, `!x`) keeps the written text instead of rewriting it
//! to `true`, `false`, or `null`. Every expected output was verified against yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `succinctly yq flags filter` over `input` prints `expected`.
fn check(flags: &[&str], filter: &str, input: &str, expected: &str) -> Result<()> {
    let (output, code) = run_yq_stdin(filter, input, flags)?;
    assert_eq!(
        (output.as_str(), code),
        (expected, 0),
        "{flags:?} {filter} {input:?}"
    );
    Ok(())
}

#[test]
fn a_tag_write_keeps_true_and_other_spellings_under_non_bool_tags_9472() -> Result<()> {
    for (input, filter, expected) in [
        // Issue #9472 repros.
        ("a: !!int True\n", ".a tag=\"!!float\"", "a: !!float True\n"),
        ("a: !!float True\n", ".a tag=\"!x\"", "a: !x True\n"),
        ("a: !!float True\n", ".a tag=\"\"", "a: True\n"),
        (
            "a: !!int \"True\"\n",
            ".a tag=\"!!bool\"",
            "a: !!bool \"True\"\n",
        ),
        (
            "a: !x \"True\"\n",
            ".a tag=\"!!int\"",
            "a: !!int \"True\"\n",
        ),
        // Same tag, !!bool, and !!str over non-bool source tags.
        ("a: !!int True\n", ".a tag=\"!!int\"", "a: !!int True\n"),
        ("a: !!int True\n", ".a tag=\"!!bool\"", "a: !!bool True\n"),
        ("a: !!int True\n", ".a tag=\"!!str\"", "a: !!str True\n"),
        ("a: !!str True\n", ".a tag=\"!!int\"", "a: !!int True\n"),
        ("a: !!str True\n", ".a tag=\"!!float\"", "a: !!float True\n"),
        ("a: !!str True\n", ".a tag=\"!!bool\"", "a: !!bool True\n"),
        ("a: !!str True\n", ".a tag=\"!x\"", "a: !x True\n"),
        ("a: !!str True\n", ".a tag=\"\"", "a: True\n"),
        (
            "a: !!null True\n",
            ".a tag=\"!!float\"",
            "a: !!float True\n",
        ),
        ("a: !!null True\n", ".a tag=\"\"", "a: True\n"),
        // Other non-canonical bool/null spellings.
        (
            "a: !!int False\n",
            ".a tag=\"!!float\"",
            "a: !!float False\n",
        ),
        ("a: !!int False\n", ".a tag=\"\"", "a: False\n"),
        ("a: !!int TRUE\n", ".a tag=\"!!float\"", "a: !!float TRUE\n"),
        ("a: !!int TRUE\n", ".a tag=\"\"", "a: TRUE\n"),
        (
            "a: !!int FALSE\n",
            ".a tag=\"!!float\"",
            "a: !!float FALSE\n",
        ),
        ("a: !!int FALSE\n", ".a tag=\"\"", "a: FALSE\n"),
        ("a: !!int Null\n", ".a tag=\"!!float\"", "a: !!float Null\n"),
        ("a: !!int Null\n", ".a tag=\"\"", "a: Null\n"),
        ("a: !!int NULL\n", ".a tag=\"!!float\"", "a: !!float NULL\n"),
        ("a: !!int NULL\n", ".a tag=\"\"", "a: NULL\n"),
        ("a: !!int ~\n", ".a tag=\"!!float\"", "a: !!float ~\n"),
        ("a: !!int ~\n", ".a tag=\"\"", "a: ~\n"),
        // Quoted bool/null spellings under non-bool source tags.
        (
            "a: !!int \"False\"\n",
            ".a tag=\"!!bool\"",
            "a: !!bool \"False\"\n",
        ),
        (
            "a: !!int 'True'\n",
            ".a tag=\"!!bool\"",
            "a: !!bool 'True'\n",
        ),
        (
            "a: !!int \"Null\"\n",
            ".a tag=\"!!bool\"",
            "a: !!bool \"Null\"\n",
        ),
        ("a: !!int '~'\n", ".a tag=\"!!bool\"", "a: !!bool '~'\n"),
        (
            "a: !!int \"TRUE\"\n",
            ".a tag=\"!!int\"",
            "a: !!int \"TRUE\"\n",
        ),
        (
            "a: !!int \"FALSE\"\n",
            ".a tag=\"!!int\"",
            "a: !!int \"FALSE\"\n",
        ),
        (
            "a: !!int \"NULL\"\n",
            ".a tag=\"!!int\"",
            "a: !!int \"NULL\"\n",
        ),
        ("a: !!int \"\"\n", ".a tag=\"!!bool\"", "a: !!bool \"\"\n"),
        (
            "a: !!int \"true\"\n",
            ".a tag=\"!!bool\"",
            "a: !!bool \"true\"\n",
        ),
        // Empty plain scalar under tag.
        ("a: !!int\n", ".a tag=\"!!bool\"", "a: !!bool\n"),
        ("a: !!int\n", ".a tag=\"\"", "a:\n"),
        // Alternate update forms, chains, style follow-ups, flow, comments, root.
        (
            "a: !!int True\n",
            ".a |= (. tag = \"!!float\")",
            "a: !!float True\n",
        ),
        (
            "a: !!int True\n",
            "with(.a; . tag = \"!!float\")",
            "a: !!float True\n",
        ),
        (
            "a: !!int True\n",
            ".a tag=\"!!float\" | .a tag=\"!!int\"",
            "a: !!int True\n",
        ),
        (
            "a: !!int True\n",
            ".a tag=\"!!float\" | .a tag=\"\"",
            "a: True\n",
        ),
        (
            "a: !!int True\n",
            ".a tag=\"!!float\" | .a tag=\"!!str\"",
            "a: !!str True\n",
        ),
        (
            "a: !!int True\n",
            ".a tag=\"!!float\" | .a style=\"double\"",
            "a: !!float \"True\"\n",
        ),
        (
            "a: !!int \"True\"\n",
            ".a tag=\"!!bool\" | .a style=\"single\"",
            "a: 'True'\n",
        ),
        ("a: !!int True\n", ".a tag=\"!!float\" | .a", "True\n"),
        (
            "a: [!!int True, !!float False, !x \"True\"]\n",
            ".a[] tag=\"!!int\"",
            "a: [!!int True, !!int False, !!int \"True\"]\n",
        ),
        (
            "a: !!int True # c\n",
            ".a tag=\"!!float\"",
            "a: !!float True # c\n",
        ),
        ("!!int True\n", ". tag=\"!!float\"", "True\n"),
        ("!!float True\n", ". tag=\"\"", "True\n"),
    ] {
        check(&[], filter, input, expected)?;
    }
    Ok(())
}

#[test]
fn a_cleared_tag_over_a_quoted_spelling_keeps_it_in_pretty_print_and_types_in_json_9472(
) -> Result<()> {
    for (flags, input, expected) in [
        (&["-P"][..], "a: !!int \"True\"\n", "a: True\n"),
        (&["-P"][..], "a: !!int \"False\"\n", "a: False\n"),
        (&["-P"][..], "a: !!int \"~\"\n", "a: ~\n"),
        (&["-P"][..], "a: !!int \"Null\"\n", "a: Null\n"),
        (
            &["-o=json"][..],
            "a: !!int \"True\"\n",
            "{\n  \"a\": true\n}\n",
        ),
        (
            &["-o=json"][..],
            "a: !!int \"~\"\n",
            "{\n  \"a\": null\n}\n",
        ),
        (
            &["-o=json"][..],
            "a: !!int \"Null\"\n",
            "{\n  \"a\": null\n}\n",
        ),
    ] {
        check(flags, ".a tag=\"\"", input, expected)?;
    }
    Ok(())
}
