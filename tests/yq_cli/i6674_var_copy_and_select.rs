//! #6674: variable-bound root copy writes (`. as $x | .y = $x`, `|= $x`, `+= $x`, chained
//! mutations) keep comments, quoting, tags, flow style, repeated keys and scalar spellings, and
//! `map(select(c))` / `with_entries(select(c))` keep presentation across empty-on-scalar tests
//! (`.value.c == 2`), wider pure predicates, flow-style root sequences and `# header` before `---`.
//!
//! Every expected output is captured live from pinned `yq` v4.53.3, except anchor-soundness cases
//! where ADR-0017 strips duplicate `&anchor` declarations and forward/dangling `*alias` references
//! while keeping identical JSON round-trip values.

use anyhow::Result;

use crate::run_yq_stdin;

/// Variable-bound root copy writes whose YAML output matches pinned `yq` v4.53.3 byte-for-byte.
const VAR_COPY_ROWS: &[(&str, &str, &str)] = &[
    (
        "a: \"1\" # c\nb: '2'\nc: !tag 3\nd: [1, 2]\ne: {k: v}\n",
        ". as $x | .y = $x",
        "a: \"1\" # c\nb: '2'\nc: !tag 3\nd: [1, 2]\ne: {k: v}\ny:\n  a: \"1\" # c\n  b: '2'\n  c: !tag 3\n  d: [1, 2]\n  e: {k: v}\n",
    ),
    (
        "a:\nb: ~\nc: True\nd: \"q\" # c\n",
        ". as $x | .y = $x",
        "a:\nb: ~\nc: True\nd: \"q\" # c\ny:\n  a:\n  b: ~\n  c: True\n  d: \"q\" # c\n",
    ),
    (
        "# head\na: 1 # c\n# before b\nb: 2\n",
        ". as $x | .y = $x",
        "# head\na: 1 # c\n# before b\nb: 2\ny:\n  a: 1 # c\n  # before b\n  b: 2\n",
    ),
    (
        "# header\n---\na: 1 # c\n",
        ". as $x | .y = $x",
        "# header\n---\na: 1 # c\ny:\n  a: 1 # c\n",
    ),
    (
        "{a: 1, b: 2}\n",
        ". as $x | .y = $x",
        "{a: 1, b: 2, y: {a: 1, b: 2}}\n",
    ),
    (
        "a: 1 # first\na: 2 # second\n",
        ". as $x | .y = $x",
        "a: 1 # first\na: 2 # second\ny:\n  a: 1 # first\n  a: 2 # second\n",
    ),
    (
        "a: 1 # c\ny: 2 # yc\n",
        ". as $x | .y = $x",
        "a: 1 # c\ny:\n  a: 1 # c\n  y: 2 # yc\n",
    ),
    (
        "a: 1 # c\n",
        ". as $x | .y.z = $x",
        "a: 1 # c\ny:\n  z:\n    a: 1 # c\n",
    ),
    (
        "a: 1 # c\n",
        ". as $x | (.y, .z) = $x",
        "a: 1 # c\ny:\n  a: 1 # c\nz:\n  a: 1 # c\n",
    ),
    (
        "a: 1 # c\nb: 2 # b\n",
        ". as $x | .a = 9 | .y = $x",
        "a: 9 # c\nb: 2 # b\ny:\n  a: 1 # c\n  b: 2 # b\n",
    ),
    (
        "a: 1 # c\nb: 2 # b\n",
        ". as $x | del(.b) | .y = $x",
        "a: 1 # c\ny:\n  a: 1 # c\n  b: 2 # b\n",
    ),
    (
        "a: 1 # c\n",
        ". as $x | $x as $z | .y = $z",
        "a: 1 # c\ny:\n  a: 1 # c\n",
    ),
    (
        "a: \"1\" # c\nb: ~ # n\n",
        ". as $x | .y |= $x",
        "a: \"1\" # c\nb: ~ # n\ny:\n  a: \"1\" # c\n  b: ~ # n\n",
    ),
    (
        "a: \"1\" # c\nb: ~ # n\n",
        ". as $x | .y += $x",
        "a: \"1\" # c\nb: ~ # n\ny:\n  a: \"1\" # c\n  b: ~ # n\n",
    ),
    (
        "a: \"1\" # c\ny: null\n",
        ". as $x | .y += $x",
        "a: \"1\" # c\ny:\n  a: \"1\" # c\n  y: null\n",
    ),
    (
        "a: 1 # c\n",
        ". as $x | .y = $x | .y = 5",
        "a: 1 # c\ny: 5\n",
    ),
    (
        "a: 1 # c\nb: 2 # b\n",
        ". as $x | .y = $x | .z = .y.a",
        "a: 1 # c\nb: 2 # b\ny:\n  a: 1 # c\n  b: 2 # b\nz: 1 # c\n",
    ),
    (
        "a: 1 # c\nb: 2 # b\n",
        ". as $x | .y = $x | .y as $w | .z = $w",
        "a: 1 # c\nb: 2 # b\ny:\n  a: 1 # c\n  b: 2 # b\nz:\n  a: 1 # c\n  b: 2 # b\n",
    ),
    (
        "- a: 1 # c\n- b: 2\n",
        ". as $x | .[0].y = $x",
        "- a: 1 # c\n  y:\n    - a: 1 # c\n    - b: 2\n- b: 2\n",
    ),
    (
        "m:\n  a: \"q\" # c\n  b: ~\n",
        ".m | . as $x | .y = $x",
        "a: \"q\" # c\nb: ~\ny:\n  a: \"q\" # c\n  b: ~\n",
    ),
    ("~\n", ". as $x | .y = $x", "y: ~\n"),
    (
        "&r\na: 1 # c\nb: 2\n",
        ". as $x | .y = $x",
        "&r\na: 1 # c\nb: 2\ny:\n  a: 1 # c\n  b: 2\n",
    ),
    (
        "a: 1 # d1\n---\nb: 2 # d2\n",
        ". as $x | .y = $x",
        "a: 1 # d1\ny:\n  a: 1 # d1\n---\nb: 2 # d2\ny:\n  b: 2 # d2\n",
    ),
];

/// `map(select(c))` and `with_entries(select(c))` presentation cases verified against `yq` v4.53.3.
const SELECT_ROWS: &[(&str, &str, &str)] = &[
    (
        "a: 1 # a\nb:\n  c: 2 # c\nc: ~\n",
        "with_entries(select(.value.c == 2))",
        "b:\n  c: 2 # c\n",
    ),
    (
        "a: 1 # a\nb:\n  c: 2 # c\nc: ~\n",
        "with_entries(select(.value.c? == 2))",
        "b:\n  c: 2 # c\n",
    ),
    (
        "a: 1 # a\nb:\n  c: 2 # c\nc: ~\n",
        "to_entries | map(select(.value.c == 2)) | from_entries",
        "b:\n  c: 2 # c\n",
    ),
    (
        "a: 1 # a\nb: 2 # b\n",
        "with_entries(select(.value.c == 2))",
        "{}\n",
    ),
    (
        "- 1\n- c: 2 # keep\n- ~\n",
        "map(select(.c == 2))",
        "- c: 2 # keep\n",
    ),
    (
        "a: ~\nb: 1 # b\nc: 2 # c\n",
        "with_entries(select((.value // 0) >= 2))",
        "c: 2 # c\n",
    ),
    (
        "a: 1 # a\nb: 2 # b\nc: 3 # c\n",
        "with_entries(select(.value % 2 == 1))",
        "a: 1 # a\nc: 3 # c\n",
    ),
    (
        "alpha: ~ # a\nbeta: 1 # b\n",
        "with_entries(select(.key | test(\"^a\")))",
        "alpha: ~ # a\n",
    ),
    (
        "a: \"Ab\" # a\nb: \"Cd\" # b\n",
        "with_entries(select((.value | downcase) == \"ab\"))",
        "a: \"Ab\" # a\n",
    ),
    (
        "a: 1 # a\nb: 2 # b\n",
        "with_entries(select(.value == (1, 2)))",
        "a: 1 # a\nb: 2 # b\n",
    ),
    (
        "a: 1 # a\nb: 2 # b\n",
        "with_entries(select(.value == (1, 1)))",
        "a: 1 # a\n",
    ),
    (
        "[1, ~, 3, \"4\"]\n",
        "map(select(. != 3))",
        "[1, ~, \"4\"]\n",
    ),
    (
        "# header\n---\na: ~\nb: 1 # b\nc: True\n",
        "with_entries(select(.key != \"a\"))",
        "# header\n---\nb: 1 # b\nc: True\n",
    ),
    (
        "# header\n---\na: ~\nb: 1 # b\nc: True\n",
        "with_entries(select(.key != \"b\"))",
        "# header\n---\na: ~\nc: True\n",
    ),
    (
        "# header\n---\n- 1 # c\n- 2\n",
        "map(select(. != 2))",
        "- 1 # c\n",
    ),
    (
        "- 1 # a\n- 2 # b\n- 3 # c\n",
        "map(select(. % 2 == 1))",
        "- 1 # a\n- 3 # c\n",
    ),
    (
        "- \"ab\" # a\n- \"cd\" # b\n",
        "map(select(test(\"^a\")))",
        "- \"ab\" # a\n",
    ),
    (
        "a: 1\nb:\n  c: 2 # d1\n---\na: 3\nb:\n  c: 2 # d2\n",
        "with_entries(select(.value.c == 2))",
        "b:\n  c: 2 # d1\nb:\n  c: 2 # d2\n",
    ),
];

#[test]
fn root_var_copy_preserves_presentation_6674() -> Result<()> {
    for (doc, filter, expected) in VAR_COPY_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "{filter} over {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn root_var_copy_anchor_soundness_and_json_6674() -> Result<()> {
    for (doc, expected_yaml, expected_json) in [
        (
            "a: &anc 1\nb: *anc\n",
            "a: &anc 1\nb: *anc\ny:\n  a: 1\n  b: *anc\n",
            "{\"a\":1,\"b\":1,\"y\":{\"a\":1,\"b\":1}}\n",
        ),
        (
            "y: 0\na: &anc 1\nb: *anc\n",
            "y:\n  y: 0\n  a: 1\n  b: 1\na: &anc 1\nb: *anc\n",
            "{\"y\":{\"y\":0,\"a\":1,\"b\":1},\"a\":1,\"b\":1}\n",
        ),
        (
            "&k a: 1\nb: *k\n",
            "&k a: 1\nb: *k\ny:\n  a: 1\n  b: *k\n",
            "{\"a\":1,\"b\":\"a\",\"y\":{\"a\":1,\"b\":\"a\"}}\n",
        ),
        (
            "y: 0\n&k a: 1\n*k: 2\na: 3\n",
            "y:\n  y: 0\n  a: 1\n  a: 2\n  a: 3\n&k a: 1\na: 2\na: 3\n",
            "{\"y\":{\"y\":0,\"a\":1,\"a\":2,\"a\":3},\"a\":1,\"a\":2,\"a\":3}\n",
        ),
    ] {
        let (yaml, code) = run_yq_stdin(". as $x | .y = $x", doc, &[])?;
        assert_eq!((yaml.as_str(), code), (expected_yaml, 0), "yaml {doc:?}");
        let (roundtrip, rt_code) = run_yq_stdin(".", &yaml, &["-o=json", "-I=0"])?;
        assert_eq!(
            (roundtrip.as_str(), rt_code),
            (expected_json, 0),
            "roundtrip {doc:?}"
        );
        let (json, json_code) = run_yq_stdin(". as $x | .y = $x", doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (json.as_str(), json_code),
            (expected_json, 0),
            "json {doc:?}"
        );
    }
    // Shadow key alias before its anchor: copy must clear `*k` in `shadow_keys` so the emitted
    // YAML never carries a forward key alias before `b: &k a` (ADR-0017).
    let shadow_doc = "y: 0\nb: &k a\n*k : 2\na: 3\n";
    let shadow_json = "{\"y\":{\"y\":0,\"b\":\"a\",\"a\":2,\"a\":3},\"b\":\"a\",\"a\":2,\"a\":3}\n";
    let (yaml, code) = run_yq_stdin(". as $x | .y = $x", shadow_doc, &[])?;
    assert_eq!(code, 0, "shadow_doc yaml: {yaml:?}");
    assert!(
        yaml.starts_with("y:\n  y: 0\n  b: a\n  a: 2\n  a: 3\nb: &k a\n"),
        "expected cleared copy without duplicate anchor or forward key alias, got {yaml:?}"
    );
    let (roundtrip, rt_code) = run_yq_stdin(".", &yaml, &["-o=json", "-I=0"])?;
    assert_eq!((roundtrip.as_str(), rt_code), (shadow_json, 0));
    Ok(())
}

#[test]
fn select_wider_predicates_and_scalar_empty_6674() -> Result<()> {
    for (doc, filter, expected) in SELECT_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "{filter} over {doc:?}"
        );
    }
    // Negative case: indexing an array with a field name still errors, as in yq v4.53.3.
    let (_out, code) = run_yq_stdin(
        "with_entries(select(.value.c == 2))",
        "a: [1]\nb:\n  c: 2 # keep\n",
        &[],
    )?;
    assert_ne!(code, 0);
    let (json, code) = run_yq_stdin(
        "with_entries(select(.value.c == 2))",
        "a: 1\nb:\n  c: 2 # d1\n---\na: 3\nb:\n  c: 2 # d2\n",
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (json.as_str(), code),
        ("{\"b\":{\"c\":2}}\n{\"b\":{\"c\":2}}\n", 0)
    );
    Ok(())
}
