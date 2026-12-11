//! #8711 (item 3): a mapping copied out of a sequence item keeps the head comment above the item,
//! above its first key. Every expectation was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

fn yq(filter: &str, doc: &str) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!(code, 0, "{filter} over {doc:?}");
    Ok(out)
}

const DOC: &str = "a:\n  # one\n  - k: 'x' # kx\n";

#[test]
fn a_copy_of_an_item_keeps_its_head_comment_8711() -> Result<()> {
    let want = "a:\n  # one\n  - k: 'x' # kx\nc:\n  # one\n  k: 'x' # kx\n";
    assert_eq!(yq(".c = .a[0]", DOC)?, want);
    assert_eq!(yq(".a[0] as $x | .c = $x", DOC)?, want);
    Ok(())
}

#[test]
fn the_second_item_brings_the_comment_above_it_8711() -> Result<()> {
    assert_eq!(
        yq(".c = .a[1]", "a:\n  - k: 1\n  # foot\n  - k: 2\nb: 1\n")?,
        "a:\n  - k: 1\n  # foot\n  - k: 2\nb: 1\nc:\n  # foot\n  k: 2\n"
    );
    Ok(())
}

#[test]
fn a_mapping_values_head_stays_with_its_key_8711() -> Result<()> {
    assert_eq!(
        yq(".c = .a", "# top\na:\n  k: 1\n")?,
        "# top\na:\n  k: 1\nc:\n  k: 1\n"
    );
    Ok(())
}
