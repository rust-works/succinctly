//! #9455: metadata writes under `map(...)` on documents with aliases and `<<` merges.
//!
//! Every expected output was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: &x {p: 1, q: 2}\nrefs: [*x]\nother: *x\n";
const BLK: &str = "a: &x\n  p: 1\n  q: 2\nrefs:\n  - *x\nother: *x\n";
#[rustfmt::skip]
const MIX: &str = "a: &x {p: 1, q: 10}\nb: &y {p: 2, q: 20}\nrefs: [*x, {p: 3, q: 30}, *y, *x]\nother: *x\n";
const SCA: &str = "a: &x 1\nrefs: [*x, 2]\nother: *x\n";
const MRG: &str = "a: &x {p: 1, q: 2}\nrefs: [{<<: *x, r: 3}]\nother: *x\n";
const MAP: &str = "a: &x {p: 1}\nm: {k1: *x, k2: {p: 2}}\nother: *x\n";
const TGT: &str = "a: &x [{p: 1}]\nb: *x\nc: *x\n";
const DIR: &str = "[&x {p: 1}, {p: 2}, *x]\n";
const GG: &str = "a: &x {p: 1}\ng: [[*x], [], null]\nother: *x\n";
const J: &[&str] = &["-o=json", "-I=0"];

#[rustfmt::skip]
const CASES: &[(&[&str], &str, &str, &str)] = &[
    (&[], DOC, r#".refs |= map(.p tag = "!!str")"#, "a: &x {p: \"1\", q: 2}\nrefs: [*x]\nother: *x\n"),
    (J,   DOC, r#".refs |= map(.p tag = "!!str")"#, "{\"a\":{\"p\":\"1\",\"q\":2},\"refs\":[{\"p\":\"1\",\"q\":2}],\"other\":{\"p\":\"1\",\"q\":2}}\n"),
    (&[], DOC, r#".refs |= map(.p style = "double")"#, "a: &x {p: \"1\", q: 2}\nrefs: [*x]\nother: *x\n"),
    (J,   DOC, r#".refs |= map(.p style = "double")"#, "{\"a\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2}],\"other\":{\"p\":1,\"q\":2}}\n"),
    (&[], DOC, r#".refs |= map(select(false) | .p line_comment |= "x")"#, "a: &x {p: 1, q: 2}\nrefs: []\nother: *x\n"),
    (&[], DOC, r#".refs |= map(.p style = "double" | select(.p | style == "double"))"#, "a: &x {p: \"1\", q: 2}\nrefs: [*x]\nother: *x\n"),
    (J,   DOC, r#".refs |= map(.p style = "double" | select(.p | style == "double"))"#, "{\"a\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2}],\"other\":{\"p\":1,\"q\":2}}\n"),
    (&[], DOC, r#".refs |= map(.p style = "double" | del(.p))"#, "a: &x {q: 2}\nrefs: [*x]\nother: *x\n"),
    (&[], DOC, r#".refs |= map(.p style = "double" | .p style |= "single")"#, "a: &x {p: '1', q: 2}\nrefs: [*x]\nother: *x\n"),
    (J,   DOC, r#".refs |= map(.p style = "double" | .p style |= "single" | (.p | style))"#, "{\"a\":{\"p\":1,\"q\":2},\"refs\":[\"single\"],\"other\":{\"p\":1,\"q\":2}}\n"),
    (&[], DOC, r#".refs |= map(.p style = "double" | .q = (.p | style))"#, "a: &x {p: \"1\", q: double}\nrefs: [*x]\nother: *x\n"),
    (J,   DOC, r#".refs |= map(.p style = "double" | .q = (.p | style))"#, "{\"a\":{\"p\":1,\"q\":\"double\"},\"refs\":[{\"p\":1,\"q\":\"double\"}],\"other\":{\"p\":1,\"q\":\"double\"}}\n"),
    (&[], DOC, r#".refs |= map(.p style = "double" | .p line_comment |= style)"#, "a: &x {p: \"1\", # double\n  q: 2}\nrefs: [*x]\nother: *x\n"),
    (&[], DOC, r#".refs |= map(.p style = "double" | .q = .p)"#, "a: &x {p: \"1\", q: \"1\"}\nrefs: [*x]\nother: *x\n"),
    (J,   DOC, r#".refs |= map(.p style = "double" | .p + 1)"#, "{\"a\":{\"p\":1,\"q\":2},\"refs\":[2],\"other\":{\"p\":1,\"q\":2}}\n"),
    (J,   DOC, r#".refs |= map(.p style = "double" | (.p | style))"#, "{\"a\":{\"p\":1,\"q\":2},\"refs\":[\"double\"],\"other\":{\"p\":1,\"q\":2}}\n"),
    (&[], DOC, r#".refs |= map(.p tag = "!!str" | .p + "!")"#, "a: &x {p: \"1\", q: 2}\nrefs: [1!]\nother: *x\n"),
    (J,   DOC, r#".refs |= map(.p tag = "!!str") | .other.p | tag"#, "\"!!str\"\n"),
    (&[], DOC, ".refs |= map(.p line_comment = .)", "a: &x {p: 1, # x\n  q: 2}\nrefs: [*x]\nother: *x\n"),
    (&[], DOC, r#".refs |= map(.p | . tag = "!!str")"#, "a: &x {p: \"1\", q: 2}\nrefs: [\"1\"]\nother: *x\n"),
    (&[], BLK, r#".refs |= map((.p | key) head_comment = "kh")"#, "a: &x\n  # kh\n  p: 1\n  q: 2\nrefs:\n  - *x\nother: *x\n"),
    (&[], MIX, r#".refs |= map(select(.p == 2) | .p tag = "!!str")"#, "a: &x {p: 1, q: 10}\nb: &y {p: \"2\", q: 20}\nrefs: [*y]\nother: *x\n"),
    (&[], MIX, r#".refs |= map(.p style = "double" | .p += 1)"#, "a: &x {p: \"3\", q: 10}\nb: &y {p: \"3\", q: 20}\nrefs: [*x, {p: \"4\", q: 30}, *y, *x]\nother: *x\n"),
    (&[], SCA, r#".refs |= map(. tag = "!!str")"#, "a: &x 1\nrefs: [*x, \"2\"]\nother: *x\n"),
    (J,   SCA, r#".refs |= map(. tag = "!!str")"#, "{\"a\":1,\"refs\":[1,\"2\"],\"other\":1}\n"),
    (&[], SCA, r#".refs |= map(. style = "double")"#, "a: &x 1\nrefs: [*x, \"2\"]\nother: *x\n"),
    (J,   SCA, r#".refs |= map(. style = "double")"#, "{\"a\":1,\"refs\":[1,2],\"other\":1}\n"),
    (&[], SCA, r#".refs |= map(. anchor = "z")"#, "a: &x 1\nrefs: [*x, &z 2]\nother: *x\n"),
    (&[], SCA, ".refs |= map(explode(.))", "a: &x 1\nrefs: [1, 2]\nother: *x\n"),
    (&[], MRG, r#".refs |= map(.p tag = "!!str")"#, "a: &x {p: \"1\", q: 2}\nrefs: [{!!merge <<: *x, r: 3}]\nother: *x\n"),
    (&[], MAP, r#".m |= map(.p tag = "!!str")"#, "a: &x {p: \"1\"}\nm: [*x, {p: \"2\"}]\nother: *x\n"),
    (&[], TGT, r#".b |= map(.p tag = "!!str")"#, "a: &x [{p: \"1\"}]\nb:\n  - {p: \"1\"}\nc: *x\n"),
    (&[], DIR, r#"map(.p tag = "!!str")"#, "[&x {p: \"1\"}, {p: \"2\"}, *x]\n"),
    (&[], GG,  r#".g |= map(map(.p tag = "!!str"))"#, "a: &x {p: \"1\"}\ng: [[*x], [], []]\nother: *x\n"),
];

#[rustfmt::skip]
const ERRS: &[(&[&str], &str, &str)] = &[
    (&[], r#".refs |= map(.p style = "bogus")"#, "unknown style bogus"),
    (J,   r#".refs |= map(.p style = "bogus")"#, "unknown style bogus"),
    (&[], r#".refs |= map(select(false) | .p line_comment = error("boom"))"#, "boom"),
];

#[test]
fn map_meta_writes_over_aliases_reach_anchors_9455() -> Result<()> {
    for &(flags, doc, filter, expected) in CASES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}\n{stderr}");
    }
    for &(flags, filter, err) in ERRS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, flags)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(stderr.contains(err), "{filter}: {stderr}");
    }
    Ok(())
}
