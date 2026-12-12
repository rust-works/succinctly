//! #8287: `array_to_map` inside yq's read-only context (`Context.DontAutoCreate`).
//!
//! yq defines `array_to_map` as the expression macro
//! `(.[] | select(. != null)) as $i ireduce({}; .[$i | key] = $i)`.
//! Operators that evaluate an operand through `context.ReadOnlyClone()` (`=` / `+=` / `-=` / `*=`
//! RHS, `as` source, `select`, arithmetic / `and` / `or`, `_by` keys, `any_c` / `all_c`,
//! computed indexes, and `--eval-all` `[...]`) set `Context.DontAutoCreate = true`, under which
//! `.[$i | key] = $i` refuses to create missing keys on `{}` and leaves the empty map untouched.
//! Outside a read-only context (`|=`, top-level pipe, `[...]`, `{...}`, `//`, `==`, `map`,
//! `map_values`), `array_to_map` fills the map as usual. Over an empty context
//! (`select(false) | array_to_map`), the `ireduce` emits its `{}` init.
//!
//! Every row below was captured live against Homebrew `yq v4.53.3`.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin};

const JSON_DOC: &str = "{\"a\":[1,2],\"z\":0}";
const YAML_DOC: &str = "a: [1, 2]\nz: 0\n";
const MULTI_YAML: &str = "---\na: [1, 2]\nz: 0\n---\na: [3, 4]\nz: 1\n";

fn json_rows(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &["-p=json", "-o=json", "-I0"])?;
        assert_eq!(code, 0, "`{filter}` on `{input}`");
        assert_eq!(stdout, *expected, "`{filter}` on `{input}`");
    }
    Ok(())
}

/// Core repro from #8287 and `with` / `=` / `|=` / chained-stage matrix.
#[test]
fn with_assign_array_to_map_matches_yq_8287() -> Result<()> {
    json_rows(
        JSON_DOC,
        &[
            (".a | array_to_map", "{\"0\":1,\"1\":2}\n"),
            ("with(.a; . = (array_to_map))", "{\"a\":{},\"z\":0}\n"),
            ("with(.a; . = array_to_map)", "{\"a\":{},\"z\":0}\n"),
            ("with(.a; . = (. | array_to_map))", "{\"a\":{},\"z\":0}\n"),
            ("with(.a; . = (array_to_map)) | .a", "{}\n"),
            ("with(.a; . = (array_to_map) | .)", "{\"a\":{},\"z\":0}\n"),
            (
                "with(.a; . = (array_to_map) | .k = 1)",
                "{\"a\":{\"k\":1},\"z\":0}\n",
            ),
            (
                "with(.a; . = (array_to_map | keys))",
                "{\"a\":[],\"z\":0}\n",
            ),
            (
                "with(.a; . |= (array_to_map))",
                "{\"a\":{\"0\":1,\"1\":2},\"z\":0}\n",
            ),
            (
                "with(.a; . |= array_to_map)",
                "{\"a\":{\"0\":1,\"1\":2},\"z\":0}\n",
            ),
            ("with(.a; . |= (array_to_map)) | .a", "{\"0\":1,\"1\":2}\n"),
            // Alternate lexer spellings (#6078) share the same builtin.
            ("with(.a; . = array_tomap)", "{\"a\":{},\"z\":0}\n"),
            ("with(.a; . = arrayto_map)", "{\"a\":{},\"z\":0}\n"),
            ("with(.a; . = arraytomap)", "{\"a\":{},\"z\":0}\n"),
            // Top-level assignments and updates.
            (".a = array_to_map", "{\"a\":{},\"z\":0}\n"),
            (".a = (array_to_map)", "{\"a\":{},\"z\":0}\n"),
            (".a = (.a | array_to_map)", "{\"a\":{},\"z\":0}\n"),
            (".a |= array_to_map", "{\"a\":{\"0\":1,\"1\":2},\"z\":0}\n"),
            // Control: `to_entries | from_entries` is not affected by `DontAutoCreate`.
            (
                "with(.a; . = (to_entries | from_entries))",
                "{\"a\":{\"0\":1,\"1\":2},\"z\":0}\n",
            ),
            // Empty-context re-emission (yq's `ireduce({}; ...)` emits `{}`).
            ("select(false) | array_to_map", "{}\n"),
            (
                ".a = (select(false) | array_to_map)",
                "{\"a\":{},\"z\":0}\n",
            ),
            (
                "with(.a; . = (select(false) | array_to_map))",
                "{\"a\":{},\"z\":0}\n",
            ),
            (
                "with(.a; select(false) | . = (array_to_map))",
                "{\"a\":[1,2],\"z\":0}\n",
            ),
            // Path context detaches (fresh `{}` has no key/parent and root path `[]`).
            (".a | array_to_map | key", ""),
            (".a | array_to_map | path", "[]\n"),
            (".a | array_to_map | parent", ""),
        ],
    )?;

    // Nested target inside `with`.
    json_rows(
        "{\"a\":{\"b\":[1,2]},\"z\":0}",
        &[
            (
                "with(.a; .b = array_to_map)",
                "{\"a\":{\"b\":{}},\"z\":0}\n",
            ),
            (
                "with(.a; .b |= array_to_map)",
                "{\"a\":{\"b\":{\"0\":1,\"1\":2}},\"z\":0}\n",
            ),
        ],
    )?;

    // Compound assignment RHS enters read-only context too.
    json_rows(
        "{\"a\":{},\"b\":[1,2]}",
        &[
            (".a += (.b | array_to_map)", "{\"a\":{},\"b\":[1,2]}\n"),
            (".a *= (.b | array_to_map)", "{\"a\":{},\"b\":[1,2]}\n"),
        ],
    )
}

/// Every other yq read-only context (`as`, arithmetic, `select`, `and`/`or`, computed index,
/// `any_c`/`all_c`, `_by`, `with_entries` `=`) vs non-read-only controls.
#[test]
fn array_to_map_read_only_vs_writable_contexts_8287() -> Result<()> {
    json_rows(
        "[1,2]",
        &[
            (". = array_to_map", "{}\n"),
            (". |= array_to_map", "{\"0\":1,\"1\":2}\n"),
            ("array_to_map as $m | $m", "{}\n"),
            ("array_to_map + {\"x\":1}", "{\"x\":1}\n"),
            ("array_to_map * {\"x\":1}", "{\"x\":1}\n"),
            ("select(array_to_map | length == 0)", "[1,2]\n"),
            ("select(array_to_map | length == 2)", ""),
            ("true and (array_to_map | length == 0)", "true\n"),
            ("false or (array_to_map | length == 0)", "true\n"),
            (".[array_to_map | length]", "1\n"),
            // Non-read-only controls stay filled.
            ("(array_to_map | length) == 2", "true\n"),
            ("[array_to_map]", "[{\"0\":1,\"1\":2}]\n"),
            ("{\"k\": array_to_map}", "{\"k\":{\"0\":1,\"1\":2}}\n"),
            ("array_to_map // 99", "{\"0\":1,\"1\":2}\n"),
        ],
    )?;

    json_rows(
        "[[1,2]]",
        &[
            ("all_c(array_to_map | length == 0)", "true\n"),
            ("any_c(array_to_map | length == 0)", "true\n"),
            ("map(array_to_map)", "[{\"0\":1,\"1\":2}]\n"),
        ],
    )?;

    json_rows(
        "[[1,2],[3]]",
        &[
            ("sort_by(array_to_map | length)", "[[1,2],[3]]\n"),
            ("group_by(array_to_map | length)", "[[[1,2],[3]]]\n"),
            ("unique_by(array_to_map | length)", "[[1,2]]\n"),
        ],
    )?;

    json_rows(
        "{\"a\":[1,2]}",
        &[
            (
                "with_entries(.value = (.value | array_to_map))",
                "{\"a\":{}}\n",
            ),
            (
                "with_entries(.value |= array_to_map)",
                "{\"a\":{\"0\":1,\"1\":2}}\n",
            ),
            ("map_values(array_to_map)", "{\"a\":{\"0\":1,\"1\":2}}\n"),
        ],
    )
}

/// Normal YAML, headers/comments, aliases, merge keys, multi-doc, `--eval-all`, and `-i`.
#[test]
fn yaml_multidoc_eval_all_and_inplace_8287() -> Result<()> {
    // Plain YAML and document header preservation.
    for (input, filter, expected) in [
        (YAML_DOC, "with(.a; . = (array_to_map))", "a: {}\nz: 0\n"),
        (
            YAML_DOC,
            "with(.a; . |= (array_to_map))",
            "a:\n  0: 1\n  1: 2\nz: 0\n",
        ),
        (
            "---\n# hdr\na: [1, 2]\nz: 0\n",
            "with(.a; . = (array_to_map))",
            "---\n# hdr\na: {}\nz: 0\n",
        ),
        (
            "---\n# hdr\na: [1, 2]\nz: 0\n",
            ".a | array_to_map",
            "0: 1\n1: 2\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "`{filter}`");
    }

    // Aliases and merge keys.
    for (input, filter, expected) in [
        (
            "x: &x [1, 2]\nal: *x\n",
            "with(.al; . = (array_to_map))",
            "{\"x\":[1,2],\"al\":{}}\n",
        ),
        (
            "x: &x [1, 2]\nal: *x\n",
            "with(.al; . |= (array_to_map))",
            "{\"x\":[1,2],\"al\":{\"0\":1,\"1\":2}}\n",
        ),
        (
            "base: &b\n  k: 1\n  n: null\nc: {<<: *b, m: 2}\n",
            ".c | array_to_map",
            "{\"k\":1,\"m\":2}\n",
        ),
        (
            "base: &b\n  k: 1\n  n: null\nc: {<<: *b, m: 2}\n",
            "with(.c; . = (array_to_map))",
            "{\"base\":{\"k\":1,\"n\":null},\"c\":{}}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "`{filter}`");
    }

    // Multi-doc and `--eval-all` (`ea`).
    for (args, filter, expected) in [
        (
            &["-o=json", "-I0"][..],
            "with(.a; . = (array_to_map))",
            "{\"a\":{},\"z\":0}\n{\"a\":{},\"z\":1}\n",
        ),
        (
            &["-o=json", "-I0"][..],
            "with(.a; . |= (array_to_map))",
            "{\"a\":{\"0\":1,\"1\":2},\"z\":0}\n{\"a\":{\"0\":3,\"1\":4},\"z\":1}\n",
        ),
        (
            &["--eval-all", "-o=json", "-I0"][..],
            "with(.a; . = (array_to_map))",
            "{\"a\":{},\"z\":0}\n{\"a\":{},\"z\":1}\n",
        ),
        (
            &["--eval-all", "-o=json", "-I0"][..],
            "with(.a; . |= (array_to_map))",
            "{\"a\":{\"0\":1,\"1\":2},\"z\":0}\n{\"a\":{\"0\":3,\"1\":4},\"z\":1}\n",
        ),
        (
            &["--eval-all", "-o=json", "-I0"][..],
            ".a = array_to_map",
            "{\"a\":{},\"z\":0}\n{\"a\":{},\"z\":1}\n",
        ),
        (
            &["--eval-all", "-o=json", "-I0"][..],
            ".a |= array_to_map",
            "{\"a\":{\"0\":1,\"1\":2},\"z\":0}\n{\"a\":{\"0\":3,\"1\":4},\"z\":1}\n",
        ),
        (
            &["--eval-all", "-o=json", "-I0"][..],
            "[array_to_map]",
            "[{},{}]\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, MULTI_YAML, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "`{filter}` ({args:?})"
        );
    }

    // In-place `-i` writes `{}` for `=` and the filled map for `|=`, preserving comments.
    for (filter, expected) in [
        ("with(.a; . = (array_to_map))", "# top\na: {}\nz: 0\n"),
        (
            "with(.a; . |= (array_to_map))",
            "# top\na:\n  0: 1\n  1: 2\nz: 0\n",
        ),
    ] {
        let mut tmp = NamedTempFile::new()?;
        write!(tmp, "# top\na: [1, 2]\nz: 0\n")?;
        tmp.flush()?;
        let path = tmp.path();
        let (stdout, stderr, code) = run_yq_files(filter, &[path], &["-i"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "", 0),
            "-i `{filter}`"
        );
        let after = std::fs::read_to_string(path)?;
        assert_eq!(after, expected, "-i `{filter}`");
    }

    // jq mode remains untouched: `array_to_map` stays undefined there.
    let (_stdout, code) = run_jq_stdin("array_to_map", "[1,2]", &["-c"])?;
    assert_ne!(code, 0, "array_to_map must stay undefined in jq mode");
    Ok(())
}

/// Review regression rows (#8287): string `"null"` / `!!str null` filtering, duplicate-key
/// shadowing by `null`, `del()` parentless stop, multi-doc `fresh_regardless` separator handling,
/// and owned-object / owned-scalar coverage.
#[test]
fn null_equality_duplicates_del_and_separator_edge_cases_8287() -> Result<()> {
    // String `"null"` drops via yq's `!= null` comparison; other spellings stay.
    json_rows("[1,\"null\",2]", &[("array_to_map", "{\"0\":1,\"2\":2}\n")])?;
    json_rows(
        "[1,\"Null\",\"NULL\",\"~\",\"\",2]",
        &[(
            "array_to_map",
            "{\"0\":1,\"1\":\"Null\",\"2\":\"NULL\",\"3\":\"~\",\"4\":\"\",\"5\":2}\n",
        )],
    )?;
    for (input, filter, expected) in [
        (
            "[1, !!str null, 2]\n",
            "array_to_map",
            "{\"0\":1,\"2\":2}\n",
        ),
        ("a: !!str null\nb: 1\n", "array_to_map", "{\"b\":1}\n"),
        (
            "m: [1, \"null\", 2]\n",
            "with(.m; . |= array_to_map)",
            "{\"m\":{\"0\":1,\"2\":2}}\n",
        ),
        // Duplicate mapping keys shadowed by `null` are collapsed before filtering.
        ("a: 1\na: null\n", "array_to_map", "{}\n"),
        (
            "a: 1\nb: 2\na: null\nc: 3\n",
            "array_to_map",
            "{\"b\":2,\"c\":3}\n",
        ),
        (
            "m:\n  a: 1\n  a: null\n",
            "with(.m; . |= array_to_map)",
            "{\"m\":{}}\n",
        ),
        // Non-string YAML keys stringify directly.
        (
            "1: a\ntrue: b\nnull: c\n",
            "array_to_map",
            "{\"1\":\"a\",\"true\":\"b\",\"null\":\"c\"}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "`{filter}`");
    }
    json_rows("{\"a\":1,\"a\":null}", &[("array_to_map", "{}\n")])?;

    // Owned-object and owned-scalar paths through `builtin_array_to_map`.
    json_rows(
        "{\"c\":{\"k\":1,\"n\":null,\"s\":\"null\"},\"z\":5}",
        &[
            ("with(.c; . |= array_to_map)", "{\"c\":{\"k\":1},\"z\":5}\n"),
            (
                "with(.z; . |= array_to_map)",
                "{\"c\":{\"k\":1,\"n\":null,\"s\":\"null\"},\"z\":{}}\n",
            ),
        ],
    )?;

    // `del()` treats `array_to_map` as a parentless stop (matches yq, never deletes `.a` silently
    // or raises `Invalid path expression`).
    json_rows(
        "{\"a\":1,\"e\":[]}",
        &[("del(.a, (.e[] | array_to_map))", "{\"a\":1,\"e\":[]}\n")],
    )?;
    json_rows(
        "{\"a\":1}",
        &[
            ("del(.a, (select(false) | array_to_map))", "{\"a\":1}\n"),
            ("del(array_to_map)", "{\"a\":1}\n"),
            ("del(array_to_map, .a)", "{}\n"),
            ("del(.a, array_to_map)", "{\"a\":1}\n"),
        ],
    )?;

    // Multi-doc `fresh_regardless`: `.a | sort | array_to_map` drops document separators (`---`).
    let (stdout, code) = run_yq_stdin(
        ".a | sort | array_to_map",
        "---\n# hdr\na: [1, 2]\n---\n# hdr2\na: [3, 4]\n",
        &[],
    )?;
    assert_eq!((stdout.as_str(), code), ("0: 1\n1: 2\n0: 3\n1: 4\n", 0));
    Ok(())
}
