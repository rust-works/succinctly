//! #8132: a key rename in the body of `with(PATH; ...)` was dropped without a word, and one in the body
//! of `PATH |= (...)` lost the comments and the key's quotes. The rows are live yq v4.53.3 captures.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const MAP: &str = "# top\nm: # mm\n  \"old\": 1 # c\n  k: 2\nz: 3 # zz\n";
const LIST: &str = "l:\n  - \"old\": 1 # c\n    k: 2\n  # h\n  - old: 3\n    k: 4\nz: 3\n";
const GAPS: &str = "l:\n  - old: 1 # c\n    k: 2\n  - k: 4\n";
const ALIAS: &str = "m: &x\n  old: 1 # c\n  k: 2\nr: *x\n";

/// `MAP` with `"old"` renamed to `"new"`.
const MAP_NEW: &str = "# top\nm: # mm\n  \"new\": 1 # c\n  k: 2\nz: 3 # zz\n";
/// `LIST` with `old` renamed to `new` in both items, and in the second alone.
const LIST_NEW: &str = "l:\n  - \"new\": 1 # c\n    k: 2\n  # h\n  - new: 3\n    k: 4\nz: 3\n";
const LIST_NEW_2: &str = "l:\n  - \"old\": 1 # c\n    k: 2\n  # h\n  - new: 3\n    k: 4\nz: 3\n";
const GAPS_NEW: &str = "l:\n  - new: 1 # c\n    k: 2\n  - k: 4\n";
const ALIAS_NEW: &str = "m: &x\n  new: 1 # c\n  k: 2\nr: *x\n";

/// `(input, filter, yq's output)`: comments, quoting, anchors and aliases stay.
#[rustfmt::skip]
const EXACT: &[(&str, &str, &str)] = &[
    (MAP, r#"with(.m; (.old | key) = "new")"#, MAP_NEW),
    (MAP, r#"with(.m; (.old | key) |= "new")"#, MAP_NEW),
    (MAP, r#"with(.; (.m.old | key) = "new")"#, MAP_NEW),
    (MAP, r#"with(.m.old; key = "new")"#, MAP_NEW),
    (MAP, r#"with(.m; .old | key = "new")"#, MAP_NEW),
    (MAP, r#"with(.m; with(.; (.old | key) = "new"))"#, MAP_NEW),
    (MAP, r#".m |= ((.old | key) = "new")"#, MAP_NEW),
    (MAP, r#".m |= with(.; (.old | key) = "new")"#, MAP_NEW),
    (MAP, r#"with(.m; (.old | key) |= . + "x")"#, "# top\nm: # mm\n  \"oldx\": 1 # c\n  k: 2\nz: 3 # zz\n"),
    (MAP, r#"with(.m; (.[] | key) |= . + "x")"#, "# top\nm: # mm\n  \"oldx\": 1 # c\n  kx: 2\nz: 3 # zz\n"),
    (MAP, r#"with(.m; .[] | key |= . + "x")"#, "# top\nm: # mm\n  \"oldx\": 1 # c\n  kx: 2\nz: 3 # zz\n"),
    (MAP, "with(.m; (.old | key) = 7)", "# top\nm: # mm\n  7: 1 # c\n  k: 2\nz: 3 # zz\n"),
    (MAP, r#"with(.m; (.old | key) = "7")"#, "# top\nm: # mm\n  \"7\": 1 # c\n  k: 2\nz: 3 # zz\n"),
    (MAP, "with(.m; (.old | key) = .k)", "# top\nm: # mm\n  2: 1 # c\n  k: 2\nz: 3 # zz\n"),
    (MAP, r#"with(.m; (.nope | key) = "new")"#, "# top\nm: # mm\n  \"old\": 1 # c\n  k: 2\n  new: null\nz: 3 # zz\n"),
    (MAP, r#"with(.m; .k = 5 | (.old | key) = "new")"#, "# top\nm: # mm\n  \"new\": 1 # c\n  k: 5\nz: 3 # zz\n"),
    (MAP, r#"with(.m; (.old | key) = "new" | .new = 9)"#, "# top\nm: # mm\n  \"new\": 9 # c\n  k: 2\nz: 3 # zz\n"),
    (MAP, r#"with(.m; (.old | key) = "new" | del(.k))"#, "# top\nm: # mm\n  \"new\": 1 # c\nz: 3 # zz\n"),
    (MAP, r#"with(.m; (.old | key) = "n" | (.k | key) = "old")"#, "# top\nm: # mm\n  \"n\": 1 # c\n  old: 2\nz: 3 # zz\n"),
    (MAP, r#".m |= ((.old | key) = "n" | .z = 1)"#, "# top\nm: # mm\n  \"n\": 1 # c\n  k: 2\n  z: 1\nz: 3 # zz\n"),
    // A scalar has no key to rename.
    (MAP, r#"with(.z; (.old | key) = "new")"#, MAP),
    (LIST, r#"with(.l[]; (.old | key) = "new")"#, LIST_NEW),
    (LIST, r#"with(.l; (.[].old | key) = "new")"#, LIST_NEW),
    (LIST, r#"with(.l[1]; (.old | key) = "new")"#, LIST_NEW_2),
    (LIST, r#".l[1] |= ((.old | key) = "new")"#, LIST_NEW_2),
    // An index into a mapping is the key it spells.
    ("m:\n  0:\n    old: 1 # c\n", r#"with(.m[0]; (.old | key) = "new")"#, "m:\n  0:\n    new: 1 # c\n"),
    ("m:\n  k: 2 # c\n", r#"with(.m[0]; (.old | key) = "new")"#, "m:\n  k: 2 # c\n  0:\n    new: null\n"),
    (LIST, r#"with(.l[] | select(.k == 4); (.old | key) = "new")"#, LIST_NEW_2),
    (LIST, r#"with(.l[]; select(.k == 4) | (.old | key) = "new")"#, LIST_NEW_2),
    (LIST, r#"with(.l[] | select(.k == 9); (.old | key) = "new")"#, LIST),
    (LIST, r#"with(.l[]; key = "new")"#, LIST),
    (GAPS, r#"with(.l[]; (.old | key) = "new")"#, "l:\n  - new: 1 # c\n    k: 2\n  - k: 4\n    new: null\n"),
    (GAPS, r#"with(.l[] | select(has("old")); (.old | key) = "new")"#, GAPS_NEW),
    (GAPS, r#"with(.. | select(has("old")); (.old | key) = "new")"#, GAPS_NEW),
    (ALIAS, r#"with(.m; (.old | key) = "new")"#, ALIAS_NEW),
    (ALIAS, r#"with(.r; (.old | key) = "new")"#, ALIAS_NEW),
];

/// Bodies that stay an update of the node: the key is renamed, and `-o=json -I=0` shows it.
#[rustfmt::skip]
const DATA: &[(&str, &str, &str)] = &[
    (MAP, r#"with(.m; (.old | key) = "a" + (.k | tostring))"#, "{\"m\":{\"a2\":1,\"k\":2},\"z\":3}\n"),
    (MAP, "with(.m; . as $x | (.old | key) = $x.k)", "{\"m\":{\"2\":1,\"k\":2},\"z\":3}\n"),
    (MAP, r#"with(.m; .k = .old | (.old | key) = "new")"#, "{\"m\":{\"new\":1,\"k\":1},\"z\":3}\n"),
    (MAP, r#"with(.m; .k = 7, (.old | key) = "new")"#, "{\"m\":{\"new\":1,\"k\":7},\"z\":3}\n"),
    (MAP, r#"with(.m; select(.k == 2) | (.old | key) = "new")"#, "{\"m\":{\"new\":1,\"k\":2},\"z\":3}\n"),
    (MAP, r#"with(.m; select(.k == 9) | (.old | key) = "new")"#, "{\"m\":{\"old\":1,\"k\":2},\"z\":3}\n"),
    (MAP, r#".m |= ((.old | key) = "new", .k = 7)"#, "{\"m\":{\"new\":1,\"k\":7},\"z\":3}\n"),
    (LIST, r#".l[] |= ((.old | key) = "new")"#, "{\"l\":[{\"new\":1,\"k\":2},{\"new\":3,\"k\":4}],\"z\":3}\n"),
    (LIST, "with(.l[]; (.old | key) = .k)", "{\"l\":[{\"2\":1,\"k\":2},{\"4\":3,\"k\":4}],\"z\":3}\n"),
    (LIST, r#"with(.l[]; (.old | key) = "new" | .k = 9)"#, "{\"l\":[{\"new\":1,\"k\":9},{\"new\":3,\"k\":9}],\"z\":3}\n"),
];

fn check(rows: &[(&str, &str, &str)], args: &[&str]) -> Result<()> {
    let mut wrong = Vec::new();
    for (input, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        if (out.as_str(), code) != (*want, 0) {
            wrong.push(format!(
                "{filter}: exit {code} {err}\n got {out:?}\nwant {want:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_key_rename_in_a_with_or_update_body_keeps_the_document_8132() -> Result<()> {
    check(EXACT, &[])
}

#[test]
fn a_key_rename_beside_computed_writes_is_made_8132() -> Result<()> {
    check(DATA, &["-o=json", "-I=0"])
}

/// The first is refused as a plain rename is, where yq writes both keys. The second is an error in yq
/// too.
#[test]
fn a_key_rename_in_a_with_body_that_cannot_be_made_is_an_error_8132() -> Result<()> {
    for (input, filter, needle) in [
        (
            MAP,
            r#"with(.m; (.old | key) = "k")"#,
            "already has that key",
        ),
        (
            LIST,
            r#"with(.l; (.old | key) = "new")"#,
            "Cannot index array",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(needle), "{filter}: {err}");
    }
    Ok(())
}
