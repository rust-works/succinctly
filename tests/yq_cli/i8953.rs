//! #8953: in yq mode, a `//` write target (`=`, `|=`, `+=`, `-=`, `*=`, `//=` under
//! `--jq-extensions`) evaluates its entire left operand before evaluating its right operand for
//! any falsy left output, auto-creating every walked missing left-hand path (`m1: null`,
//! `m2: null`, `m1: {x: null}`, `m1: []`, ...) in exact left-to-right order before any right-hand
//! write — both without variables (`((.m1, .m2) // (.m3, .c.b)) = 5`) and with variable-rooted
//! right operands (`.c as $y | ((.m1, .m2) // (.m3, $y.b)) = 5`), while leaving existing falsy
//! leaves, `del(...)`, `sort_keys(...)`, and jq mode unaffected.
//!
//! Every expected output and exit status below was captured live from pinned `yq` v4.53.3
//! (`-o=json -I=0`, plus default YAML for comments, flow style, multi-doc, `--eval-all`, `-i`,
//! and alias preservation) and `/usr/bin/jq` 1.7.1 for jq mode.

use std::io::Write as _;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_file, run_yq_stdin_with_stderr};

const DOC: &str = "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n";
const DOC_JSON: &str = "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]}}\n";
const DOC_F: &str = "a: 1\nf: false\nn: null\nc:\n  b: 2\n  f: false\n  n: null\n";
const DOC_ARR: &str = "a: 1\narr: [1]\nc:\n  b: 2\n";
const DOC_ARR_0: &str = "a: 1\narr: []\nc:\n  b: 2\n";
const DOC_ANC: &str = "a: &anc {b: 1}\nd: *anc\nc: {b: 2}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, JSON)
}

/// Core #8953 rows (both no-variable and variable forms across `=`, `|=`, `+=`, `-=`, `//=`),
/// plus single-sided commas, mixed truthy/falsy/missing left operands, nested paths, arrays,
/// `.m1[]`, `select(false)`, duplicates, chained/nested `//`, outer commas, and pipes.
#[test]
fn alt_comma_vivifies_left_keys_in_order_8953() -> Result<()> {
    for (filter, doc, expected) in [
        // Issue #8953 primary rows (exact key order: m1, m2, m3)
        (
            "((.m1, .m2) // (.m3, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) |= . // 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) |= . + 1",
            DOC,
            "{\"a\":1,\"c\":{\"b\":4,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":2}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) += 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":12,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":10}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) -= 1",
            DOC,
            "{\"a\":1,\"c\":{\"b\":0,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":0}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) = (1, 2)",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":2}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) = select(false)",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":null}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) |= select(false)",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":null}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) = (keys | length)",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        // Variable form (outer and parenthesized bindings; exact key order: m1, m2, m3)
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) |= . // 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) |= . + 1",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":2}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) += 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":10}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) -= 1",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":0}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) = (keys | length)",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // ($y.b, .m3)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // ($y.b, .m3)) |= . + 1",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":2}\n",
        ),
        (
            "(.c as $y | ((.m1, .m2) // (.m3, $y.b))) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "(.c as $y | ((.m1, .m2) // (.m3, $y.b))) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "(.c as $y | ((.m1, .m2) // (.m3, $y.b))) += 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":10}\n",
        ),
        (
            "(.c as $y | ((.m1, .m2) // ($y.b, .m3))) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) = select(false)",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":null}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) |= select(false)",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":null}\n",
        ),
        // Single-sided commas and plain non-var `//`
        (
            "(.m1 // .m2) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":5}\n",
        ),
        (
            "(.m1 // .m2) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":5}\n",
        ),
        (
            "(.m1 // .c.b) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null}\n",
        ),
        (
            "(.m1 // .c.b) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null}\n",
        ),
        (
            "(.m1 // .c.b) = (keys | length)",
            DOC,
            "{\"a\":1,\"c\":{\"b\":3,\"d\":[1,{\"e\":3}]},\"m1\":null}\n",
        ),
        (
            "(.m1 // 1) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null}\n",
        ),
        (
            "(.m1 // \"x\") |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null}\n",
        ),
        (
            "((.m1, .m2) // .m3) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1, .m2) // .m3) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1, .m2) // .c.b) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "((.m1, .m2) // .c.b) |= . + 1",
            DOC,
            "{\"a\":1,\"c\":{\"b\":4,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null}\n",
        ),
        (
            "(.m1 // (.m2, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":5}\n",
        ),
        (
            "(.m1 // (.m2, .c.b)) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":5}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .m4)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5,\"m4\":5}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .m4)) |= . + 1",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":2,\"m4\":2}\n",
        ),
        // Mixed truthy + missing on LHS (all missing LHS keys precede RHS keys)
        (
            "((.m1, .a) // .m3) = 5",
            DOC,
            "{\"a\":5,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m3\":5}\n",
        ),
        (
            "((.a, .m1) // .m3) = 5",
            DOC,
            "{\"a\":5,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m3\":5}\n",
        ),
        (
            "((.m1, .c.b) // (.m2, .m3)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":5,\"m3\":5}\n",
        ),
        (
            "((.m1, .c.b, .m4) // (.m2, .m3)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m4\":null,\"m2\":5,\"m3\":5}\n",
        ),
        (
            "((.m1, .c.b, .m4) // (.m2, .m3)) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m4\":null,\"m2\":5,\"m3\":5}\n",
        ),
        (
            "((.m1, .c.b, .m4) // (.m2, .c.b)) |= . + 1",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m4\":null,\"m2\":2}\n",
        ),
        (
            "((.m1, (.m2.x | parent), .m3) // (.m4, .m5)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":5,\"m3\":null,\"m4\":5,\"m5\":5}\n",
        ),
        // Existing falsy keys (`false`, `null`) stay untouched; stepping through `null` vivifies
        (
            "((.f, .m1) // .m2) = 5",
            DOC_F,
            "{\"a\":1,\"f\":false,\"n\":null,\"c\":{\"b\":2,\"f\":false,\"n\":null},\"m1\":null,\"m2\":5}\n",
        ),
        (
            "((.n, .m1) // .m2) = 5",
            DOC_F,
            "{\"a\":1,\"f\":false,\"n\":null,\"c\":{\"b\":2,\"f\":false,\"n\":null},\"m1\":null,\"m2\":5}\n",
        ),
        (
            "((.n.x, .m1) // (.m2, .m3)) = 5",
            DOC_F,
            "{\"a\":1,\"f\":false,\"n\":{\"x\":null},\"c\":{\"b\":2,\"f\":false,\"n\":null},\"m1\":null,\"m2\":5,\"m3\":5}\n",
        ),
        (
            "((.f.x, .m1) // (.m2, .m3)) = 5",
            DOC_F,
            "{\"a\":1,\"f\":false,\"n\":null,\"c\":{\"b\":2,\"f\":false,\"n\":null},\"m1\":null,\"m2\":5,\"m3\":5}\n",
        ),
        (
            "((.f, .n) // (.m2, .c.b)) = 5",
            DOC_F,
            "{\"a\":1,\"f\":false,\"n\":null,\"c\":{\"b\":5,\"f\":false,\"n\":null},\"m2\":5}\n",
        ),
        // Nested missing paths, arrays, `.m1[]`, `select(false)`, dynamic keys, scalar no-ops
        (
            "((.m1.x, .m2.y) // (.m3, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":{\"x\":null},\"m2\":{\"y\":null},\"m3\":5}\n",
        ),
        (
            "((.m1.x, .m2.y) // (.m3, .c.b)) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":{\"x\":null},\"m2\":{\"y\":null},\"m3\":5}\n",
        ),
        (
            "((.m1.x, .m2.y) // (.m1.z, .m2.w)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":{\"x\":null,\"z\":5},\"m2\":{\"y\":null,\"w\":5}}\n",
        ),
        (
            "((.m1[1], .m2) // (.m3, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":[null,null],\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.arr[2], .m2) // (.m3, .c.b)) = 5",
            DOC_ARR,
            "{\"a\":1,\"arr\":[1,null,null],\"c\":{\"b\":5},\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1[], .m2) // (.m3, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":[],\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1[], .m2) // (.m3, .c.b)) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":[],\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1 | select(false), .m2, .m3[], .m4) // (.m5, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":[],\"m4\":null,\"m5\":5}\n",
        ),
        (
            "((.m1 | select(false), .m2, .m3[], .m4) // (.m5, .c.b)) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":[],\"m4\":null,\"m5\":5}\n",
        ),
        (
            "((.m1, .m2) // select(false)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":5,\"m2\":5}\n",
        ),
        (
            "((.a.x, .m2) // (.m3, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.[\"k\" + \"1\"], .[\"k\" + \"2\"]) // (.m3, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"k1\":null,\"k2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1?, .m2?) // (.m3?, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        // Duplicate left/right keys (LHS insertion order wins)
        (
            "((.m1, .m2) // (.m1, .m3)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":5,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "((.m1, .m2) // (.m2, .m1)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":5,\"m2\":5}\n",
        ),
        (
            "((.m1, .m1) // .m2) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":5}\n",
        ),
        // Chained and nested `//`, outer commas, and pipes
        (
            "((.m1, .m2) // (.m3, .m4) // .c.b) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":null,\"m4\":null}\n",
        ),
        (
            "((.m1, .m2) // (.m3, .m4) // (.m5, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":null,\"m4\":null,\"m5\":5}\n",
        ),
        (
            "((.m1, .m2) // ((.m3, .m4) // (.m5, .m6))) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":null,\"m4\":null,\"m5\":5,\"m6\":5}\n",
        ),
        (
            "((.m1, (.m2 // .m3), .m4) // (.m5, .m6)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":null,\"m4\":null,\"m5\":5,\"m6\":5}\n",
        ),
        (
            "((.m1, (.m2 // .m3), .m4) // (.m5, .m6)) |= 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":null,\"m4\":null,\"m5\":5,\"m6\":5}\n",
        ),
        (
            "((.m1, .m2) // (.m3, (.m4 // .m5))) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5,\"m4\":null,\"m5\":5}\n",
        ),
        (
            "(.m0, ((.m1, .m2) // (.m3, .c.b)), .m9) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m0\":5,\"m1\":null,\"m2\":null,\"m3\":5,\"m9\":5}\n",
        ),
        (
            "(((.m1, .m2) // .m3), ((.m4, .m5) // .m6)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5,\"m4\":null,\"m5\":null,\"m6\":5}\n",
        ),
        (
            "((.m1, .m2) | ((.x1, .x2) // (.y1, .y2))) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":{\"x1\":null,\"x2\":null,\"y1\":5,\"y2\":5},\"m2\":{\"x1\":null,\"x2\":null,\"y1\":5,\"y2\":5}}\n",
        ),
        (
            "(((.m1, .m2) // (.m3, .m4)) | (.x, .y)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":{\"x\":5,\"y\":5},\"m4\":{\"x\":5,\"y\":5}}\n",
        ),
        (
            "((.a // .z) | .y) = 1",
            "b: camel\n",
            "{\"b\":\"camel\",\"a\":null,\"z\":{\"y\":1}}\n",
        ),
        // Variables on LHS too
        (
            ".c as $y | (($y.m1, .m2) // (.m3, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m2\":null,\"m3\":5}\n",
        ),
        (
            ".c as $y | ((.m1, $y.b) // (.m3, .c.b)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m3\":5}\n",
        ),
        (
            ".c as $y | ((.m1, .a, .m2) // (.m3, $y.b)) = 5",
            DOC,
            "{\"a\":5,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "(.c as $y | ($y.missing[] // .m1)) = 5",
            DOC,
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":5}\n",
        ),
        // Null / scalar / array roots
        (
            "((.m1, .m2) // (.m3, .m4)) = 5",
            "null\n",
            "{\"m1\":null,\"m2\":null,\"m3\":5,\"m4\":5}\n",
        ),
        ("((.m1, .m2) // (.m3, .m4)) = 5", "5\n", "5\n"),
        (
            "((.[2], .[1]) // (.[3], .[0])) = 5",
            "[1]\n",
            "[5,null,null,5]\n",
        ),
        // `del(...)` and `sort_keys(...)` must NOT vivify
        (
            "del((.m1, .m2) // (.m3, .c.b))",
            DOC,
            "{\"a\":1,\"c\":{\"d\":[1,{\"e\":3}]}}\n",
        ),
        (
            "del((.m1 | select(false)) // .c.b)",
            DOC,
            "{\"a\":1,\"c\":{\"d\":[1,{\"e\":3}]}}\n",
        ),
        ("sort_keys((.m1, .m2) // (.m3, .c.b))", DOC, DOC_JSON),
    ] {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter} on {doc:?}"
        );
    }

    // `--jq-extensions`: `//=` preserves key order (#6981), and `limit(1; ...)` exercises early
    // consumer stops on both truthy and unreplaced-falsy left branches.
    for (filter, expected) in [
        (
            "((.m1, .m2) // (.m3, .c.b)) //= 5",
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) //= 5",
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "limit(1; (.a, .c.b) // .m1) = 5",
            "{\"a\":5,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]}}\n",
        ),
        (
            "limit(1; (.m1, .m2) // select(false)) = 5",
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"m1\":5,\"m2\":null}\n",
        ),
    ] {
        let (out, err, code) =
            run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0", "--jq-extensions"])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }
    Ok(())
}

/// Errors on LHS, RHS, update filters, out-of-range negative indices, and compound arithmetic
/// propagate cleanly (with LHS errors evaluated before RHS).
#[test]
fn alt_comma_vivify_errors_8953() -> Result<()> {
    let exact_errors: &[(&str, &str, &str)] = &[
        (
            "((.m1, error(\"l\")) // error(\"r\")) = 5",
            DOC,
            "Error: l\n",
        ),
        (
            "((.m1, error(\"l\")) // error(\"r\")) |= 5",
            DOC,
            "Error: l\n",
        ),
        (
            "(([1, 2] | .[0] | error(\"e\")) // .c.b) = 5",
            DOC,
            "Error: e\n",
        ),
        (
            "((.m1, .m2) // (.m3, error(\"boom\"))) = 5",
            DOC,
            "Error: boom\n",
        ),
        (
            "((.m1, .m2) // .m3) |= error(\"boom\")",
            DOC,
            "Error: boom\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) = error(\"boom\")",
            DOC,
            "Error: boom\n",
        ),
        (
            "((.m1, .m2) // (.m3, .c.b)) |= error(\"boom\")",
            DOC,
            "Error: boom\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // (.m3, $y.b)) |= error(\"boom\")",
            DOC,
            "Error: boom\n",
        ),
        (
            ".c as $y | ((.m1, .m2) // ($y.b, .m3)) |= error(\"boom\")",
            DOC,
            "Error: boom\n",
        ),
        (
            "((.m1, .m2[-1]) // (.m3, .c.b)) = 5",
            DOC,
            "Error: index [-1] out of range, array size is 0\n",
        ),
        (
            "((.m1, .arr[-1]) // .c.b) = 5",
            DOC_ARR_0,
            "Error: index [-1] out of range, array size is 0\n",
        ),
        (
            "((.m1, .arr[-1]) // error(\"r\")) = 5",
            DOC_ARR_0,
            "Error: index [-1] out of range, array size is 0\n",
        ),
        (
            "((.m1, .m2) // (.m3[-1], .c.b)) = 5",
            DOC,
            "Error: index [-1] out of range, array size is 0\n",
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

    for filter in [
        "((.m1, .m2) // (.m3, .c.b)) *= 2",
        ".c as $y | ((.m1, .m2) // (.m3, $y.b)) *= 2",
        ".c as $y | ((.m1, .m2) // (.m3, $y.b)) -= \"bad\"",
    ] {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(code, 1, "{filter}");
        assert_eq!(out, "", "{filter}");
        assert_ne!(err, "", "{filter}");
    }
    Ok(())
}

/// YAML comments/presentation, `-i` in-place edits, multi-document (`e` and `--eval-all`),
/// aliases/anchors, and jq mode control.
#[test]
fn alt_comma_vivify_yaml_multidoc_aliases_and_jq_mode_8953() -> Result<()> {
    // Comments and flow style preserved (`=`, `|=`, and `-i`)
    let commented = "# top\na: 1 # a\nc:\n  b: 2 # b\n  d: [1, {e: 3}]\n";
    let expected_no_var =
        "# top\na: 1 # a\nc:\n  b: 5 # b\n  d: [1, {e: 3}]\nm1: null\nm2: null\nm3: 5\n";
    let expected_var =
        "# top\na: 1 # a\nc:\n  b: 2 # b\n  d: [1, {e: 3}]\nm1: null\nm2: null\nm3: 5\n";
    for (filter, expected) in [
        ("((.m1, .m2) // (.m3, .c.b)) = 5", expected_no_var),
        ("((.m1, .m2) // (.m3, .c.b)) |= 5", expected_no_var),
        (".c as $y | ((.m1, .m2) // (.m3, $y.b)) = 5", expected_var),
        (".c as $y | ((.m1, .m2) // (.m3, $y.b)) |= 5", expected_var),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, commented, &[])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }

    let mut file = NamedTempFile::new()?;
    file.write_all(commented.as_bytes())?;
    let path = file.path().to_str().expect("temp path is UTF-8");
    let (out, code) = run_yq_file("((.m1, .m2) // (.m3, .c.b)) = 5", path, &["-i"])?;
    assert_eq!((code, out.as_str()), (0, ""));
    assert_eq!(std::fs::read_to_string(path)?, expected_no_var);

    // Multi-document (`e` and `--eval-all`)
    let multi = "a: 1\nc: {b: 2}\n---\na: 3\nc: {b: 4}\n";
    let (out, err, code) = run_yq_stdin_with_stderr("((.m1, .m2) // (.m3, .c.b)) = 5", multi, &[])?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (
            0,
            "a: 1\nc: {b: 5}\nm1: null\nm2: null\nm3: 5\n---\na: 3\nc: {b: 5}\nm1: null\nm2: null\nm3: 5\n",
            "",
        )
    );
    let (out, err, code) =
        run_yq_stdin_with_stderr(".c as $y | ((.m1, .m2) // (.m3, $y.b)) = 5", multi, &[])?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (
            0,
            "a: 1\nc: {b: 2}\nm1: null\nm2: null\nm3: 5\n---\na: 3\nc: {b: 4}\nm1: null\nm2: null\nm3: 5\n",
            "",
        )
    );
    for (filter, expected) in [
        (
            "((.m1, .m2) // (.m3, .c.b)) = 5",
            "{\"a\":1,\"c\":{\"b\":5},\"m1\":null,\"m2\":null,\"m3\":5}\n{\"a\":3,\"c\":{\"b\":5},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
        (
            "(.c as $y | ((.m1, .m2) // (.m3, $y.b))) = 5",
            "{\"a\":1,\"c\":{\"b\":2},\"m1\":null,\"m2\":null,\"m3\":5}\n{\"a\":3,\"c\":{\"b\":4},\"m1\":null,\"m2\":null,\"m3\":5}\n",
        ),
    ] {
        let (out, err, code) =
            run_yq_stdin_with_stderr(filter, multi, &["--eval-all", "-o=json", "-I=0"])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "ea {filter}"
        );
    }

    // Aliases: vivifying through `*anc` updates `&anc` and preserves round-trip
    for (filter, expected_json) in [
        (
            "((.d.m1, .d.m2) // (.m3, .c.b)) = 5",
            "{\"a\":{\"b\":1,\"m1\":null,\"m2\":null},\"d\":{\"b\":1,\"m1\":null,\"m2\":null},\"c\":{\"b\":5},\"m3\":5}\n",
        ),
        (
            "((.d.m1, .d.m2) // (.m3, .c.b)) |= 5",
            "{\"a\":{\"b\":1,\"m1\":null,\"m2\":null},\"d\":{\"b\":1,\"m1\":null,\"m2\":null},\"c\":{\"b\":5},\"m3\":5}\n",
        ),
        (
            "((.m1, .m2) // (.d.m3, .c.b)) = 5",
            "{\"a\":{\"b\":1,\"m3\":5},\"d\":{\"b\":1,\"m3\":5},\"c\":{\"b\":5},\"m1\":null,\"m2\":null}\n",
        ),
    ] {
        let (out, err, code) = run(filter, DOC_ANC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected_json, ""),
            "JSON {filter}"
        );
        let (yaml_out, yaml_err, yaml_code) = run_yq_stdin_with_stderr(filter, DOC_ANC, &[])?;
        assert_eq!((yaml_code, yaml_err.as_str()), (0, ""), "YAML {filter}");
        let (rt, rt_err, rt_code) = run(".", &yaml_out)?;
        assert_eq!(
            (rt_code, rt.as_str(), rt_err.as_str()),
            (0, expected_json, ""),
            "round-trip {filter}: {yaml_out:?}"
        );
    }

    // jq mode control: jq 1.7.1 must stay untouched (no vivification of `m1`/`m2`, var form exits 5)
    for filter in [
        "((.m1, .m2) // (.m3, .c.b)) = 5",
        "((.m1, .m2) // (.m3, .c.b)) |= 5",
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, DOC_JSON, &["-c"])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (
                0,
                "{\"a\":1,\"c\":{\"b\":5,\"d\":[1,{\"e\":3}]},\"m3\":5}\n",
                "",
            ),
            "jq {filter}"
        );
    }
    let (out, err, code) = run_jq_stdin_with_stderr(
        ".c as $y | ((.m1, .m2) // (.m3, $y.b)) = 5",
        DOC_JSON,
        &["-c"],
    )?;
    assert_eq!(code, 5, "{err}");
    assert_eq!(out, "");
    assert!(err.contains("Invalid path expression"), "{err}");
    Ok(())
}
