//! #9361: yq reads a `<<` merge list in order and stops at the first element that is not a mapping,
//! where `succinctly yq` passed over that element. It also follows an alias to a list. Output keeps
//! merging every mapping listed. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "d: &d {a: 1, ac: 2}
e: &e {a: 10, ae: 3}
f: &f {a: 20, af: 4}
n: &n [*d]
n2: &n2 [*d, *e]
n3: &n3 [*d, 5, *e]
s: &s 5
z: &z null
m1: {<<: [*d, 5, *e], own: 7}
m2: {<<: [*d, *e, 5, *f], own: 7}
m3: {<<: [*d, [*e], *f], own: 7}
m4: {<<: [{q: 1}, 5, *e], own: 7}
m5: {<<: [*s, *e], own: 7}
m6: {<<: [*d, *s, *e], own: 7}
m7: {<<: [null, *e], own: 7}
m8: {<<: [*z, *e], own: 7}
m9: {<<: *n, own: 7}
m10: {<<: *n2, own: 7}
m11: {<<: *n3, own: 7}
m12: {own: 7, <<: [*d, 5, *e]}
m13: {a: 0, <<: [*d, 5, *e]}
m14: {<<: [5, *e], a: 0}
m15: {<<: [*d, *n, *e], own: 7}
m16: {<<: *s, own: 7}
m17: {<<: 5, own: 7}
m18: {<<: [], own: 7}
m19: {<<: [5], own: 7}
m20: {<<: [5, *e], <<: *d, own: 7}
m21: {<<: [[*d], *e, *f], own: 7}
m22: {<<: [{<<: [5, *e], k: 1}, *f], own: 7}
";

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (".m1[]", "1\n2\n7\n"),
    (".m1.a", "1\n"),
    (".m2[]", "10\n2\n3\n7\n"),
    (".m2.a", "10\n"),
    (".m3[]", "1\n2\n7\n"),
    (".m3.a", "1\n"),
    (".m4[]", "1\n7\n"),
    (".m4.a", "null\n"),
    (".m6[]", "1\n2\n7\n"),
    (".m6.a", "1\n"),
    (".m8[]", "7\n"),
    (".m8.a", "null\n"),
    (".m9[]", "1\n2\n7\n"),
    (".m9.a", "1\n"),
    (".m10[]", "10\n2\n3\n7\n"),
    (".m10.a", "10\n"),
    (".m11[]", "1\n2\n7\n"),
    (".m11.a", "1\n"),
    (".m12[]", "7\n1\n2\n"),
    (".m12.a", "1\n"),
    (".m13[]", "1\n2\n"),
    (".m13.a", "1\n"),
    (".m14[]", "0\n"),
    (".m14.a", "0\n"),
    (".m15[]", "1\n2\n7\n"),
    (".m15.a", "1\n"),
    (".m16[]", "7\n"),
    (".m16.a", "null\n"),
    (".m20[]", "1\n2\n7\n"),
    (".m20.a", "1\n"),
    (".m21[]", "7\n"),
    (".m21.a", "null\n"),
    (".m22[]", "1\n20\n4\n7\n"),
    (".m22.a", "20\n"),
    (".m1.ae", "null\n"),
    (".m21.ae", "null\n"),
    (".m1.a*", "1\n2\n"),
    (".m10.a*", "10\n2\n3\n"),
    ("[.m10 | .[] | key]", "[\"a\",\"ac\",\"ae\",\"own\"]\n"),
    (".m1.a | path", "[\"d\",\"a\"]\n"),
    (".m11.a | path", "[\"d\",\"a\"]\n"),
    (".m3 | map(. + 1)", "[2,3,8]\n"),
    (".m6 | select(.ae == 3) | .own", ""),
];

#[rustfmt::skip]
const OUTPUT: &[(&str, &str)] = &[
    (".m1", "{\"a\":1,\"ae\":3,\"ac\":2,\"own\":7}\n"),
    (".m3", "{\"a\":1,\"af\":4,\"ac\":2,\"own\":7}\n"),
    (".m7", "{\"a\":10,\"ae\":3,\"own\":7}\n"),
    (".m21", "{\"a\":10,\"af\":4,\"ae\":3,\"own\":7}\n"),
];

#[rustfmt::skip]
const WRITES: &[(&str, &str)] = &[
    (".m1.a = 5 | [.d, .e]", "[{\"a\":5,\"ac\":2},{\"a\":10,\"ae\":3}]\n"),
    (".m10.a = 5 | .e", "{\"a\":5,\"ae\":3}\n"),
    (".m10.a += 1 | .e", "{\"a\":11,\"ae\":3}\n"),
    (".m9.ac = 5 | .d", "{\"a\":1,\"ac\":5}\n"),
    (".m11.a = 5 | [.d, .e]", "[{\"a\":5,\"ac\":2},{\"a\":10,\"ae\":3}]\n"),
    ("del(.m10.a) | [.d, .e]", "[{\"a\":1,\"ac\":2},{\"ae\":3}]\n"),
    ("del(.m9.ac) | .d", "{\"a\":1}\n"),
    ("del(.m10.ac, .m10.a) | [.d, .e]", "[{\"a\":1},{\"ae\":3}]\n"),
    ("del(.m10 | .a) | .e", "{\"ae\":3}\n"),
    ("del(.m10.zz) | [.d, .e]", "[{\"a\":1,\"ac\":2},{\"a\":10,\"ae\":3}]\n"),
    (".m10.own = 5 | [.d, .e]", "[{\"a\":1,\"ac\":2},{\"a\":10,\"ae\":3}]\n"),
    ("with(.m10; .a = 5) | .e", "{\"a\":5,\"ae\":3}\n"),
    (".m10 |= (.a = 5) | .e", "{\"a\":5,\"ae\":3}\n"),
    (".m10 |= (.own = 1 | .ac += 1) | .d", "{\"a\":1,\"ac\":3}\n"),
    ("with(.m10; del(.a)) | .e", "{\"ae\":3}\n"),
    (".m10[] |= . + 1 | [.d, .e]", "[{\"a\":1,\"ac\":3},{\"a\":11,\"ae\":4}]\n"),
    (".m10[] |= . + 1 | [.d, .e, .m10.own]", "[{\"a\":1,\"ac\":3},{\"a\":11,\"ae\":4},8]\n"),
    (".m10[] = 0 | [.d, .e, .m10.own]", "[{\"a\":1,\"ac\":0},{\"a\":0,\"ae\":0},0]\n"),
    (".m10[] |= . + 1 | .m10 | keys", "[\"<<\",\"own\"]\n"),
    (".m10 |= (.[] += 1) | [.d, .e]", "[{\"a\":1,\"ac\":3},{\"a\":11,\"ae\":4}]\n"),
    ("(.m10[] | select(. == 2)) = 8 | .d", "{\"a\":1,\"ac\":8}\n"),
    ("(.m9, .m10)[] |= . + 1 | [.d, .e]", "[{\"a\":2,\"ac\":4},{\"a\":11,\"ae\":4}]\n"),
    (".m10.a |= . + 1 | [.d, .e]", "[{\"a\":1,\"ac\":2},{\"a\":11,\"ae\":3}]\n"),
];

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn a_read_stops_at_the_first_element_that_is_no_mapping_9361() -> Result<()> {
    check(ROWS)
}

#[test]
fn output_still_merges_every_mapping_listed_9361() -> Result<()> {
    check(OUTPUT)
}

#[test]
fn a_write_reaches_the_node_the_read_finds_9361() -> Result<()> {
    check(WRITES)
}
