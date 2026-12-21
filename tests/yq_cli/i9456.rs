//! #9456: yq evaluates a computed index key read-only over every node ahead of the index, and
//! array indexing inside the key pads `null` and short arrays in place even under `ReadOnlyClone`,
//! before the first node's keys (or empty-key splat) index the target. Verified live on yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: {k: p, l: {p: 1}}\n";
const ARR: &str = "a: {k: p, l: {p: 1, s: [5]}}\n";
const NULL_L: &str = "a: {k: p, l: null}\n";
const SEQ: &str = "- 1\n- {p: 1}\n";
const ONE: &str = "p: 1\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    // Issue #9456 repros & non-string scalar first nodes.
    (DOC, "(.a[] | .s[.s[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    (DOC, ".a[] | .s[.s[0]]", "null\n"),
    (DOC, "(.a[.zz] | .s[.s[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    ("a: {k: 1, l: {p: 1}}\n", "(.a[] | .s[.s[0]]) = 9", "{\"a\":{\"k\":1,\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    ("a: {k: 1.5, l: {p: 1}}\n", "(.a[] | .s[.s[0]]) = 9", "{\"a\":{\"k\":1.5,\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    ("a: {k: true, l: {p: 1}}\n", "(.a[] | .s[.s[0]]) = 9", "{\"a\":{\"k\":true,\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    // Higher, nested, dynamic, arithmetic, alternative, comma, optional, and chained targets.
    (DOC, ".a[] | .s[.s[1]]", "null\nnull\n"),
    (DOC, "(.a[] | .s[.s[0][1]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    ("a: {k: p, l: {p: 1, n: 1}}\n", "(.a[] | .s[.s[.n]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"n\":1,\"s\":[9,9]}}}\n"),
    (DOC, "(.a[] | .s[.s[0] + 1]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[null,9]}}}\n"),
    (DOC, "(.a[] | .s[.s[1] // 0]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9,null]}}}\n"),
    (DOC, "(.a[] | .s[(.s[0], .s[1])]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9,9]}}}\n"),
    (DOC, "(.a[] | .s?[.s[0]?]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    (DOC, "(.a[] | .s[0][.s[0][0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[[9]]}}}\n"),
    (DOC, ".a[] | .s[0][.s[0][0]]", "null\n"),
    // Non-padding keys and user-written literal/`$v` leading pipe stages must not pad `.s`.
    (DOC, ".a[] | .s[.k]", ""),
    (DOC, "(.a[] | .s[.k]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[]}}}\n"),
    (DOC, "(.a[] | .s[.k[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[]}}}\n"),
    (DOC, "(.a[] | .s[.[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[]}}}\n"),
    (DOC, ".a.l | .s[\"p\" | .s[0]]", ""),
    (DOC, "\"p\" as $v | .a.l | .s[$v | .s[0]]", ""),
    (DOC, "\"p\" as $v | (.a.l | .s[$v | .s[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[]}}}\n"),
    (ONE, ".s[.k[0]]", ""),
    (ONE, "{\"p\":1} | .s[.k[0]]", ""),
    // Positive/negative index prefixes, non-navigable prefix, and `keys[0]` skip gate.
    (SEQ, "((.[0], .[-1]) | .s[.s[0]]) = 9", "[1,{\"p\":1,\"s\":[9]}]\n"),
    (DOC, "(.a.k.x | .s[.s[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}}}\n"),
    (ONE, ".s[keys[0]] = 9", "{\"p\":1,\"s\":{\"p\":9}}\n"),
    // Write forms, del, and position reads across cursor, owned, and absent nodes.
    (DOC, "(.a[] | .s[.s[0]]) |= 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    (DOC, "(.a[] | .s[.s[0]]) += 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    (DOC, "with(.a[] | .s[.s[0]]; . = 9)", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    (DOC, "del(.a[] | .s[.s[0]])", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}}}\n"),
    (ARR, "del(.a[] | .s[.s[1] // 0])", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[null]}}}\n"),
    (DOC, ".a[] | .s[.s[0]] | key", "0\n"),
    (DOC, ".a[] | .s[.s[0]] | path", "[\"a\",\"l\",\"s\",0]\n"),
    (DOC, ".a[] | .s[.s[0]] | parent", "[null]\n"),
    (DOC, "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}}} | .a[] | .s[.s[0]]", "null\n"),
    (DOC, "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1}}} | .a[] | .s[.s[0]] | path", "[\"a\",\"l\",\"s\",0]\n"),
    (DOC, ".missing | .s[(.s[0] | select(false))] | path", "[\"missing\",\"s\",0]\n"),
    (DOC, ".a | map(.s[.s[0]])", "[null]\n"),
    // Detached slice, short-circuit, null/map/other-field, alias, and single-node.
    (SEQ, ".[0:][] | .s[.s[0]]", "null\n"),
    (ARR, "(.a[] | .s[.s[0] // .s[2]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    ("a: {k: p, l: {p: 1, s: [false]}}\n", "(.a[] | .s[.s[0] // .s[2]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9,9,9]}}}\n"),
    ("a: {k: p, l: {p: 1, s: {x: 1}}}\n", "(.a[] | .s[.s[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":{\"x\":9}}}}\n"),
    (NULL_L, "(.a[] | .s[.s[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"s\":[9]}}}\n"),
    (NULL_L, ".a[] | .[.[0]]", "null\n"),
    (NULL_L, "(.a[] | .[.[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":[9]}}\n"),
    ("a: {k: p, l: {p: 1, t: null}}\n", "(.a[] | .s[.t[0]]) = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"t\":[null],\"s\":[]}}}\n"),
    ("t: &t {k: p, l: {p: 1}}\nu: *t\n", "(.u[] | .s[.s[0]]) = 9", "{\"t\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}},\"u\":{\"k\":\"p\",\"l\":{\"p\":1,\"s\":[9]}}}\n"),
    ("t: &t {k: p, l: {p: 1}}\nu: *t\n", ".x = 1 | .u[] | .s[.s[0]]", "null\n"),
    (DOC, ".a[] | .s?[.s[0]?]", "null\n"),
    (SEQ, ".[0:] | .[(.[2] | select(false))] | path", "[0]\n[1]\n[2]\n"),
    (ONE, ".s[(.s[0] | select(false))]", "null\n"),
    (ONE, ".s[(.s[0] | select(false))] = 9", "{\"p\":1,\"s\":[9]}\n"),
    (ONE, ".s[.s[1] // 0] = 9", "{\"p\":1,\"s\":[9,null]}\n"),
    (ONE, ".s[(.s[0] | select(false))] | path", "[\"s\",0]\n"),
];

#[rustfmt::skip]
const ERRORS: &[(&str, &str)] = &[
    (DOC, ".a[] | .s[.s[0] // \"x\"]"),
    (DOC, "(.a[] | .s[.s[0] // \"x\"]) = 9"),
    (DOC, ".a[] | .s[.s[-1]]"),
    (DOC, "(.a[] | .s[(.s[-1], .s[0])]) = 9"),
    (ONE, ".s[(.s[-1], .s[0])]"),
    (ONE, "{\"p\":1} | .s[(.s[-1], .s[0])]"),
    (ONE, ".s[(.s[-1], .s[0])] | path"),
    (ONE, "{\"p\":1} | .s[(.s[-1], .s[0])] | path"),
    (SEQ, ".[0:][1] | .s[(.s[-1], .s[0])]"),
    (ONE, ".s[.s[0]]"),
    (ONE, ".s[.s[0]] = 9"),
    ("a: {k: {}, l: {p: 1}}\n", ".a[] | .s[.s[0]]"),
    ("a: {k: null, l: {p: 1}}\n", ".a[] | .s[.s[0]]"),
    ("a: {k: [1, 2], l: {p: 1}}\n", ".a[] | .s[.s[0]]"),
    ("a: {k: p, l: [1]}\n", "((.a.k, .a.l) | .[.k]) = 9"),
];

#[test]
fn computed_index_key_pads_arrays_in_place_9456() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, expected) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (out.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq: {expected:?}\n  ours: {out:?} ({code}) {err}"
            ));
        }
    }
    for (doc, filter) in ERRORS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (out.as_str(), code) != ("", 1) {
            wrong.push(format!("{filter} (err)\n  ours: {out:?} ({code}) {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
