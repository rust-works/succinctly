//! #9171: a constructed mapping that writes a key twice, `{"a": .p, "a": .q}`, keeps the
//! presentation of the one entry it has. Expected values are yq v4.53.3 captures.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "p: 'one' # cp\nq: \"two\" # cq\nr: three\nn: 5 # cn\nz: ~\nt: !x 4 # ct\nan: &z \"z\" # cz\nts: 2020-01-01\n";

#[test]
fn test_repeated_key_merges_presentation_9171() -> Result<()> {
    for (filter, expected) in [
        // The last value, the first quoted style, the last line comment.
        (r#"{"a": .p, "a": .q}"#, "a: 'two' # cq\n"),
        (r#"{"a": .q, "a": .p}"#, "a: \"one\" # cp\n"),
        (r#"{"a": .p, "a": .r}"#, "a: 'three' # cp\n"),
        (r#"{"a": .r, "a": .p}"#, "a: 'one' # cp\n"),
        // A value that is not a string is written as it was, and ends the quoted style.
        (r#"{"a": .p, "a": .n}"#, "a: 5 # cn\n"),
        (r#"{"a": .p, "a": .z}"#, "a: ~ # cp\n"),
        (r#"{"a": .q, "a": .n, "a": .r}"#, "a: three # cn\n"),
        (r#"{"a": .q, "a": .n, "a": .p}"#, "a: 'one' # cp\n"),
        // The entry stays where the key first appears, also in an enclosing construction.
        (
            r#"{"a": .p, "b": .r, "a": .q}"#,
            "a: 'two' # cq\nb: three\n",
        ),
        (r#"[{"a": .p, "a": .q}]"#, "- a: 'two' # cq\n"),
        (r#"{"x": {"a": .p, "a": .q}}"#, "x:\n  a: 'two' # cq\n"),
        // Tagged, anchored, and absent values keep yq's presentation (#9171).
        (r#"{"a": .p, "a": .t}"#, "a: !x 4 # ct\n"),
        (r#"{"a": .p, "a": .an}"#, "a: &z 'z' # cz\n"),
        (r#"{"a": .p, "a": .nope}"#, "a: null # cp\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

/// A computed value, an earlier custom-tagged value, and a plain string that go-yaml does not read
/// as `!!str` keep the plain result: no node's comment is put on the entry.
#[test]
fn test_repeated_key_left_plain_9171() -> Result<()> {
    for (filter, value) in [
        (r#"{"a": .t, "a": .p}"#, "one"),
        (r#"{"a": .p, "a": (.q + "x")}"#, "twox"),
        (r#"{"a": .p, "a": .ts}"#, "2020-01-01"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert!(
            stdout.starts_with("a: ") && stdout.contains(value) && !stdout.contains('#'),
            "{filter}: {stdout}"
        );
    }
    Ok(())
}
