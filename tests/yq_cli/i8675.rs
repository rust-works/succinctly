//! #8675: yq pads the sequences its walk to a `del()` target indexes past the end of, whatever
//! the target's later stages answer. Expected values are yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter} over {input:?}");
    }
    Ok(())
}

#[test]
fn a_target_that_yields_no_path_still_pads_8675() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    let padded = r#"{"a":[1,null,null,null]}"#;
    assert_rows(&[
        (one, "del(.a[3][1:] | select(false))", padded),
        (one, "1 as $i | del(.a[3][$i:][])", padded),
        (one, "1 as $i | del(.a[3][$i:] | select(false))", padded),
        (one, "del(.a[3] | select(false))", padded),
        (one, "del(.a[3] | select(. == 1))", padded),
        (one, "del(.a[3].b | select(false))", padded),
        (
            one,
            "del(.a[3][0] | select(false))",
            r#"{"a":[1,null,null,[null]]}"#,
        ),
        (
            one,
            "del(.a[3][] | select(false))",
            r#"{"a":[1,null,null,[]]}"#,
        ),
        ("null", "del(.[2] | select(false))", "[null,null,null]"),
        (r#"{"a":null}"#, "del(.a[] | select(false))", r#"{"a":[]}"#),
        (
            r#"{"a":null,"b":1}"#,
            "del(.a[] | select(.n == 1))",
            r#"{"a":[],"b":1}"#,
        ),
        ("null", "del(.[] | select(.n))", "[]"),
        (
            r#"{"a":[[1]]}"#,
            "del(.a[][2] | select(false))",
            r#"{"a":[[1,null,null]]}"#,
        ),
        (
            r#"{"a":{"x":[],"y":null}}"#,
            "del(.a[][1] | select(false))",
            r#"{"a":{"x":[null,null],"y":[null,null]}}"#,
        ),
    ])
}

/// A list of targets keeps what it answered before: padding the document ahead of them would
/// change what the others delete.
#[test]
fn a_list_of_targets_is_left_as_before_8675() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    assert_rows(&[
        (one, "del((.a[3] | select(false)), .a[])", r#"{"a":[]}"#),
        (
            r#"{"a":null}"#,
            "del((.a[3] | select(false)), .a[])",
            r#"{"a":[]}"#,
        ),
        (
            one,
            "del((.a[3] | select(false)), (.a[] | select(. == null)))",
            one,
        ),
        (one, "del(.a[3] | select(true))", r#"{"a":[1,null,null]}"#),
    ])
}

#[test]
fn a_walk_that_indexes_nothing_pads_nothing_8675() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    assert_rows(&[
        (one, "del(.c[2] | select(false))", one),
        (one, "del(.a[-1] | select(false))", one),
        (one, "del(.a[0][1] | select(false))", one),
        (r#"{"a":[]}"#, "del(.a[0] | [])", r#"{"a":[]}"#),
    ])
}

#[test]
fn an_error_after_a_slice_of_nothing_still_raises_8675() -> Result<()> {
    let (out, code) = run_yq_stdin(
        r#"1 as $i | del(.a[3][$i:] | error("z"))"#,
        r#"{"b":1}"#,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((out.as_str(), code), ("", 1));
    Ok(())
}
