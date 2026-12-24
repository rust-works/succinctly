//! #9121: a write or delete through a key inherited two merges down lands where yq's does, and goes
//! on doing so after an earlier stage of the same filter.
//!
//! `d: {<<: *m}` over `m: {<<: *b, q: 2}` holds a copy of `m`'s own `<<`. A write to `b` changed that
//! copy, which was taken for a new merge of `d`'s own, so `d` stopped following `m`'s `q`.
//!
//! Every expectation is yq v4.53.3's answer.

use anyhow::Result;

use crate::run_yq_stdin;

const EQUAL: &str = "\
tmp: 0
base: &b {restart: always}
o: &o {restart: always, w: 6}
mid: &m {<<: *b, q: 2}
d: {<<: [*o, *m]}
";

const MANY: &str = "\
base: &b {p: 1}
o: &o {p: 4, q: 5, w: 6}
mid: &m {<<: *b, p: 2, q: 2}
d: {<<: [*m, *o]}
";

const BARE: &str = "\
base: &b {p: 1}
o: &o {p: 4, q: 5, w: 6}
mid: &m {<<: *b, q: 2}
d: {<<: [*m, *o]}
";

const NEST: &str = "\
x-base: &base
  image: nginx
  restart: always
x-mid: &mid
  <<: *base
  env: prod
services:
  web:
    <<: *mid
    ports: [80]
  db:
    <<: [*base, *mid]
    image: postgres
";

const TWO: &str = "\
base: &b {p: 1}
mid: &m {<<: *b, q: 2}
d: {<<: *m, r: 3}
";

const USERS: &str = "\
base: &b {p: 1}
mid: &m {<<: *b, q: 2}
d: {<<: *m, r: 3}
e: {<<: *m}
";

const LIST: &str = "\
a: &a {p: 1}
c: &c {c: 1}
mid: &m {<<: [*a, *c], q: 2}
d: {<<: *m, r: 3}
";

const SEQ: &str = "\
s:
  - &b {p: 1}
  - {x: 1}
  - &m {<<: *b, q: 2}
  - {<<: *m, r: 3}
";

const THREE: &str = "\
base: &b {p: 1}
mid: &m {<<: *b, q: 2}
top: &t {<<: *m, s: 4}
f: {<<: *t, u: 5}
";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn the_reported_write_and_delete_follow_yq_9121() -> Result<()> {
    check(NEST, &[
        (r#".services.web.image = "q" | [.["x-base"], .services]"#, r#"[{"image":"q","restart":"always"},{"web":{"<<":{"image":"q","restart":"always"},"env":"prod","ports":[80]},"db":{"<<":{"image":"q","restart":"always"},"env":"prod","restart":"always","image":"postgres"}}]"#),
        (r#".services.web.image |= "q" | [.["x-base"], .services]"#, r#"[{"image":"q","restart":"always"},{"web":{"<<":{"image":"q","restart":"always"},"env":"prod","ports":[80]},"db":{"<<":{"image":"q","restart":"always"},"env":"prod","restart":"always","image":"postgres"}}]"#),
        (r#"del(.services.web.image) | [.["x-base"], .services.web.image]"#, r#"[{"restart":"always"},null]"#),
        (r#"del(.services.web["<<"]) | [.["x-mid"], .services.web]"#, r#"[{"image":"nginx","restart":"always","env":"prod"},{"ports":[80]}]"#),
        (r#"del(.services.web["<<"]) | .services"#, r#"{"web":{"ports":[80]},"db":{"<<":{"image":"nginx","restart":"always"},"env":"prod","restart":"always","image":"postgres"}}"#),
    ])
}

#[test]
#[rustfmt::skip]
fn a_write_to_the_inner_source_keeps_the_outer_merge_9121() -> Result<()> {
    check(TWO, &[
        (".d.p = 9 | .d.q = 8 | [.base.p, .mid.p, .mid.q, .d.p, .d.q]", "[9,9,8,9,8]"),
        (".base.p = 9 | .d.q = 8 | [.base.p, .mid.p, .mid.q, .d.p, .d.q]", "[9,9,8,9,8]"),
        (".mid.p = 9 | .d.q = 8 | [.base.p, .mid.p, .mid.q, .d.p, .d.q]", "[9,9,8,9,8]"),
        (".d.p = 9 | .mid.q = 8 | [.base.p, .mid.p, .mid.q, .d.p, .d.q]", "[9,9,8,9,8]"),
        (".d.p += 1 | .d.q += 1 | [.base.p, .mid.p, .mid.q, .d.p, .d.q]", "[2,2,3,2,3]"),
        (".d.p = 9 | with(.d; .q = 8) | [.mid.q, .d.q]", "[8,8]"),
        (".base.p = 9 | .d.q = 8 | .d.p = 7 | [.base.p, .mid.p, .mid.q, .d.p, .d.q]", "[7,7,8,7,8]"),
        (r#".base = {"z": 5} | .d.q = 8 | [.base.z, .mid.q, .d.z, .d.q]"#, "[5,8,5,8]"),
        (".base.z = 5 | .d.z = 6 | .d.q = 8 | [.base.z, .mid.z, .mid.q, .d.z, .d.q]", "[6,6,8,6,8]"),
        (".base.p = 9 | del(.d.q) | [.mid, .d.q]", r#"[{"p":9},null]"#),
        (".base.p = 9 | del(.mid.q) | [.mid, .d.q]", r#"[{"p":9},null]"#),
        ("del(.d.p) | .d.q = 8 | [.base.p, .mid.p, .mid.q, .d.p, .d.q]", "[null,null,8,null,8]"),
        ("del(.base.p) | .d.q = 8 | [.mid.q, .d.q]", "[8,8]"),
        (r#".base.p = 9 | .mid = {"q": 4} | .d.q = 8 | [.base, .mid, .d.q]"#, r#"[{"p":9},{"q":8},8]"#),
        (".base.p = 9 | del(.base) | .d.q = 8 | [.mid.q, .d.q]", "[8,8]"),
        (".mid = 5 | .d.q = 8 | .d.q", "8"),
    ])?;
    check(LIST, &[
        (".d.p = 9 | .d.q = 8 | [.a.p, .mid, .d.p, .d.q]", r#"[9,{"c":1,"p":9,"q":8},9,8]"#),
        (".c.c = 9 | .d.q = 8 | [.mid.q, .d.c, .d.q]", "[8,9,8]"),
        ("del(.a.p) | .d.q = 8 | [.mid, .d.q, .d.p]", r#"[{"c":1,"q":8},8,null]"#),
    ])?;
    check(SEQ, &[
        ("del(.s[1], .s[0].p) | .s[2].q = 8 | [.s[1].q, .s[2].q]", "[8,8]"),
        ("del(.s[1]) | .s[0].p = 9 | .s[2].q = 8 | [.s[1].q, .s[2].q, .s[2].p]", "[8,8,9]"),
    ])
}

#[test]
#[rustfmt::skip]
fn a_write_to_the_copied_merge_itself_ends_the_outer_merge_9121() -> Result<()> {
    check(TWO, &[
        (r#".d["<<"] = {"p": 5} | .d.p = 8 | [.base.p, .mid.p, .d.p]"#, "[1,1,8]"),
        (r#".d["<<"] = {"p": 5} | .base.p = 9 | [.mid.p, .d.p]"#, "[9,5]"),
        (r#".base.p = 9 | .d["<<"] = {"p": 5} | .d.p = 8 | [.base.p, .mid.p, .d.p]"#, "[9,9,8]"),
    ])
}

#[test]
#[rustfmt::skip]
fn a_member_outlives_the_merging_source_it_came_through_9121() -> Result<()> {
    check(USERS, &[
        ("del(.mid) | .d.p = 8 | [.base, .d.p, .e.p]", r#"[{"p":8},8,8]"#),
        ("del(.mid) | .d.p |= 8 | [.base, .d.p, .e.p]", r#"[{"p":8},8,8]"#),
        ("del(.mid) | del(.d.p) | [.base, .d.p, .e.p]", "[{},null,null]"),
        (".base.p = 9 | del(.mid) | .d.p = 8 | [.base, .d.p, .e.p]", r#"[{"p":8},8,8]"#),
        (".base.z = 1 | del(.mid) | .d.p = 8 | [.base, .d.p, .e.p]", r#"[{"p":8,"z":1},8,8]"#),
        ("del(.d.r) | del(.mid) | .d.p = 8 | [.base, .d.p, .e.p]", r#"[{"p":8},8,8]"#),
        (".base.p = 9 | del(.mid) | .d.q = 8 | [.base, .d.q, .e.q]", r#"[{"p":9},8,8]"#),
    ])?;
    check(LIST, &[
        ("del(.mid) | .d.p = 8 | [.a, .c, .d.p]", r#"[{"p":8},{"c":1},8]"#),
        ("del(.mid) | .d.c = 8 | [.a, .c, .d.c]", r#"[{"p":1},{"c":8},8]"#),
    ])?;
    check(THREE, &[
        ("del(.top) | .f.p = 9 | [.base, .f.p]", r#"[{"p":9},9]"#),
        ("del(.top) | .f.q = 9 | [.mid, .f.q]", r#"[{"p":1,"q":9},9]"#),
    ])
}

#[test]
#[rustfmt::skip]
fn a_key_added_to_one_of_several_sources_is_not_null_9121() -> Result<()> {
    check(MANY, &[
        (".mid.w = 9 | .d", r#"{"p":2,"q":2,"w":9,"<<":{"p":1}}"#),
        (".mid.w = 9 | .o.w = 7 | .d", r#"{"p":2,"q":2,"w":9,"<<":{"p":1}}"#),
        (".mid.w = 9 | .d.w = 7 | [.o.w, .mid.w]", "[7,9]"),
        (".base.p = 4 | .mid.w = 9 | .d.w", "6"),
        ("del(.base.p) | .mid.w = 9 | .d.w", "6"),
    ])?;
    check(BARE, &[
        (".base.w = 9", r#"{"base":{"p":1,"w":9},"o":{"p":4,"q":5,"w":6},"mid":{"p":1,"w":9,"q":2},"d":{"p":1,"q":2,"w":9}}"#),
        (".base.p = 4 | .mid.w = 9 | .d.w", "6"),
        ("del(.base.p) | .mid.w = 9 | .d.w", "6"),
    ])
}

#[test]
#[rustfmt::skip]
fn a_write_is_kept_where_two_sources_hold_equal_values_9121() -> Result<()> {
    check(EQUAL, &[
        (r#"del(.tmp) | .base.restart = "no" | .d.restart = "never" | .base.restart"#, r#""never""#),
        (r#"del(.tmp) | .base.restart = "no" | del(.o.restart) | .d.restart"#, r#""no""#),
    ])
}

/// `d` keeps `<<: *m` in the document written.
#[test]
fn the_outer_merge_is_written_as_it_was_9121() -> Result<()> {
    let (stdout, code) = run_yq_stdin(".d.p = 9 | .d.q = 8", TWO, &[])?;
    assert_eq!(
        (stdout.as_str(), code),
        (
            "\
base: &b {p: 9}
mid: &m {!!merge <<: *b, q: 8}
d: {!!merge <<: *m, r: 3}
",
            0
        )
    );
    Ok(())
}
