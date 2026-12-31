//! #10049: a write inside a value that a `with` body discards (`(.z = 1) // 2`, `[.z = 1]`,
//! `(.x = 7) == 1`) was dropped. yq evaluates the value over the document's own node, so the write
//! stays. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: {y: 2, x: 1} # c\nn: 0\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[rustfmt::skip]
const APPLIED: &[(&str, &str)] = &[
    ("with(.a; (.z = 1) // 2)", "a: {y: 2, x: 1, z: 1} # c\nn: 0\n"),
    ("with(.a; (.x |= 5) // 2)", "a: {y: 2, x: 5} # c\nn: 0\n"),
    ("with(.a; (.x += 5) // null)", "a: {y: 2, x: 6} # c\nn: 0\n"),
    ("with(.a; ((.z = 1) // 2) // 3)", "a: {y: 2, x: 1, z: 1} # c\nn: 0\n"),
    ("with(.a; [.z = 1])", "a: {y: 2, x: 1, z: 1} # c\nn: 0\n"),
    ("with(.a; [3, .z = 1, .w = .z])", "a: {y: 2, x: 1, z: 1, w: 1} # c\nn: 0\n"),
    ("with(.a; [[.x += 1]])", "a: {y: 2, x: 2} # c\nn: 0\n"),
    ("with(.a; [.z = 1 | .x = .z])", "a: {y: 2, x: 1, z: 1} # c\nn: 0\n"),
    ("with(.a; {\"k\": (.z = 1)})", "a: {y: 2, x: 1, z: 1} # c\nn: 0\n"),
    ("with(.a; (.x = 7) == 1)", "a: {y: 2, x: 7} # c\nn: 0\n"),
    ("with(.a; 1 == (.x = 7))", "a: {y: 2, x: 7} # c\nn: 0\n"),
    ("with(.a; ([.z = 1] // []) == {})", "a: {y: 2, x: 1, z: 1} # c\nn: 0\n"),
    ("with(.a; sort_keys(.) // 1)", "a: {x: 1, y: 2} # c\nn: 0\n"),
    ("with(.a; [del(.x)])", "a: {y: 2} # c\nn: 0\n"),
    ("with(.a; [map_values(. + 1)])", "a: {y: 3, x: 2} # c\nn: 0\n"),
    ("with(.a.x; [del(.)])", "a: {y: 2} # c\nn: 0\n"),
];

#[test]
fn test_with_applies_a_write_inside_a_discarded_value_10049() -> Result<()> {
    check(DOC, APPLIED)
}

/// Each write is made once, and in yq's order.
#[test]
fn test_with_applies_such_a_write_once_10049() -> Result<()> {
    check(
        DOC,
        &[
            (
                "with(.a; (.x += 1) == (.x += 1))",
                "a: {y: 2, x: 3} # c\nn: 0\n",
            ),
            (
                "with(.a; [(.x += 1) == 1, .y += 1])",
                "a: {y: 3, x: 2} # c\nn: 0\n",
            ),
            ("with(.a[]; [. += 1])", "a: {y: 3, x: 2} # c\nn: 0\n"),
        ],
    )
}

/// The write is one like any other of the body: next to one, after a `select`, a navigation or a
/// binding, on each node of the path, and in the comma of a `|=`.
#[rustfmt::skip]
const PLACES: &[(&str, &str)] = &[
    ("with(.a; [.z = 1], .w = .z)", "a: {y: 2, x: 1, z: 1, w: 1} # c\nn: 0\n"),
    ("with(.a; .w = 3 | [.z = .w])", "a: {y: 2, x: 1, w: 3, z: 3} # c\nn: 0\n"),
    ("with(.a; select(.x == 1) | [.z = 1])", "a: {y: 2, x: 1, z: 1} # c\nn: 0\n"),
    ("with(.a; .new | [.z = 1])", "a: {y: 2, x: 1, new: {z: 1}} # c\nn: 0\n"),
    ("with(.a; .y as $v | [.z = $v])", "a: {y: 2, x: 1, z: 2} # c\nn: 0\n"),
    ("with(.a[]; (. = 7) // 1)", "a: {y: 7, x: 7} # c\nn: 0\n"),
    ("with(.a.x; (. = null) // 3)", "a: {y: 2, x: null} # c\nn: 0\n"),
    ("with(.a.x; (. = false) == false)", "a: {y: 2, x: false} # c\nn: 0\n"),
    ("with(.q; [.z = 1])", "a: {y: 2, x: 1} # c\nn: 0\nq:\n  z: 1\n"),
    (".a |= (.x = 7, [.z = 1])", "a: {y: 2, x: 7, z: 1} # c\nn: 0\n"),
];

#[test]
fn test_with_applies_such_a_write_wherever_the_body_does_10049() -> Result<()> {
    check(DOC, PLACES)?;
    check(
        "b: &k {x: 1}\na: *k\n",
        &[
            ("with(.a; [.x = 7])", "b: &k {x: 7}\na: *k\n"),
            ("with(.a; (.x += 1) == 1)", "b: &k {x: 2}\na: *k\n"),
        ],
    )
}

/// yq never runs the right side of `//` when the left is truthy, creates no key under `!=`, and
/// fails for a write that raises.
#[test]
fn test_with_leaves_what_yq_leaves_10049() -> Result<()> {
    let same = "a: {y: 2, x: 1} # c\nn: 0\n";
    check(
        DOC,
        &[
            ("with(.a; . // (.z = 1))", same),
            ("with(.a; 1 // (.z = 1))", same),
            ("with(.a; (.z = 1) != 1)", same),
            ("with(.a; [.x, 1])", same),
        ],
    )?;
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr("with(.a; [.x = error(\"e\")])", DOC, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert!(stderr.contains("Error: e"), "{stderr}");
    Ok(())
}
