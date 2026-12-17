//! #8740: a quoted `"<<"`, `'<<'`, block-scalar `<<`, or `!!str <<` mapping key is an ordinary
//! string key across lookups, iteration, `keys`, owned materialization, writes, `-i`, `-P`,
//! `--sort-keys`, and `del`, matching pinned yq v4.53.3. Default-mode `-o=json` and `explode`
//! still expand or drop `"<<"` by key text as yq does, while `--yaml-fix-merge-anchor-to-spec`
//! keeps it as a string key everywhere.

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec"];
const SPEC_JSON: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

const SPELLINGS: [&str; 3] = ["\"<<\"", "'<<'", "!!str <<"];

#[test]
fn scalar_under_quoted_or_str_merge_key_reads_and_writes_as_string_8740() -> Result<()> {
    for spelled in SPELLINGS {
        let doc = format!("{spelled}: shl\n\">>\": shr\n");
        for (filter, args, want) in [
            (r#".["<<"]"#, &[][..], "shl\n"),
            (".[]", &[][..], "shl\nshr\n"),
            ("keys", JSON, "[\"<<\",\">>\"]\n"),
            (".", &[][..], doc.as_str()),
            (".", JSON, "{\">>\":\"shr\"}\n"),
            (".", SPEC_JSON, "{\"<<\":\"shl\",\">>\":\"shr\"}\n"),
            ("explode(.)", &[][..], "\">>\": shr\n"),
            ("explode(.)", JSON, "{\">>\":\"shr\"}\n"),
            (r#"del(.["<<"])"#, &[][..], "\">>\": shr\n"),
            (".", &["-P"][..], "\"<<\": shl\n'>>': shr\n"),
        ] {
            let (out, code) = run_yq_stdin(filter, &doc, args)?;
            assert_eq!(
                (out.as_str(), code),
                (want, 0),
                "{filter} {args:?} over {doc:?}"
            );
        }
        let (out, code) = run_yq_stdin(r#".[">>"] = "x""#, &doc, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (format!("{spelled}: shl\n\">>\": x\n").as_str(), 0),
            "write over {doc:?}"
        );
    }

    // Block-scalar `<<` key (`? |-`) is also a string key and stays quoted after a sibling write.
    let block = "? |-\n  <<\n: shl\nb: 2\n";
    for (filter, args, want) in [
        (r#".["<<"]"#, &[][..], "shl\n"),
        (".[]", &[][..], "shl\n2\n"),
        ("keys", JSON, "[\"<<\",\"b\"]\n"),
        (".b = 3", &[][..], "\"<<\": shl\nb: 3\n"),
        (".", JSON, "{\"b\":2}\n"),
        (".", SPEC_JSON, "{\"<<\":\"shl\",\"b\":2}\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, block, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?}");
    }
    let tagged_block = "? !foo |-\n  <<\n: shl\nb: 2\n";
    let (out, code) = run_yq_stdin(".b = 3", tagged_block, &[])?;
    assert_eq!((out.as_str(), code), ("!foo \"<<\": shl\nb: 3\n", 0));
    Ok(())
}

#[test]
fn inline_mapping_under_quoted_merge_key_stays_unexpanded_on_reads_and_writes_8740() -> Result<()> {
    for spelled in SPELLINGS {
        let doc = format!("{spelled}: {{a: 1}}\nb: 2\n");
        let want_b3 = format!("{spelled}: {{a: 1}}\nb: 3\n");
        let want_a9 = format!("{spelled}: {{a: 1}}\nb: 2\na: 9\n");
        let want_lt_a5 = format!("{spelled}: {{a: 5}}\nb: 2\n");
        let want_pick = format!("{spelled}: {{a: 1}}\n");
        for (filter, args, want) in [
            (".a", JSON, "null\n"),
            (r#".["<<"]"#, JSON, "{\"a\":1}\n"),
            (".[]", JSON, "{\"a\":1}\n2\n"),
            ("keys", JSON, "[\"<<\",\"b\"]\n"),
            (r#"pick(["<<"])"#, &[][..], want_pick.as_str()),
            (r#"omit(["<<"])"#, &[][..], "b: 2\n"),
            (".b = 3", &[][..], want_b3.as_str()),
            (".a = 9", &[][..], want_a9.as_str()),
            (r#".["<<"].a = 5"#, &[][..], want_lt_a5.as_str()),
            (r#"del(.["<<"])"#, &[][..], "b: 2\n"),
            (".b = 3", &["-P"][..], "\"<<\":\n  a: 1\nb: 3\n"),
            (".", JSON, "{\"b\":2}\n"),
            (".", &["-P", "-o=json", "-I=0"][..], "{\"b\":2}\n"),
            (".b = 3", JSON, "{\"b\":3}\n"),
            ("explode(.)", &[][..], "b: 2\n"),
            ("explode(.)", JSON, "{\"b\":2}\n"),
            (".", SPEC_JSON, "{\"<<\":{\"a\":1},\"b\":2}\n"),
            ("explode(.)", SPEC_JSON, "{\"<<\":{\"a\":1},\"b\":2}\n"),
        ] {
            let (out, code) = run_yq_stdin(filter, &doc, args)?;
            assert_eq!(
                (out.as_str(), code),
                (want, 0),
                "{filter} {args:?} over {doc:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn aliased_mapping_under_quoted_merge_key_and_trap1_sync_8740() -> Result<()> {
    for spelled in SPELLINGS {
        let doc = format!("x: &x {{a: 1}}\nm:\n  {spelled}: *x\n  b: 2\n");
        let want_ma5 = format!("x: &x {{a: 1}}\nm:\n  {spelled}: *x\n  b: 2\n  a: 5\n");
        let want_mb3 = format!("x: &x {{a: 1}}\nm:\n  {spelled}: *x\n  b: 3\n");
        let want_xa5 = format!("x: &x {{a: 5}}\nm:\n  {spelled}: *x\n  b: 2\n");
        for (filter, args, want) in [
            (".m.a", JSON, "null\n"),
            (r#".m["<<"]"#, JSON, "{\"a\":1}\n"),
            (".m[]", JSON, "{\"a\":1}\n2\n"),
            (".m | keys", JSON, "[\"<<\",\"b\"]\n"),
            (r#".m | has("<<")"#, JSON, "true\n"),
            (r#".m | has("a")"#, JSON, "false\n"),
            (r#".m | omit(["<<"])"#, JSON, "{\"b\":2}\n"),
            (".m.a = 5", &[][..], want_ma5.as_str()),
            (
                ".m.a = 5",
                JSON,
                "{\"x\":{\"a\":1},\"m\":{\"b\":2,\"a\":5}}\n",
            ),
            (".m.b = 3", &[][..], want_mb3.as_str()),
            (
                ".m.b = 3",
                JSON,
                "{\"x\":{\"a\":1},\"m\":{\"a\":1,\"b\":3}}\n",
            ),
            // Trap #1: mutating the anchor `.x.a = 5` keeps `m`'s `"<<"` alias synced in both
            // YAML and JSON output.
            (".x.a = 5", &[][..], want_xa5.as_str()),
            (
                ".x.a = 5",
                JSON,
                "{\"x\":{\"a\":5},\"m\":{\"a\":5,\"b\":2}}\n",
            ),
            (
                ".x.a = 5",
                SPEC_JSON,
                "{\"x\":{\"a\":5},\"m\":{\"<<\":{\"a\":5},\"b\":2}}\n",
            ),
            // Writing through `.m["<<"].a = 5` mutates `&x` and keeps the key quoted / tagged.
            (r#".m["<<"].a = 5"#, &[][..], want_xa5.as_str()),
            (
                r#".m["<<"].a = 5"#,
                JSON,
                "{\"x\":{\"a\":5},\"m\":{\"a\":5,\"b\":2}}\n",
            ),
            ("del(.m.a)", &[][..], doc.as_str()),
            (r#"del(.m["<<"])"#, &[][..], "x: &x {a: 1}\nm:\n  b: 2\n"),
            (
                ".m.b = 3",
                &["-P"][..],
                "x: &x\n  a: 1\nm:\n  \"<<\": *x\n  b: 3\n",
            ),
            // Default-mode JSON output and `explode` still expand quoted `"<<": *x` as yq does.
            (".", JSON, "{\"x\":{\"a\":1},\"m\":{\"a\":1,\"b\":2}}\n"),
            ("explode(.)", &[][..], "x: {a: 1}\nm:\n  a: 1\n  b: 2\n"),
            (
                "explode(.)",
                JSON,
                "{\"x\":{\"a\":1},\"m\":{\"a\":1,\"b\":2}}\n",
            ),
            ("explode(.m)", &[][..], "x: &x {a: 1}\nm:\n  a: 1\n  b: 2\n"),
            ("explode(.) | .m", JSON, "{\"a\":1,\"b\":2}\n"),
            // `--yaml-fix-merge-anchor-to-spec` keeps `"<<"` as a string key in JSON and `explode`.
            (
                ".",
                SPEC_JSON,
                "{\"x\":{\"a\":1},\"m\":{\"<<\":{\"a\":1},\"b\":2}}\n",
            ),
            (
                "explode(.)",
                SPEC_JSON,
                "{\"x\":{\"a\":1},\"m\":{\"<<\":{\"a\":1},\"b\":2}}\n",
            ),
        ] {
            let (out, code) = run_yq_stdin(filter, &doc, args)?;
            assert_eq!(
                (out.as_str(), code),
                (want, 0),
                "{filter} {args:?} over {doc:?}"
            );
        }
    }

    // Single-entry `m: {"<<": *x}` (flow mapping), plus `-i` in-place write, `explode` under
    // `--yaml-fix-merge-anchor-to-spec`, and `--sort-keys`.
    let flow = "x: &x {a: 1}\nm: {\"<<\": *x}\n";
    let (out, code) = run_yq_stdin(".m.a = 5", flow, &[])?;
    assert_eq!(
        (out.as_str(), code),
        ("x: &x {a: 1}\nm: {\"<<\": *x, a: 5}\n", 0)
    );
    let (out, code) = run_yq_stdin(".x.a = 5", flow, &[])?;
    assert_eq!((out.as_str(), code), ("x: &x {a: 5}\nm: {\"<<\": *x}\n", 0));
    let (out, code) = run_yq_stdin(".x.a = 5", flow, JSON)?;
    assert_eq!(
        (out.as_str(), code),
        ("{\"x\":{\"a\":5},\"m\":{\"a\":5}}\n", 0)
    );
    let (out, code) = run_yq_stdin("explode(.)", flow, SPEC)?;
    assert_eq!(
        (out.as_str(), code),
        ("x: {a: 1}\nm: {\"<<\": {a: 1}}\n", 0)
    );

    let file = NamedTempFile::new()?;
    std::fs::write(file.path(), flow)?;
    let path = file.path().to_str().expect("temp path is utf-8");
    let (out, code) = run_yq_file(".x.a = 5", path, &["-i"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "x: &x {a: 5}\nm: {\"<<\": *x}\n"
    );

    // Anchor `a` sorts before `m`, so `*a` stays sound under `--sort-keys` and `"<<" < "b"`.
    let unsorted = "a: &a {k: 1}\nm:\n  b: 2\n  \"<<\": *a\n";
    let (out, code) = run_yq_stdin(".m.b = 3", unsorted, &["--sort-keys"])?;
    assert_eq!(
        (out.as_str(), code),
        ("a: &a {k: 1}\nm:\n  \"<<\": *a\n  b: 3\n", 0)
    );
    Ok(())
}

/// Trap #2: a merge source holding a quoted `"<<"` key (`p: &p {"<<": [1], c: 9}`, `m: {<<: *p}`).
/// `del(.m["<<"])` deletes `m`'s own merge key without touching `p`, while `.m.c` / `del(.m.c)`
/// still traverse through `m`'s real merge key into `p`.
#[test]
fn merge_source_holding_quoted_merge_key_trap2_8740() -> Result<()> {
    let doc = "p: &p {\"<<\": [1], c: 9}\nm: {<<: *p}\n";
    for (filter, args, want) in [
        (r#".m["<<"]"#, &[][..], "{\"<<\": [1], c: 9}\n"),
        (r#".m["<<"]"#, SPEC_JSON, "{\"<<\":[1],\"c\":9}\n"),
        (r#".m["<<"]["<<"]"#, JSON, "[1]\n"),
        (".m.c", JSON, "9\n"),
        (".m[]", JSON, "[1]\n9\n"),
        (
            r#"del(.m["<<"])"#,
            &[][..],
            "p: &p {\"<<\": [1], c: 9}\nm: {}\n",
        ),
        (
            r#"delpaths([["m", "<<"]])"#,
            &[][..],
            "p: &p {\"<<\": [1], c: 9}\nm: {}\n",
        ),
        (
            r#"(.m) |= del(.["<<"])"#,
            &[][..],
            "p: &p {\"<<\": [1], c: 9}\nm: {}\n",
        ),
        (
            "del(.m.c)",
            &[][..],
            "p: &p {\"<<\": [1]}\nm: {!!merge <<: *p}\n",
        ),
        (
            ".m.c = 5",
            &[][..],
            "p: &p {\"<<\": [1], c: 5}\nm: {!!merge <<: *p}\n",
        ),
        (
            r#".p["<<"][0] = 2"#,
            &[][..],
            "p: &p {\"<<\": [2], c: 9}\nm: {!!merge <<: *p}\n",
        ),
        (".", JSON, "{\"p\":{\"c\":9},\"m\":{\"c\":9}}\n"),
        (".m", JSON, "{\"<<\":[1],\"c\":9}\n"),
        (".p, .m", JSON, "{\"c\":9}\n{\"c\":9}\n"),
        (".m, .p", JSON, "{\"<<\":[1],\"c\":9}\n{\"c\":9}\n"),
        ("explode(.)", &[][..], "p: {c: 9}\nm: {c: 9}\n"),
        ("explode(.)", JSON, "{\"p\":{\"c\":9},\"m\":{\"c\":9}}\n"),
        (
            ".",
            SPEC_JSON,
            "{\"p\":{\"<<\":[1],\"c\":9},\"m\":{\"c\":9}}\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?}");
    }

    // Quoted `"<<"` inside a merge source does not merge transitively into `.m.a`, while `-o=json`
    // sees `p` exploded when `.` prints `p` first and keeps `p` raw when `.m` is queried alone.
    let nested = "x: &x {a: 1}\np: &p {\"<<\": *x, c: 9}\nm: {<<: *p}\n";
    for (filter, args, want) in [
        (".m.a", JSON, "null\n"),
        (".m[]", JSON, "{\"a\":1}\n9\n"),
        (
            ".",
            JSON,
            "{\"x\":{\"a\":1},\"p\":{\"a\":1,\"c\":9},\"m\":{\"a\":1,\"c\":9}}\n",
        ),
        (".m", JSON, "{\"<<\":{\"a\":1},\"c\":9}\n"),
        (
            ".",
            SPEC_JSON,
            "{\"x\":{\"a\":1},\"p\":{\"<<\":{\"a\":1},\"c\":9},\"m\":{\"c\":9}}\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, nested, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?}");
    }
    Ok(())
}

/// Trap #3: creating or writing a literal `"<<"` key never emits unquoted `<<:` (which would read
/// back as a `!!merge` key).
#[test]
fn written_or_computed_merge_spelled_key_stays_quoted_trap3_8740() -> Result<()> {
    for (doc, filter, want) in [
        (
            "m: {b: 2}\n",
            r#".m["<<"].a = 5"#,
            "m: {b: 2, \"<<\": {a: 5}}\n",
        ),
        (
            "m: {b: 2}\n",
            r#".m.b = 3 | .m["<<"].a = 5"#,
            "m: {b: 3, \"<<\": {a: 5}}\n",
        ),
        ("a: 1\n", r#".["<<"] = 2"#, "a: 1\n\"<<\": 2\n"),
        ("null\n", r#"[{"<<": 1}][]"#, "\"<<\": 1\n"),
        (
            "x: &x {a: 1}\nm: {<<: *x, b: 2}\n",
            r#"del(.m["<<"]) | .m["<<"] = 5"#,
            "x: &x {a: 1}\nm: {b: 2, \"<<\": 5}\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc:?}");
        // Round-trip read confirms the emitted key reads back as a string key, not a merge.
        let (keys_out, keys_code) = run_yq_stdin(
            r#".. | select(type == "!!map") | select(has("<<")) | .["<<"]"#,
            &out,
            JSON,
        )?;
        assert_eq!(keys_code, 0, "round-trip failed for {out:?}");
        assert!(
            !keys_out.trim().is_empty(),
            "key lost on round-trip: {out:?}"
        );
    }
    Ok(())
}

/// Plain `<<`, `!!merge <<`, and `!!merge "<<"` still merge, and default-mode `-o=json` / `explode`
/// still refuse an alias to a non-mapping under `"<<"` while `--yaml-fix-merge-anchor-to-spec`
/// accepts it.
#[test]
fn plain_merge_keys_and_json_scalar_alias_refusal_8740() -> Result<()> {
    for key in ["<<", "!!merge <<", "!!merge \"<<\""] {
        let doc = format!("x: &x {{a: 1}}\nm:\n  {key}: *x\n  b: 2\n");
        for (filter, want) in [(".m.a", "1\n"), (".m[]", "1\n2\n")] {
            let (out, code) = run_yq_stdin(filter, &doc, JSON)?;
            assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc:?}");
        }
    }

    let bad_alias = "x: &x 1\na: {y: {\"<<\": *x}}\n";
    let (out, err, code) = run_yq_stdin_with_stderr(".a", bad_alias, JSON)?;
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(err.contains("!!int"), "{err}");

    let (out, code) = run_yq_stdin(".a", bad_alias, SPEC_JSON)?;
    assert_eq!((out.as_str(), code), ("{\"y\":{\"<<\":1}}\n", 0));

    for (bad_write, want_tag) in [
        ("x: &x 1\nm: {\"<<\": *x, b: 2}\n", "!!int"),
        ("x: &x \"5\"\nm: {\"<<\": *x, b: 2}\n", "!!str"),
        ("x: &x !foo 5\nm: {\"<<\": *x, b: 2}\n", "!foo"),
    ] {
        for (filter, args) in [(".m.b = 3", JSON), ("explode(.)", &[][..])] {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, bad_write, args)?;
            assert_eq!(
                (out.as_str(), code),
                ("", 1),
                "{filter} {args:?} over {bad_write:?}: {err}"
            );
            assert!(
                err.contains(want_tag),
                "expected {want_tag} in {err:?} for {filter} {args:?} over {bad_write:?}"
            );
        }
    }
    Ok(())
}

/// Anchored (`&k <<: 1`) and non-specific-tagged (`! <<: 1`) plain merge keys stay merge keys
/// across sibling writes (written plain per #6318 where pinned yq v4.53.3 writes `&k !!merge <<` /
/// `!!merge <<`, reading back as the same `!!merge <<`), while anchored/non-specific-tagged quoted
/// `"<<"` keys stay quoted string keys.
#[test]
fn anchored_and_non_specific_tag_merge_keys_preserve_kind_8740() -> Result<()> {
    for (doc, want_write, want_keys_yaml, want_values) in [
        (
            "&k <<: 1\nb: 2\n",
            "&k <<: 1\nb: 3\n",
            "- &k !!merge <<\n- b\n",
            "3\n",
        ),
        (
            "! <<: 1\nb: 2\n",
            "<<: 1\nb: 3\n",
            "- !!merge <<\n- b\n",
            "3\n",
        ),
        (
            "&k \"<<\": 1\nb: 2\n",
            "&k \"<<\": 1\nb: 3\n",
            "- &k \"<<\"\n- b\n",
            "1\n3\n",
        ),
        (
            "! \"<<\": 1\nb: 2\n",
            "\"<<\": 1\nb: 3\n",
            "- \"<<\"\n- b\n",
            "1\n3\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(".b = 3", doc, &[])?;
        assert_eq!((out.as_str(), code), (want_write, 0), "write over {doc:?}");
        let (keys_json, keys_code) = run_yq_stdin("keys", &out, JSON)?;
        assert_eq!(
            (keys_json.as_str(), keys_code),
            ("[\"<<\",\"b\"]\n", 0),
            "round-trip keys (json) over {out:?}"
        );
        let (keys_yaml, keys_yaml_code) = run_yq_stdin("keys", &out, &[])?;
        assert_eq!(
            (keys_yaml.as_str(), keys_yaml_code),
            (want_keys_yaml, 0),
            "round-trip keys (yaml) over {out:?}"
        );
        let (vals, vals_code) = run_yq_stdin(".[]", &out, JSON)?;
        assert_eq!(
            (vals.as_str(), vals_code),
            (want_values, 0),
            "round-trip values over {out:?}"
        );
    }

    // Non-specific `! <<: *x` merges like plain `<<` under both default and spec modes, while
    // `! "<<": *x` stays a string key.
    let bang_plain = "x: &x {a: 1}\nm:\n  ! <<: *x\n  b: 2\n";
    let (out, code) = run_yq_stdin(".m.a", bang_plain, JSON)?;
    assert_eq!((out.as_str(), code), ("1\n", 0));
    let (out, code) = run_yq_stdin(".m.a", bang_plain, SPEC_JSON)?;
    assert_eq!((out.as_str(), code), ("1\n", 0));
    let (out, code) = run_yq_stdin(".m.b = 3", bang_plain, &[])?;
    assert_eq!(
        (out.as_str(), code),
        ("x: &x {a: 1}\nm:\n  !!merge <<: *x\n  b: 3\n", 0)
    );

    let bang_quoted = "x: &x {a: 1}\nm:\n  ! \"<<\": *x\n  b: 2\n";
    let (out, code) = run_yq_stdin(".m.a", bang_quoted, JSON)?;
    assert_eq!((out.as_str(), code), ("null\n", 0));
    let (out, code) = run_yq_stdin(".m.a", bang_quoted, SPEC_JSON)?;
    assert_eq!((out.as_str(), code), ("null\n", 0));
    let (out, code) = run_yq_stdin(".m.b = 3", bang_quoted, &[])?;
    assert_eq!(
        (out.as_str(), code),
        ("x: &x {a: 1}\nm:\n  \"<<\": *x\n  b: 3\n", 0)
    );
    Ok(())
}

/// A mapping holding both a real `<<: *b` merge key and a string `"<<": ...` key keeps its merge
/// folded on sibling and elsewhere writes, matching pinned yq v4.53.3 (#8740).
#[test]
fn mixed_plain_and_quoted_merge_keys_stay_folded_on_writes_8740() -> Result<()> {
    let doc_j = "base: &b {a: 1}\nm:\n  \"<<\": *b\n  <<: *b\n  d: 4\nn:\n  <<: *b\n";
    for (filter, args, want) in [
        (
            ".n.z = 1",
            &[][..],
            "base: &b {a: 1}\nm:\n  \"<<\": *b\n  !!merge <<: *b\n  d: 4\nn:\n  !!merge <<: *b\n  z: 1\n",
        ),
        (
            ".n.z = 1",
            SPEC,
            "base: &b {a: 1}\nm:\n  \"<<\": *b\n  !!merge <<: *b\n  d: 4\nn:\n  !!merge <<: *b\n  z: 1\n",
        ),
        (
            ".m.d = 5",
            &[][..],
            "base: &b {a: 1}\nm:\n  \"<<\": *b\n  !!merge <<: *b\n  d: 5\nn:\n  !!merge <<: *b\n",
        ),
        (
            ".base.a = 7",
            &[][..],
            "base: &b {a: 7}\nm:\n  \"<<\": *b\n  !!merge <<: *b\n  d: 4\nn:\n  !!merge <<: *b\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc_j, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?}");
    }

    let doc_i = "base: &b {a: 1, c: 2}\nm:\n  <<: *b\n  \"<<\": lit\n  d: 4\n";
    for (filter, args, want) in [
        (
            ".m.d = 5",
            &[][..],
            "base: &b {a: 1, c: 2}\nm:\n  !!merge <<: *b\n  \"<<\": lit\n  d: 5\n",
        ),
        (
            ".m.d = 5",
            SPEC,
            "base: &b {a: 1, c: 2}\nm:\n  !!merge <<: *b\n  \"<<\": lit\n  d: 5\n",
        ),
        (
            ".m.a = 9",
            &[][..],
            "base: &b {a: 9, c: 2}\nm:\n  !!merge <<: *b\n  \"<<\": lit\n  d: 4\n",
        ),
        (
            ".base.a = 7",
            &[][..],
            "base: &b {a: 7, c: 2}\nm:\n  !!merge <<: *b\n  \"<<\": lit\n  d: 4\n",
        ),
        (
            "del(.m.d)",
            &[][..],
            "base: &b {a: 1, c: 2}\nm:\n  !!merge <<: *b\n  \"<<\": lit\n",
        ),
        (
            r#".m["<<"] = "z""#,
            &[][..],
            "base: &b {a: 1, c: 2}\nm:\n  !!merge <<: *b\n  \"<<\": z\n  d: 4\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc_i, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?}");
    }
    Ok(())
}

/// Default-mode `tojson`, `to_json(N)`, and `@json` on document nodes match pinned yq v4.53.3
/// (expanding or dropping quoted `"<<"` keys and refusing bad alias sources), while
/// `--yaml-fix-merge-anchor-to-spec` keeps `"<<"` as a string key (#8740).
#[test]
fn tojson_and_at_json_handle_quoted_merge_keys_8740() -> Result<()> {
    let inline = "\"<<\": {a: 1}\nb: 2\n";
    let (out, code) = run_yq_stdin("tojson", inline, JSON)?;
    assert_eq!((out.as_str(), code), ("\"{\\n  \\\"b\\\": 2\\n}\\n\"\n", 0));
    let (out, code) = run_yq_stdin("tojson", inline, SPEC_JSON)?;
    assert_eq!(
        (out.as_str(), code),
        (
            "\"{\\n  \\\"<<\\\": {\\n    \\\"a\\\": 1\\n  },\\n  \\\"b\\\": 2\\n}\\n\"\n",
            0
        )
    );

    let aliased = "x: &x {a: 1}\nm: {\"<<\": *x, b: 2}\n";
    for (filter, args, want) in [
        (
            "tojson",
            &[][..],
            "{\n  \"x\": {\n    \"a\": 1\n  },\n  \"m\": {\n    \"a\": 1,\n    \"b\": 2\n  }\n}\n\n",
        ),
        (".m | tojson", &[][..], "{\n  \"a\": 1,\n  \"b\": 2\n}\n\n"),
        ("to_json(0)", &[][..], "{\"x\":{\"a\":1},\"m\":{\"a\":1,\"b\":2}}\n"),
        ("@json", &[][..], "{\"x\":{\"a\":1},\"m\":{\"a\":1,\"b\":2}}\n"),
        (
            "tojson",
            SPEC,
            "{\n  \"x\": {\n    \"a\": 1\n  },\n  \"m\": {\n    \"<<\": {\n      \"a\": 1\n    },\n    \"b\": 2\n  }\n}\n\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, aliased, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?}");
    }

    let bad = "x: &x 1\nm: {\"<<\": *x, b: 2}\n";
    let (out, err, code) = run_yq_stdin_with_stderr("tojson", bad, &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(err.contains("!!int"), "{err}");
    Ok(())
}

/// Default-mode `explode(.)` and owned `-o=json` still expand or drop quoted `"<<"` keys when the
/// mapping also holds duplicate-key shadows.
#[test]
fn shadow_bearing_mappings_explode_and_json_quoted_merge_key_8740() -> Result<()> {
    for (doc, filter, args, want) in [
        ("\"<<\": 1\n\"<<\": 2\n", "explode(.)", &[][..], "{}\n"),
        (
            "x: &x {c: 3}\na: 1\na: 2\n\"<<\": *x\n",
            "explode(.)",
            &[][..],
            "x: {c: 3}\na: 2\nc: 3\n",
        ),
        (
            "x: &x {c: 3}\na: 1\na: 2\n\"<<\": *x\n",
            ".x.c = 4",
            JSON,
            "{\"x\":{\"c\":4},\"a\":2,\"c\":4}\n",
        ),
        (
            "x: &x {a: 9, c: 3}\na: 1\n\"<<\": *x\na: 2\n",
            "explode(.)",
            &[][..],
            "x: {a: 9, c: 3}\nc: 3\na: 2\n",
        ),
        (
            "x: &x {c: 3}\na: 1\nb: 2\na: 3\n\"<<\": *x\n",
            "explode(.)",
            &[][..],
            "x: {c: 3}\nb: 2\na: 3\nc: 3\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "{filter} {args:?} over {doc:?}"
        );
    }
    Ok(())
}

/// The #8900/#8901 read-back guard (`merges_resolved`, `copied_merge_shape`, and
/// `validate_merge_records`) leaves quoted literal `"<<"` keys untouched rather than expanding
/// them or stripping their aliases (#8740).
#[test]
fn readback_guard_preserves_quoted_merge_keys_8740() -> Result<()> {
    // #8900 shape (`del(.a0.u)` triggers `merges_not_reading_back` on `w`) with a nested quoted
    // `"<<": *c` inside `w`.
    let doc_r4 = "\
c: &c
  k: 1
a0: &a0
  u: 1
  i: 2
a2: &a2
  <<: *a0
  u: 1
w:
  <<: [*a2, *a0]
  e: 0
  i: 5
  sub:
    \"<<\": *c
";
    let (out, code) = run_yq_stdin("del(.a0.u)", doc_r4, &[])?;
    assert_eq!(
        (out.as_str(), code),
        (
            "\
c: &c
  k: 1
a0: &a0
  i: 2
a2: &a2
  !!merge <<: *a0
  u: 1
w:
  i: 5
  u: 1
  e: 0
  sub:
    \"<<\": *c
",
            0
        )
    );
    let (read_back, code) = run_yq_stdin("[.w.u, .w.i, .w.e, .w.sub.\"<<\"]", &out, JSON)?;
    assert_eq!((read_back.as_str(), code), ("[1,5,0,{\"k\":1}]\n", 0));

    // #8901 shape (`y` has pre-merge shadow `p: 0` before `<<: *m`) with both a nested quoted
    // `"<<": *b` inside `y` and a sibling mapping `q` holding `"<<": *b`.
    let doc_b3 = "\
b: &b
  p: 1
m: &m
  <<: *b
  p: 2
y:
  p: 0
  <<: *m
  sub:
    \"<<\": *b
q:
  \"<<\": *b
  p: 9
";
    let want_b3_expanded = "\
b: &b
  p: 1
m: &m
  !!merge <<: *b
  p: 2
y:
  p: 2
  sub:
    \"<<\": *b
q:
  \"<<\": *b
  p: 9
k: 1
";
    for args in [&[][..], &["-P"][..]] {
        let (out, code) = run_yq_stdin(".k = 1", doc_b3, args)?;
        assert_eq!((out.as_str(), code), (want_b3_expanded, 0), "{args:?}");
        let (read_back, code) = run_yq_stdin("[.y.p, .y.sub.\"<<\", .q.\"<<\", .q.p]", &out, JSON)?;
        assert_eq!(
            (read_back.as_str(), code),
            ("[2,{\"p\":1},{\"p\":1},9]\n", 0),
            "read-back {args:?}"
        );
    }
    let (out, code) = run_yq_stdin(".k = 1", doc_b3, SPEC)?;
    assert_eq!(
        (out.as_str(), code),
        (
            "\
b: &b
  p: 1
m: &m
  !!merge <<: *b
  p: 2
y:
  p: 0
  !!merge <<: *m
  sub:
    \"<<\": *b
q:
  \"<<\": *b
  p: 9
k: 1
",
            0
        )
    );

    // Pre-merge shadow AND quoted `"<<": *a` in the same mapping: declining `<<: *b` must not
    // misidentify `"<<": *a` as a copied merge key or drop its `*a` alias.
    let doc_pre_shadow = "\
a: &a
  p: 1
b: &b
  p: 2
y:
  p: 0
  \"<<\": *a
  <<: *b
";
    let (out, code) = run_yq_stdin(".k = 1", doc_pre_shadow, &[])?;
    assert_eq!(
        (out.as_str(), code),
        (
            "\
a: &a
  p: 1
b: &b
  p: 2
y:
  p: 2
  \"<<\": *a
k: 1
",
            0
        )
    );
    let (read_back, code) = run_yq_stdin("[.y.p, .y.\"<<\"]", &out, JSON)?;
    assert_eq!((read_back.as_str(), code), ("[2,{\"p\":1}]\n", 0));

    let (out, code) = run_yq_stdin(".k = 1", doc_pre_shadow, SPEC)?;
    assert_eq!(
        (out.as_str(), code),
        (
            "\
a: &a
  p: 1
b: &b
  p: 2
y:
  p: 0
  \"<<\": *a
  !!merge <<: *b
k: 1
",
            0
        )
    );

    // Folded merge alongside a quoted `"<<": *a` and a nested quoted `"<<": {k: 1}` across write,
    // `-P`, `sort_keys(.)`, and `--yaml-fix-merge-anchor-to-spec` (captured from pinned yq v4.53.3).
    let doc_folded_nested = "\
a: &a
  p: 1
b: &b
  q: 2
m:
  \"<<\": *a
  <<: *b
  r: 3
  sub:
    \"<<\":
      k: 1
    z: 9
";
    let want_folded_nested = "\
a: &a
  p: 1
b: &b
  q: 2
m:
  \"<<\": *a
  !!merge <<: *b
  r: 3
  sub:
    \"<<\":
      k: 1
    z: 9
";
    let want_folded_nested_z = format!("{want_folded_nested}z: 1\n");
    for (filter, args, want) in [
        (".z = 1", &[][..], want_folded_nested_z.as_str()),
        (".z = 1", SPEC, want_folded_nested_z.as_str()),
        (".", &["-P"][..], want_folded_nested),
        ("sort_keys(.)", &[][..], want_folded_nested),
    ] {
        let (out, code) = run_yq_stdin(filter, doc_folded_nested, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?}");
        let (read_back, code) = run_yq_stdin("[.m.q, .m.r, .m.sub.\"<<\", .m.sub.z]", &out, JSON)?;
        assert_eq!(
            (read_back.as_str(), code),
            ("[2,3,{\"k\":1},9]\n", 0),
            "read-back {filter} {args:?}"
        );
    }

    // Source anchor holding a quoted `"<<": {k: 1}` stays folded on write, `-P`, and `sort_keys(.)`
    // (captured from pinned yq v4.53.3).
    let doc_anchor_quoted = "\
a: &a
  \"<<\":
    k: 1
  x: 2
m:
  <<: *a
  y: 3
";
    let want_anchor_quoted = "\
a: &a
  \"<<\":
    k: 1
  x: 2
m:
  !!merge <<: *a
  y: 3
";
    let want_anchor_quoted_z = format!("{want_anchor_quoted}z: 1\n");
    for (filter, args, want) in [
        (".z = 1", &[][..], want_anchor_quoted_z.as_str()),
        (".", &["-P"][..], want_anchor_quoted),
        ("sort_keys(.)", &[][..], want_anchor_quoted),
    ] {
        let (out, code) = run_yq_stdin(filter, doc_anchor_quoted, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?}");
    }
    Ok(())
}
