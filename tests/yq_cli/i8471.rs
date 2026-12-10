//! #8471: `del()` of a slice that follows an index past the end of a sequence. yq's `del(P[S:E])`
//! is `del(P)` whether or not `P` is there, so its walk pads the sequence up to the index and then
//! deletes that slot; `succinctly yq` kept it, one `null` more than yq, and with a second target
//! left an empty sequence in it. A path that goes on past the slice pads and deletes nothing.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

fn assert_del(filter: &str, input: &str, expected: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
    assert_eq!(
        (out.trim_end(), code),
        (expected, 0),
        "{filter} over {input:?}"
    );
    Ok(())
}

#[test]
fn a_slice_ending_the_path_deletes_the_padded_slot_8471() -> Result<()> {
    for (filter, input, expected) in [
        ("del(.a[1][1:])", "a: [1]\n", r#"{"a":[1]}"#),
        ("1 as $i | del(.a[1][$i:])", "a: [1]\n", r#"{"a":[1]}"#),
        ("1 as $i | del(.a[0][$i:])", "a: []\n", r#"{"a":[]}"#),
        (
            "del(.[0].a[5][1:])",
            "- a: [1]\n",
            r#"[{"a":[1,null,null,null,null]}]"#,
        ),
        ("del(.a[3][1:])", "a: [1]\n", r#"{"a":[1,null,null]}"#),
        ("del(.a[3][1:][0:1])", "a: [1]\n", r#"{"a":[1,null,null]}"#),
        ("del(.a[3][1:], .a[0])", "a: [1]\n", r#"{"a":[null,null]}"#),
        ("del(.a[0], .a[3][1:])", "a: [1]\n", r#"{"a":[null,null]}"#),
        // Through an alias the anchor's sequence is the one walked.
        (
            "del(.y[2][1:], .x[0])",
            "x: &anc [1, 2]\ny: *anc\n",
            r#"{"x":[2],"y":[2]}"#,
        ),
    ] {
        assert_del(filter, input, expected)?;
    }
    Ok(())
}

#[test]
fn a_path_that_goes_on_past_the_slice_pads_and_deletes_nothing_8471() -> Result<()> {
    for (filter, input, expected) in [
        (
            "del(.a[3][1:][0])",
            "a: [1]\n",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            "1 as $i | del(.a[3][$i:][0])",
            "a: [1]\n",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            "del(.a[3][1:][0], .a[0])",
            "a: [1]\n",
            r#"{"a":[null,null,null]}"#,
        ),
        ("del(.[1].a[1:][0])", "- a: [1]\n", r#"[{"a":[1]},null]"#),
        (
            "del(.a[3][1:][])",
            "a: [1]\n",
            r#"{"a":[1,null,null,null]}"#,
        ),
        // Nothing is padded where the walk stays inside the document, or never reaches a sequence.
        ("del(.a[1:][0])", "a: [1]\n", r#"{"a":[1]}"#),
        ("del(.a[3][1:][0])", "b: 1\n", r#"{"b":1}"#),
        // An integer key under a numeric index is not sliced.
        (
            "del(.a[1][1:])",
            "a: {1: [1, 2, 3]}\n",
            r#"{"a":{"1":[1,2,3]}}"#,
        ),
        // A numeric index on a mapping is its member, which is left as it was.
        (
            "del(.[0][1:][0])",
            "\"0\": {x: 1, \"\": 2}\n",
            r#"{"0":{"x":1,"":2}}"#,
        ),
    ] {
        assert_del(filter, input, expected)?;
    }
    Ok(())
}
