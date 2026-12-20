//! #9106, ADR-0028: a null keeps the text it was written with (`~`, `Null`, `NULL`, nothing at all)
//! where the evaluator rebuilds its input through JSON text. Every output is yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: ~\nb: null\nl: [~, Null, NULL, null]\n";

/// `(filter, flags, output)` over [`DOC`].
const ROWS: &[(&str, &[&str], &str)] = &[
    ("eval(\".l[0]\")", &[], "~\n"),
    ("eval(\".l[1]\") | tostring", &[], "Null\n"),
    (".l | .[0] |= . | .[0] | tostring", &[], "~\n"),
    (".l | .[0] |= . | .[0] | to_yaml", &[], "~\n\n"),
    (
        ".l | to_entries | map(.value | tostring)",
        &[],
        "- \"~\"\n- \"Null\"\n- \"NULL\"\n- \"null\"\n",
    ),
    (
        ".l |= sort",
        &[],
        "a: ~\nb: null\nl: [NULL, Null, null, ~]\n",
    ),
    (
        ".l |= sort_by(.)",
        &[],
        "a: ~\nb: null\nl: [NULL, Null, null, ~]\n",
    ),
    // Four nulls, four texts: none is a duplicate of another.
    (
        ".l |= unique",
        &[],
        "a: ~\nb: null\nl: [~, Null, NULL, null]\n",
    ),
    // JSON has one null.
    (
        ".q = .l",
        &["-o=json", "-I0"],
        "{\"a\":null,\"b\":null,\"l\":[null,null,null,null],\"q\":[null,null,null,null]}\n",
    ),
];

#[test]
fn a_null_keeps_its_spelling_across_a_rebuild_9106() -> Result<()> {
    for (filter, flags, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, DOC, flags)?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

/// `--eval-all` evaluates over owned values, which crossed the same rebuild.
#[test]
fn eval_all_keeps_a_nulls_spelling_9106() -> Result<()> {
    let doc = "a: ~\n---\na: Null\n";
    for (filter, want) in [
        (".a | tostring", "~\n---\nNull\n"),
        ("[.a] | .[0] | tostring", "~\n"),
        ("[.a, .a] | unique", "- ~\n- Null\n"),
        (".b = .a", "a: ~\nb: Null\n---\na: Null\nb: Null\n"),
        (". as $i ireduce ({}; . * $i) | .a | tostring", "Null\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &["ea"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// What a filter asks of a null does not depend on how it was written.
#[test]
fn a_spelled_null_still_reads_as_a_null_9106() -> Result<()> {
    for null in ["~", "Null", "NULL", "", "null"] {
        let doc = format!("m: {null}\nk: 1\n");
        for (filter, want) in [
            (".k = 2 | .m | tag", "!!null\n"),
            (".k = 2 | .m | length", "0\n"),
            (".k = 2 | .m | not", "true\n"),
            (".k = 2 | .m // 3", "3\n"),
            (".k = 2 | .m.x", "null\n"),
            (".k = 2 | .m[0]", "null\n"),
            (".m.x = 2", "m:\n  x: 2\nk: 1\n"),
            (".m[1] = 2", "m:\n  - null\n  - 2\nk: 1\n"),
            (".m += 2", "m: 2\nk: 1\n"),
            (".m *= {\"x\": 2}", "m:\n  x: 2\nk: 1\n"),
            ("del(.m[\"a*\"])", "m: {}\nk: 1\n"),
            ("del(.m[0])", "m: []\nk: 1\n"),
        ] {
            let (stdout, code) = run_yq_stdin(filter, &doc, &[])?;
            assert_eq!((stdout.as_str(), code), (want, 0), "{null:?}: {filter}");
        }
    }
    Ok(())
}

/// The text of an alias key is its anchor's, so a write elsewhere leaves `*a` in place.
#[test]
fn an_alias_key_to_a_spelled_null_survives_a_write_9106() -> Result<()> {
    for null in ["~", "Null"] {
        let doc = format!("b: &a {null}\nc:\n  *a : 1\nzz: 1\n");
        let (stdout, code) = run_yq_stdin(".c[] = 2", &doc, &[])?;
        let want = format!("b: &a {null}\nc:\n  *a : 2\nzz: 1\n");
        assert_eq!((stdout, code), (want, 0), "{null}");
    }
    Ok(())
}

/// A spelled null still equals the mapping key an alias names, so a write keeps the alias, and
/// `alias` on a rebuilt null answers its text.
#[test]
fn an_alias_to_a_spelled_null_key_survives_a_write_9106() -> Result<()> {
    for (doc, filter, want) in [
        ("&k ~: 1\nb: *k\nc: 2\n", ".c = 3", "&k ~: 1\nb: *k\nc: 3\n"),
        (
            "&k Null: 1\nb: *k\nc: 2\n",
            ".c |= . + 1",
            "&k Null: 1\nb: *k\nc: 3\n",
        ),
        ("&k ~: 1\nb: *k\nc: 2\n", "del(.c)", "&k ~: 1\nb: *k\n"),
        // A null of another spelling is not the key's node, so it is written as itself.
        (
            "&k ~: 1\nb: *k\nc: Null\n",
            ".b = .c",
            "&k ~: 1\nb: Null\nc: Null\n",
        ),
        ("a: ~\n", "eval(\".a\") | alias", "~\n"),
        ("l: [~, 1]\n", ".l |= map(alias)", "l: [\"~\", \"1\"]\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}
