//! #8057: an `ireduce` fold whose result is a document node can be a `del(...)` or write target.
//! Targets are resolved to plain document paths up front so every presentation, anchor/comment,
//! `= null`, `parent`, multi-doc, and `-i` pass sees an ordinary path write. Every expected output
//! was captured live from pinned yq v4.53.3.

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I0"];

#[rustfmt::skip]
const JSON_ROWS: &[(&str, &str, &str)] = &[
    // Basic del / = / |= / += with INIT or $x node provenance.
    ("del(.[] as $x ireduce (.a; .))", r#"{"a":1,"b":2}"#, r#"{"b":2}"#),
    ("del(.[] as $x ireduce (0; $x))", "[1,2]", "[1]"),
    ("(.[] as $x ireduce (.a; .)) = 9", r#"{"a":1,"b":2}"#, r#"{"a":9,"b":2}"#),
    ("(.[] as $x ireduce (.a; .)) |= . + 10", r#"{"a":1,"b":2}"#, r#"{"a":11,"b":2}"#),
    ("(.[] as $x ireduce (.a; .)) += 10", r#"{"a":1,"b":2}"#, r#"{"a":11,"b":2}"#),
    ("(.[] as $x ireduce (.[0]; $x)) = 9", "[1,2]", "[1,9]"),
    ("(.[] as $x ireduce (.[0]; $x)) |= . + 10", "[1,2]", "[1,12]"),
    ("(.[] as $x ireduce (.[0]; $x)) += 10", "[1,2]", "[1,12]"),
    ("(.[] as $x ireduce (.a; $x)) = 9", r#"{"a":1,"b":2}"#, r#"{"a":1,"b":9}"#),
    ("del(.[] as $x ireduce (.a; $x))", r#"{"a":1,"b":2}"#, r#"{"a":1}"#),
    // Empty INIT / SRC / UPDATE and empty-source literal INIT fallback.
    ("del(.[] as $x ireduce (select(false); $x))", "[1,2]", "[1]"),
    ("(.[] as $x ireduce (select(false); $x)) = 9", "[1,2]", "[1,9]"),
    ("(.[] as $x ireduce (select(false); $x)) |= . + 10", "[1,2]", "[1,12]"),
    ("del(.[] as $x ireduce (select(false); .))", "[1,2]", "[1,2]"),
    ("del(select(false) as $x ireduce (.a; .))", r#"{"a":1,"b":2}"#, r#"{"b":2}"#),
    ("del([] as $x ireduce (.a; .))", r#"{"a":1,"b":2}"#, r#"{"b":2}"#),
    ("del(.[] as $x ireduce (.a; select(false)))", r#"{"a":1,"b":2}"#, r#"{"a":1,"b":2}"#),
    ("del(.[] as $x ireduce (0; $x))", "[]", "[]"),
    ("(.[] as $x ireduce (0; $x)) = 9", "[]", "[]"),
    ("del(.[] as $x ireduce (select(false); $x))", "[]", "[]"),
    // Navigation off . or $x, optional, node-read tuple (#6088).
    ("del(.[] as $x ireduce (.; .a))", r#"{"a":{"a":1,"b":2}}"#, "{}"),
    ("(.items[] as $x ireduce (.; $x.k)) = 9", r#"{"items":[{"k":1},{"k":2}]}"#, r#"{"items":[{"k":1},{"k":9}]}"#),
    ("del(.items[] as $x ireduce (.; $x.k))", r#"{"items":[{"k":1},{"k":2}]}"#, r#"{"items":[{"k":1},{}]}"#),
    ("del(.[] as $x ireduce (.; ($x | parent) | .[0]))", "[1,2]", "[2]"),
    ("del(.[] as $x ireduce (.; $x | select(key == 0)))", "[1,2]", "[1,2]"),
    ("del(.[] as $x ireduce (.; $x | select(key == 1)))", "[1,2]", "[1]"),
    ("del(.[] as $x ireduce (.a?; .))", r#"{"a":1,"b":2}"#, r#"{"b":2}"#),
    // Root target, missing INIT target, multiple outputs, comma target, nested fold.
    ("del(.[] as $x ireduce (.; .))", r#"{"a":1}"#, ""),
    ("(.[] as $x ireduce (.; .)) = 9", r#"{"a":1}"#, "9"),
    ("del(.[] as $x ireduce (.missing; .))", r#"{"a":1}"#, r#"{"a":1}"#),
    ("(.[] as $x ireduce (.missing; .)) = 9", r#"{"a":1}"#, r#"{"a":1,"missing":9}"#),
    ("del(.[] as $x ireduce ((.[0], .[1]); .))", "[10,20,30]", "[30]"),
    ("(.[] as $x ireduce ((.a, .b); .)) = 9", r#"{"a":1,"b":2,"c":3}"#, r#"{"a":9,"b":9,"c":3}"#),
    ("del((.[] as $x ireduce (.a; .)), .b)", r#"{"a":1,"b":2,"c":3}"#, r#"{"c":3}"#),
    ("((.[] as $x ireduce (.a; .)), .b) = 9", r#"{"a":1,"b":2,"c":3}"#, r#"{"a":9,"b":9,"c":3}"#),
    ("del(.[] as $x ireduce ((.[] as $y ireduce (.a; .)); .))", r#"{"a":1,"b":2}"#, r#"{"b":2}"#),
    // Trailing pipe (`| .a`, `| parent`), leading `. |`, collect `[del(...)]`, unused `as`.
    ("(.[] as $x ireduce (.a.b; .)) = 9 | .a", "a:\n  b: 1\n  c: 2\n", r#"{"b":9,"c":2}"#),
    ("(.[] as $x ireduce (.a.b; .)) = 9 | parent", "a:\n  b: 1\n  c: 2\n", ""),
    (". | del(.[] as $x ireduce (.a; .))", r#"{"a":1,"b":2}"#, r#"{"b":2}"#),
    ("[del(.[] as $x ireduce (.a; .))]", r#"{"a":1,"b":2}"#, r#"[{"b":2}]"#),
    (".b as $u | del(.[] as $x ireduce (.a; .))", r#"{"a":1,"b":2}"#, r#"{"b":2}"#),
    // Computed / non-document-node values are never mapped onto a document path.
    ("(.[] as $x ireduce (0; .)) = 9", "[1,2]", "[1,2]"),
    ("del(.[] as $x ireduce (select(false); [.]))", "[1,2]", "[1,2]"),
];

// Computed folds that `resolve_fold_target` conservatively declines so they never overwrite a
// document path (pre-existing `eval.rs` path resolution rejects them instead of returning the
// document unchanged, so assert only that `.a` is never rewritten to `9`).
#[rustfmt::skip]
const DECLINED_COMPUTED_ROWS: &[(&str, &str, &str)] = &[
    ("(.[] as $x ireduce (.a; . + 1)) = 9", r#"{"a":1,"b":2}"#, r#"{"a":1,"b":2}"#),
    ("(.[] as $x ireduce (.a; $x + 1)) = 9", r#"{"a":1,"b":2}"#, r#"{"a":1,"b":2}"#),
    ("(.[] as $x ireduce (.a; \"lit\")) = 9", r#"{"a":1,"b":2}"#, r#"{"a":1,"b":2}"#),
    (r#"(select(false) as $x ireduce ({"a": 1} | .a; $x)) = 9"#, r#"{"a":99}"#, r#"{"a":99}"#),
];

#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str, &str)] = &[
    // Dec 1 postmortem (#8283) traps: anchor/comment on deleted [0], `= null` on empty `c:`.
    ("del(.[] as $x ireduce (.[0]; .))", "- &p 1\n- 2\n- 3\n", "- 2\n- 3\n"),
    ("del(.[] as $x ireduce (.[0]; .))", "# head\n- &p 1 # c1\n- 2 # c2\n- 3 # c3\n", "# head\n- 2 # c2\n- 3 # c3\n"),
    ("(.[] as $x ireduce (.c; .)) = null", "c:\n", "c: null\n"),
    // Metadata writes and style/comment preservation.
    ("(.[] as $x ireduce (.a; .)) = 9", "a: \"hello\" # hc\nb: 2\n", "a: 9 # hc\nb: 2\n"),
    ("(.[] as $x ireduce (.a; .)) style = \"double\"", "a: foo # comment\nb: bar\n", "a: \"foo\" # comment\nb: bar\n"),
    ("(.[] as $x ireduce (.a; .)) line_comment = \"hi\"", "a: foo\nb: bar\n", "a: foo # hi\nb: bar\n"),
    ("(.[] as $x ireduce (.a; .)) tag = \"!!str\"", "a: 1\nb: 2\n", "a: \"1\"\nb: 2\n"),
    // Multi-doc and aliases.
    ("(.[] as $x ireduce (.a; .)) = 9", "a: 1\nb: 2\n---\na: 10\nb: 20\n", "a: 9\nb: 2\n---\na: 9\nb: 20\n"),
    ("del(.[] as $x ireduce (.a; .))", "a: 1\nb: 2\n---\na: 10\nb: 20\n", "b: 2\n---\nb: 20\n"),
    ("(.[] as $x ireduce (.b; .)) = 9", "a: &a 1\nb: *a\n", "a: &a 1\nb: 9\n"),
    ("del(.[] as $x ireduce (.b; .))", "a: &a 1\nb: *a\n", "a: &a 1\n"),
    ("(.[] as $x ireduce (.b.x; .)) = 9", "a: &a\n  x: 1\nb: *a\n", "a: &a\n  x: 9\nb: *a\n"),
    // Missing node created inside UPDATE keeps the conservative refusal on `=`.
    ("(.[] as $x ireduce (.; .missing)) |= 9", "a: 1\n", "a: 1\nmissing: 9\n"),
];

#[test]
fn fold_targets_resolve_to_plain_paths_json_8057() -> Result<()> {
    for (filter, input, expected) in JSON_ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, JSON)?;
        let expected_line = if expected.is_empty() {
            String::new()
        } else {
            format!("{expected}\n")
        };
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected_line.as_str(), "", 0),
            "{filter} on {input}"
        );
    }
    for (filter, input, expected) in DECLINED_COMPUTED_ROWS {
        let (stdout, _stderr, _code) = run_yq_stdin_with_stderr(filter, input, JSON)?;
        let unchanged = format!("{expected}\n");
        assert!(
            stdout.is_empty() || stdout == unchanged,
            "{filter} on {input} must not mutate a document path, got {stdout:?}"
        );
    }
    Ok(())
}

#[test]
fn fold_targets_preserve_yaml_presentation_8057() -> Result<()> {
    for (filter, input, expected) in YAML_ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} on {input}"
        );
    }
    Ok(())
}

#[test]
fn fold_target_works_inplace_8057() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    std::io::Write::write_all(&mut file, b"- &p 1\n- 2\n- 3\n")?;
    let path = file.path().to_str().expect("utf-8 temp path");
    let (_, code) = run_yq_file("del(.[] as $x ireduce (.[0]; .))", path, &["-i"])?;
    assert_eq!(code, 0);
    assert_eq!(std::fs::read_to_string(path)?, "- 2\n- 3\n");
    Ok(())
}

#[test]
fn fold_target_declines_missing_update_assign_and_non_node_guards_8057() -> Result<()> {
    let ext = &["--jq-extensions", "-o=json", "-I0"];
    // `=` on a missing node created inside UPDATE stays declined rather than writing `9`.
    let (stdout, _, code) =
        run_yq_stdin_with_stderr("(.[] as $x ireduce (.; .missing)) = 9", "a: 1\n", JSON)?;
    assert_ne!(stdout.trim(), r#"{"a":1,"missing":9}"#, "code={code}");
    // Non-node `del()`, probe failure (`scratch.hit()`), and bypassed guards refuse cleanly.
    #[rustfmt::skip]
    let refused: &[(&str, &str, &[&str], bool)] = &[
        (r#"del(.[] as $x ireduce ("lit"; .))"#, r#"{"a":1,"b":2}"#, JSON, false),
        (r#"del(select(false) as $x ireduce ({"a": 1} | .a; $x))"#, r#"{"a":99}"#, JSON, false),
        ("del(.[] as $x ireduce (.a; .))", "[1,2]\n", JSON, true),
        ("del(.[] as $x ireduce (.a; $x | key))", r#"{"a":1,"b":2}"#, JSON, false),
        ("del(.[] as [$a] ireduce (.a; .))", "[[1]]\n", ext, false),
        ("del(.[] as $x ireduce (0; select(def f: true; f) | $x))", "[1,2]\n", ext, false),
    ];
    for &(filter, input, flags, one_line_err) in refused {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        if one_line_err {
            assert_eq!(stderr.lines().count(), 1, "{filter}: {stderr}");
        }
    }
    Ok(())
}
