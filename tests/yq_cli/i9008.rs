//! #9008: a bound yq slice (`.a[1:] as $s`, `[.a[1], .a[2]] as $s`, `[.a[1:], .a[2:]] as $s`) or
//! bound sequence (`.a as $s`) read after an intervening document write, metadata write, deletion,
//! detaching stage, fan-out, or union preserves element values and original node metadata (`line`,
//! `column`, `key`, `path`, `parent`, `tag`, `kind`, `type`, `alias`, `anchor`, `style`,
//! `line_comment`, `head_comment`, `foot_comment`, and YAML presentation).
//!
//! Every expected output is captured live from pinned `yq` v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Minimal sequence fixture from the #9008 issue report.
const BASIC: &str = "a:\n  - 10\n  - 20\n  - 30\n";

/// Fixture with a sequence, a `null` field, and a sibling scalar for collected-sequence absent
/// element and detached `del($w)` regression coverage.
const WITH_NULL: &str = "a:\n  - 10\n  - 20\n  - 30\nn: null\nb: 1\n";

/// Rich fixture with anchor, head/line/foot comments, tagged scalar, double-quoted scalar, and
/// alias.
const RICH: &str = "k: 1\na:\n  - 0\n  # head of one\n  - &one {p: 1} # line of one\n  # foot of one\n\n  - !!str 7 # tagged\n  - \"dq\" # quoted\n  - *one # line of alias\nc: x\n";

/// Sequence of mappings for nested field navigation through a bound slice after a write.
const NESTED: &str = "a:\n  - {k: 10}\n  - {k: 20}\n  - {k: 30}\nb: 0\n";

/// Two-document fixture for multi-doc and `--eval-all` (`ea`) coverage.
const MULTI: &str = "a:\n  - 10\n  - 20\n  - 30\n---\na:\n  - 100\n  - 200\n  - 300\n";

/// Two-document rich fixture with aliases and line comments for multi-doc / `ea` coverage.
const MULTI_RICH: &str = "a:\n  - &one {p: 1}\n  - two # c2\n  - *one # a1\n---\na:\n  - &two {p: 2}\n  - four # c4\n  - *two # a2\n";

/// Aliased fixture for #1351 alias write propagation beside bound slices (#9008).
const ALIAS_PROP: &str = "x: &x {p: 1, q: 2}\na: [0, *x, 2]\nb: *x\n";

/// Block-style aliased fixture for bound-alias line metadata plus #1351 alias propagation (#9008).
const ALIAS_PROP_BLOCK: &str = "x: &x\n  p: 1\n  q: 2\na:\n  - 0\n  - *x\n  - 2\nb: *x\n";

/// Aliased fixture with commented live siblings for post-write live document metadata (#9008).
const ALIAS_LIVE_META: &str = "x: &x {p: 1}\na:\n  - 10\n  - 20\n  - 30\n  - 40\n  - 50\nb:\n  k: 10 # lk\n  m: 20 # lm\nc: *x\n";

/// Two-document string-sequence fixture for cross-doc `--eval-all` slice indexing (#9008).
const MULTI_STR: &str = "a:\n  - x\n  - y\n  - z\n---\na:\n  - p\n  - q\n  - r\n";

fn json(filter: &str, input: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])
}

fn json_ea(filter: &str, input: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, input, &["ea", "-o=json", "-I=0"])
}

/// Core #9008 repro and metadata getters on a bound slice read after `.a[1] = 99`.
#[test]
fn bound_slice_keeps_metadata_after_write_9008() -> Result<()> {
    for (doc, filter, expected) in [
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | ($s | .[0] | line)",
            "3\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | map([., line])",
            "[[20,3],[30,4]]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | map(line)",
            "[3,4]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s[] | [., line]",
            "[20,3]\n[30,4]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | [.a[1], $s[0], ($s[0] | line)]",
            "[99,20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | [($s | .[0] | line), ($s | .[1] | line)]",
            "[3,4]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [., column, key, path, tag, style, line_comment, head_comment, foot_comment]",
            "[20,5,0,[\"a\",0],\"!!int\",\"\",\"\",\"\",\"\"]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [anchor, line_comment, head_comment, foot_comment, line, column, style, tag, kind]",
            "[\"one\",\"line of one\",\"head of one\",\"foot of one\",5,5,\"flow\",\"!!map\",\"map\"]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[1] = 99 | $s | .[1] | [., line, tag, style, line_comment]",
            "[\"7\",8,\"!!str\",\"tagged\",\"tagged\"]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[1] = 99 | $s | .[2] | [., line, style, line_comment]",
            "[\"dq\",9,\"double\",\"quoted\"]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[1] = 99 | $s | .[3] | [tag, kind, type, alias, line, line_comment]",
            "[\"\",\"alias\",\"\",\"one\",10,\"line of alias\"]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[1] = 99 | [($s | .[3] | tag), ($s | .[3] | kind)]",
            "[\"\",\"alias\"]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .b = 1 | $s[3].p | [., line]",
            "[1,5]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[2] = 99 | $s[3].p | [., line]",
            "[1,5]\n",
        ),
        (
            RICH,
            "[.a[1:] as $s | .a[1] = 99 | $s | .[0] | line]",
            "[5]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[2:] as $s | .a[1] = 99 | $s | .[0] | [., line, line_comment]",
            "[\"7\",8,\"tagged\"]\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Intervening updates, compound assignments, deletes, metadata writes, container rewrites, and
/// parenthesised multi-stage writes all preserve bound slice element metadata.
#[test]
fn bound_slice_survives_intervening_writes_and_deletes_9008() -> Result<()> {
    for (doc, filter, expected) in [
        (
            BASIC,
            ".a[1:] as $s | .a[1] |= . + 1 | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] += 5 | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | del(.a[1]) | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | del(.a) | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .b = 1 | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a |= reverse | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | sort_keys(.) | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | with(.a; .[1] = 99) | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | . = {} | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a = 0 | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | (.a[1] = 99 | .b = 1) | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[1] line_comment = \"new\" | $s | .[0] | [line, line_comment]",
            "[5,\"line of one\"]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[1] style = \"single\" | $s | .[0] | [line, style]",
            "[5,\"flow\"]\n",
        ),
        (
            RICH,
            ".a[1:] as $s | .a[1] anchor = \"z\" | $s | .[0] | [line, anchor]",
            "[5,\"one\"]\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Detaching literals, constructed objects/arrays, rebuilding stages, fan-outs, and unions before
/// `$s` keep the document anchor so `$s` still resolves its live element cursors.
#[test]
fn bound_slice_survives_detaching_and_fanout_stages_9008() -> Result<()> {
    for filter in [
        ".a[1:] as $s | {\"b\": 1} | $s | .[0] | [., path, line]",
        ".a[1:] as $s | 1 | $s | .[0] | [., path, line]",
        ".a[1:] as $s | [1, 2] | $s | .[0] | [., path, line]",
        ".a[1:] as $s | (.a | reverse) | $s | .[0] | [., path, line]",
        ".a[1:] as $s | keys | $s | .[0] | [., path, line]",
        ".a[1:] as $s | .a[] | $s | .[0] | [., path, line]",
        ".a[1:] as $s | (.a[1] = 99, .b = 1) | $s | .[0] | [., path, line]",
    ] {
        let (stdout, stderr, code) = json(filter, BASIC)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("[20,[\"a\",0],3]\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Chained slices, negative/empty/out-of-bounds slices, `parent`, `to_entries`, `map_values`,
/// `with_entries`, whole-array bindings, nested element navigation, and collected-sequence
/// bindings all preserve element metadata across intervening writes.
#[test]
fn chained_whole_array_and_collected_seq_bindings_after_write_9008() -> Result<()> {
    for (doc, filter, expected) in [
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | .[1:] | .[0] | [., line]",
            "[30,4]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | .[-1] | [., line]",
            "[30,4]\n",
        ),
        (
            BASIC,
            ".a[-2:] as $s | .a[1] = 99 | $s | .[0] | [., line]",
            "[20,3]\n",
        ),
        (BASIC, ".a[2:2] as $s | .a[1] = 99 | $s", "[]\n"),
        (
            BASIC,
            ".a[2:2] as $s | .a[1] = 99 | [($s | line), ($s[0] | line)]",
            "[0,0]\n",
        ),
        (
            BASIC,
            ".a[5:] as $s | .a[1] = 99 | [($s | line), ($s[0] | line)]",
            "[0,0]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | .[0] | parent | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | .[0] | key as $k | parent | .[$k] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | to_entries | .[] | (.value | [., line])",
            "[20,3]\n[30,4]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | map_values(line)",
            "[3,4]\n",
        ),
        (
            BASIC,
            ".a[1:] as $s | .a[1] = 99 | $s | with_entries(.value = (.value | line))",
            "{\"0\":3,\"1\":4}\n",
        ),
        (
            BASIC,
            ".a as $s | .a[1] = 99 | $s[1:] | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a as $s | {\"b\": 1} | $s[1:] | .[0] | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            ".a as $s | .a[1] = 99 | $s[1] | [., line]",
            "[20,3]\n",
        ),
        (
            RICH,
            ".a as $s | .a[1] = 99 | $s[1] | [anchor, line_comment, line]",
            "[\"one\",\"line of one\",5]\n",
        ),
        (
            NESTED,
            ".a[1:] as $s | .b = 1 | $s[0].k | [., line]",
            "[20,3]\n",
        ),
        (
            NESTED,
            ".a as $s | .a[1].k = 99 | $s[1].k | [., line]",
            "[20,3]\n",
        ),
        (
            BASIC,
            "[.a[1], .a[2]] as $s | .a[1] = 99 | $s | .[0] | [., path, line]",
            "[20,[0],3]\n",
        ),
        (
            BASIC,
            "[.a[1:], .a[2:]] as $s | .a[1] = 99 | $s | .[0][0] | [., path, line]",
            "[20,[0,0],3]\n",
        ),
        (
            BASIC,
            "[.a[1:], .missing] as $s | .a[1] = 99 | $s | .[0][0] | [., line]",
            "[20,3]\n",
        ),
        (BASIC, "[.a[1:], .missing] as $s | $s", "[[20,30]]\n"),
        (
            WITH_NULL,
            "[.a[1:], .a[99]] as $s | $s",
            "[[20,30],null]\n",
        ),
        (
            WITH_NULL,
            "[.a[1:], .n[99]] as $s | $s",
            "[[20,30],null]\n",
        ),
        (WITH_NULL, "[.a[1:], .n.sub] as $s | $s", "[[20,30]]\n"),
        (
            WITH_NULL,
            ".a as $v | {\"a\": 9, \"b\": 2} | ($v as $w | del($w) | [., path])",
            "[{\"a\":9,\"b\":2},[]]\n",
        ),
        (
            WITH_NULL,
            ".b | {\"a\": 9, \"b\": 2} | (.a as $w | del($w) | [., path])",
            "[{\"b\":2},[]]\n",
        ),
        (
            WITH_NULL,
            ".a[1:] as $s | {\"a\": 9, \"b\": 2} | ($s as $w | del($w) | [., path])",
            "[{\"a\":9,\"b\":2},[]]\n",
        ),
        (
            WITH_NULL,
            ".a[1:] as $s | .a[1] = 99 | .b | {\"a\": 9, \"b\": 2} | (.a as $w | del($w) | [., path])",
            "[{\"b\":2},[]]\n",
        ),
        (
            WITH_NULL,
            ".b | {\"a\": {\"c\": 1}, \"b\": 2} | .a | (.c as $w | del($w) | [., path])",
            "[{},[\"a\"]]\n",
        ),
        (
            WITH_NULL,
            "[.a[1], .a[2]] as $s | {\"a\": 9, \"b\": 2} | ($s as $w | del($w) | [., path])",
            "[{\"a\":9,\"b\":2},[]]\n",
        ),
        (
            WITH_NULL,
            ".a as $v | {\"a\": 9, \"b\": 2} | del($v) | [., path]",
            "[{\"a\":9,\"b\":2},[]]\n",
        ),
        (
            WITH_NULL,
            ".b | {\"a\": 9, \"b\": 2} | .a as $w | {\"a\": 9, \"b\": 2} | del($w) | [., path]",
            "[{\"a\":9,\"b\":2},[]]\n",
        ),
        (
            WITH_NULL,
            ".b | {\"a\": {\"c\": 1}, \"b\": 2} | .a.c as $w | .a | del($w) | [., path]",
            "[{},[\"a\"]]\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Multi-document streams and `--eval-all` (`ea`) preserve each document's own bound slice
/// element metadata across intervening writes, detaching stages, and unions.
#[test]
fn multi_doc_and_eval_all_bound_slice_after_write_9008() -> Result<()> {
    for (doc, filter, expected) in [
        (
            MULTI,
            ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [., line]",
            "[20,3]\n[200,8]\n",
        ),
        (
            MULTI,
            "[.a[1], .a[2]] as $s | .a[1] = 99 | $s[0] | [., line, document_index]",
            "[20,3,0]\n[200,8,0]\n",
        ),
        (
            MULTI_RICH,
            ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [., line, line_comment]",
            "[\"two\",3,\"c2\"]\n[\"four\",8,\"c4\"]\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    for (doc, filter, expected) in [
        (
            MULTI,
            ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [., line]",
            "[20,3]\n[200,8]\n",
        ),
        (
            MULTI,
            ".a[1:] as $s | .a[1] = 99 | $s | map([., line])",
            "[[20,3],[30,4]]\n[[200,8],[300,9]]\n",
        ),
        (
            MULTI,
            ".a[1:] as $s | {\"b\": 1} | $s | .[0] | [., line]",
            "[20,3]\n[200,8]\n",
        ),
        (
            MULTI,
            ".a[1:] as $s | (.a[1] = 99, .b = 1) | $s | .[0] | [., line]",
            "[20,3]\n[200,8]\n",
        ),
        (
            MULTI_RICH,
            ".a[1:] as $s | .a[1] = 99 | $s | .[1] | [., path, line, column]",
            "[{\"p\":1},[\"a\",1],4,5]\n[{\"p\":2},[\"a\",1],9,5]\n",
        ),
        (
            MULTI_STR,
            "select(di == 0).a[1:] as $s | select(di == 1) | .a[0] = \"Z\" | $s[0] | [., line, path, di]",
            "[\"y\",3,[\"a\",0],0]\n",
        ),
        (
            MULTI_STR,
            "select(di == 0).a[1:] as $s | select(di == 1) | .a[0] = \"Z\" | $s[1] | [., line, path, di]",
            "[\"z\",4,[\"a\",1],0]\n",
        ),
        (
            MULTI_STR,
            "select(di == 0).a[1:] as $s | select(di == 1) | .a[0] = \"Z\" | $s[] | [., line, path, di]",
            "[\"y\",3,[\"a\",0],0]\n[\"z\",4,[\"a\",1],0]\n",
        ),
    ] {
        let (stdout, stderr, code) = json_ea(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "ea {filter}"
        );
    }
    Ok(())
}

/// YAML output of a bound slice or bound sequence element after an intervening write preserves
/// node presentation (anchor, flow style, and head/line/foot comments) identically to the direct
/// DOM-route node read.
#[test]
fn bound_slice_yaml_output_after_write_preserves_presentation_9008() -> Result<()> {
    let (dom_one, _, code) = run_yq_stdin_with_stderr("1 as $i | .a[$i]", RICH, &[])?;
    assert_eq!(code, 0);
    assert!(dom_one.contains("&one {p: 1} # line of one\n"), "{dom_one}");
    for filter in [
        ".a[1:] as $s | .a[1] = 99 | $s | .[0]",
        ".a[1:] as $s | .b = 1 | $s | .[0]",
        ".a[1:] as $s | {\"b\": 1} | $s | .[0]",
        ".a[1:] as $s | (.a[1] = 99 | .b = 1) | $s | .[0]",
        ".a as $s | .a[1] = 99 | $s[1:] | .[0]",
        "[.a[1], .a[2]] as $s | .a[1] = 99 | $s | .[0]",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, RICH, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (dom_one.as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Bound slices and sequences on aliased documents preserve both #1351 alias write propagation and
/// post-write live document metadata (`line`, `line_comment`, rebound slices) alongside pre-write
/// `$s` metadata (#9008).
#[test]
fn bound_slice_keeps_alias_propagation_and_live_post_write_metadata_9008() -> Result<()> {
    for (doc, filter, expected) in [
        (
            ALIAS_PROP,
            ".a[1:] as $s | .a[1].p = 9 | [.b.p, .x.p, ($s | length)]",
            "[9,9,2]\n",
        ),
        (
            ALIAS_PROP,
            "[.a[0], .a[2]] as $s | .x.p = 9 | [.b.p, .a[1].p, ($s | length)]",
            "[9,9,2]\n",
        ),
        (
            ALIAS_PROP,
            ".a[1:] as $s | .b.p = 9 | [.a[1].p, .x.p, ($s | length)]",
            "[9,9,2]\n",
        ),
        // #8717 snapshots bound `$s[0]` at bind time while `.a[1]` and `.x` receive #1351 alias
        // write propagation.
        (
            ALIAS_PROP,
            ".a[1:] as $s | .b.p = 9 | [$s[0], .a[1], .x]",
            "[{\"p\":1,\"q\":2},{\"p\":9,\"q\":2},{\"p\":9,\"q\":2}]\n",
        ),
        (
            ALIAS_PROP_BLOCK,
            ".b as $s | .x.p = 9 | [($s | line), .b.p, .a[1].p]",
            "[8,9,9]\n",
        ),
        (
            ALIAS_LIVE_META,
            ".a[1:] as $s | .b.k = 99 | [(.b.m|line),(.b.m|line_comment),(.b.k|line),(.b.k|line_comment),($s[0]|line)]",
            "[10,\"lm\",9,\"lk\",4]\n",
        ),
        (
            ALIAS_LIVE_META,
            ".b as $s | .b.k = 99 | [(.b.m|line),(.b.m|line_comment),(.b.k|line),(.b.k|line_comment),($s|line)]",
            "[10,\"lm\",9,\"lk\",9]\n",
        ),
        (
            ALIAS_LIVE_META,
            ".a[1:3] as $s | .b.k = 99 | .a[2:4] as $s | $s | .[] | [., line, path]",
            "[30,5,[\"a\",0]]\n[40,6,[\"a\",1]]\n",
        ),
        (
            ALIAS_LIVE_META,
            ".a[1:] as $s | .b.k = 99 | .a[2:4] as $t | [$s[0] | [., line], $t[0] | [., line]]",
            "[[20,4],[30,5]]\n",
        ),
        (
            ALIAS_LIVE_META,
            ".a[1:] as $s | .a[1] = 99 | ($s[0], .a[1]) | [., line, path]",
            "[20,4,[\"a\",0]]\n[99,4,[\"a\",1]]\n",
        ),
    ] {
        let (stdout, stderr, code) = json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A collected sequence whose body only prints `$s` keeps each element's anchor, tag and
/// comments, as it did before #9008 (#5429).
#[test]
fn collected_seq_that_is_only_printed_keeps_presentation_9008() -> Result<()> {
    let doc = "a:\n  - 0\n  - &one {p: 1} # l1\n  - !!str 7 # t\nb: 0\n";
    for filter in [
        "[.a[1], .a[2]] as $s | $s | .",
        "[.a[1], .a[2]] as $s | $s | select(true)",
        "[.a[1], .a[2]] as $s | .b = 1 | $s",
        "[.a[1], .a[2]] as $s | (.b, .c) | $s | .",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("- &one {p: 1} # l1\n- !!str 7 # t\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}
