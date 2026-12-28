//! #5053: a comment block that a blank line splits from the next one, after a sequence item and at
//! no closing mapping's column, is the foot of the next item's first key or scalar.
//!
//! Every expected output was captured live from pinned `yq` v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(doc, expected of `.` and `-P .`, expected of `.w = 9`)`.
#[rustfmt::skip]
const ROUTE_ROWS: &[(&str, &str, &str)] = &[
    // The issue's shape, in LF and CRLF, and with a blank line above the item.
    ("s:\n  - run: x\n  # A\n\n  # B\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\nw: 9\n"),
    ("s:\r\n  - run: x\r\n  # A\r\n  # B\r\n  - b: 1\r\n    c: 2\r\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n  # A\n\n  # B\n\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\nw: 9\n"),
    ("s:\n  - run: |\n      x\n  # A\n\n  # B\n  - b: 1\n    c: 2\n", "s:\n  - run: |\n      x\n  # B\n  - b: 1\n    # A\n\n    c: 2\n", "s:\n  - run: |\n      x\n  # B\n  - b: 1\n    # A\n\n    c: 2\nw: 9\n"),
    ("s:\r\n  - run: |\r\n      x\r\n  # A\r\n  # B\r\n  - b: 1\r\n    c: 2\r\n", "s:\n  - run: |\n      x\n  # B\n  - b: 1\n    # A\n\n    c: 2\n", "s:\n  - run: |\n      x\n  # B\n  - b: 1\n    # A\n\n    c: 2\nw: 9\n"),
    // A commented-out step between two steps.
    ("steps:\n  - uses: a\n    with:\n      k: 1\n  # - uses: z\n  #   with: 1\n\n  # Next step\n  - uses: b\n    with:\n      j: 2\n", "steps:\n  - uses: a\n    with:\n      k: 1\n  # Next step\n  - uses: b\n    # - uses: z\n    #   with: 1\n\n    with:\n      j: 2\n", "steps:\n  - uses: a\n    with:\n      k: 1\n  # Next step\n  - uses: b\n    # - uses: z\n    #   with: 1\n\n    with:\n      j: 2\nw: 9\n"),
    // Sequences at the key's column, nested, and in a second document.
    ("s:\n- run: x\n# A\n\n# B\n- b: 1\nz: 1\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\nz: 1\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\nz: 1\nw: 9\n"),
    ("s:\n  - r:\n      - 1\n  # A\n\n  # B\n  - b: 1\n", "s:\n  - r:\n      - 1\n  # B\n  - b: 1\n    # A\n", "s:\n  - r:\n      - 1\n  # B\n  - b: 1\n    # A\nw: 9\n"),
    ("s:\n  - - x\n  # A\n\n  # B\n  - b: 1\n", "s:\n  - - x\n  # B\n  - b: 1\n    # A\n", "s:\n  - - x\n  # B\n  - b: 1\n    # A\nw: 9\n"),
    ("q: 1\n---\ns:\n  - run: x\n  # A\n\n  # B\n  - b: 1\n    c: 2\n", "q: 1\n---\ns:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\n", "q: 1\nw: 9\n---\ns:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\nw: 9\n"),
    // Other columns: no block sits at a closing mapping.
    ("s:\n  - run: x\n# A\n\n# B\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n  # A\n\n# B\n\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n# A\n\n  # B\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\n", "s:\n  - run: x\n  # B\n  - b: 1\n    # A\n\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n   # A\n\n     # B\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n\n    c: 2\nw: 9\n"),
    // Longer runs: the last blocks at the item's column head it, every other one is a foot.
    ("s:\n  - run: x\n  # A\n\n  # B\n\n  # C\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  # B\n\n  # C\n  - b: 1\n    # A\n\n    c: 2\n", "s:\n  - run: x\n  # B\n\n  # C\n  - b: 1\n    # A\n\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n  # A\n\n# B\n\n  # C\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  # C\n  - b: 1\n    # A\n    # B\n\n    c: 2\n", "s:\n  - run: x\n  # C\n  - b: 1\n    # A\n    # B\n\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n  # A\n\n  # B\n\n# C\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n\n    # C\n\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n\n    # C\n\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n  # A\n\n  # B\n# C\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n    # C\n\n    c: 2\n", "s:\n  - run: x\n  - b: 1\n    # A\n    # B\n    # C\n\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n  # A\n\n  # B\n\n# C\n\n  # D\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n  # D\n  - b: 1\n    # A\n    # B\n\n    # C\n\n    c: 2\n", "s:\n  - run: x\n  # D\n  - b: 1\n    # A\n    # B\n\n    # C\n\n    c: 2\nw: 9\n"),
    // The item's value: a scalar, a nested sequence, a block scalar, an alias, an explicit key.
    ("q: &a 1\ns:\n  - run: x\n  # A\n\n  # B\n  - y\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - y\n  # A\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - y\n  # A\nw: 9\n"),
    ("q: &a 1\ns:\n  - run: x\n  # A\n\n  # B\n  - - y\n  - 2\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - - y\n    # A\n  - 2\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - - y\n    # A\n  - 2\nw: 9\n"),
    ("q: &a 1\ns:\n  - run: x\n  # A\n\n  # B\n  - |\n    t\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - |\n    t\n  # A\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - |\n    t\n  # A\nw: 9\n"),
    ("q: &a 1\ns:\n  - run: x\n  # A\n\n  # B\n  - *a\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - *a\n  # A\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - *a\n  # A\nw: 9\n"),
    ("q: &a 1\ns:\n  - run: x\n  # A\n\n  # B\n  - &b y\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - &b y\n  # A\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - &b y\n  # A\nw: 9\n"),
    ("q: &a 1\ns:\n  - run: x\n  # A\n\n  # B\n  - ? k\n    : v\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - k: v\n    # A\n", "q: &a 1\ns:\n  - run: x\n  # B\n  - k: v\n    # A\nw: 9\n"),
    // Controls: a block at a closing mapping's column, a key after the sequence.
    ("s:\n  - run: x\n# A\n\n    # B\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n    # A\n    # B\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n    # A\n    # B\n  - b: 1\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n    # A\n\n  # B\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n    # A\n  # B\n  - b: 1\n    c: 2\n", "s:\n  - run: x\n    # A\n  # B\n  - b: 1\n    c: 2\nw: 9\n"),
    ("s:\n  - run: x\n  # A\n\n  # B\nz: 1\n", "s:\n  - run: x\n# A\n# B\n\nz: 1\n", "s:\n  - run: x\n# A\n# B\n\nz: 1\nw: 9\n"),
];

/// `(doc, filter, expected of `-o=json -I=0`)`.
#[rustfmt::skip]
const GETTER_ROWS: &[(&str, &str, &str)] = &[
    ("s:\n  - run: x\n  # A\n\n  # B\n  - b: 1\n    c: 2\n", "[(.s[0].run | key | foot_comment), (.s[1] | head_comment), (.s[1].b | key | foot_comment)]", "[\"\",\"B\",\"A\"]\n"),
    ("s:\n  - run: x\n  # A\n\n# B\n\n  - b: 1\n    c: 2\n", "[(.s[0].run | key | foot_comment), (.s[1] | head_comment), (.s[1].b | key | foot_comment)]", "[\"\",\"\",\"A\\nB\\n\"]\n"),
    ("s:\n  - run: x\n  # A\n\n# B\n\n  # C\n  - b: 1\n    c: 2\n", "[(.s[0].run | key | foot_comment), (.s[1] | head_comment), (.s[1].b | key | foot_comment)]", "[\"\",\"C\",\"A\\nB\\n\"]\n"),
    ("s:\n  - run: x\n  # A\n\n  # B\n\n# C\n  - b: 1\n    c: 2\n", "[(.s[0].run | key | foot_comment), (.s[1] | head_comment), (.s[1].b | key | foot_comment)]", "[\"\",\"\",\"A\\nB\\n\\nC\"]\n"),
];

/// The document of [`FILTER_ROWS`].
const FILTER_DOC: &str = "s:\n  - run: x\n  # A\n\n  # B\n  - b: 1\n    c: 2\n";

/// `(filter, expected)` over [`FILTER_DOC`].
#[rustfmt::skip]
const FILTER_ROWS: &[(&str, &str)] = &[
    (".s", "- run: x\n# B\n- b: 1\n  # A\n\n  c: 2\n"),
    (".s[1]", "# B\nb: 1\n# A\n\nc: 2\n"),
    (".s[0].run = 3", "s:\n  - run: 3\n  # B\n  - b: 1\n    # A\n\n    c: 2\n"),
    ("del(.s[0])", "s:\n  # B\n  - b: 1\n    # A\n\n    c: 2\n"),
];

fn check(doc: &str, filter: &str, flags: &[&str], expected: &str) -> Result<()> {
    let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
    assert_eq!(
        (stdout.as_str(), code),
        (expected, 0),
        "{doc:?} {filter} {flags:?}"
    );
    Ok(())
}

#[test]
fn split_block_after_an_item_is_the_next_items_foot_5053() -> Result<()> {
    for &(doc, expected, expected_write) in ROUTE_ROWS {
        check(doc, ".", &[], expected)?;
        check(doc, ".", &["-P"], expected)?;
        check(doc, ".w = 9", &[], expected_write)?;
    }
    Ok(())
}

#[test]
fn split_block_after_an_item_getters_and_filters_5053() -> Result<()> {
    for &(doc, filter, expected) in GETTER_ROWS {
        check(doc, filter, &["-o=json", "-I=0"], expected)?;
    }
    for &(filter, expected) in FILTER_ROWS {
        check(FILTER_DOC, filter, &[], expected)?;
    }
    Ok(())
}
