//! #9425: yq reads a computed index's key once, over the first node of the list before it, and a
//! computed index whose key gives nothing (`.[.zz]`) is such a list: every child of its target.
//! A later key was read over each of them in turn.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: {k: p, l: {p: {p: 1, k: 2}, q: {p: 3, k: 4}}}\nb: {k: q, l: {p: {p: 5, k: 6}, q: {p: 7, k: 8}}}\nz: a\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("(.b | parent)[key] | .l?[.k]? | path", "[\"a\",\"l\",\"p\"]\n[\"b\",\"l\",\"p\"]\n"),
    (".[.zz] | .l? | path", "[\"a\",\"l\"]\n[\"b\",\"l\"]\n"),
    ("del(.z) | .[.zz] | .l[.k] | path", "[\"a\",\"l\",\"p\"]\n[\"b\",\"l\",\"p\"]\n"),
    ("del(.z) | .[.zz].l[.k] | path", "[\"a\",\"l\",\"p\"]\n[\"b\",\"l\",\"p\"]\n"),
    ("del(.z) | .[key] | .l[.k]", "{\"p\":1,\"k\":2}\n{\"p\":5,\"k\":6}\n"),
    ("del(.z) | .[select(false)] | .l[.k] | path", "[\"a\",\"l\",\"p\"]\n[\"b\",\"l\",\"p\"]\n"),
    ("del(.z) | (.b | parent)[(key | .)] | .l[.k] | path", "[\"a\",\"l\",\"p\"]\n[\"b\",\"l\",\"p\"]\n"),
    ("del(.z) | .b | parent | .[key] | .l[.k] | path", "[\"a\",\"l\",\"p\"]\n[\"b\",\"l\",\"p\"]\n"),
    ("[del(.z) | .[.zz] | .l[.k] | .p]", "[1,5]\n"),
    (".[.zz].l?[.k] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":9,\"q\":{\"p\":3,\"k\":4}}},\"b\":{\"k\":\"q\",\"l\":{\"p\":9,\"q\":{\"p\":7,\"k\":8}}},\"z\":\"a\"}\n"),
    ("(.[.zz] | .l?[.k]) |= 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":9,\"q\":{\"p\":3,\"k\":4}}},\"b\":{\"k\":\"q\",\"l\":{\"p\":9,\"q\":{\"p\":7,\"k\":8}}},\"z\":\"a\"}\n"),
    ("del(.z) | .[.zz].l[.k].p += 1", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":{\"p\":2,\"k\":2},\"q\":{\"p\":3,\"k\":4}}},\"b\":{\"k\":\"q\",\"l\":{\"p\":{\"p\":6,\"k\":6},\"q\":{\"p\":7,\"k\":8}}}}\n"),
    ("del(.[.zz].l?[.k])", "{\"a\":{\"k\":\"p\",\"l\":{\"q\":{\"p\":3,\"k\":4}}},\"b\":{\"k\":\"q\",\"l\":{\"q\":{\"p\":7,\"k\":8}}},\"z\":\"a\"}\n"),
    (".[.z] | .l[.k] | path", "[\"a\",\"l\",\"p\"]\n"),
    (".[.z].l[.k].k", "2\n"),
    (".[.z].l[.k] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":9,\"q\":{\"p\":3,\"k\":4}}},\"b\":{\"k\":\"q\",\"l\":{\"p\":{\"p\":5,\"k\":6},\"q\":{\"p\":7,\"k\":8}}},\"z\":\"a\"}\n"),
    (".[.z].l[.k].q[.k]", "null\n"),
    (".[.zz // \"b\"] | .l[.k] | path", "[\"b\",\"l\",\"q\"]\n"),
    (".[.z, \"b\"].l[.k] | path", "[\"a\",\"l\",\"p\"]\n[\"b\",\"l\",\"p\"]\n"),
    ("del(.z) | .[.zz] | [.l[.k]] | length", "1\n1\n"),
    ("del(.z) | .[.zz] | .k", "\"p\"\n\"q\"\n"),
];

#[test]
fn a_key_after_an_empty_key_reads_the_first_node_9425() -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
