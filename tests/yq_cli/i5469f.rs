//! #5469 (slice b): `keys` preserves each key's node presentation (anchor `&k`, alias `*a`,
//! explicit tag `!!str` / `!foo`, quoting, `!!merge` on plain `<<`) across write/assignment
//! routes (`.c |= keys`, `.c = (.c | keys)`, `.d = (.c | keys)`, `. |= keys`, `. = keys`,
//! nested paths, comma updates, construction RHSs) and across later stages after a construction
//! (`[.c | keys] | .[0]`, `{"x": (.c | keys)} | .x`, `.c | [keys] | .[0]`, `map(.)`, `flatten`).
//! Every matching row was captured from yq v4.53.3; dangling-alias rows follow ADR-0018 rule 4(a)
//! and resolve to the key's text so the output always reads back cleanly.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const DOC_FULL: &str = "b: &a xy\nc:\n  &k !!str key: 1\n  !foo bar: 2\n  <<: {p: 1}\n  \"<<\": 3\n  !!str 1: 4\n  'q': 5\n  \"dq\": 6\n  *a : 7\n  plain: 8\n";

const FULL_KEYS_ALIAS: &str = "  - &k !!str key\n  - !foo bar\n  - !!merge <<\n  - \"<<\"\n  - !!str 1\n  - 'q'\n  - \"dq\"\n  - *a\n  - plain\n";

const FULL_KEYS_RESOLVED: &str = "- &k !!str key\n- !foo bar\n- !!merge <<\n- \"<<\"\n- !!str 1\n- 'q'\n- \"dq\"\n- xy\n- plain\n";

const DOC_MERGE_ANCHOR: &str = "a: &a\n  p: 1\nc:\n  <<: *a\n  k: 2\n";

const DOC_SELF_ANCHOR: &str = "c:\n  &k key: 1\n  *k : 2\n  plain: 3\n";

#[test]
fn test_keys_write_and_assign_preserves_key_node_presentation_5469() -> Result<()> {
    let want_full = format!("b: &a xy\nc:\n{FULL_KEYS_ALIAS}");
    let want_with_d = format!("b: &a xy\nc:\n{FULL_KEYS_ALIAS}d: 1\n");
    for (filter, args, want) in [
        (".c |= keys", &[][..], want_full.as_str()),
        (".c = (.c | keys)", &[][..], want_full.as_str()),
        (".c |= (. | keys)", &[][..], want_full.as_str()),
        ("select(.c) | .c |= keys", &[][..], want_full.as_str()),
        (". |= (.c |= keys)", &[][..], want_full.as_str()),
        (
            ".c |= keys",
            &["-P"][..],
            "b: &a xy\nc:\n  - &k key\n  - !foo bar\n  - !!merge <<\n  - \"<<\"\n  - \"1\"\n  - q\n  - dq\n  - *a\n  - plain\n",
        ),
        (
            ".c |= keys",
            &["-o=json", "-I0"][..],
            "{\"b\":\"xy\",\"c\":[\"key\",\"bar\",\"<<\",\"<<\",\"1\",\"q\",\"dq\",\"xy\",\"plain\"]}\n",
        ),
        (
            ".c |= (keys | . style = \"flow\")",
            &[][..],
            "b: &a xy\nc: [&k !!str key, !foo bar, !!merge <<, \"<<\", !!str 1, 'q', \"dq\", *a, plain]\n",
        ),
        (
            ".c |= keys | .c style = \"flow\"",
            &[][..],
            "b: &a xy\nc: [&k !!str key, !foo bar, !!merge <<, \"<<\", !!str 1, 'q', \"dq\", *a, plain]\n",
        ),
        (".c |= keys | .d = 1", &[][..], want_with_d.as_str()),
        (".c |= keys | .c[0]", &[][..], "key\n"),
        // Anchor soundness (rule 4(a)): `b: &a` is outside the extracted `.c` or deleted by
        // `del(.b)`, so `*a` resolves to `xy` while every other key keeps its node.
        ("(.c |= keys) | .c", &[][..], FULL_KEYS_RESOLVED),
        (
            "del(.b) | .c |= keys",
            &[][..],
            "c:\n  - &k !!str key\n  - !foo bar\n  - !!merge <<\n  - \"<<\"\n  - !!str 1\n  - 'q'\n  - \"dq\"\n  - xy\n  - plain\n",
        ),
        (
            "del(.b) | .c |= keys",
            &["-o=json", "-I0"][..],
            "{\"c\":[\"key\",\"bar\",\"<<\",\"<<\",\"1\",\"q\",\"dq\",\"xy\",\"plain\"]}\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC_FULL, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want, 0),
            "{filter} {args:?}: {stderr:?}"
        );
    }
    // Dangling-anchor soundness read-back check.
    let (written, stderr, code) = run_yq_stdin_with_stderr("del(.b) | .c |= keys", DOC_FULL, &[])?;
    assert_eq!(code, 0, "{stderr:?}");
    let (reread, stderr, code) = run_yq_stdin_with_stderr(".", &written, &["-o=json", "-I0"])?;
    assert_eq!(
        (reread.as_str(), code),
        (
            "{\"c\":[\"key\",\"bar\",\"<<\",\"<<\",\"1\",\"q\",\"dq\",\"xy\",\"plain\"]}\n",
            0
        ),
        "{stderr:?}"
    );
    Ok(())
}

#[test]
fn test_keys_write_root_and_merge_keys_5469() -> Result<()> {
    let root_merge = "a: &a\n  p: 1\n<<: *a\nk: 2\n";
    let root_full = "&k !!str key: 1\n!foo bar: 2\n<<: {p: 1}\n\"<<\": 3\n!!str 1: 4\n'q': 5\n\"dq\": 6\nplain: 7\n";
    let root_full_keys =
        "- &k !!str key\n- !foo bar\n- !!merge <<\n- \"<<\"\n- !!str 1\n- 'q'\n- \"dq\"\n- plain\n";
    for (doc, filter, args, want) in [
        (
            DOC_MERGE_ANCHOR,
            ".c |= keys",
            &[][..],
            "a: &a\n  p: 1\nc:\n  - !!merge <<\n  - k\n",
        ),
        (
            DOC_MERGE_ANCHOR,
            ".c = (.c | keys)",
            &[][..],
            "a: &a\n  p: 1\nc:\n  - !!merge <<\n  - k\n",
        ),
        (
            DOC_MERGE_ANCHOR,
            ".d = (.c | keys)",
            &[][..],
            "a: &a\n  p: 1\nc:\n  !!merge <<: *a\n  k: 2\nd:\n  - !!merge <<\n  - k\n",
        ),
        (
            DOC_MERGE_ANCHOR,
            ".c |= keys",
            &["-o=json", "-I0"][..],
            "{\"a\":{\"p\":1},\"c\":[\"<<\",\"k\"]}\n",
        ),
        (
            DOC_MERGE_ANCHOR,
            ".d = (.c | keys)",
            &["-o=json", "-I0"][..],
            "{\"a\":{\"p\":1},\"c\":{\"p\":1,\"k\":2},\"d\":[\"<<\",\"k\"]}\n",
        ),
        (root_merge, ". |= keys", &[][..], "- a\n- !!merge <<\n- k\n"),
        (root_merge, ". = keys", &[][..], "- a\n- !!merge <<\n- k\n"),
        (
            root_merge,
            ". |= keys",
            &["-o=json", "-I0"][..],
            "[\"a\",\"<<\",\"k\"]\n",
        ),
        (root_full, ". |= keys", &[][..], root_full_keys),
        (root_full, ". = keys", &[][..], root_full_keys),
        (
            root_full,
            ". |= keys",
            &["-P"][..],
            "- &k key\n- !foo bar\n- !!merge <<\n- \"<<\"\n- \"1\"\n- q\n- dq\n- plain\n",
        ),
        (
            "# doc head\n---\n&k a: 1\n'q': 2\n# doc foot\n",
            ". |= keys",
            &[][..],
            "# doc head\n---\n- &k a\n- 'q'\n# doc foot\n",
        ),
        (
            "# doc head\n---\n&k a: 1\n'q': 2\n\n# doc foot\n",
            ". |= keys",
            &[][..],
            "# doc head\n---\n- &k a\n- 'q'\n# doc foot\n",
        ),
        (
            "b: 1\nc:\n  &k x: 1\n# doc foot\n",
            ". = (.c | keys)",
            &[][..],
            "- &k x\n",
        ),
        (DOC_FULL, ". = (.c | keys)", &[][..], FULL_KEYS_RESOLVED),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want, 0),
            "{filter} {args:?}: {stderr:?}"
        );
    }
    Ok(())
}

#[test]
fn test_keys_write_self_anchor_alias_and_target_metadata_5469() -> Result<()> {
    for (doc, filter, want) in [
        // Self-anchored key `&k key` followed by `*k : 2` keeps both `- &k key` and `- *k`.
        (
            DOC_SELF_ANCHOR,
            ".c |= keys",
            "c:\n  - &k key\n  - *k\n  - plain\n",
        ),
        (
            DOC_SELF_ANCHOR,
            ".c = (.c | keys)",
            "c:\n  - &k key\n  - *k\n  - plain\n",
        ),
        (
            "&k key: 1\n*k : 2\nplain: 3\n",
            ". |= keys",
            "- &k key\n- *k\n- plain\n",
        ),
        // Value alias pointing to an anchored key survives `.c |= keys`.
        (
            "c:\n  &k key: 1\n  other: 2\nd: *k\n",
            ".c |= keys",
            "c:\n  - &k key\n  - other\nd: *k\n",
        ),
        // Value anchor inside `.c` removed by `.c |= keys`: later `*v` resolves cleanly (rule 4(a)).
        (
            "c:\n  a: &v 1\n  b: 2\ne: *v\n",
            ".c |= keys",
            "c:\n  - a\n  - b\ne: 1\n",
        ),
        // Target container keeps its own anchor, custom tag, key line comment, and head comment.
        (
            "c: &cnode\n  &k key: 1\n  plain: 2\ne: *cnode\n",
            ".c |= keys",
            "c: &cnode\n  - &k key\n  - plain\ne: *cnode\n",
        ),
        (
            "c: !mytag\n  &k key: 1\n  plain: 2\n",
            ".c |= keys",
            "c: !mytag\n  - &k key\n  - plain\n",
        ),
        (
            "# head\nb: &a xy\nc: # c line comment\n  &k key: 1\n  'q': 2\n",
            ".c |= keys",
            "# head\nb: &a xy\nc: # c line comment\n  - &k key\n  - 'q'\n",
        ),
        (
            "c: {&k a: 1, 'q': 2} # cmt\ne: 1\n",
            ".c |= keys",
            "c:\n  - &k a\n  - 'q'\ne: 1 # cmt\n",
        ),
        // Flow mapping becomes block sequence; existing non-empty flow array keeps flow while
        // empty flow array `[]` grows to block.
        (
            "c: {&k a: 1, 'q': 2}\n",
            ".c |= keys",
            "c:\n  - &k a\n  - 'q'\n",
        ),
        (
            "c: {&k a: 1, 'q': 2}\nd: [1, 2]\n",
            ".d = (.c | keys)",
            "c: {&k a: 1, 'q': 2}\nd: [&k a, 'q']\n",
        ),
        (
            "c: {&k a: 1, 'q': 2}\nd: []\n",
            ".d = (.c | keys)",
            "c: {&k a: 1, 'q': 2}\nd:\n  - &k a\n  - 'q'\n",
        ),
        // Nested targets, new nested paths, comma updates, and construction RHSs.
        (
            "a:\n  c:\n    &k !!str x: 1\n    'q': 2\n",
            ".a.c |= keys",
            "a:\n  c:\n    - &k !!str x\n    - 'q'\n",
        ),
        (
            "arr:\n  - &k key: 1\n    'q': 2\n",
            ".arr[0] |= keys",
            "arr:\n  - - &k key\n    - 'q'\n",
        ),
        (
            "arr:\n  - &k key: 1\n    'q': 2\n",
            ".arr[0] = (.arr[0] | keys)",
            "arr:\n  - - &k key\n    - 'q'\n",
        ),
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            ".x.y = (.c | keys)",
            "c:\n  &k a: 1\n  'q': 2\nx:\n  y:\n    - &k a\n    - 'q'\n",
        ),
        (
            "c:\n  &k a: 1\nd:\n  'q': 2\n",
            "(.c, .d) |= keys",
            "c:\n  - &k a\nd:\n  - 'q'\n",
        ),
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            ".c |= [keys]",
            "c:\n  - - &k a\n    - 'q'\n",
        ),
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            ".d = [.c | keys]",
            "c:\n  &k a: 1\n  'q': 2\nd:\n  - - &k a\n    - 'q'\n",
        ),
        // Non-string keys, empty mappings, and sequences.
        (
            "b: &q 3\nc:\n  1: a\n  &k x: 2\n  true: 3\n  1.5: 4\n  \"2\": 5\n",
            ".c |= keys",
            "b: &q 3\nc:\n  - 1\n  - &k x\n  - true\n  - 1.5\n  - \"2\"\n",
        ),
        ("c: {}\n", ".c |= keys", "c: []\n"),
        ("{}\n", ". |= keys", "[]\n"),
        ("c: [a, b]\n", ".c |= keys", "c: [0, 1]\n"),
        ("c:\n  - a\n  - b\n", ".c |= keys", "c:\n  - 0\n  - 1\n"),
        // Identity-update wrapper stays intact when inner filter yields empty, and never applies
        // an inner `keys` overlay onto an untouched document even when values match (yq v4.53.3).
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            ". |= (select(false) | .c |= keys)",
            "c:\n  &k a: 1\n  'q': 2\n",
        ),
        (
            "c:\n  &k a: 1\n  'q': 2\nd:\n  - a\n  - q\n",
            ". |= (select(false) | .d = (.c | keys))",
            "c:\n  &k a: 1\n  'q': 2\nd:\n  - a\n  - q\n",
        ),
        (
            "c:\n  - &a 0 # comment\n  - 1\ne: *a\n",
            ". |= (select(false) | .c |= keys)",
            "c:\n  - &a 0 # comment\n  - 1\ne: *a\n",
        ),
        (
            "x: 1\nc:\n  - &a 0 # comment\n  - 1\ne: *a\n---\nx: 2\nc:\n  a: 1\n  q: 2\n",
            ". |= (select(.x == 2) | .c |= keys)",
            "x: 1\nc:\n  - &a 0 # comment\n  - 1\ne: *a\n---\nx: 2\nc:\n  - a\n  - q\n",
        ),
        // Later overwrite / delete-then-overwrite invalidates earlier key-node overlay even when
        // the newly written value equals the old `keys` result.
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            ".c |= keys | .c = [\"a\", \"q\"]",
            "c:\n  - a\n  - q\n",
        ),
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            ".c |= (keys | . style = \"flow\") | .c = [\"a\", \"q\"]",
            "c:\n  - a\n  - q\n",
        ),
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            ".c |= keys | del(.c) | .c = [\"a\", \"q\"]",
            "c:\n  - a\n  - q\n",
        ),
        // `.c = keys` when `.c` already exists: RHS `keys` reads root `.`, not `.c`.
        (
            "&r a: 1\n'c':\n  x: 2\n",
            ".c = keys",
            "&r a: 1\n'c':\n  - &r a\n  - 'c'\n",
        ),
        // Conflicting prior write on `.c` declines the pristine-cursor rewrite so `"x"` is kept.
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            ".c.x = 1 | .c |= keys",
            "c:\n  - a\n  - q\n  - x\n",
        ),
        // Alias target is declined by `resolve_keys_writes`: keeps documented rule-4(b) rebinding
        // (`limitations.md`) without duplicating `&k`.
        (
            "a: &a\n  &k x: 1\nb: *a\n",
            ".b |= keys",
            "a: &a\n  &k x: 1\nb:\n  - x\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}: {stderr:?}");
    }
    // JSON value checks: non-string keys, earlier rewrite kept after later overwrite of `.c`,
    // conflicting prior write, and `(.c |= keys) | .c` on alias-free/merge-free YAML.
    for (doc, filter, want) in [
        (
            "c:\n  1: a\n  &k x: 2\n  true: 3\n  1.5: 4\n  \"2\": 5\n",
            ".c |= keys",
            "{\"c\":[1,\"x\",true,1.5,\"2\"]}\n",
        ),
        (
            DOC_MERGE_ANCHOR,
            ".c |= keys | .d = .c | .c = 1",
            "{\"a\":{\"p\":1},\"c\":1,\"d\":[\"<<\",\"k\"]}\n",
        ),
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            ".c.x = 1 | .c |= keys",
            "{\"c\":[\"a\",\"q\",\"x\"]}\n",
        ),
        ("c:\n  1: a\n  true: 3\n", "(.c |= keys) | .c", "[1,true]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I0"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}: {stderr:?}");
    }
    // Missing, null, scalar, or aliased-read targets still fail; vivification (#2481) is preserved.
    for (doc, filter) in [
        ("a: 1\n", ".c |= keys"),
        ("c: null\n", ".c |= keys"),
        ("c: 1\n", ".c |= keys"),
        ("a: &a\n  &k x: 1\nb: *a\n", "[.b | keys] | .[0]"),
    ] {
        let (stdout, _, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter} on {doc:?}");
    }
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".x = (keys)", "a: 1\n", &["-o=json", "-I0"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("{\"a\":1,\"x\":[\"a\",\"x\"]}\n", 0),
        "{stderr:?}"
    );
    Ok(())
}

#[test]
fn test_keys_later_stages_after_construction_5469() -> Result<()> {
    for (doc, filter, args, want) in [
        (DOC_FULL, "[.c | keys] | .[0]", &[][..], FULL_KEYS_RESOLVED),
        (
            DOC_FULL,
            "[.c | keys] | .[0]",
            &["-P"][..],
            "- &k key\n- !foo bar\n- !!merge <<\n- \"<<\"\n- \"1\"\n- q\n- dq\n- xy\n- plain\n",
        ),
        (
            DOC_FULL,
            "[.c | keys] | .[0]",
            &["-o=json", "-I0"][..],
            "[\"key\",\"bar\",\"<<\",\"<<\",\"1\",\"q\",\"dq\",\"xy\",\"plain\"]\n",
        ),
        (
            DOC_FULL,
            "{\"x\": (.c | keys)} | .x",
            &[][..],
            FULL_KEYS_RESOLVED,
        ),
        (DOC_FULL, ".c | [keys] | .[0]", &[][..], FULL_KEYS_RESOLVED),
        (
            DOC_FULL,
            "[.b, (.c | keys)] | .[1]",
            &[][..],
            FULL_KEYS_RESOLVED,
        ),
        (
            DOC_FULL,
            "[.c | keys] | .[0] | map(.)",
            &[][..],
            FULL_KEYS_RESOLVED,
        ),
        (
            DOC_FULL,
            "[.c | keys] | flatten",
            &[][..],
            FULL_KEYS_RESOLVED,
        ),
        (DOC_FULL, "[.c | keys] | .[0][0]", &[][..], "key\n"),
        (DOC_FULL, "{\"x\": (.c | keys)} | .x[0]", &[][..], "key\n"),
        (
            DOC_MERGE_ANCHOR,
            "[.c | keys] | .[0]",
            &[][..],
            "- !!merge <<\n- k\n",
        ),
        (
            DOC_MERGE_ANCHOR,
            "{\"x\": (.c | keys)} | .x",
            &[][..],
            "- !!merge <<\n- k\n",
        ),
        (
            DOC_SELF_ANCHOR,
            "[.c | keys] | .[0]",
            &[][..],
            "- &k key\n- *k\n- plain\n",
        ),
        (
            DOC_SELF_ANCHOR,
            "{\"x\": (.c | keys)} | .x",
            &[][..],
            "- &k key\n- *k\n- plain\n",
        ),
        (
            "&k !!str a: 1\n!foo b: 2\n",
            "[keys] | .[0]",
            &[][..],
            "- &k !!str a\n- !foo b\n",
        ),
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            "[.c | keys] | .[0] | .[0] = \"z\"",
            &[][..],
            "- &k z\n- 'q'\n",
        ),
        (
            "c:\n  &k a: 1\n  'q': 2\n",
            "{\"x\": (.c | keys)} | .y = 1",
            &[][..],
            "x:\n  - &k a\n  - 'q'\ny: 1\n",
        ),
        (
            "c:\n  1: a\n  &k x: 2\n  true: 3\n  1.5: 4\n  \"2\": 5\n",
            "[.c | keys] | .[0]",
            &[][..],
            "- 1\n- &k x\n- true\n- 1.5\n- \"2\"\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want, 0),
            "{filter} {args:?}: {stderr:?}"
        );
    }
    Ok(())
}

/// Regression check: `succinctly jq` keeps jq 1.7.1 semantics (`keys` sorted, `keys_unsorted`
/// document order) for writes and staged constructions.
#[test]
fn test_jq_mode_keys_write_and_staged_construction_untouched_5469() -> Result<()> {
    let input = r#"{"b":"xy","c":{"z":1,"a":2}}"#;
    for (filter, want) in [
        (".c |= keys", "{\"b\":\"xy\",\"c\":[\"a\",\"z\"]}\n"),
        (
            ".c |= keys_unsorted",
            "{\"b\":\"xy\",\"c\":[\"z\",\"a\"]}\n",
        ),
        (". |= keys", "[\"b\",\"c\"]\n"),
        ("[.c | keys] | .[0]", "[\"a\",\"z\"]\n"),
        ("{\"x\": (.c | keys)} | .x", "[\"a\",\"z\"]\n"),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, input, &["-c"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}: {stderr:?}");
    }
    Ok(())
}
