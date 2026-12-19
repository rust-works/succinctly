//! #9224: `-o=toml`, `-o=lua`, `-o=shell` and `-o=kyaml` print every entry of a repeated mapping key.
//! They walked the collapsed view, so only the last entry of a key was printed (`a: 1` / `a: 2` gave
//! `a = 2`), as `-o=props` and `-o=xml` did before #9198. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

fn check(flag: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (input, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, &[flag])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{flag} {input:?}"
        );
    }
    Ok(())
}

#[test]
fn toml_prints_every_entry_of_a_repeated_key_9224() -> Result<()> {
    check(
        "-o=toml",
        &[
            ("a: 1\na: 2\n", "a = 1\na = 2\n"),
            ("a:\n  x: 1\na: 2\nb: 3\n", "a = 2\nb = 3\n\n[a]\nx = 1\n"),
            ("a:\n  x: 1\na:\n  y: 2\n", "[a]\nx = 1\n\n[a]\ny = 2\n"),
            ("a: {x: 1, x: 2, y: 3}\n", "[a]\nx = 1\nx = 2\ny = 3\n"),
            ("a: 1\nb: 2\na: 3\n", "a = 1\nb = 2\na = 3\n"),
            (
                "l:\n  - a: 1\n    a: 2\n  - a: 3\n",
                "[[l]]\na = 1\na = 2\n[[l]]\na = 3\n",
            ),
        ],
    )
}

#[test]
fn lua_prints_every_entry_of_a_repeated_key_9224() -> Result<()> {
    check(
        "-o=lua",
        &[
            ("a: 1\na: 2\n", "return {\n\t[\"a\"] = 1;\n\t[\"a\"] = 2;\n};\n"),
            ("a:\n  x: 1\na: 2\nb: 3\n", "return {\n\t[\"a\"] = {\n\t\t[\"x\"] = 1;\n\t};\n\t[\"a\"] = 2;\n\t[\"b\"] = 3;\n};\n"),
            ("a:\n  x: 1\na:\n  y: 2\n", "return {\n\t[\"a\"] = {\n\t\t[\"x\"] = 1;\n\t};\n\t[\"a\"] = {\n\t\t[\"y\"] = 2;\n\t};\n};\n"),
            ("a: {x: 1, x: 2, y: 3}\n", "return {\n\t[\"a\"] = {\n\t\t[\"x\"] = 1;\n\t\t[\"x\"] = 2;\n\t\t[\"y\"] = 3;\n\t};\n};\n"),
            ("a: 1\nb: 2\na: 3\n", "return {\n\t[\"a\"] = 1;\n\t[\"b\"] = 2;\n\t[\"a\"] = 3;\n};\n"),
            ("l:\n  - a: 1\n    a: 2\n  - a: 3\n", "return {\n\t[\"l\"] = {\n\t\t{\n\t\t\t[\"a\"] = 1;\n\t\t\t[\"a\"] = 2;\n\t\t},\n\t\t{\n\t\t\t[\"a\"] = 3;\n\t\t},\n\t};\n};\n"),
        ],
    )
}

#[test]
fn shell_prints_every_entry_of_a_repeated_key_9224() -> Result<()> {
    check(
        "-o=shell",
        &[
            ("a: 1\na: 2\n", "a=1\na=2\n"),
            ("a:\n  x: 1\na: 2\nb: 3\n", "a_x=1\na=2\nb=3\n"),
            ("a:\n  x: 1\na:\n  y: 2\n", "a_x=1\na_y=2\n"),
            ("a: {x: 1, x: 2, y: 3}\n", "a_x=1\na_x=2\na_y=3\n"),
            ("a: 1\nb: 2\na: 3\n", "a=1\nb=2\na=3\n"),
            (
                "l:\n  - a: 1\n    a: 2\n  - a: 3\n",
                "l_0_a=1\nl_0_a=2\nl_1_a=3\n",
            ),
        ],
    )
}

#[test]
fn kyaml_prints_every_entry_of_a_repeated_key_9224() -> Result<()> {
    check(
        "-o=kyaml",
        &[
            ("a: 1\na: 2\n", "{\n  a: 1,\n  a: 2,\n}\n"),
            ("a:\n  x: 1\na: 2\nb: 3\n", "{\n  a: {\n    x: 1,\n  },\n  a: 2,\n  b: 3,\n}\n"),
            ("a:\n  x: 1\na:\n  y: 2\n", "{\n  a: {\n    x: 1,\n  },\n  a: {\n    y: 2,\n  },\n}\n"),
            ("a: {x: 1, x: 2, y: 3}\n", "{\n  a: {\n    x: 1,\n    x: 2,\n    y: 3,\n  },\n}\n"),
            ("a: 1\nb: 2\na: 3\n", "{\n  a: 1,\n  b: 2,\n  a: 3,\n}\n"),
            ("l:\n  - a: 1\n    a: 2\n  - a: 3\n", "{\n  l: [\n    {\n      a: 1,\n      a: 2,\n    },\n    {\n      a: 3,\n    },\n  ],\n}\n"),
        ],
    )
}

/// A write before the encoder leaves the presentation tree one node per key, the last entry's: the
/// comments are looked up by the position of each entry, so a repeated key must not shift them.
#[test]
fn comments_stay_on_their_entries_after_a_write_over_a_repeated_key_9224() -> Result<()> {
    let input = "a: 1\na: 2 # y\nb: 3 # z\n";
    for (flag, expected) in [
        ("-o=kyaml", "{\n  a: 1,\n  a: 2, # y\n  b: 3, # z\n  q: 1,\n}\n"),
        ("-o=lua", "return {\n\t[\"a\"] = 1;\n\t[\"a\"] = 2; -- y\n\t[\"b\"] = 3; -- z\n\t[\"q\"] = 1;\n};\n"),
        ("-o=toml", "a = 1\na = 2  # y\nb = 3  # z\nq = 1\n"),
        ("-o=xml", "<a>1</a>\n<a>2<!-- y --></a>\n<b>3<!-- z --></b>\n<q>1</q>\n"),
        ("-o=props", "# y\na = 2\n\n# z\nb = 3\nq = 1\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".q = 1", input, &[flag])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{flag}"
        );
    }
    Ok(())
}
