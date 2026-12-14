//! #8482: after a later `<<` merge source loses a key shared with an earlier source, the merged
//! mapping reorders its keys to match yq's merge-key rendering (reverse listed order in default
//! mode, forward listed order under `--yaml-fix-merge-anchor-to-spec`).
//!
//! Every expected output was captured live from Homebrew `yq` v4.53.3.

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC_JSON: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

const BASE_BLOCK: &str = "\
a: &a {k: 1, arr: [1, 2]}
b: &b {k: 2, j: 5}
m:
  <<: [*a, *b]
  z: 3
";

const BASE_FLOW: &str = "\
a: &a {k: 1, arr: [1, 2]}
b: &b {k: 2, j: 5}
m: {<<: [*a, *b], z: 3}
";

const THREE: &str = "\
a: &a {x: 1, p: 1}
b: &b {y: 2, p: 2}
c: &c {z: 3, p: 3}
m:
  <<: [*a, *b, *c]
  own: 4
";

const BEFORE_AFTER: &str = "\
a: &a {k: 1, arr: [1, 2]}
b: &b {k: 2, j: 5}
m:
  first: 0
  <<: [*a, *b]
  last: 9
";

const TWO_KEYS: &str = "\
a: &a {k1: 1, a1: 10, k2: 2, a2: 20}
b: &b {b1: 100, k2: 200, b2: 300, k1: 400}
m:
  <<: [*a, *b]
  z: 3
";

const MULTI_MERGE: &str = "\
a: &a {k: 1, x: 1}
b: &b {k: 2, y: 2}
m:
  <<: *a
  mid: 0
  <<: *b
  z: 3
";

const ALIASED: &str = "\
a: &a {k: 1, arr: [1, 2]}
b: &b {k: 2, j: 5}
s: &s
  <<: [*a, *b]
  z: 3
alias: *s
";

const OWN_AFTER: &str = "\
a: &a {k: 1, arr: [1, 2]}
b: &b {k: 2, j: 5}
m:
  <<: [*a, *b]
  k: 99
  z: 3
";

const OWN_BEFORE: &str = "\
a: &a {k: 1, arr: [1, 2]}
b: &b {k: 2, j: 5}
m:
  k: 99
  <<: [*a, *b]
  z: 3
";

const SEQ_SHIFT: &str = "s: [0, &a {k: 1, arr: [1, 2]}, &b {k: 2, j: 5}, {<<: [*a, *b], z: 3}]\n";

const SHARED_LIST: &str = "\
a: &a {k: 1, arr: [1, 2]}
b: &b {k: 2, j: 5}
l:
  - {<<: [*a, *b], z: 3}
  - {<<: [*a, *b], w: 4}
";

const SHARED_THREE: &str = "\
a: &a {k: 1, x: 1}
b: &b {k: 2, y: 2}
c: &c {k: 3, w: 3}
l:
  - {<<: [*a, *b, *c], z: 1}
  - {<<: [*a, *b, *c], z: 2}
";

const OWN_AFTER_MULTI: &str = "\
a: &a {k: 1, p: 1, x: 1}
b: &b {p: 2, y: 2}
m:
  <<: [*a, *b]
  k: 99
  z: 3
";

const OWN_BEFORE_AND_AFTER: &str = "\
a: &a {k: 1, p: 1, x: 1}
b: &b {p: 2, y: 2}
m:
  k: 10
  <<: [*a, *b]
  k: 99
  z: 3
";

const OWN_BEFORE_REPLACED: &str = "\
a: &a {k: 1, p: 1, arr: [1, 2]}
b: &b {k: 2, p: 2, j: 5}
m:
  k: 99
  <<: [*a, *b]
  z: 3
";

fn assert_rows(rows: &[(&str, &str, &str)], args: &[&str]) -> Result<()> {
    for (doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn issue_8482_repro_rows_block_and_flow() -> Result<()> {
    let del_b_k = "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n";
    assert_rows(
        &[
            (BASE_BLOCK, ".m", "{\"k\":1,\"j\":5,\"arr\":[1,2],\"z\":3}\n"),
            (
                BASE_BLOCK,
                "del(.a.k)",
                "{\"a\":{\"arr\":[1,2]},\"b\":{\"k\":2,\"j\":5},\"m\":{\"k\":2,\"j\":5,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (BASE_BLOCK, "del(.b.k)", del_b_k),
            (BASE_BLOCK, "del(.m.k)", del_b_k),
            (
                BASE_BLOCK,
                "del(.a, .m.k)",
                "{\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.b, .m.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.a, .b.k)",
                "{\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.a)",
                "{\"b\":{\"k\":2,\"j\":5},\"m\":{\"k\":1,\"j\":5,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.b)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"m\":{\"k\":1,\"j\":5,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (BASE_FLOW, ".m", "{\"k\":1,\"j\":5,\"arr\":[1,2],\"z\":3}\n"),
            (BASE_FLOW, "del(.b.k)", del_b_k),
            (BASE_FLOW, "del(.m.k)", del_b_k),
            (BASE_BLOCK, "del(.b.k) | .m", "{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}\n"),
            (BASE_BLOCK, ".m |= del(.k)", del_b_k),
            (BASE_BLOCK, "with(.m; del(.k))", del_b_k),
            (BASE_BLOCK, r#"delpaths([["b","k"]])"#, del_b_k),
            (BASE_BLOCK, r#"delpaths([["m","k"]])"#, del_b_k),
            (
                BASE_BLOCK,
                "del(.b.k) | .a.k = 99",
                "{\"a\":{\"k\":99,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":99,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.b.k) | .m.k = 99",
                "{\"a\":{\"k\":99,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":99,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                ".m |= del(.k) | .m.k = 99",
                "{\"a\":{\"k\":99,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":99,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.b.k) | .m.z = 99",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":99}}\n",
            ),
            (BASE_BLOCK, ".m.k = 99 | del(.b.k)", del_b_k),
            (
                BASE_BLOCK,
                ".m.k = 99 | del(.a.k)",
                "{\"a\":{\"arr\":[1,2]},\"b\":{\"k\":99,\"j\":5},\"m\":{\"k\":99,\"j\":5,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.b.k) | .b.k = 77",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5,\"k\":77},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.a) | del(.b.k)",
                "{\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                ".m.new = 99 | del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3,\"new\":99}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.b.k) | .m.new = 99",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3,\"new\":99}}\n",
            ),
            (
                BASE_BLOCK,
                "del(.m.z) | del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2]}}\n",
            ),
            // A mapping wholly replaced earlier is not reordered by a later source delete.
            (
                BASE_BLOCK,
                r#".m = {"k": 1, "j": 99} | del(.b.k)"#,
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"k\":1,\"j\":99}}\n",
            ),
            (
                BASE_BLOCK,
                r#".m = {"z": 3, "k": 1, "j": 5} | del(.b.k)"#,
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"z\":3,\"k\":1,\"j\":5}}\n",
            ),
            (
                BASE_BLOCK,
                ".m = 5 | del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":5}\n",
            ),
            (
                BASE_BLOCK,
                "del(.a) | del(.b.k) | del(.m.z)",
                "{\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2]}}\n",
            ),
            // Dynamically added own keys on `m` later added to a merge source keep own-key
            // semantics and do not block reordering.
            (
                BASE_BLOCK,
                ".m.new = 99 | .a.new = 88 | del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2],\"new\":88},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3,\"new\":99}}\n",
            ),
            (
                BASE_BLOCK,
                ".m.new = 99 | .b.new = 88 | del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5,\"new\":88},\"m\":{\"j\":5,\"new\":99,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                ".m.new = 99 | .a.new = 88 | .m |= del(.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2],\"new\":88},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3,\"new\":99}}\n",
            ),
            (
                BASE_BLOCK,
                ".m.new = 99 | .b.new = 88 | .m |= del(.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5,\"new\":88},\"m\":{\"j\":5,\"new\":99,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
        ],
        JSON,
    )
}

#[test]
fn three_sources_interleaved_keys_and_multi_merge_layouts() -> Result<()> {
    assert_rows(
        &[
            // Three sources (`<<: [*a, *b, *c]`).
            (THREE, ".m", "{\"z\":3,\"p\":1,\"y\":2,\"x\":1,\"own\":4}\n"),
            (
                THREE,
                "del(.c.p)",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2,\"p\":2},\"c\":{\"z\":3},\"m\":{\"z\":3,\"y\":2,\"p\":1,\"x\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.b.p)",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2},\"c\":{\"z\":3,\"p\":3},\"m\":{\"z\":3,\"p\":1,\"y\":2,\"x\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.a.p)",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2,\"p\":2},\"c\":{\"z\":3,\"p\":3},\"m\":{\"z\":3,\"p\":2,\"y\":2,\"x\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.m.p)",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2,\"p\":2},\"c\":{\"z\":3},\"m\":{\"z\":3,\"y\":2,\"p\":1,\"x\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.c.p) | del(.b.p)",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2},\"c\":{\"z\":3},\"m\":{\"z\":3,\"y\":2,\"x\":1,\"p\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.c.p, .b.p)",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2},\"c\":{\"z\":3},\"m\":{\"z\":3,\"y\":2,\"x\":1,\"p\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.c.p) | del(.m.p)",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2},\"c\":{\"z\":3},\"m\":{\"z\":3,\"y\":2,\"x\":1,\"p\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.c.p) | .m.p = 99",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2,\"p\":99},\"c\":{\"z\":3},\"m\":{\"z\":3,\"y\":2,\"p\":1,\"x\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.c.p) | del(.a.p)",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2,\"p\":2},\"c\":{\"z\":3},\"m\":{\"z\":3,\"y\":2,\"p\":2,\"x\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.b.p) | del(.c.p)",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2},\"c\":{\"z\":3},\"m\":{\"z\":3,\"y\":2,\"x\":1,\"p\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.c.p) | .c.p = 99",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2,\"p\":2},\"c\":{\"z\":3,\"p\":99},\"m\":{\"z\":3,\"p\":1,\"y\":2,\"x\":1,\"own\":4}}\n",
            ),
            (
                THREE,
                ".c.x = 99",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2,\"p\":2},\"c\":{\"z\":3,\"p\":3,\"x\":99},\"m\":{\"z\":3,\"p\":1,\"x\":1,\"y\":2,\"own\":4}}\n",
            ),
            (
                THREE,
                ".b.x = 99",
                "{\"a\":{\"x\":1,\"p\":1},\"b\":{\"y\":2,\"p\":2,\"x\":99},\"c\":{\"z\":3,\"p\":3},\"m\":{\"z\":3,\"p\":1,\"y\":2,\"x\":1,\"own\":4}}\n",
            ),
            // Two shared keys in interleaved positions: `k2` moves between `a1` and `a2`.
            (
                TWO_KEYS,
                ".m",
                "{\"b1\":100,\"k2\":2,\"b2\":300,\"k1\":1,\"a1\":10,\"a2\":20,\"z\":3}\n",
            ),
            (
                TWO_KEYS,
                "del(.b.k2)",
                "{\"a\":{\"k1\":1,\"a1\":10,\"k2\":2,\"a2\":20},\"b\":{\"b1\":100,\"b2\":300,\"k1\":400},\"m\":{\"b1\":100,\"b2\":300,\"k1\":1,\"a1\":10,\"k2\":2,\"a2\":20,\"z\":3}}\n",
            ),
            (
                TWO_KEYS,
                "del(.b.k1)",
                "{\"a\":{\"k1\":1,\"a1\":10,\"k2\":2,\"a2\":20},\"b\":{\"b1\":100,\"k2\":200,\"b2\":300},\"m\":{\"b1\":100,\"k2\":2,\"b2\":300,\"k1\":1,\"a1\":10,\"a2\":20,\"z\":3}}\n",
            ),
            (
                TWO_KEYS,
                "del(.b.k1, .b.k2)",
                "{\"a\":{\"k1\":1,\"a1\":10,\"k2\":2,\"a2\":20},\"b\":{\"b1\":100,\"b2\":300},\"m\":{\"b1\":100,\"b2\":300,\"k1\":1,\"a1\":10,\"k2\":2,\"a2\":20,\"z\":3}}\n",
            ),
            (
                TWO_KEYS,
                "del(.b.k2) | del(.b.k1)",
                "{\"a\":{\"k1\":1,\"a1\":10,\"k2\":2,\"a2\":20},\"b\":{\"b1\":100,\"b2\":300},\"m\":{\"b1\":100,\"b2\":300,\"k1\":1,\"a1\":10,\"k2\":2,\"a2\":20,\"z\":3}}\n",
            ),
            (
                TWO_KEYS,
                "del(.b.k1) | del(.b.k2)",
                "{\"a\":{\"k1\":1,\"a1\":10,\"k2\":2,\"a2\":20},\"b\":{\"b1\":100,\"b2\":300},\"m\":{\"b1\":100,\"b2\":300,\"k1\":1,\"a1\":10,\"k2\":2,\"a2\":20,\"z\":3}}\n",
            ),
            (
                TWO_KEYS,
                "del(.a.k1)",
                "{\"a\":{\"a1\":10,\"k2\":2,\"a2\":20},\"b\":{\"b1\":100,\"k2\":200,\"b2\":300,\"k1\":400},\"m\":{\"b1\":100,\"k2\":2,\"b2\":300,\"k1\":400,\"a1\":10,\"a2\":20,\"z\":3}}\n",
            ),
            (
                TWO_KEYS,
                "del(.a.k2)",
                "{\"a\":{\"k1\":1,\"a1\":10,\"a2\":20},\"b\":{\"b1\":100,\"k2\":200,\"b2\":300,\"k1\":400},\"m\":{\"b1\":100,\"k2\":200,\"b2\":300,\"k1\":1,\"a1\":10,\"a2\":20,\"z\":3}}\n",
            ),
            // Keys before and after `<<`.
            (
                BEFORE_AFTER,
                "del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"first\":0,\"j\":5,\"k\":1,\"arr\":[1,2],\"last\":9}}\n",
            ),
            (
                BEFORE_AFTER,
                "del(.m.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"first\":0,\"j\":5,\"k\":1,\"arr\":[1,2],\"last\":9}}\n",
            ),
            (
                BEFORE_AFTER,
                "del(.a.k)",
                "{\"a\":{\"arr\":[1,2]},\"b\":{\"k\":2,\"j\":5},\"m\":{\"first\":0,\"k\":2,\"j\":5,\"arr\":[1,2],\"last\":9}}\n",
            ),
            // Multiple `<<` keys in one mapping.
            (
                MULTI_MERGE,
                "del(.a.k)",
                "{\"a\":{\"x\":1},\"b\":{\"k\":2,\"y\":2},\"m\":{\"x\":1,\"mid\":0,\"k\":2,\"y\":2,\"z\":3}}\n",
            ),
            (
                MULTI_MERGE,
                "del(.b.k)",
                "{\"a\":{\"k\":1,\"x\":1},\"b\":{\"y\":2},\"m\":{\"k\":1,\"x\":1,\"mid\":0,\"y\":2,\"z\":3}}\n",
            ),
            // Own key overriding a merged key (after and before `<<`, plus dynamically added).
            (
                OWN_AFTER,
                "del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"arr\":[1,2],\"k\":99,\"z\":3}}\n",
            ),
            (
                OWN_AFTER,
                "del(.a.k)",
                "{\"a\":{\"arr\":[1,2]},\"b\":{\"k\":2,\"j\":5},\"m\":{\"k\":99,\"j\":5,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                OWN_AFTER_MULTI,
                ".m",
                "{\"p\":1,\"y\":2,\"x\":1,\"k\":99,\"z\":3}\n",
            ),
            (
                OWN_AFTER_MULTI,
                "del(.b.p)",
                "{\"a\":{\"k\":1,\"p\":1,\"x\":1},\"b\":{\"y\":2},\"m\":{\"y\":2,\"p\":1,\"x\":1,\"k\":99,\"z\":3}}\n",
            ),
            (
                OWN_AFTER_MULTI,
                ".m |= del(.p)",
                "{\"a\":{\"k\":1,\"p\":1,\"x\":1},\"b\":{\"y\":2},\"m\":{\"y\":2,\"p\":1,\"x\":1,\"k\":99,\"z\":3}}\n",
            ),
            (
                OWN_BEFORE_AND_AFTER,
                ".m",
                "{\"p\":1,\"y\":2,\"x\":1,\"k\":99,\"z\":3}\n",
            ),
            (
                OWN_BEFORE_AND_AFTER,
                "del(.b.p)",
                "{\"a\":{\"k\":1,\"p\":1,\"x\":1},\"b\":{\"y\":2},\"m\":{\"y\":2,\"p\":1,\"x\":1,\"k\":99,\"z\":3}}\n",
            ),
            // An own key placed BEFORE `<<` in non-spec mode is overridden by the merge, so a
            // wholly replaced mapping that changed its value is not falsely reordered.
            (
                OWN_BEFORE_REPLACED,
                r#".m = {"k": 777, "p": 1, "j": 5, "arr": [1, 2], "z": 3} | del(.b.p)"#,
                "{\"a\":{\"k\":1,\"p\":1,\"arr\":[1,2]},\"b\":{\"k\":2,\"j\":5},\"m\":{\"k\":777,\"p\":1,\"j\":5,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                OWN_BEFORE,
                "del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"k\":1,\"j\":5,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                OWN_BEFORE,
                "del(.m.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"k\":1,\"j\":5,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                "defaults: &def\n  timeout: 30\nprod:\n  <<: *def\n  host: a\n",
                ".prod.nokey = 99 | .defaults.nokey = 9",
                "{\"defaults\":{\"timeout\":30,\"nokey\":9},\"prod\":{\"timeout\":30,\"host\":\"a\",\"nokey\":99}}\n",
            ),
            // Aliased merging mapping mirrors the reordered mapping onto `*s`.
            (
                ALIASED,
                "del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"s\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3},\"alias\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                ALIASED,
                "del(.s.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"s\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3},\"alias\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
            (
                ALIASED,
                "del(.alias.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"s\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3},\"alias\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
            ),
            // Multiple mappings sharing the same merge sources, including sequential body deletes.
            (
                SHARED_LIST,
                "del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"l\":[{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3},{\"j\":5,\"k\":1,\"arr\":[1,2],\"w\":4}]}\n",
            ),
            (
                SHARED_LIST,
                ".l[] |= del(.k)",
                "{\"a\":{\"arr\":[1,2]},\"b\":{\"j\":5},\"l\":[{\"j\":5,\"arr\":[1,2],\"z\":3},{\"j\":5,\"arr\":[1,2],\"w\":4}]}\n",
            ),
            (
                SHARED_LIST,
                "with(.l[]; del(.k))",
                "{\"a\":{\"arr\":[1,2]},\"b\":{\"j\":5},\"l\":[{\"j\":5,\"arr\":[1,2],\"z\":3},{\"j\":5,\"arr\":[1,2],\"w\":4}]}\n",
            ),
            (
                SHARED_THREE,
                ".l[] |= del(.k)",
                "{\"a\":{\"k\":1,\"x\":1},\"b\":{\"y\":2},\"c\":{\"w\":3},\"l\":[{\"w\":3,\"y\":2,\"k\":1,\"x\":1,\"z\":1},{\"w\":3,\"y\":2,\"k\":1,\"x\":1,\"z\":2}]}\n",
            ),
            (
                SHARED_THREE,
                "with(.l[]; del(.k))",
                "{\"a\":{\"k\":1,\"x\":1},\"b\":{\"y\":2},\"c\":{\"w\":3},\"l\":[{\"w\":3,\"y\":2,\"k\":1,\"x\":1,\"z\":1},{\"w\":3,\"y\":2,\"k\":1,\"x\":1,\"z\":2}]}\n",
            ),
            // Sequence-shifting `del` rebases merge layouts alongside merged members (#8762 + #8482).
            (
                SEQ_SHIFT,
                "del(.s[0]) | del(.s[1].k)",
                "{\"s\":[{\"k\":1,\"arr\":[1,2]},{\"j\":5},{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}]}\n",
            ),
            (
                SEQ_SHIFT,
                "del(.s[0]) | del(.s[2].k)",
                "{\"s\":[{\"k\":1,\"arr\":[1,2]},{\"j\":5},{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}]}\n",
            ),
            (
                SEQ_SHIFT,
                "del(.s[0], .s[2].k)",
                "{\"s\":[{\"k\":1,\"arr\":[1,2]},{\"j\":5},{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}]}\n",
            ),
            (
                SEQ_SHIFT,
                "del(.s[0], .s[3].k)",
                "{\"s\":[{\"k\":1,\"arr\":[1,2]},{\"j\":5},{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}]}\n",
            ),
        ],
        JSON,
    )
}

#[test]
fn yaml_fix_merge_anchor_to_spec_reorders_after_source_delete() -> Result<()> {
    let del_a_k = "{\"a\":{\"arr\":[1,2]},\"b\":{\"k\":2,\"j\":5},\"m\":{\"arr\":[1,2],\"k\":2,\"j\":5,\"z\":3}}\n";
    assert_rows(
        &[
            (
                BASE_BLOCK,
                ".m",
                "{\"k\":1,\"arr\":[1,2],\"j\":5,\"z\":3}\n",
            ),
            (BASE_BLOCK, "del(.a.k)", del_a_k),
            (
                BASE_BLOCK,
                "del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"k\":1,\"arr\":[1,2],\"j\":5,\"z\":3}}\n",
            ),
            (BASE_BLOCK, "del(.m.k)", del_a_k),
            (BASE_BLOCK, ".m |= del(.k)", del_a_k),
            (
                BASE_BLOCK,
                "del(.a, .m.k)",
                "{\"b\":{\"k\":2,\"j\":5},\"m\":{\"arr\":[1,2],\"k\":2,\"j\":5,\"z\":3}}\n",
            ),
            (
                BASE_BLOCK,
                ".m.new = 99 | .a.new = 88 | del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2],\"new\":88},\"b\":{\"j\":5},\"m\":{\"k\":1,\"arr\":[1,2],\"j\":5,\"z\":3,\"new\":99}}\n",
            ),
            (
                BASE_BLOCK,
                ".m.new = 99 | .b.new = 88 | del(.b.k)",
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5,\"new\":88},\"m\":{\"k\":1,\"arr\":[1,2],\"j\":5,\"z\":3,\"new\":99}}\n",
            ),
            (
                BASE_BLOCK,
                ".m.new = 99 | .a.new = 88 | .m |= del(.k)",
                "{\"a\":{\"arr\":[1,2],\"new\":88},\"b\":{\"k\":2,\"j\":5},\"m\":{\"arr\":[1,2],\"k\":2,\"j\":5,\"z\":3,\"new\":99}}\n",
            ),
            (
                BASE_BLOCK,
                ".m.new = 99 | .b.new = 88 | .m |= del(.k)",
                "{\"a\":{\"arr\":[1,2]},\"b\":{\"k\":2,\"j\":5,\"new\":88},\"m\":{\"arr\":[1,2],\"k\":2,\"j\":5,\"z\":3,\"new\":99}}\n",
            ),
            // Sequential body deletes under spec mode peel sources in forward order.
            (
                SHARED_LIST,
                ".l[] |= del(.k)",
                "{\"a\":{\"arr\":[1,2]},\"b\":{\"j\":5},\"l\":[{\"arr\":[1,2],\"j\":5,\"z\":3},{\"arr\":[1,2],\"j\":5,\"w\":4}]}\n",
            ),
            (
                SHARED_LIST,
                "with(.l[]; del(.k))",
                "{\"a\":{\"arr\":[1,2]},\"b\":{\"j\":5},\"l\":[{\"arr\":[1,2],\"j\":5,\"z\":3},{\"arr\":[1,2],\"j\":5,\"w\":4}]}\n",
            ),
            (
                SHARED_THREE,
                ".l[] |= del(.k)",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2},\"c\":{\"k\":3,\"w\":3},\"l\":[{\"x\":1,\"y\":2,\"k\":3,\"w\":3,\"z\":1},{\"x\":1,\"y\":2,\"k\":3,\"w\":3,\"z\":2}]}\n",
            ),
            (
                SHARED_THREE,
                "with(.l[]; del(.k))",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2},\"c\":{\"k\":3,\"w\":3},\"l\":[{\"x\":1,\"y\":2,\"k\":3,\"w\":3,\"z\":1},{\"x\":1,\"y\":2,\"k\":3,\"w\":3,\"z\":2}]}\n",
            ),
            // Multi-stage writes/deletes across 3 sources under spec mode promote in forward order.
            (
                THREE,
                "del(.m.p)",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2,\"p\":2},\"c\":{\"z\":3,\"p\":3},\"m\":{\"x\":1,\"y\":2,\"p\":2,\"z\":3,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.m.p) | del(.m.p)",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2},\"c\":{\"z\":3,\"p\":3},\"m\":{\"x\":1,\"y\":2,\"z\":3,\"p\":3,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.m.p) | del(.m.p) | del(.m.p)",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2},\"c\":{\"z\":3},\"m\":{\"x\":1,\"y\":2,\"z\":3,\"own\":4}}\n",
            ),
            (
                THREE,
                "del(.m.p) | .m.p = 99",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2,\"p\":99},\"c\":{\"z\":3,\"p\":3},\"m\":{\"x\":1,\"y\":2,\"p\":99,\"z\":3,\"own\":4}}\n",
            ),
            (
                THREE,
                ".m |= del(.p) | .m |= del(.p)",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2},\"c\":{\"z\":3,\"p\":3},\"m\":{\"x\":1,\"y\":2,\"z\":3,\"p\":3,\"own\":4}}\n",
            ),
            (
                THREE,
                ".m |= del(.p) | .m.p = 99",
                "{\"a\":{\"x\":1},\"b\":{\"y\":2,\"p\":99},\"c\":{\"z\":3,\"p\":3},\"m\":{\"x\":1,\"y\":2,\"p\":99,\"z\":3,\"own\":4}}\n",
            ),
        ],
        SPEC_JSON,
    )
}

#[test]
fn yaml_output_explode_inplace_multidoc_and_eval_all() -> Result<()> {
    // `del(.b.k) | explode(.)` matches yq's exact YAML output.
    let (out, code) = run_yq_stdin("del(.b.k) | explode(.)", BASE_BLOCK, &[])?;
    assert_eq!(
        (out.as_str(), code),
        (
            "a: {k: 1, arr: [1, 2]}\nb: {j: 5}\nm:\n  j: 5\n  k: 1\n  arr: [1, 2]\n  z: 3\n",
            0
        )
    );

    // Default YAML output of `del(.b.k)` preserves `!!merge <<: [*a, *b]` as in yq (#8721).
    let (out, code) = run_yq_stdin("del(.b.k)", BASE_BLOCK, &[])?;
    assert_eq!(
        (out.as_str(), code),
        (
            "a: &a {k: 1, arr: [1, 2]}\nb: &b {j: 5}\nm:\n  !!merge <<: [*a, *b]\n  z: 3\n",
            0
        )
    );

    // Multi-document stream.
    let multidoc = format!(
        "{BASE_BLOCK}---\na: &a {{x: 1, z: 9}}\nb: &b {{y: 2, z: 8}}\nitem: {{<<: [*a, *b], k: 0}}\n"
    );
    let (out, code) = run_yq_stdin("del(.b.k)", &multidoc, JSON)?;
    assert_eq!(
        (out.as_str(), code),
        (
            "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n\
             {\"a\":{\"x\":1,\"z\":9},\"b\":{\"y\":2,\"z\":8},\"item\":{\"y\":2,\"z\":9,\"x\":1,\"k\":0}}\n",
            0
        )
    );

    // `--eval-all` (`ea`).
    for filter in ["del(.b.k)", "del(.m.k)"] {
        let (out, code) = run_yq_stdin(filter, BASE_BLOCK, &["ea", "-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), code),
            (
                "{\"a\":{\"k\":1,\"arr\":[1,2]},\"b\":{\"j\":5},\"m\":{\"j\":5,\"k\":1,\"arr\":[1,2],\"z\":3}}\n",
                0
            ),
            "ea {filter}"
        );
    }

    // `-i` (in-place).
    let file = NamedTempFile::new()?;
    std::fs::write(file.path(), BASE_BLOCK)?;
    let path = file.path().to_str().expect("temp path is utf-8");
    let (out, code) = run_yq_file("del(.b.k) | explode(.)", path, &["-i"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "a: {k: 1, arr: [1, 2]}\nb: {j: 5}\nm:\n  j: 5\n  k: 1\n  arr: [1, 2]\n  z: 3\n"
    );
    Ok(())
}
