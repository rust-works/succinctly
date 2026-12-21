//! #9236: `to_entries` over a mapping with a number, bool or null key dropped every comment of the
//! document. The replay that places them lists a key as its text where the result types it (`1: 5`
//! is the key `1`, not `"1"`), so it never matched the result and was discarded whole. Every row is
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, flags, output of to_entries)`.
const ROWS: &[(&str, &[&str], &str)] = &[
    (
        "b: 0 # c0\n# h\n1: 5 # c1\n",
        &[],
        "- key: b\n  value: 0 # c0\n- key: 1\n  # h\n  value: 5 # c1\n",
    ),
    (
        "b: 0 # c0\n# h\n1: 5 # c1\n",
        &["-P"],
        "- key: b\n  value: 0 # c0\n- key: 1\n  # h\n  value: 5 # c1\n",
    ),
    // Every key a number: the head comment of the document stays above the first entry.
    (
        "# top\n3: x\n1: y # one\n# h\n2: z\n",
        &[],
        "# top\n- key: 3\n  value: x\n- key: 1\n  value: y # one\n- key: 2\n  # h\n  value: z\n",
    ),
    // Bool, null and float keys, a quoted and a tagged number, an anchor and its alias.
    (
        "b: 0 # c0\ntrue: 1 # t\n# h2\nnull: 2\n1.5: 3 # f\n\"7\": 4 # q\nx: &A 1 # anchor\n-3: *A\n!!str 8: 5 # tag\n",
        &[],
        "- key: b\n  value: 0 # c0\n- key: true\n  value: 1 # t\n- key: null\n  # h2\n  value: 2\n- key: 1.5\n  value: 3 # f\n- key: \"7\"\n  value: 4 # q\n- key: x\n  value: &A 1 # anchor\n- key: -3\n  value: *A\n- key: !!str 8\n  value: 5 # tag\n",
    ),
];

#[test]
fn test_to_entries_keeps_comments_with_a_typed_key_9236() -> Result<()> {
    for (doc, flags, want) in ROWS {
        let (stdout, code) = run_yq_stdin("to_entries", doc, flags)?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{doc:?} {flags:?}");
    }
    Ok(())
}

/// Two keys with the same text: each entry prints its own key's tag, and the number key never gets
/// the string's (which printed it as a string). Captured from yq v4.53.3.
#[test]
fn test_to_entries_does_not_give_a_number_key_the_tag_of_a_same_text_key_9236() -> Result<()> {
    for (doc, want) in [
        (
            "!!str 1: 5 # s\n1: 6 # n\n",
            "- key: !!str 1\n  value: 5 # s\n- key: 1\n  value: 6 # n\n",
        ),
        (
            "1: 5 # s\n!!str 1: 6 # n\n",
            "- key: 1\n  value: 5 # s\n- key: !!str 1\n  value: 6 # n\n",
        ),
        (
            "\"1\": 5 # s\n1: 6 # n\n",
            "- key: \"1\"\n  value: 5 # s\n- key: 1\n  value: 6 # n\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin("to_entries", doc, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{doc:?}");
    }
    Ok(())
}
