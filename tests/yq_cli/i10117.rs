//! #10117: `PATH |= with_entries(select(C))`, whose `C` reads the tag of an entry's value, dropped or
//! kept the wrong entries with exit code 0: the body runs over owned values, which answer `!!str`
//! for `!foo x` and for a plain timestamp. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// (input, filter, yq's output).
type Row = (&'static str, &'static str, &'static str);

/// The body selects and no more: the forms of the issue, then conditions on the tag, the `type`, a
/// key below the value and the key, alone and with others.
#[rustfmt::skip]
const SELECTED: &[Row] = &[
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select(.value | tag == "!foo"))"#, "m: {a: !foo b}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select(.value | tag != "!foo"))"#, "m: {c: \"d\", e: f}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select((.value | tag) == "!foo"))"#, "m: {a: !foo b}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select(.value | type == "!foo"))"#, "m: {a: !foo b}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select((.value | tag) == "!foo" or (.value | style) == "double"))"#, "m: {a: !foo b, c: \"d\"}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select((.value | tag) == "!foo" or .key == "e"))"#, "m: {a: !foo b, e: f}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select(.value | tag | test("foo")))"#, "m: {a: !foo b}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select(.value | tag != "!foo") | select(.key != "e"))"#, "m: {c: \"d\"}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select(.value | tag == "!bar"))"#, "m: {}\n"),
    ("m: {x: !foo {t: !foo 1}, y: 1}\n", r#".m |= with_entries(select(.value.t | tag == "!foo"))"#, "m: {x: !foo {t: !foo 1}}\n"),
    ("m: {a: 2026-01-01, b: 2, c: \"2026-01-01\"}\n", r#".m |= with_entries(select(.value | tag == "!!str"))"#, "m: {c: \"2026-01-01\"}\n"),
    ("m: {a: 2026-01-01, b: 2, c: \"2026-01-01\"}\n", r#".m |= with_entries(select(.value | tag == "!!timestamp"))"#, "m: {a: 2026-01-01}\n"),
    ("# head\nm:\n  # ha\n  a: !foo b # la\n  # hc\n  c: \"d\" # lc\n  e: !x {p: 1}\n  0x1F: !foo z\n  l: [1, 2]\nz: 1 # lz\n", r#".m |= with_entries(select(.value | tag == "!foo"))"#, "# head\nm:\n  # ha\n  a: !foo b # la\n  0x1F: !foo z\nz: 1 # lz\n"),
    ("m: {\"a*\": 1, ab: !foo 2, \"5\": 3, \"a.b\": 4, z: 1}\n", r#".m |= with_entries(select(.value | tag == "!foo"))"#, "m: {ab: !foo 2}\n"),
    ("m: {!!str 6: 3, a: !foo 2}\n", r#".m |= with_entries(select(.value | tag == "!foo"))"#, "m: {a: !foo 2}\n"),
    ("m: {? [a, b] : !foo 1, c: 2, d: !foo 3}\n", r#".m |= with_entries(select(.value | tag == "!foo"))"#, "m: {? [a, b] : !foo 1, d: !foo 3}\n"),
    ("a: !foo b\nc: d\n---\na: 1\ne: !foo f\n", r#". |= with_entries(select(.value | tag == "!foo"))"#, "a: !foo b\n---\ne: !foo f\n"),
];

/// Where the mapping is: the root, several nodes of a list, a comma, a key below another, and a
/// node an alias reaches.
#[rustfmt::skip]
const PLACES: &[Row] = &[
    ("# top\n\n# hd\na: !foo b # x\nc: d # y\n# ft\n", r#". |= with_entries(select(.value | tag != "!foo"))"#, "# top\n\n# hd\nc: d # y\n# ft\n"),
    ("l:\n  - a: !foo b # c1\n    c: d # c2\n  - {}\n  - x: !foo 1\n    y: 2014-01-01\n  -\n", r#".l[] |= with_entries(select(.value | tag == "!foo"))"#, "l:\n  - a: !foo b # c1\n  - {}\n  - x: !foo 1\n  -\n"),
    ("l:\n  - a: !foo b # c1\n    c: d # c2\n  - {}\n  - x: !foo 1\n    y: 2014-01-01\n  -\n", r#".l[] |= with_entries(select(.value | tag != "!foo"))"#, "l:\n  - c: d # c2\n  - {}\n  - y: 2014-01-01\n  -\n"),
    ("a: {x: !foo b, y: 1}\nc: {x: 1, y: !foo 1}\n", r#"(.a, .c) |= with_entries(select(.value | tag == "!foo"))"#, "a: {x: !foo b}\nc: {y: !foo 1}\n"),
    ("m: {1: {a: !foo 1, b: 2}, x: {c: 1}}\n", r#".m[] |= with_entries(select(.value | tag == "!foo"))"#, "m: {1: {a: !foo 1}, x: {}}\n"),
    ("a: &k {x: !foo b, y: 1}\nc: *k\n", r#".a |= with_entries(select(.value | tag == "!foo"))"#, "a: &k {x: !foo b}\nc: *k\n"),
    ("a: &k {s: {x: !foo b, y: 1}}\nc: *k\n", r#".c.s |= with_entries(select(.value | tag == "!foo"))"#, "a: &k {s: {x: !foo b}}\nc: *k\n"),
    ("a: &k !foo b\nm: {x: *k, y: 1, z: !foo 1}\n", r#".m |= with_entries(select(.value | tag != "!foo"))"#, "a: &k !foo b\nm: {x: *k, y: 1}\n"),
];

/// The other spellings, and a write or another stage after the `select`.
#[rustfmt::skip]
const WRITTEN: &[Row] = &[
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#"with(.m; . |= with_entries(select(.value | tag == "!foo")))"#, "m: {a: !foo b}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= (with_entries(select(.value | tag == "!foo")))"#, "m: {a: !foo b}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= (to_entries | map(select(.value | tag == "!foo")) | from_entries)"#, "m: {a: !foo b}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= (to_entries | map(select(.value | tag == "!foo") | .value = 1) | from_entries)"#, "m: {a: !foo 1}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select(.value | tag == "!foo") | .value = "x")"#, "m: {a: !foo x}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select(.value | tag != "!foo") | .value |= upcase)"#, "m: {c: \"D\", e: F}\n"),
    ("a: b\nc: !foo [d]\n", r#". |= with_entries(select(.value | tag == "!foo") | .value += ["z"])"#, "c: !foo [d, z]\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#"(.m |= with_entries(select(.value | tag == "!foo"))) | .m.q = 1"#, "m: {a: !foo b, q: 1}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#"[.m |= with_entries(select(.value | tag == "!foo"))]"#, "- m: {a: !foo b}\n"),
];

/// A later stage reads the metadata of the nodes, the updated one included.
#[rustfmt::skip]
const READ_AFTER: &[Row] = &[
    ("# top\nm: {i: 3, b: {p: 1}} # lm\nz: !foo 1\n", r#".m |= with_entries(select(.value | tag != "!!map")) | .q = (.m | line_comment)"#, "# top\nm: {i: 3} # lm\nz: !foo 1\nq: lm\n"),
    ("# top\nm: {i: 3, b: {p: 1}} # lm\nz: !foo 1\n", r#". | .m |= with_entries(select(.value | tag != "!!map")) | .q = (.m | line_comment)"#, "# top\nm: {i: 3} # lm\nz: !foo 1\nq: lm\n"),
    ("m: {a: !foo \"b\", c: d} # lm\nz: \"q\" # lz\n", r#".m |= with_entries(select(.value | tag == "!foo")) | .q = (.z | line_comment)"#, "m: {a: !foo \"b\"} # lm\nz: \"q\" # lz\nq: lz\n"),
    ("m: {a: !foo \"b\", c: d} # lm\nz: \"q\" # lz\n", r#".m |= with_entries(select(.value | tag == "!foo")) | .m | line_comment"#, "lm\n"),
    ("m: {a: !foo \"b\", c: d} # lm\nz: \"q\" # lz\n", r#". | .m |= with_entries(select(.value | tag == "!foo")) | .z | line"#, "2\n"),
];

/// These were right as they stood and still are: nothing to drop, nothing there, and a list of outputs
/// for an entry that is not kept.
#[rustfmt::skip]
const UNCHANGED: &[Row] = &[
    ("m: {c: d, e: 1}\n", r#".m |= with_entries(select(.value | tag == "!foo"))"#, "m: {}\n"),
    ("m: {}\nz: !foo 1\n", r#".m |= with_entries(select(.value | tag == "!foo"))"#, "m: {}\nz: !foo 1\n"),
    ("m:\nz: !foo 1\n", r#".m |= with_entries(select(.value | tag == "!foo"))"#, "m:\nz: !foo 1\n"),
    ("z: !foo 1\n", r#".m |= with_entries(select(.value | tag == "!foo"))"#, "z: !foo 1\nm: null\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#".m |= with_entries(select(.value | tag == "!foo") | {"key": "z", "value": 1})"#, "m: {z: 1, z: 1, z: 1}\n"),
    ("m: {a: !foo b, c: \"d\", e: f}\n", r#"with(.m; with_entries(select(.value | tag == "!foo")))"#, "m: {a: !foo b, c: \"d\", e: f}\n"),
];

#[test]
fn a_with_entries_in_an_update_selects_by_the_tag_of_the_node_10117() -> Result<()> {
    let mut wrong = Vec::new();
    for (input, filter, want) in [SELECTED, PLACES, WRITTEN, READ_AFTER, UNCHANGED].concat() {
        let (output, code) = run_yq_stdin(filter, input, &[])?;
        if (output.as_str(), code) != (want, 0) {
            wrong.push(format!("{filter} over {input:?}: {output:?}, yq {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// yq raises for an alias, which the `del` of a dropped member would reach through to its anchor, so the body runs as written and raises as yq does.
#[test]
fn an_update_at_an_alias_does_not_write_to_its_anchor_10117() -> Result<()> {
    let input = "a: &k {x: !foo b, y: 1}\nc: *k\n";
    let filter = r#".c |= with_entries(select(.value | tag == "!foo")) | .a"#;
    let (output, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
    assert_eq!((output.as_str(), code), ("", 1));
    Ok(())
}
