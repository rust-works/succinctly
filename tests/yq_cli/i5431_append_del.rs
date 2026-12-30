//! #5431: literal items added after an array's own by writing the whole array (`.arr = .arr + ["n"]`),
//! then a `del` inside it. The items after the deleted one move, and each keeps its own comment and
//! quotes. Every row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const LIST: &str = "arr:\n  - a # ca\n  - 'b' # cb\n  - c # cc\nk: v # ck\n";
const TAIL: &str =
    "k: v\no:\n  arr:\n    # ha\n    - a # ca\n\n    # hb\n    - 'b' # cb\n    - c # cc\n    # foot\n# end\n";
const FLOW: &str = "arr: [\"a\", 'b', c] # carr\n";
const MAPS: &str =
    "arr:\n  - x: 1 # c1\n    y: 'p' # cy\n  # h2\n  - x: 'q' # c2\n  - [0x1, 'z'] # c3\n";
const ROOT: &str = "# top\n- x: 1 # c1\n- 'b' # cb\n\n- c # cc\n# end\n";
const ALIAS: &str = "x: &x 1 # x\ny: *x # y\narr:\n  - a # ca\n  - 'b' # cb\n  - c # cc\n";
const INSIDE: &str = "x: &x 1 # x\narr:\n  - a # ca\n  - *x # cb\n  - 'c' # cc\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn the_items_after_the_deleted_one_keep_their_comments_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (LIST, r#".arr = .arr + ["n"] | del(.arr[1])"#, "arr:\n  - a # ca\n  - c # cc\n  - n\nk: v # ck\n"),
        (LIST, r#".arr = .arr + ["n"] | del(.arr[0])"#, "arr:\n  - 'b' # cb\n  - c # cc\n  - n\nk: v # ck\n"),
        (LIST, r#".arr |= . + ["n"] | del(.arr[1])"#, "arr:\n  - a # ca\n  - c # cc\n  - n\nk: v # ck\n"),
        (LIST, r#".arr = .arr + ["n", "m"] | del(.arr[-1], .arr[0])"#, "arr:\n  - 'b' # cb\n  - c # cc\n  - n\nk: v # ck\n"),
        (LIST, r#".arr = .arr + ["c"] | del(.arr[2])"#, "arr:\n  - a # ca\n  - 'b' # cb\n  - c\nk: v # ck\n"),
        (LIST, r#".arr = .arr + ["n"] | del(.arr[3])"#, "arr:\n  - a # ca\n  - 'b' # cb\n  - c # cc\nk: v # ck\n"),
        (LIST, r#".arr = .arr + ["n"] | .k = "w" | del(.arr[0])"#, "arr:\n  - 'b' # cb\n  - c # cc\n  - n\nk: w # ck\n"),
        (LIST, r#".arr = .arr + ["n"] | .arr[0] = "z" | del(.arr[1])"#, "arr:\n  - z # ca\n  - c # cc\n  - n\nk: v # ck\n"),
        (LIST, r#".arr = .arr + ["n"] | del(.arr[0]) | del(.arr[0])"#, "arr:\n  - c # cc\n  - n\nk: v # ck\n"),
        (LIST, r#".arr = .arr + ["n"] | del(.arr[0]) | .arr[0] = "z""#, "arr:\n  - 'z' # cb\n  - c # cc\n  - n\nk: v # ck\n"),
    ];
    assert_rows(rows)
}

#[test]
fn comments_around_the_items_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (TAIL, r#".o.arr = .o.arr + ["n"] | del(.o.arr[0])"#, "k: v\no:\n  arr:\n    # hb\n    - 'b' # cb\n    - c # cc\n    # foot\n\n    - n\n# end\n"),
        (TAIL, r#".o.arr = .o.arr + ["n"] | del(.o.arr[1])"#, "k: v\no:\n  arr:\n    # ha\n    - a # ca\n    - c # cc\n    # foot\n\n    - n\n# end\n"),
        (TAIL, r#".o.arr |= . + ["n"] | del(.o.arr[2])"#, "k: v\no:\n  arr:\n    # ha\n    - a # ca\n    # hb\n    - 'b' # cb\n    - n\n# end\n"),
        (TAIL, r#".o.arr = .o.arr + ["n"] | del(.o.arr[-1])"#, "k: v\no:\n  arr:\n    # ha\n    - a # ca\n    # hb\n    - 'b' # cb\n    - c # cc\n    # foot\n# end\n"),
        (FLOW, r#".arr = .arr + ["n"] | del(.arr[0])"#, "arr: ['b', c, n] # carr\n"),
        (MAPS, r#".arr = .arr + [{"x": 9}] | del(.arr[0])"#, "arr:\n  # h2\n  - x: 'q' # c2\n  - [0x1, 'z'] # c3\n  - x: 9\n"),
        (MAPS, r#".arr = .arr + ["n"] | del(.arr[1])"#, "arr:\n  - x: 1 # c1\n    y: 'p' # cy\n  - [0x1, 'z'] # c3\n  - n\n"),
        (MAPS, r#".arr = .arr + ["n"] | del(.arr[0].y)"#, "arr:\n  - x: 1 # c1\n  # h2\n  - x: 'q' # c2\n  - [0x1, 'z'] # c3\n  - n\n"),
        (MAPS, r#".arr |= . + ["n"] | del(.arr[2][0])"#, "arr:\n  - x: 1 # c1\n    y: 'p' # cy\n  # h2\n  - x: 'q' # c2\n  - ['z'] # c3\n  - n\n"),
        (ROOT, r#". = . + ["n"] | del(.[1])"#, "# top\n- x: 1 # c1\n- c # cc\n# end\n\n- n\n"),
        (ROOT, r#". |= . + ["n"] | del(.[2])"#, "# top\n- x: 1 # c1\n- 'b' # cb\n- n\n"),
    ];
    assert_rows(rows)
}

#[test]
fn in_a_document_with_an_alias_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (ALIAS, r#".arr = .arr + ["n"] | del(.arr[1])"#, "x: &x 1 # x\ny: *x # y\narr:\n  - a # ca\n  - c # cc\n  - n\n"),
        (ALIAS, r#".arr |= . + ["n"] | del(.arr[0])"#, "x: &x 1 # x\ny: *x # y\narr:\n  - 'b' # cb\n  - c # cc\n  - n\n"),
        (ALIAS, r#".arr = .arr + ["n"] | del(.arr[2])"#, "x: &x 1 # x\ny: *x # y\narr:\n  - a # ca\n  - 'b' # cb\n  - n\n"),
        (INSIDE, r#".arr = .arr + ["n"] | del(.arr[3])"#, "x: &x 1 # x\narr:\n  - a # ca\n  - *x # cb\n  - 'c' # cc\n"),
    ];
    assert_rows(rows)
}
