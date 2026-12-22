//! #9258 (#9240 remainder): a mapping key's head, foot, and inline comments ride on the key node
//! across `keys`, `keys | reverse`, `to_entries | map(.key)`, and `to_entries | from_entries`
//! (without leaking onto `to_entries | map(.value)`); `[to_entries]` and `{"k": to_entries}` keep
//! comments over typed keys (`1:`, `true:`, `null:`, `01:`); written-back entry and key lists
//! (`.r = (to_entries | reverse)`, `.r = [to_entries]`, `.r = {"k": to_entries}`) preserve
//! comments; and `[to_entries] | .[0] | sort_by(.x)` over multiple documents prints no `---`.
//! Every expected output was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const BASIC: &str = "b: 0 # c0\n# h\nc: 5 # c1\n";
const TOP_HEAD: &str = "# top\nb: 0 # c0\n# h\nc: 5 # c1\n";
const HEAD_FOOT: &str = "# h0\nb: 0 # c0\n# f0\n\n# h1\nc: 5 # c1\n# f1\n";
const BLOCK_KEY_COMMENT: &str = "c: # cc\n  x: 1\n";
const NESTED: &str = "w:\n  # hw0\n  b: 0 # c0\n  # hw1\n  c: # cc\n    x: 1\n";
const TYPED_INT: &str = "1: one # A\n2: two # B\n";
const TYPED_MIXED: &str = "true: yes # T\nnull: nil # N\n1.5: flt # F\n";
const TYPED_SPELLED: &str = "01: oct # O\n0x10: hex # H\n";

/// `(document, flags, filter, expected output from yq v4.53.3)`.
#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    // Key head comments across keys, keys | reverse, map(.key), map(.value)
    (BASIC, &[], "keys", "- b\n# h\n- c\n"),
    (BASIC, &["-P"], "keys", "- b\n# h\n- c\n"),
    (BASIC, &[], "keys | reverse", "# h\n- c\n- b\n"),
    (BASIC, &[], "[keys]", "- - b\n  # h\n  - c\n"),
    (BASIC, &[], "{\"k\": keys}", "k:\n  - b\n  # h\n  - c\n"),
    (BASIC, &[], "keys | . style=\"flow\"", "[b,\n  # h\n  c]\n"),
    (BASIC, &[], "to_entries | map(.key)", "- b\n# h\n- c\n"),
    (BASIC, &[], "to_entries | map(.value)", "- 0 # c0\n- 5 # c1\n"),
    (BASIC, &[], "to_entries | map(.key) | reverse", "# h\n- c\n- b\n"),
    (BASIC, &[], "to_entries | reverse | map(.value)", "- 5 # c1\n- 0 # c0\n"),
    // Document header preprocessing vs --header-preprocess=false on keys
    (TOP_HEAD, &[], "keys", "- b\n# h\n- c\n"),
    (TOP_HEAD, &["--header-preprocess=false"], "keys", "# top\n- b\n# h\n- c\n"),
    (TOP_HEAD, &[], "keys | reverse", "# h\n- c\n- b\n"),
    (TOP_HEAD, &["--header-preprocess=false"], "keys | reverse", "# h\n- c\n# top\n- b\n"),
    // Foot comments and blank-line separation on keys and map(.key)
    (HEAD_FOOT, &["--header-preprocess=false"], "keys", "# h0\n- b\n# f0\n\n# h1\n- c\n# f1\n"),
    (HEAD_FOOT, &["--header-preprocess=false"], "keys | reverse", "# h1\n- c\n# f1\n\n# h0\n- b\n# f0\n"),
    (HEAD_FOOT, &["--header-preprocess=false"], "to_entries | map(.key)", "# h0\n- b\n# f0\n\n# h1\n- c\n# f1\n"),
    (HEAD_FOOT, &["--header-preprocess=false"], "to_entries | map(.value)", "- 0 # c0\n- 5 # c1\n"),
    // Nested mappings and value-owned head comments
    (NESTED, &[], ".w | keys", "# hw0\n- b\n# hw1\n- c # cc\n"),
    (NESTED, &[], ".w | keys | reverse", "# hw1\n- c # cc\n# hw0\n- b\n"),
    (NESTED, &[], ".w | to_entries | map(.key)", "# hw0\n- b\n# hw1\n- c # cc\n"),
    (NESTED, &[], ".w | to_entries | map(.value)", "- 0 # c0\n- x: 1\n"),
    ("# hk\na:\n  # hv\n  1\n# hk2\nb: 2\n", &[], "to_entries | map(.value)", "# hv\n- 1\n- 2\n"),
    ("- a: 1\n  # hk2\n  b: 2 # cb\n", &[], "map(.b)", "- 2 # cb\n"),
    // Inline comment beside a key whose value is a block (c: # cc)
    (BLOCK_KEY_COMMENT, &[], "keys", "- c # cc\n"),
    (BLOCK_KEY_COMMENT, &[], "keys | reverse", "- c # cc\n"),
    (BLOCK_KEY_COMMENT, &[], "to_entries", "- key: c # cc\n  value:\n    x: 1\n"),
    (BLOCK_KEY_COMMENT, &[], "to_entries | reverse", "- key: c # cc\n  value:\n    x: 1\n"),
    (BLOCK_KEY_COMMENT, &[], "[to_entries]", "- - key: c # cc\n    value:\n      x: 1\n"),
    (BLOCK_KEY_COMMENT, &[], "{\"k\": to_entries}", "k:\n  - key: c # cc\n    value:\n      x: 1\n"),
    (BLOCK_KEY_COMMENT, &[], "to_entries | map(.key)", "- c # cc\n"),
    (BLOCK_KEY_COMMENT, &[], "to_entries | map(.value)", "- x: 1\n"),
    (BLOCK_KEY_COMMENT, &[], "to_entries | from_entries", "c: # cc\n  x: 1\n"),
    // Typed keys (number, bool, null, spelled) in [to_entries], {"k": to_entries}, and pipelines
    (TYPED_INT, &[], "to_entries | reverse", "- key: 2\n  value: two # B\n- key: 1\n  value: one # A\n"),
    (TYPED_INT, &[], "[to_entries]", "- - key: 1\n    value: one # A\n  - key: 2\n    value: two # B\n"),
    (TYPED_INT, &[], "{\"k\": to_entries}", "k:\n  - key: 1\n    value: one # A\n  - key: 2\n    value: two # B\n"),
    (TYPED_MIXED, &[], "[to_entries]", "- - key: true\n    value: yes # T\n  - key: null\n    value: nil # N\n  - key: 1.5\n    value: flt # F\n"),
    (TYPED_MIXED, &[], "{\"k\": to_entries, \"n\": 1}", "k:\n  - key: true\n    value: yes # T\n  - key: null\n    value: nil # N\n  - key: 1.5\n    value: flt # F\nn: 1\n"),
    (TYPED_MIXED, &[], "keys | reverse", "- 1.5\n- null\n- true\n"),
    (TYPED_MIXED, &[], "[to_entries] | .[0] | sort_by(.key)", "- key: null\n  value: nil # N\n- key: true\n  value: yes # T\n- key: 1.5\n  value: flt # F\n"),
    ("true: yes # T\n", &["-o=kyaml"], "to_entries | .[0].key", "true\n"),
    (TYPED_SPELLED, &[], "[to_entries]", "- - key: 01\n    value: oct # O\n  - key: 0x10\n    value: hex # H\n"),
    ("!!str 1: a # A\n1: b # B\n", &[], "[to_entries]", "- - key: !!str 1\n    value: a # A\n  - key: 1\n    value: b # B\n"),
    ("!!str 1: a # A\n1: b # B\n", &[], ".r = [to_entries]", "!!str 1: a # A\n1: b # B\nr:\n  - - key: !!str 1\n      value: a # A\n    - key: 1\n      value: b # B\n    - key: r\n      value: null\n"),
    // Written-back entry and key lists (.r = ...)
    (BASIC, &[], ".r = (to_entries | reverse)", "b: 0 # c0\n# h\nc: 5 # c1\nr:\n  - key: r\n    value: null\n  - key: c\n    # h\n    value: 5 # c1\n  - key: b\n    value: 0 # c0\n"),
    (BASIC, &[], ".r = [to_entries]", "b: 0 # c0\n# h\nc: 5 # c1\nr:\n  - - key: b\n      value: 0 # c0\n    - key: c\n      # h\n      value: 5 # c1\n    - key: r\n      value: null\n"),
    (BASIC, &[], ".r = {\"k\": to_entries}", "b: 0 # c0\n# h\nc: 5 # c1\nr:\n  k:\n    - key: b\n      value: 0 # c0\n    - key: c\n      # h\n      value: 5 # c1\n    - key: r\n      value: null\n"),
    (BASIC, &[], ".r = to_entries", "b: 0 # c0\n# h\nc: 5 # c1\nr:\n  - key: b\n    value: 0 # c0\n  - key: c\n    # h\n    value: 5 # c1\n  - key: r\n    value: null\n"),
    (BASIC, &[], ".r = keys", "b: 0 # c0\n# h\nc: 5 # c1\nr:\n  - b\n  # h\n  - c\n  - r\n"),
    (BASIC, &[], ".r = (keys | reverse)", "b: 0 # c0\n# h\nc: 5 # c1\nr:\n  - r\n  # h\n  - c\n  - b\n"),
    (BASIC, &[], ".a.r = [to_entries]", "b: 0 # c0\n# h\nc: 5 # c1\na:\n  r:\n    - - key: b\n        value: 0 # c0\n      - key: c\n        # h\n        value: 5 # c1\n      - key: a\n        value:\n          r: null\n"),
    (BASIC, &[], ".x = 1 | .r = (to_entries | reverse)", "b: 0 # c0\n# h\nc: 5 # c1\nx: 1\nr:\n  - key: r\n    value: null\n  - key: x\n    value: 1\n  - key: c\n    # h\n    value: 5 # c1\n  - key: b\n    value: 0 # c0\n"),
    (BASIC, &[], ".r = [to_entries] | del(.r)", "b: 0 # c0\n# h\nc: 5 # c1\n"),
    ("b: 0 # c0\n# h\nc: 5 # c1\n# hr\nr: 99 # old\nd: 3\n", &[], ".r = (to_entries | reverse)", "b: 0 # c0\n# h\nc: 5 # c1\n# hr\nr:\n  - key: d\n    value: 3\n  - key: r\n    # hr\n    value: 99 # old\n  - key: c\n    # h\n    value: 5 # c1\n  - key: b\n    value: 0 # c0\nd: 3 # old\n"),
    ("1: one # A\n# h\n2: two # B\n", &[], ".r = (to_entries | reverse)", "1: one # A\n# h\n2: two # B\nr:\n  - key: r\n    value: null\n  - key: 2\n    # h\n    value: two # B\n  - key: 1\n    value: one # A\n"),
    ("1: one # A\n# h\n2: two # B\n", &[], ".r = [to_entries]", "1: one # A\n# h\n2: two # B\nr:\n  - - key: 1\n      value: one # A\n    - key: 2\n      # h\n      value: two # B\n    - key: r\n      value: null\n"),
    ("a: 1\n# hw\nw:\n  b: 0 # c0\n  # h\n  c: 5 # c1\n", &[], ".w | to_entries | reverse", "- key: c\n  # h\n  value: 5 # c1\n- key: b\n  value: 0 # c0\n"),
    ("a: 1\n# hw\nw:\n  b: 0 # c0\n  # h\n  c: 5 # c1\n", &[], ".r = (.w | to_entries | reverse)", "a: 1\n# hw\nw:\n  b: 0 # c0\n  # h\n  c: 5 # c1\nr:\n  - key: c\n    # h\n    value: 5 # c1\n  - key: b\n    value: 0 # c0\n"),
    (TOP_HEAD, &[], ".r = (to_entries | reverse)", "# top\nb: 0 # c0\n# h\nc: 5 # c1\nr:\n  - key: r\n    value: null\n  - key: c\n    # h\n    value: 5 # c1\n  - key: b\n    value: 0 # c0\n"),
    (TOP_HEAD, &["--header-preprocess=false"], ".r = (to_entries | reverse)", "# top\nb: 0 # c0\n# h\nc: 5 # c1\nr:\n  - key: r\n    value: null\n  - key: c\n    # h\n    value: 5 # c1\n  - key: b\n    # top\n    value: 0 # c0\n"),
    (BLOCK_KEY_COMMENT, &[], ".r = (to_entries | reverse)", "c: # cc\n  x: 1\nr:\n  - key: r\n    value: null\n  - key: c # cc\n    value:\n      x: 1\n"),
    // Multi-document [to_entries] | .[0] | sort_by(.x) emits no `---` between results
    ("a: 1\n---\nb: 2\n", &[], "[to_entries] | .[0] | sort_by(.x)", "- key: a\n  value: 1\n- key: b\n  value: 2\n"),
    ("a: 1 # ca\n---\nb: 2 # cb\n", &[], "[to_entries] | .[0] | sort_by(.x)", "- key: a\n  value: 1 # ca\n- key: b\n  value: 2 # cb\n"),
];

#[test]
fn test_entries_key_comments_and_writebacks_9258() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, flags, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        if (stdout.as_str(), code) != (*want, 0) {
            wrong.push(format!(
                "{flags:?} {filter} over {doc:?}\n  yq:   {want:?}\n  ours: {stdout:?} ({code})"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Presentation soundness and write-back fallback: when a bool/null key shares its text with a
/// tagged entry (`!!str true:` beside `true:`), constructions conservatively drop the list's
/// comments rather than risk misattributing a tag; when a write-back's replay declines, the
/// authoritative write result is kept (#9258).
#[test]
fn test_ambiguous_tagged_typed_key_soundness_9258() -> Result<()> {
    for (doc, filter, expected) in [
        (
            "!!str true: a # A\ntrue: b # B\n",
            "[to_entries]",
            "- - key: \"true\"\n    value: a\n  - key: true\n    value: b\n",
        ),
        (
            "b: 0 # c0\n",
            ".r = (to_entries | map(select(.value.c)))",
            "b: 0 # c0\nr: []\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
