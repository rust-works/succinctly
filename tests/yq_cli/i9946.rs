//! #9946: a `|=` over many targets keeps the paths it wrote only for a document with aliases. With
//! one, every written target still reaches the alias, also beside targets the filter leaves alone.
//! Every row is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::run_yq_stdin;

/// An aliased scalar beside a list and a mapping.
const SCALAR: &str = "a: &x 1\nb: *x\nc:\n  - 2\n  - s\n  - 3\nd: {e: 4}\n";
/// An aliased mapping.
const MAPPING: &str = "m: &m\n  p: 1\n  q: 2\nn: *m\nl: [5, 6]\n";
/// No alias.
const PLAIN: &str = "a: 1\nc:\n  - 2\n  - s\n  - 3\nd: {e: 4}\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (SCALAR, r#"(.. | select(tag == "!!int")) |= . + 1"#, "a: &x 2\nb: *x\nc:\n  - 3\n  - s\n  - 4\nd: {e: 5}\n"),
    (SCALAR, "(.a, .c[0], .d.e) |= . + 1", "a: &x 2\nb: *x\nc:\n  - 3\n  - s\n  - 3\nd: {e: 5}\n"),
    (MAPPING, r#"(.. | select(tag == "!!int")) |= . + 1"#, "m: &m\n  p: 2\n  q: 3\nn: *m\nl: [6, 7]\n"),
    (MAPPING, "(.n.p, .l[], .m.q) |= . + 1", "m: &m\n  p: 2\n  q: 3\nn: *m\nl: [6, 7]\n"),
    (PLAIN, r#"(.. | select(tag == "!!int")) |= . + 1"#, "a: 2\nc:\n  - 3\n  - s\n  - 4\nd: {e: 5}\n"),
];

#[test]
fn an_update_of_many_targets_reaches_every_alias() -> Result<()> {
    for (doc, filter, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(
            (code, out.as_str()),
            (0, *expected),
            "{filter} over {doc:?}"
        );
    }
    Ok(())
}
