//! Part of #4476: `del()` through a `map(f)` whose body is a union or a stage built once
//! (`map(., .)`, `map(1, 2)`, `map({})`, `map(env(X))`), which the parser answers over the whole
//! list of members (#6770) and the in-place walker declined.
//!
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"arr":[1,2,3],"z":1,"e":[],"m":{},"o":[{"a":1},{"a":2}],"s":"x","n":null}"#;

fn assert_rows(rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (format!("{want}\n").as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A node with members answers a new array, so nothing is deleted.
#[test]
fn test_4476_del_union_map_of_members_keeps_the_document() -> Result<()> {
    let rows: Vec<(&str, &str)> = [
        "del(.arr | map(., .))",
        "del(.arr | map(1, 2))",
        "del(.o | map(.a, .b))",
        "del(.o | map({}))",
        "del(.o | map({}, .a))",
        "del(.o | map(env(HOME), 1))",
        "del(.o | map(.a | {}, 2))",
        "del(.o[] | map(., .))",
        "del(.z, (.arr | map(., .)))",
        "del(map(., .))",
    ]
    .into_iter()
    .map(|filter| (filter, DOC))
    .collect();
    assert_rows(&rows)
}

/// A scalar, `null`, an empty sequence and an empty mapping have none, and keep their slot.
#[test]
fn test_4476_del_union_map_without_members_deletes_the_node() -> Result<()> {
    assert_rows(&[
        (
            "del(.e | map(., .))",
            r#"{"arr":[1,2,3],"z":1,"m":{},"o":[{"a":1},{"a":2}],"s":"x","n":null}"#,
        ),
        (
            "del(.m | map(., .))",
            r#"{"arr":[1,2,3],"z":1,"e":[],"o":[{"a":1},{"a":2}],"s":"x","n":null}"#,
        ),
        (
            "del(.s | map(1, 2))",
            r#"{"arr":[1,2,3],"z":1,"e":[],"m":{},"o":[{"a":1},{"a":2}],"n":null}"#,
        ),
        (
            "del(.n | map(., .))",
            r#"{"arr":[1,2,3],"z":1,"e":[],"m":{},"o":[{"a":1},{"a":2}],"s":"x"}"#,
        ),
    ])
}

/// A `map` over no node answers none, so it does not stop the later targets.
#[test]
fn test_4476_del_union_map_over_an_empty_context() -> Result<()> {
    assert_rows(&[
        ("del(.e[] | map(., .))", DOC),
        (
            "del(.z, (.e[] | map(., .)))",
            r#"{"arr":[1,2,3],"e":[],"m":{},"o":[{"a":1},{"a":2}],"s":"x","n":null}"#,
        ),
    ])
}

/// A stage after the `map` reads its array, which the walk does not build as yq does (`{}` and
/// `env(X)` once per list, a union's repeated node once), so the target is refused. yq keeps the
/// document for each of these; `z` must not be deleted.
#[test]
fn test_4476_del_union_map_read_by_a_later_stage_never_deletes() -> Result<()> {
    for filter in [
        "del((.o | map({}) | length == 1) // .z)",
        "del((.o | map({}, .a) | length == 3) // .z)",
        "del((.o | map(env(HOME), 1) | length == 3) // .z)",
        "del((.o | map(.a | {}, 2) | length == 3) // .z)",
        "del((.o | map(., .) | length == 2) // .z)",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        if code == 0 {
            assert_eq!(out, format!("{DOC}\n"), "{filter}");
        } else {
            assert_eq!(out, "", "{filter}");
            assert!(err.contains("Invalid path expression"), "{filter}: {err}");
        }
    }
    Ok(())
}

/// An error the body raises over a member is still raised.
#[test]
fn test_4476_del_union_map_body_error() -> Result<()> {
    let (out, err, code) =
        run_yq_stdin_with_stderr(r#"del(.o | map(.a, error("boom")))"#, DOC, &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "stderr={err}");
    assert!(err.contains("boom"), "{err}");
    Ok(())
}
