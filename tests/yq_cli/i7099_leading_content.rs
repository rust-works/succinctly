//! #7099 (rows 1 & 2): leading content (`# c\n---\n`, bare `# h\n`, `%YAML 1.2\n---\n`) across
//! constructions round-tripping the document root and scalar-document operations. Every expected
//! output, exit status, and stderr rule was captured live from `/Users/jky/.local/bin/yq` v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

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
const NULL_DEC: &str = "# c\n---\n&a null # lc\n# fc\n";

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

#[rustfmt::skip]
const SCALAR_ENCODER_AND_COMMA_ROWS: &[Row] = &[
    // Scalar `map`, `map_values`, and `omit` chained into YAML encoders and `--unwrapScalar=false`.
    (SCALAR, &[], "map(.) | to_yaml", "# c\n---\n5\n\n"),
    (SCALAR, &["-o=json"], "map(.) | to_yaml", "\"# c\\n---\\n5\\n\"\n"),
    (SCALAR, &["-N"], "map(.) | to_yaml", "# c\n5\n\n"),
    (SCALAR, &[], "map_values(.) | to_yaml", "# c\n---\n5\n\n"),
    (SCALAR, &["-o=json"], "map_values(.) | to_yaml", "\"# c\\n---\\n5\\n\"\n"),
    (SCALAR, &["-N"], "map_values(.) | to_yaml", "# c\n5\n\n"),
    (SCALAR, &[], r#"omit(["a"]) | to_yaml"#, "# c\n---\n5\n\n"),
    (SCALAR, &["-o=json"], r#"omit(["a"]) | to_yaml"#, "\"# c\\n---\\n5\\n\"\n"),
    (SCALAR, &[], "map(.) | @yaml", "# c\n---\n5\n\n"),
    (SCALAR, &[], "map_values(.) | @yaml", "# c\n---\n5\n\n"),
    (SCALAR, &[], r#"omit(["a"]) | @yaml"#, "# c\n---\n5\n\n"),
    (SCALAR, &[], "map(.) | tostring", "5\n"),
    (SCALAR, &[], "map_values(.) | tostring", "5\n"),
    (SCALAR, &[], r#"omit(["a"]) | tostring"#, "5\n"),
    (SCALAR, &[], r#"{"s": (map_values(.) | to_yaml)}"#, "s: |\n  # c\n  ---\n  5\n"),
    (SCALAR, &[], "5 | map_values(.)", "5\n"),
    (SCALAR, &[], "5 | map(.)", "5\n"),
    ("# c\n---\n&a 5 # lc\n# fc\n", &["--unwrapScalar=false"], "map(.)", "# c\n---\n&a 5 # lc\n# fc\n"),
    ("# c\n---\n&a 5 # lc\n# fc\n", &["--unwrapScalar=false"], "map_values(.)", "# c\n---\n&a 5 # lc\n# fc\n"),
    ("# c\n---\n&a 5 # lc\n# fc\n", &["--unwrapScalar=false"], r#"omit(["a"])"#, "# c\n---\n&a 5 # lc\n# fc\n"),
    ("# c\n---\n\"hi\"\n", &["--unwrapScalar=false"], "map_values(.)", "# c\n---\n\"hi\"\n"),
    ("# c\n---\n\"hi\"\n", &["--unwrapScalar=false"], r#"omit(["a"])"#, "# c\n---\n\"hi\"\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &["-o=json"], "map_values(.) | to_yaml", "\"# c1\\n---\\n5\\n\"\n\"# c2\\n6\\n\"\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &["-o=json"], r#"omit(["a"]) | to_yaml"#, "\"# c1\\n---\\n5\\n\"\n\"# c2\\n6\\n\"\n"),
    ("# c\n---\nnull\n", &[], "map(.) | to_yaml", "# c\n---\n[]\n\n"),
    ("# c\n---\nnull\n", &["-o=json"], "map_values(.) | to_yaml", "\"# c\\n---\\n[]\\n\"\n"),
    ("# c\n---\nnull\n", &[], r#"omit(["a"]) | to_yaml"#, "# c\n---\nnull\n\n"),
    ("# c\n---\nnull\n", &["-o=json"], r#"omit(["a"]) | to_yaml"#, "\"# c\\n---\\nnull\\n\"\n"),
    // Comma streams keep leading content on each qualifying branch.
    (SCALAR, &[], "map(.), 1", "# c\n---\n5\n1\n"),
    (SCALAR, &[], "1, map(.)", "1\n# c\n---\n5\n"),
    (SCALAR, &[], "map(.), map(.)", "# c\n---\n5\n# c\n---\n5\n"),
    (SCALAR, &[], "map_values(.), 1", "# c\n---\n5\n1\n"),
    (SCALAR, &[], "1, map_values(.)", "1\n# c\n---\n5\n"),
    (SCALAR, &[], r#"omit(["a"]), 1"#, "# c\n---\n5\n1\n"),
    (SCALAR, &[], r#"1, omit(["a"])"#, "1\n# c\n---\n5\n"),
    (SCALAR, &[], r#"({"x": .} | .x), 1"#, "# c\n---\n5\n1\n"),
    (SCALAR, &[], r#"1, ({"x": .} | .x)"#, "1\n# c\n---\n5\n"),
    (SCALAR, &[], r#"({"x": .} | .x), ({"x": .} | .x)"#, "# c\n---\n5\n# c\n---\n5\n"),
    ("---\nnull\n", &[], "map(.), 1", "---\n[]\n1\n"),
    ("---\nnull\n", &[], "1, map(.)", "1\n---\n[]\n"),
    ("---\nnull\n", &["-N"], "map(.), 1", "[]\n1\n"),
    ("---\nnull\n", &[], "map(.), map(.)", "---\n[]\n---\n[]\n"),
    ("# c\n---\nnull\n", &[], "map(.), 1", "# c\n---\n[]\n1\n"),
    ("# c\n---\nnull\n", &[], "1, map(.)", "1\n# c\n---\n[]\n"),
    ("# c\n---\nnull\n", &[], "map(.), map(.)", "# c\n---\n[]\n# c\n---\n[]\n"),
    ("# c\n---\nnull\n", &["-C"], "map(.), 1", "\x1b[90m# c\n\x1b[0m---\n[]\n1\n"),
    ("# c\n---\nnull\n", &[], "map_values(.), 1", "# c\n---\n[]\n1\n"),
    ("# c\n---\nnull\n", &[], r#"omit(["a"]), 1"#, "# c\n---\nnull\n1\n"),
    (MAP, &[], "to_entries, 1", "# c\n---\n- key: a\n  value: 1\n- key: b\n  value: 2\n1\n"),
    (MAP, &[], "1, to_entries", "1\n# c\n---\n- key: a\n  value: 1\n- key: b\n  value: 2\n"),
    (MAP, &[], "map_values(.), 1", "# c\n---\na: 1\nb: 2\n1\n"),
    (MAP, &[], "1, map_values(.)", "1\n# c\n---\na: 1\nb: 2\n"),
    (MAP, &[], r#"omit(["a"]), 1"#, "# c\n---\nb: 2\n1\n"),
    (MAP, &[], r#"1, omit(["a"])"#, "1\n# c\n---\nb: 2\n"),
    ("# c\n---\n- 1\n- 2\n", &[], "map(.), 1", "- 1\n- 2\n1\n"),
    ("# c\n---\n- 1\n- 2\n", &[], "map_values(.), 1", "# c\n---\n- 1\n- 2\n1\n"),
    ("# c\n---\n- 1\n- 2\n", &[], "omit([0]), 1", "# c\n---\n- 2\n1\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &[], "map(.), 1", "# c1\n---\n5\n1\n---\n6\n---\n1\n"),
];

#[rustfmt::skip]
const NULL_MAP_AND_EMPTY_OMIT_ROWS: &[Row] = &[
    // Null documents preserve anchor, line comment, foot comment, and head/preamble on `[]`.
    (NULL_DEC, &[], "map(.)", "# c\n---\n&a [] # lc\n# fc\n"),
    (NULL_DEC, &[], "map(. + 1)", "# c\n---\n&a [] # lc\n# fc\n"),
    (NULL_DEC, &[], "map_values(.)", "# c\n---\n&a [] # lc\n# fc\n"),
    (NULL_DEC, &["-N"], "map(.)", "# c\n&a [] # lc\n# fc\n"),
    (NULL_DEC, &["-P"], "map(.)", "# c\n---\n&a [] # lc\n# fc\n"),
    (NULL_DEC, &["-o=json"], "map(.)", "[]\n"),
    (NULL_DEC, &[], "map(.) | to_yaml", "# c\n---\n&a [] # lc\n# fc\n\n"),
    (NULL_DEC, &["-o=json"], "map(.) | to_yaml", "\"# c\\n---\\n&a [] # lc\\n# fc\\n\"\n"),
    (NULL_DEC, &["-N"], "map(.) | to_yaml", "# c\n&a [] # lc\n# fc\n\n"),
    (NULL_DEC, &[], "map_values(.) | to_yaml", "# c\n---\n&a [] # lc\n# fc\n\n"),
    (NULL_DEC, &[], "map(.) | tostring", "# c\n---\n&a [] # lc\n# fc\n"),
    (NULL_DEC, &[], "map(.), 1", "# c\n---\n&a [] # lc\n# fc\n1\n"),
    (NULL_DEC, &[], "1, map(.)", "1\n# c\n---\n&a [] # lc\n# fc\n"),
    ("# c\n---\n# inner\n&a null # lc\n# fc\n", &[], "map(.)", "# c\n---\n# inner\n&a [] # lc\n# fc\n"),
    ("&a null # lc\n", &[], "map(.)", "&a [] # lc\n"),
    ("&a ~\n", &[], "map(.)", "&a []\n"),
    ("null # lc\n", &[], "map(.)", "[] # lc\n"),
    ("null\n# fc\n", &[], "map(.)", "[]\n# fc\n"),
    ("!!null null # lc\n# fc\n", &[], "map(.)", "[] # lc\n# fc\n"),
    ("&a !!null 5 # lc\n# fc\n", &[], "map(.)", "&a [] # lc\n# fc\n"),
    ("# c\n---\n&a !!null 5 # lc\n# fc\n", &[], "map_values(.)", "# c\n---\n&a [] # lc\n# fc\n"),
    ("&a !<tag:yaml.org,2002:null> 5 # lc\n# fc\n", &[], "map(.)", "&a [] # lc\n# fc\n"),
    ("!!str null # lc\n# fc\n", &[], "map(.)", "null\n"),
    ("# c\n---\n!!str null # lc\n# fc\n", &[], "map(.)", "# c\n---\nnull\n"),
    ("# c1\n---\n1\n---\n# c2\n&a null # lc\n# fc\n", &[], "map(.)", "# c1\n---\n1\n---\n# c2\n&a [] # lc\n# fc\n"),
    ("# c1\n---\n1\n---\n&a null # lc\n", &[], "map(.)", "# c1\n---\n1\n---\n&a [] # lc\n"),
    ("\u{feff}# h\n&a null # lc\n# fc\n", &[], "map(.)", "# h\n&a [] # lc\n# fc\n"),
    (NULL_DEC, &[], r#"omit(["a"])"#, "# c\n---\nnull\n"),
    (NULL_DEC, &["--unwrapScalar=false"], r#"omit(["a"])"#, NULL_DEC),
    // Empty input / `-n` `omit` emits an empty line in YAML and `null` in JSON.
    ("", &[], r#"omit(["a"])"#, "\n"),
    ("\n", &[], r#"omit(["a"])"#, "\n"),
    ("", &["-n"], r#"omit(["a"])"#, "\n"),
    ("", &["-o=json"], r#"omit(["a"])"#, "null\n"),
    ("", &["-n", "-o=json"], r#"omit(["a"])"#, "null\n"),
    ("", &[], r#"omit(["a"]) | to_yaml"#, "\n\n"),
    ("", &["-o=json"], r#"omit(["a"]) | to_yaml"#, "\"\\n\"\n"),
    ("", &["-n"], r#"omit(["a"]) | to_yaml"#, "\n\n"),
    ("", &["-n", "-o=json"], r#"omit(["a"]) | to_yaml"#, "\"\\n\"\n"),
    ("", &[], "omit(1)", "\n"),
];

#[rustfmt::skip]
const FRONT_MATTER_ROWS: &[Row] = &[
    ("5\n", &["--front-matter=process"], "map(.)", "[]\n5\n"),
    ("5\n", &["--front-matter=process"], "map(. + 1)", "[]\n5\n"),
    ("5\n", &["--front-matter=process"], "map_values(.)", "[]\n5\n"),
    ("5\n", &["--front-matter=process"], r#"omit(["a"])"#, "\n5\n"),
    ("5", &["--front-matter=process"], "map(.)", "[]\n5"),
    ("5\n", &["--front-matter=extract"], "map(.)", "[]\n"),
    ("\u{feff}# c\n---\na: 1\n---\nbody\n", &["--front-matter=process"], "map(.)", "[]\n---\na: 1\n---\nbody\n"),
    ("\u{feff}# c\n---\na: 1\n---\nbody\n", &["--front-matter=process"], "map(. + 1)", "[]\n---\na: 1\n---\nbody\n"),
    ("\u{feff}# c\n---\na: 1\n---\nbody\n", &["--front-matter=process"], "map_values(.)", "[]\n---\na: 1\n---\nbody\n"),
    ("\u{feff}# c\n---\na: 1\n---\nbody\n", &["--front-matter=process"], r#"omit(["a"])"#, "\n---\na: 1\n---\nbody\n"),
    ("\u{feff}# c\n5\n", &["--front-matter=process"], "map(.)", "[]\n5\n"),
    ("\u{feff}---\n# c\n5\n---\nbody\n", &["--front-matter=process"], "map(.)", "5\n---\nbody\n"),
    ("\u{feff}# c\nnull\n", &["--front-matter=process"], "map(.)", "# c\n[]\n"),
];

#[test]
fn scalar_encoders_and_comma_streams_keep_leading_content_7099() -> Result<()> {
    check(SCALAR_ENCODER_AND_COMMA_ROWS)
}

#[test]
fn null_map_decorations_and_empty_omit_match_yq_7099() -> Result<()> {
    check(NULL_MAP_AND_EMPTY_OMIT_ROWS)?;
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(r#"omit(1, error("boom"))"#, "", &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: boom\n", 1)
    );
    // `--jq-extensions` control signals inside `omit(...)` keys on a scalar propagate rather than
    // being swallowed.
    let (stdout, code) = run_yq_stdin("label $x | omit(1, break $x)", "5\n", &["--jq-extensions"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    let (stdout, code) = run_yq_stdin("omit(1, halt)", "5\n", &["--jq-extensions"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    Ok(())
}

#[rustfmt::skip]
const CONSTRUCTION_LEADING_FINAL_ROWS: &[Row] = &[
    // Case 1: Non-first object entries drop document-root leading content and unflow mappings.
    (MAP, &[], r#"{"a": 1, "x": .} | .x"#, "a: 1\nb: 2\n"),
    (MAP, &[], r#"{"a": 1, "b": {"c": 1, "d": {"x": .}}} | .b | .d | .x"#, "a: 1\nb: 2\n"),
    (MAP, &[], r#"{"a": 1, "b": ({"x": .} | .x)} | .b"#, "a: 1\nb: 2\n"),
    (MAP, &[], r#"[{"a": 1, "x": .}] | .[0].x"#, "a: 1\nb: 2\n"),
    (MAP, &[], r#"{"a": 1, "x": .} | .x | select(true)"#, "a: 1\nb: 2\n"),
    (MAP, &[], r#"{"a": 1, "b": {"c": {"x": .}}} | select(true) | .b | select(true) | .c.x"#, "a: 1\nb: 2\n"),
    (MAP, &[], r#"{"a": 1, "b": {"x": .}} | to_entries | .[1].value | .x"#, "a: 1\nb: 2\n"),
    (MAP, &[], r#"{"a": 1, "b": ([1] | tostring)} | select(true) | .b"#, "- 1\n"),
    (MAP, &[], r#"{"a": 1, "b": [.]} | select(true) | .b[0]"#, MAP),
    (MAP, &[], r#"{"a": .a, "b": [1]} | .b"#, "- 1\n"),
    (DIR, &[], r#"{"a": 1, "x": .} | .x"#, "a: 1\n"),
    ("# c\n---\n- 1\n- 2\n", &[], r#"{"a": 1, "x": .} | .x"#, "- 1\n- 2\n"),
    ("# c\n---\n- 1\n- 2\n", &[], r#"{"a": 1, "x": .} | .x + [3]"#, "- 1\n- 2\n- 3\n"),
    ("# c\n---\n- 1\n- 2\n", &[], r#"{"a": 1, "b": ({"x": .} | .x)} | .b"#, "- 1\n- 2\n"),
    ("# c\n---\n- 1\n- 2\n", &[], r#"{"a": 1, "b": {"x": ({"y": .} | .y)}} | .b.x"#, "- 1\n- 2\n"),
    ("# c\n---\n{a: 1} # lc\n", &[], r#"{"a": 1, "x": .} | .x"#, "a: 1\n"),
    ("# c\n---\n{a: 1} # lc\n", &[], r#"{"x": ., "a": 1} | .x"#, "# c\n---\n{a: 1} # lc\n"),
    ("# c\n---\n[1, 2] # lc\n", &[], r#"{"a": 1, "x": .} | .x"#, "[1, 2] # lc\n"),
    ("# c\n---\na: 1 # inline\nb: \"2\"\n# foot\n", &[], r#"{"a": 1, "x": .} | .x"#, "a: 1 # inline\nb: \"2\"\n# foot\n"),
    ("\u{feff}# h\na: 1\n", &[], r#"{"a": 1, "x": .} | .x"#, "# h\na: 1\n"),
    // Case 2: Shadowed first key keeps document-leading content on scalar and container roots.
    (SCALAR, &[], r#"{"x": ., "x": 1} | .x"#, "# c\n---\n1\n"),
    (SCALAR, &[], r#"{"a": 1, "x": ., "x": 2} | .x"#, "2\n"),
    (SCALAR, &[], r#"[{"x": ., "x": 1}] | .[0].x"#, "# c\n---\n1\n"),
    ("# h\n5\n", &[], r#"{"x": ., "x": 1} | .x"#, "# h\n1\n"),
    (SCALAR, &["-N"], r#"{"x": ., "x": 1} | .x | to_yaml"#, "# c\n1\n\n"),
    (SCALAR, &[], r#"{"x": ., "x": "a: b"} | .x | to_yaml"#, "# c\n---\na: b\n\n"),
    (SCALAR, &["-o=json"], r#"{"x": ., "x": "a\nb"} | .x | to_yaml(4)"#, "\"# c\\n---\\n|-\\n    a\\n    b\\n\"\n"),
    (SCALAR, &[], r#"{"x": ., "x": ""} | .x | to_yaml"#, "# c\n---\n\n"),
    ("5\n", &[], r#"{"x": ., "x": ""} | .x | to_yaml"#, "\n\n"),
    (SCALAR, &[], r#"{"x": ., "x": 1} | .x | tostring"#, "1\n"),
    (MAP, &[], r#"{"x": ., "x": {"z": 2}} | .x | to_yaml"#, "# c\n---\na: 1\nb: 2\nz: 2\n\n"),
    (MAP, &[], r#"{"x": ., "x": {"z": 2}} | .x | tostring"#, "# c\n---\na: 1\nb: 2\nz: 2\n"),
    ("# c1\n---\na: 1\n---\n# c2\nb: 2\n", &["-o=json"], r#"{"x": ., "x": 1} | .x | to_yaml"#, "\"# c1\\n---\\n1\\n\"\n\"1\\n\"\n"),
    ("# c1\n---\na: 1\n---\n# c2\nb: 2\n", &[], r#"{"x": ., "x": {"z": 2}} | .x"#, "# c1\n---\na: 1\nz: 2\n---\n# c2\nb: 2\nz: 2\n"),
    ("# c1\n---\na: 1\n---\n# c2\nb: 2\n", &[], r#"{"x": ., "x": {"z": 2}} | .x | to_yaml"#, "# c1\n---\na: 1\nz: 2\n\n---\n# c2\nb: 2\nz: 2\n\n"),
    ("# c1\n---\na: 1\n---\n# c2\n- 2\n", &[], r#"{"x": ., "x": {"z": 2}} | .x"#, "# c1\n---\na: 1\nz: 2\n---\nz: 2\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &[], r#"{"x": ., "x": 1} | .x"#, "# c1\n---\n1\n---\n1\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &["--unwrapScalar=false"], r#"{"x": ., "x": 1} | .x"#, "# c1\n---\n1\n---\n# c2\n1\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &[], r#"{"x": ., "x": 1} | .x | to_yaml"#, "# c1\n---\n1\n\n---\n1\n\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &["-o=json"], r#"{"x": ., "x": 1} | .x | to_yaml"#, "\"# c1\\n---\\n1\\n\"\n\"# c2\\n1\\n\"\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &["--unwrapScalar=false"], r#"{"x": ., "x": 1} | .x | to_yaml"#, "|\n  # c1\n  ---\n  1\n---\n|\n  # c2\n  1\n"),
    ("\u{feff}# c\n---\n5\n", &[], r#"{"x": ., "x": 1} | .x"#, "1\n"),
    // Case 3: Scalar-root constructions chained into YAML encoders (`to_yaml`, `@yaml`, `tostring`).
    (SCALAR, &[], r#"{"x": .} | .x | to_yaml"#, "# c\n---\n5\n\n"),
    (SCALAR, &[], r#"{"x": .} | .x | tostring"#, "5\n"),
    (SCALAR, &["-N"], r#"{"x": .} | .x | to_yaml"#, "# c\n5\n\n"),
    (SCALAR, &[], "[.] | .[0] | to_yaml", "# c\n---\n5\n\n"),
    (SCALAR, &[], "[., .] | .[1] | to_yaml", "null\n\n"),
    (SCALAR, &[], "[1, .] | .[1] | to_yaml", "# c\n---\n5\n\n"),
    (SCALAR, &[], r#"[{"a": .}] | .[0].a | to_yaml"#, "# c\n---\n5\n\n"),
    (SCALAR, &[], r#"{"a": 1, "b": [.]} | .b[0] | to_yaml"#, "# c\n---\n5\n\n"),
    (SCALAR, &[], r#"{"a": 1, "x": .} | .x | to_yaml"#, "5\n\n"),
    (SCALAR, &[], r#"{"s": ({"x": .} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  5\n"),
    (SCALAR, &["-o=json"], r#"{"x": (. + 1)} | .x"#, "6\n"),
    ("# c\n---\n&a 5 # lc\n# fc\n", &["--unwrapScalar=false"], r#"{"x": .} | .x"#, "# c\n---\n&a 5 # lc\n# fc\n"),
    ("# c\n---\n&a 5 # lc\n# fc\n", &["-o=json"], r#"{"x": .} | .x | to_yaml"#, "\"# c\\n---\\n&a 5 # lc\\n# fc\\n\"\n"),
    ("\u{feff}# c\n---\n5\n", &[], r#"{"x": .} | .x | to_yaml"#, "5\n\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &["-o=json"], r#"{"x": .} | .x | to_yaml"#, "\"# c1\\n---\\n5\\n\"\n\"# c2\\n6\\n\"\n"),
    ("# c1\n---\n5\n---\n# c2\n6\n", &[], r#"[{"x": .}] | .[0].x | document_index"#, "0\n0\n"),
];

#[test]
fn non_first_entries_shadowed_keys_and_scalar_encoders_match_yq_7099() -> Result<()> {
    check(CONSTRUCTION_LEADING_FINAL_ROWS)
}

#[test]
fn front_matter_synthesized_empty_and_bom_match_yq_7099() -> Result<()> {
    check(FRONT_MATTER_ROWS)?;
    for (doc, filter, expected) in [
        ("5\n", "map(.)", "[]\n5\n"),
        ("5\n", r#"omit(["a"])"#, "\n5\n"),
        ("5\n", "filename", "\n5\n"),
        (
            "\u{feff}# c\n---\na: 1\n---\nbody\n",
            "map(.)",
            "[]\n---\na: 1\n---\nbody\n",
        ),
        (
            "\u{feff}# c\n---\na: 1\n---\nbody\n",
            r#"omit(["a"])"#,
            "\n---\na: 1\n---\nbody\n",
        ),
        (
            "\u{feff}# c\n---\na: 1\n---\nbody\n",
            "filename",
            "\n---\na: 1\n---\nbody\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(doc.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (stdout, code) = run_yq_file(filter, path, &["--front-matter=process"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} over {doc:?}"
        );
    }
    for (doc, filter, expected) in [
        ("5\n", "filename", "\n5\n"),
        (
            "\u{feff}# c\n---\na: 1\n---\nbody\n",
            "map(.)",
            "[]\n---\na: 1\n---\nbody\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(doc.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (stdout, code) = run_yq_file(filter, path, &["-i", "--front-matter=process"])?;
        assert_eq!((stdout.as_str(), code), ("", 0), "-i {filter} over {doc:?}");
        assert_eq!(std::fs::read_to_string(file.path())?, expected);
    }
    Ok(())
}
