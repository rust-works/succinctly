//! #8498: a collection that is a sequence item keeps the item's head comment, and a flow item its
//! foot, when it is printed as its own result (`.a[1]`, `.a[]`, `select`); `succinctly yq` dropped
//! both. A scalar item's comments and a mapping value's are not printed, as before.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str =
    "a:\n  - x1\n  # h2\n  - k: v # l2\n    j: w\n  # h3\n  - [p, q] # l3\n  # foot a\n";

fn assert_yq(filter: &str, input: &str, args: &[&str], expected: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!(
        (out.as_str(), code),
        (expected, 0),
        "{args:?} {filter} over {input:?}"
    );
    Ok(())
}

#[test]
fn a_collection_item_keeps_its_comments_as_its_own_result_8498() -> Result<()> {
    for (filter, input, expected) in [
        (
            ".a[]",
            DOC,
            "x1\n# h2\nk: v # l2\nj: w\n# h3\n[p, q] # l3\n# foot a\n",
        ),
        (".a[1]", DOC, "# h2\nk: v # l2\nj: w\n"),
        (".a[2]", DOC, "# h3\n[p, q] # l3\n# foot a\n"),
        (".a[2] | select(true)", DOC, "# h3\n[p, q] # l3\n# foot a\n"),
        (
            ".[]",
            "- 1\n# h\n- !t {k: 1}\n# h2\n- &y [1]\n# f\n",
            "1\n# h\n!t {k: 1}\n# h2\n&y [1]\n# f\n",
        ),
        // The head goes above the comment moved off the item's dash.
        (
            ".[2]",
            "- 1\n- # dash\n  k: 1\n# between\n- # dash2\n  j: 2\n",
            "# between\n# dash2\nj: 2\n",
        ),
        // A block item's anchor line goes above them both.
        (
            ".[1]",
            "- 1\n# h\n- # d\n  &y\n  k: 1\n",
            "&y\n# h\n# d\nk: 1\n",
        ),
    ] {
        assert_yq(filter, input, &[], expected)?;
    }
    Ok(())
}

#[test]
fn a_scalar_item_the_header_and_a_mapping_value_print_no_comment_lines_8498() -> Result<()> {
    for (filter, input, expected) in [
        (".[1]", "- 1\n# h\n- x\n# f\n- null\n", "x\n"),
        (".[0]", "# h\n- {a: 1}\n", "{a: 1}\n"),
        (".c.d", "c:\n  # h\n  d: {e: 1}\n  # f\n", "{e: 1}\n"),
    ] {
        assert_yq(filter, input, &[], expected)?;
    }
    Ok(())
}

/// The encoders write the same node, so the item's comments appear once.
#[test]
fn an_encoded_collection_item_prints_its_comments_once_8498() -> Result<()> {
    let flow = "- 1\n# h\n- {k: 1}\n# f\n";
    for (filter, input, expected) in [
        (".a[1] | to_yaml", DOC, "\"# h2\\nk: v # l2\\nj: w\\n\"\n"),
        (
            ".a[2] | to_yaml",
            DOC,
            "\"# h3\\n[p, q] # l3\\n# foot a\\n\"\n",
        ),
        (".[1] | @yaml", flow, "\"# h\\n{k: 1}\\n# f\\n\"\n"),
        (".[1] | tostring", flow, "\"# h\\n{k: 1}\\n# f\"\n"),
    ] {
        assert_yq(filter, input, &["-o=json"], expected)?;
    }
    Ok(())
}
