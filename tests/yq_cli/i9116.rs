//! #9116: on the right side of `|=`, a lookup on a scalar target yields no node, and a stage after
//! it then runs over the empty list: a literal, a constructor or a comparison there still answers
//! once (#6943). That held only where the whole filter was one pipe; a pipe nested in `//`, a
//! comma, an `as` body, a collection, an interpolation or an object lost the stage, so
//! `.a.x |= (.yy // (.zz | 5))` left `x: 1` where yq writes `x: 5`. #9089 answered the same rule
//! on a plain write's right side. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

const DOC: &str = "a: {x: 1, y: 2}\n";

/// Each row is `(filter, yq's output line)` over `input`.
fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!((stdout, code), (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_a_stage_after_a_scalar_lookup_answers_in_an_update_filter_9116() -> Result<()> {
    // The issue's row, then `//`, a comma, an `as` body, a collection, an object, an
    // interpolation and a comparison.
    check(
        DOC,
        &[
            (".a.x |= (.yy // (.zz | 5))", r#"{"a":{"x":5,"y":2}}"#),
            (".a.x |= ((.zz | 5) // 9)", r#"{"a":{"x":5,"y":2}}"#),
            (".a.x |= (.yy // (.zz | 5) // 9)", r#"{"a":{"x":5,"y":2}}"#),
            (
                ".a.x |= (.yy // .zz // (.ww | 5))",
                r#"{"a":{"x":5,"y":2}}"#,
            ),
            (".a.x |= ((.zz | 5) // (.zz | 6))", r#"{"a":{"x":5,"y":2}}"#),
            (".a.x |= ((.zz | 5), 6)", r#"{"a":{"x":5,"y":2}}"#),
            (".a.x |= (.yy, (.zz | 5))", r#"{"a":{"x":5,"y":2}}"#),
            (".a.x |= ((.zz | 5), (.zz | 6))", r#"{"a":{"x":5,"y":2}}"#),
            (
                ".a.x |= (1 as $v | (.zz | 5) // 9)",
                r#"{"a":{"x":5,"y":2}}"#,
            ),
            (
                ".a.x |= (. as $v | ((.zz | 5), 6))",
                r#"{"a":{"x":5,"y":2}}"#,
            ),
            (".a.x |= [((.zz | 5), 6)]", r#"{"a":{"x":[5,6],"y":2}}"#),
            (
                r#".a.x |= {"k": (.zz | 5)}"#,
                r#"{"a":{"x":{"k":5},"y":2}}"#,
            ),
            (r#".a.x |= ("\(.zz | 5)")"#, r#"{"a":{"x":"5","y":2}}"#),
            (".a.x |= ((.zz | 5) == 5)", r#"{"a":{"x":true,"y":2}}"#),
        ],
    )
}

#[test]
fn test_an_update_filter_reemits_where_its_target_sits_9116() -> Result<()> {
    // A later stage, another target, several targets, `map_values`, a `select` that empties, and
    // a read after the update.
    check(
        DOC,
        &[
            (".a.x |= ((.zz | 5) // 9 | . + 1)", r#"{"a":{"x":6,"y":2}}"#),
            (
                ".a.x |= ((.zz | 5) // 9 | tostring)",
                r#"{"a":{"x":"5","y":2}}"#,
            ),
            (".a.x |= (.zz | 5) // 9", r#"{"a":{"x":5,"y":2}}"#),
            (".a.y |= ((.zz | 5), 6)", r#"{"a":{"x":1,"y":5}}"#),
            (".a |= ((.x | .zz | 5) // 9)", r#"{"a":5}"#),
            (
                ".a[] |= ((select(. > 1) | 5) // 9)",
                r#"{"a":{"x":5,"y":5}}"#,
            ),
            (".a |= map_values((.zz | 5) // 9)", r#"{"a":{"x":5,"y":5}}"#),
            (
                ".a.x |= (.yy // (select(false) | 5))",
                r#"{"a":{"x":5,"y":2}}"#,
            ),
            (
                ".a.x |= (.yy // (.zz | select(false) | 5))",
                r#"{"a":{"x":5,"y":2}}"#,
            ),
            (".a.x |= ((.zz | 5) // 9) | .a.x", "5"),
        ],
    )
}

#[test]
fn test_an_update_filter_that_empties_without_a_reemitting_stage_leaves_its_target_9116(
) -> Result<()> {
    // No stage after the empty one builds a node of its own, so nothing is written, as in yq.
    check(
        DOC,
        &[
            (".a.x |= (.zz | . // 6)", r#"{"a":{"x":1,"y":2}}"#),
            (".a.x |= (.zz | length)", r#"{"a":{"x":1,"y":2}}"#),
            (".a.x |= (.zz | key)", r#"{"a":{"x":1,"y":2}}"#),
            (".a.x |= ((.zz | length) // 4)", r#"{"a":{"x":4,"y":2}}"#),
            (".a.x |= (.zz | . // 6 | 7)", r#"{"a":{"x":7,"y":2}}"#),
            (".a.x |= (first((.zz | 5), 6))", r#"{"a":{"x":1,"y":2}}"#),
        ],
    )
}

#[test]
fn test_a_map_body_in_an_update_answers_once_over_its_list_9116() -> Result<()> {
    // A body whose own pipe empties for every element answers the list once, as yq's flat pipe
    // does; one whose pipe is nested in an operand answers per element.
    check(
        "a: [1, 2]\n",
        &[
            (".a |= map(select(. > 1) | 5)", r#"{"a":[5]}"#),
            (".a |= map(.zz | 5)", r#"{"a":[5]}"#),
            (".a |= map(select(false) | 5)", r#"{"a":[5]}"#),
            (".a |= [.[] | .zz | 5]", r#"{"a":[5]}"#),
            (".a |= map((.zz | 5) // 9)", r#"{"a":[5,5]}"#),
            (".a |= map(.yy // (.zz | 5))", r#"{"a":[5,5]}"#),
            (".a |= [.[] | (.yy // (.zz | 5))]", r#"{"a":[5,5]}"#),
            (".a |= filter(.zz | 5)", r#"{"a":[1,2]}"#),
            (".a |= (.[] as $e | ($e | .zz | 5))", r#"{"a":5}"#),
        ],
    )
}

#[test]
fn test_an_update_union_branch_and_a_stage_behind_a_binding_reemit_9116() -> Result<()> {
    // Rows the limitations page recorded as not matched on an update's right side.
    check(
        "a: 1\nd: [1, 2]\n",
        &[
            (".a |= ((select(false) | 7), 8)", r#"{"a":7,"d":[1,2]}"#),
            (
                ".d[] |= (. as $x | select(false) | 3)",
                r#"{"a":1,"d":[3,3]}"#,
            ),
            (".d[] |= ((.zz | 5) // 9)", r#"{"a":1,"d":[5,5]}"#),
            (".a |= (select(false) | (1, key))", r#"{"a":1,"d":[1,2]}"#),
            (".a |= (select(false) | [key])", r#"{"a":[],"d":[1,2]}"#),
        ],
    )
}
