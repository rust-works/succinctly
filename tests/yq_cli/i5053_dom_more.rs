//! #5053: DOM blank-line handling for CRLF comment blocks and valueless-key placement.
//!
//! 1. In a CRLF document, a standalone comment line (`# c1\r\n`) is followed by an implicit blank
//!    line to go-yaml, so a blank line below the next comment (`# c1\r\n# c2\r\n\r\nb: 2\r\n`)
//!    must not be appended to `b`'s DOM head comment on `-P` or writes, and `head_comment` keeps
//!    only a single trailing newline.
//! 2. Only a bare valueless key (`b:`, `b: # lc`) or the stream's first key with only a property
//!    (`a: &x`, `a: !!null`) forwards a following blank-separated comment to the next sibling's
//!    head; later, nested, second-document, block-scalar, explicit-value, and quoted-colon-value
//!    entries keep it as their own foot on streaming `.`, `-P`, writes, and comment getters.
//!
//! Every row was verified live against pinned `yq` v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// Check streaming (`.`), DOM (`-P`), and a mapping write (`.z = 1`).
fn check_map_routes(doc: &str, expected: &str) -> Result<()> {
    for (filter, flags, want) in [
        (".", &[][..], expected.to_string()),
        (".", &["-P"][..], expected.to_string()),
        (".z = 1", &[][..], format!("{expected}z: 1\n")),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want.as_str(), 0),
            "{doc:?} {filter} {flags:?}"
        );
    }
    Ok(())
}

/// Check an explicit `(doc, filter, flags, expected)` row.
fn check_rows(rows: &[(&str, &str, &[&str], &str)]) -> Result<()> {
    for &(doc, filter, flags, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{doc:?} {filter} {flags:?}"
        );
    }
    Ok(())
}

#[test]
fn crlf_blank_line_below_comment_block_on_dom_routes_5053() -> Result<()> {
    for (doc, expected) in [
        // Two comments, one or two blank lines below.
        (
            "a: 1\r\n# c1\r\n# c2\r\n\r\nb: 2\r\n",
            "a: 1\n# c1\n\n# c2\nb: 2\n",
        ),
        (
            "a: 1\r\n# c1\r\n# c2\r\n\r\n\r\nb: 2\r\n",
            "a: 1\n# c1\n\n# c2\nb: 2\n",
        ),
        // Three comments, and explicit blank between `# c2` and `# c3`.
        (
            "a: 1\r\n# c1\r\n# c2\r\n# c3\r\n\r\nb: 2\r\n",
            "a: 1\n# c1\n\n# c2\n\n# c3\nb: 2\n",
        ),
        (
            "a: 1\r\n# c1\r\n# c2\r\n\r\n# c3\r\n\r\nb: 2\r\n",
            "a: 1\n# c1\n\n# c2\n\n# c3\nb: 2\n",
        ),
        // Mixed CRLF comment above LF comment with blank below.
        ("a: 1\n# c1\r\n# c2\n\nb: 2\n", "a: 1\n# c1\n\n# c2\nb: 2\n"),
        // Trailing comment then two CRLF comments with blank below.
        (
            "a: 1 # t\r\n# c1\r\n# c2\r\n\r\nb: 2\r\n",
            "a: 1 # t\n# c1\n\n# c2\nb: 2\n",
        ),
        // Dedent to column 0, and indented `# c1` above column-0 `# c2`.
        (
            "x:\r\n  k: 1\r\n# c1\r\n# c2\r\n\r\ny: 2\r\n",
            "x:\n  k: 1\n# c1\n\n# c2\ny: 2\n",
        ),
        (
            "x:\r\n  k: 1\r\n  # c1\r\n# c2\r\n\r\ny: 2\r\n",
            "x:\n  k: 1\n  # c1\n# c2\ny: 2\n",
        ),
        // Valueless key followed by two CRLF comments and blank below.
        (
            "b:\r\n# c1\r\n# c2\r\n\r\nh: 1\r\n",
            "b:\n# c1\n\n# c2\nh: 1\n",
        ),
        // Control: first-document CRLF header still keeps `# \r` verbatim.
        (
            "# c1\r\n# c2\r\n\r\na: 1\r\n",
            "# c1\r\n# c2\r\n# \r\na: 1\n",
        ),
    ] {
        check_map_routes(doc, expected)?;
    }

    check_rows(&[
        // `head_comment` keeps a single trailing newline even with two blank lines below.
        (
            "a: 1\r\n# c1\r\n# c2\r\n\r\nb: 2\r\n",
            "(.b | key) | head_comment",
            &["-o=json"],
            "\"c2\\n\"\n",
        ),
        (
            "a: 1\r\n# c1\r\n# c2\r\n\r\n\r\nb: 2\r\n",
            "(.b | key) | head_comment",
            &["-o=json"],
            "\"c2\\n\"\n",
        ),
        // Column-0 sequence and bare-dash sequence item with blank below.
        (
            "- a\r\n# c1\r\n# c2\r\n\r\n- b\r\n",
            ".",
            &["-P"],
            "- a\n# c1\n\n# c2\n- b\n",
        ),
        (
            "- a\r\n# c1\r\n# c2\r\n\r\n-\r\n  b: 2\r\n",
            ".",
            &["-P"],
            "- a\n# c1\n\n# c2\n- b: 2\n",
        ),
        // Second document after `---` with two CRLF comments and blank below.
        (
            "x: 1\r\n---\r\n# c1\r\n# c2\r\n\r\na: 1\r\n",
            ".",
            &["-P"],
            "x: 1\n# c1\n---\n# c2\na: 1\n",
        ),
        (
            "x: 1\r\n---\r\n# c1\r\n# c2\r\n\r\na: 1\r\n",
            ".z = 1",
            &[],
            "x: 1\nz: 1\n# c1\n---\n# c2\na: 1\nz: 1\n",
        ),
    ])
}

#[test]
fn valueless_key_and_later_property_key_comment_placement_5053() -> Result<()> {
    for (doc, expected) in [
        // Bare valueless keys (LF & CRLF, including indented comment).
        ("b:\n# c1\n\nh: 1\n", "b:\n# c1\nh: 1\n"),
        ("b:\r\n# c1\r\n\r\nh: 1\r\n", "b:\n# c1\nh: 1\n"),
        ("b:\n  # c1\n\nh: 1\n", "b:\n# c1\nh: 1\n"),
        ("b:\r\n  # c1\r\n\r\nh: 1\r\n", "b:\n# c1\nh: 1\n"),
        // Stream's first key with property only is valueless.
        ("a: &x\n# c1\n\nb: 1\n", "a: &x\n# c1\nb: 1\n"),
        ("a: &x\r\n# c1\r\n\r\nb: 1\r\n", "a: &x\n# c1\nb: 1\n"),
        // Later and nested keys with properties are NOT valueless: comment stays key's foot.
        ("x: 1\na: &x\n# c1\n\nb: 1\n", "x: 1\na: &x\n# c1\n\nb: 1\n"),
        (
            "x: 1\r\na: &x\r\n# c1\r\n\r\nb: 1\r\n",
            "x: 1\na: &x\n# c1\n\nb: 1\n",
        ),
        (
            "x:\n  a: &x\n  # c1\n\n  b: 1\n",
            "x:\n  a: &x\n  # c1\n\n  b: 1\n",
        ),
        (
            "x:\r\n  a: &x\r\n  # c1\r\n\r\n  b: 1\r\n",
            "x:\n  a: &x\n  # c1\n\n  b: 1\n",
        ),
    ] {
        check_map_routes(doc, expected)?;
    }

    check_rows(&[
        // First key with property: getters confirm next sibling's head, not first key's foot.
        (
            "a: &x\n# c1\n\nb: 1\n",
            "(.a | key) | foot_comment",
            &["-o=json"],
            "\"\"\n",
        ),
        (
            "a: &x\n# c1\n\nb: 1\n",
            "(.b | key) | head_comment",
            &["-o=json"],
            "\"c1\\n\"\n",
        ),
        (
            "- b: &x\n  # c1\n\n  h: 1\n",
            ".",
            &[],
            "- b: &x\n  # c1\n  h: 1\n",
        ),
        (
            "- b: &x\n  # c1\n\n  h: 1\n",
            "(.[0].h | key) | head_comment",
            &["-o=json"],
            "\"c1\\n\"\n",
        ),
        // Later, nested, second-doc, sequence-item, block-scalar, explicit-value, and
        // quoted-colon-value entries keep foot on `.` & getters.
        (
            "x: 1\na: &x\n# c1\n\nb: 1\n",
            "(.a | key) | foot_comment",
            &["-o=json"],
            "\"c1\"\n",
        ),
        (
            "x: 1\na: &x\n# c1\n\nb: 1\n",
            "(.b | key) | head_comment",
            &["-o=json"],
            "\"\"\n",
        ),
        (
            "x: 1\r\na: &x\r\n# c1\r\n\r\nb: 1\r\n",
            "(.a | key) | foot_comment",
            &["-o=json"],
            "\"c1\"\n",
        ),
        (
            "x: 1\na: !!null\n# c1\n\nb: 1\n",
            ".",
            &[],
            "x: 1\na: !!null\n# c1\n\nb: 1\n",
        ),
        (
            "x: 1\na: !!null\n# c1\n\nb: 1\n",
            "(.a | key) | foot_comment",
            &["-o=json"],
            "\"c1\"\n",
        ),
        (
            "x: 1\n---\na: &x\n# c1\n\nb: 1\n",
            ".",
            &[],
            "x: 1\n---\na: &x\n# c1\n\nb: 1\n",
        ),
        (
            "x: 1\r\n---\r\na: &x\r\n# c1\r\n\r\nb: 1\r\n",
            ".",
            &[],
            "x: 1\n---\na: &x\n# c1\n\nb: 1\n",
        ),
        (
            "x:\n  a: &x\n  # c1\n\n  b: 1\n",
            "(.x.a | key) | foot_comment",
            &["-o=json"],
            "\"c1\"\n",
        ),
        (
            "- x: 1\n  b: &x\n  # c1\n\n  h: 1\n",
            ".",
            &[],
            "- x: 1\n  b: &x\n  # c1\n\n  h: 1\n",
        ),
        (
            "- x: 1\n  b: &x\n  # c1\n\n  h: 1\n",
            "(.[0].b | key) | foot_comment",
            &["-o=json"],
            "\"c1\"\n",
        ),
        (
            "x: 1\na: \"y: &z\"\n# c1\n\nb: 1\n",
            ".",
            &[],
            "x: 1\na: \"y: &z\"\n# c1\n\nb: 1\n",
        ),
        (
            "x: 1\na: \"y: &z\"\n# c1\n\nb: 1\n",
            "(.a | key) | foot_comment",
            &["-o=json"],
            "\"c1\"\n",
        ),
        (
            "x: 1\r\na: \"y: &z\"\r\n# c1\r\n\r\nb: 1\r\n",
            ".",
            &[],
            "x: 1\na: \"y: &z\"\n# c1\n\nb: 1\n",
        ),
        (
            "x: 1\na: \"x: # y\"\n# c1\n\nb: 1\n",
            ".",
            &[],
            "x: 1\na: \"x: # y\"\n# c1\n\nb: 1\n",
        ),
        (
            "x: 1\na: \"x: # y\"\n# c1\n\nb: 1\n",
            "(.a | key) | foot_comment",
            &["-o=json"],
            "\"c1\"\n",
        ),
        (
            "x: 1\na: 'x: # y'\n# c1\n\nb: 1\n",
            ".",
            &["-P"],
            "x: 1\na: 'x: # y'\n# c1\n\nb: 1\n",
        ),
        (
            "a: |\n  foo:\n# c1\n\nb: 1\n",
            ".",
            &[],
            "a: |\n  foo:\n# c1\n\nb: 1\n",
        ),
        (
            "a: |\n  foo:\n# c1\n\nb: 1\n",
            "(.a | key) | foot_comment",
            &["-o=json"],
            "\"c1\"\n",
        ),
        (
            "? a\n: &x\n# c1\n\nb: 1\n",
            ".",
            &[],
            "a: &x\n# c1\n\nb: 1\n",
        ),
        (
            "? a\n: &x\n# c1\n\nb: 1\n",
            "(.a | key) | foot_comment",
            &["-o=json"],
            "\"c1\"\n",
        ),
        ("? a\n:\n# c1\n\nb: 1\n", ".", &[], "a:\n# c1\nb: 1\n"),
        (
            "a: 1\r# c1\r\n# c2\r\n\r\nb: 2\r\n",
            ".",
            &["-P"],
            "a: 1\n# c1\n\n# c2\nb: 2\n",
        ),
    ])
}
