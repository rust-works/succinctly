//! #9384: a write that follows another write and a navigation (`.n = 2 | .svcs | .a.env.X = 9`)
//! reached only the alias it was written through. yq's aliases still name one node there, so the
//! others in the result follow, as they do with no write before the navigation (#9321).
//!
//! Every answer is yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "common: &c {X: 1}\nsvcs: {a: {env: *c}, b: {env: *c}, d: {env: {X: 5}}}\nn: 1\nl: [*c, *c]\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (out.trim_end(), err.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn a_write_behind_a_write_and_a_navigation_reaches_every_alias_9384() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".n = 2 | .svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}"#),
        ("del(.n) | .svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}"#),
        ("(.n = 2) | .svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}"#),
        (".n |= . + 1 | .svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}"#),
        ("with(.n; . = 2) | .svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}"#),
        (".common.Y = 3 | .svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9,"Y":3}},"b":{"env":{"X":9,"Y":3}},"d":{"env":{"X":5}}}"#),
        (".svcs.a.env.Y = 3 | .svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9,"Y":3}},"b":{"env":{"X":9,"Y":3}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | .common.Y = 3 | .svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9,"Y":3}},"b":{"env":{"X":9,"Y":3}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | .svcs | .a.env.X = 9 | .b", r#"{"env":{"X":9}}"#),
        (".n = 2 | .svcs | .a.env.X += 1 | .b.env.X += 1", r#"{"a":{"env":{"X":3}},"b":{"env":{"X":3}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | .svcs | (.a.env.X = 9 | .b.env.Y = 1)", r#"{"a":{"env":{"X":9,"Y":1}},"b":{"env":{"X":9,"Y":1}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | (.svcs | .a.env.X = 9)", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | .svcs | .[].env.X += 1", r#"{"a":{"env":{"X":3}},"b":{"env":{"X":3}},"d":{"env":{"X":6}}}"#),
        (".n = 2 | .svcs | del(.a.env.X)", r#"{"a":{"env":{}},"b":{"env":{}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | .svcs | .a.env |= (.X = 9)", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | .svcs | with(.a; .env.X = 9)", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | .svcs | .a.env.X = .d.env.X + 4", r#"{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | .l | .[0].X = 9", r#"[{"X":9},{"X":9}]"#),
        (".n = 2 | .l | .[-1].X = 9", r#"[{"X":9},{"X":9}]"#),
        (".n = 2 | .l | del(.[0]) | .[0].X = 9", r#"[{"X":9}]"#),
        (".svcs[] | .env.X += 1", "{\"env\":{\"X\":3}}\n{\"env\":{\"X\":3}}\n{\"env\":{\"X\":6}}"),
        (".n = 2 | .svcs[] | .env.X += 1", "{\"env\":{\"X\":3}}\n{\"env\":{\"X\":3}}\n{\"env\":{\"X\":6}}"),
        (".n = 2 | .svcs[] | .env.X = 9 | .env", "{\"X\":9}\n{\"X\":9}\n{\"X\":9}"),
        ("[.svcs | .[].env.X += 1]", r#"[{"a":{"env":{"X":3}},"b":{"env":{"X":3}},"d":{"env":{"X":6}}}]"#),
        ("[.n = 2 | .svcs | .a.env.X = 9]", r#"[{"a":{"env":{"X":9}},"b":{"env":{"X":9}},"d":{"env":{"X":5}}}]"#),
        ("(.svcs | .a.env.X = 9), .common", "{\"a\":{\"env\":{\"X\":9}},\"b\":{\"env\":{\"X\":9}},\"d\":{\"env\":{\"X\":5}}}\n{\"X\":9}"),
        (".common, (.svcs | .a.env.X = 9)", "{\"X\":9}\n{\"a\":{\"env\":{\"X\":9}},\"b\":{\"env\":{\"X\":9}},\"d\":{\"env\":{\"X\":5}}}"),
        (".n = 2 | .svcs | .a.env = 3", r#"{"a":{"env":3},"b":{"env":{"X":1}},"d":{"env":{"X":5}}}"#),
        (".n = 2 | .zz | .a = 1", r#"{"a":1}"#),
        (".n = 2 | .svcs.a.env | . = 5", "5"),
        (".n = 2 | .svcs | .a.env.X = 9 | keys", r#"["a","b","d"]"#),
        (".n = 2 | .svcs[] | del(.env.X)", "{\"env\":{}}\n{\"env\":{}}\n{\"env\":{}}"),
        (".n = 2 | .svcs | del(.zz.q)", r#"{"a":{"env":{"X":1}},"b":{"env":{"X":1}},"d":{"env":{"X":5}}}"#),
        // A `del` below what is no mapping or sequence stays where it is.
        (".n = 2 | .zz | del(.[0])", "[]"),
        (".n = 2 | .svcs | .zz | del(.[0])", "[]"),
        ("(.zz | del(.[0])), .common", "[]\n{\"X\":1}"),
        (".n = 2 | .zz | del(.a)", "null"),
        (".n = 2 | .n | del(.[0])", "2"),
    ];
    check(DOC, &["-o=json", "-I=0"], rows)
}

/// The comments and the style of what the writes leave alone stay. yq prints `*c` for both aliases,
/// which names nothing in the result, so the node is written out
/// instead, as `explode(.)` writes it in both tools.
#[test]
fn the_result_keeps_its_comments_and_style_9384() -> Result<()> {
    let doc = "common: &c\n  X: 1 # one\nsvcs:\n  # first\n  a:\n    env: *c\n  b: {k: 2, env: *c} # second\nn: 1\n";
    check(
        doc,
        &[],
        &[(
            ".n = 2 | .svcs | .a.env.X = 9",
            "# first\na:\n  env:\n    X: 9 # one\nb: {k: 2, env: {X: 9, # one\n}} # second",
        )],
    )
}
