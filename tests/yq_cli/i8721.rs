//! #8721: merge-key (`<<`) value propagation for newly added anchor keys and `del(.y["<<"])`.
//!
//! Every expected output below was captured live from the pinned `yq` v4.53.3 binary.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC_JSON: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

const BASIC: &str = "x: &c\n  r: 1\ny:\n  <<: *c\n  i: 2\n";
const OVERRIDE: &str = "x: &c\n  r: 1\ny:\n  <<: *c\n  r: 9\n  i: 2\n";
const EQUAL_OVERRIDE: &str = "x: &c\n  r: 1\ny:\n  <<: *c\n  r: 1\n  i: 2\n";
const PRE_SHADOW_W: &str = "x: &c\n  r: 1\ny:\n  w: 99\n  <<: *c\n  i: 2\n";
const OVERRIDE_W: &str = "x: &c\n  r: 1\ny:\n  <<: *c\n  w: 99\n  i: 2\n";
const POS: &str = "x: &c\n  r: 1\ny:\n  a: 0\n  <<: *c\n  i: 2\n";
const TWO: &str = "a: &a {x: 1, z: 9}\nb: &b {y: 2, z: 8}\nitem: {<<: [*a, *b], k: 0}\n";
const ALIASED: &str = "base: &base {m: 1}\nl:\n  - {<<: *base}\n  - &s {<<: *base, z: 1}\n  - *s\n";
const ALIASED_PAIR: &str = "base: &base {m: 1}\nl:\n  - &s {<<: *base, z: 1}\n  - *s\n";
const NESTED: &str = "a: &a {p: 1}\nb: &b {<<: *a, q: 2}\nc: {<<: *b, r: 3}\n";
const TWO_MERGES: &str = "a: &a {p: 1}\nb: &b {q: 2}\ny:\n  <<: *a\n  <<: *b\n  i: 2\n";

/// Newly added keys on an anchor (and anchor replacements) reach every merging mapping in yq's
/// key order, and subsequent stages can write/delete through them (#8721).
#[test]
fn test_added_anchor_keys_reach_merging_mappings_8721() -> Result<()> {
    for (doc, filter, args, want) in [
        (
            BASIC,
            ".x.w = 4",
            JSON,
            "{\"x\":{\"r\":1,\"w\":4},\"y\":{\"r\":1,\"w\":4,\"i\":2}}\n",
        ),
        (
            BASIC,
            ".x = {\"r\": 9, \"w\": 4}",
            JSON,
            "{\"x\":{\"r\":9,\"w\":4},\"y\":{\"r\":9,\"w\":4,\"i\":2}}\n",
        ),
        (
            BASIC,
            ".x = {\"r\": 9, \"w\": 4} | .y.w = 10",
            JSON,
            "{\"x\":{\"r\":9,\"w\":10},\"y\":{\"r\":9,\"w\":10,\"i\":2}}\n",
        ),
        (
            BASIC,
            ".x.w = 4 | del(.y.w)",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"r\":1,\"i\":2}}\n",
        ),
        (
            BASIC,
            ".x = {} | .x.w = 4",
            JSON,
            "{\"x\":{\"w\":4},\"y\":{\"w\":4,\"i\":2}}\n",
        ),
        (
            BASIC,
            ".y = {\"i\": 2} | .x.w = 4",
            JSON,
            "{\"x\":{\"r\":1,\"w\":4},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            ".y.w = 99 | .x.w = 4",
            JSON,
            "{\"x\":{\"r\":1,\"w\":4},\"y\":{\"r\":1,\"i\":2,\"w\":99}}\n",
        ),
        (
            OVERRIDE_W,
            ".x.w = 4",
            JSON,
            "{\"x\":{\"r\":1,\"w\":4},\"y\":{\"r\":1,\"w\":99,\"i\":2}}\n",
        ),
        (
            PRE_SHADOW_W,
            ".x.w = 4",
            JSON,
            "{\"x\":{\"r\":1,\"w\":4},\"y\":{\"w\":4,\"r\":1,\"i\":2}}\n",
        ),
        (
            PRE_SHADOW_W,
            ".x.w = 4",
            SPEC_JSON,
            "{\"x\":{\"r\":1,\"w\":4},\"y\":{\"w\":99,\"r\":1,\"i\":2}}\n",
        ),
        (
            POS,
            ".x.w = 4",
            JSON,
            "{\"x\":{\"r\":1,\"w\":4},\"y\":{\"a\":0,\"r\":1,\"w\":4,\"i\":2}}\n",
        ),
        (
            BASIC,
            "del(.x.r)",
            JSON,
            "{\"x\":{},\"y\":{\"i\":2}}\n",
        ),
        (
            OVERRIDE,
            "del(.x.r)",
            JSON,
            "{\"x\":{},\"y\":{\"r\":9,\"i\":2}}\n",
        ),
        (
            OVERRIDE,
            "del(.y.r)",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"r\":1,\"i\":2}}\n",
        ),
        (
            EQUAL_OVERRIDE,
            "del(.y.r)",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"r\":1,\"i\":2}}\n",
        ),
        (
            TWO,
            ".a.w = 4",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9,\"w\":4},\"b\":{\"y\":2,\"z\":8},\"item\":{\"y\":2,\"z\":9,\"x\":1,\"w\":4,\"k\":0}}\n",
        ),
        (
            TWO,
            ".b.w = 4",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9},\"b\":{\"y\":2,\"z\":8,\"w\":4},\"item\":{\"y\":2,\"z\":9,\"w\":4,\"x\":1,\"k\":0}}\n",
        ),
        (
            TWO,
            ".a.y = 77",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9,\"y\":77},\"b\":{\"y\":2,\"z\":8},\"item\":{\"y\":77,\"z\":9,\"x\":1,\"k\":0}}\n",
        ),
        (
            TWO,
            ".b.x = 77",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9},\"b\":{\"y\":2,\"z\":8,\"x\":77},\"item\":{\"y\":2,\"z\":9,\"x\":1,\"k\":0}}\n",
        ),
        (
            TWO,
            ".a.w = 4 | .item.w = 5",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9,\"w\":5},\"b\":{\"y\":2,\"z\":8},\"item\":{\"y\":2,\"z\":9,\"x\":1,\"w\":5,\"k\":0}}\n",
        ),
        (
            TWO,
            ".a.y = 77 | .item.y = 5",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9,\"y\":77},\"b\":{\"y\":5,\"z\":8},\"item\":{\"y\":77,\"z\":9,\"x\":1,\"k\":0}}\n",
        ),
        (
            TWO,
            ".b.x = 77 | .item.x = 5",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9},\"b\":{\"y\":2,\"z\":8,\"x\":5},\"item\":{\"y\":2,\"z\":9,\"x\":1,\"k\":0}}\n",
        ),
        (
            TWO,
            ".a.w = 4 | .b.w = 5",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9,\"w\":4},\"b\":{\"y\":2,\"z\":8,\"w\":5},\"item\":{\"y\":2,\"z\":9,\"w\":4,\"x\":1,\"k\":0}}\n",
        ),
        (
            TWO,
            ".b.w = 5 | .a.w = 4",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9,\"w\":4},\"b\":{\"y\":2,\"z\":8,\"w\":5},\"item\":{\"y\":2,\"z\":9,\"w\":4,\"x\":1,\"k\":0}}\n",
        ),
        (
            TWO,
            ".a = {\"q\": 1}",
            JSON,
            "{\"a\":{\"q\":1},\"b\":{\"y\":2,\"z\":8},\"item\":{\"y\":2,\"z\":8,\"q\":1,\"k\":0}}\n",
        ),
        (
            TWO,
            ".b = {\"q\": 1}",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9},\"b\":{\"q\":1},\"item\":{\"q\":1,\"x\":1,\"z\":9,\"k\":0}}\n",
        ),
        (
            ALIASED,
            ".base.w = 4",
            JSON,
            "{\"base\":{\"m\":1,\"w\":4},\"l\":[{\"m\":1,\"w\":4},{\"m\":1,\"w\":4,\"z\":1},{\"m\":1,\"w\":4,\"z\":1}]}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// Deleting the merge key (`del(.y["<<"])`, `del(.y."<<")`, `delpaths`) drops non-overridden
/// merged keys, preserves local keys/overrides, and detaches future anchor writes (#8721).
#[test]
fn test_del_merge_key_drops_unoverridden_merged_keys_8721() -> Result<()> {
    for (doc, filter, args, want) in [
        (
            BASIC,
            "del(.y[\"<<\"])",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            "del(.y.\"<<\")",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            "del(.y[\"<<\"])",
            &[][..],
            "x: &c\n  r: 1\ny:\n  i: 2\n",
        ),
        (
            OVERRIDE,
            "del(.y[\"<<\"])",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"r\":9,\"i\":2}}\n",
        ),
        (
            OVERRIDE,
            "del(.y[\"<<\"])",
            &[][..],
            "x: &c\n  r: 1\ny:\n  r: 9\n  i: 2\n",
        ),
        (
            EQUAL_OVERRIDE,
            "del(.y[\"<<\"])",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"r\":1,\"i\":2}}\n",
        ),
        (
            TWO,
            "del(.item[\"<<\"])",
            JSON,
            "{\"a\":{\"x\":1,\"z\":9},\"b\":{\"y\":2,\"z\":8},\"item\":{\"k\":0}}\n",
        ),
        (
            BASIC,
            "del(.y[\"<<\"]) | .x.r = 99",
            JSON,
            "{\"x\":{\"r\":99},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            "del(.y[\"<<\"]) | .x.w = 4",
            JSON,
            "{\"x\":{\"r\":1,\"w\":4},\"y\":{\"i\":2}}\n",
        ),
        (
            OVERRIDE,
            "del(.y[\"<<\"]) | .x.w = 4",
            JSON,
            "{\"x\":{\"r\":1,\"w\":4},\"y\":{\"r\":9,\"i\":2}}\n",
        ),
        (
            BASIC,
            ".y.w = 99 | del(.y[\"<<\"])",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"i\":2,\"w\":99}}\n",
        ),
        (
            BASIC,
            "delpaths([[\"y\",\"<<\"]])",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            "del(.y[\"<<\"], .x.r)",
            JSON,
            "{\"x\":{},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            "del(.[][\"<<\"])",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            "(.y) |= del(.[\"<<\"])",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            "del(.x) | del(.y[\"<<\"])",
            JSON,
            "{\"y\":{\"i\":2}}\n",
        ),
        (
            ALIASED_PAIR,
            "del(.l[0][\"<<\"])",
            JSON,
            "{\"base\":{\"m\":1},\"l\":[{\"z\":1},{\"z\":1}]}\n",
        ),
        (
            ALIASED_PAIR,
            "del(.l[1][\"<<\"])",
            JSON,
            "{\"base\":{\"m\":1},\"l\":[{\"z\":1},{\"z\":1}]}\n",
        ),
        (
            TWO_MERGES,
            "del(.y[\"<<\"])",
            JSON,
            "{\"a\":{\"p\":1},\"b\":{\"q\":2},\"y\":{\"i\":2}}\n",
        ),
        (
            NESTED,
            "del(.c[\"<<\"])",
            JSON,
            "{\"a\":{\"p\":1},\"b\":{\"p\":1,\"q\":2},\"c\":{\"r\":3}}\n",
        ),
        (
            "x: &c\n  r: 1\ny:\n  \"<<\": 5\n  i: 2\n",
            "del(.y[\"<<\"])",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"i\":2}}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter} on {doc:?}");
    }
    Ok(())
}
