//! #9267: a wildcard key applied to an alias (`.n.a*` where `n: *x`) matched nothing, because the
//! keys were listed with `keys`, which refuses an alias node. Every row is captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "m: &x {a: 1, ab: 2}\nn: *x\nl: [*x]\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{doc:?} {filter}");
    }
    Ok(())
}

#[test]
fn test_a_wildcard_key_reads_through_an_alias_9267() -> Result<()> {
    check(
        DOC,
        &[
            (".n.a*", "1\n2\n"),
            (".n.*", "1\n2\n"),
            (".n | .[\"a*\"]", "1\n2\n"),
            (".l[0].a*", "1\n2\n"),
            (".n.a* | key", "a\nab\n"),
            ("[.n.*] | length", "2\n"),
            (".n.z*", "null\n"),
        ],
    )
}

#[test]
fn test_a_wildcard_key_writes_through_an_alias_9267() -> Result<()> {
    check(
        DOC,
        &[
            (".n.a* = 9", "m: &x {a: 9, ab: 9}\nn: *x\nl: [*x]\n"),
            (".n.a* |= . + 1", "m: &x {a: 2, ab: 3}\nn: *x\nl: [*x]\n"),
            ("del(.n.a*)", "m: &x {}\nn: *x\nl: [*x]\n"),
        ],
    )
}

/// A number key behind the alias is found by its text, as on the mapping itself.
#[test]
fn test_a_wildcard_key_finds_a_number_key_through_an_alias_9267() -> Result<()> {
    check(
        "m: &x {1: a, 12: b, ab: 2}\nn: *x\n",
        &[(".n.*", "a\nb\n2\n"), (".n.a*", "2\n")],
    )
}

/// The bracket forms, one pattern (#9256) and a list of keys (#9270), follow the alias too.
#[test]
fn test_a_bracket_pattern_reads_and_writes_through_an_alias_9267() -> Result<()> {
    check(
        "m: &x {a: 1, ab: 2, b: 3}\nn: *x\n",
        &[
            (".n[\"a*\"]", "1\n2\n"),
            (".n[\"?\"]", "1\n3\n"),
            (".n[\"a*\", \"b\"]", "1\n2\n3\n"),
            (
                ".n[\"a*\", \"b\"] = 9",
                "m: &x {a: 9, ab: 9, b: 9}\nn: *x\n",
            ),
            ("del(.n[\"a*\", \"b\"])", "m: &x {}\nn: *x\n"),
        ],
    )
}
