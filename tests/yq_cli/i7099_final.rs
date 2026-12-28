//! #7099 (final slice): nested shadowed first-key constructions piped into `to_yaml`/`@yaml`/
//! `tostring` and related root-construction shapes, verified live against yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const SCALAR: &str = "# c\n---\n5\n";
const MAP: &str = "# c\n---\na: 1\nb: 2\n";
const MULTI_SCALAR: &str = "# c1\n---\n5\n---\n# c2\n6\n";
const MULTI_MAP: &str = "# c1\n---\na: 1\n---\n# c2\nb: 2\n";

#[rustfmt::skip]
const NESTED_SHADOWED_ROWS: &[Row] = &[
    // Nested shadowed first key into `to_yaml` / `@yaml` / `to_yaml(N)` across root shapes.
    (SCALAR, &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    (SCALAR, &[], r#"{"s": ({"x": ., "x": 1} | .x | @yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    (MAP, &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    ("# c\n---\n- 1\n- 2\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    ("# c\n5\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c\n  1\n"),
    ("# h\na: 1\nb: 2\n", &["-N"], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # h\n  1\n"),
    ("# h\n- 1\n- 2\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # h\n  1\n"),
    ("# h\n\na: 1\nb: 2\n", &[], r#"{"s": ({"x": ., "x": {"z": 2}} | .x | to_yaml)}"#, "s: |\n  # h\n\n  a: 1\n  b: 2\n  z: 2\n"),
    ("a: 1\n# on b\nb: 2\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  1\n"),
    ("a: 1\n# on b\nb: 2\n", &[], r#"{"s": ({"x": ., "x": {"z": 2}} | .x | to_yaml)}"#, "s: |\n  a: 1\n  # on b\n  b: 2\n  z: 2\n"),
    ("# c\n---\na: 1\n# on b\nb: 2\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    ("{\n  # inside\n  a: 1\n}\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  1\n"),
    ("%YAML 1.2\n---\n5\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  %YAML 1.2\n  ---\n  1\n"),
    ("# c\n---\nnull\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    ("# c\n---\n# inner\n5\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  # inner\n  1\n"),
    // Array-wrapped nested shadowed constructions.
    (SCALAR, &[], r#"[{"x": ., "x": 1} | .x | to_yaml]"#, "- |\n  # c\n  ---\n  1\n"),
    (SCALAR, &[], r#"[{"x": ., "x": 1} | .x | @yaml]"#, "- |\n  # c\n  ---\n  1\n"),
    (MAP, &[], r#"[{"x": ., "x": {"z": 2}} | .x | to_yaml]"#, "- |\n  # c\n  ---\n  a: 1\n  b: 2\n  z: 2\n"),
    // Strings, containers, `tostring`, wrappers, `select`, fanout, tails, and comma streams.
    (SCALAR, &["-o=json"], r#"{"s": ({"x": ., "x": "a: b"} | .x | to_yaml)}"#, "{\n  \"s\": \"# c\\n---\\n'a: b'\\n\"\n}\n"),
    (SCALAR, &["-o=json", "--unwrapScalar=true"], r#"{"s": ({"x": ., "x": "a: b"} | .x | to_yaml)}"#, "{\n  \"s\": \"# c\\n---\\na: b\\n\"\n}\n"),
    (SCALAR, &[], r#"{"s": ({"x": ., "x": ""} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n"),
    (SCALAR, &["-o=json"], r#"{"s": ({"x": ., "x": "a\nb"} | .x | to_yaml(4))}"#, "{\n  \"s\": \"# c\\n---\\n|-\\n    a\\n    b\\n\"\n}\n"),
    (MAP, &[], r#"{"s": ({"x": ., "x": {"z": 2}} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  a: 1\n  b: 2\n  z: 2\n"),
    (SCALAR, &[], r#"{"s": ({"x": ., "x": [1, 2]} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  - 1\n  - 2\n"),
    (SCALAR, &[], r#"{"s": ({"x": ., "x": 1} | .x | tostring)}"#, "s: \"1\"\n"),
    (MAP, &[], r#"{"s": ({"x": ., "x": {"z": 2}} | .x | tostring)}"#, "s: \"# c\\n---\\na: 1\\nb: 2\\nz: 2\"\n"),
    (SCALAR, &[], r#"{"s": ({"x": ., "x": 1} | .x)}"#, "s: 1\n"),
    (SCALAR, &[], r#"[({"x": ., "x": 1} | .x)]"#, "- 1\n"),
    (SCALAR, &[], r#"{"s": ([{"x": ., "x": 1}] | .[0].x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    (SCALAR, &[], r#"{"s": ([1, {"x": ., "x": 1}] | .[1].x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    (SCALAR, &[], r#"{"s": ({"a": 1, "b": [{"x": ., "x": 1}]} | .b[0].x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    (SCALAR, &[], r#"{"s": ({"x": ({"y": ., "y": 1} | .y)} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    (SCALAR, &[], r#"{"s": ({"x": ., "x": 1} | .x | select(true) | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\n"),
    (SCALAR, &[], r#"{"s": ({"x": ., "x": 1} | .x | select(false) | to_yaml)}"#, ""),
    (SCALAR, &[], r#"{"s": ({"x": ., "x": (1, 2)} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  1\ns: |\n  # c\n  ---\n  2\n"),
    (SCALAR, &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml | upcase)}"#, "s: |\n  # C\n  ---\n  1\n"),
    (SCALAR, &[], r#"({"x": ., "x": 1} | .x | to_yaml), 1"#, "# c\n---\n1\n\n1\n"),
    // Related nested round-trips and non-first / non-root soundness checks.
    (SCALAR, &[], r#"{"s": ({"x": .} | .x | to_yaml)}"#, "s: |\n  # c\n  ---\n  5\n"),
    (SCALAR, &[], r#"[{"x": .} | .x | to_yaml]"#, "- |\n  # c\n  ---\n  5\n"),
    (SCALAR, &[], r#"{"s": ([., .] | .[0] | to_yaml)}"#, "s: |\n  # c\n  ---\n  5\n"),
    (SCALAR, &[], "[([., .] | .[0] | to_yaml)]", "- |\n  # c\n  ---\n  5\n"),
    (SCALAR, &[], r#"{"s": ({"x": {"y": .}, "x": null} | .x.y | to_yaml)}"#, "s: |\n  null\n"),
    (SCALAR, &[], r#"{"s": ({"x": [.], "x": [99]} | .x[0] | to_yaml)}"#, "s: |\n  99\n"),
    (SCALAR, &[], r#"{"s": ({"a": 1, "b": ([{"x": ., "x": 1}] | .[0].x)} | .b | to_yaml)}"#, "s: |\n  1\n"),
    (SCALAR, &[], r#"{"s": ({"a": 1, "b": ([{"x": ., "x": 1}] | .[0])} | .b.x | to_yaml)}"#, "s: |\n  1\n"),
    (SCALAR, &[], r#"{"s": ({"a": 1, "x": .} | .x | to_yaml)}"#, "s: |\n  5\n"),
    (SCALAR, &[], r#"{"s": ({"a": 1, "x": ., "x": 2} | .x | to_yaml)}"#, "s: |\n  2\n"),
    (SCALAR, &[], r#"{"s": ({"x": 1, "x": .} | .x | to_yaml)}"#, "s: |\n  5\n"),
    (SCALAR, &[], r#"{"s": ({"a": 1, "b": {"x": ., "x": 1}} | .b.x | to_yaml)}"#, "s: |\n  1\n"),
    (MAP, &[], r#"{"s": (.a | {"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  1\n"),
    (MAP, &[], r#"{"s": ({"x": .a, "x": 1} | .x | to_yaml)}"#, "s: |\n  1\n"),
    // Flags, multi-document inputs, and BOM handling.
    (SCALAR, &["-N"], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c\n  1\n"),
    (SCALAR, &["-o=json"], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "{\n  \"s\": \"# c\\n---\\n1\\n\"\n}\n"),
    (MULTI_SCALAR, &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c1\n  ---\n  1\n---\ns: |\n  1\n"),
    (MULTI_SCALAR, &["-o=json"], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "{\n  \"s\": \"# c1\\n---\\n1\\n\"\n}\n{\n  \"s\": \"# c2\\n1\\n\"\n}\n"),
    (MULTI_SCALAR, &["--unwrapScalar=false"], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  # c1\n  ---\n  1\n---\ns: |\n  # c2\n  1\n"),
    (MULTI_SCALAR, &[], r#"{"s": ({"x": ., "x": {"z": 2}} | .x | to_yaml)}"#, "s: |\n  # c1\n  ---\n  z: 2\n---\ns: |\n  # c2\n  z: 2\n"),
    (MULTI_SCALAR, &[], r#"{"x": ., "x": {"z": 2}} | .x | to_yaml"#, "# c1\n---\nz: 2\n\n---\n# c2\nz: 2\n\n"),
    (MULTI_MAP, &["-o=json"], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "{\n  \"s\": \"# c1\\n---\\n1\\n\"\n}\n{\n  \"s\": \"1\\n\"\n}\n"),
    (MULTI_MAP, &[], r#"{"s": ({"x": ., "x": {"z": 2}} | .x | to_yaml)}"#, "s: |\n  # c1\n  ---\n  a: 1\n  z: 2\n---\ns: |\n  # c2\n  b: 2\n  z: 2\n"),
    (MULTI_MAP, &[], r#"{"s": ({"x": ., "x": {"z": 2}} | .x | tostring)}"#, "s: \"# c1\\n---\\na: 1\\nz: 2\"\n---\ns: \"# c2\\nb: 2\\nz: 2\"\n"),
    ("\u{feff}# c\n---\n5\n", &[], r#"{"s": ({"x": ., "x": 1} | .x | to_yaml)}"#, "s: |\n  1\n"),
];

#[test]
fn nested_shadowed_constructions_keep_leading_content_7099() -> Result<()> {
    let mut wrong = Vec::new();
    for &(doc, flags, filter, expected) in NESTED_SHADOWED_ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        if (stdout.as_str(), code) != (expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter:?} over {doc:?}: got {stdout:?} (exit {code}), want {expected:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        r#"{"s": ({"x": ., "x": error("boom")} | .x | to_yaml)}"#,
        SCALAR,
        &[],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: boom\n", 1)
    );
    Ok(())
}
