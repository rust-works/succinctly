//! #8769: a write through a mapping that merges a wide source looked up each merged key by
//! scanning the whole source, so it was quadratic in the key count.

use crate::run_yq_stdin;

/// `m0` with `n` keys, then `a` merging it.
fn wide(n: usize) -> String {
    let mut doc = String::from("m0: &m0\n");
    for i in 0..n {
        doc.push_str(&format!("  k{i}: {i}\n"));
    }
    doc.push_str("a:\n  <<: *m0\n  z: 1\n");
    doc
}

#[test]
fn a_write_through_a_merge_of_a_wide_mapping_finishes_8769() -> anyhow::Result<()> {
    // 40,000 keys took minutes when each merged key scanned the source.
    let (out, code) = run_yq_stdin(".a.z = 2 | .a.k39999", &wide(40_000), &["-o=json", "-I=0"])?;
    assert_eq!((out.trim_end(), code), ("39999", 0));
    let (out, code) = run_yq_stdin(".a.k7 = 0 | .a.k7", &wide(40_000), &["-o=json", "-I=0"])?;
    assert_eq!((out.trim_end(), code), ("0", 0));
    Ok(())
}

#[test]
fn the_source_each_key_is_written_through_is_still_the_last_that_holds_it_8769(
) -> anyhow::Result<()> {
    // yq renders `z` from `a` and writes it through `b`, the last source that holds it.
    let input = "a: &a {z: 1, y: 1}\nb: &b {z: 2}\nitem:\n  <<: [*a, *b]\n";
    let (out, code) = run_yq_stdin(".item.z = 9", input, &["-o=json", "-I=0"])?;
    assert_eq!(code, 0);
    assert_eq!(
        out.trim_end(),
        r#"{"a":{"z":1,"y":1},"b":{"z":9},"item":{"z":1,"y":1}}"#
    );
    Ok(())
}
