//! #9015: owned-value lookups through nested (2-level and N-level) YAML `<<` merges.
//! Every expected output is live-verified against pinned `yq v4.53.3` (and `/usr/bin/jq 1.7.1`).

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin};

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC_JSON: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

const NMERGE: &str =
    "base: &base\n  p: 1\nmid: &mid\n  <<: *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

const THREE: &str = "root: &root\n  w: 0\nbase: &base\n  <<: *root\n  p: 1\nmid: &mid\n  <<: *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

const FOUR: &str = "x0: &x0\n  k0: 0\nx1: &x1\n  <<: *x0\n  k1: 1\nx2: &x2\n  <<: *x1\n  k2: 2\nx3: &x3\n  <<: *x2\n  k3: 3\nd:\n  <<: *x3\n  z: 4\n";

const OVERRIDE: &str =
    "base: &base\n  p: 1\n  q: 2\nmid: &mid\n  <<: *base\n  q: 20\nd:\n  <<: *mid\n  p: 10\n";

/// A source member written after the source's own `<<` overrides the own key of the copy (#9015).
const SOURCE_MEMBER_OVERRIDES: &str = "a: &a {k: 3}\nb: &b {<<: *a, k: q}\nc: {k: s, <<: *b}\n";

const SEQ: &str = "b1: &b1\n  p: 1\n  q: 10\nb2: &b2\n  q: 20\n  s: 30\nmid: &mid\n  <<: [*b1, *b2]\n  r: 3\nd:\n  <<: *mid\n  t: 4\n";

const QUOTED: &str =
    "base: &base\n  p: 1\nmid: &mid\n  \"<<\": *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

/// A merge list two levels down: the last source wins in yq's default reading, the first under
/// `--yaml-fix-merge-anchor-to-spec`.
const LIST_TWO_DOWN: &str =
    "b1: &b1\n  q: 10\nb2: &b2\n  q: 20\nmid: &mid\n  <<: [*b1, *b2]\nd:\n  <<: *mid\n";

const NUMKEY: &str =
    "base: &base\n  1: one\nmid: &mid\n  <<: *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

#[test]
fn owned_lookup_through_nested_merge_reads_merged_key() -> Result<()> {
    for (filter, args, expected) in [
        (".base.p = 9 | .d.p", JSON, "9\n"),
        (".base.p = 9 | .d.p", &[][..], "9\n"),
        (".base.p = 9 | .d.q", JSON, "2\n"),
        (".base.p = 9 | .d.r", JSON, "3\n"),
        (".base.p = 9 | .d[\"p\"]", JSON, "9\n"),
        ("{\"a\": .} | .a.d.p", JSON, "1\n"),
        ("{\"a\": .} | .a.d.p", &[][..], "1\n"),
        ("[.] | .[0].d.p", JSON, "1\n"),
        (".d as $d | $d.p", JSON, "1\n"),
        (".d | .r = 99 | .p", JSON, "1\n"),
        (".d | .p = 99 | .p", JSON, "99\n"),
        (".d | del(.r) | .p", JSON, "1\n"),
        (".base.p = 9 | .d | select(.p == 9) | .r", JSON, "3\n"),
    ] {
        assert_eq!(
            run_yq_stdin(filter, NMERGE, args)?,
            (expected.into(), 0),
            "filter={filter} args={args:?}"
        );
    }
    assert_eq!(
        run_yq_stdin("{\"a\": .} | .a.d[1]", NUMKEY, JSON)?,
        ("\"one\"\n".into(), 0)
    );
    Ok(())
}

#[test]
fn owned_nested_merge_keeps_inner_merge_key_when_printed_or_queried_with_has() -> Result<()> {
    for (filter, expected) in [
        (".base.p = 9 | .d", "{\"<<\":{\"p\":9},\"q\":2,\"r\":3}\n"),
        ("{\"a\": .} | .a.d", "{\"<<\":{\"p\":1},\"q\":2,\"r\":3}\n"),
        (".base.p = 9 | .d | has(\"p\")", "false\n"),
        (".base.p = 9 | .d | has(\"<<\")", "true\n"),
        (".base.p = 9 | .d | has(\"r\")", "true\n"),
    ] {
        assert_eq!(
            run_yq_stdin(filter, NMERGE, JSON)?,
            (expected.into(), 0),
            "filter={filter}"
        );
    }
    Ok(())
}

#[test]
fn a_merge_list_two_levels_down_picks_the_source_yq_picks_in_both_orders() -> Result<()> {
    for (filter, args, expected) in [
        ("{\"a\": .} | .a.d.q", JSON, "20\n"),
        (".b1.q = 1 | .d.q", JSON, "20\n"),
        ("{\"a\": .} | .a.d.q", SPEC_JSON, "10\n"),
        (".b1.q = 1 | .d.q", SPEC_JSON, "1\n"),
    ] {
        assert_eq!(
            run_yq_stdin(filter, LIST_TWO_DOWN, args)?,
            (expected.into(), 0),
            "filter={filter} args={args:?}"
        );
    }
    Ok(())
}

#[test]
fn own_key_a_source_member_overrode_is_not_overridden_by_the_hoisted_merge() -> Result<()> {
    for (filter, expected) in [
        ("{\"x\": .c} | .x.k", "\"q\"\n"),
        ("to_entries | .[2].value.k", "\"q\"\n"),
        (".z = 1 | [.c.k]", "[\"q\"]\n"),
        (".c.k", "\"q\"\n"),
    ] {
        assert_eq!(
            run_yq_stdin(filter, SOURCE_MEMBER_OVERRIDES, JSON)?,
            (expected.into(), 0),
            "filter={filter}"
        );
    }
    Ok(())
}

#[test]
fn owned_nested_merge_precedence_sequences_multi_level_and_controls() -> Result<()> {
    assert_eq!(
        run_yq_stdin(".base.p = 9 | [.d.p, .d.q]", OVERRIDE, JSON)?,
        ("[10,20]\n".into(), 0)
    );
    // An own key written before the `<<` (`BEFORE_IN_D`, `BEFORE_IN_MID`) is deliberately not
    // asserted: yq lets the later `<<` override it (`9`, `1`, `9`), but a copy records no order, so
    // preferring the `<<` there turned `c: {k: s, <<: *b}`'s right `q` into `3`
    // (`own_key_a_source_member_overrode_is_not_overridden_by_the_hoisted_merge`). Owned by #7243.
    assert_eq!(
        run_yq_stdin(".b1.q = 9 | [.d.p, .d.q, .d.s, .d.r, .d.t]", SEQ, JSON)?,
        ("[1,20,30,3,4]\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin(".b1.q = 9 | [.d.p, .d.q, .d.s]", SEQ, SPEC_JSON)?,
        ("[1,9,30]\n".into(), 0)
    );
    // 3-level and 4-level chains
    assert_eq!(
        run_yq_stdin(".root.w = 9 | .d.w", THREE, JSON)?,
        ("9\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin("{\"a\": .} | .a.d.w", THREE, JSON)?,
        ("0\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin("{\"a\": .} | .a.d.k0", FOUR, JSON)?,
        ("0\n".into(), 0)
    );
    // Quoted `"<<"`, literal `{"<<": ...}`, and jq mode never follow `"<<"`.
    assert_eq!(
        run_yq_stdin("{\"a\": .} | .a.d.p", QUOTED, JSON)?,
        ("null\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin("{\"a\": {\"<<\": {\"p\": 1}}} | .a.p", "null\n", JSON)?,
        ("null\n".into(), 0)
    );
    assert_eq!(
        run_jq_stdin(".a.p", "{\"a\":{\"<<\":{\"p\":1}}}", &["-c"])?,
        ("null\n".into(), 0)
    );
    Ok(())
}

