//! #9103: two `del()` batches the #4749 work left differing from yq.
//!
//! A slot reader (`key`, `line`, `tag`, ...) after a step down is that step's slot in yq, which
//! pads and vivifies in order with the batch's other targets. succinctly took such a target through
//! a resolver that judged it against the input as it was, so `del(.[5], (.x | key))` on `null`
//! deleted from the array `.[5]` made where yq raises at `.x` of that array.
//!
//! A slice of `.` keeps its input's slot. Below the root (an input with a parent, #9057) that slot
//! is in the parent, so the slice deletes nothing from the value passed on and stops nothing:
//! `.a | del(.x[3], .[0:1], .c)` still deletes the `.x[3]` it padded.
//!
//! Every row was captured from yq v4.53.3 (`-p=json -o=json -I=0`).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-p=json", "-o=json", "-I=0"];

/// Each row is `(filter, yq's output line)` over `input`.
fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!((stdout, code), (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}

/// Each row is `(filter, the key yq cannot index the array with)` over `input`. The message keeps
/// jq's wording, a recorded divergence (`Cannot index array with string "x"`).
fn check_raises(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, key) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, JSON)?;
        assert_ne!(code, 0, "{filter}: {stdout}");
        let want = format!("Cannot index array with string \"{key}\"");
        assert!(stderr.contains(&want), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn test_a_slot_reader_target_pads_in_order_with_the_batch_9103() -> Result<()> {
    check(
        "null",
        &[
            ("del((.[0] | line), .[-1])", "[]"),
            ("del(.[1:1], .zz, (.[0] | line), .[-1])", "[]"),
            ("del((.a | line), .[0])", "[]"),
            ("del((.a | line), .b)", "null"),
        ],
    )?;
    check(
        r#"{"x":[1],"c":9}"#,
        &[
            (
                "del(.x[3], .[0:1], (.c | line))",
                r#"{"x":[1,null,null,null]}"#,
            ),
            ("del((.x[2] | tag), .c)", r#"{"x":[1,null]}"#),
            ("del((.x[2] | line), (.c | key))", r#"{"x":[1,null]}"#),
            ("del(.x[1:], (.x[0] | key))", r#"{"c":9}"#),
        ],
    )?;
    check(
        "[1,2,3]",
        &[
            ("del((.[0] | key), .[-1])", "[2]"),
            ("del(.[-1], (.[0] | line))", "[2]"),
        ],
    )?;
    check(
        r#"{"a":[1,2]}"#,
        &[(".a | del((.[0] | key), .[5])", "[2,null,null,null]")],
    )
}

#[test]
fn test_a_slot_reader_target_raises_where_an_earlier_index_made_an_array_9103() -> Result<()> {
    check_raises(
        "null",
        &[
            ("del(.[5], (.x | key))", "x"),
            ("del((.c | key), .[:-1], .[5], (.b[0] | key))", "b"),
            ("del((.[0] | line), .x[3][0])", "x"),
            ("del(.[0], (.a | key))", "a"),
        ],
    )
}

#[test]
fn test_a_slice_of_an_input_with_a_parent_stops_nothing_9103() -> Result<()> {
    check(
        r#"{"a":{"x":[1],"c":9}}"#,
        &[
            (".a | del(.x[3], .[0:1], .c)", r#"{"x":[1,null,null]}"#),
            (
                ".a | del(.x[3], .[0:1], (.c | line))",
                r#"{"x":[1,null,null]}"#,
            ),
            (".a | del(.[0:1])", r#"{"x":[1],"c":9}"#),
            (".a | del(.c, .[0:1])", r#"{"x":[1]}"#),
            (".a | del(.[0:1], .c)", r#"{"x":[1]}"#),
            (".a | del(.c, (. | tostring))", r#"{"x":[1]}"#),
            (".a | del((. | tostring), .c)", r#"{"x":[1]}"#),
            (".a | del(.x[3], (.c | line))", r#"{"x":[1,null,null]}"#),
            (".a | del((.x | key), .c)", "{}"),
        ],
    )
}

#[test]
fn test_an_update_target_deletes_itself_through_a_slot_reader_batch_9103() -> Result<()> {
    // #8462: the update's own target is the root of its `del`, and a slice of it deletes it.
    check(
        r#"{"a":{"x":[1],"c":9}}"#,
        &[
            (".a |= del(.x[3], .[0:1], (.c | line))", "{}"),
            (".a |= del(.[0:1], .c)", "{}"),
            (
                ".a |= del(.x[3], (.c | key))",
                r#"{"a":{"x":[1,null,null]}}"#,
            ),
        ],
    )
}

#[test]
fn test_a_batch_over_an_input_with_no_parent_stops_at_the_slice_9103() -> Result<()> {
    check(
        r#"{"x":[1],"c":9}"#,
        &[
            ("del(.x[3], .[0:1], .c)", r#"{"x":[1,null,null,null]}"#),
            ("del(.c, .[0:1], .x)", r#"{"c":9}"#),
        ],
    )
}
