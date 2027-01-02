//! #10223: `(PATH | key | select(. == "a")) = "q"` renames the keys it selects, as
//! `(PATH | select(key == "a") | key) = "q"` does; `succinctly yq` left the document as it was.
//! The rows of the first test are live yq v4.53.3 captures, run over stdin and with `-i`.

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

const ISSUE: &str = "a: 1\nc: {d: {x: 1}}\n";

/// Comments, quoted keys, flow and block collections, a tag and an anchor.
const DOC: &str = concat!(
    "# head\n",
    "a: 1 # one\n",
    "\"b\": {a: \"s\", x: 1} # two\n",
    "'bb':\n",
    "  # in\n",
    "  - a: !t 5\n",
    "# foot\n",
    "c d: &anc z\n",
);

/// Keys that are no strings, and one that only looks like a number.
const TYPES: &str = concat!(
    "true: 1 # c\n",
    "~: 2\n",
    "1.50: 3\n",
    "\"1\": 4\n",
    "2020-01-01: 5\n",
    "b: 6\n",
);

/// The keys are renamed in place and keep their quoting and comments.
#[test]
fn test_a_write_to_selected_keys_renames_them_10223() -> Result<()> {
    for (input, filter, want) in [
        (ISSUE, r#"(.. | key | select(. == "x")) = "y""#, "a: 1\nc: {d: {y: 1}}\n"),
        (ISSUE, r#"(.c.d.x | key | select(. == "x")) |= "y""#, "a: 1\nc: {d: {y: 1}}\n"),
        (DOC, r#"(.[] | key | select(. == "a")) = "q""#, "# head\nq: 1 # one\n\"b\": {a: \"s\", x: 1} # two\n'bb':\n  # in\n  - a: !t 5\n# foot\nc d: &anc z\n"),
        (DOC, r#"(.. | key | select(. == "a")) = "true""#, "# head\n\"true\": 1 # one\n\"b\": {\"true\": \"s\", x: 1} # two\n'bb':\n  # in\n  - \"true\": !t 5\n# foot\nc d: &anc z\n"),
        (DOC, r#"(.. | key | select(. == "b*")) |= "k_" + . + "s""#, "# head\na: 1 # one\n\"k_bs\": {a: \"s\", x: 1} # two\n'k_bbs':\n  # in\n  - a: !t 5\n# foot\nc d: &anc z\n"),
        (DOC, r#"(.b | .. | key | select(. == "a" or "x" == .)) |= (. + "z")"#, "# head\na: 1 # one\n\"b\": {az: \"s\", xz: 1} # two\n'bb':\n  # in\n  - a: !t 5\n# foot\nc d: &anc z\n"),
        (DOC, r#"(.b[] | key | select(. != "a")) = 5"#, "# head\na: 1 # one\n\"b\": {a: \"s\", 5: 1} # two\n'bb':\n  # in\n  - a: !t 5\n# foot\nc d: &anc z\n"),
        (DOC, r#"(.b.a | key | select((. == "b") | not) | select(. != "x")) = "q""#, "# head\na: 1 # one\n\"b\": {q: \"s\", x: 1} # two\n'bb':\n  # in\n  - a: !t 5\n# foot\nc d: &anc z\n"),
        (DOC, r#"(.[] | key | select(. == "zz")) = "q""#, "# head\na: 1 # one\n\"b\": {a: \"s\", x: 1} # two\n'bb':\n  # in\n  - a: !t 5\n# foot\nc d: &anc z\n"),
        (DOC, r#"(.b.zz | key | select(. == "zz")) = "q""#, "# head\na: 1 # one\n\"b\": {a: \"s\", x: 1, q: null} # two\n'bb':\n  # in\n  - a: !t 5\n# foot\nc d: &anc z\n"),
        (DOC, r#"(.a | key | select(. == "a")) = "q" | (.q | key | select(. == "q")) |= . + "r""#, "# head\nqr: 1 # one\n\"b\": {a: \"s\", x: 1} # two\n'bb':\n  # in\n  - a: !t 5\n# foot\nc d: &anc z\n"),
        (TYPES, r#"(.[] | key | select(. == "true")) = "q""#, "q: 1 # c\n~: 2\n1.50: 3\n\"1\": 4\n2020-01-01: 5\nb: 6\n"),
        (TYPES, r#"(.[] | key | select(. == "1")) = "q""#, "true: 1 # c\n~: 2\n1.50: 3\n\"q\": 4\n2020-01-01: 5\nb: 6\n"),
        (TYPES, r#"(.[] | key | select(. == "2020*")) = "q""#, "true: 1 # c\n~: 2\n1.50: 3\n\"1\": 4\nq: 5\nb: 6\n"),
        (TYPES, r#"(.[] | key | select(. != "true" and . != "1*" and . != "2*" and . != "b")) = "q""#, "true: 1 # c\nq: 2\n1.50: 3\n\"1\": 4\n2020-01-01: 5\nb: 6\n"),
        ("a: 1 # c\n---\nb: 2\n---\n- a: 1\n- 3\n", r#"(.. | key | select(. == "a")) = "q""#, "q: 1 # c\n---\nb: 2\n---\n- q: 1\n- 3\n"),
    ] {
        assert_eq!(
            run_yq_stdin(filter, input, &[])?,
            (want.to_string(), 0),
            "{filter} over {input:?}"
        );
        let file = NamedTempFile::new()?;
        std::fs::write(file.path(), input)?;
        let path = file.path().to_str().expect("utf-8 temp path");
        assert_eq!(run_yq_file(filter, path, &["-i"])?, (String::new(), 0));
        assert_eq!(
            std::fs::read_to_string(file.path())?,
            want,
            "-i {filter} over {input:?}"
        );
    }
    Ok(())
}

/// JSON output of the renamed document, which is yq's too.
#[test]
fn test_selected_keys_are_renamed_for_json_output_10223() -> Result<()> {
    assert_eq!(
        run_yq_stdin(
            r#"(.. | key | select(. == "x")) = "y""#,
            ISSUE,
            &["-o", "json", "-I0"]
        )?,
        ("{\"a\":1,\"c\":{\"d\":{\"y\":1}}}\n".to_string(), 0)
    );
    Ok(())
}

/// A name that another member has is refused, as for `(.a | key) = "b"`. yq keeps both entries.
#[test]
fn test_a_selected_key_is_not_renamed_to_a_sibling_10223() -> Result<()> {
    let filter = r#"(.[] | key | select(. == "a")) = "b""#;
    let (output, code) = run_yq_stdin(filter, "a: 1\nb: 2\n", &[])?;
    assert_eq!((output.as_str(), code), ("", 1));
    Ok(())
}

/// What is not read this way writes nothing, as before: a document with an alias, a null or boolean
/// key that a test or a new name would read as its text, a `.` that is not the key, any other test,
/// name, path or stage, and other writes. yq renames or writes in most of these rows.
#[test]
fn test_keys_are_left_where_the_select_is_not_read_10223() -> Result<()> {
    for (input, filter, want) in [
        (
            "x: &x {a: 1}\ny: *x\n",
            r#"(.. | key | select(. == "a")) = "q""#,
            "x: &x {a: 1}\ny: *x\n",
        ),
        (
            "b: 1 # c\n~: 2\n",
            r#"(.[] | key | select(. == "~")) = "q""#,
            "b: 1 # c\n~: 2\n",
        ),
        (
            "b: 1 # c\n~: 2\n",
            r#"(.[] | key | select(. != "b")) |= . + "q""#,
            "b: 1 # c\n~: 2\n",
        ),
        (
            "true: 1 # c\nb: 2\n",
            r#"(.[] | key | select(. == "true")) |= . + "q""#,
            "true: 1 # c\nb: 2\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"(.[] | key | select(key == "a")) = "q""#,
            "a: 1 # c\nb: 2\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"(.[] | key | select(.a == "a")) = "q""#,
            "a: 1 # c\nb: 2\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"(.[] | key | select(. == "a" | . == "true")) = "q""#,
            "a: 1 # c\nb: 2\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"(.[] | key | select(test("a"))) = "q""#,
            "a: 1 # c\nb: 2\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"(.[] | key | select(tag == "!!str" and . == "a")) = "q""#,
            "a: 1 # c\nb: 2\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"(.[] | key | select(. == "a")) = null"#,
            "a: 1 # c\nb: 2\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#""a" as $n | (.[] | key | select(. == $n)) = "q""#,
            "a: 1 # c\nb: 2\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"(.[] | key | select(. == "a")) = "q" | .b = 3"#,
            "a: 1 # c\nb: 3\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"(.[0] | key | select(. == "a")) = "q""#,
            "a: 1 # c\nb: 2\n",
        ),
        (
            "a: {b: 1} # c\n",
            r#"with(.a; (.b | key | select(. == "b")) = "q")"#,
            "a: {b: 1} # c\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"del(.[] | key | select(. == "a"))"#,
            "a: 1 # c\nb: 2\n",
        ),
        (
            "a: 1 # c\nb: 2\n",
            r#"(.[] | key | select(. == "a")) line_comment = "q""#,
            "a: 1 # c\nb: 2\n",
        ),
    ] {
        assert_eq!(
            run_yq_stdin(filter, input, &[])?,
            (want.to_string(), 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}
