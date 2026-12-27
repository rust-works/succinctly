//! #6933: navigated writes on aliased documents encoded via `to_yaml`/`@yaml`/`tostring`,
//! `explode(.)` on bare flow aliases, mid-pipe and nested YAML encoding of navigated writes,
//! and flow mapping style in built-value object `+` and `*`.
//!
//! Every expected output was captured live from pinned yq v4.53.3, except dangling aliases and
//! dangling `<<` merges in navigated writes on aliased documents, which expand soundly per
//! ADR-0018 rule 4(a) and #8909.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const D_SIB: &str = "a: &a 1\nb: {x: 1, y: 1} # bc\n";
const D_ANC: &str = "b: &a {x: 1, y: 1}\nc: *a\n";
const D_SELF: &str = "a: &a {p: 1}\nb: {x: &k {r: 2}, y: *k}\n";
const D_NEST: &str = "a: &a {p: 1}\nb: {x: *a}\n";
const D_TWO: &str = "a: &a {p: 1}\nb: {x: *a, z: *a}\n";
const D_BARE: &str = "a: &a {p: 1, q: [1]}\nb: *a\n";
const D_BARE_C: &str = "a: &a {p: 1, q: [1]} # ac\nb: *a # bc\n";
const D_BARE_ARR: &str = "a: &a [1, 2]\nb: *a\n";
const D_ARR: &str = "a: &a [1, 2]\nb: [*a, 3]\n";
const D_BLOCK: &str = "a: &a\n  p: 1\nb:\n  x: *a\n";
const D_MERGE: &str = "a: &a {p: 1}\nb: {<<: *a, y: 2}\n";
const D_SCALAR: &str = "a: &a 1\nb: *a\n";

const BASIC: &str = "o: {p: 1, q: [1]}\nl: [1, 2]\n";
const COMMENTED: &str = "o: {p: 1, q: [1]} # oc\nl: [1, 2] # lc\n";
const MULTIDOC: &str = "o: {p: 1, q: [1]}\n---\no: {p: 2, q: [3]}\n";

const FM: &str = "b: 2 # cb\nsub_fm: {x: 1} # csfm\nfm: {k: 1, j: 'r'}\npf: {k: 1}\nfm2: {j: 9, z: 3}\nbm:\n  k: 1\n  j: 'r'\nem: {}\nn1:\n  sub_bm:\n    a: 1\n  sub_fm: {a: 1}\n  sub_em: {}\nn2:\n  sub_bm: {b: 2}\n  sub_fm:\n    b: 2\n  sub_em: {b: 2}\n";

fn check(rows: &[(&str, &[&str], &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, flags, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter} over {doc:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn aliased_nav_writes_and_bare_alias_explode_in_yaml_encoders_6933() -> Result<()> {
    check(&[
        // Exact yq v4.53.3 matches on aliased documents.
        (D_SIB, &[], ".b | .y = 2 | to_yaml", "{x: 1, y: 2} # bc\n\n"),
        (D_SIB, &[], ".b | del(.x) | to_yaml", "{y: 1} # bc\n\n"),
        (D_SIB, &[], ".b | .y |= . + 1 | to_yaml", "{x: 1, y: 2} # bc\n\n"),
        (D_SIB, &[], ".b | .y = 2 | @yaml", "{x: 1, y: 2} # bc\n\n"),
        (D_SIB, &[], ".b | .y = 2 | tostring", "{x: 1, y: 2} # bc\n"),
        (D_SIB, &[], "\"\\(.b | .y = 2)\"", "{x: 1, y: 2} # bc\n"),
        (D_SIB, &["-o=json"], ".b | .y = 2 | to_yaml", "\"{x: 1, y: 2} # bc\\n\"\n"),
        (D_SIB, &["-P"], ".b | .y = 2 | to_yaml", "{x: 1, y: 2} # bc\n\n"),
        (D_ANC, &[], ".b | .y = 2 | to_yaml", "&a {x: 1, y: 2}\n\n"),
        (D_ANC, &[], ".b | del(.x) | to_yaml", "&a {y: 1}\n\n"),
        (D_ANC, &[], ".b | .y |= . + 1 | to_yaml", "&a {x: 1, y: 2}\n\n"),
        (D_ANC, &["-o=json"], ".b | .y = 2 | to_yaml", "\"&a {x: 1, y: 2}\\n\"\n"),
        (D_ANC, &["-P"], ".b | .y = 2 | to_yaml", "&a {x: 1, y: 2}\n\n"),
        (D_SELF, &[], ".b | .y = 2 | to_yaml", "{x: &k {r: 2}, y: 2}\n\n"),
        (D_SELF, &[], ".b | .x.r = 9 | to_yaml", "{x: &k {r: 9}, y: *k}\n\n"),
        (D_NEST, &[], ".b | del(.x) | to_yaml", "{}\n\n"),
        (D_SCALAR, &[], ".a | .y = 2 | to_yaml", "1\n\n"),
        (D_SIB, &[], ".missing | .y = 2 | to_yaml", "y: 2\n\n"),
        (D_SIB, &[], ".b | .x + 1 | to_yaml", "2\n\n"),
        // Sound dangling-alias and dangling-merge expansion per ADR-0018 rule 4(a) (#8909).
        (D_NEST, &[], ".b | .y = 2 | to_yaml", "{x: {p: 1}, y: 2}\n\n"),
        (D_NEST, &[], ".b | .y |= . + 1 | to_yaml", "{x: {p: 1}, y: 1}\n\n"),
        (D_NEST, &[], ".b | .y = 2 | @yaml", "{x: {p: 1}, y: 2}\n\n"),
        (D_NEST, &[], ".b | .y = 2 | tostring", "{x: {p: 1}, y: 2}\n"),
        (D_NEST, &["-o=json"], ".b | .y = 2 | to_yaml", "\"{x: {p: 1}, y: 2}\\n\"\n"),
        (D_NEST, &["-P"], ".b | .y = 2 | to_yaml", "{x: {p: 1}, y: 2}\n\n"),
        (D_TWO, &[], ".b | .x.p = 9 | to_yaml", "{x: {p: 9}, z: {p: 9}}\n\n"),
        (D_BARE, &[], ".b | .y = 2 | to_yaml", "{p: 1, q: [1], y: 2}\n\n"),
        (D_BARE, &[], ".b | del(.p) | to_yaml", "{q: [1]}\n\n"),
        (D_BARE, &[], ".b | .q[0] = 9 | to_yaml", "{p: 1, q: [9]}\n\n"),
        (D_BARE, &[], "\"\\(.b | .y = 2)\"", "{p: 1, q: [1], y: 2}\n"),
        (D_SELF, &[], ".b | del(.x) | to_yaml", "{y: {r: 2}}\n\n"),
        (D_ARR, &[], ".b | .[1] = 9 | to_yaml", "[[1, 2], 9]\n\n"),
        (D_ARR, &[], ".b | .[0][0] = 9 | to_yaml", "[[9, 2], 3]\n\n"),
        (D_BLOCK, &[], ".b | .y = 2 | to_yaml", "x:\n  p: 1\ny: 2\n\n"),
        (D_MERGE, &[], ".b | .y = 3 | to_yaml", "{p: 1, y: 3}\n\n"),
        (D_MERGE, &[], ".b | .p = 9 | to_yaml", "{p: 9, y: 2}\n\n"),
        // `explode(.)` on bare aliases targeting flow containers.
        (D_BARE, &[], ".b | explode(.) | to_yaml", "{p: 1, q: [1]}\n\n"),
        (D_BARE, &[], ".b | explode(.) | tostring", "{p: 1, q: [1]}\n"),
        (D_BARE, &["-o=json"], ".b | explode(.) | to_yaml", "\"{p: 1, q: [1]}\\n\"\n"),
        (D_BARE, &["-P"], ".b | explode(.) | to_yaml", "{p: 1, q: [1]}\n\n"),
        (D_BARE, &[], "explode(.) | to_yaml", "a: {p: 1, q: [1]}\nb: {p: 1, q: [1]}\n\n"),
        (D_BARE_C, &[], ".b | explode(.) | to_yaml", "{p: 1, q: [1]} # bc\n\n"),
        (D_BARE_C, &[], "explode(.) | to_yaml", "a: {p: 1, q: [1]} # ac\nb: {p: 1, q: [1]} # bc\n\n"),
        (D_BARE_ARR, &[], ".b | explode(.) | to_yaml", "[1, 2]\n\n"),
        (D_BARE_ARR, &[], "explode(.) | to_yaml", "a: [1, 2]\nb: [1, 2]\n\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn mid_pipe_and_nested_yaml_encoding_of_nav_writes_6933() -> Result<()> {
    check(&[
        (BASIC, &[], "{\"s\": (.o | .p = 5 | to_yaml)}", "s: |\n  {p: 5, q: [1]}\n"),
        (BASIC, &["-o=json"], "{\"s\": (.o | .p = 5 | to_yaml)}", "{\n  \"s\": \"{p: 5, q: [1]}\\n\"\n}\n"),
        (BASIC, &["-P"], "{\"s\": (.o | .p = 5 | to_yaml)}", "s: |\n  {p: 5, q: [1]}\n"),
        (BASIC, &[], "{\"s\": (.o | .p = 5 | tostring)}", "s: \"{p: 5, q: [1]}\"\n"),
        (BASIC, &["-P"], "{\"s\": (.o | .p = 5 | tostring)}", "s: '{p: 5, q: [1]}'\n"),
        (BASIC, &["-o=json"], "{\"s\": (.o | .p = 5 | tostring)}", "{\n  \"s\": \"{p: 5, q: [1]}\"\n}\n"),
        (COMMENTED, &[], "{\"s\": (.o | .p = 5 | to_yaml)}", "s: |\n  {p: 5, q: [1]} # oc\n"),
        (COMMENTED, &[], "{\"s\": (.o | .p = 5 | to_yaml), \"t\": (.l | .[0] = 9 | to_yaml)}", "s: |\n  {p: 5, q: [1]} # oc\nt: |\n  [9, 2] # lc\n"),
        (COMMENTED, &["-o=json"], "{\"s\": (.o | .p = 5 | to_yaml)}", "{\n  \"s\": \"{p: 5, q: [1]} # oc\\n\"\n}\n"),
        (COMMENTED, &["-o=props"], "{\"s\": (.o | .p = 5 | to_yaml)}", "s = {p: 5, q: [1]} # oc\\n\n"),
        (COMMENTED, &[], "[.o | .p = 5 | to_yaml]", "- |\n  {p: 5, q: [1]} # oc\n"),
        (BASIC, &[], ".o | .p = 5 | to_yaml | length", "15\n"),
        (BASIC, &["-o=json"], ".o | .p = 5 | to_yaml | length", "15\n"),
        (BASIC, &[], ".o | .p = 5 | tostring | length", "14\n"),
        (COMMENTED, &[], ".o | .p = 5 | to_yaml | length", "20\n"),
        (COMMENTED, &[], ".o | del(.p) | to_yaml | length", "14\n"),
        (COMMENTED, &["-o=json"], ".o | del(.p) | to_yaml | length", "14\n"),
        (BASIC, &[], "\"x=\\(.o | .p = 5)\"", "x={p: 5, q: [1]}\n"),
        (BASIC, &["-o=json"], "\"x=\\(.o | .p = 5)\"", "\"x={p: 5, q: [1]}\"\n"),
        (COMMENTED, &[], "\"x=\\(.o | .p = 5)\"", "x={p: 5, q: [1]} # oc\n"),
        (COMMENTED, &[], "\"x=\\(.o | .p = 5) y=\\(.l | .[0] = 9)\"", "x={p: 5, q: [1]} # oc y=[9, 2] # lc\n"),
        (BASIC, &[], "\"x=\\(.o | .p = 5 | select(false))\"", "x=\n"),
        (MULTIDOC, &[], "{\"s\": (.o | .p = 5 | to_yaml)}", "s: |\n  {p: 5, q: [1]}\n---\ns: |\n  {p: 5, q: [3]}\n"),
        ("{\"o\":{\"p\":1,\"q\":[1]}}", &["-p", "json"], "{\"s\": (.o | .p = 5 | to_yaml)}", "s: |\n  p: 5\n  q:\n    - 1\n"),
        ("o: 1\n", &[], ".o | .p = 5 | to_yaml | length", "2\n"),
    ])?;
    for expr in [
        "{\"s\": (.o | .p = error(\"boom\") | to_yaml)}",
        ".o | .p = 5 | to_yaml | error(\"boom\")",
    ] {
        let (_, _, code) = run_yq_stdin_with_stderr(expr, BASIC, &[])?;
        assert_eq!(code, 1, "{expr}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn flow_mapping_style_in_built_value_add_and_mul_6933() -> Result<()> {
    check(&[
        (FM, &[], ".fm as $v | $v + {\"y\": 2}", "{k: 1, j: 'r', y: 2}\n"),
        (FM, &[], ".fm as $v | $v + {\"y\": .b}", "{k: 1, j: 'r', y: 2, # cb\n}\n"),
        (FM, &[], ".fm as $v | $v + {\"a\": 1, \"y\": .sub_fm}", "{k: 1, j: 'r', a: 1, y: {x: 1} # csfm\n}\n"),
        (FM, &[], ".fm as $v | {\"y\": .b} + $v", "y: 2 # cb\nk: 1\nj: 'r'\n"),
        (FM, &[], ".fm as $v | $v + .fm2", "{k: 1, j: 9, z: 3}\n"),
        (FM, &[], ".fm as $v | $v + .bm", "{k: 1, j: 'r'}\n"),
        (FM, &[], ".bm as $v | $v + .fm", "k: 1\nj: 'r'\n"),
        (FM, &[], ".em as $v | $v + {\"y\": .b}", "y: 2 # cb\n"),
        (FM, &[], ".fm as $v | $v + {}", "{k: 1, j: 'r'}\n"),
        (FM, &[], ".fm as $v | $v + {\"y\": 2} + {\"z\": 3}", "{k: 1, j: 'r', y: 2, z: 3}\n"),
        (FM, &[], ".pf as $v | $v + {\"y\": 2}", "{k: 1, y: 2}\n"),
        (FM, &[], ".fm as $v | $v + {\"y\": .b} | to_yaml", "{k: 1, j: 'r', y: 2, # cb\n}\n\n"),
        (FM, &["-P"], ".fm as $v | $v + {\"y\": .b}", "k: 1\nj: r\ny: 2 # cb\n"),
        (FM, &["-o=json"], ".fm as $v | $v + {\"y\": .b}", "{\n  \"k\": 1,\n  \"j\": \"r\",\n  \"y\": 2\n}\n"),
        (FM, &[], ".fm as $v | $v * {\"y\": .b}", "{k: 1, j: 'r', y: 2, # cb\n}\n"),
        (FM, &[], ".fm as $v | $v * {\"a\": 1, \"y\": .sub_fm}", "{k: 1, j: 'r', a: 1, y: {x: 1} # csfm\n}\n"),
        (FM, &[], ".fm as $v | {\"y\": .b} * $v", "{y: 2, # cb\n  k: 1, j: 'r'}\n"),
        (FM, &[], ".fm as $v | $v * .bm", "{k: 1, j: 'r'}\n"),
        (FM, &[], ".bm as $v | $v * .fm", "{k: 1, j: 'r'}\n"),
        (FM, &[], ".bm as $v | $v * .em", "{k: 1, j: 'r'}\n"),
        (FM, &[], ".bm as $v | $v * {}", "k: 1\nj: 'r'\n"),
        (FM, &[], ".em as $v | $v * .fm", "k: 1\nj: 'r'\n"),
        (FM, &[], ".fm as $v | $v * {}", "{k: 1, j: 'r'}\n"),
        (FM, &[], ".pf as $v | $v * {\"y\": 2}", "{k: 1, y: 2}\n"),
        (FM, &[], ".n1 as $v | $v * .n2", "sub_bm: {a: 1, b: 2}\nsub_fm: {a: 1, b: 2}\nsub_em:\n  b: 2\n"),
        (FM, &[], ".fm as $v | $v * {\"y\": .b} | to_yaml", "{k: 1, j: 'r', y: 2, # cb\n}\n\n"),
        (FM, &["-P"], ".fm as $v | $v * {\"y\": .b}", "k: 1\nj: r\ny: 2 # cb\n"),
        (FM, &["-o=json"], ".fm as $v | $v * {\"y\": .b}", "{\n  \"k\": 1,\n  \"j\": \"r\",\n  \"y\": 2\n}\n"),
        ("{\"fm\":{\"k\":1}}", &["-p", "json"], ".fm as $v | $v + {\"y\": 2}", "k: 1\ny: 2\n"),
    ])
}
