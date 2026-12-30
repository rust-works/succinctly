//! #8180: a `style =` of a constant that names no style, behind a stage that answers nothing. yq
//! evaluates the right side over the empty list and raises `unknown style`; succinctly exited 0,
//! and `-i` emptied the file.
//!
//! Every row is captured from yq v4.53.3.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::run_yq_files;

const TWO: &str = "b: 2\nv: m\n---\nb: 3\nv: n\n";

/// `(stdout, stderr, code, file afterwards)` over a file holding `input`.
fn run(filter: &str, input: &str, args: &[&str]) -> Result<(String, String, i32, String)> {
    let mut file = NamedTempFile::new()?;
    file.write_all(input.as_bytes())?;
    let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], args)?;
    let after = std::fs::read_to_string(file.path())?;
    Ok((stdout, stderr.trim_end().to_string(), code, after))
}

/// Filters that raise `unknown style` and its value, with and without `--eval-all`.
const RAISES: &[(&str, &str)] = &[
    (r#"select(.z) | .b style = "bogus""#, "bogus"),
    (
        r#"select(.kind == "X") | .image style = "quoted""#,
        "quoted",
    ),
    (r#"select(.z) | .b style = "Double""#, "Double"),
    (r#"select(.z) | .b style = ("bogus")"#, "bogus"),
    ("select(.z) | .b style = 5", "5"),
    ("select(.z) | .b style = 1.50", "1.50"),
    ("select(.z) | .b style = true", "true"),
    ("select(.z) | .b style = null", "null"),
    ("select(.z) | .b style = {}", "{}"),
    (r#"select(.z) | .b style = ("bo" + "gus")"#, "bogus"),
    (r#"select(.z) | .b style = ("bogus", "double")"#, "bogus"),
    (r#"select(.z) | .b style = (false // "bogus")"#, "bogus"),
    (r#"select(.z) | .b style = ("bogus" // .v)"#, "bogus"),
    (r#"select(.z) | (.v, .b) style = "bogus""#, "bogus"),
    (r#"select(false) | .b style = "bogus""#, "bogus"),
    // Behind writes that keep the empty list empty, and before a later error.
    (
        r#"select(.z) | .b style = "double" | .v style = "bogus""#,
        "bogus",
    ),
    (r#"select(.z) | .b |= 1 | .v style = "bogus""#, "bogus"),
    (
        r#"select(.z) | .b line_comment = "q" | .v style = "bogus""#,
        "bogus",
    ),
    (
        r#"select(.z) | .b style = "bogus" | .c line_comment = error("x")"#,
        "bogus",
    ),
    // A body yq runs over no target does not hide the write after it.
    (
        r#"select(.z) | .d |= (.b style = "bogus") | .c style = "worse""#,
        "worse",
    ),
    (
        r#"select(.z) | with(.d; .b style = "bogus") | .c style = "worse""#,
        "worse",
    ),
    // A tail that keeps no comments, a collect and a union branch.
    (r#"select(.z) | .b style = "bogus" | 1"#, "bogus"),
    (r#"select(.z) | .b style = "bogus" | .v"#, "bogus"),
    (r#"[select(.z) | .b style = "bogus"]"#, "bogus"),
    (r#"[select(.z) | .b = 1 | .c style = "bogus"]"#, "bogus"),
    (r#"select(false) | (.b style = "bogus", 1)"#, "bogus"),
    (r#"select(false) | (1, .b style = "bogus")"#, "bogus"),
];

#[test]
fn a_refused_style_over_no_node_raises_and_keeps_the_file_8180() -> Result<()> {
    let mut failures = Vec::new();
    for (filter, name) in RAISES {
        let message = format!("Error: unknown style {name}");
        for args in [
            &[][..],
            &["-i"][..],
            &["--eval-all"][..],
            &["--eval-all", "-i"][..],
        ] {
            let got = run(filter, TWO, args)?;
            if (got.0.as_str(), got.1.as_str(), got.2, got.3.as_str())
                != ("", message.as_str(), 1, TWO)
            {
                failures.push(format!("{filter} {args:?}: {got:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// The right side is a constant, so what the stages before read does not matter.
#[test]
fn a_refused_style_raises_with_tags_bindings_and_json_output_8180() -> Result<()> {
    let tagged = "a: &x !foo 1\nb: 2\n";
    for (filter, input, args) in [
        (r#"select(.z) | .b style = "bogus""#, tagged, &["-i"][..]),
        (
            r#"select(tag == "!!seq") | .b style = "bogus""#,
            TWO,
            &["-i"][..],
        ),
        (
            r#".b as $x | select(.z) | .b style = "bogus""#,
            TWO,
            &["-i"][..],
        ),
        (
            r#"select(.z) | .b style = "bogus""#,
            TWO,
            &["-o", "json"][..],
        ),
    ] {
        let (stdout, stderr, code, after) = run(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code, after.as_str()),
            ("", "Error: unknown style bogus", 1, input),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

/// yq runs the body of a `|=`, a `with` or a `map` per target, so a style it refuses raises nothing
/// where there is no target; and a style it takes, a `|=`, and any other metadata value answer.
#[test]
fn what_yq_answers_over_no_node_still_answers_8180() -> Result<()> {
    let mut failures = Vec::new();
    for write in [
        r#".d |= (.b style = "bogus")"#,
        ".d |= (.b style = 5)",
        r#".d[] |= (.b style = "bogus")"#,
        r#"with(.d; .b style = "bogus")"#,
        "with(.d; .b style = {})",
        r#"with(.d; .b style = "bogus" | .c = 1)"#,
        r#"with(.d; with(.b; . style = "bogus"))"#,
        r#".d |= map(.p style = "bogus")"#,
        r#".b style |= "bogus""#,
        r#".b style = "flow""#,
        r#".b style = """#,
        r#".b style = ("dou" + "ble")"#,
        r#".b style = ("double", "bogus")"#,
        r#".b style = ("" // "bogus")"#,
        ".b style = .v",
        r#".b style = (.v // "bogus")"#,
        r#".b anchor = "a b""#,
        ".b alias = 5",
        ".b line_comment = {}",
    ] {
        for args in [&[][..], &["--eval-all"][..]] {
            for (filter, expected) in [
                (format!("select(.z) | {write}"), ""),
                (format!("[select(false) | {write}] | length"), "0"),
            ] {
                let got = run(&filter, TWO, args)?;
                let zeros = got.0.lines().all(|line| line == expected || line == "---");
                if !zeros || (got.1.as_str(), got.2) != ("", 0) {
                    failures.push(format!("{filter} {args:?}: {got:?}"));
                }
            }
        }
    }
    let filter = r#".z[] | .d |= (.b style = "bogus")"#;
    let got = run(filter, TWO, &["--eval-all"])?;
    if (got.0.as_str(), got.1.as_str(), got.2) != ("", "", 0) {
        failures.push(format!("{filter}: {got:?}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Over nodes a style in a body is refused as before.
#[test]
fn a_refused_style_in_a_body_over_a_node_raises_8180() -> Result<()> {
    for filter in [
        r#".d |= (.b style = "bogus")"#,
        r#"with(.d; .b style = "bogus")"#,
        r#"with(.d; with(.b; . style = "bogus"))"#,
    ] {
        let (stdout, stderr, code, after) = run(filter, TWO, &["-i"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code, after.as_str()),
            ("", "Error: unknown style bogus", 1, TWO),
            "{filter}"
        );
    }
    Ok(())
}
