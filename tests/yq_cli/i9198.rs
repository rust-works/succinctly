//! #9198: `-o=props` and `-o=xml` print every entry of a repeated mapping key. They walked the
//! collapsed view, so the earlier entries vanished (`a: {x: 1}` then `a: 2` printed only `a = 2`).
//! yq's properties writer keeps one value per joined key, set where the key first appeared, so a
//! key two entries share still prints once, with the last value. Every row was captured from yq
//! v4.53.3.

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
fn props_keeps_every_key_a_repeated_mapping_key_reaches_9198() -> Result<()> {
    check(
        "-o=props",
        &[
            ("a:\n  x: 1\na: 2\n", "a.x = 1\na = 2\n"),
            ("a:\n  x: 1\na:\n  y: 2\n", "a.x = 1\na.y = 2\n"),
            ("a:\n  x: 1\na:\n  x: 2\n", "a.x = 2\n"),
            ("a: 1\na: 2\nb: 3\n", "a = 2\nb = 3\n"),
            ("a: 1\nb: 2\na: 3\n", "a = 3\nb = 2\n"),
            ("a:\n  b: 1\n  b: 2\n  c: 3\n", "a.b = 2\na.c = 3\n"),
            ("a: [1, 2]\na: 3\n", "a.0 = 1\na.1 = 2\na = 3\n"),
            ("a: [1, 2]\na: [3]\n", "a.0 = 3\na.1 = 2\n"),
        ],
    )
}

#[test]
fn props_writes_a_key_two_paths_share_once_9198() -> Result<()> {
    check("-o=props", &[("a.x: 1\na:\n  x: 2\n", "a.x = 2\n")])
}

#[test]
fn props_keeps_a_comment_over_a_repeated_key_9198() -> Result<()> {
    check(
        "-o=props",
        &[(
            "# c1\na: 1\n# c2\nb: 2\na: 3 # c3\n",
            "# c1\n# c3\na = 3\n\n# c2\nb = 2\n",
        )],
    )
}

#[test]
fn xml_writes_every_entry_of_a_repeated_key_9198() -> Result<()> {
    check(
        "-o=xml",
        &[
            ("a:\n  x: 1\na: 2\n", "<a>\n  <x>1</x>\n</a>\n<a>2</a>\n"),
            (
                "a:\n  x: 1\na:\n  y: 2\n",
                "<a>\n  <x>1</x>\n</a>\n<a>\n  <y>2</y>\n</a>\n",
            ),
            ("a: 1\na: 2\nb: 3\n", "<a>1</a>\n<a>2</a>\n<b>3</b>\n"),
            ("a: 1\nb: 2\na: 3\n", "<a>1</a>\n<b>2</b>\n<a>3</a>\n"),
            (
                "a:\n  b: 1\n  b: 2\n  c: 3\n",
                "<a>\n  <b>1</b>\n  <b>2</b>\n  <c>3</c>\n</a>\n",
            ),
            ("a: [1, 2]\na: 3\n", "<a>1</a>\n<a>2</a>\n<a>3</a>\n"),
        ],
    )
}

#[test]
fn xml_writes_a_repeated_attribute_and_declaration_9198() -> Result<()> {
    check(
        "-o=xml",
        &[
            (
                "r:\n  +@id: 1\n  +@id: 2\n  x: 1\n",
                "<r id=\"1\" id=\"2\">\n  <x>1</x>\n</r>\n",
            ),
            ("a: 1\n+p_xml: v\na: 2\n", "<?xml v?>\n<a>1</a>\n<a>2</a>\n"),
        ],
    )
}
