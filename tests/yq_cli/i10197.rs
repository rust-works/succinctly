//! #10197: `map_values(f)` with an `f` that reads its position dropped the quotes of mapping keys,
//! which made the string keys `"80"`, `"true"` and `"null"` an int, a bool and a null. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "\"80\": a\n\"true\": b\n\"null\": c\n\"1.5\": d\nx: e\n";

const NESTED: &str = "m:\n  \"80\": a\n  \"null\": b\n  3: c\n";

/// (document, filter, yq's stdout).
#[rustfmt::skip]
const CASES: &[(&str, &str, &str)] = &[
    (DOC, "map_values(key)", "\"80\": \"80\"\n\"true\": \"true\"\n\"null\": \"null\"\n\"1.5\": \"1.5\"\nx: x\n"),
    (DOC, "map_values(path)", "\"80\":\n  - \"80\"\n\"true\":\n  - \"true\"\n\"null\":\n  - \"null\"\n\"1.5\":\n  - \"1.5\"\nx:\n  - x\n"),
    (DOC, "map_values(. + (key|tostring))", "\"80\": a80\n\"true\": btrue\n\"null\": cnull\n\"1.5\": d1.5\nx: ex\n"),
    (DOC, "map_values(parent|length)", "\"80\": 5\n\"true\": 5\n\"null\": 5\n\"1.5\": 5\nx: 5\n"),
    (DOC, "map_values(key) | .[] | key | tag", "!!str\n!!str\n!!str\n!!str\n!!str\n"),
    (DOC, "map_values(key) | keys", "- \"80\"\n- \"true\"\n- \"null\"\n- \"1.5\"\n- x\n"),
    ("80: a\ntrue: b\n~: c\n", "map_values(parent|length)", "80: 3\ntrue: 3\n~: 3\n"),
    ("\"80\": a\n\"80\": b\n", "map_values(key)", "\"80\": a\n\"80\": \"80\"\n"),
    (NESTED, ".m | map_values(key)", "\"80\": \"80\"\n\"null\": \"null\"\n3: 3\n"),
    (NESTED, "[.m | map_values(key)]", "- \"80\": \"80\"\n  \"null\": \"null\"\n  3: 3\n"),
];

#[test]
fn map_values_keeps_the_type_of_each_key() -> Result<()> {
    for (doc, filter, expected) in CASES {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "{filter} over {doc:?}"
        );
    }
    Ok(())
}
