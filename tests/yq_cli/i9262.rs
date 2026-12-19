//! #9262: `from_entries`, and `with_entries` through it, dropped a key's explicit tag, so
//! `!!str 1` came back as an integer key. Every row is yq v4.53.3's output.

use anyhow::Result;

use crate::run_yq_stdin;

#[test]
fn from_entries_keeps_a_keys_tag_9262() -> Result<()> {
    for document in [
        "!!str 1: b\n",
        "!t x: b\n",
        "!!int 1: b\n",
        "!<tag:x> k: 1\n",
        "m:\n  !t k: [1]\n",
        // Each of two keys with one text keeps its own.
        "!!str true: a\ntrue: b\n",
        "true: a\n!!str true: b\n",
    ] {
        for filter in ["with_entries(.)", "to_entries | from_entries"] {
            if filter == "with_entries(.)" || !document.starts_with('m') {
                let (stdout, code) = run_yq_stdin(filter, document, &[])?;
                assert_eq!((stdout.as_str(), code), (document, 0), "{filter}");
            }
        }
    }
    let (stdout, code) = run_yq_stdin("with_entries(.value = 2)", "!!str 1: b\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("!!str 1: 2\n", 0));
    // A key written over keeps the tag too.
    let (stdout, code) = run_yq_stdin("with_entries(.key = \"y\")", "!!str 1: b\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("!!str y: b\n", 0));
    Ok(())
}
