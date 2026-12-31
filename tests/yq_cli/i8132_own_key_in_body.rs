//! #8132: `.m[] |= (key += "z")` changed nothing, and `with(.m.x; key = "q" | . = 3)` wrote the value
//! under the old key. The rows of `RENAMED` are live yq v4.53.3 captures.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "# h\nm:\n  # hx\n  x: 1 # cx\n  \"y\": 'two' # cy\nn: 3\n";
const ALL_Z: &str = "# h\nm:\n  # hx\n  xz: 1 # cx\n  \"yz\": 'two' # cy\nn: 3\n";
const X_IS_Q: &str = "# h\nm:\n  # hx\n  q: 3 # cx\n  \"y\": 'two' # cy\nn: 3\n";
/// Renaming `x` alone would meet `xz`; renaming both does not.
const CHAIN: &str = "m: {xz: 1, x: 2}\n";
const NEST: &str = "m:\n  x: # c\n    a: 1 # ca\n    k: 5\n  y: [1, 2]\n";
const ALIAS: &str = "b: &q {a: 1}\nm:\n  x: *q\n  y: *q\n";
const MERGE: &str = "b: &q\n  x: 1\nm:\n  <<: *q\n  y: 2\n";
const SEQ: &str = "m:\n  - x: 1\n  - 2\n";

#[rustfmt::skip]
const RENAMED: &[(&str, &str, &str)] = &[
    (DOC, r#".m[] |= (key += "z")"#, ALL_Z),
    (DOC, r#".m[] |= (key |= . + "z")"#, ALL_Z),
    (DOC, r#"with(.m; .[] |= (key += "z"))"#, ALL_Z),
    (CHAIN, r#".m[] |= (key += "z")"#, "m: {xzz: 1, xz: 2}\n"),
    (ALIAS, r#".m[] |= (key += "z")"#, "b: &q {a: 1}\nm:\n  xz: *q\n  yz: *q\n"),
    // The items of a sequence have no key.
    (SEQ, r#".m[] |= (key += "z")"#, SEQ),
    (DOC, r#"with(.m.x; key = "q" | . = 3)"#, X_IS_Q),
    (DOC, r#".m.x |= (key = "q" | . = 3)"#, X_IS_Q),
    (DOC, r#"with(.m.x; . = 3 | key = "q")"#, X_IS_Q),
    (DOC, r#"with(.m.x; key += "z" | . |= "s")"#, "# h\nm:\n  # hx\n  xz: s # cx\n  \"y\": 'two' # cy\nn: 3\n"),
    (DOC, r#"with(.m.w; key = "q" | . = 3)"#, "# h\nm:\n  # hx\n  x: 1 # cx\n  \"y\": 'two' # cy\n  q: 3\nn: 3\n"),
    (NEST, r#"with(.m.x; key = "q" | .a = 9 | .b = 1)"#, "m:\n  q: # c\n    a: 9 # ca\n    k: 5\n    b: 1\n  y: [1, 2]\n"),
    (ALIAS, r#"with(.m.x; key = "q" | .a = 9)"#, "b: &q {a: 9}\nm:\n  q: *q\n  y: *q\n"),
];

#[test]
fn the_own_key_is_renamed_beside_a_write_and_over_the_members_8132() -> Result<()> {
    let mut wrong = Vec::new();
    for (input, filter, want) in RENAMED {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        if (out.as_str(), code) != (*want, 0) {
            wrong.push(format!(
                "{filter}: exit {code} {err}\n got {out:?}\nwant {want:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A name that a sibling has is refused, as in a plain rename. yq writes both members, which a value of
/// one member per key cannot hold.
#[test]
fn a_new_name_that_a_sibling_has_is_refused_8132() -> Result<()> {
    for (input, filter) in [
        (DOC, r#".m[] |= (key = "q")"#),
        (DOC, r#"with(.m.x; key = "y" | . = 3)"#),
        ("m: {x: 1, xz: 2}\n", r#"with(.m.x; key += "z" | . = 3)"#),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains("already has that key"), "{filter}: {err}");
    }
    Ok(())
}

/// Over a document with a `<<`, where a key rename can lose a merged member, the rename is still
/// dropped and the write made. yq renames the keys.
#[test]
fn a_document_with_a_merge_key_keeps_its_keys_8132() -> Result<()> {
    let kept = "b: &q\n  x: 1\nm:\n  !!merge <<: *q\n  y: 2\n";
    for (filter, want) in [
        (r#".m[] |= (key += "z")"#, kept),
        (r#".m[] |= (key |= . + "z")"#, kept),
        (
            r#"with(.m.y; key = "q" | . = 3)"#,
            "b: &q\n  x: 1\nm:\n  !!merge <<: *q\n  y: 3\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, MERGE, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// Such a body inside another update runs once per node, and two aliases of one mapping are two nodes:
/// the write is made and the rename dropped, as before. yq renames the keys.
#[test]
fn a_body_inside_another_update_keeps_the_key_8132() -> Result<()> {
    for (input, filter, want) in [
        (
            "b: &q {x: 1, k: 2}\nm:\n  a: *q\n  b: *q\n",
            r#".m[] |= with(.x; key = "q" | . = 3)"#,
            "b: &q {x: 3, k: 2}\nm:\n  a: *q\n  b: *q\n",
        ),
        (
            "b: &q {m: {x: 1}}\nl: [*q, *q]\n",
            r#".l[] |= (.m.x |= (key = "q" | . = 3))"#,
            "b: &q {m: {x: 3}}\nl: [*q, *q]\n",
        ),
        (
            "m:\n  a: {x: 1}\n  b: {x: 2}\n",
            r#".m[] |= with(.x; key = "q" | . = 3)"#,
            "m:\n  a: {x: 3}\n  b: {x: 3}\n",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}: {err}");
    }
    Ok(())
}

/// JSON output, and a program with more stages, go by the same reading (yq v4.53.3).
#[test]
fn the_own_key_is_renamed_in_json_and_between_stages_8132() -> Result<()> {
    let filter = r#".n = 4 | .m[] |= (key += "z") | .m.xz = 5"#;
    let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
    let want = "{\"m\":{\"xz\":5,\"yz\":\"two\"},\"n\":4}\n";
    assert_eq!((out.as_str(), code), (want, 0));
    Ok(())
}

/// yq renames both keys here too; the rename is dropped, as before, and the write is made.
#[test]
fn a_write_beside_the_rename_of_every_member_still_drops_the_rename_8132() -> Result<()> {
    let (out, code) = run_yq_stdin(r#".m[] |= (key += "z" | . = 3)"#, CHAIN, &[])?;
    assert_eq!((out.as_str(), code), ("m: {xz: 3, x: 3}\n", 0));
    Ok(())
}
