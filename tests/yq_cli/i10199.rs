//! #10199: a key that a write adds over the one a `<<` brings in took the comment and style of the
//! merge source's key. yq appends a node of the mapping's own. Every expected value was captured
//! from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  <<: *b\n  o: 1 # own\n";

const NESTED: &str = "b: &b\n  s: 1 # from base\nl:\n  - <<: *b\n    o: 1\n  - m:\n      <<: *b\n      s: 3 # mine\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        if (code, out.trim_end()) != (0, *want) {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn a_key_written_over_an_inherited_one_is_bare_10199() -> Result<()> {
    check(DOC, &[
        (r#".x *= {"s": "r"}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s: r"),
        (r#".x += {"s": "r"}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s: r"),
        (r#".x *=n {"s": "r"}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s: r"),
        (r#".x = .x * {"s": "r"}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s: r"),
        (r#".x = .x + {"s": "r"}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s: r"),
        (r#".x |= . * {"s": "r"}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s: r"),
        (r#".x |= . + {"s": "r"}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s: r"),
        (r#".x |= (. *= {"s": "r"})"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s: r"),
        (r#". *= {"x": {"s": "r"}}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s: r"),
        (r#".x *= {"s": "r", "o": 2, "n": 3}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 2 # own\n  s: r\n  n: 3"),
        (r#".x += {"s": {"z": 1}}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s:\n    z: 1"),
        (r#".x *= {"t": {"c": 2}}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  t:\n    c: 2"),
        (r#".x += {"t": 5}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  t: 5"),
        (r#".x *= {"m": {"k": 2}}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  m:\n    k: 2"),
    ])
}

#[test]
#[rustfmt::skip]
fn a_string_key_below_the_new_key_stays_quoted_10199() -> Result<()> {
    check(DOC, &[
        (r#".x *= {"s": {"true": 2}}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s:\n    \"true\": 2"),
        (r#".x += {"s": {"true": 2}}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s:\n    \"true\": 2"),
        (r#".x *= {"s": {true: 2}}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s:\n    true: 2"),
        (r#". *= {"x": {"s": {"1": "z"}}}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s:\n    \"1\": z"),
        (r#".x *= {"s": [{"1": 2}]}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  s:\n    - \"1\": 2"),
    ])
}

#[test]
#[rustfmt::skip]
fn other_writes_keep_the_source_and_its_comments_10199() -> Result<()> {
    check(DOC, &[
        (r#".x *=? {"s": "r"}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own"),
        (r#".x.s = "r""#, "b: &b\n  s: \"r\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own"),
        (".x.t.a = 7", "b: &b\n  s: \"q\" # from base\n  t: {a: 7} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own"),
        (r#".x *= {"o": 2}"#, "b: &b\n  s: \"q\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 2 # own"),
        (r#".x *= {"n": 2} | .b.s = "r""#, "b: &b\n  s: \"r\" # from base\n  t: {a: 1} # tt\n  m:\n    k: 1 # kk\nx:\n  !!merge <<: *b\n  o: 1 # own\n  n: 2"),
    ])
}

#[test]
#[rustfmt::skip]
fn a_key_of_the_mappings_own_keeps_its_comment_10199() -> Result<()> {
    check(NESTED, &[
        (r#".l[0] *= {"s": 2}"#, "b: &b\n  s: 1 # from base\nl:\n  - !!merge <<: *b\n    o: 1\n    s: 2\n  - m:\n      !!merge <<: *b\n      s: 3 # mine"),
        (r#".l[0] += {"s": [1]}"#, "b: &b\n  s: 1 # from base\nl:\n  - !!merge <<: *b\n    o: 1\n    s:\n      - 1\n  - m:\n      !!merge <<: *b\n      s: 3 # mine"),
        (r#".l[1].m *= {"s": 2}"#, "b: &b\n  s: 1 # from base\nl:\n  - !!merge <<: *b\n    o: 1\n  - m:\n      !!merge <<: *b\n      s: 2 # mine"),
        (r#".l[1] *= {"m": {"s": 2}}"#, "b: &b\n  s: 1 # from base\nl:\n  - !!merge <<: *b\n    o: 1\n  - m:\n      !!merge <<: *b\n      s: 2 # mine"),
    ])
}
