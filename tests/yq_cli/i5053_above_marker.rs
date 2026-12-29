//! #5053: a comment block directly above a `---` or `...` marker.
//!
//! The marker is a dedent to column 0. An indented block is the foot of the node above it, whatever
//! its column, and a block at column 0 is the document's. A later block of a run that changes column
//! is the foot of the key that holds the block at its column.
//!
//! Every expected output was captured live from pinned `yq` v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(doc, expected of `.` and `-P .`, expected of `.w = 9`)`; a sequence document is written at `.[0]`.
#[rustfmt::skip]
const ROUTE_ROWS: &[(&str, &str, &str)] = &[
    // A commented-out field at the end of a Kubernetes document.
    ("kind: A\nspec:\n  containers:\n    - name: x\n      image: y\n      # resources:\n      #   limits: 1\n---\nkind: B\n", "kind: A\nspec:\n  containers:\n    - name: x\n      image: y\n      # resources:\n      #   limits: 1\n---\nkind: B\n", "kind: A\nspec:\n  containers:\n    - name: x\n      image: y\n      # resources:\n      #   limits: 1\nw: 9\n---\nkind: B\nw: 9\n"),
    ("kind: A\nspec:\n  ports:\n    - port: 80\n  # type: NodePort\n---\nkind: B\n", "kind: A\nspec:\n  ports:\n    - port: 80\n      # type: NodePort\n---\nkind: B\n", "kind: A\nspec:\n  ports:\n    - port: 80\n      # type: NodePort\nw: 9\n---\nkind: B\nw: 9\n"),
    // Below a sequence at its key's column, the block is the document's.
    ("a:\n- x\n# c\n---\nq: 1\n", "a:\n  - x\n# c\n---\nq: 1\n", "a:\n  - x\nw: 9\n# c\n---\nq: 1\nw: 9\n"),
    ("a:\n- n: 1\n  m: 2\n# c\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\n# c\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\nw: 9\n# c\n---\nq: 1\nw: 9\n"),
    ("a:\n- n: 1\n  m: 2\n# c\n...\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\n# c\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\nw: 9\n# c\n---\nq: 1\nw: 9\n"),
    // Any indented column: deeper than the block, between two blocks, at an outer block's.
    ("a:\n  k: 1\n    # c\n---\nq: 1\n", "a:\n  k: 1\n  # c\n---\nq: 1\n", "a:\n  k: 1\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("a:\n  - x\n    # c\n---\nq: 1\n", "a:\n  - x\n  # c\n---\nq: 1\n", "a:\n  - x\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("p:\n  a:\n    k: 1\n  # c\n---\nq: 1\n", "p:\n  a:\n    k: 1\n    # c\n---\nq: 1\n", "p:\n  a:\n    k: 1\n    # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("p:\n  a:\n    k: 1\n # c\n---\nq: 1\n", "p:\n  a:\n    k: 1\n    # c\n---\nq: 1\n", "p:\n  a:\n    k: 1\n    # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("p:\n  a:\n    - x\n    # c\n---\nq: 1\n", "p:\n  a:\n    - x\n    # c\n---\nq: 1\n", "p:\n  a:\n    - x\n    # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("a:\n  - n: 1\n    w:\n      q: 2\n    # c\n...\n---\nq: 1\n", "a:\n  - n: 1\n    w:\n      q: 2\n      # c\n---\nq: 1\n", "a:\n  - n: 1\n    w:\n      q: 2\n      # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("  a: 1\n  # c\n---\nq: 1\n", "a: 1\n# c\n---\nq: 1\n", "a: 1\n# c\n\nw: 9\n---\nq: 1\nw: 9\n"),
    // Values: none, a flow collection, an alias, a quoted scalar, a trailing comment, a block scalar.
    ("p:\n  a:\n    # c\n---\nq: 1\n", "p:\n  a:\n  # c\n---\nq: 1\n", "p:\n  a:\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("p:\n  a: {}\n    # c\n---\nq: 1\n", "p:\n  a: {}\n  # c\n---\nq: 1\n", "p:\n  a: {}\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("b: &x 1\na:\n  - *x\n    # c\n---\nq: 1\n", "b: &x 1\na:\n  - *x\n  # c\n---\nq: 1\n", "b: &x 1\na:\n  - *x\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("p:\n  a: \"1\"\n    # c\n---\nq: 1\n", "p:\n  a: \"1\"\n  # c\n---\nq: 1\n", "p:\n  a: \"1\"\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("p:\n  a: 1 # t\n    # c\n---\nq: 1\n", "p:\n  a: 1 # t\n  # c\n---\nq: 1\n", "p:\n  a: 1 # t\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("a:\n  - r: |\n      t\n  # c\n---\nq: 1\n", "a:\n  - r: |\n      t\n    # c\n---\nq: 1\n", "a:\n  - r: |\n      t\n    # c\nw: 9\n---\nq: 1\nw: 9\n"),
    // A blank line above the block, and blocks that a blank line splits below it.
    ("a:\n  - x\n\n  # c\n---\nq: 1\n", "a:\n  - x\n  # c\n---\nq: 1\n", "a:\n  - x\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("a:\n  k: 1\n\n  # c\n\n  # d\n---\nq: 1\n", "a:\n  k: 1\n  # c\n\n  # d\n---\nq: 1\n", "a:\n  k: 1\n  # c\n\n  # d\nw: 9\n---\nq: 1\nw: 9\n"),
    ("a:\n  - n: 1\n    m: 2\n\n    # c\n\n  # d\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\n    # c\n# d\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\n    # c\n# d\n\nw: 9\n---\nq: 1\nw: 9\n"),
    // A run whose lines change column.
    ("a:\n  - n: 1\n    m: 2\n    # c\n  # d\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\n    # c\n# d\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\n    # c\n# d\n\nw: 9\n---\nq: 1\nw: 9\n"),
    ("a:\n- n: 1\n  m: 2\n  # c\n# d\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\n    # c\n# d\n---\nq: 1\n", "a:\n  - n: 1\n    m: 2\n    # c\nw: 9\n# d\n---\nq: 1\nw: 9\n"),
    ("p:\n  a:\n    k: 1\n    # c\n  # d\n---\nq: 1\n", "p:\n  a:\n    k: 1\n    # c\n  # d\n---\nq: 1\n", "p:\n  a:\n    k: 1\n    # c\n  # d\nw: 9\n---\nq: 1\nw: 9\n"),
    ("a:\n  k: 1\n    # c\n  # d\n---\nq: 1\n", "a:\n  k: 1\n  # c\n  # d\n---\nq: 1\n", "a:\n  k: 1\n  # c\n  # d\nw: 9\n---\nq: 1\nw: 9\n"),
    // A later document, and the end of the stream after the marker.
    ("m: 1\n---\na:\n  - x\n    # c\n---\nq: 1\n", "m: 1\n---\na:\n  - x\n  # c\n---\nq: 1\n", "m: 1\nw: 9\n---\na:\n  - x\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("a:\n  - x\n    # c\n---\n", "a:\n  - x\n  # c\n---\n\n", "a:\n  - x\n  # c\nw: 9\n---\nw: 9\n"),
    // Controls: column 0, a top-level mapping, and a blank line below the block.
    ("a:\n  k: 1\n# c\n---\nq: 1\n", "a:\n  k: 1\n# c\n---\nq: 1\n", "a:\n  k: 1\nw: 9\n# c\n---\nq: 1\nw: 9\n"),
    ("a: 1\n  # c\n---\nq: 1\n", "a: 1\n# c\n---\nq: 1\n", "a: 1\nw: 9\n# c\n---\nq: 1\nw: 9\n"),
    ("a:\n  k: 1\n    # c\n\n---\nq: 1\n", "a:\n  k: 1\n  # c\n---\nq: 1\n", "a:\n  k: 1\n  # c\nw: 9\n---\nq: 1\nw: 9\n"),
    ("- 1\n  # c\n---\n- 2\n", "- 1\n# c\n---\n- 2\n", "- 9\n# c\n---\n- 9\n"),
];

/// `(doc, expected of `.`, expected of `-P .`)`: an item of node properties alone takes no foot, and the
/// comment stays below it. `-P` prints an empty `!!str` item as `""`.
#[rustfmt::skip]
const PROPERTY_ROWS: &[(&str, &str, &str)] = &[
    ("k:\n  - 1\n  - !!str\n    # c\n---\nz: 1\n", "k:\n  - 1\n  - !!str\n# c\n---\nz: 1\n", "k:\n  - 1\n  - \"\"\n# c\n---\nz: 1\n"),
    ("k:\n  - 1\n  - !!str\n  # c\n---\nz: 1\n", "k:\n  - 1\n  - !!str\n# c\n---\nz: 1\n", "k:\n  - 1\n  - \"\"\n# c\n---\nz: 1\n"),
    ("k:\n  - 1\n  - &a\n\n    # c\n\n---\nz: 1\n", "k:\n  - 1\n  - &a\n# c\n---\nz: 1\n", "k:\n  - 1\n  - &a\n# c\n---\nz: 1\n"),
    ("k:\n  - - 1\n    - !!str\n    # c\n---\nz: 1\n", "k:\n  - - 1\n    - !!str\n# c\n---\nz: 1\n", "k:\n  - - 1\n    - \"\"\n# c\n---\nz: 1\n"),
];

/// `(doc, filter, expected of `-o=json -I=0`)`.
#[rustfmt::skip]
const GETTER_ROWS: &[(&str, &str, &str)] = &[
    ("a:\n  - x\n    # c\n---\nq: 1\n", "select(di == 0) | [foot_comment, (.a | key | foot_comment), (.a[0] | foot_comment)]", "[\"\",\"\",\"c\"]\n[]\n"),
    ("a:\n- x\n# c\n---\nq: 1\n", "select(di == 0) | [foot_comment, (.a | key | foot_comment), (.a[0] | foot_comment)]", "[\"c\",\"\",\"\"]\n[]\n"),
    ("  a: 1\n  # c\n---\nq: 1\n", "select(di == 0) | [foot_comment, (.a | key | foot_comment)]", "[\"\",\"c\"]\n[]\n"),
    ("p:\n  a:\n    k: 1\n  # c\n---\nq: 1\n", "select(di == 0) | [foot_comment, (.p.a | key | foot_comment), (.p.a.k | key | foot_comment)]", "[\"\",\"\",\"c\"]\n[]\n"),
    ("a:\n  - n: 1\n    # c\n  # d\n---\nq: 1\n", "select(di == 0) | [foot_comment, (.a | key | foot_comment), (.a[0].n | key | foot_comment)]", "[\"\",\"d\",\"c\"]\n[]\n"),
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
fn block_above_a_marker_is_placed_as_yq_places_it_5053() -> Result<()> {
    for &(doc, expected, expected_write) in ROUTE_ROWS {
        check(doc, ".", &[], expected)?;
        check(doc, ".", &["-P"], expected)?;
        let write = if doc.starts_with('-') {
            ".[0] = 9"
        } else {
            ".w = 9"
        };
        check(doc, write, &[], expected_write)?;
    }
    Ok(())
}

#[test]
fn block_above_a_marker_after_a_property_only_item_5053() -> Result<()> {
    for &(doc, expected, expected_pretty) in PROPERTY_ROWS {
        check(doc, ".", &[], expected)?;
        check(doc, ".", &["-P"], expected_pretty)?;
    }
    Ok(())
}

#[test]
fn block_above_a_marker_getters_5053() -> Result<()> {
    for &(doc, filter, expected) in GETTER_ROWS {
        check(doc, filter, &["-o=json", "-I=0"], expected)?;
    }
    Ok(())
}
