//! #7099 (rows 1 & 2): leading content (`# c\n---\n`, bare `# h\n`, `%YAML 1.2\n---\n`) across
//! constructions round-tripping the document root and scalar-document operations. Every expected
//! output, exit status, and stderr rule was captured live from `/Users/jky/.local/bin/yq` v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(input, flags, filter, expected stdout)`.
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const MAP: &str = "# c\n---\na: 1\nb: 2\n";
const BARE: &str = "# h\na: 1\n";
const DIR: &str = "%YAML 1.2\n---\na: 1\n";
const SCALAR: &str = "# c\n---\n5\n";

#[rustfmt::skip]
const CONSTRUCTION_ROWS: &[Row] = &[
    // Mapping document with comment + explicit marker.
    (MAP, &[], r#"{"x": .} | .x"#, MAP),
    (MAP, &[], "[., .] | .[0]", MAP),
    (MAP, &[], "[., .] | .[1]", "null\n"),
    (MAP, &[], "[.] | .[0]", MAP),
    (MAP, &[], ". as $x | $x", MAP),
    (MAP, &[], r#"{"x": .a} | .x"#, "1\n"),
    (MAP, &[], "[.]", "- a: 1\n  b: 2\n"),
    (MAP, &[], r#"{"x": .}"#, "x:\n  a: 1\n  b: 2\n"),
    (MAP, &["-N"], r#"{"x": .} | .x"#, "# c\na: 1\nb: 2\n"),
    (MAP, &["-N"], "[., .] | .[0]", "# c\na: 1\nb: 2\n"),
    (MAP, &["-N"], ". as $x | $x", "# c\na: 1\nb: 2\n"),
    (MAP, &["-P"], r#"{"x": .} | .x"#, MAP),
    (MAP, &["-C"], r#"{"x": .} | .x"#, "\x1b[90m# c\n\x1b[0m---\n\x1b[36ma\x1b[0m:\x1b[95m 1\x1b[0m\n\x1b[95m\x1b[0m\x1b[36mb\x1b[0m:\x1b[95m 2\x1b[0m\n"),
    (MAP, &["-o=json"], r#"{"x": .} | .x"#, "{\n  \"a\": 1,\n  \"b\": 2\n}\n"),
    // Bare header without `---` (must survive root round-trips, never wrapped/non-root results).
    (BARE, &[], r#"{"x": .} | .x"#, BARE),
    (BARE, &[], "[., .] | .[0]", BARE),
    (BARE, &[], "[.] | .[0]", BARE),
    (BARE, &[], ". as $x | $x", BARE),
    (BARE, &[], r#"[{"x": .}] | .[0].x"#, BARE),
    (BARE, &[], r#"[{"x": .}] | .[0]"#, "x:\n  a: 1\n"),
    (BARE, &[], "[.]", "- a: 1\n"),
    (BARE, &[], r#"{"x": .}"#, "x:\n  a: 1\n"),
    (BARE, &["-C"], r#"{"x": .} | .x"#, "\x1b[90m# h\n\x1b[0m\x1b[36ma\x1b[0m:\x1b[95m 1\x1b[0m\n"),
    // `%YAML 1.2` directive, BOM, and multi-document inputs.
    (DIR, &[], r#"{"x": .} | .x"#, DIR),
    (DIR, &[], "[., .] | .[0]", DIR),
    (DIR, &[], "[.] | .[0]", DIR),
    (DIR, &[], ". as $x | $x", DIR),
    (DIR, &[], r#"{"x": .a} | .x"#, "1\n"),
    (DIR, &[], "[.]", "- a: 1\n"),
    ("%YAML 1.2\n# c\na: 1\n", &[], r#"{"x": .} | .x"#, "%YAML 1.2\n# c\na: 1\n"),
    ("# a\n%YAML 1.2\na: 1\n", &[], r#"{"x": .} | .x"#, "# a\n%YAML 1.2\na: 1\n"),
    ("%YAML 1.2\n# c\na: 1\n", &[], r#"{"x": .} | .x | to_yaml"#, "%YAML 1.2\n# c\na: 1\n\n"),
    ("# h\n- 1\n- 2\n", &[], r#"{"x": .} | .x"#, "# h\n- 1\n- 2\n"),
    ("\u{feff}# h\na: 1\n", &[], r#"{"x": .} | .x"#, "# h\na: 1\n"),
    ("# c1\n---\na: 1\n---\n# c2\n---\nb: 2\n", &[], r#"{"x": .} | .x"#, "# c1\n---\na: 1\n---\n\n---\nb: 2\n"),
    ("# c1\n---\na: 1\n---\n# c2\n---\nb: 2\n", &[], "[.] | .[0]", "# c1\n---\na: 1\n\nb: 2\n"),
    ("# c1\n---\na: 1\n---\n# c2\nb: 2\n", &[], r#"{"x": .} | .x"#, "# c1\n---\na: 1\n---\n# c2\nb: 2\n"),
    ("# c1\n---\na: 1\n---\n# c2\nb: 2\n", &[], "[.] | .[0]", "# c1\n---\na: 1\n# c2\nb: 2\n"),
    // Container YAML encoders (`to_yaml`, `@yaml`, `tostring`) emit preamble and respect `-N`.
    (MAP, &[], r#"{"x": .} | .x | to_yaml"#, "# c\n---\na: 1\nb: 2\n\n"),
    (MAP, &["-o=json"], r#"{"x": .} | .x | to_yaml"#, "\"# c\\n---\\na: 1\\nb: 2\\n\"\n"),
    (MAP, &["-N"], r#"{"x": .} | .x | to_yaml"#, "# c\na: 1\nb: 2\n\n"),
    (MAP, &["-N", "-o=json"], r#"{"x": .} | .x | to_yaml"#, "\"# c\\na: 1\\nb: 2\\n\"\n"),
    (MAP, &[], r#"{"x": .} | .x | tostring"#, MAP),
    (MAP, &[], r#"{"s": ({"x": .} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  a: 1\n  b: 2\n"),
    (MAP, &[], "to_entries | to_yaml", "# c\n---\n- key: a\n  value: 1\n- key: b\n  value: 2\n\n"),
    ("# c\n---\n- 1\n- 2\n", &[], "map(.) | to_yaml", "- 1\n- 2\n\n"),
    ("# c\n---\n[]\n", &[], "map(.) | to_yaml", "# c\n---\n[]\n\n"),
    ("# c\n---\n- 1\n- 2\n", &[], "sort | to_yaml", "# c\n---\n- 1\n- 2\n\n"),
];

#[rustfmt::skip]
const SCALAR_CONSTRUCTION_ROWS: &[Row] = &[
    (SCALAR, &[], r#"{"x": .} | .x"#, SCALAR),
    (SCALAR, &[], r#"{"x": ., "y": 1} | .x"#, SCALAR),
    (SCALAR, &[], "[., .] | .[0]", SCALAR),
    (SCALAR, &[], "[., .] | .[1]", "null\n"),
    (SCALAR, &[], "[.] | .[0]", SCALAR),
    (SCALAR, &[], ". as $x | $x", SCALAR),
    (SCALAR, &[], r#"[{"a": .}] | .[0].a"#, SCALAR),
    (SCALAR, &[], r#"(. | {"x": .} | .x)"#, SCALAR),
    (SCALAR, &["-N"], r#"{"x": .} | .x"#, "# c\n5\n"),
    (SCALAR, &["-P"], r#"{"x": .} | .x"#, SCALAR),
    (SCALAR, &["-C"], r#"{"x": .} | .x"#, "\x1b[90m# c\n\x1b[0m---\n5\n"),
    (SCALAR, &["-o=json"], r#"{"x": .} | .x"#, "5\n"),
    (SCALAR, &[], "[.]", "- 5\n"),
    (SCALAR, &[], r#"{"x": .}"#, "x: 5\n"),
    // Soundness: non-first entry, shadowed key, and empty containers do not inherit preamble.
    (SCALAR, &[], r#"{"a": 1, "x": .} | .x"#, "5\n"),
    (SCALAR, &[], r#"{"x": 1, "x": .} | .x"#, "5\n"),
    (SCALAR, &[], "{} | .x", "null\n"),
    (SCALAR, &[], "[] | .[0]", "null\n"),
    ("# c\n---\n5 # line\n", &[], r#"{"x": .} | .x"#, SCALAR),
    ("# c\n---\nnull\n", &[], r#"{"x": .} | .x"#, "# c\n---\nnull\n"),
    ("# h\n5\n", &[], r#"{"x": .} | .x"#, "# h\n5\n"),
    ("%YAML 1.2\n---\n5\n", &[], r#"{"x": .} | .x"#, "%YAML 1.2\n---\n5\n"),
    ("\u{feff}# h\n5\n", &[], r#"{"x": .} | .x"#, "5\n"),
];

#[rustfmt::skip]
const SCALAR_OP_ROWS: &[Row] = &[
    (SCALAR, &[], "map_values(.)", SCALAR),
    (SCALAR, &[], r#"omit(["a"])"#, SCALAR),
    (SCALAR, &[], "@yaml", "# c\n---\n5\n\n"),
    (SCALAR, &[], "to_yaml", "# c\n---\n5\n\n"),
    (SCALAR, &["-o=json"], "@yaml", "\"# c\\n---\\n5\\n\"\n"),
    (SCALAR, &["-o=json"], "to_yaml", "\"# c\\n---\\n5\\n\"\n"),
    (SCALAR, &["-N"], "@yaml", "# c\n5\n\n"),
    (SCALAR, &["-N", "-o=json"], "@yaml", "\"# c\\n5\\n\"\n"),
    (SCALAR, &["-P"], "@yaml", "# c\n---\n5\n\n"),
    (SCALAR, &["-C"], "@yaml", "# c\n---\n5\n\n"),
    (SCALAR, &[], "del(.missing)", SCALAR),
    (SCALAR, &["-N"], "del(.missing)", "# c\n5\n"),
    (SCALAR, &["-P"], "del(.missing)", SCALAR),
    (SCALAR, &["-C"], "del(.missing)", "\x1b[90m# c\n\x1b[0m---\n5\n"),
    (SCALAR, &[], ". | select(true)", SCALAR),
    (SCALAR, &["-N"], ". | select(true)", "# c\n5\n"),
    (SCALAR, &["-P"], ". | select(true)", SCALAR),
    (SCALAR, &["-C"], ". | select(true)", "\x1b[90m# c\n\x1b[0m---\n5\n"),
    // String, bool, null, bare header, `%YAML` directive, and line comment.
    ("# c\n---\n\"hi\"\n", &[], "map_values(.)", "# c\n---\nhi\n"),
    ("# c\n---\n\"hi\"\n", &[], r#"omit(["a"])"#, "# c\n---\nhi\n"),
    ("# c\n---\n\"hi\"\n", &[], "@yaml", "# c\n---\nhi\n\n"),
    ("# c\n---\n\"hi\"\n", &["-o=json"], "@yaml", "\"# c\\n---\\n\\\"hi\\\"\\n\"\n"),
    ("# c\n---\ntrue\n", &[], "map_values(.)", "# c\n---\ntrue\n"),
    ("# c\n---\ntrue\n", &[], r#"omit(["a"])"#, "# c\n---\ntrue\n"),
    ("# c\n---\ntrue\n", &[], "@yaml", "# c\n---\ntrue\n\n"),
    ("# c\n---\ntrue\n", &["-o=json"], "@yaml", "\"# c\\n---\\ntrue\\n\"\n"),
    ("# c\n---\nnull\n", &[], "map_values(.)", "# c\n---\n[]\n"),
    ("# c\n---\nnull\n", &[], r#"omit(["a"])"#, "# c\n---\nnull\n"),
    ("# c\n---\nnull\n", &[], "@yaml", "# c\n---\nnull\n\n"),
    ("# c\n---\nnull\n", &["-o=json"], "@yaml", "\"# c\\n---\\nnull\\n\"\n"),
    ("# c\n---\nnull\n", &[], "del(.missing)", "# c\n---\nnull\n"),
    ("# c\n---\nnull\n", &[], ". | select(true)", "# c\n---\nnull\n"),
    ("# h\n5\n", &[], "map_values(.)", "# h\n5\n"),
    ("# h\n5\n", &[], "@yaml", "# h\n5\n\n"),
    ("# h\n5\n", &["-o=json"], "@yaml", "\"# h\\n5\\n\"\n"),
    ("%YAML 1.2\n---\n5\n", &[], "map_values(.)", "%YAML 1.2\n---\n5\n"),
    ("%YAML 1.2\n---\n5\n", &[], "@yaml", "%YAML 1.2\n---\n5\n\n"),
    ("%YAML 1.2\n---\n5\n", &["-o=json"], "@yaml", "\"%YAML 1.2\\n---\\n5\\n\"\n"),
    ("# c\n---\n5 # lc\n", &[], "@yaml", "# c\n---\n5\n\n"),
    ("# c\n---\n5 # lc\n", &["-o=json"], "@yaml", "\"# c\\n---\\n5 # lc\\n\"\n"),
    // Non-root scalar must never inherit document preamble.
    ("# c\n---\na: 5\n", &[], ".a | map_values(.)", "5\n"),
    ("# c\n---\na: 5\n", &[], ".a | @yaml", "5\n\n"),
    ("# c\n---\na: 5\n", &[], ".a | to_yaml", "5\n\n"),
    ("# c\n---\na: 5\n", &[], r#".a | omit(["x"])"#, "5\n"),
    // Multi-document scalar inputs: doc 1 preamble never leaks onto doc 2.
    ("# c1\n---\n5\n---\n# c2\n6\n", &[], "map_values(.)", "# c1\n---\n5\n---\n6\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &[], r#"omit(["a"])"#, "# c1\n---\n5\n---\n6\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &[], "@yaml", "# c1\n---\n5\n\n6\n\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &["-o=json"], "@yaml", "\"# c1\\n---\\n5\\n\"\n\"# c2\\n6\\n\"\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &[], "del(.missing)", "# c1\n---\n5\n---\n6\n"),
    // `null` yields empty output for `to_entries`/`with_entries(.)`.
    ("# c\n---\nnull\n", &[], "to_entries", ""),
    ("# c\n---\nnull\n", &[], "with_entries(.)", ""),
];

fn check(rows: &[Row]) -> Result<()> {
    let mut wrong = Vec::new();
    for &(doc, flags, filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        if (stdout.as_str(), code) != (expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter:?} over {doc:?}: got {stdout:?} (exit {code}), want {expected:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn constructions_round_tripping_document_root_keep_leading_content_7099() -> Result<()> {
    check(CONSTRUCTION_ROWS)
}

#[test]
fn scalar_root_round_tripping_constructions_keep_leading_content_7099() -> Result<()> {
    check(SCALAR_CONSTRUCTION_ROWS)
}

#[test]
fn scalar_document_operations_and_encoders_keep_leading_content_7099() -> Result<()> {
    check(SCALAR_OP_ROWS)?;
    for doc in [
        SCALAR,
        "# c\n---\n\"hi\"\n",
        "# c\n---\ntrue\n",
        "# c\n---\nnull\n",
    ] {
        let (_, code) = run_yq_stdin(r#"pick(["a"])"#, doc, &[])?;
        assert_eq!(code, 1, "pick on {doc:?}");
    }
    for filter in ["to_entries", "with_entries(.)"] {
        let (_, code) = run_yq_stdin(filter, SCALAR, &[])?;
        assert_eq!(code, 1, "{filter} on scalar");
    }
    Ok(())
}
