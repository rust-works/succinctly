//! #8680: a named tag handle belongs to the document whose `%TAG` directive declared it. yq refuses a tag
//! written with any other (`found undefined tag handle`), and a `!!` or `!name!` with nothing after it
//! (`did not find expected tag URI`); both were read here, and the first lost its tag on output.
//! Every row is a live yq v4.53.3 capture. yq prints the documents before the bad one and this does not,
//! as for any other parse error.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// (document, the reason both give).
const REFUSED: &[(&str, &str)] = &[
    ("a: !e!foo bar\n", "found undefined tag handle"),
    ("[!e!foo x]\n", "found undefined tag handle"),
    ("!e!foo a: 1\n", "found undefined tag handle"),
    ("a: !e!foo [1]\n", "found undefined tag handle"),
    ("a: &x !e!foo 1\n", "found undefined tag handle"),
    ("a: !a_b!c x\n", "found undefined tag handle"),
    ("- !e!x\n", "found undefined tag handle"),
    ("a:\n  !e!x\n  b: 1\n", "found undefined tag handle"),
    ("--- !e!x\na: 1\n", "found undefined tag handle"),
    ("{!e!x k: 1}\n", "found undefined tag handle"),
    ("a: !e! x\n", "did not find expected tag URI"),
    ("a: !! x\n", "did not find expected tag URI"),
    ("- !!\n", "did not find expected tag URI"),
    (
        "%TAG !e! t:\n---\na: !e! x\n",
        "did not find expected tag URI",
    ),
    (
        "%TAG !e! t:\n---\na: !f!x 1\n",
        "found undefined tag handle",
    ),
    (
        "%TAG !e! t:\n---\na: 1\n---\n!e!foo bar\n",
        "found undefined tag handle",
    ),
    (
        "%TAG !e! t:\n---\na: 1\n...\n---\nb: !e!x 1\n",
        "found undefined tag handle",
    ),
    (
        "%TAG !e! t:\n---\na: 1\n---\nb: !e!x 1\n",
        "found undefined tag handle",
    ),
];

/// Documents yq reads, with no handle to refuse.
const READ: &[&str] = &[
    "a: !a/b!c x\n",
    "a: !e.x!foo 1\n",
    "a: !<!e!x> y\n",
    "a: !!str x\n",
    "a: !local x\n",
    "%TAG !a_b! t:\n---\na: !a_b!c x\n",
    "%TAG !e! t%21:\n---\n!e!foo bar\n",
    "---\n%TAG !e! t:\n---\na: !e!foo 1\n",
    "%TAG !e! t:\n--- !e!foo\na: 1\n",
    "%TAG !e! t:\n%TAG !f! u:\n---\n[!e!a 1, !f!b 2]\n",
    "%TAG !e! t:\n---\na: !e!x 1\n...\n%TAG !e! u:\n---\nb: !e!x 2\n",
];

#[test]
fn a_tag_handle_yq_refuses_is_refused_8680() -> Result<()> {
    for &(document, reason) in REFUSED {
        let (out, err, code) = run_yq_stdin_with_stderr(".", document, &[])?;
        // A document before the refused one is printed first (#8907).
        let want = if document.contains("---\na: 1\n") {
            "a: 1\n"
        } else {
            ""
        };
        assert_eq!(out, want, "{document:?}");
        assert_ne!(code, 0, "{document:?}");
        assert!(err.contains(reason), "{document:?}: {err}");
    }
    Ok(())
}

#[test]
fn a_tag_handle_yq_reads_is_still_read_8680() -> Result<()> {
    for &document in READ {
        let (_, err, code) = run_yq_stdin_with_stderr(".", document, &[])?;
        assert_eq!(code, 0, "{document:?}: {err}");
    }
    Ok(())
}
