//! #8560: yq's `alias` answers a node's `Value`. After `+`, `-`, `+=` or `-=` the result is a copy
//! of the left operand's node (it keeps that node's anchor and comments), but its `Value` is the
//! result's: `.a + 1 | alias` is `"6"`, not the left operand's `"5"`. An alias node keeps its name
//! (`.b + 1 | alias` over `b: *x` is `"x"`). Every row is captured from yq v4.53.3
//! (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;

/// `(input, filter, stdout)`.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    ("a: 5", ".a + 1 | alias", "\"6\"\n"),
    ("a: 5", "(.a + 1) | alias", "\"6\"\n"),
    ("a: 5", ".a - 1 | alias", "\"4\"\n"),
    ("a: x", ".a + \"y\" | alias", "\"xy\"\n"),
    ("a: 5", ".a += 1 | .a | alias", "\"6\"\n"),
    ("a: 5", ".a -= 1 | .a | alias", "\"4\"\n"),
    ("a: 1.50", ".a + 1 | alias", "\"2.5\"\n"),
    ("[5, 6]", ".[0] + .[1] | alias", "\"11\"\n"),
    ("a: x\nb: y", ".a + .b | alias", "\"xy\"\n"),
    ("a: 5", ".a + 1 | alias | length", "1\n"),
    // A `null` on the left takes the right operand's node, so its text.
    ("n:", ".n + .n | alias", "\"\"\n"),
    ("tl: ~", ".tl + .tl | alias", "\"~\"\n"),
    ("n:", ".n + 1 | alias", "\"1\"\n"),
    // Radix and underscore spellings: the computed number is spelled as `tostring` spells it.
    ("h: 0x10", ".h + 1 | alias", "\"0x11\"\n"),
    ("h: 0x10", ".h - 1 | alias", "\"0xF\"\n"),
    ("h: 0x10", ".h += 1 | .h | alias", "\"0x11\"\n"),
    ("o: 0o17", ".o + 1 | alias", "\"0o20\"\n"),
    ("u: 1_000", ".u + 1 | alias", "\"1001\"\n"),
    // Unchanged: the node itself, a product, a bound result and an alias node.
    ("a: 1.50", ".a | alias", "\"1.50\"\n"),
    ("a: 5", ".a * 2 | alias", "\"10\"\n"),
    // A computed float or integer is its `tostring`, not the bridge's token (`3e0e0`).
    ("a: 1.50", ".a * 2 | alias", "\"3\"\n"),
    ("a: 1.50", "(.a + 1) as $x | $x | alias", "\"2.5\"\n"),
    ("a: 5", "(.a + 1) as $x | $x | alias", "\"6\"\n"),
    ("a: &x 5\nb: *x", ".b | alias", "\"x\"\n"),
    ("a: &x 5\nb: *x", ".b + 1 | alias", "\"x\"\n"),
    ("a: &x 5\nb: *x", ".a + 1 | alias", "\"6\"\n"),
    // The result keeps the node's other metadata.
    ("b: &y 5 # c", ".b + 1 | anchor", "\"y\"\n"),
    ("b: &y 5 # c", ".b - 1 | anchor", "\"y\"\n"),
    ("b: &y 5 # c", ".b + 1 | line_comment", "\"c\"\n"),
];

#[test]
fn alias_after_plus_or_minus_reads_the_result_8560() -> Result<()> {
    for (input, filter, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}
