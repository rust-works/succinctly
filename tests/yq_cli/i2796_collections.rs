//! #2796: `head_comment =`, `foot_comment =` and `comments =` on a mapping or sequence. Every output is
//! captured from yq v4.53.3, which reads each of them back.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

/// A flow collection prints its head inside its brackets and its foot below its line; the head of an
/// empty sequence waits for the next key, as a scalar's does.
#[test]
#[rustfmt::skip]
fn a_text_on_a_flow_or_empty_collection_2796() -> Result<()> {
    check(&[], &[
        ("a: [1, 2] # l\nb: 3\n", ".a head_comment = \"x\"", "a: [\n  # x\n  1, 2] # l\nb: 3\n"),
        ("a: [1, 2] # l\nb: 3\n", ".a comments = \"x\"", "a: [\n  # x\n  1, 2] # x\n# x\n\nb: 3\n"),
        ("a: {k: 1}\nb: 3\n", ".a foot_comment = \"x\"", "a: {k: 1,}\n# x\n\nb: 3\n"),
        ("a: {k: 1}\nb: 3\n", ".a comments = \"x\"", "a: {\n  # x\n  k: 1,} # x\n# x\n\nb: 3\n"),
        ("a: []\nb: 3\n", ".a head_comment = \"x\"", "a: []\n# x\nb: 3\n"),
        ("a: []\nb: 3\n", ".a comments = \"x\"", "a: [] # x\n# x\n\n# x\nb: 3\n"),
        ("a: {}\nb: 3\n", ".a comments = \"x\"", "a: {\n  # x\n} # x\n# x\n\nb: 3\n"),
        ("p:\n  a: &q [1]\nz: 3\n", ".p.a comments = \"x\"", "p:\n  a: &q [\n    # x\n    1] # x\n  # x\nz: 3\n"),
        ("z: 0\n# h\na: {k: 1}\n# f\n\n# g\nb: 3\n", ".a foot_comment = \"x\"", "z: 0\n# h\na: {k: 1,}\n# x\n\n# f\n\n# g\nb: 3\n"),
        ("z: 0\na:\n  # old\n  [1]\nb: 3\n", ".a head_comment = \"x\"", "z: 0\na: [\n  # x\n  1]\nb: 3\n"),
        ("z: 1\na: []\n", ".a head_comment = \"x\" | .a foot_comment = \"y\"", "z: 1\na: []\n# y\n\n# x\n"),
        ("a: [1]\nb: 3\nc: 4\n", ".a foot_comment = \"x\" | .a style = \"\"", "a:\n  - 1\nb: 3\n# x\n\nc: 4\n"),
        ("a: [1, 2]\nb: 3\n", ".a foot_comment = \"x\" | .a", "[1, 2]\n# x\n"),
        ("a: [1]\nb: 3\n", ".a foot_comment = \"x\" | .a foot_comment = \"\"", "a: [1]\nb: 3\n"),
        ("- 0\n- [1, 2]\n- 5\n", ".[1] comments = \"x\"", "- 0\n# x\n- [1, 2] # x\n# x\n\n- 5\n"),
        ("- 0\n- {k: 1}\n- 5\n", ".[1] foot_comment = \"x\"", "- 0\n- {k: 1,}\n# x\n\n- 5\n"),
        ("- 0\n- [1]\n", ".[1] head_comment = \"x\"", "- 0\n# x\n- [1]\n"),
        ("- {}\n- [1]\n", ".[] foot_comment = \"x\"", "- {}\n# x\n\n- [1]\n# x\n"),
    ])
}

/// The foot of a block collection goes below the next entry's line, above the entries of a block
/// value there, or after a blank line at the end of the document.
#[test]
#[rustfmt::skip]
fn a_foot_and_comments_on_a_block_collection_2796() -> Result<()> {
    check(&[], &[
        ("a:\n  k: 1\nb: 3\nc: 4\n", ".a foot_comment = \"x\"", "a:\n  k: 1\nb: 3\n# x\n\nc: 4\n"),
        ("a:\n  k: 1\nb: 3\nc: 4\n", ".a comments = \"x\"", "a:\n  # x\n  k: 1\nb: 3 # x\n# x\n\nc: 4\n"),
        ("a:\n  - 1\nb:\n  c: 3\nd: 4\n", ".a comments = \"x\"", "a:\n  # x\n  - 1\nb: # x\n# x\n  c: 3\nd: 4\n"),
        ("a:\n  k: 1\n", ".a foot_comment = \"x\"", "a:\n  k: 1\n\n# x\n"),
        ("a:\n  k: 1\n---\na:\n  k: 2\nb: 3\n", ".a foot_comment = \"x\"", "a:\n  k: 1\n\n# x\n---\na:\n  k: 2\nb: 3\n# x\n"),
        ("p:\n  a:\n    k: 1\n  b: 3\nq: 4\n", ".p.a foot_comment = \"x\\ny\"", "p:\n  a:\n    k: 1\n  b: 3\n  # x\n  # y\nq: 4\n"),
        ("a:\n  k: 1\n# h\nb: 3 # l\n# f\n\nc: 4\n", ".a foot_comment = \"x\"", "a:\n  k: 1\n# h\nb: 3 # l\n# x\n\n# f\n\nc: 4\n"),
        ("z: &z 1\na:\n  k: 1\nb: *z\nc: 4\n", ".a foot_comment = \"x\"", "z: &z 1\na:\n  k: 1\nb: *z\n# x\n\nc: 4\n"),
        ("a:\n  k: 1\nb:\n  j: 2\nc: 4\n", ".a foot_comment = \"x\" | .b foot_comment = \"y\"", "a:\n  k: 1\nb:\n# x\n  j: 2\nc: 4\n# y\n"),
        ("a:\n  k: 1\nb:\n  - 2\n", ".[] comments = \"x\"", "a:\n  # x\n  k: 1\nb: # x\n# x\n  # x\n  - 2\n\n# x\n"),
        ("a:\n  - k: 1\n  # f\nb: 3\nc: 4\n", ".a foot_comment = \"x\"", "a:\n  - k: 1\n    # f\nb: 3\n# x\n\nc: 4\n"),
        ("a: 1\n", ".a foot_comment = \"x\" | .a = {\"k\": 1}", "a:\n  k: 1\n\n# x\n"),
        ("a:\n  k: 1\nb: 3\nc: 4\n", ".a foot_comment = \"x\" | .a", "k: 1\n# x\n"),
    ])
}

/// `-P` writes a flow collection as a block one, whose foot is held for the next entry.
#[test]
#[rustfmt::skip]
fn a_foot_on_a_flow_collection_under_pretty_print_2796() -> Result<()> {
    check(&["-P"], &[
        ("a: {k: 1}\nb: 3\nc: 4\n", ".a comments = \"x\"", "a:\n  # x\n  k: 1\nb: 3 # x\n# x\n\nc: 4\n"),
    ])
}

/// Refused: a foot yq moves out of the collection around the target or writes where it cannot read
/// it back, texts that meet lines go-yaml holds already, and entries of a flow collection.
#[test]
#[rustfmt::skip]
fn a_text_on_a_collection_it_cannot_place_is_refused_2796() -> Result<()> {
    for (doc, filter, why) in [
        ("p:\n  a:\n    k: 1\nq: 2\n", ".p.a foot_comment = \"x\"", "ends the one around it"),
        ("a:\n  k: 1\nb: [2]\nc: 3\n", ".a foot_comment = \"x\"", "is a flow or empty one"),
        ("a:\n  k: 1\nb: 3\nc: 4\n", ".[] foot_comment = \"x\"", "takes a comment of its own"),
        ("- k: 1\n- 2\n", ".[0] foot_comment = \"x\"", "sequence item that is a block"),
        ("a: {k: 1}\nb: 3\n", ".a.k foot_comment = \"x\"", "flow style"),
        ("a:\n  t:\n    - 1\n    # m\n  # n\nb: 3\nc: 4\n", ".a foot_comment = \"x\"", "has foot comment lines"),
        ("a:\n  k: 1\nb: 3\nc: 4\n", "(.a, .a.k) foot_comment = \"x\"", "an entry inside it"),
        ("a: []\n# h\nb: 3\n", ".a head_comment = \"x\"", "the next entry already has head"),
        ("a: [\n  # h\n  1]\nb: 3\n", ".a head_comment = \"x\"", "the first entry already has head"),
        ("a: [1] # l\n# f\n\n# g\nb: 3\n", ".a foot_comment = \"x\"", "the document's first entry"),
        ("z: &z\n  q: 1\na:\n  k: 1\n<<: *z\n", ".a foot_comment = \"x\"", "merge key"),
        ("a:\n  k: 1\n? [1, 2]\n: 3\nc: 4\n", ".a foot_comment = \"x\"", "key is a mapping or sequence"),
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
