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
        (r#"(.c | (.d | key)) += "z""#, "can only be assigned with"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(needle), "{filter}: {err}");
    }
    Ok(())
}
