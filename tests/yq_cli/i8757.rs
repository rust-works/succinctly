//! #8757: a tag written with a declared `%TAG` handle whose suffix or prefix holds a `%` escape,
//! `!` or a brace kept its handle, while the writers drop the directive, so the output could not
//! be read back. It is resolved as go-yaml does: both escapes decoded, then written verbatim (or
//! `!!x`/`!x`) with go-yaml's encoding. Each row is `(%TAG prefix, tag, yq v4.53.3's spelling)`.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const ROWS: &[(&str, &str, &str)] = &[
    (
        "tag:e.com,2000:app/",
        "!e!tag%21",
        "!<tag:e.com,2000:app/tag%21>",
    ),
    ("tag:e.com,2000:", "!e!a%20b", "!<tag:e.com,2000:a%20b>"),
    ("tag:e.com,2000:", "!e!a%41%2fb", "!<tag:e.com,2000:aA/b>"),
    ("tag:e.com,2000:", "!e!%c3%a9", "!<tag:e.com,2000:%C3%A9>"),
    ("tag:e.com,2000:", "!e!a%2Cb%5B", "!<tag:e.com,2000:a,b[>"),
    ("tag:e.com,2000:", "!e!a!b", "!<tag:e.com,2000:a%21b>"),
    ("a%20b:", "!e!x", "!<a%20b:x>"),
    ("urn:x%41:", "!e!x", "!<urn:xA:x>"),
    ("{x}:", "!e!y", "!<%7Bx%7D:y>"),
    ("x!y:", "!e!z", "!<x%21y:z>"),
    ("tag:yaml.org,2002:", "!e!s%74r", "!!str"),
    ("tag:yaml.org%2C2002:", "!e!int", "!!int"),
    ("tag:yaml.org,2002:", "!e!a!b", "!!a%21b"),
    ("!!", "!e!str", "!!str"),
    ("!%21", "!e!x", "!!x"),
    ("%21", "!e!x", "!x"),
    ("!a!", "!e!str", "!a%21str"),
];

#[test]
fn an_escaped_tag_handle_is_written_resolved_8757() -> Result<()> {
    for &(prefix, tag, spelled) in ROWS {
        let document = format!("%TAG !e! {prefix}\n---\nk: {tag} 5\na: 1\n");
        for (filter, last) in [(".", 1), (".a = 2", 2)] {
            let (out, code) = run_yq_stdin(filter, &document, &[])?;
            let expected = format!("k: {spelled} 5\na: {last}\n");
            assert_eq!(
                (out.as_str(), code),
                (expected.as_str(), 0),
                "{filter} {document:?}"
            );
            let (again, code) = run_yq_stdin(".", &out, &[])?;
            assert_eq!((again, code), (out, 0), "{document:?}");
        }
    }
    Ok(())
}

/// `tag` answers the decoded URI, whether the tag was written with a handle or not.
#[test]
fn tag_answers_the_decoded_tag_8757() -> Result<()> {
    for (document, tag) in [
        (
            "%TAG !e! tag:e.com,2000:\n---\nk: !e!a%20b%21 v\n",
            "tag:e.com,2000:a b!",
        ),
        ("%TAG !e! !\n---\nk: !e!a%2Cb v\n", "!a,b"),
        ("%TAG !e! !a[b\n---\nk: !e!str v\n", "!a[bstr"),
        (
            "%TAG !e! tag:yaml.org,2002:a,b\n---\nk: !e!str v\n",
            "!!a,bstr",
        ),
        ("k: !<tag:e.com,2000:a%21> v\n", "tag:e.com,2000:a!"),
        ("k: !a%2Cbstr v\n", "!a,bstr"),
        ("k: !<tag:yaml.org%2C2002:str> v\n", "!!str"),
        ("k: !!st%72 v\n", "!!str"),
    ] {
        let (out, code) = run_yq_stdin(".k | tag", document, &[])?;
        assert_eq!((out, code), (format!("{tag}\n"), 0), "{document:?}");
    }
    Ok(())
}

/// yq writes a local tag's `,`, `[` and `]` bare and cannot read it back; here they stay encoded.
#[test]
fn a_flow_indicator_in_a_local_tag_stays_encoded_8757() -> Result<()> {
    let document = "%TAG !e! !\n---\nk: [!e!a%2Cb v, !e!c%5Bd%5D w]\n";
    let (out, code) = run_yq_stdin(".", document, &[])?;
    assert_eq!((out.as_str(), code), ("k: [!a%2Cb v, !c%5Bd%5D w]\n", 0));
    let (again, code) = run_yq_stdin(".", &out, &[])?;
    assert_eq!((again, code), (out, 0));
    Ok(())
}

#[test]
fn an_escape_yq_refuses_under_a_handle_is_refused_8757() -> Result<()> {
    for suffix in ["a%zz", "a%4", "a%C3b", "a%FF"] {
        let document = format!("%TAG !e! t:\n---\nk: !e!{suffix} v\n");
        let (out, err, code) = run_yq_stdin_with_stderr(".", &document, &[])?;
        assert_eq!(out, "", "{suffix}");
        assert_ne!(code, 0, "{suffix}");
        assert!(err.contains("invalid tag"), "{suffix}: {err}");
    }
    Ok(())
}
