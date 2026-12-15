//! #8935: in yq mode, a `//` write target (`=`, `|=`, `+=`, `-=`, `*=`, `//=` under
//! `--jq-extensions`) whose left operand navigates an absent path and falls through to a
//! variable-rooted operand (a no-op write target) auto-creates the walked left path(s) in source
//! order (`missing: null`, `missing: {sub: null}`, `arr: [1, null, null]`, `missing: []`), while
//! leaving existing falsy leaves untouched, propagating errors, preserving YAML comments/aliases,
//! and keeping `del(...)`, `sort_keys(...)`, and jq mode unaffected.
//!
//! Every expected output and exit status below was captured live from pinned `yq` v4.53.3
//! (`-o=json -I=0`, plus default YAML for comments, flow style, multi-doc, `--eval-all`, `-i`,
//! and alias preservation) and `/usr/bin/jq` 1.7.1 for jq mode.

use std::io::Write as _;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_file, run_yq_stdin_with_stderr};

const MAP: &str = "a: {b: 1}\nc: {b: 1}\n";
const MAP_JSON: &str = "{\"a\":{\"b\":1},\"c\":{\"b\":1}}\n";
const MAP_MISSING: &str = "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":null}\n";
const MAP_F: &str = "a: {b: 1, f: false, n: null}\nc: {b: 1}\nf: false\nn: null\n";
const MAP_F_JSON: &str =
    "{\"a\":{\"b\":1,\"f\":false,\"n\":null},\"c\":{\"b\":1},\"f\":false,\"n\":null}\n";
const MAP_F_MISSING: &str =
    "{\"a\":{\"b\":1,\"f\":false,\"n\":null},\"c\":{\"b\":1},\"f\":false,\"n\":null,\"missing\":null}\n";
const ARR_1: &str = "a: {b: 1}\narr: [1]\n";
const ARR_0: &str = "a: {b: 1}\narr: []\n";
const ARR_M: &str = "a: {b: 1}\n";
const ANC: &str = "a: &anc {b: 1}\nd: *anc\nc: {b: 1}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, JSON)
}

/// Core `(.missing // $y.b)` vivification across `=`, `|=`, `+=`, `*=`, `//=` (`--jq-extensions`),
/// outer bindings, constructions, nested paths, arrays, `.missing[]`, existing falsy/truthy
/// values, and scalar traversal no-ops.
#[test]
fn alt_var_vivifies_left_paths_8935() -> Result<()> {
    for (filter, doc, expected) in [
        // Core operators on missing key
        ("(.a as $y | (.missing // $y.b)) = 5", MAP, MAP_MISSING),
        ("(.a as $y | (.missing // $y.b)) |= 5", MAP, MAP_MISSING),
        ("(.a as $y | (.missing // $y.b)) += 5", MAP, MAP_MISSING),
        ("(.a as $y | (.missing // $y.b)) |= . + 1", MAP, MAP_MISSING),
        ("(.a as $y | (.missing // $y.b)) = (1, 2)", MAP, MAP_MISSING),
        (
            "(.a as $y | (.missing // $y.b)) = select(false)",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | (.missing // $y.b)) = (keys | length)",
            MAP,
            MAP_MISSING,
        ),
        ("(.a as $y | (.missing // $y.b)) = .", MAP, MAP_MISSING),
        ("(.a as $y | (.missing // $y)) = 5", MAP, MAP_MISSING),
        ("(.a as $y | (.missing // $y)) |= 5", MAP, MAP_MISSING),
        ("(null as $y | (.missing // $y)) = 5", MAP, MAP_MISSING),
        ("(false as $y | (.missing // $y)) = 5", MAP, MAP_MISSING),
        ("(null as $y | (.missing // $y)) |= 5", MAP, MAP_MISSING),
        ("(false as $y | (.missing // $y)) |= 5", MAP, MAP_MISSING),
        // Outer bindings (direct, inside pipe, inside constructions)
        (".a as $y | ((.missing // $y.b) = 5)", MAP, MAP_MISSING),
        (".a as $y | ((.missing // $y.b) |= 5)", MAP, MAP_MISSING),
        (".a as $y | ((.missing // $y.b) += 5)", MAP, MAP_MISSING),
        (
            ".a as $y | [(.missing // $y.b) = 5]",
            MAP,
            "[{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":null}]\n",
        ),
        (
            ".a as $y | {\"k\": ((.missing // $y.b) = 5)}",
            MAP,
            "{\"k\":{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":null}}\n",
        ),
        (
            ".a as $y | .c | ((.missing // $y.b) = 5)",
            MAP,
            "{\"b\":1,\"missing\":null}\n",
        ),
        // Nested missing paths, dynamic keys, optional `?`
        (
            "(.a as $y | (.missing.sub // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":{\"sub\":null}}\n",
        ),
        (
            "(.a as $y | (.missing.sub // $y.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":{\"sub\":null}}\n",
        ),
        (
            "(.a as $y | (.missing.sub.deep // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":{\"sub\":{\"deep\":null}}}\n",
        ),
        (
            "(.a as $y | (.a.missing // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1,\"missing\":null},\"c\":{\"b\":1}}\n",
        ),
        (
            "(.a as $y | (.a.missing // $y.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1,\"missing\":null},\"c\":{\"b\":1}}\n",
        ),
        (
            "(.a as $y | (.a.missing.sub // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1,\"missing\":{\"sub\":null}},\"c\":{\"b\":1}}\n",
        ),
        ("(.a as $y | (.missing? // $y.b)) = 5", MAP, MAP_MISSING),
        (
            "(.a as $y | (.[\"missing\"] // $y.b)) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | (.[\"k\" + \"1\"] // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"k1\":null}\n",
        ),
        (
            "(.a as $y | (.a[\"missing\"] // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1,\"missing\":null},\"c\":{\"b\":1}}\n",
        ),
        (
            "(.a as $y | (.[\"0\"] // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"0\":null}\n",
        ),
        (
            "(.a as $y | (.[0] // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"0\":null}\n",
        ),
        // Arrays & missing iteration
        (
            "(.a as $y | (.arr[2] // $y.b)) = 5",
            ARR_1,
            "{\"a\":{\"b\":1},\"arr\":[1,null,null]}\n",
        ),
        (
            "(.a as $y | (.arr[2] // $y.b)) |= 5",
            ARR_1,
            "{\"a\":{\"b\":1},\"arr\":[1,null,null]}\n",
        ),
        (
            "(.a as $y | (.arr[2] // $y.b)) = 5",
            ARR_0,
            "{\"a\":{\"b\":1},\"arr\":[null,null,null]}\n",
        ),
        (
            "(.a as $y | (.arr[2] // $y.b)) = 5",
            ARR_M,
            "{\"a\":{\"b\":1},\"arr\":[null,null,null]}\n",
        ),
        (
            "(.a as $y | (.arr[0] // $y.b)) = 5",
            ARR_0,
            "{\"a\":{\"b\":1},\"arr\":[null]}\n",
        ),
        (
            "(.a as $y | (.arr[0].x // $y.b)) = 5",
            ARR_0,
            "{\"a\":{\"b\":1},\"arr\":[{\"x\":null}]}\n",
        ),
        (
            "(.a as $y | (.arr[2].x // $y.b)) = 5",
            ARR_1,
            "{\"a\":{\"b\":1},\"arr\":[1,null,{\"x\":null}]}\n",
        ),
        (
            "(.a as $y | (.arr[] // $y.b)) = 5",
            ARR_0,
            "{\"a\":{\"b\":1},\"arr\":[]}\n",
        ),
        (
            "(.a as $y | (.missing[] // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        (
            "(.a as $y | (.missing.sub[] // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":{\"sub\":[]}}\n",
        ),
        (
            "(.a as $y | ((.missing[] | .sub) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        (
            "(.a as $y | (.missing[] // ($y | select(false)))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        (
            "(.a as $y | (.missing[] // $y.missing)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        (
            "(.a as $y | (.missing[] // $y.missing)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        (
            "(.a as $y | (.missing.sub[1] // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":{\"sub\":[null,null]}}\n",
        ),
        (
            "(.a as $y | (.missing[1] // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[null,null]}\n",
        ),
        // Null / scalar / array roots
        ("(1 as $y | (.missing // $y)) = 5", "null\n", "{\"missing\":null}\n"),
        ("(1 as $y | (.missing // $y)) = 5", "5\n", "5\n"),
        ("(1 as $y | (.[2] // $y)) = 5", "[1]\n", "[1,null,null]\n"),
        ("(1 as $y | (.[2] // $y)) = 5", "null\n", "[null,null,null]\n"),
        ("(1 as $y | (.[] // $y)) = 5", "null\n", "[]\n"),
        // Existing falsy left values must NOT be clobbered; stepping into null vivifies a map
        ("(.a as $y | (.f // $y.b)) = 5", MAP_F, MAP_F_JSON),
        ("(.a as $y | (.f // $y.b)) |= 5", MAP_F, MAP_F_JSON),
        ("(.a as $y | (.n // $y.b)) = 5", MAP_F, MAP_F_JSON),
        ("(.a as $y | (.n // $y.b)) |= 5", MAP_F, MAP_F_JSON),
        (
            "(.a as $y | (.n.sub // $y.b)) = 5",
            MAP_F,
            "{\"a\":{\"b\":1,\"f\":false,\"n\":null},\"c\":{\"b\":1},\"f\":false,\"n\":{\"sub\":null}}\n",
        ),
        ("(.a as $y | (.f.sub // $y.b)) = 5", MAP_F, MAP_F_JSON),
        // Existing truthy left values still write normally
        (
            "(.a as $y | (.c.b // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (.c.b // $y.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        // Non-container scalar traversal on left is a no-op
        ("(.a as $y | (.c.b.missing // $y.b)) = 5", MAP, MAP_JSON),
        ("(.a as $y | (.c.b.missing // $y.b)) |= 5", MAP, MAP_JSON),
        ("(.a as $y | (.c.b.missing // $y.b)) -= 1", MAP, MAP_JSON),
        ("(.a as $y | (.c.b.missing // $y.b)) *= 2", MAP, MAP_JSON),
        ("(.a as $y | (.c.b[0] // $y.b)) = 5", MAP, MAP_JSON),
        ("(.a as $y | (.c.b.missing? // $y.b)) = 5", MAP, MAP_JSON),
        // Non-path left (literal null/false, var-rooted left) does not create anything
        ("(.a as $y | (null // $y.b)) = 5", MAP, MAP_JSON),
        ("(.a as $y | (false // $y.b)) = 5", MAP, MAP_JSON),
        (
            "(.a as $x | .c as $y | ($x.missing // $y.b)) = 5",
            MAP,
            MAP_JSON,
        ),
    ] {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter} on {doc:?}"
        );
    }

    // `//=` requires `--jq-extensions` in yq mode (#6981) and matches `|=` vivification.
    let (out, err, code) = run_yq_stdin_with_stderr(
        "(.a as $y | (.missing // $y.b)) //= 5",
        MAP,
        &["-o=json", "-I=0", "--jq-extensions"],
    )?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, MAP_MISSING, ""));
    Ok(())
}

/// Right-side missing/falsy/empty/multi branches, chained/nested `//`, commas, `select(false)` on
/// the left, pipes before/after `//`, RHS observing vivified keys, `del(...)`, and `sort_keys`.
#[test]
fn alt_var_combinators_key_order_and_non_vivifying_forms_8935() -> Result<()> {
    for (filter, doc, expected) in [
        // Right side missing / falsy / empty / multi
        (
            "(.a as $y | (.missing // $y.missing)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":5}\n",
        ),
        (
            "(.a as $y | (.missing // $y.missing)) |= 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | (.missing // $y.missing)) += 5",
            MAP,
            MAP_MISSING,
        ),
        (
            ".a as $y | ((.missing // $y.missing) = 5)",
            MAP,
            MAP_MISSING,
        ),
        (
            ".a as $y | ((.missing // $y.missing) |= 5)",
            MAP,
            MAP_MISSING,
        ),
        (
            ".a as $y | ((.missing // $y.missing) += 5)",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | (.missing // ($y | select(false)))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":5}\n",
        ),
        (
            "(.a as $y | (.missing // ($y | select(false)))) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":5}\n",
        ),
        (
            "(.a as $y | (.missing // ($y.missing, $y.b))) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | (.missing // ($y.missing, $y.b))) |= 5",
            MAP,
            MAP_MISSING,
        ),
        ("(.a as $y | (.missing // $y.f)) = 5", MAP_F, MAP_F_MISSING),
        ("(.a as $y | (.missing // $y.f)) |= 5", MAP_F, MAP_F_MISSING),
        ("(.a as $y | (.missing // $y.n)) = 5", MAP_F, MAP_F_MISSING),
        ("(.a as $y | (.missing // $y.n)) |= 5", MAP_F, MAP_F_MISSING),
        (
            "(.a as $y | (.missing // $y.b // .c.b)) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | (.missing // $y.missing // .c.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | (.missing // $y.missing // .c.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | (.missing // ($y | select(false)) // .c.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | (.missing // ($y | select(false)) // .c.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | (.missing // $y.f // .c.b)) = 5",
            MAP_F,
            "{\"a\":{\"b\":1,\"f\":false,\"n\":null},\"c\":{\"b\":5},\"f\":false,\"n\":null,\"missing\":null}\n",
        ),
        // Commas on left and right, plus outer commas with exact left-to-right key order
        (
            "(.a as $y | ((.m1, .m2) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.a as $y | ((.m1, .m2) // $y.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.a as $y | ((.c.b, .missing) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | ((.c.b, .missing) // $y.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | ((.missing, .c.b) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | ((.missing, .c.b) // $y.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | ((.missing, .m2) // ($y | select(false)))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":5,\"m2\":5}\n",
        ),
        (
            "(.a as $y | (.missing // ($y.b, .c.b))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | (.missing // (.c.b, $y.b))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | (.missing // ($y.b, .c.b))) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | ((.missing // $y.b), .c.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | ((.missing // $y.b), .c.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"missing\":null}\n",
        ),
        (
            "(.a as $y | ((.missing // $y.b), .c.b)) += 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":6},\"missing\":null}\n",
        ),
        (
            "(.a as $y | ((.missing // $y.b), .missing)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":5}\n",
        ),
        (
            "(.a as $y | (.missing, (.missing // $y.b))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":5}\n",
        ),
        (
            "(.a as $y | (.m1, (.m2 // $y.b))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":5,\"m2\":null}\n",
        ),
        (
            "(.a as $y | ((.m2 // $y.b), .m1)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m2\":null,\"m1\":5}\n",
        ),
        (
            "(.a as $y | (.m1, (.m2 // $y.b))) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":5,\"m2\":null}\n",
        ),
        (
            "(.a as $y | ((.m2 // $y.b), .m1)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m2\":null,\"m1\":5}\n",
        ),
        // RHS observes vivified left key (`keys | length` == 3)
        (
            "(.a as $y | ((.missing // $y.b), .c.b)) = (keys | length)",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":3},\"missing\":null}\n",
        ),
        (
            "(.a as $y | (.missing // ($y.b, .c.b))) = (keys | length)",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":3},\"missing\":null}\n",
        ),
        // `select(false)` and pipes on the left of `//`
        (
            "(.a as $y | ((.missing | select(false)) // $y.b)) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | ((.missing | select(false)) // $y.b)) |= 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | ((select(false) | .missing) // $y.b)) = 5",
            MAP,
            MAP_JSON,
        ),
        (
            "(.a as $y | ((.missing | select(. != null)) // $y.b)) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | ((.missing | select(false) | .sub) // $y.b)) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | ((.m1 | select(false), .m2 | select(false)) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.a as $y | ((.m1 | select(false), .c.b, .m2) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.a as $y | ((.m1 | select(false), .c.b) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"m1\":null}\n",
        ),
        (
            "(.a as $y | ((.c.b | select(false)) // $y.b)) = 5",
            MAP,
            MAP_JSON,
        ),
        (
            "(.a as $y | (.c | ((.missing | select(false)) // $y.b))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"missing\":null}}\n",
        ),
        (
            "(.a as $y | ((.missing | .sub) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":{\"sub\":null}}\n",
        ),
        (
            "(.a as $y | ((.missing | .sub) // $y.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":{\"sub\":null}}\n",
        ),
        // Chained / nested `//`, prefix pipes, and trailing stages
        (
            "(.a as $y | ((.missing // $y) | .b)) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | ((.missing // $y) | .b)) |= 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | ((.missing // $y) | .b)) += 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | ((.m1 // .m2) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.a as $y | ((.m1 // .m2) // $y.b)) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.a as $y | (.m1 // (.m2 // $y.b))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.a as $y | (.m1 // (.m2 // $y.b))) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.a as $y | (.m1 // $y.missing // .m2 // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.a as $y | ((.m1 // .c.b) // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":5},\"m1\":null}\n",
        ),
        (
            "(.a as $y | (.missing // (.c | $y.b))) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | (.c | (.missing // $y.b))) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"missing\":null}}\n",
        ),
        (
            "(.a as $y | (.c | (.missing // $y.b))) |= 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"missing\":null}}\n",
        ),
        (
            "(.a as $y | (.missing | .sub // $y.b)) = 5",
            MAP,
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":{\"sub\":null}}\n",
        ),
        (
            "(.a as $y | ((.c as $z | .missing) // $y.b)) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | ((.missing // $y.b) | select(false))) = 5",
            MAP,
            MAP_MISSING,
        ),
        (
            "(.a as $y | ((.missing // $y.b) | key)) = \"k\"",
            MAP,
            MAP_MISSING,
        ),
        // Compound assignment binds `$y` against the pre-vivify document, so vivifying
        // `.a.missing[]` / `.a.missing.sub` does not turn `$y.missing` into `[]` / `{sub: null}`.
        (
            "(.a as $y | (.a.missing[] // $y.missing)) += 5",
            MAP,
            "{\"a\":{\"b\":1,\"missing\":[]},\"c\":{\"b\":1}}\n",
        ),
        (
            "(.a as $y | (.a.missing.sub // $y.missing)) += 5",
            MAP,
            "{\"a\":{\"b\":1,\"missing\":{\"sub\":null}},\"c\":{\"b\":1}}\n",
        ),
        // `del(...)` and `sort_keys(...)` must NOT vivify (including `.missing[]` on left)
        ("del(.a as $y | (.missing // $y.b))", MAP, MAP_JSON),
        (".a as $y | del(.missing // $y.b)", MAP, MAP_JSON),
        ("sort_keys(.a as $y | (.missing // $y.b))", MAP, MAP_JSON),
        ("sort_keys(.a as $y | (.missing[] // $y.b))", MAP, MAP_JSON),
    ] {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// Errors on left navigation, right navigation, RHS evaluation, update filters, and compound
/// arithmetic still propagate cleanly, and update filters see `$y`'s pre-vivify snapshot.
#[test]
fn alt_var_vivify_errors_8935() -> Result<()> {
    let exact_errors: &[(&str, &str, &str)] = &[
        (
            "(.a as $y | (.missing // $y.b)) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | (.missing // $y.b)) = error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | (.missing // $y.b)) = (1, error(\"boom\"))",
            MAP,
            "Error: boom\n",
        ),
        (
            ".a as $y | ((.missing // $y.b) |= error(\"boom\"))",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | (.missing // $y.missing)) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | (.missing // $y.missing)) = error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | (.missing // $y) | .b) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ((.m1, .m2) // $y.b)) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | (.missing[error(\"k\")] // $y.b)) = 5",
            MAP,
            "Error: k\n",
        ),
        (
            "(.a as $y | (.missing // $y[error(\"k\")])) = 5",
            MAP,
            "Error: k\n",
        ),
        (
            "(.a as $y | (.arr[-1] // $y.b)) = 5",
            ARR_0,
            "Error: index [-1] out of range, array size is 0\n",
        ),
        (
            "(.a as $y | (.arr[-5] // $y.b)) = 5",
            ARR_1,
            "Error: index [-5] out of range, array size is 1\n",
        ),
        (
            "(.a as $y | (.missing[-1] // $y.b)) = 5",
            MAP,
            "Error: index [-1] out of range, array size is 0\n",
        ),
        (
            "(.a as $y | (.arr[-1] // $y.b)) |= error(\"boom\")",
            ARR_0,
            "Error: index [-1] out of range, array size is 0\n",
        ),
        // Update filter sees `$y` before `.a.missing` is vivified (`keys | length` == 1).
        (
            "(.a as $y | (.a.missing // $y)) |= (keys | length | tostring | error(.))",
            MAP,
            "Error: 1\n",
        ),
        // Missing iteration on the left still reaches `$y` and propagates update-filter errors.
        (
            "(.a as $y | (.missing[] // $y.b)) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ((.missing[] | .sub) // $y.b)) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | (.missing[] // $y.missing)) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
    ];
    for (filter, doc, expected_err) in exact_errors {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (1, "", *expected_err),
            "{filter}"
        );
    }

    // Compound assignment type errors still propagate, including with `.missing[]` on the left.
    for filter in [
        "(.a as $y | (.missing // $y.b)) -= \"bad\"",
        "(.a as $y | (.missing[] // $y.b)) -= \"bad\"",
    ] {
        let (out, err, code) = run(filter, MAP)?;
        assert_eq!(code, 1, "{filter}");
        assert_eq!(out, "", "{filter}");
        assert_ne!(err, "", "{filter}");
    }
    Ok(())
}

/// Multi-document (`e` and `--eval-all`), YAML comment/flow-style preservation, `-i` in-place
/// edit, and YAML alias/anchor redirection + round-trip.
#[test]
fn alt_var_vivify_multidoc_comments_aliases_and_jq_mode_8935() -> Result<()> {
    // Multi-document (`e` preserves flow style; `--eval-all` runs on the owned route and checks
    // exact values via `-o=json -I=0`).
    let multi = "a: {b: 1}\n---\na: {b: 2}\nc: {b: 3}\n";
    let expected_multi = "a: {b: 1}\nmissing: null\n---\na: {b: 2}\nc: {b: 3}\nmissing: null\n";
    let (out, err, code) =
        run_yq_stdin_with_stderr("(.a as $y | (.missing // $y.b)) = 5", multi, &[])?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, expected_multi, ""));
    let (out, err, code) = run_yq_stdin_with_stderr(
        "(.a as $y | (.missing // $y.b)) = 5",
        multi,
        &["--eval-all", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (
            0,
            "{\"a\":{\"b\":1},\"missing\":null}\n{\"a\":{\"b\":2},\"c\":{\"b\":3},\"missing\":null}\n",
            "",
        )
    );

    // YAML comments and flow style preserved (`=`, `|=`, and `-i`)
    let commented = "# top comment\na: # a comment\n  b: 1 # b comment\nc:\n  b: 1\n";
    let expected_commented =
        "# top comment\na: # a comment\n  b: 1 # b comment\nc:\n  b: 1\nmissing: null\n";
    for filter in [
        "(.a as $y | (.missing // $y.b)) = 5",
        "(.a as $y | (.missing // $y.b)) |= 5",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, commented, &[])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected_commented, ""),
            "{filter}"
        );
    }
    let mut file = NamedTempFile::new()?;
    file.write_all(commented.as_bytes())?;
    let path = file.path().to_str().expect("temp path is UTF-8");
    let (out, code) = run_yq_file("(.a as $y | (.missing // $y.b)) = 5", path, &["-i"])?;
    assert_eq!((code, out.as_str()), (0, ""));
    assert_eq!(std::fs::read_to_string(path)?, expected_commented);

    // Aliases: vivifying through `*anc` updates `&anc` and keeps `*anc` intact
    let expected_anc_json =
        "{\"a\":{\"b\":1,\"missing\":null},\"d\":{\"b\":1,\"missing\":null},\"c\":{\"b\":1}}\n";
    for filter in [
        "(.c as $y | (.d.missing // $y.b)) = 5",
        "(.c as $y | (.d.missing // $y.b)) |= 5",
        "(.c as $y | (.a.missing // $y.b)) = 5",
    ] {
        let (out, err, code) = run(filter, ANC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected_anc_json, ""),
            "JSON {filter}"
        );
        let (yaml_out, yaml_err, yaml_code) = run_yq_stdin_with_stderr(filter, ANC, &[])?;
        assert_eq!((yaml_code, yaml_err.as_str()), (0, ""), "YAML {filter}");
        let (rt, rt_err, rt_code) = run(".", &yaml_out)?;
        assert_eq!(
            (rt_code, rt.as_str(), rt_err.as_str()),
            (0, expected_anc_json, ""),
            "round-trip {filter}: {yaml_out:?}"
        );
    }

    // Numeric index on a mapping vivifies an unquoted integer key (`0: null`), whereas a string
    // key vivifies a quoted key (`"0": null`) in YAML output.
    for (filter, expected_yaml) in [
        (
            "(.a as $y | (.[0] // $y.b)) = 5",
            "a: {b: 1}\nc: {b: 1}\n0: null\n",
        ),
        (
            "(.a as $y | (.[0] // $y.b)) |= 5",
            "a: {b: 1}\nc: {b: 1}\n0: null\n",
        ),
        (
            "(.a as $y | (.[\"0\"] // $y.b)) = 5",
            "a: {b: 1}\nc: {b: 1}\n\"0\": null\n",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, MAP, &[])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected_yaml, ""),
            "{filter}"
        );
    }

    // jq mode is untouched: `(.a as $y | (.missing // $y.b)) = 5` keeps jq 1.7.1's exit 5 error.
    let (out, err, code) =
        run_jq_stdin_with_stderr("(.a as $y | (.missing // $y.b)) = 5", MAP_JSON, &["-c"])?;
    assert_eq!(code, 5, "{err}");
    assert_eq!(out, "");
    assert!(err.contains("Invalid path expression"), "{err}");
    Ok(())
}
