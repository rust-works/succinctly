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
    (MERGE, r#".m[] |= (key += "z")"#, "b: &q\n  xz: 1\nm:\n  !!merge <<: *q\n  yz: 2\n"),
    // The items of a sequence have no key.
    (SEQ, r#".m[] |= (key += "z")"#, SEQ),
    (DOC, r#"with(.m.x; key = "q" | . = 3)"#, X_IS_Q),
    (DOC, r#".m.x |= (key = "q" | . = 3)"#, X_IS_Q),
    (DOC, r#"with(.m.x; . = 3 | key = "q")"#, X_IS_Q),
    (DOC, r#"with(.m.x; key += "z" | . |= "s")"#, "# h\nm:\n  # hx\n  xz: s # cx\n  \"y\": 'two' # cy\nn: 3\n"),
    (DOC, r#"with(.m.w; key = "q" | . = 3)"#, "# h\nm:\n  # hx\n  x: 1 # cx\n  \"y\": 'two' # cy\n  q: 3\nn: 3\n"),
    (NEST, r#"with(.m.x; key = "q" | .a = 9 | .b = 1)"#, "m:\n  q: # c\n    a: 9 # ca\n    k: 5\n    b: 1\n  y: [1, 2]\n"),
    (ALIAS, r#"with(.m.x; key = "q" | .a = 9)"#, "b: &q {a: 9}\nm:\n  q: *q\n  y: *q\n"),
    (MERGE, r#"with(.m.x; key = "q" | . = 3)"#, "b: &q\n  q: 3\nm:\n  !!merge <<: *q\n  y: 2\n"),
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

/// yq writes both members of a pair that ends with one name, keeps a `<<` beside a renamed own key that
/// it merges too, and renames a member of a mapping merged along with its own `<<`. A value of one member
/// per key can show none of these, so nothing is written.
#[test]
fn a_rename_that_would_lose_a_member_is_refused_8132() -> Result<()> {
    const HIDES: &str = "b: &q {x: 1, z: 2}\nm: {<<: *q, x: 5, w: 2}\n";
    const CHAINED: &str = "a: &a {x: 1}\nb: &b {<<: *a, k: 1}\nm: {<<: *b, w: 5}\n";
    let same = "already has that key";
    let merged = "a member that a `<<` merges would be lost";
    for (input, filter, needle) in [
        (DOC, r#".m[] |= (key = "q")"#, same),
        (DOC, r#"with(.m.x; key = "y" | . = 3)"#, same),
        (
            "m: {x: 1, xz: 2}\n",
            r#"with(.m.x; key += "z" | . = 3)"#,
            same,
        ),
        (HIDES, r#".m[] |= (key += "z")"#, merged),
        (HIDES, r#"with(.m.x; key = "n" | . = 3)"#, merged),
        (HIDES, r#"(.m.x | key) = "n""#, merged),
        (CHAINED, r#".m[] |= (key += "z")"#, merged),
        (CHAINED, r#"(.m.k | key) = "n""#, merged),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(needle), "{filter}: {err}");
    }
    // Another member of that mapping is still renamed (yq v4.53.3).
    let (out, code) = run_yq_stdin(r#"(.m.w | key) = "n""#, HIDES, &[])?;
    let want = "b: &q {x: 1, z: 2}\nm: {!!merge <<: *q, x: 5, n: 2}\n";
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
