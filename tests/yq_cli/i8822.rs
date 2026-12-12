//! Block scalar owner-indent and explicit-key edge cases (#8822, follow-up to #8798):
//! 1. Multi-word plain keys ending with `&...:` or `!...:` before a block scalar.
//! 2. Tag properties ending in `:` (`!tag:`, `!!str:`) vs anchored/tagged empty keys.
//! 3. Flow-collection mapping keys containing quoted `#` (`["a # b"]:`, `{"x # y": 1}:`).
//! 4. Own-line block scalars below `--- - a:`, `--- - ?`, `--- - -`, and `--- ? ?`.
//! 5. Properties-only lines between explicit `?` and own-line block scalars (or other keys).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(doc: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(".", doc, args)?;
    assert_eq!(code, 0, "{args:?} over {doc:?}: {out}");
    Ok(out)
}

/// Captured from yq v4.53.3.
#[test]
fn multi_word_plain_keys_ending_with_anchor_or_tag_colon_8822() -> Result<()> {
    for (doc, want) in [
        (
            "- a &b: |2-\n    x\n  c: 1\n",
            "[{\"a &b\":\"x\",\"c\":1}]\n",
        ),
        (
            "- hello !: |2-\n    x\n  c: 1\n",
            "[{\"hello !\":\"x\",\"c\":1}]\n",
        ),
        (
            "- a !tag: |2-\n    x\n  c: 1\n",
            "[{\"a !tag\":\"x\",\"c\":1}]\n",
        ),
        (
            "- a &b !c: |2-\n    x\n  c: 1\n",
            "[{\"a &b !c\":\"x\",\"c\":1}]\n",
        ),
        (
            "- ? k\n  : a &b: |2-\n      x\n    c: 1\n",
            "[{\"k\":{\"a &b\":\"x\",\"c\":1}}]\n",
        ),
        (
            "- a &b:\n    |2-\n     x\n  c: 1\n",
            "[{\"a &b\":\" x\",\"c\":1}]\n",
        ),
        (
            "- a !tag:\n    |2-\n     x\n  c: 1\n",
            "[{\"a !tag\":\" x\",\"c\":1}]\n",
        ),
        (
            "- a &b: !tag: |2-\n     x\n  c: 1\n",
            "[{\"a &b\":\" x\",\"c\":1}]\n",
        ),
        (
            "- a &b: !tag:\n    |2-\n     x\n  c: 1\n",
            "[{\"a &b\":\" x\",\"c\":1}]\n",
        ),
        (
            "- a !t1: &x |2-\n     x\n  c: 1\n",
            "[{\"a !t1\":\" x\",\"c\":1}]\n",
        ),
        (
            "- a !t1: &x !t2: |2-\n     x\n  c: 1\n",
            "[{\"a !t1\":\" x\",\"c\":1}]\n",
        ),
        (
            "- a &b:\n    &anc\n    |2-\n     x\n  c: 1\n",
            "[{\"a &b\":\" x\",\"c\":1}]\n",
        ),
    ] {
        assert_eq!(run(doc, JSON)?, want, "{doc:?}");
    }
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
fn colon_ending_tag_properties_and_anchored_empty_keys_8822() -> Result<()> {
    for (doc, want) in [
        ("- !tag: |2-\n   x\n", "[\" x\"]\n"),
        ("- !!str: |2-\n   x\n", "[\" x\"]\n"),
        ("- !: |2-\n   x\n", "[\" x\"]\n"),
        ("- &a !tag: |2-\n   x\n", "[\" x\"]\n"),
        ("- !tag: &a |2-\n   x\n", "[\" x\"]\n"),
        ("- !tag:\n  |2-\n   x\n", "[\" x\"]\n"),
        ("- !!str:\n  |2-\n   x\n", "[\" x\"]\n"),
        ("- !tag: # comment\n  |2-\n   x\n", "[\" x\"]\n"),
        ("- ? !tag:\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ? !tag: |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ? !tag: # c\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ?\n    !tag:\n    |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ?\n    !tag:\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("a: !tag: |2-\n   x\n", "{\"a\":\" x\"}\n"),
        ("a: !tag:\n  |2-\n   x\n", "{\"a\":\" x\"}\n"),
        ("k:\n  !tag:\n  |2-\n   x\n", "{\"k\":\" x\"}\n"),
        ("k:\n  !tag: |2-\n   x\n", "{\"k\":\" x\"}\n"),
        ("- a: !tag: |2-\n     x\n", "[{\"a\":\" x\"}]\n"),
        ("- a: !tag:\n    |2-\n     x\n", "[{\"a\":\" x\"}]\n"),
        ("!tag: |2-\n  x\n", "\"x\"\n"),
        ("!!str: |2-\n  x\n", "\"x\"\n"),
        ("- &a: |2-\n    x\n  c: 1\n", "[{\"\":\"x\",\"c\":1}]\n"),
        (
            "- &a:\n    |2-\n     x\n  c: 1\n",
            "[{\"\":\" x\",\"c\":1}]\n",
        ),
        ("- !t &b: |2-\n    x\n  c: 1\n", "[{\"\":\"x\",\"c\":1}]\n"),
        ("- !tag : |2-\n    x\n  c: 1\n", "[{\"\":\"x\",\"c\":1}]\n"),
        (
            "- !tag :\n    |2-\n     x\n  c: 1\n",
            "[{\"\":\" x\",\"c\":1}]\n",
        ),
        ("- !tag: : |2-\n    x\n  c: 1\n", "[{\"\":\"x\",\"c\":1}]\n"),
        ("&a: |2-\n  x\n", "{\"\":\"x\"}\n"),
    ] {
        assert_eq!(run(doc, JSON)?, want, "{doc:?}");
    }
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
fn flow_collection_mapping_keys_with_quoted_hash_8822() -> Result<()> {
    for (doc, want_json, want_yaml) in [
        (
            "- [\"a # b\"]: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            Some("- ? [\"a # b\"]\n  : |-\n    x\n  c: 1\n"),
        ),
        (
            "- {\"x # y\": 1}: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            Some("- ? {\"x # y\": 1}\n  : |-\n    x\n  c: 1\n"),
        ),
        (
            "- ['a # b']: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- ['it''s # ok']: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- [1,\"a # b\"]: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- {\"a\":\"b # c\"}: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- {\"a\" :\"b # c\"}: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- {[1]:\"b # c\"}: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- {? :\"b # c\"}: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- {? : \"b # c\"}: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- {? :'b # c'}: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- [a, {? :\"b # c\"}]: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- &k [\"a # b\"]: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- !t [\"a # b\"]: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- !t: [\"a # b\"]: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- &k ['a # b']: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- &k [\"a # b\"]: |2-\n    x\n  c: *k\n",
            "[{\"\":\"x\",\"c\":[\"a # b\"]}]\n",
            None,
        ),
        (
            "- &k \"a # b\": |2-\n    x\n  c: 1\n",
            "[{\"a # b\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- !t \"a # b\": |2-\n    x\n  c: 1\n",
            "[{\"a # b\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- &k 'a # b': |2-\n    x\n  c: 1\n",
            "[{\"a # b\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- [a'b, \"c # d\"]: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- [foo:'bar]: # comment\n    |2-\n     x\n  c: 1\n",
            "[{\"\":\" x\",\"c\":1}]\n",
            None,
        ),
        (
            "- [\"a # b\"]:\n    |2-\n     x\n  c: 1\n",
            "[{\"\":\" x\",\"c\":1}]\n",
            None,
        ),
        (
            "- [\"a # b\"]: &anc |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- [\"a # b\"]: !t: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
            None,
        ),
        (
            "- it's: |2-\n    x\n  c: 1\n",
            "[{\"it's\":\"x\",\"c\":1}]\n",
            None,
        ),
        ("- it's # comment\n", "[\"it's\"]\n", None),
    ] {
        assert_eq!(run(doc, JSON)?, want_json, "{doc:?}");
        if let Some(yaml) = want_yaml {
            assert_eq!(run(doc, &[])?, yaml, "yaml over {doc:?}");
        }
    }
    // `[` or `{` after an ordinary plain-scalar word does not open a flow collection, so `#`
    // starts a comment and the following block scalar header is rejected, matching yq v4.53.3.
    for bad in [
        "- a [\"b # c\"]:\n  |2-\n   x\n",
        "- a {\"b # c\": 1}:\n  |2-\n   x\n",
    ] {
        let (_, code) = run_yq_stdin(".", bad, JSON)?;
        assert_ne!(code, 0, "expected error for {bad:?}");
    }
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
fn own_line_block_scalar_below_marker_prefix_8822() -> Result<()> {
    for (doc, want) in [
        ("--- - a:\n\n    |2-\n     x\n", "[{\"a\":\" x\"}]\n"),
        (
            "--- - a:\n\n    |2-\n     x\n  b: 2\n",
            "[{\"a\":\" x\",\"b\":2}]\n",
        ),
        ("--- - a:\n    |2-\n     x\n", "[{\"a\":\" x\"}]\n"),
        ("--- - ?\n\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("--- - ?\n  |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("--- - -\n\n    |2-\n     x\n  - y\n", "[[\" x\",\"y\"]]\n"),
        ("--- - -\n    |2-\n     x\n", "[[\" x\"]]\n"),
        ("---  - a:\n\n    |2-\n     x\n", "[{\"a\":\" x\"}]\n"),
        ("--- -  a:\n\n    |2-\n      x\n", "[{\"a\":\" x\"}]\n"),
        (
            "--- - - ?\n\n    |2-\n       x\n    : 1\n",
            "[[{\" x\":1}]]\n",
        ),
        ("--- -\n  |2-\n   x\n", "[\" x\"]\n"),
        ("--- a:\n\n  |2-\n   x\n", "{\"a\":\" x\"}\n"),
        ("--- a:\n  |2-\n   x\n", "{\"a\":\" x\"}\n"),
        ("--- ?\n\n  |2-\n   x\n: 1\n", "{\" x\":1}\n"),
        ("--- ?\n  |2-\n   x\n: 1\n", "{\" x\":1}\n"),
        (
            "--- - ?\n    &a\n    |2-\n     x\n  : *a\n",
            "[{\" x\":\" x\"}]\n",
        ),
        (
            "--- - ?\n\n    &a\n\n    |2-\n     x\n  : *a\n",
            "[{\" x\":\" x\"}]\n",
        ),
        (
            "--- - a:\n    &anc\n    |2-\n     x\n  c: *anc\n",
            "[{\"a\":\" x\",\"c\":\" x\"}]\n",
        ),
        ("  ---\n  |2-\n   x\n", "\" x\"\n"),
        ("  --- # c\n  |2-\n  x\n", "\"x\"\n"),
    ] {
        assert_eq!(run(doc, JSON)?, want, "{doc:?}");
    }
    assert_eq!(
        run("--- ? ?\n\n  |2-\n     x\n  : 2\n: 1\n", &[])?,
        "---\n? \" x\": 2\n: 1\n"
    );
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
fn properties_only_line_between_explicit_question_and_key_8822() -> Result<()> {
    for (doc, want) in [
        ("- ?\n    &a\n    |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ?\n    !t\n    |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        ("- ?\n    &a !t\n    |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        (
            "- ?\n    &a\n    !t\n    |2-\n     x\n  : 1\n",
            "[{\" x\":1}]\n",
        ),
        ("- ? &a\n    !t\n    |2-\n     x\n  : 1\n", "[{\" x\":1}]\n"),
        (
            "- ? &a !t\n    |2-\n     x\n  : *a\n",
            "[{\" x\":\" x\"}]\n",
        ),
        (
            "- ?\n    !t &a\n    |2-\n     x\n  : *a\n",
            "[{\" x\":\" x\"}]\n",
        ),
        (
            "- ?\n    &a\n    !t |2-\n     x\n  : *a\n",
            "[{\" x\":\" x\"}]\n",
        ),
        (
            "- ?\n    &a\n  |2-\n     x\n  : *a\n",
            "[{\" x\":\" x\"}]\n",
        ),
        ("?\n  &a\n  |2-\n   x\n: 1\n", "{\" x\":1}\n"),
        ("?\n  &a\n  |2-\n   x\n: *a\n", "{\" x\":\" x\"}\n"),
        ("- ?\n    &a\n    k\n  : 1\n", "[{\"k\":1}]\n"),
        ("- ?\n    &a\n    k\n  : *a\n", "[{\"k\":\"k\"}]\n"),
        (
            "- ?\n    &a\n    |2-\n     x\n  : *a\n",
            "[{\" x\":\" x\"}]\n",
        ),
        (
            "- ?\n    &a # c\n    |2-\n     x\n  : *a\n",
            "[{\" x\":\" x\"}]\n",
        ),
        ("- ?\n    &a\n  : 1\n", "[{\"\":1}]\n"),
        ("- ?\n    &a\n  : *a\n", "[{\"\":null}]\n"),
        ("- ?\n    &a !t\n  : *a\n", "[{\"\":\"\"}]\n"),
        ("- ?\n    &a\n    - x\n  : *a\n", "[{\"\":[\"x\"]}]\n"),
        ("- ?\n    &a\n  - x\n  : *a\n", "[{\"\":[\"x\"]}]\n"),
        (
            "- ?\n    &a\n    x: 1\n    y: 2\n  : *a\n",
            "[{\"\":{\"x\":1,\"y\":2}}]\n",
        ),
        ("- ?\n    &a\n    &b x: 1\n  : *a\n", "[{\"\":{\"x\":1}}]\n"),
        ("- ?\n    &a\n    [1, 2]\n  : *a\n", "[{\"\":[1,2]}]\n"),
        ("- ?\n    &a\n    {k: 1}\n  : *a\n", "[{\"\":{\"k\":1}}]\n"),
        (
            "- ?\n    &a\n    \"hello\"\n  : *a\n",
            "[{\"hello\":\"hello\"}]\n",
        ),
        ("- ?\n    &a\n    ? b\n    : 2\n  : 1\n", "[{\"\":1}]\n"),
        (
            "- ? k\n  :\n    &a\n    |2-\n     x\n",
            "[{\"k\":\" x\"}]\n",
        ),
        (
            "- ? k\n  :\n    &a\n    |2-\n     x\n  c: *a\n",
            "[{\"k\":\" x\",\"c\":\" x\"}]\n",
        ),
        (
            "- ? k\n  : !tag:\n    &a\n    |2-\n     x\n  c: *a\n",
            "[{\"k\":\" x\",\"c\":\" x\"}]\n",
        ),
        (
            "- ? k\n  :\n    !tag:\n    |2-\n     x\n",
            "[{\"k\":\" x\"}]\n",
        ),
    ] {
        assert_eq!(run(doc, JSON)?, want, "{doc:?}");
    }

    // Duplicate property kinds (same-line or cross-line) under `?` or a mapping key, same-indent
    // properties under `?`, and properties before an alias are refused, matching yq v4.53.3.
    for bad in [
        "- ?\n    &a\n    &b\n    |2-\n     x\n  : 1\n",
        "- ?\n    !t1\n    !t2\n    |2-\n     x\n  : 1\n",
        "- ?\n    &a &b\n    |2-\n     x\n  : 1\n",
        "- ?\n    !t1 !t2\n    |2-\n     x\n  : 1\n",
        "- ? &a\n    &b\n    k\n  : 1\n",
        "- ? &a &b\n    k\n  : 1\n",
        "- ? !t1 !t2\n    k\n  : 1\n",
        "- ? &a &b k\n  : 1\n",
        "- ? !t1 !t2 k\n  : 1\n",
        "- ? !t1\n    !t2 k\n  : 1\n",
        "- ?\n  &a\n  |2-\n     x\n  : 1\n",
        "- ?\n    &a\n    *a\n  : 1\n",
        "a:\n  &a &b\n  |2-\n   x\n",
        "a:\n  !t1 !t2\n  |2-\n   x\n",
    ] {
        let (_, code) = run_yq_stdin(".", bad, JSON)?;
        assert_ne!(code, 0, "expected error for {bad:?}");
    }

    // Key metadata (`line`, `column`, `anchor`) and comment placement after a properties-only
    // line under `?`, captured from yq v4.53.3.
    for (doc, expr, args, want) in [
        (
            "- ?\n    &a\n  : 1\n",
            ".[0] | keys | .[0] | [line, column, anchor]",
            JSON,
            "[2,5,\"a\"]\n",
        ),
        (
            "- ?\n    &a\n    |2-\n     x\n  : 1\n",
            ".[0] | keys | .[0] | [line, column, anchor]",
            JSON,
            "[2,5,\"a\"]\n",
        ),
        ("- ?\n    &a\n  : 1\n", ".", &[][..], "- &a '': 1\n"),
        (
            "- ?\n    &a # c\n    |2-\n     x\n  : 1\n",
            ".",
            &[][..],
            "- &a \" x\": 1 # c\n",
        ),
        (
            "- ?\n    &a # c\n    |2-\n     x\n  : 1\n",
            ".[0] | keys | .[0] | [head_comment, line_comment, foot_comment]",
            JSON,
            "[\"\",\"c\",\"\"]\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(expr, doc, args)?;
        assert_eq!(code, 0, "{expr} over {doc:?}: {out}");
        assert_eq!(out, want, "{expr} over {doc:?}");
    }
    Ok(())
}
