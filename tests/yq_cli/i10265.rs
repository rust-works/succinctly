//! #10265: `with(PATH | key; . = NAME)` renames the key, where succinctly did nothing. Every
//! expected output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "# h\nc: 1 # one\nm:\n  k: 2\nl:\n  - a: 1\n    b: 2\n  - a: 3\n";

const RENAMED_C: &str = "# h\nd: 1 # one\nm:\n  k: 2\nl:\n  - a: 1\n    b: 2\n  - a: 3\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_write_to_a_key_in_with_renames_it_10265() -> Result<()> {
    check(&[
        (r#"with(.c | key; . = "d")"#, RENAMED_C),
        (r#"with(.c | key; . |= "d")"#, RENAMED_C),
        (r#"with(.c | key; (. = "d"))"#, RENAMED_C),
        (
            r#"with(.c | key; . += "z")"#,
            "# h\ncz: 1 # one\nm:\n  k: 2\nl:\n  - a: 1\n    b: 2\n  - a: 3\n",
        ),
        (
            r#"with(.c | key; . = . + "z")"#,
            "# h\ncz: 1 # one\nm:\n  k: 2\nl:\n  - a: 1\n    b: 2\n  - a: 3\n",
        ),
        (
            r#"with(.m | (.k | key); . = "d")"#,
            "# h\nc: 1 # one\nm:\n  d: 2\nl:\n  - a: 1\n    b: 2\n  - a: 3\n",
        ),
        (
            r#"with(.l[].a | key; . = "d")"#,
            "# h\nc: 1 # one\nm:\n  k: 2\nl:\n  - d: 1\n    b: 2\n  - d: 3\n",
        ),
        (
            r#"with(.m.zz | key; . = "d")"#,
            "# h\nc: 1 # one\nm:\n  k: 2\n  d: null\nl:\n  - a: 1\n    b: 2\n  - a: 3\n",
        ),
    ])
}

#[test]
fn a_name_that_answers_nothing_leaves_the_key_10265() -> Result<()> {
    check(&[
        ("with(.c | key; . = .m)", DOC),
        ("with(.c | key; . = .)", DOC),
        (r#"with(.c | key; . = ("a", "b"))"#, DOC),
        (r#"with(.c | key; . |= select(. == "z"))"#, DOC),
    ])
}
