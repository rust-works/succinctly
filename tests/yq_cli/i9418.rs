//! #9418: a computed index whose key finds nothing (`.t[.zz]`, `.[key]` on the root) makes yq read
//! every child, and a computed index after it takes its key from the first of them, for every child.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const ROOT: &str = "a: {k: p, l: {p: 1, q: 2}}\nb: {k: q, l: {p: 5, q: 6}}\n";
const SEQ: &str = "- {k: p, l: {p: 1, q: 2}}\n- {k: q, l: {p: 5, q: 6}}\n";
const MAP: &str = "t:\n  a: {k: p, l: {p: 1, q: 2}, i: 1, s: [3, 4]}\n  b: {k: q, l: {p: 5, q: 6}, i: 0, s: [7, 8]}\nw: a\nn: 0\nz: [{k: p, l: {p: 1}}, {k: q, l: {q: 6}}]\n";
const ALIAS: &str = "t: &t\n  a: {k: p, l: {p: 1}}\n  b: {k: q, l: {p: 5, q: 6}}\nu: *t\nw: b\n";

/// The first index names a member that is not there yet: one `null` node, which the next key reads.
const NEW: &str = "t: {a: {k: p, l: {p: 1}}}\nw: new\nk: t\n";
/// The first index finds one child, below a `parent`.
const TWO: &str = "t: {a: {k: p, l: {p: 1, q: 2}}, b: {k: q, l: {p: 5, q: 6}}}\nw: b\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (ROOT, ".[key] | .l[.k]", "1\n5\n"),
    (ROOT, "[.[.zz] | .l[.k]]", "[1,5]\n"),
    (ROOT, "(.[(.zz // select(false))] | .l[.k]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":9,\"q\":2}},\"b\":{\"k\":\"q\",\"l\":{\"p\":9,\"q\":6}}}\n"),
    (ROOT, "del(.[(.zz | key)] | .l[.k])", "{\"a\":{\"k\":\"p\",\"l\":{\"q\":2}},\"b\":{\"k\":\"q\",\"l\":{\"q\":6}}}\n"),
    (ROOT, ".[(key | select(. == \"zz\"))] | .l[.k]", "1\n5\n"),
    (SEQ, ".[select(false)] | .l[.k]", "1\n5\n"),
    (SEQ, "(.[key] | .l[.k]) |= . + 1", "[{\"k\":\"p\",\"l\":{\"p\":2,\"q\":2}},{\"k\":\"q\",\"l\":{\"p\":6,\"q\":6}}]\n"),
    (MAP, "(.t[.nope] | .l[.k]) |= . + 1", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":2,\"q\":2},\"i\":1,\"s\":[3,4]},\"b\":{\"k\":\"q\",\"l\":{\"p\":6,\"q\":6},\"i\":0,\"s\":[7,8]}},\"w\":\"a\",\"n\":0,\"z\":[{\"k\":\"p\",\"l\":{\"p\":1}},{\"k\":\"q\",\"l\":{\"q\":6}}]}\n"),
    (MAP, "(.t[.nope] | .l[.k]) // 7", "1\n5\n"),
    (MAP, "(.t[.nope] | .nn[.k]) += 1", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"i\":1,\"s\":[3,4],\"nn\":{\"p\":1}},\"b\":{\"k\":\"q\",\"l\":{\"p\":5,\"q\":6},\"i\":0,\"s\":[7,8],\"nn\":{\"p\":1}}},\"w\":\"a\",\"n\":0,\"z\":[{\"k\":\"p\",\"l\":{\"p\":1}},{\"k\":\"q\",\"l\":{\"q\":6}}]}\n"),
    (MAP, ".t[.nope] | .nn[.k] | path", "[\"t\",\"a\",\"nn\",\"p\"]\n[\"t\",\"b\",\"nn\",\"p\"]\n"),
    (MAP, "[.t[.nope] | .s[.i]]", "[4,8]\n"),
    (MAP, ".t[.nope] | .[.k] | path", "[\"t\",\"a\",\"p\"]\n[\"t\",\"b\",\"p\"]\n"),
    (MAP, ".t[.w] | .l[.k]", "1\n"),
    (MAP, "(.t[.w] | .l[.k]) = 9", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":9,\"q\":2},\"i\":1,\"s\":[3,4]},\"b\":{\"k\":\"q\",\"l\":{\"p\":5,\"q\":6},\"i\":0,\"s\":[7,8]}},\"w\":\"a\",\"n\":0,\"z\":[{\"k\":\"p\",\"l\":{\"p\":1}},{\"k\":\"q\",\"l\":{\"q\":6}}]}\n"),
    (ALIAS, "(.u[.nope] | .l[.k]) = 9", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":9}},\"b\":{\"k\":\"q\",\"l\":{\"p\":9,\"q\":6}}},\"u\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":9}},\"b\":{\"k\":\"q\",\"l\":{\"p\":9,\"q\":6}}},\"w\":\"b\"}\n"),
    (ALIAS, "del(.t[.nope] | .l[.k])", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{}},\"b\":{\"k\":\"q\",\"l\":{\"q\":6}}},\"u\":{\"a\":{\"k\":\"p\",\"l\":{}},\"b\":{\"k\":\"q\",\"l\":{\"q\":6}}},\"w\":\"b\"}\n"),
    (ALIAS, ".u[.nope] | .l[.k] | path", "[\"t\",\"a\",\"l\",\"p\"]\n[\"t\",\"b\",\"l\",\"p\"]\n"),
    (NEW, ".t[.w].l[.k // \"p\"] = 9", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}},\"new\":{\"l\":{\"p\":9}}},\"w\":\"new\",\"k\":\"t\"}\n"),
    (NEW, "(.t[.w] | .l[length]) = 9", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}},\"new\":{\"l\":[null,9]}},\"w\":\"new\",\"k\":\"t\"}\n"),
    (NEW, ".t[.w] | .l[.k // \"p\"]", "null\n"),
    (NEW, "[.t[.w] | .l[.k // \"p\"]]", "[null]\n"),
    (NEW, ".t[.w].l[.k // \"p\"] |= 9", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}},\"new\":{\"l\":{\"p\":9}}},\"w\":\"new\",\"k\":\"t\"}\n"),
    (NEW, ".t[.w].l[.k // \"p\"] += 9", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}},\"new\":{\"l\":{\"p\":9}}},\"w\":\"new\",\"k\":\"t\"}\n"),
    (NEW, "with(.t[.w].l[.k // \"p\"]; . = 9)", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}},\"new\":{\"l\":{\"p\":9}}},\"w\":\"new\",\"k\":\"t\"}\n"),
    (NEW, ".t[.w].l[.k // \"p\"] | path", "[\"t\",\"new\",\"l\",\"p\"]\n"),
    (NEW, "del(.t[.w].l[.k // \"p\"])", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}}},\"w\":\"new\",\"k\":\"t\"}\n"),
    (TWO, ".z = ((.t.a | parent)[.w] | .l[.k])", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2}},\"b\":{\"k\":\"q\",\"l\":{\"p\":5,\"q\":6}}},\"w\":\"b\",\"z\":6}\n"),
    (TWO, "((.t.a | parent)[.w] | .l[.k]) as $x | [$x, .w]", "[6,\"b\"]\n"),
    (TWO, "del((.t.a | parent)[.w] | .l[.k])", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2}},\"b\":{\"k\":\"q\",\"l\":{\"p\":5}}},\"w\":\"b\"}\n"),
    (TWO, "((.t.a | parent)[.w] | .l[.k]) = 9", "{\"t\":{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2}},\"b\":{\"k\":\"q\",\"l\":{\"p\":5,\"q\":9}}},\"w\":\"b\"}\n"),
    (TWO, "(.t.a | parent)[.w] | .l[.k]", "6\n"),
];

#[test]
fn an_index_after_one_that_finds_nothing_reads_the_first_child_9418() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
