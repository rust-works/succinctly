//! #7069: a key target spelled in parts, `(.c | (.d | key))`, or in a `with` or `|=` body is the key node of
//! `.c.d`, as `(.c.d | key)` is. A write to one was dropped without a word. The rows are live yq v4.53.3 captures.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "\"a\": 1\nc:\n  \"d\": 2\n";

/// `(filter, yq's output)`.
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (r#"with(.c; (.d | key) line_comment = "x")"#, "\"a\": 1\nc:\n  \"d\": 2 # x\n"),
    (r#"with(.c; (.d | key) head_comment = "x")"#, "\"a\": 1\nc:\n  # x\n  \"d\": 2\n"),
    (r#"with(.c; (.d | key) foot_comment = "x")"#, "\"a\": 1\nc:\n  \"d\": 2\n  # x\n"),
    (r#"with(.c.d; (. | key) line_comment = "x")"#, "\"a\": 1\nc:\n  \"d\": 2 # x\n"),
    (r#".c |= ((.d | key) line_comment = "x")"#, "\"a\": 1\nc:\n  \"d\": 2 # x\n"),
    (r#"(.c | (.d | key)) line_comment = "x""#, "\"a\": 1\nc:\n  \"d\": 2 # x\n"),
    (r#"(.c | (.d | (key))) line_comment = "x""#, "\"a\": 1\nc:\n  \"d\": 2 # x\n"),
    (r#"(.c | (.d | key)) = "z""#, "\"a\": 1\nc:\n  \"z\": 2\n"),
    (r#"(.c | (.d | (. | key))) = "z""#, "\"a\": 1\nc:\n  \"z\": 2\n"),
    (r#"(.c | (.d | key)) |= "z""#, "\"a\": 1\nc:\n  \"z\": 2\n"),
    (r#"(.c | (.d | key)) |= . + "z""#, "\"a\": 1\nc:\n  \"dz\": 2\n"),
    (r#"((.c | (.d | key)), .a) = "z""#, "\"a\": z\nc:\n  \"z\": 2\n"),
    (r#"(.c[] | (select(. == 2) | key)) line_comment = "x""#, "\"a\": 1\nc:\n  \"d\": 2 # x\n"),
    (r#"(.c[] | (select(. == 3) | key)) line_comment = "x""#, "\"a\": 1\nc:\n  \"d\": 2\n"),
    (r#"(.c | (.zz | key)) = "z""#, "\"a\": 1\nc:\n  \"d\": 2\n  z: null\n"),
];

#[test]
fn a_key_target_in_parts_is_written_7069() -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, want) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        if (out.as_str(), code) != (*want, 0) {
            wrong.push(format!(
                "{filter}: exit {code} {err}\n got {out:?}\nwant {want:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// What `(.c.d | key)` does not take is refused in the other spellings too, where yq writes it.
#[test]
fn a_key_target_in_parts_is_refused_as_the_plain_one_is_7069() -> Result<()> {
    let slots = "only supported with the comment slots";
    for (filter, needle) in [
        (r#"(.c.d | key) style = """#, slots),
        (r#"(.c | (.d | key)) style = """#, slots),
        (r#"(.c | ((.d | key), .d)) style = """#, slots),
        (r#"with(.c; (.d | key) style = "")"#, slots),
        (r#"with(.c.d; (. | key) style = "single")"#, slots),
        (r#"with(.c.d; key style = "single")"#, slots),
        (r#".c |= ((.d | key) style = "")"#, slots),
        (r#"with(.c; (.d | key) tag = "!foo")"#, slots),
        (r#"(.c | (.d | key)) anchor = "x""#, slots),
        (r#"(.c | (.d | key)) -= "z""#, "can only be assigned with"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(needle), "{filter}: {err}");
    }
    Ok(())
}

/// A step that reads a position is not read as part of a key target: it would select keys yq does not.
/// yq leaves the document as it is in every row but the seventh, which it writes on `e` and which is
/// dropped here.
#[test]
fn a_key_target_in_parts_that_reads_a_position_writes_nothing_7069() -> Result<()> {
    let doc = "a:\n  p:\n    n: 1\n  x: 1\nc:\n  d: 2\n  e: 3\n";
    for filter in [
        r#"(.a[] | (select((parent | .x) != 1) | key)) line_comment = "z""#,
        r#"(.a[] | (select(path[0] != "a") | key)) line_comment = "z""#,
        r#"with(.c[]; (select((parent | .d) != 2) | key) line_comment = "z")"#,
        r#".c[] |= ((select((parent | .d) != 2) | key) line_comment = "z")"#,
        r#"(.c[] | (select((parent | .d) != 2) | key)) |= . + "z""#,
        r#"(.c[] | (select(path[0] != "c") | key)) |= . + "z""#,
        r#"(.c[] | (select(key != "d") | key)) line_comment = "z""#,
        r#"(.c[] | (select(key == "x") | key)) |= . + "z""#,
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (doc, 0), "{filter}: {err}");
    }
    Ok(())
}
