//! #2796: `foot_comment =` and `comments =` on a block mapping or sequence that is a sequence item or
//! ends the collection around it. Every output is captured from yq v4.53.3, which reads each of them
//! back.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

/// The foot of an item goes below the next item's line, above the entries of a block one, or after a
/// blank line at the end of the document.
#[test]
#[rustfmt::skip]
fn a_foot_on_a_block_sequence_item_2796() -> Result<()> {
    check(&[], &[
        ("- k: 1\n- 2\n- 3\n", ".[0] foot_comment = \"x\"", "- k: 1\n- 2\n# x\n\n- 3\n"),
        ("- k: 1\n- 2\n- 3\n", ".[0] comments = \"x\"", "# x\n- k: 1\n- 2 # x\n# x\n\n- 3\n"),
        ("a:\n  - k: 1\n    l: 2\n  - j: 2\n  - 3\nb: 3\n", ".a[0] foot_comment = \"x\"", "a:\n  - k: 1\n    l: 2\n  -\n  # x\n    j: 2\n  - 3\nb: 3\n"),
        ("a:\n  - k: 1\n  - j: 2\nb: 3\n", ".a[0] comments = \"x\"", "a:\n  # x\n  - k: 1\n  - # x\n  # x\n    j: 2\nb: 3\n"),
        ("a:\n  - - 1\n  - &q\n    j: 2 # l\n", ".a[0] foot_comment = \"x\"", "a:\n  - - 1\n  - &q\n  # x\n    j: 2 # l\n"),
        ("a:\n  - k: 1\n  - # l\n    j: 2\n", ".a[0] comments = \"x\"", "a:\n  # x\n  - k: 1\n  - # x\n  # x\n    # l\n    j: 2\n"),
        ("a:\n  - k: 1\n  - 2 # l\nb: 3\n", ".a[0] foot_comment = \"x\\ny\"", "a:\n  - k: 1\n  - 2 # l\n  # x\n  # y\nb: 3\n"),
        ("z: &z 1\na:\n  - k: 1\n  - *z\nb: 3\n", ".a[0] foot_comment = \"x\"", "z: &z 1\na:\n  - k: 1\n  - *z\n  # x\nb: 3\n"),
        ("- 0\n- k: 1\n", ".[1] foot_comment = \"x\"", "- 0\n- k: 1\n\n# x\n"),
        ("- 0\n- k: 1\n", ".[1] comments = \"x\"", "- 0\n# x\n- k: 1\n\n# x\n"),
        ("- k: 1\n---\n- 2\n", ".[0] foot_comment = \"x\"", "- k: 1\n\n# x\n---\n- 2\n# x\n"),
        ("a:\n  - k: 1\n  - {j: 2}\n", ".a[0] foot_comment = \"x\" | .a[1] = 5", "a:\n  - k: 1\n  - 5\n  # x\n"),
    ])?;
    check(&["-P"], &[
        ("- {k: 1}\n- {j: 2}\n- 3\n", ".[0] comments = \"x\"", "# x\n- k: 1\n- # x\n# x\n  j: 2\n- 3\n"),
    ])
}

/// The foot of the last entry goes below the line after the collections it ends.
#[test]
#[rustfmt::skip]
fn a_foot_on_a_block_collection_that_ends_the_one_around_it_2796() -> Result<()> {
    check(&[], &[
        ("a:\n  - 0\n  - k: 1\nb: 3\nc: 4\n", ".a[1] foot_comment = \"x\"", "a:\n  - 0\n  - k: 1\nb: 3\n# x\n\nc: 4\n"),
        ("a:\n  - k: 1\nb:\n  c: 3\n", ".a[0] comments = \"x\"", "a:\n  # x\n  - k: 1\nb: # x\n# x\n  c: 3\n"),
        ("p:\n  a:\n    k: 1\nq: 2\nr: 3\n", ".p.a foot_comment = \"x\"", "p:\n  a:\n    k: 1\nq: 2\n# x\n\nr: 3\n"),
        ("p:\n  a:\n    k: 1\nq: 2\nr: 3\n", ".p.a comments = \"x\"", "p:\n  a:\n    # x\n    k: 1\nq: 2 # x\n# x\n\nr: 3\n"),
        ("p:\n  a:\n    k: 1\nq:\n  - 2\n", ".p.a foot_comment = \"x\"", "p:\n  a:\n    k: 1\nq:\n# x\n  - 2\n"),
        ("p:\n  a:\n    k: 1\n# f\n\n# h\nq: 2 # l\nr: 3\n", ".p.a foot_comment = \"x\"", "p:\n  a:\n    k: 1\n# f\n\n# h\nq: 2 # l\n# x\n\nr: 3\n"),
        ("p:\n  o: 0\n  a:\n    k: 1\n", ".p.a foot_comment = \"x\"", "p:\n  o: 0\n  a:\n    k: 1\n\n# x\n"),
        ("p:\n  o: 0\n  a:\n    k: 1\n", ".p.a comments = \"x\"", "p:\n  o: 0\n  a:\n    # x\n    k: 1\n\n# x\n"),
        ("- a:\n    - k: 1\n- 2\n", ".[0].a[0] foot_comment = \"x\"", "- a:\n    - k: 1\n- 2\n# x\n"),
        ("- a:\n    b:\n      k: 1\n- c: 2\n- 3\n", ".[0].a.b foot_comment = \"x\"", "- a:\n    b:\n      k: 1\n-\n# x\n  c: 2\n- 3\n"),
        ("spec:\n  containers:\n    - name: web\n      ports:\n        - 80\n  replicas: 2\n", ".spec.containers[0] foot_comment = \"last\"", "spec:\n  containers:\n    - name: web\n      ports:\n        - 80\n  replicas: 2\n  # last\n"),
        ("p:\n  a:\n    k: 1\n", ".r = 5 | .p.a foot_comment = \"x\"", "p:\n  a:\n    k: 1\nr: 5\n# x\n"),
    ])
}

/// Refused: where yq cannot read its output back or drops the text, and where a later stage reads the
/// document.
#[test]
#[rustfmt::skip]
fn a_foot_it_cannot_place_there_is_refused_2796() -> Result<()> {
    for (doc, filter, why) in [
        ("- k: 1\n- [2]\n", ".[0] foot_comment = \"x\"", "is a flow or empty one"),
        ("a:\n  - k: 1\nb: {}\n", ".a[0] foot_comment = \"x\"", "is a flow or empty one"),
        ("- k: 1\n- 2\n", ".[] foot_comment = \"x\"", "takes a comment of its own"),
        ("- k: 1\n- 2\n# f\n", ".[0] foot_comment = \"x\"", ""),
        ("- a:\n    k: 1\n- 2\n# f\n", ".[0].a foot_comment = \"x\"", "takes a comment of its own"),
        ("p:\n  a:\n    k: 1\n# f\n", ".p.a foot_comment = \"x\"", "has comment lines at its end"),
        ("z: &z {q: 1}\np:\n  a:\n    k: 1\n<<: *z\n", ".p.a foot_comment = \"x\"", "merge key"),
        ("a:\n  - k: 1\n  - 2\n", ".a[0] foot_comment = \"x\" | .a", "a later stage of the pipe"),
        ("a:\n  - k: 1\n  - j: 2\n", ".a[0] foot_comment = \"x\" | [.a[]]", "a later stage of the pipe"),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter} over {doc:?}");
        assert!(
            stderr.contains("not yet supported here") && stderr.contains(why),
            "{filter} over {doc:?}: {stderr}"
        );
    }
    Ok(())
}
