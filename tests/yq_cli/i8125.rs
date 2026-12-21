//! #8125: two computed object keys of yq mode. A key written `~` is the key `~`, as in yq
//! (`{(~): 1}` was `{"null": 1}`), and an array or mapping used as a key is `""` where yq prints
//! it so, in JSON (`{"a":1} as $y | {($y): 1}` raised `Cannot use object as object key`).
//!
//! yq's key is still a null or a container node, which a string key only prints like, so both are
//! narrow: the filter has to only read its input and build from it, and hand the object to the
//! output as built; a `~` key is spelled only beside literal keys; and a container key only under
//! `-o json`, from YAML or JSON input, not under `ea` or `-i`, in an object whose computed key is
//! its one entry. Every yq answer here was captured from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

/// `(args, filter, input, yq's output)`: a key written `~`.
const TILDE_ROWS: &[(&[&str], &str, &str, &str)] = &[
    (&["-o=json", "-I0"], "{(~): 1}", "a: 1\n", "{\"~\":1}\n"),
    (&[], "{(~): 1}", "a: 1\n", "~: 1\n"),
    (&["-o=json", "-I0"], "{~: 1}", "a: 1\n", "{\"~\":1}\n"),
    (&[], "{~: 1}", "a: 1\n", "~: 1\n"),
    (&["-o=json", "-I0"], "{((~)): 1}", "a: 1\n", "{\"~\":1}\n"),
    (&[], "{((~)): 1}", "a: 1\n", "~: 1\n"),
    (
        &["-o=json", "-I0"],
        "({~: 1, \"a\": 2})",
        "a: 1\n",
        "{\"~\":1,\"a\":2}\n",
    ),
    (&[], "({~: 1, \"a\": 2})", "a: 1\n", "~: 1\na: 2\n"),
    (&["-o=json", "-I0"], "[{(~): 1}]", "a: 1\n", "[{\"~\":1}]\n"),
    (&[], "[{(~): 1}]", "a: 1\n", "- ~: 1\n"),
    (
        &["-o=json", "-I0"],
        "{\"o\": {~: 1}}",
        "a: 1\n",
        "{\"o\":{\"~\":1}}\n",
    ),
    (&[], "{\"o\": {~: 1}}", "a: 1\n", "o:\n  ~: 1\n"),
    (
        &["-o=json", "-I0"],
        "{(~): 1, (null): 2}",
        "a: 1\n",
        "{\"~\":1,\"null\":2}\n",
    ),
    (&[], "{(~): 1, (null): 2}", "a: 1\n", "~: 1\nnull: 2\n"),
    (
        &["-o=json", "-I0"],
        "{(~): 2, (~): 3}",
        "a: 1\n",
        "{\"~\":3}\n",
    ),
    (&[], "{(~): 2, (~): 3}", "a: 1\n", "~: 3\n"),
    // A parenthesised pair group.
    (&["-o=json", "-I0"], "{(~: 1)}", "a: 1\n", "{\"~\":1}\n"),
    (
        &["-o=json", "-I0"],
        "{(~: .a), \"b\": 2}",
        "a: 1\n",
        "{\"~\":1,\"b\":2}\n",
    ),
    (&[], "{(~: .a), \"b\": 2}", "a: 1\n", "~: 1\nb: 2\n"),
    (
        &["-o=json", "-I0"],
        "{(\"k\", ~): 1}",
        "a: 1\n",
        "{\"k\":1}\n{\"~\":1}\n",
    ),
    (&[], "{(\"k\", ~): 1}", "a: 1\n", "k: 1\n~: 1\n"),
    (
        &["-o=json", "-I0"],
        ".a.x | {(~): 1}",
        "a: 1\n",
        "{\"~\":1}\n",
    ),
    (&[], ".a.x | {(~): 1}", "a: 1\n", "~: 1\n"),
    (
        &["-o=json", "-I0"],
        ".a.x | {((~, \"k\")): 1}",
        "a: 1\n",
        "{\"~\":1}\n{\"k\":1}\n",
    ),
    (&[], ".a.x | {((~, \"k\")): 1}", "a: 1\n", "~: 1\nk: 1\n"),
    (
        &["-o=json", "-I0"],
        ".a.x | {((\"k\", ~)): 1}",
        "a: 1\n",
        "{\"k\":1}\n{\"~\":1}\n",
    ),
    (&[], ".a.x | {((\"k\", ~)): 1}", "a: 1\n", "k: 1\n~: 1\n"),
    (
        &["-o=json", "-I0"],
        "\"v\" as $v | {(~): $v}",
        "a: 1\n",
        "{\"~\":\"v\"}\n",
    ),
    (&[], "\"v\" as $v | {(~): $v}", "a: 1\n", "~: v\n"),
    (
        &["-o=json", "-I0"],
        "{(~): 1}, {(~): 2}",
        "a: 1\n",
        "{\"~\":1}\n{\"~\":2}\n",
    ),
    (&[], "{(~): 1}, {(~): 2}", "a: 1\n", "~: 1\n~: 2\n"),
    (
        &["-o=json", "-I0"],
        "{(null): 1}",
        "a: 1\n",
        "{\"null\":1}\n",
    ),
    (&[], "{(null): 1}", "a: 1\n", "null: 1\n"),
    (
        &["-o=json", "-I0"],
        "{(~): {(~): 2}}",
        "a: 1\n",
        "{\"~\":{\"~\":2}}\n",
    ),
    (&[], "{(~): {(~): 2}}", "a: 1\n", "~:\n  ~: 2\n"),
    (
        &["-o=json", "-I0"],
        "{((~, ~)): 1}",
        "a: 1\n",
        "{\"~\":1}\n{\"~\":1}\n",
    ),
    (&[], "{((~, ~)): 1}", "a: 1\n", "~: 1\n~: 1\n"),
    (&["-o=json", "-I0"], "{~: 1}, {.a}", "a: 1\n", "{\"~\":1}\n"),
    (&[], "{~: 1}, {.a}", "a: 1\n", "~: 1\n"),
    (&["-o=props"], "{(~): 1}", "a: 1\n", "~ = 1\n"),
    (&["-P"], "{(~): 1}", "a: 1\n", "~: 1\n"),
    (&["ea"], ".a.x | {(~): 1}", "a: 1\n---\nb: 2\n", "~: 1\n"),
    (&[], "{(~): 1}", "a: 1\n---\nb: 2\n", "~: 1\n---\n~: 1\n"),
];

/// `(args, filter, input, yq's output)`: a container key printed as JSON.
const CONTAINER_ROWS: &[(&[&str], &str, &str, &str)] = &[
    (
        &["-o=json", "-I0"],
        "{\"a\":1} as $y | {($y): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{\"a\":1} as $y | {$y: 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        ".a.x | ({\"a\":1} as $y | {((\"k\",$y)): 1})",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"k\":1}\n{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        ".m as $y | {((\"k\",$y)): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"k\":1}\n{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{(.m): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{(.s): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{(.e): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "[1] as $y | {$y: 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "[] as $y | {$y: 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{({\"a\":1}): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{([1, 2]): .m}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":{\"a\":1}}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{(.): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "[{(.s): 1}]",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "[{\"\":1}]\n",
    ),
    (
        &["-o=json", "-I0"],
        "{\"o\": {(.m): 1}}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"o\":{\"\":1}}\n",
    ),
    (
        &["-o=json", "-I0"],
        "[{(.m): 1}, {(.s): 2}]",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "[{\"\":1},{\"\":2}]\n",
    ),
    (
        &["-o=json", "-I0"],
        "{\"o\": {(.s): 1}, \"k\": 2}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"o\":{\"\":1},\"k\":2}\n",
    ),
    (
        &["-o=json", "-I0"],
        ".zz | {(.s): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"null\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{(((.m, .s))): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        ".[] | {(.): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n{\"\":1}\n{\"\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{(.s[0]): .m}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"1\":{\"a\":1}}\n",
    ),
    (
        &["-o=json"],
        "{(.m): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\n  \"\": 1\n}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{(.s): 1}",
        "m: {a: 1}\ns: [1, 2]\n---\ns: {b: 3}\n",
        "{\"\":1}\n{\"\":1}\n",
    ),
    (
        &["-p=json", "-o=json", "-I0"],
        "{(.m): 1}",
        "{\"m\": {\"a\": 1}}\n",
        "{\"\":1}\n",
    ),
    // `from_entries` keeps a collection key as the node it is (step 5 of ADR-0034, #6547).
    (
        &["-o=json", "-I0"],
        "[{\"key\": .s, \"value\": 1}] | from_entries",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"\":1}\n",
    ),
];

/// `(args, filter, input, output)`: rows main already answered as yq does, unchanged: a `+` or `+=`
/// onto a `null:` key, which yq matches to the `~` key by its type and succinctly through the
/// string `null`, and a written key that no container reaches.
const KEPT_ROWS: &[(&[&str], &str, &str, &str)] = &[
    // yq: "m: {null: 5}\n"
    (&[], ".m += {(~): 5}", "m: {null: c}\n", "m: {null: 5}\n"),
    // yq: "{null: 5}\n"
    (&[], ".m + {(~): 5}", "m: {null: c}\n", "{null: 5}\n"),
    // yq: "{\"t\":null,\"m\":{\"a\":1},\"q\":null}\n"
    (
        &["-o=json", "-I0"],
        ".q = {(.zz | .a = 1): 1}",
        "t: ~\nm: {a: 1}\n",
        "{\"t\":null,\"m\":{\"a\":1},\"q\":null}\n",
    ),
    // yq: "{\"m\":{\"a\":1},\"e\":{},\"s\":[1,2],\"x\":{\"null\":1}}\n"
    (
        &["-o=json", "-I0"],
        ".x |= {(.s): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"m\":{\"a\":1},\"e\":{},\"s\":[1,2],\"x\":{\"null\":1}}\n",
    ),
];

/// `(args, filter, input)`: a container key that is still refused (recorded in limitations.md):
/// where `""` is not what yq prints (YAML output, another input format, a `{}` literal, a
/// collection grown from a null, a second entry in the object), where yq refuses the filter, or
/// where anything but a read or a construction could make either so.
const RAISE_ROWS: &[(&[&str], &str, &str)] = &[
    // yq: "? [1, 2]\n: 1\n"
    (&[], "{(.s): 1}", "m: {a: 1}\ne: {}\ns: [1, 2]\n"),
    // yq: "? {a: 1}\n: 1\n"
    (&[], "{(.m): 1}", "m: {a: 1}\ne: {}\ns: [1, 2]\n"),
    // yq: "? a: 1\n: 1\n"
    (
        &[],
        "{\"a\":1} as $y | {($y): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "m: {a: 1}\ne: {}\ns: [1, 2]\nx:\n  ? [1, 2]\n  : 1\n"
    (&[], ".x = {(.s): 1}", "m: {a: 1}\ne: {}\ns: [1, 2]\n"),
    // yq: ""
    (&["-o=props"], "{(.m): 1}", "m: {a: 1}\ne: {}\ns: [1, 2]\n"),
    // yq: "{\"{}\":1}\n"
    (
        &["-o=json", "-I0"],
        "{({}): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"{}\":1}\n"
    (
        &["-o=json", "-I0"],
        "{} as $m | {($m): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"{}\":1}\n"
    (
        &["-o=json", "-I0"],
        "({} * .m) as $y | {($y): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"{}\":1}\n"
    (
        &["-o=json", "-I0"],
        ".e = {} | {(.e): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "[[1,2]]\n"
    (
        &["-o=json", "-I0"],
        "{(.s): 1} | keys",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "[{\"key\":[1,2],\"value\":1}]\n"
    (
        &["-o=json", "-I0"],
        "{(.s): 1} | to_entries",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"\":1,\"x\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(.s): 1} | .x = 2",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"\":1}\n"
    (
        &["-o=json", "-I0"],
        "eval(\"{(.s): 1}\")",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"a\":1,\"\":1}\n"
    (
        &["-o=json", "-I0"],
        ".m + {(.s): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"\":1}\n"
    (
        &["-o=json", "-I0"],
        "(.x = 1) as $y | {($y): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"\":1,\"\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(.y): 1, (.m): 2}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"\":1,\"\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(.y): 1, \"\": 2}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "[{\"\":1,\"\":2}]\n"
    (
        &["-o=json", "-I0"],
        "[{(.y): 1, (.m): 2}]",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"o\":{\"\":1,\"\":2}}\n"
    (
        &["-o=json", "-I0"],
        "{\"o\": {(.y): 1, (.m): 2}}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"x\":{\"p\":1},\"y\":{\"p\":1},\"m\":{\"a\":1},\"q\":{\"\":1,\"\":2}}\n"
    (
        &["-o=json", "-I0"],
        ".q = {(.y): 1, (.m): 2}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"x\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(.y): 1, \"x\": 2}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(.m): 1, (.x): 2}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"null\":1}\n"
    (
        &["-o=json", "-I0"],
        ".zz.a = 1 | {(.zz): 1}",
        "t: ~\nm: {a: 1}\n",
    ),
    // yq: "{\"null\":1}\n"
    (
        &["-o=json", "-I0"],
        "setpath([\"zz\", \"a\"]; 1) | {(.zz): 1}",
        "t: ~\nm: {a: 1}\n",
    ),
    // yq: "{\"null\":1}\n"
    (
        &["-o=json", "-I0"],
        "with(.zz; .a = 1) | {(.zz): 1}",
        "t: ~\nm: {a: 1}\n",
    ),
    // yq: "{\"null\":1}\n"
    (
        &["-o=json", "-I0"],
        ".zz.a += 1 | {(.zz): 1}",
        "t: ~\nm: {a: 1}\n",
    ),
    // yq: "{\"null\":1}\n"
    (
        &["-o=json", "-I0"],
        ".zz[0] = 1 | {(.zz): 1}",
        "t: ~\nm: {a: 1}\n",
    ),
    // yq: "{\"~\":1}\n"
    (
        &["-o=json", "-I0"],
        ".t.a = 1 | {(.t): 1}",
        "t: ~\nm: {a: 1}\n",
    ),
    // yq: "{\"null\":1}\n"
    (
        &["-o=json", "-I0"],
        "{(.zz | .a = 1): 1}",
        "t: ~\nm: {a: 1}\n",
    ),
    // yq: "{\"null\":1}\n"
    (
        &["-o=json", "-I0"],
        "{(.zz | map(.)): 1}",
        "t: ~\nm: {a: 1}\n",
    ),
    // yq: an error
    (
        &["-o=json", "-I0"],
        ".y | with_entries(.value = 2), {(.m): 1}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: an error
    (
        &["-o=json", "-I0"],
        ".y | to_entries, {(.m): 1}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"\":1}\n"
    (
        &["-o=json", "-I0"],
        ".m | with_entries(.) | {(.): 1}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"\":1}\n"
    (
        &["-o=json", "-I0"],
        "select(true) | {(.m): 1}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"\":1}\n"
    (
        &["-o=json", "-I0"],
        ".m + {} | {(.): 1}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"\":1}\n"
    (
        &["ea", "-o=json", "-I0"],
        "{(.m): 1}",
        "x: &x {p: 1}\ny: *x\nm: {a: 1}\n",
    ),
    // yq: "{\"zz\":{\"null\":1},\"m\":{\"a\":1}}\n"
    (
        &["-o=json", "-I0"],
        "(.zz.a, .zz) |= {(.): 1}",
        "zz: null\nm: {a: 1}\n",
    ),
    // yq: "{\"zz\":{\"null\":1},\"m\":{\"a\":1}}\n"
    (
        &["-o=json", "-I0"],
        "(.zz.a, .zz) = {(.zz): 1}",
        "zz: null\nm: {a: 1}\n",
    ),
    // yq: "{\"zz\":{\"a\":{\"\":1}},\"m\":{\"\":1}}\n"
    (
        &["-o=json", "-I0"],
        "(.zz.a, .m) = {(.m): 1}",
        "zz: null\nm: {a: 1}\n",
    ),
    // yq: "{\"zz\":{\"\":{\"a\":1}},\"m\":{\"\":{\"a\":1}}}\n"
    (
        &["-o=json", "-I0"],
        ".[] = {(.m): .m}",
        "zz: null\nm: {a: 1}\n",
    ),
    // yq: "{\"zz\":{\"null\":1},\"m\":{\"\":1}}\n"
    (
        &["-o=json", "-I0"],
        "(.m, .zz) |= {(.): 1}",
        "zz: null\nm: {a: 1}\n",
    ),
    // yq: "{\"m\":{\"a\":1},\"e\":{},\"s\":[1,2],\"x\":{\"\":1}}\n"
    (
        &["-o=json", "-I0"],
        ".x = {(.s): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"m\":{\"a\":1,\"q\":{\"\":1}},\"e\":{},\"s\":[1,2]}\n"
    (
        &["-o=json", "-I0"],
        ".m.q = {(.m): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"m\":{\"\":1},\"e\":{\"\":1},\"s\":{\"\":1}}\n"
    (
        &["-o=json", "-I0"],
        ".[] |= {(.): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
    ),
    // yq: "{\"k\":1,\"a\":{\"b\":{\"n\":\"x\",\"m\":{\"\":null,\"null\":\"v\"}}}}\n"
    (
        &["-o=json", "-I0"],
        ".a.b = {\"n\": \"x\", \"m\": {(.a): \"v\"}}",
        "k: 1\n",
    ),
    // yq: "{\"k\":1,\"a\":{\"b\":{\"null\":1}}}\n"
    (&["-o=json", "-I0"], ".a.b = {(.a): 1}", "k: 1\n"),
    // yq: "{\"m\":{\"a\":1}}\n"
    (
        &["-o=json", "-I0"],
        "(. as $r | $r.m) |= {(.): 1}",
        "m: {a: 1}\n",
    ),
    // yq: "{\"p\":{\"a\":{\"q\":1},\"0\":{\"\":{\"null\":null}}},\"r\":{\"a\":{\"q\":1},\"0\":{\"\":{\"null\":null}}},\"s\":[{\"\":{\"a\":{\"q\":1},\"0\":{\"\":{\"null\":null}}}}]}\n"
    (
        &["-o=json", "-I0"],
        ".[].[0] |= {(.): .}",
        "p: &x {a: {q: 1}}\nr: *x\ns: [*x]\n",
    ),
    // yq: "{\"x\":1,\"y\":{\"\":null,\"null\":2}}\n"
    (
        &["-p=toml", "-o=json", "-I0"],
        "{\"x\": 1, \"y\": {(.o): 2}}",
        "[o.p]\nq = 1\n",
    ),
    // yq: "{\"null\":1}\n"
    (
        &["-p=toml", "-o=json", "-I0"],
        "{(.o): 1}",
        "[o.p]\nq = 1\n",
    ),
    // yq: "{\"x\":1,\"y\":{\"\":null,\"null\":2}}\n"
    (
        &["-p=props", "-o=json", "-I0"],
        "{\"x\": 1, \"y\": {(.q): 2}}",
        "q.z = 1\n",
    ),
    // yq: "{\"\":1}\n"
    (&["-p=xml", "-o=json", "-I0"], "{(.): 1}", "<a>1</a>\n"),
];

/// `(args, filter, input, output)`: recorded differences from yq that predate #8125.
const UNCHANGED_ROWS: &[(&[&str], &str, &str, &str)] = &[
    // yq: "[null]\n"
    (
        &["-o=json", "-I0"],
        "{(~): 1} | keys",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "[\"null\"]\n",
    ),
    // yq: "null\n"
    (
        &["-o=json", "-I0"],
        "{(~): 1} | .null",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "1\n",
    ),
    // yq: "1\n"
    (
        &["-o=json", "-I0"],
        "{(~): 1} | .[\"~\"]",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "null\n",
    ),
    // yq: "{\"~\":1}\n"
    (
        &["-o=json", "-I0"],
        "~ as $y | {($y): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"null\":1}\n",
    ),
    // yq: "{\"~\":1}\n"
    (
        &["-o=json", "-I0"],
        "[{\"key\": ~, \"value\": 1}] | from_entries",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"null\":1}\n",
    ),
    // yq: "m: {\"~\": c, ~: 5}\n"
    (
        &[],
        ".m += {(~): 5}",
        "m: {\"~\": c}\n",
        "m: {\"~\": c, null: 5}\n",
    ),
    // yq: "{\"~\": c, ~: 5}\n"
    (
        &[],
        ".m + {(~): 5}",
        "m: {\"~\": c}\n",
        "{\"~\": c, null: 5}\n",
    ),
    // As yq since #2802 kept a null's spelling.
    (&[], "{(.a): 1}", "a: ~\n", "~: 1\n"),
    (&["-o=json", "-I0"], "{(.a): 1}", "a: ~\n", "{\"~\":1}\n"),
    // yq: "{\"m\":{\"a\":1},\"e\":{},\"s\":[1,2],\"x\":{\"~\":1}}\n"
    (
        &["-o=json", "-I0"],
        ".x = {(~): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"m\":{\"a\":1},\"e\":{},\"s\":[1,2],\"x\":{\"null\":1}}\n",
    ),
    // yq: "{\"m\":{\"a\":1},\"e\":{},\"s\":[1,2],\"x\":{\"~\":1}}\n"
    (
        &["-o=json", "-I0"],
        ".x |= {(~): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"m\":{\"a\":1},\"e\":{},\"s\":[1,2],\"x\":{\"null\":1}}\n",
    ),
    // yq: "{\"m\":{\"~\":1},\"e\":{},\"s\":[1,2]}\n"
    (
        &["-o=json", "-I0"],
        ".m = {~: 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"m\":{\"null\":1},\"e\":{},\"s\":[1,2]}\n",
    ),
    // yq: "{\"m\":1,\"a\":{\"~\":1}}\n"
    (
        &["-o=json", "-I0"],
        "(.a, .a.null) |= {(~): 1}",
        "m: 1\n",
        "{\"m\":1,\"a\":{\"null\":{\"null\":1}}}\n",
    ),
    // yq: "m: 1\na:\n  ~: 1\n"
    (
        &["-o=yaml"],
        "(.a, .a.null) |= {(~): 1}",
        "m: 1\n",
        "m: 1\na:\n  null:\n    null: 1\n",
    ),
    // yq: "{\"~\":1}\n"
    (
        &["-o=json", "-I0"],
        "del(.m) | {(~): 1}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "{\"null\":1}\n",
    ),
    // yq: "{\"~\":2}\n{\"null\":1,\"~\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(~, null): .a, ~: .b}",
        "a: 1\nb: 2\n",
        "{\"null\":2}\n{\"null\":2}\n",
    ),
    // yq: "{\"~\":2}\n{\"null\":1,\"~\":2}\n"
    (
        &["-o=json", "-I0"],
        "{((~, null)): 1, ~: 2}",
        "a: 1\nb: 2\n",
        "{\"null\":2}\n{\"null\":2}\n",
    ),
    // yq: "{\"~\":1,\"null\":2}\n{\"~\":2}\n"
    (
        &["-o=json", "-I0"],
        "{~: 1, (null, ~): 2}",
        "a: 1\nb: 2\n",
        "{\"null\":2}\n{\"null\":2}\n",
    ),
    // yq: "{\"~\":2}\n{\"null\":1,\"~\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(~, null): 1, (~): 2}",
        "a: 1\nb: 2\n",
        "{\"null\":2}\n{\"null\":2}\n",
    ),
    // yq: "~: 2\nnull: 1\n~: 2\n"
    (
        &[],
        "{(~, null): .a, ~: .b}",
        "a: 1\nb: 2\n",
        "null: 2\nnull: 2\n",
    ),
    // yq: "{\"~\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(~): 1, (.a): 2}",
        "a: ~\n",
        "{\"null\":1,\"~\":2}\n",
    ),
    // yq: "{\"~\":1,\"null\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(~): 1, (.nope): 2}",
        "a: ~\n",
        "{\"null\":2}\n",
    ),
    // yq: "{\"~\":2}\n"
    (
        &["-o=json", "-I0"],
        "{(.a): 1, (~): 2}",
        "a: ~\n",
        "{\"~\":1,\"null\":2}\n",
    ),
    // yq: "{\"a\":null,\"q\":{\"~\":2}}\n"
    (
        &["-o=json", "-I0"],
        ".q = {(~): 1, (.a): 2}",
        "a: ~\n",
        "{\"a\":null,\"q\":{\"null\":1,\"~\":2}}\n",
    ),
];

/// `(args, filter, input, output)`: recorded differences from yq in a form #8125 changed.
const RECORDED_ROWS: &[(&[&str], &str, &str, &str)] = &[
    // yq: "~: 1\n"
    (&["-p=json", "-o=yaml"], "{(~): 1}", "{}\n", "\"~\": 1\n"),
    // yq: "\"~\": 2\n"
    (
        &[],
        "{(~): 1, \"~\": 2}",
        "m: {a: 1}\ne: {}\ns: [1, 2]\n",
        "~: 2\n",
    ),
];

fn assert_prints(rows: &[(&[&str], &str, &str, &str)]) -> Result<()> {
    for &(args, filter, input, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{args:?} {filter} on {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_tilde_key_is_the_key_tilde_8125() -> Result<()> {
    assert_prints(TILDE_ROWS)
}

#[test]
fn a_container_key_is_empty_in_json_8125() -> Result<()> {
    assert_prints(CONTAINER_ROWS)
}

#[test]
fn rows_main_already_matched_are_unchanged_8125() -> Result<()> {
    assert_prints(KEPT_ROWS)
}

#[test]
fn a_container_key_yq_does_not_print_as_empty_is_refused_8125() -> Result<()> {
    for &(args, filter, input) in RAISE_ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 1),
            "{args:?} {filter} on {input:?}"
        );
        assert!(stderr.contains("as object key"), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn recorded_differences_8125() -> Result<()> {
    assert_prints(UNCHANGED_ROWS)?;
    assert_prints(RECORDED_ROWS)
}

/// `-i` writes a `~` key a read-only filter builds, as yq does; under a write the key is `null`,
/// as on main.
#[test]
fn an_in_place_run_spells_the_tilde_key_8125() -> Result<()> {
    for (filter, expected) in [
        ("{~: 1}", "~: 1\n"),
        (".m = {~: 1}", "m: {null: 1}\n"),
        // yq answers `~: 2`, then `null: 1` and `~: 2`: a `null` beside a `~` keeps them all `null`.
        ("{(~, null): 1, ~: 2}", "null: 2\nnull: 2\n"),
    ] {
        let file = NamedTempFile::new()?;
        std::fs::write(file.path(), "m: {a: 1}\n")?;
        let path = file.path().to_str().expect("a UTF-8 temporary path");
        let (stdout, code) = run_yq_file(filter, path, &["-i"])?;
        assert_eq!((stdout.as_str(), code), ("", 0), "{filter}");
        assert_eq!(std::fs::read_to_string(file.path())?, expected, "{filter}");
    }
    Ok(())
}

/// A container key is refused under `-i`, which leaves the file as it was.
#[test]
fn an_in_place_run_with_a_container_key_leaves_the_file_8125() -> Result<()> {
    let input = "x: &x {p: 1}\ny: *x\nm: {a: 1}\n";
    for filter in [
        "{(.m): 1}",
        ".q = {(.m): 1}",
        "{(.y): 1, (.m): 2}",
        "{(.y): 1, \"x\": 2}",
        ".zz.a = 1 | {(.zz): 1}",
        ".y | with_entries(.value = 2), {(.m): 1}",
    ] {
        let file = NamedTempFile::new()?;
        std::fs::write(file.path(), input)?;
        let path = file.path().to_str().expect("a UTF-8 temporary path");
        let (stdout, code) = run_yq_file(filter, path, &["-i", "-o=json"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert_eq!(std::fs::read_to_string(file.path())?, input, "{filter}");
    }
    Ok(())
}

/// Every file has to be YAML or JSON by its extension, or `-p` has to say so: another decoder's
/// collections can carry the text `null` as yq's keys.
#[test]
fn a_container_key_needs_yaml_or_json_input_8125() -> Result<()> {
    let dir = tempfile::TempDir::new()?;
    for (name, text) in [
        ("a.yaml", "m: {a: 1}\n"),
        ("b.json", "{\"m\": {\"a\": 1}}\n"),
        ("c.toml", "[m]\na = 1\n"),
        ("d.properties", "m.a = 1\n"),
    ] {
        std::fs::write(dir.path().join(name), text)?;
    }
    let run = |files: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-o=json", "-I0", "{(.m): 1}"])
            .args(files)
            .current_dir(dir.path())
            .output()
    };
    for files in [&["a.yaml"][..], &["b.json"], &["a.yaml", "a.yaml"]] {
        let output = run(files)?;
        assert_eq!(output.status.code(), Some(0), "{files:?}");
        assert!(output.stdout.starts_with(b"{\"\":1}\n"), "{files:?}");
    }
    for files in [
        &["c.toml"][..],
        &["d.properties"],
        &["a.yaml", "c.toml"],
        &["a.yaml", "d.properties"],
    ] {
        let output = run(files)?;
        assert_eq!(output.status.code(), Some(1), "{files:?}");
        assert!(
            String::from_utf8(output.stderr)?.contains("as object key"),
            "{files:?}"
        );
    }
    Ok(())
}

/// `--split-exp` reads each result to name its file, so the keys stay as they were: the name here
/// is the value under `null`, which the key `~` would not hold.
#[test]
fn split_exp_reads_the_result_so_the_key_stays_8125() -> Result<()> {
    let dir = tempfile::TempDir::new()?;
    let name = format!("\"{}/\" + .null", dir.path().display());
    let (_, stderr, code) =
        run_yq_stdin_with_stderr("{(~): \"out\"}", "a: 1\n", &["--split-exp", &name])?;
    assert_eq!(code, 0, "{stderr}");
    assert!(dir.path().join("out.yml").exists(), "{stderr}");
    Ok(())
}

/// jq 1.7.1 has no `~`, and refuses a container key in either position.
#[test]
fn jq_mode_is_unchanged_8125() -> Result<()> {
    for (filter, error) in [
        (
            "[1] as $y | {($y): 1}",
            "Cannot use array ([1]) as object key",
        ),
        (
            "{\"a\":1} as $y | {$y: 1}",
            "Cannot use object ({\"a\":1}) as object key",
        ),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, "null", &["-c"])?;
        assert_eq!((stdout.as_str(), code), ("", 5), "{filter}");
        assert!(stderr.contains(error), "{filter}: {stderr}");
    }
    let (stdout, _, code) = run_jq_stdin_with_stderr("{(~): 1}", "null", &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("", 3));
    Ok(())
}
