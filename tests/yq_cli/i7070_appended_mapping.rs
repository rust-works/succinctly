//! #7070: a mapping appended by itself takes the flow or block style of the sequence's first item,
//! and keeps its own in an empty sequence.
//!
//! Expected outputs are yq v4.53.3's on the same input and filter.

use crate::run_yq_stdin;

fn check(input: &str, filter: &str, want: &str) {
    let (out, code) = run_yq_stdin(filter, input, &[]).expect("yq runs");
    assert_eq!(code, 0, "{filter} over {input}: {out}");
    assert_eq!(out, want, "{filter} over {input}");
}

#[test]
fn a_mapping_appended_to_an_empty_sequence_keeps_its_style_7070() {
    let input = "a: []\nb: {k: 1} # c\n";
    let want = "a:\n  - {k: 1} # c\nb: {k: 1} # c\n";
    check(input, ".a += .b", want);
    check(input, ".a = .a + .b", want);
    check(
        input,
        ".a += .b | .a += .b",
        "a:\n  - {k: 1} # c\n  - {k: 1} # c\nb: {k: 1} # c\n",
    );
    check(
        "a: []\nb:\n  k: 1 # c\n",
        ".a += .b",
        "a:\n  - k: 1 # c\nb:\n  k: 1 # c\n",
    );
}

#[test]
fn a_mapping_appended_after_a_flow_item_is_flow_7070() {
    for first in ["{z: 1}", "[1]"] {
        let input = format!("a:\n  - {first}\nb:\n  k: 1\n");
        let want = format!("a:\n  - {first}\n  - {{k: 1}}\nb:\n  k: 1\n");
        check(&input, ".a += .b", &want);
        check(&input, ".a = .a + .b", &want);
    }
}

#[test]
fn a_mapping_appended_after_a_scalar_or_block_item_is_block_7070() {
    for first in ["q", "\"q\"", "z: 1"] {
        let input = format!("a:\n  - {first}\nb: {{k: 1}}\n");
        let want = format!("a:\n  - {first}\n  - k: 1\nb: {{k: 1}}\n");
        check(&input, ".a += .b", &want);
        check(&input, ".a = .a + .b", &want);
    }
}
