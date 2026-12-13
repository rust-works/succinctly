//! #8457: yq-mode null/boolean and `key()`-computed index keys in path context (`key`, `path`,
//! `parent`, `line`, `is_key`, writes).
//!
//! Every yq row was captured live from Homebrew `yq` v4.53.3 (`-o=json -I=0` unless noted); every
//! jq row was captured live from `/usr/bin/jq` 1.7.1.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

fn check_json(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "doc={doc:?} filter={filter}"
        );
    }
    Ok(())
}

fn check_err(doc: &str, filters: &[&str]) -> Result<()> {
    for filter in filters {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_ne!(code, 0, "expected error for doc={doc:?} filter={filter}");
        assert!(
            stdout.is_empty(),
            "expected empty stdout on error for doc={doc:?} filter={filter}, got {stdout:?}"
        );
        assert!(
            !stderr.is_empty(),
            "expected non-empty stderr on error for doc={doc:?} filter={filter}"
        );
    }
    Ok(())
}

/// Literal `null` and boolean index keys over absent, mapping (absent vs present untyped vs
/// present quoted), explicit-null, root, array, scalar, and owned targets.
#[test]
fn literal_null_and_bool_index_keys_in_path_context_8457() -> Result<()> {
    // Absent container (.zz)
    check_json(
        "a: 1\n",
        &[
            (".zz[null]", "null\n"),
            (".zz[null] | key", "null\n"),
            (".zz[null] | key | tag", "\"!!null\"\n"),
            ("[.zz[null] | path]", "[[\"zz\",\"null\"]]\n"),
            (".zz[null] | [key, path]", "[null,[\"zz\",\"null\"]]\n"),
            (".zz[null] | parent | key", "\"zz\"\n"),
            ("[.zz[null] | parent | path]", "[[\"zz\"]]\n"),
            (".zz[null] | line", "0\n"),
            (".zz[null] | document_index", "0\n"),
            (".zz[null] | tag", "\"!!null\"\n"),
            (".zz[null] | is_key", "false\n"),
            (
                ".zz[null].bar | [key, path]",
                "[\"bar\",[\"zz\",\"null\",\"bar\"]]\n",
            ),
            (".zz[null][0] | [key, path]", "[0,[\"zz\",\"null\",0]]\n"),
            (".zz[null] = 1", "{\"a\":1,\"zz\":{\"null\":1}}\n"),
            (".zz[null] |= 1", "{\"a\":1,\"zz\":{\"null\":1}}\n"),
            ("del(.zz[null])", "{\"a\":1}\n"),
            // Boolean literals follow the same rule
            (".zz[true] | key", "true\n"),
            (".zz[true] | key | tag", "\"!!bool\"\n"),
            ("[.zz[true] | path]", "[[\"zz\",\"true\"]]\n"),
            (".zz[true] | [key, path]", "[true,[\"zz\",\"true\"]]\n"),
            (".zz[false] | key", "false\n"),
            (".zz[false] | key | tag", "\"!!bool\"\n"),
            ("[.zz[false] | path]", "[[\"zz\",\"false\"]]\n"),
        ],
    )?;

    // Mapping target with absent key
    check_json(
        "m: {a: 1}\n",
        &[
            (".m[null]", "null\n"),
            (".m[null] | key", "null\n"),
            (".m[null] | key | tag", "\"!!null\"\n"),
            ("[.m[null] | path]", "[[\"m\",\"null\"]]\n"),
            (".m[null] | [key, path]", "[null,[\"m\",\"null\"]]\n"),
            (".m[null] | parent | key", "\"m\"\n"),
            ("[.m[null] | parent | path]", "[[\"m\"]]\n"),
            (".m[null] | line", "0\n"),
            (".m[null]? | key", "null\n"),
            ("[.m[null]? | path]", "[[\"m\",\"null\"]]\n"),
            (".m[null] = 1", "{\"m\":{\"a\":1,\"null\":1}}\n"),
            (".m[true] | [key, path]", "[true,[\"m\",\"true\"]]\n"),
            (".m[false] | [key, path]", "[false,[\"m\",\"false\"]]\n"),
            // Read-only context: absent null key yields nothing
            ("(.m[null] | key) + \"!\"", "\"!\"\n"),
            ("(.m[null] | path) + [1]", "[1]\n"),
            (".a[.m[null]]", ""),
            (
                ".m[null] | select(key == null) | path",
                "[\"m\",\"null\"]\n",
            ),
        ],
    )?;

    // Mapping target with present untyped vs quoted key
    check_json(
        "m: {null: 42}\n",
        &[
            (".m[null]", "42\n"),
            (".m[null] | key", "null\n"),
            (".m[null] | key | tag", "\"!!null\"\n"),
            ("[.m[null] | path]", "[[\"m\",\"null\"]]\n"),
            (".m[null] | [key, path]", "[null,[\"m\",\"null\"]]\n"),
            (".m[null] | parent", "{\"null\":42}\n"),
            (".m[null] | line", "1\n"),
            (".m[null] | tag", "\"!!int\"\n"),
            ("(.m[null] | key) + \"!\"", "\"!\"\n"),
            ("(.m[null] | path) + [1]", "[\"m\",\"null\",1]\n"),
            ("(.m[null] | key) = \"k\"", "{\"m\":{\"k\":42}}\n"),
        ],
    )?;
    check_json(
        "m: {\"null\": 42}\n",
        &[
            (".m[null]", "42\n"),
            (".m[null] | key", "\"null\"\n"),
            (".m[null] | key | tag", "\"!!str\"\n"),
            ("[.m[null] | path]", "[[\"m\",\"null\"]]\n"),
            (".m[null] | [key, path]", "[\"null\",[\"m\",\"null\"]]\n"),
            (".m[null] | parent", "{\"null\":42}\n"),
            (".m[null] | line", "1\n"),
        ],
    )?;
    check_json(
        "m: {true: 9}\n",
        &[
            (".m[true] | key", "true\n"),
            ("[.m[true] | path]", "[[\"m\",\"true\"]]\n"),
        ],
    )?;
    check_json(
        "m: {\"true\": 9}\n",
        &[
            (".m[true] | key", "\"true\"\n"),
            ("[.m[true] | path]", "[[\"m\",\"true\"]]\n"),
        ],
    )?;

    // Explicit null target and root targets
    check_json(
        "n: null\n",
        &[
            (".n[null] | [key, path]", "[null,[\"n\",\"null\"]]\n"),
            (".n[null] = 1", "{\"n\":{\"null\":1}}\n"),
            ("(.n[null] | key) + \"!\"", "\"!\"\n"),
            ("(.n[null] | path) + [1]", "[1]\n"),
        ],
    )?;
    check_json(
        "{a: 1}\n",
        &[
            (".[null] | key", "null\n"),
            ("[.[null] | path]", "[[\"null\"]]\n"),
        ],
    )?;
    check_json(
        "{null: 1}\n",
        &[
            (".[null] | key", "null\n"),
            ("[.[null] | path]", "[[\"null\"]]\n"),
            (".[null] | parent", "{\"null\":1}\n"),
        ],
    )?;
    check_json(
        "null\n",
        &[
            (".[null] | key", "null\n"),
            ("[.[null] | path]", "[[\"null\"]]\n"),
        ],
    )?;

    // Array targets raise, suppressed by `?`
    check_err(
        "s: [10, 20]\n",
        &[
            ".s[null]",
            ".s[null] | key",
            "[.s[null] | path]",
            ".s[null] | parent",
            ".s[null] = 1",
            ".s[true] | key",
            "[.s[true] | path]",
        ],
    )?;
    check_json(
        "s: [10, 20]\n",
        &[(".s[null]? | key", ""), ("[.s[null]? | path]", "[]\n")],
    )?;
    check_err(
        "[1, 2]\n",
        &[
            ".[null]",
            ".[null] | key",
            "[.[null] | path]",
            ".[null] | parent",
        ],
    )?;

    // Scalar targets yield nothing (exit 0)
    check_json(
        "x: 5\n",
        &[
            (".x[null]", ""),
            (".x[null] | key", ""),
            ("[.x[null] | path]", "[]\n"),
            (".x[null] | parent", ""),
            (".x[null] = 1", "{\"x\":5}\n"),
            (".x[true] | key", ""),
            ("[.x[true] | path]", "[]\n"),
        ],
    )?;

    // Owned targets constructed mid-pipeline
    check_json(
        "a: 1\n",
        &[
            ("{\"a\": 1} | .[null] | [key, path]", "[null,[\"null\"]]\n"),
            ("{\"a\": 1} | .[true] | [key, path]", "[true,[\"true\"]]\n"),
            (
                "{\"null\": 42} | .[null] | [key, path]",
                "[\"null\",[\"null\"]]\n",
            ),
            ("null | .[null] | [key, path]", "[null,[\"null\"]]\n"),
            ("5 | .[null] | key", ""),
        ],
    )?;
    check_err("a: 1\n", &["[1, 2] | .[null] | key"])?;

    // Default YAML output check
    let (yaml_key, stderr, code) = run_yq_stdin_with_stderr(".zz[null] | key", "a: 1\n", &[])?;
    assert_eq!(
        (yaml_key.as_str(), stderr.as_str(), code),
        ("null\n", "", 0)
    );
    let (yaml_path, stderr, code) = run_yq_stdin_with_stderr("[.zz[null] | path]", "a: 1\n", &[])?;
    assert_eq!(
        (yaml_path.as_str(), stderr.as_str(), code),
        ("- - zz\n  - \"null\"\n", "", 0)
    );
    Ok(())
}

/// Computed `null` index keys (created field `.zz[.zz]`, parenthesized `(null)`, present `null`
/// field vs absent field splat).
#[test]
fn computed_null_index_keys_in_path_context_8457() -> Result<()> {
    check_json(
        "a: 1\n",
        &[
            (".zz[.zz]", "null\n"),
            (".zz[.zz] | key", "null\n"),
            ("[.zz[.zz] | path]", "[[\"zz\",\"null\"]]\n"),
            (".zz[.zz] | [key, path]", "[null,[\"zz\",\"null\"]]\n"),
            (".zz[.zz] | line", "0\n"),
            (".zz[(null)] | [key, path]", "[null,[\"zz\",\"null\"]]\n"),
            (
                "{\"a\": 1} | .zz[.zz] | [key, path]",
                "[null,[\"zz\",\"null\"]]\n",
            ),
            (
                "{\"a\": [1, 2]} | .a[.zz] | [key, path]",
                "[0,[\"a\",0]]\n[1,[\"a\",1]]\n",
            ),
        ],
    )?;
    check_json(
        "zz: null\n",
        &[
            (".zz[.zz] | key", "null\n"),
            ("[.zz[.zz] | path]", "[[\"zz\",\"null\"]]\n"),
        ],
    )?;
    // Present `n: null` yields null key; absent `n` yields empty -> splats target
    check_json(
        "m: {a: 1}\nn: null\n",
        &[
            (".m[.n]", "null\n"),
            (".m[.n] | key", "null\n"),
            ("[.m[.n] | path]", "[[\"m\",\"null\"]]\n"),
        ],
    )?;
    check_json(
        "m: {a: 1}\n",
        &[
            (".m[.n]", "1\n"),
            (".m[.n] | key", "\"a\"\n"),
            ("[.m[.n] | path]", "[[\"m\",\"a\"]]\n"),
            (".m[.n] | parent", "{\"a\":1}\n"),
        ],
    )?;
    check_err("a: [1, 2]\nb: null\n", &[".a[.b] | key", "[.a[.b] | path]"])?;
    check_json(
        "a: [1, 2]\n",
        &[
            (".a[.b] | key", "0\n1\n"),
            ("[.a[.b] | path]", "[[\"a\",0],[\"a\",1]]\n"),
        ],
    )?;
    check_json(
        "a: null\nb: null\n",
        &[
            (".a[.b] | key", "null\n"),
            ("[.a[.b] | path]", "[[\"a\",\"null\"]]\n"),
        ],
    )?;
    check_json(
        "a: null\n",
        &[
            (".a[.b] | key", ""),
            ("[.a[.b] | path]", "[]\n"),
            (".a[.b] | parent", ""),
        ],
    )?;
    Ok(())
}

/// `key()`-computed (and `path`/`parent`-computed) index keys in path context across absent and
/// present targets, arrays, mappings, typed keys, created fields, slices, aliases, multi-doc, and
/// JSON input.
#[test]
fn key_computed_index_keys_in_path_context_8457() -> Result<()> {
    // Absent container .zz
    check_json(
        "a: 1\n",
        &[
            (".zz[(.a | key)]", "null\n"),
            (".zz[(.a | key)] | key", "\"a\"\n"),
            ("[.zz[(.a | key)] | path]", "[[\"zz\",\"a\"]]\n"),
            (".zz[(.a | key)] | [key, path]", "[\"a\",[\"zz\",\"a\"]]\n"),
            (
                ".zz[(.a | key)] | select(key == \"a\") | path",
                "[\"zz\",\"a\"]\n",
            ),
            (".zz[(.a | key)] | parent | key", "\"zz\"\n"),
            ("[.zz[(.a | key)] | parent | path]", "[[\"zz\"]]\n"),
            (
                ".zz[(.a | key)] | .bar | [key, path]",
                "[\"bar\",[\"zz\",\"a\",\"bar\"]]\n",
            ),
            (".zz[(.a | key)] | line", "0\n"),
            (".zz[(.a | key)] | is_key", "false\n"),
            (".zz[(.a | key)] = 9", "{\"a\":1,\"zz\":{\"a\":9}}\n"),
            // Created field seen by key() and path()
            (
                ".zz[(.zz | key)] | [key, path]",
                "[\"zz\",[\"zz\",\"zz\"]]\n",
            ),
            (".zz[(.zz | key)] = 9", "{\"a\":1,\"zz\":{\"zz\":9}}\n"),
            (".zz[(.[] | key)] | key", "\"a\"\n\"zz\"\n"),
            (
                "[.zz[(.[] | key)] | path]",
                "[[\"zz\",\"a\"],[\"zz\",\"zz\"]]\n",
            ),
            (
                ".x.zz[(.zz | key)] | [key, path]",
                "[\"zz\",[\"x\",\"zz\",\"zz\"]]\n",
            ),
            (
                ".x.zz[(.zz | path | .[0])] | [key, path]",
                "[\"x\",[\"x\",\"zz\",\"x\"]]\n",
            ),
            (".x.zz[(.a | key)] | key", ""),
            ("[.x.zz[(.a | key)] | path]", "[]\n"),
            (".zz[(.a | key) | (. + \"!\")] | key", "\"a!\"\n"),
            (
                "{\"a\": 1} | .zz[(.a | key)] | [key, path]",
                "[\"a\",[\"zz\",\"a\"]]\n",
            ),
        ],
    )?;

    // Present target (.zz.a present vs .zz.a absent)
    check_json(
        "a: 1\nzz: {a: 9}\n",
        &[
            (".zz[(.a | key)]", "9\n"),
            (".zz[(.a | key)] | key", "\"a\"\n"),
            ("[.zz[(.a | key)] | path]", "[[\"zz\",\"a\"]]\n"),
            (".zz[(.a | key)] | parent", "{\"a\":9}\n"),
            (".zz[(.a | key)] | line", "2\n"),
            (".zz[(.a | key)] | is_key", "false\n"),
            (".zz[(.a | key)] = 99", "{\"a\":1,\"zz\":{\"a\":99}}\n"),
        ],
    )?;
    check_json(
        "a: 1\nzz: {b: 2}\n",
        &[
            (".zz[(.a | key)] | key", "\"a\"\n"),
            ("[.zz[(.a | key)] | path]", "[[\"zz\",\"a\"]]\n"),
            (".zz[(.a | key)] | line", "0\n"),
        ],
    )?;
    check_json(
        "a: 1\nm:\n  a: 10\n  b: 20\n",
        &[
            (".m[(.a | key)] | key", "\"a\"\n"),
            ("[.m[(.a | key)] | path]", "[[\"m\",\"a\"]]\n"),
            (".m[(.a | key)] | parent", "{\"a\":10,\"b\":20}\n"),
            (".m[(.a | key)] | line", "3\n"),
            (
                "(.m[(.a | key)] | key) = \"k\"",
                "{\"a\":1,\"m\":{\"k\":10,\"b\":20}}\n",
            ),
        ],
    )?;
    check_json(
        "a: 1\nm:\n  b: 20\n",
        &[
            (".m[(.a | key)] | key", "\"a\"\n"),
            ("[.m[(.a | key)] | path]", "[[\"m\",\"a\"]]\n"),
            (".m[(.a | key)] | line", "0\n"),
        ],
    )?;

    // Numeric keys from array elements, read-only miss on mapping, and typed YAML keys
    check_json(
        "s: [10, 20]\n",
        &[
            // `.[0]` misses on mapping `{s: [10, 20]}` in read-only index context -> splats `.s`
            (".s[(.[0] | key)]", "10\n20\n"),
            (".s[(.[0] | key)] | key", "0\n1\n"),
            ("[.s[(.[0] | key)] | path]", "[[\"s\",0],[\"s\",1]]\n"),
        ],
    )?;
    check_json(
        "[10, 20]\n",
        &[
            (".[(.[0] | key)] | key", "0\n"),
            ("[.[(.[0] | key)] | path]", "[[0]]\n"),
            (".[(.[0] | key)] | parent", "[10,20]\n"),
        ],
    )?;
    check_json(
        "s: [10, 20]\nt: [100, 200]\n",
        &[
            (".t[(.s[1] | key)] | key", "1\n"),
            ("[.t[(.s[1] | key)] | path]", "[[\"t\",1]]\n"),
            (".t[(.s[1] | key)] | parent", "[100,200]\n"),
        ],
    )?;
    check_json(
        "s: [10, 20]\nm: {1: hi}\n",
        &[
            (".m[(.s[1] | key)] | key", "1\n"),
            ("[.m[(.s[1] | key)] | path]", "[[\"m\",1]]\n"),
            (".m[(.s[1] | key)] | parent", "{\"1\":\"hi\"}\n"),
        ],
    )?;
    check_json(
        "1: hello\n",
        &[
            (".zz[(.[\"1\"] | key)] | key", "1\n"),
            ("[.zz[(.[\"1\"] | key)] | path]", "[[\"zz\",1]]\n"),
        ],
    )?;

    // Nested, chained, multi-output, parent-inside-key, and empty-key splat
    check_json(
        "a: {b: 1}\nm: {b: 99}\n",
        &[
            (".m[(.a.b | key)] | [key, path]", "[\"b\",[\"m\",\"b\"]]\n"),
            (
                ".m[(.a.b | path | .[-1])] | [key, path]",
                "[\"b\",[\"m\",\"b\"]]\n",
            ),
        ],
    )?;
    check_json(
        "a: 1\nb: 2\nm: {a: 10, b: 20}\n",
        &[
            (".m[(.[] | key)] | key", "\"a\"\n\"b\"\n\"m\"\n"),
            (
                "[.m[(.[] | key)] | path]",
                "[[\"m\",\"a\"],[\"m\",\"b\"],[\"m\",\"m\"]]\n",
            ),
            (".m[(.a | key, .b | key)] | key", "\"a\"\n\"b\"\n"),
            (
                "[.m[(.a | key, .b | key)] | path]",
                "[[\"m\",\"a\"],[\"m\",\"b\"]]\n",
            ),
        ],
    )?;
    check_json(
        "x: {a: 1}\n",
        &[
            (
                ".x.zz[(.a | key)] | [key, path]",
                "[\"a\",[\"x\",\"zz\",\"a\"]]\n",
            ),
            (".x.zz[(key + \"_\" + (.zz | key))] | key", "\"x_zz\"\n"),
            (".x.zz[(parent | .x | key)] | key", "\"x\"\n"),
            (
                ".x.m[(.a | parent | key)] | [key, path]",
                "[\"x\",[\"x\",\"m\",\"x\"]]\n",
            ),
        ],
    )?;
    check_json(
        "a: 1\nm: {p: 1, q: 2}\n",
        &[
            (".m[(. | key)] | key", "\"p\"\n\"q\"\n"),
            ("[.m[(. | key)] | path]", "[[\"m\",\"p\"],[\"m\",\"q\"]]\n"),
            (".m[(.nope | key)] | key", "\"p\"\n\"q\"\n"),
            (
                "[.m[(.nope | key)] | path]",
                "[[\"m\",\"p\"],[\"m\",\"q\"]]\n",
            ),
        ],
    )?;

    // Slices and aliases
    check_json(
        "a: [{x: 1}, {y: 2}]\n",
        &[
            (
                ".a[1:][0] | .zz[(.y | key)] | [key, path]",
                "[\"y\",[\"a\",0,\"zz\",\"y\"]]\n",
            ),
            (
                ".a[1:][0] | .zz[null] | [key, path]",
                "[null,[\"a\",0,\"zz\",\"null\"]]\n",
            ),
        ],
    )?;
    check_json(
        "base: &b {null: 42, a: 1}\ncopy: *b\n",
        &[
            (".copy[null] | [key, path]", "[null,[\"base\",\"null\"]]\n"),
            (
                ".copy[(.base | key)] | [key, path]",
                "[\"base\",[\"base\",\"base\"]]\n",
            ),
            (
                ".zz[(.copy | key)] | [key, path]",
                "[\"copy\",[\"zz\",\"copy\"]]\n",
            ),
        ],
    )?;

    // Multi-document stream
    check_json(
        "a: 1\n---\nb: 2\n",
        &[
            (
                ".zz[null] | [key, path]",
                "[null,[\"zz\",\"null\"]]\n[null,[\"zz\",\"null\"]]\n",
            ),
            (
                ".zz[(.a | key)] | [key, path]",
                "[\"a\",[\"zz\",\"a\"]]\n[]\n",
            ),
            (".zz[(.a | key)] | key", "\"a\"\n"),
        ],
    )?;

    // JSON input (-p=json)
    for (doc, filter, expected) in [
        (
            "{\"a\":1}\n",
            ".zz[null] | [key, path]",
            "[null,[\"zz\",\"null\"]]\n",
        ),
        (
            "{\"a\":1}\n",
            ".zz[(.a | key)] | [key, path]",
            "[\"a\",[\"zz\",\"a\"]]\n",
        ),
        (
            "{\"m\":{\"null\":42}}\n",
            ".m[null] | [key, path]",
            "[\"null\",[\"m\",\"null\"]]\n",
        ),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, doc, &["-p=json", "-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), stderr.as_str(), code), (expected, "", 0));
    }

    // Single-document `--eval-all`
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".zz[(.a | key)] | [key, path]",
        "a: 1\n",
        &["--eval-all", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("[\"a\",[\"zz\",\"a\"]]\n", "", 0)
    );
    Ok(())
}

/// Review follow-ups (#8457): preserve untyped YAML key nodes through owned-identity routes,
/// re-climb alias targets in `YqKeyRead::Created` / `OwnedIdentity::child_for`, and cover owned
/// null/bool steps, `SliceExpr` with `key()` bounds, `getpath` with `key()` paths, and
/// `Demand::Stop` paths.
#[test]
fn review_fixes_and_branch_coverage_8457() -> Result<()> {
    // 1. Live YAML untyped vs quoted null/bool keys through owned-identity routes (assign RHS,
    //    `as` binding, nested computed index, and `. + {}`).
    check_json(
        "m: {null: 42}\n",
        &[
            (
                ".a = (.m[null] | key)",
                "{\"m\":{\"null\":42},\"a\":null}\n",
            ),
            (".m[null] | key as $k | $k", "null\n"),
            (
                ".zz[(.m[null] | key)] | [., key, path]",
                "[null,null,[\"zz\",\"null\"]]\n",
            ),
            (".m[null]? | [., key, path]", "[42,null,[\"m\",\"null\"]]\n"),
            (".m | . + {} | .[null] | key", "null\n"),
        ],
    )?;
    check_json(
        "m: {\"null\": 42}\n",
        &[
            (
                ".a = (.m[null] | key)",
                "{\"m\":{\"null\":42},\"a\":\"null\"}\n",
            ),
            (".m[null] | key as $k | $k", "\"null\"\n"),
            (
                ".zz[(.m[null] | key)] | [., key, path]",
                "[null,\"null\",[\"zz\",\"null\"]]\n",
            ),
        ],
    )?;
    check_json(
        "m: {true: 42}\n",
        &[
            (
                ".a = (.m[true] | key)",
                "{\"m\":{\"true\":42},\"a\":true}\n",
            ),
            (".m[true] | key as $k | $k", "true\n"),
            (
                ".zz[(.m[true] | key)] | [., key, path]",
                "[null,true,[\"zz\",\"true\"]]\n",
            ),
        ],
    )?;
    check_json(
        "m: {\"true\": 42}\n",
        &[
            (
                ".a = (.m[true] | key)",
                "{\"m\":{\"true\":42},\"a\":\"true\"}\n",
            ),
            (".m[true] | key as $k | $k", "\"true\"\n"),
            (
                ".zz[(.m[true] | key)] | [., key, path]",
                "[null,\"true\",[\"zz\",\"true\"]]\n",
            ),
        ],
    )?;
    check_json(
        "m: {false: 42}\n",
        &[
            (
                ".a = (.m[false] | key)",
                "{\"m\":{\"false\":42},\"a\":false}\n",
            ),
            (".m[false] | key as $k | $k", "false\n"),
            (
                ".zz[(.m[false] | key)] | [., key, path]",
                "[null,false,[\"zz\",\"false\"]]\n",
            ),
        ],
    )?;

    // 2. Alias target re-climbing through `YqKeyRead::Created` and `OwnedIdentity::child_for`.
    check_json(
        "base: &b {a: 1}\ncopy: *b\n",
        &[
            (
                ".copy | .zz[(.a | path | .[0])] | [., key, path]",
                "[null,\"base\",[\"base\",\"zz\",\"base\"]]\n",
            ),
            (
                ".copy | .zz[(.zz | path | .[0])] | [., key, path]",
                "[null,\"base\",[\"base\",\"zz\",\"base\"]]\n",
            ),
            (
                ".copy | .zz[key] | [., key, path]",
                "[null,\"copy\",[\"base\",\"zz\",\"copy\"]]\n",
            ),
            (
                ".copy | .zz[(path | .[0])] | [., key, path]",
                "[null,\"copy\",[\"base\",\"zz\",\"copy\"]]\n",
            ),
            (
                ".copy | .zz[(key + \"_\" + (.zz | path | .[0]))] | [., key, path]",
                "[null,\"copy_base\",[\"base\",\"zz\",\"copy_base\"]]\n",
            ),
            (
                ".copy | .zz[(.a | parent | key)] | [., key, path]",
                "[null,\"base\",[\"base\",\"zz\",\"base\"]]\n",
            ),
            (".copy | (. + {}) | .a | path", "[\"base\",\"a\"]\n"),
        ],
    )?;
    check_json(
        "base: &b {a: 1}\nx: {copy: *b}\n",
        &[
            (
                ".x.copy | .zz[(parent | key)] | [., key, path]",
                "[null,\"x\",[\"base\",\"zz\",\"x\"]]\n",
            ),
            (
                ".x.copy | .zz[(.a | path | .[0])] | [., key, path]",
                "[null,\"base\",[\"base\",\"zz\",\"base\"]]\n",
            ),
        ],
    )?;

    // 3. PathNode::Owned arm of `path_context_step_bool_null_key`, owned `YqKeyRead::Created`,
    //    `path_context_component_flow` `PathNode::Owned`, `SliceExpr` with `key()` bounds, and
    //    `Demand::Stop` on cursor, created-field, and owned component streams.
    check_json(
        "a: 1\n",
        &[
            ("({\"a\": 1})[null] | [key, path]", "[null,[\"null\"]]\n"),
            (
                "({\"null\": 42})[null] | [key, path]",
                "[\"null\",[\"null\"]]\n",
            ),
            ("(null)[null] | [key, path]", "[null,[\"null\"]]\n"),
            ("([1, 2])[null]? | key", ""),
            ("(5)[null] | key", ""),
            (
                "{\"a\": 1} | .zz[(.zz | key)] | [key, path]",
                "[\"zz\",[\"zz\",\"zz\"]]\n",
            ),
            ("({\"a\": 1}).zz[(.a | key)] | key", "\"a\"\n"),
            (
                "{\"a\": [10, 20, 30, 40]} | .a | .[(.[1] | key):(.[3] | key)] | [., key, path]",
                "[[20,30],\"a\",[\"a\"]]\n",
            ),
        ],
    )?;
    check_err(
        "a: 1\n",
        &[
            "([1, 2])[null] | key",
            "{\"a\": 1, \"s\": [10, 20]} | .s[(.a | key, \"b\")] | key",
        ],
    )?;
    check_err("a: 1\ns: [10, 20]\n", &[".s[(.a | key, \"b\")] | key"])?;

    // 4. `owned_identity_getpath_step` `else` branch (moved path-context read in `getpath`).
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "{\"a\": {\"b\": 7}} | getpath([(.a | key), (.a.b | key)]) | [., key, path]",
        "a: 1\n",
        &["--jq-extensions", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("[7,\"b\",[\"a\",\"b\"]]\n", "", 0)
    );
    for (filter, expected_err) in [
        (
            "{\"a\": {\"b\": 7}} | getpath((.a | key)) | path",
            "Path must be specified as an array",
        ),
        (
            "{\"a\": {\"b\": 7}} | getpath((.a | key | error(\"boom\"))) | path",
            "boom",
        ),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "a: 1\n", &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_ne!(code, 0, "expected error for {filter}");
        assert_eq!(stdout, "");
        assert!(
            stderr.contains(expected_err),
            "expected {expected_err:?} in stderr for {filter}, got {stderr:?}"
        );
    }
    Ok(())
}

/// jq mode MUST NOT change: `/usr/bin/jq` 1.7.1 raises on null/boolean index keys in `path(...)`
/// and suppresses them with `?`.
#[test]
fn jq_mode_keeps_refusing_null_and_bool_index_keys_8457() -> Result<()> {
    for (doc, filter, expected_err) in [
        (
            r#"{"a":1}"#,
            "path(.zz[null])",
            "Cannot index null with null",
        ),
        (
            r#"{"m":{"a":1}}"#,
            "path(.m[null])",
            "Cannot index object with null",
        ),
        (
            r#"{"a":1}"#,
            "path(.zz[true])",
            "Cannot index null with boolean",
        ),
        (
            r#"{"s":[10,20]}"#,
            "path(.s[null])",
            "Cannot index array with null",
        ),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(code, 5, "expected exit 5 for {filter}");
        assert!(stdout.is_empty(), "expected empty stdout for {filter}");
        assert!(
            stderr.contains(expected_err),
            "expected {expected_err:?} in stderr for {filter}, got {stderr:?}"
        );
    }
    let (stdout, stderr, code) =
        run_jq_stdin_with_stderr("path(.m[null]?)", r#"{"m":{"a":1}}"#, &[])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));

    // Built-value computed index and `getpath` with moved `key`/`parent` in jq mode (#8457 + #8611):
    // must route through `eval_owned_identity_stages` rather than `owned_identity_resolve_component`
    // (which has no `parent_of` or `prefetch`).
    for (filter, expected) in [
        (
            r#"{"x":{"a":1,"m":{"a":10,"x":99}}} | .x | .m[(.a | key)] | [., key, path]"#,
            "[10,\"a\",[\"x\",\"m\",\"a\"]]\n",
        ),
        (
            r#"{"x":{"a":1,"m":{"a":10,"x":99}}} | .x | .m[(.a | parent | key)] | [., key, path]"#,
            "[99,\"x\",[\"x\",\"m\",\"x\"]]\n",
        ),
        (
            r#"{"x":{"a":{"b":7}}} | .x | getpath([(.a | key), (.a.b | key)]) | [., key, path]"#,
            "[7,\"b\",[\"x\",\"a\",\"b\"]]\n",
        ),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, "null", &["-c"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "jq mode built-value moved path context: {filter}"
        );
    }
    Ok(())
}
