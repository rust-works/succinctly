//! #9041: a copy onto a sequence item takes the head comment of the item it copies, as yq does
//! (`.a[0] = .a[1]` moves `# two` above the first item). The head above a mapping value is its
//! key's, which a copy does not take, and a source with no head leaves the target's. Every
//! expected output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

/// Scalar items, and sources that are mapping values or literals.
const SCALARS: &str = "a:\n  # one\n  - x # lx\n  - 2\n  # three\n  - 3\nb: y # by\n# hb\nh: z\n";

/// Mapping items, a flow sequence and a second sequence.
const MAPPINGS: &str = "a:\n  # one\n  - k: 1\n  # foot\n  - k: 2\nf: [1, 2]\nz:\n  - 9\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9041_a_copied_scalar_items_brings_its_head_comment() -> Result<()> {
    check(
        SCALARS,
        &[
            (".a[0] = .a[1]", "a:\n  # one\n  - 2 # lx\n  - 2\n  # three\n  - 3\nb: y # by\n# hb\nh: z\n"),
            (".a[1] = .a[0]", "a:\n  # one\n  - x # lx\n  # one\n  - x # lx\n  # three\n  - 3\nb: y # by\n# hb\nh: z\n"),
            (".a[0] = .b", "a:\n  # one\n  - y # by\n  - 2\n  # three\n  - 3\nb: y # by\n# hb\nh: z\n"),
            (".a[1] = .b", "a:\n  # one\n  - x # lx\n  - y # by\n  # three\n  - 3\nb: y # by\n# hb\nh: z\n"),
            (".a[0] = .h", "a:\n  # one\n  - z # lx\n  - 2\n  # three\n  - 3\nb: y # by\n# hb\nh: z\n"),
            (".a[2] = .a[0]", "a:\n  # one\n  - x # lx\n  - 2\n  # one\n  - x # lx\nb: y # by\n# hb\nh: z\n"),
            (".a[0] = .a[2]", "a:\n  # three\n  - 3 # lx\n  - 2\n  # three\n  - 3\nb: y # by\n# hb\nh: z\n"),
            (".a[0] = 5", "a:\n  # one\n  - 5 # lx\n  - 2\n  # three\n  - 3\nb: y # by\n# hb\nh: z\n"),
            (".a[3] = .a[0]", "a:\n  # one\n  - x # lx\n  - 2\n  # three\n  - 3\n  # one\n  - x # lx\nb: y # by\n# hb\nh: z\n"),
            (".a[0] = .a[1] | .a[1] = 7", "a:\n  # one\n  - 2 # lx\n  - 7\n  # three\n  - 3\nb: y # by\n# hb\nh: z\n"),
        ],
    )
}

#[test]
fn test_9041_a_copied_mapping_items_brings_its_head_comment() -> Result<()> {
    check(
        MAPPINGS,
        &[
            (".a[0] = .a[1]", "a:\n  # foot\n  - k: 2\n  # foot\n  - k: 2\nf: [1, 2]\nz:\n  - 9\n"),
            (".a[1] = .a[0]", "a:\n  # one\n  - k: 1\n  # one\n  - k: 1\nf: [1, 2]\nz:\n  - 9\n"),
            (".z[0] = .a[1]", "a:\n  # one\n  - k: 1\n  # foot\n  - k: 2\nf: [1, 2]\nz:\n  # foot\n  - k: 2\n"),
            (".f[0] = .a[0].k", "a:\n  # one\n  - k: 1\n  # foot\n  - k: 2\nf: [1, 2]\nz:\n  - 9\n"),
            (".f[1] = .a[1]", "a:\n  # one\n  - k: 1\n  # foot\n  - k: 2\nf: [1,\n  # foot\n  {k: 2}]\nz:\n  - 9\n"),
            (".a[0] = (.a[1], .z[0])", "a:\n  # foot\n  - 9\n  # foot\n  - k: 2\nf: [1, 2]\nz:\n  - 9\n"),
            (".a[0].k = .a[1].k", "a:\n  # one\n  - k: 2\n  # foot\n  - k: 2\nf: [1, 2]\nz:\n  - 9\n"),
            (".z[1] = .a[0]", "a:\n  # one\n  - k: 1\n  # foot\n  - k: 2\nf: [1, 2]\nz:\n  - 9\n  # one\n  - k: 1\n"),
        ],
    )
}

fn check_docs(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter} over {doc:?}");
        assert_eq!(out, want, "{filter} over {doc:?}");
    }
    Ok(())
}

/// The foot comment goes with a copied item too, and a target keeps its own when the source has
/// none. A mapping value's foot is its key's and stays.
#[test]
fn test_9041_a_copied_item_brings_its_foot_comment() -> Result<()> {
    check_docs(&[
        (
            "a:\n  - x\n  # fx\n\n  - y\nb: 1\n",
            ".a[1] = .a[0]",
            "a:\n  - x\n  # fx\n\n  - x\n  # fx\nb: 1\n",
        ),
        (
            "a:\n  - x\n  - y\n  # tf\n",
            ".a[0] = .a[1]",
            "a:\n  - y\n  # tf\n\n  - y\n  # tf\n",
        ),
        (
            "a:\n  - x\n  # fx\n  - y\n  # fy\n",
            ".a[1] = .a[0]",
            "a:\n  - x\n  # fx\n  - x\n  # fy\n",
        ),
        (
            "a:\n  - x\n  - y\n  # fy\n",
            ".a[1] = .a[0]",
            "a:\n  - x\n  - x\n  # fy\n",
        ),
        (
            "a:\n  - k: x\n    # fk\n  - y\n",
            ".a[1] = .a[0]",
            "a:\n  - k: x\n    # fk\n  - k: x\n    # fk\n",
        ),
        (
            "a:\n  - x\n  # fx\n\n  - y\n",
            ".a[1] = (.a[0], .a[0])",
            "a:\n  - x\n  # fx\n\n  - x\n  # fx\n",
        ),
        (
            "a:\n  - x\n  - y\nb: z\n# fb\nc: 1\n",
            ".a[1] = .b",
            "a:\n  - x\n  - z\nb: z\n# fb\nc: 1\n",
        ),
    ])
}

/// The lines between a key and a value deferred below it are the value's own: a copy takes them
/// above a scalar or flow item, inside a block item, and as a mapping value's own deferred head.
#[test]
fn test_9041_a_copied_mapping_value_brings_its_deferred_head() -> Result<()> {
    check_docs(&[
        (
            "a:\n  # one\n  - x\n  - y\nb:\n  # hv\n  [1]\n",
            ".a[1] = .b",
            "a:\n  # one\n  - x\n  # hv\n  - [1]\nb: [\n  # hv\n  1]\n",
        ),
        (
            "a:\n  # one\n  - x\n  - y\nb:\n  # hv\n  - 1\n",
            ".a[1] = .b",
            "a:\n  # one\n  - x\n  - # hv\n    - 1\nb:\n  # hv\n  - 1\n",
        ),
        (
            "a:\n  - x\n  - y\nb:\n  # hv\n  q\n",
            ".a[1] = .b",
            "a:\n  - x\n  # hv\n  - q\nb: q\n# hv\n",
        ),
        (
            "a:\n  - x\n  - y\nb:\n  # hv\n  k: 1\n",
            ".a[1] = .b",
            "a:\n  - x\n  - # hv\n    k: 1\nb:\n  # hv\n  k: 1\n",
        ),
        (
            "a:\n  - x\n  - y\nb:\n  # hv\n  [1]\n",
            ".a[0] = .b",
            "a:\n  # hv\n  - [1]\n  - y\nb: [\n  # hv\n  1]\n",
        ),
        (
            "a: 1\nb:\n  # hv\n  q\n",
            ".a = .b",
            "a: q\n# hv\nb: q\n# hv\n",
        ),
        (
            "a: 1\nb:\n  # hv\n  k: 1\n",
            ".a = .b",
            "a:\n  # hv\n  k: 1\nb:\n  # hv\n  k: 1\n",
        ),
        (
            "a: 1\nb:\n  # hv\n  - 1\n",
            ".a = .b",
            "a:\n  # hv\n  - 1\nb:\n  # hv\n  - 1\n",
        ),
        (
            "a: 1\nb:\n  # hv\n  {k: 1}\n",
            ".a = .b",
            "a: {\n  # hv\n  k: 1}\nb: {\n  # hv\n  k: 1}\n",
        ),
        (
            "a: 1\nb:\n  # hv\n  [1]\n",
            ".a = .b",
            "a: [\n  # hv\n  1]\nb: [\n  # hv\n  1]\n",
        ),
        (
            "a:\n  # ha\n  [0]\nb: [1]\n",
            ".a = .b",
            "a: [\n  # ha\n  1]\nb: [1]\n",
        ),
        (
            "a:\n  # ha\n  - 0\nb:\n  # hb\n  - 1\n",
            ".a = .b",
            "a:\n  # hb\n  - 1\nb:\n  # hb\n  - 1\n",
        ),
    ])
}
