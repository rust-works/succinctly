//! #8721: preserve `<<: *anchor` merge keys across writes and `-P` when sound, plus fix
//! value-level anchor-addition propagation and `del(.y["<<"])`.
//!
//! Every yq-matching expected output below was captured live from the pinned `yq` v4.53.3 binary.

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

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
        (BASIC, ".x.w = 4 | .y.w", JSON, "4\n"),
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
        // `--yaml-fix-merge-anchor-to-spec` multi-anchor addition precedence (earlier source wins).
        (
            TWO,
            ".a.w = 4",
            SPEC_JSON,
            "{\"a\":{\"x\":1,\"z\":9,\"w\":4},\"b\":{\"y\":2,\"z\":8},\"item\":{\"x\":1,\"z\":9,\"w\":4,\"y\":2,\"k\":0}}\n",
        ),
        (
            TWO,
            ".b.w = 4",
            SPEC_JSON,
            "{\"a\":{\"x\":1,\"z\":9},\"b\":{\"y\":2,\"z\":8,\"w\":4},\"item\":{\"x\":1,\"z\":9,\"y\":2,\"w\":4,\"k\":0}}\n",
        ),
        (
            TWO,
            ".a.y = 77",
            SPEC_JSON,
            "{\"a\":{\"x\":1,\"z\":9,\"y\":77},\"b\":{\"y\":2,\"z\":8},\"item\":{\"x\":1,\"z\":9,\"y\":77,\"k\":0}}\n",
        ),
        (
            TWO,
            ".b.x = 77",
            SPEC_JSON,
            "{\"a\":{\"x\":1,\"z\":9},\"b\":{\"y\":2,\"z\":8,\"x\":77},\"item\":{\"x\":1,\"z\":9,\"y\":2,\"k\":0}}\n",
        ),
        (
            TWO,
            ".a.w = 4 | .b.w = 5",
            SPEC_JSON,
            "{\"a\":{\"x\":1,\"z\":9,\"w\":4},\"b\":{\"y\":2,\"z\":8,\"w\":5},\"item\":{\"x\":1,\"z\":9,\"w\":4,\"y\":2,\"k\":0}}\n",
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
            BASIC,
            "del(.[\"y\"][\"<<\"])",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            "del(.[\"y\"][\"<<\"])",
            &[][..],
            "x: &c\n  r: 1\ny:\n  i: 2\n",
        ),
        (
            "x: &c\n  r: 1\na:\n  b:\n    <<: *c\n    i: 2\n",
            "del(.a[\"b\"][\"<<\"])",
            JSON,
            "{\"x\":{\"r\":1},\"a\":{\"b\":{\"i\":2}}}\n",
        ),
        (
            BASIC,
            "del(.. | .[\"<<\"]?)",
            JSON,
            "{\"x\":{\"r\":1},\"y\":{\"i\":2}}\n",
        ),
        (
            BASIC,
            "del(.. | .[\"<<\"]?)",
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

/// Live-captured `yq` v4.53.3 outputs for writes and `-P` that preserve `!!merge <<: *anchor`
/// (and `!!merge <<: [*a, *b]`) when every soundness condition holds (#8721).
#[test]
fn test_merge_keys_preserved_on_writes_and_pretty_print_8721() -> Result<()> {
    const BASIC_VER: &str = "version: \"3\"\nx: &c\n  r: 1\ny:\n  <<: *c\n  i: 2\n";
    const BASIC_FLOW: &str = "x: &c {r: 1}\ny: {<<: *c, i: 2}\n";
    const BASIC_TAGGED: &str = "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n";
    const MULTI_BLOCK: &str =
        "a: &a\n  x: 1\n  z: 9\nb: &b\n  y: 2\n  z: 8\nitem:\n  <<:\n    - *a\n    - *b\n  k: 0\n";
    const MULTI_BLOCK_FLOW_SEQ: &str =
        "a: &a\n  x: 1\n  z: 9\nb: &b\n  y: 2\n  z: 8\nitem:\n  <<: [*a, *b]\n  k: 0\n";
    const COMMENT_DOC: &str = "x: &c\n  r: 1\ny:\n  # head merge\n  <<: *c # line merge\n  i: 2\n";
    const MERGE_ONLY: &str = "x: &c\n  r: 1\ny:\n  <<: *c\n";
    const ANCHORED_MERGED: &str = "x: &c\n  r: 1\ny: &y\n  <<: *c\n  i: 2\nz: *y\n";

    for (doc, filter, args, want) in [
        // Basic writes and `-P` (single anchor, block and flow, tagged input).
        (
            BASIC,
            ".y.i = 3",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 3\n",
        ),
        (
            BASIC_VER,
            ".version = \"4\"",
            &[][..],
            "version: \"4\"\nx: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        (
            BASIC,
            ".",
            &["-P"][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        (
            BASIC_FLOW,
            ".",
            &["-P"][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        (
            BASIC_FLOW,
            ".y.i = 3",
            &[][..],
            "x: &c {r: 1}\ny: {!!merge <<: *c, i: 3}\n",
        ),
        (
            BASIC_TAGGED,
            ".y.i = 3",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 3\n",
        ),
        // Writes through a merged key mutate the anchor and keep `<<`.
        (
            BASIC,
            ".y.r = 5",
            &[][..],
            "x: &c\n  r: 5\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        (
            BASIC,
            ".y.r += 1",
            &[][..],
            "x: &c\n  r: 2\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        (
            BASIC,
            "del(.y.r)",
            &[][..],
            "x: &c {}\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        (
            BASIC,
            ".y.r = 5 | .x.r = 1",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        // Adding/replacing keys on the anchor reaches `y` and folds cleanly.
        (
            BASIC,
            ".x.w = 4",
            &[][..],
            "x: &c\n  r: 1\n  w: 4\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        (
            BASIC,
            ".x = {\"r\": 9, \"w\": 4}",
            &[][..],
            "x: &c\n  r: 9\n  w: 4\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        // Local overrides keep both `<<` and the local key; diverged updates append a local key.
        (
            OVERRIDE,
            ".y.i = 3",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  r: 9\n  i: 3\n",
        ),
        (
            OVERRIDE,
            ".y.r = 5",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  r: 5\n  i: 2\n",
        ),
        (
            OVERRIDE,
            ".x.r = 5",
            &[][..],
            "x: &c\n  r: 5\ny:\n  !!merge <<: *c\n  r: 9\n  i: 2\n",
        ),
        (
            OVERRIDE,
            "del(.y.r)",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        (
            EQUAL_OVERRIDE,
            ".y.i = 3",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  r: 1\n  i: 3\n",
        ),
        (
            BASIC,
            ".y |= . + {\"r\": 3}",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n  r: 3\n",
        ),
        (
            BASIC,
            ".y.new = 5",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n  new: 5\n",
        ),
        // `<<` position preserved between local keys before and after it, with comments.
        (
            POS,
            ".y.i = 3",
            &[][..],
            "x: &c\n  r: 1\ny:\n  a: 0\n  !!merge <<: *c\n  i: 3\n",
        ),
        (
            POS,
            ".",
            &["-P"][..],
            "x: &c\n  r: 1\ny:\n  a: 0\n  !!merge <<: *c\n  i: 2\n",
        ),
        (
            POS,
            ".y |= . + {\"r\": 3}",
            &[][..],
            "x: &c\n  r: 1\ny:\n  a: 0\n  !!merge <<: *c\n  i: 2\n  r: 3\n",
        ),
        (
            COMMENT_DOC,
            ".y.i = 3",
            &[][..],
            "x: &c\n  r: 1\ny:\n  # head merge\n  !!merge <<: *c # line merge\n  i: 3\n",
        ),
        (
            COMMENT_DOC,
            ".",
            &["-P"][..],
            "x: &c\n  r: 1\ny:\n  # head merge\n  !!merge <<: *c # line merge\n  i: 2\n",
        ),
        // Multi-source `<<: [*a, *b]` (flow, block seq, block flow seq, `-P`, writes & overrides).
        (
            TWO,
            ".item.k = 1",
            &[][..],
            "a: &a {x: 1, z: 9}\nb: &b {y: 2, z: 8}\nitem: {!!merge <<: [*a, *b], k: 1}\n",
        ),
        (
            TWO,
            ".item.z = 7",
            &[][..],
            "a: &a {x: 1, z: 9}\nb: &b {y: 2, z: 7}\nitem: {!!merge <<: [*a, *b], k: 0}\n",
        ),
        (
            TWO,
            "del(.item.z)",
            &[][..],
            "a: &a {x: 1, z: 9}\nb: &b {y: 2}\nitem: {!!merge <<: [*a, *b], k: 0}\n",
        ),
        (
            TWO,
            "del(.a.z)",
            &[][..],
            "a: &a {x: 1}\nb: &b {y: 2, z: 8}\nitem: {!!merge <<: [*a, *b], k: 0}\n",
        ),
        (
            TWO,
            ".item |= . + {\"z\": 77}",
            &[][..],
            "a: &a {x: 1, z: 9}\nb: &b {y: 2, z: 8}\nitem: {!!merge <<: [*a, *b], k: 0, z: 77}\n",
        ),
        (
            MULTI_BLOCK,
            ".item.k = 1",
            &[][..],
            "a: &a\n  x: 1\n  z: 9\nb: &b\n  y: 2\n  z: 8\nitem:\n  !!merge <<:\n    - *a\n    - *b\n  k: 1\n",
        ),
        (
            MULTI_BLOCK_FLOW_SEQ,
            ".item.k = 1",
            &[][..],
            "a: &a\n  x: 1\n  z: 9\nb: &b\n  y: 2\n  z: 8\nitem:\n  !!merge <<: [*a, *b]\n  k: 1\n",
        ),
        (
            MULTI_BLOCK_FLOW_SEQ,
            ".",
            &["-P"][..],
            "a: &a\n  x: 1\n  z: 9\nb: &b\n  y: 2\n  z: 8\nitem:\n  !!merge <<:\n    - *a\n    - *b\n  k: 0\n",
        ),
        (
            MULTI_BLOCK,
            ".",
            &["-P"][..],
            "a: &a\n  x: 1\n  z: 9\nb: &b\n  y: 2\n  z: 8\nitem:\n  !!merge <<:\n    - *a\n    - *b\n  k: 0\n",
        ),
        // Multiple `<<` entries, merge-only mappings, anchored merged maps, and `anchor = ""`.
        (
            TWO_MERGES,
            ".y.i = 3",
            &[][..],
            "a: &a {p: 1}\nb: &b {q: 2}\ny:\n  !!merge <<: *a\n  !!merge <<: *b\n  i: 3\n",
        ),
        (
            MERGE_ONLY,
            ".x.r = 5",
            &[][..],
            "x: &c\n  r: 5\ny:\n  !!merge <<: *c\n",
        ),
        (
            MERGE_ONLY,
            "del(.x.r)",
            &[][..],
            "x: &c {}\ny:\n  !!merge <<: *c\n",
        ),
        (
            MERGE_ONLY,
            ".",
            &["-P"][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n",
        ),
        (
            ANCHORED_MERGED,
            ".x.r = 5",
            &[][..],
            "x: &c\n  r: 5\ny: &y\n  !!merge <<: *c\n  i: 2\nz: *y\n",
        ),
        (
            "x: &c\n  r: 1\ny: &y\n  <<: *c\n  i: 2\n",
            ".y anchor = \"\"",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        // `sort_keys(.)` when anchor stays earlier preserves `<<`.
        (
            BASIC,
            "sort_keys(.)",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 2\n",
        ),
        // `del(.l[1]["<<"])` clears the merge on the anchor and mirrors to `*s`.
        (
            ALIASED_PAIR,
            "del(.l[1][\"<<\"])",
            &[][..],
            "base: &base {m: 1}\nl:\n  - &s {z: 1}\n  - *s\n",
        ),
        // `del(.y["<<"])` on override drops `!!merge <<: *c` while keeping `r: 9` and `i: 2`.
        (
            OVERRIDE,
            "delpaths([[\"y\",\"<<\"]])",
            &[][..],
            "x: &c\n  r: 1\ny:\n  r: 9\n  i: 2\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want, 0),
            "{filter} {args:?} on {doc:?}"
        );
    }

    // `-i` (in-place write) preserves `!!merge <<: *c` as well.
    let file = NamedTempFile::new()?;
    std::fs::write(file.path(), BASIC)?;
    let path = file.path().to_str().expect("temp path is utf-8");
    let (out, code) = run_yq_file(".y.i = 3", path, &["-i"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "x: &c\n  r: 1\ny:\n  !!merge <<: *c\n  i: 3\n"
    );
    Ok(())
}

/// `explode(f)` clears merge records on its targets (expanding them), while soundness expands
/// merges whenever an anchor is deleted, moved later, cleared, non-mapping, or shadowed before
/// `<<` (v1 decline) (#8721).
#[test]
fn test_explode_order_soundness_and_v1_declines_expand_cleanly_8721() -> Result<()> {
    const PRE_SHADOW_R: &str = "x: &c\n  r: 1\ny:\n  r: 9\n  <<: *c\n  i: 2\n";
    const B_BEFORE_A: &str = "b: &c\n  r: 1\na:\n  <<: *c\n  i: 2\n";

    for (doc, filter, want) in [
        // `explode(.y)` and `explode(.)` expand merges as live-captured from yq v4.53.3.
        (BASIC, "explode(.y)", "x: &c\n  r: 1\ny:\n  r: 1\n  i: 2\n"),
        (BASIC, "explode(.)", "x:\n  r: 1\ny:\n  r: 1\n  i: 2\n"),
        // Order soundness (ADR-0018 rule 4(a)): never emit a dangling `*c`.
        (BASIC, "del(.x)", "y:\n  r: 1\n  i: 2\n"),
        (BASIC, "explode(.x)", "x:\n  r: 1\ny:\n  r: 1\n  i: 2\n"),
        (
            B_BEFORE_A,
            "sort_keys(.)",
            "a:\n  r: 1\n  i: 2\nb: &c\n  r: 1\n",
        ),
        // Anchor replaced by non-mapping cannot be merged on read-back: expand cleanly.
        (BASIC, ".x = 5", "x: &c 5\ny:\n  r: 1\n  i: 2\n"),
        (
            BASIC,
            ".x = [1, 2]",
            "x: &c\n  - 1\n  - 2\ny:\n  r: 1\n  i: 2\n",
        ),
        // Replacing `y` wholly with a literal drops its merge record even if values match.
        (
            BASIC,
            ".y = {\"r\": 1, \"i\": 2}",
            "x: &c\n  r: 1\ny:\n  r: 1\n  i: 2\n",
        ),
        // v1 decline: local key written BEFORE `<<` that the merge shadows expands cleanly.
        (
            PRE_SHADOW_R,
            ".y.i = 3",
            "x: &c\n  r: 1\ny:\n  r: 1\n  i: 3\n",
        ),
        // v1 decline at write time: pre-`<<` local key newly shadowed when anchor gains it.
        (
            PRE_SHADOW_W,
            ".x.w = 4",
            "x: &c\n  r: 1\n  w: 4\ny:\n  w: 4\n  r: 1\n  i: 2\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter} on {doc:?}");
        // Every expanded output must parse cleanly back with no dangling anchors.
        let (_, back_code) = run_yq_stdin(".", &stdout, JSON)?;
        assert_eq!(back_code, 0, "round-trip parse failed for {stdout:?}");
    }
    Ok(())
}

/// Soundness declines for anchor redeclaration before `<<`, `--sort-keys` overrides sorting before
/// `"<<"`, quoted/`!!str` merge keys, and per-item comments on sequence `<<:` entries; metadata
/// writes on merged keys land on the anchor (#8721, #9464).
#[test]
fn test_soundness_redecl_sort_keys_and_metadata_writes_8721() -> Result<()> {
    const SORT_OVERRIDE: &str = "x: &c\n  \"1\": 1\n  r: 2\ny:\n  <<: *c\n  \"1\": 999\n  i: 3\n";
    const SORT_NON_SHADOW: &str = "x: &c\n  r: 2\ny:\n  <<: *c\n  \"1\": 999\n  i: 3\n";
    const SORT_KEY_REDECL: &str = "x: &c\n  r: 1\ny:\n  <<: *c\n  &c \"1\": 0\n";
    const STRING_R: &str = "x: &c\n  r: hello\ny:\n  <<: *c\n  i: 2\n";
    const QUOTED_MERGE: &str = "x: &c\n  r: 1\ny:\n  \"<<\": *c\n  i: 2\n";
    const STR_TAG_MERGE: &str = "x: &c\n  r: 1\ny:\n  !!str <<: *c\n  i: 2\n";
    const SEQ_ITEM_COMMENTS: &str =
        "a: &a\n  x: 1\nb: &b\n  y: 2\nitem:\n  <<:\n    - *a # ca\n    - *b # cb\n  k: 0\n";

    for (doc, filter, args, want_yaml, want_json) in [
        // Local key before `<<` redeclaring `&c`: decline folding so `*c` does not bind to `a`.
        (
            POS,
            ".y.a anchor = \"c\"",
            &[][..],
            "x: &c\n  r: 1\ny:\n  a: &c 0\n  r: 1\n  i: 2\n",
            "{\"x\":{\"r\":1},\"y\":{\"a\":0,\"r\":1,\"i\":2}}\n",
        ),
        // Key anchor `&c` moved before `<<` by `--sort-keys`: decline folding.
        (
            SORT_KEY_REDECL,
            ".y.i = 2",
            &["--sort-keys"][..],
            "x: &c\n  r: 1\ny:\n  &c \"1\": 0\n  i: 2\n  r: 1\n",
            "{\"x\":{\"r\":1},\"y\":{\"1\":0,\"i\":2,\"r\":1}}\n",
        ),
        // `--sort-keys` in default mode with override key `"1" < "<<"`: decline folding so
        // `!!merge <<: *c` does not clobber `"1": 999` on read-back.
        (
            SORT_OVERRIDE,
            ".y.i = 4",
            &["--sort-keys"][..],
            "x: &c\n  \"1\": 1\n  r: 2\ny:\n  \"1\": 999\n  i: 4\n  r: 2\n",
            "{\"x\":{\"1\":1,\"r\":2},\"y\":{\"1\":999,\"i\":4,\"r\":2}}\n",
        ),
        // `--sort-keys` with a non-shadowed local key `"1" < "<<"` still folds cleanly.
        (
            SORT_NON_SHADOW,
            ".y.i = 4",
            &["--sort-keys"][..],
            "x: &c\n  r: 2\ny:\n  \"1\": 999\n  !!merge <<: *c\n  i: 4\n",
            "{\"x\":{\"r\":2},\"y\":{\"1\":999,\"r\":2,\"i\":4}}\n",
        ),
        // Metadata writes on merged keys land on the anchor and keep `<<: *c` folded (#9464).
        (
            BASIC,
            ".y.r line_comment = \"hi\"",
            &[][..],
            "x: &c\n  r: 1 # hi\ny:\n  !!merge <<: *c\n  i: 2\n",
            "{\"x\":{\"r\":1},\"y\":{\"r\":1,\"i\":2}}\n",
        ),
        (
            BASIC,
            ".y.r tag = \"!custom\"",
            &[][..],
            "x: &c\n  r: !custom 1\ny:\n  !!merge <<: *c\n  i: 2\n",
            "{\"x\":{\"r\":1},\"y\":{\"r\":1,\"i\":2}}\n",
        ),
        (
            STRING_R,
            ".y.r style = \"single\"",
            &[][..],
            "x: &c\n  r: 'hello'\ny:\n  !!merge <<: *c\n  i: 2\n",
            "{\"x\":{\"r\":\"hello\"},\"y\":{\"r\":\"hello\",\"i\":2}}\n",
        ),
        // Quoted `"<<": *c` and `!!str <<: *c` are ordinary string keys (#8740), not `!!merge`
        // keys, so writes preserve their spelling and alias rather than expanding or rewriting.
        (
            QUOTED_MERGE,
            ".y.i = 3",
            &[][..],
            "x: &c\n  r: 1\ny:\n  \"<<\": *c\n  i: 3\n",
            "{\"x\":{\"r\":1},\"y\":{\"r\":1,\"i\":3}}\n",
        ),
        (
            STR_TAG_MERGE,
            ".y.i = 3",
            &[][..],
            "x: &c\n  r: 1\ny:\n  !!str <<: *c\n  i: 3\n",
            "{\"x\":{\"r\":1},\"y\":{\"r\":1,\"i\":3}}\n",
        ),
        // Per-item comments on sequence `<<:` decline folding rather than silently dropping them.
        (
            SEQ_ITEM_COMMENTS,
            ".item.k = 1",
            &[][..],
            "a: &a\n  x: 1\nb: &b\n  y: 2\nitem:\n  y: 2\n  x: 1\n  k: 1\n",
            "{\"a\":{\"x\":1},\"b\":{\"y\":2},\"item\":{\"y\":2,\"x\":1,\"k\":1}}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want_yaml, 0),
            "{filter} {args:?} on {doc:?}"
        );
        let (back_json, back_code) = run_yq_stdin(".", &stdout, JSON)?;
        assert_eq!(
            (back_json.as_str(), back_code),
            (want_json, 0),
            "round-trip JSON mismatch for {stdout:?}"
        );
    }
    Ok(())
}
