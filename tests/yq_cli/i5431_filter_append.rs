//! #5431: an array rewritten by a filter that spells out its items (`.env = [.env[] | select(..)]`),
//! then written again. Each item keeps its own comment and quotes, as after `map(select(..))`. Every
//! row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const ENV: &str = "env:\n  - A=1 # a\n  - B=2 # b\n  - C=3 # c\nk: v # ck\n";
const HEADS: &str = "# top\no:\n  arr:\n    # ha\n    - a # ca\n    # hb\n    - 'b' # cb\n\n    # hc\n    - \"c\" # cc\n    # foot\n# end\n";
const FLOW: &str = "arr: [a, 'b', \"c\"] # carr\n";
const MAPS: &str =
    "arr:\n  - k: a # c1\n    v: 'p' # v1\n  # h2\n  - k: 'b' # c2\n  - {k: c} # c3\n";
const DUP: &str = "arr:\n  - \"a\" # c1\n  - b # c2\n  - 'a' # c3\n";
const ROOT: &str = "# top\n- a # ca\n- 'b' # cb\n- c # cc\n# end\n";
const ALIAS: &str = "x: &x 1 # x\ny: *x # y\nenv:\n  - A=1 # a\n  - 'B=2' # b\n  - C=3 # c\n";
const MERGE: &str = "base: &base {i: 1} # i\nweb:\n  <<: *base\n  env:\n    - A=1 # a\n    - 'B=2' # b\n    - C=3 # c\n";
const INT: &str = "arr:\n  - 1: b # c1\n  - s # c2\n  - 't' # c3\n";
const FLOWROOT: &str = "[a, 'b'] # fl\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_filter_then_an_append_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (ENV, r#".env = [.env[] | select(. != "B=2")] | .env += ["D=4"]"#, "env:\n  - A=1 # a\n  - C=3 # c\n  - D=4\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(. != "A=1")] | .env = .env + ["D=4"]"#, "env:\n  - B=2 # b\n  - C=3 # c\n  - D=4\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(. != "A=1")] | .env = ["D=4"] + .env"#, "env:\n  - D=4\n  - B=2 # b\n  - C=3 # c\nk: v # ck\n"),
        (ENV, r#".env |= [.[] | select(. != "B=2")] | .env += ["D=4"]"#, "env:\n  - A=1 # a\n  - C=3 # c\n  - D=4\nk: v # ck\n"),
        (ENV, r#".env = (.env | [.[] | select(. != "B=2")]) | .env += ["D=4"]"#, "env:\n  - A=1 # a\n  - C=3 # c\n  - D=4\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(. != "A=1") | select(. != "B=2")] | .env += ["D=4", "E=5"]"#, "env:\n  - C=3 # c\n  - D=4\n  - E=5\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(test("^A=") | not)] | .env += ["A=9"]"#, "env:\n  - B=2 # b\n  - C=3 # c\n  - A=9\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(. == "none")] | .env += ["D=4"]"#, "env:\n  - D=4\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(. != "none")] | .env += ["D=4"]"#, "env:\n  - A=1 # a\n  - B=2 # b\n  - C=3 # c\n  - D=4\nk: v # ck\n"),
        (ENV, r#".k = "w" | .env = [.env[] | select(. != "A=1")] | .env += ["D=4"]"#, "env:\n  - B=2 # b\n  - C=3 # c\n  - D=4\nk: w # ck\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_filter_beside_other_writes_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (ENV, r#".env += ["D=4"] | .env = [.env[] | select(. != "A=1")]"#, "env:\n  - B=2 # b\n  - C=3 # c\n  - D=4\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(. != "A=1")] | .env[0] = "z""#, "env:\n  - z # b\n  - C=3 # c\nk: v # ck\n"),
        (ENV, r#".env[1] = "z" | .env = [.env[] | select(. != "A=1")]"#, "env:\n  - z # b\n  - C=3 # c\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(. != "A=1")] | del(.env[0])"#, "env:\n  - C=3 # c\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(. != "A=1")] | .env |= reverse"#, "env:\n  - C=3 # c\n  - B=2 # b\nk: v # ck\n"),
        (ENV, r#".env = [.env[] | select(. != "B=2")] | .env += ["D=4"] | del(.k)"#, "env:\n  - A=1 # a\n  - C=3 # c\n  - D=4\n"),
        (ENV, r#".env = [.env[] | select(. != "B=2")] | .k = "w""#, "env:\n  - A=1 # a\n  - C=3 # c\nk: w # ck\n"),
    ];
    assert_rows(rows)
}

#[test]
fn the_presentation_around_the_items_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (HEADS, r#".o.arr = [.o.arr[] | select(. != "a")] | .o.arr += ["n"]"#, "# top\no:\n  arr:\n    # hb\n    - 'b' # cb\n    # hc\n    - \"c\" # cc\n    # foot\n\n    - n\n# end\n"),
        (HEADS, r#".o.arr = [.o.arr[] | select(. != "b")] | .o.arr += ["n"]"#, "# top\no:\n  arr:\n    # ha\n    - a # ca\n    # hc\n    - \"c\" # cc\n    # foot\n\n    - n\n# end\n"),
        (FLOW, r#".arr = [.arr[] | select(. != "a")] | .arr += ["n"]"#, "arr: ['b', \"c\", n] # carr\n"),
        (MAPS, r#".arr = [.arr[] | select(.k != "a")] | .arr += [{"k": "d"}]"#, "arr:\n  # h2\n  - k: 'b' # c2\n  - {k: c} # c3\n  - k: d\n"),
        (MAPS, r#".arr = [.arr[] | select(.k != "b")] | .arr[0].k = "z""#, "arr:\n  - k: z # c1\n    v: 'p' # v1\n  - {k: c} # c3\n"),
        (DUP, r#".arr = [.arr[] | select(. != "b")] | .arr += ["n"]"#, "arr:\n  - \"a\" # c1\n  - 'a' # c3\n  - n\n"),
        (ROOT, r#". = [.[] | select(. != "a")] | . += ["n"]"#, "# top\n- 'b' # cb\n- c # cc\n# end\n\n- n\n"),
        (ROOT, r#". |= [.[] | select(. != "b")] | . += ["n"]"#, "# top\n- a # ca\n- c # cc\n# end\n\n- n\n"),
        (FLOWROOT, r#". = [.[] | select(. == "q")] | . += [7] | . = [.[] | select(. == "q")]"#, "[] # fl\n"),
    ];
    assert_rows(rows)
}

#[test]
fn beside_aliases_and_integer_keys_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (ALIAS, r#".env = [.env[] | select(. != "B=2")] | .env += ["D=4"]"#, "x: &x 1 # x\ny: *x # y\nenv:\n  - A=1 # a\n  - C=3 # c\n  - D=4\n"),
        (ALIAS, r#".env |= [.[] | select(. != "A=1")] | .env[0] = "z""#, "x: &x 1 # x\ny: *x # y\nenv:\n  - 'z' # b\n  - C=3 # c\n"),
        (ALIAS, r#".env = [.env[] | select(. != "A=1")] | .env |= reverse"#, "x: &x 1 # x\ny: *x # y\nenv:\n  - C=3 # c\n  - 'B=2' # b\n"),
        (MERGE, r#".web.env = [.web.env[] | select(. != "B=2")] | .web.env += ["D=4"]"#, "base: &base {i: 1} # i\nweb:\n  !!merge <<: *base\n  env:\n    - A=1 # a\n    - C=3 # c\n    - D=4\n"),
        (INT, r#".arr = [.arr[] | select(. != "s")] | .arr += ["n"]"#, "arr:\n  - 1: b # c1\n  - 't' # c3\n  - n\n"),
    ];
    assert_rows(rows)
}
