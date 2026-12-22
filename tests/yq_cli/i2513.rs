//! #2513: when a write expands a merge key (`<<: *base`), the expansion used to copy the merge
//! source's nested `&anchor` declarations next to the originals, so every later `*y` bound to the
//! copy. The merged-in fields carry no declaration of their own; since #8721, foldable alias
//! merges keep `!!merge <<: *d` directly as yq does, while expanded merges (`explode(.item)`,
//! inline sources, sibling sources, mixed alias/inline sequences) keep the non-redeclaration rule.

use anyhow::Result;

use crate::run_yq_stdin;

/// (document, filter, expected output).
const ROWS: &[(&str, &str, &str)] = &[
    // The issue's repro, with a later reference to the anchor (now folded as in yq, #8721).
    (
        "default: &d\n  a: &y 1\nitem:\n  <<: *d\n  b: 2\nz: *y\n",
        ".item.b = 3",
        "default: &d\n  a: &y 1\nitem:\n  !!merge <<: *d\n  b: 3\nz: *y\n",
    ),
    // When `item` is exploded, the expanded `a: 1` still does not re-declare `&y`.
    (
        "default: &d\n  a: &y 1\nitem:\n  <<: *d\n  b: 2\nz: *y\n",
        "explode(.item)",
        "default: &d\n  a: &y 1\nitem:\n  a: 1\n  b: 2\nz: *y\n",
    ),
    // A container under the source's anchor, and an anchor inside it.
    (
        "default: &d\n  a: &y {k: &w 1}\nitem:\n  <<: *d\n  b: 2\nz: *y\nq: *w\n",
        ".z = 5",
        "default: &d\n  a: &y {k: &w 1}\nitem:\n  !!merge <<: *d\n  b: 2\nz: 5\nq: *w\n",
    ),
    // The merging mapping keeps its own anchor.
    (
        "default: &d\n  a: &y 1\nitem: &i\n  <<: *d\n  b: 2\nj: *i\n",
        ".z = 5",
        "default: &d\n  a: &y 1\nitem: &i\n  !!merge <<: *d\n  b: 2\nj: *i\nz: 5\n",
    ),
    // An inline source is written nowhere else, so it keeps its declaration.
    (
        "item:\n  <<: {a: &y 1}\n  b: 2\nz: *y\n",
        ".item.b = 3",
        "item:\n  a: &y 1\n  b: 3\nz: *y\n",
    ),
    // A source that is a sibling inside the merging mapping is written there too (#9545 folds it).
    (
        "item:\n  x: &d {a: &y 1}\n  <<: *d\n  b: 2\nz: *y\n",
        ".item.b = 3",
        "item:\n  x: &d {a: &y 1}\n  !!merge <<: *d\n  b: 3\nz: *y\n",
    ),
    // A `<<` sequence mixing an alias source (copied) with an inline one (kept).
    (
        "e: &e {m: &y 7}\nitem:\n  <<: [*e, {c: &w 2}]\n  b: 2\nz: *y\nq: *w\n",
        ".item.b = 3",
        "e: &e {m: &y 7}\nitem:\n  c: &w 2\n  m: 7\n  b: 3\nz: *y\nq: *w\n",
    ),
];

#[test]
fn test_merged_in_fields_do_not_redeclare_the_sources_anchors_2513() -> Result<()> {
    for (doc, filter, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {doc:?}"
        );
    }
    Ok(())
}
