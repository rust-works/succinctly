//! #8490: in yq mode, a computed key that evaluates to a collection (array or object) — such as
//! `first(.[])` over a mapping whose first matching member is a sequence or mapping — matches
//! mappings and `null` by Go yq's empty `node.Value` (`""`) across reads, writes (`=`, `|=`, `+=`,
//! `with`, metadata writes), `del(...)`, and `path`, while scalar targets stay no-ops and array
//! targets keep raising. Every expectation is captured live from pinned `yq` v4.53.3 (and
//! `/usr/bin/jq` 1.7.1 for jq-mode non-regression).

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

const DOC: &str = concat!(
    "k0: 1\n",
    "k1: 2\n",
    "a: [0, 1]\n",
    "m: {x: 1}\n",
    "m_empty: {\"\": 99, x: 1}\n",
    "m_bool: {true: 1, \"false\": 2}\n",
    "m_sub: {\"\": {b: 7, c: 8}}\n",
    "s: \"hi\"\n",
    "n: 5\n",
    "d: ~\n",
    "obj: {p: 1}\n",
);

fn check_json(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// Issue #8490 exact repro and core read/write/update shapes for `first(.[])` and explicit
/// collection keys (array and object) over absent, `null`, existing mapping, and scalar targets.
#[test]
fn test_yq_collection_computed_key_reads_and_writes_8490() -> Result<()> {
    let repro_doc = "k0: 1\nk1: 2\na: [0, 1]\n";
    check_json(
        repro_doc,
        &[
            ("first(.[])", "[0,1]\n"),
            (
                ".zz[first(.[])] = 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":5}}\n",
            ),
            (".zz[first(.[])]", "null\n"),
            (".zz[first(.[])]?", "null\n"),
            (".zz[first(.[])].sub", "null\n"),
            (
                ".zz[first(.[])].sub = 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":{\"sub\":5}}}\n",
            ),
            (
                ".zz[first(.[])][0] = 5",
                concat!(r#"{"k0":1,"k1":2,"a":[0,1],"zz":{"":[5]}}"#, "\n"),
            ),
            (
                ".zz[first(.[])] |= 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":5}}\n",
            ),
            (
                ".zz[first(.[])] |= . + 1",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":1}}\n",
            ),
            (
                ".zz[first(.[])] += 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":5}}\n",
            ),
            (
                "with(.zz[first(.[])]; . = 5)",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":5}}\n",
            ),
            (
                "(.zz[first(.[])], .w) = 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":5},\"w\":5}\n",
            ),
            (
                ".zz[(first(.[]), \"y\")] = 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":5,\"y\":5}}\n",
            ),
            (
                "first(.[]) as $k | .zz[$k] = 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":5}}\n",
            ),
            ("first(.[]) as $k | .zz[$k]", "null\n"),
            (
                ".[first(.[])] = 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"\":5}\n",
            ),
            (".[first(.[])]", "null\n"),
            (".zz[first(.[])] = 5 | .zz[first(.[])]", "5\n"),
            (
                ".zz[first(.[])] tag = \"!!str\"",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"zz\":{\"\":\"null\"}}\n",
            ),
            (".zz[first(.[])] = 5 | .zz[\"\"]", "5\n"),
        ],
    )?;

    // First matching member is a mapping rather than a sequence.
    check_json(
        "k0: 1\na: {x: 1}\n",
        &[
            ("first(.[])", "{\"x\":1}\n"),
            (
                ".zz[first(.[])] = 5",
                "{\"k0\":1,\"a\":{\"x\":1},\"zz\":{\"\":5}}\n",
            ),
            (".zz[first(.[])]", "null\n"),
        ],
    )?;

    // Root `null` target.
    check_json(
        "~\n",
        &[
            (".[[0, 1]]", "null\n"),
            (".[[0, 1]] = 5", "{\"\":5}\n"),
            (".[{\"x\": 1}]", "null\n"),
            (".[{\"x\": 1}] = 5", "{\"\":5}\n"),
        ],
    )?;

    Ok(())
}

/// Existing mapping (with and without `""`), explicit `null`, scalar no-ops, `del(...)`,
/// `+`/`*` results, and read-only arithmetic contexts.
#[test]
fn test_yq_collection_key_mappings_del_scalars_and_readonly_8490() -> Result<()> {
    check_json(
        DOC,
        &[
            // Reads on existing mappings (with and without `""`), explicit null, scalar, optional array.
            (".m[first(.[])]", "null\n"),
            (".m_empty[first(.[])]", "99\n"),
            (".m[.obj]", "null\n"),
            (".m_empty[.obj]", "99\n"),
            (".d[first(.[])]", "null\n"),
            (".s[first(.[])]", ""),
            (".n[first(.[])]", ""),
            (".a[first(.[])]?", ""),
            (".a[.obj]?", ""),
            // Read-only arithmetic contexts on cursor and owned targets.
            (".zz[first(.[])] + 1", "1\n"),
            (".zz[first(.[])] - 1", ""),
            (".zz[first(.[])] * 2", ""),
            (".zz[first(.[])] / 2", ""),
            (".m[first(.[])] + 1", "1\n"),
            (".m[first(.[])] - 1", ""),
            (".m[first(.[])] * 2", ""),
            (".m[first(.[])] / 2", ""),
            (".d[first(.[])] - 1", ""),
            (".d[first(.[])] / 2", ""),
            (".m[true] - 1", ""),
            (".m[true] / 2", ""),
            (".m_empty[first(.[])] + 1", "100\n"),
            (".m_empty[first(.[])] * 2", "198\n"),
            ("(.m | .)[first(.[])] - 1", ""),
            ("(.d | .)[first(.[])] - 1", ""),
            ("(.m | .)[\"missing\"] - 1", ""),
            // `+` / `*` results: match `""` when present, empty when absent.
            ("(.m_empty + {})[.a]", "99\n"),
            ("(.m_empty + {})[.obj]", "99\n"),
            ("(.m + {})[.a]", ""),
            ("(.m + {})[.obj]", ""),
            // Writes on existing mapping (with and without `""`), explicit null, scalar no-ops, optional array.
            (".m[first(.[])] = 5 | .m", "{\"x\":1,\"\":5}\n"),
            (".m[.obj] = 5 | .m", "{\"x\":1,\"\":5}\n"),
            (".m_empty[first(.[])] = 5 | .m_empty", "{\"\":5,\"x\":1}\n"),
            (".m_empty[.obj] = 5 | .m_empty", "{\"\":5,\"x\":1}\n"),
            (
                ".m_empty[first(.[])] |= . + 1 | .m_empty",
                "{\"\":100,\"x\":1}\n",
            ),
            (
                ".m_empty[first(.[])] += 1 | .m_empty",
                "{\"\":100,\"x\":1}\n",
            ),
            (
                "with(.m_empty[first(.[])]; . = 5) | .m_empty",
                "{\"\":5,\"x\":1}\n",
            ),
            (".d[first(.[])] = 5 | .d", "{\"\":5}\n"),
            (".s[first(.[])] = 5 | .s", "\"hi\"\n"),
            (".n[first(.[])] = 5 | .n", "5\n"),
            (".a[first(.[])]? = 5 | .a", "[0,1]\n"),
            // `del(...)` across all target kinds.
            ("del(.zz[first(.[])]) | .zz", "null\n"),
            ("del(.d[first(.[])]) | .d", "{}\n"),
            ("del(.m[first(.[])]) | .m", "{\"x\":1}\n"),
            ("del(.m_empty[first(.[])]) | .m_empty", "{\"x\":1}\n"),
            ("del(.m_empty[.obj]) | .m_empty", "{\"x\":1}\n"),
            ("del(.m_sub[first(.[])].b) | .m_sub", "{\"\":{\"c\":8}}\n"),
            ("del(.m_sub[first(.[])]) | .m_sub", "{}\n"),
            ("del(.s[first(.[])]) | .s", "\"hi\"\n"),
            ("del(.a[first(.[])]?) | .a", "[0,1]\n"),
            // Metadata writes create/update `""` without raising.
            (".zz[first(.[])] style = \"single\" | .zz", "{\"\":null}\n"),
            (
                ".m_empty[first(.[])] style = \"single\" | .m_empty",
                "{\"\":99,\"x\":1}\n",
            ),
            (".zz[first(.[])] anchor = \"foo\" | .zz", "{\"\":null}\n"),
        ],
    )?;

    // Array targets still raise without `?`.
    for filter in [
        ".a[first(.[])]",
        ".a[.obj]",
        ".a[first(.[])] = 5",
        ".a[.obj] = 5",
        "del(.a[first(.[])])",
        ".a[first(.[])] | path",
    ] {
        let (_out, _err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_ne!(code, 0, "expected error for `{filter}`");
    }

    Ok(())
}

/// `path` and `key` on collection, boolean, and null computed keys.
#[test]
fn test_yq_non_numeric_computed_key_path_and_key_8490() -> Result<()> {
    check_json(
        DOC,
        &[
            (".zz[first(.[])] | path", "[\"zz\",\"\"]\n"),
            (".m[first(.[])] | path", "[\"m\",\"\"]\n"),
            (".m_empty[first(.[])] | path", "[\"m_empty\",\"\"]\n"),
            (".m_empty[first(.[])] | key", "\"\"\n"),
            (".m_bool[true] | path", "[\"m_bool\",\"true\"]\n"),
            (".m_bool[true] | key", "true\n"),
            (".m_bool[false] | path", "[\"m_bool\",\"false\"]\n"),
            (".m_bool[false] | key", "\"false\"\n"),
            (".zz[true] | path", "[\"zz\",\"true\"]\n"),
            (".m[true] | path", "[\"m\",\"true\"]\n"),
            (".zz[null] | path", "[\"zz\",\"null\"]\n"),
            (".m[null] | path", "[\"m\",\"null\"]\n"),
            (".s[first(.[])] | path", ""),
            (".s[first(.[])] | key", ""),
            (".a[first(.[])]? | path", ""),
            ("(.m[first(.[])] | key) + \"!\"", "\"!\"\n"),
            ("(.m_empty[first(.[])] | key) + \"!\"", "\"!\"\n"),
            ("(.m | .)[first(.[])] | path", "[\"m\",\"\"]\n"),
            ("(.m | .)[true] | path", "[\"m\",\"true\"]\n"),
        ],
    )
}

/// `-P`, `--eval-all`, `-p=json`, and YAML output routes agree.
#[test]
fn test_yq_collection_key_other_routes_and_yaml_8490() -> Result<()> {
    let repro_doc = "k0: 1\nk1: 2\na: [0, 1]\nm_empty: {\"\": 99}\n";
    let repro_json = "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"m_empty\":{\"\":99}}\n";

    for (args, input) in [
        (&["-P", "-o=json", "-I=0"][..], repro_doc),
        (&["--eval-all", "-o=json", "-I=0"][..], repro_doc),
        (&["-p=json", "-o=json", "-I=0"][..], repro_json),
    ] {
        for &(filter, expected) in &[
            (
                ".zz[first(.[])] = 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"m_empty\":{\"\":99},\"zz\":{\"\":5}}\n",
            ),
            (".zz[first(.[])]", "null\n"),
            (".m_empty[first(.[])]", "99\n"),
            (
                ".m_empty[first(.[])] = 5",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"m_empty\":{\"\":5}}\n",
            ),
            (
                "del(.m_empty[first(.[])])",
                "{\"k0\":1,\"k1\":2,\"a\":[0,1],\"m_empty\":{}}\n",
            ),
            (".zz[first(.[])] | path", "[\"zz\",\"\"]\n"),
        ] {
            let (out, code) = run_yq_stdin(filter, input, args)?;
            assert_eq!((out.as_str(), code), (expected, 0), "{args:?} {filter}");
        }
    }

    // Updating an existing `""` key preserves exact YAML presentation.
    let (yaml_out, code) = run_yq_stdin(".m_empty[first(.[])] = 5", repro_doc, &[])?;
    assert_eq!(code, 0);
    assert_eq!(yaml_out, "k0: 1\nk1: 2\na: [0, 1]\nm_empty: {\"\": 5}\n");

    Ok(())
}

/// jq mode is completely untouched: indexing `null` or an object with an array or object keeps
/// raising jq's exact `Cannot index ...` errors, and jq's subarray search / slice descriptors keep
/// working.
#[test]
fn test_jq_mode_collection_keys_unaffected_8490() -> Result<()> {
    for (doc, filter, expected_err) in [
        (
            r#"{"a":[0,1]}"#,
            ".zz[[0,1]] = 5",
            "Cannot index null with array",
        ),
        (
            r#"{"a":[0,1]}"#,
            ".zz[[0,1]]",
            "Cannot index null with array",
        ),
        (
            r#"{"m":{"":99}}"#,
            ".m[[0,1]]",
            "Cannot index object with array",
        ),
        (
            r#"{"m":{"":99}}"#,
            ".m[[0,1]] = 5",
            "Cannot index object with array",
        ),
        (
            r#"{"m":{"":99}}"#,
            r#".m[{"x":1}]"#,
            "Cannot index object with object",
        ),
        (
            r#"{"m":{"":99}}"#,
            r#".m[{"x":1}] = 5"#,
            "Cannot index object with object",
        ),
        ("null", ".[[0,1]]", "Cannot index null with array"),
        ("null", ".[[0,1]] = 5", "Cannot index null with array"),
    ] {
        let (_out, err, code) = run_jq_stdin_with_stderr(filter, doc, &["-c"])?;
        assert_ne!(code, 0, "jq should error for `{filter}` on {doc}");
        assert!(
            err.contains(expected_err),
            "jq `{filter}` stderr: {err:?} (wanted {expected_err:?})"
        );
    }

    let (out, _err, code) = run_jq_stdin_with_stderr(".[[1]]", "[1,2,1]", &["-c"])?;
    assert_eq!((out.as_str(), code), ("[0,2]\n", 0));

    let (out, _err, code) =
        run_jq_stdin_with_stderr(r#".[{"start":1,"end":2}]"#, "[10,20,30]", &["-c"])?;
    assert_eq!((out.as_str(), code), ("[20]\n", 0));

    Ok(())
}
