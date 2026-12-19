//! #7070: a number or boolean appended to a quoted sequence stays bare. yq v4.53.3 copies the
//! first item's quotes onto it (`a: ['dog', '5']`), so the file reads back holding a string where
//! the run held a number. The owner decided on 2026-12-19 to keep the type (ADR-0018 rule 4(b));
//! the rows are `succinctly yq`'s own, and `docs/compliance/yq/limitations.md` records yq's.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, output)`.
const ROWS: &[(&str, &str, &str)] = &[
    ("a: ['dog']\n", ".a += 5", "a: ['dog', 5]\n"),
    ("a: ['dog']\n", ".a += true", "a: ['dog', true]\n"),
    ("a: ['dog']\n", ".a |= . + 5", "a: ['dog', 5]\n"),
    ("a: ['dog']\n", ".a + 5", "['dog', 5]\n"),
    ("a:\n  - \"dog\"\n", ".a += 5", "a:\n  - \"dog\"\n  - 5\n"),
    ("a:\n  - \"dog\"\n", ".a + true", "- \"dog\"\n- true\n"),
];

#[test]
fn test_appended_number_or_boolean_stays_bare_7070() -> Result<()> {
    for (doc, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{doc:?} {filter}");
    }
    Ok(())
}
