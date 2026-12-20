//! #9321: a write below a navigating first stage (`.svcs | .[].env.X += 1`) reached only the alias
//! it was written through. yq's aliases still name one node there, wherever the anchor stands, so
//! the others under the result follow.
//!
//! Every answer is yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const OUTSIDE: &str =
    "common: &c {X: 1, l: [1, 2]}\nsvcs: {a: {env: *c}, b: {env: *c}, c: {env: {X: 5, l: [6]}}}\n";
const INSIDE: &str = "svcs: {base: &b {X: 1, l: [1, 2]}, a: {env: *b}, b: {env: *b}}\nz: *b\n";

#[test]
fn a_write_below_a_navigating_stage_reaches_every_alias_9321() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (OUTSIDE, ".svcs | .[].env.X += 1", r#"{"a":{"env":{"X":3,"l":[1,2]}},"b":{"env":{"X":3,"l":[1,2]}},"c":{"env":{"X":6,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | . | .[].env.X += 1", r#"{"a":{"env":{"X":3,"l":[1,2]}},"b":{"env":{"X":3,"l":[1,2]}},"c":{"env":{"X":6,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .[].env.X = 9", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":9,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | . | .a.env.X = 9", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env.X += 1", r#"{"a":{"env":{"X":2,"l":[1,2]}},"b":{"env":{"X":2,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | del(.a.env.X)", r#"{"a":{"env":{"l":[1,2]}},"b":{"env":{"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | . | del(.a.env.X)", r#"{"a":{"env":{"l":[1,2]}},"b":{"env":{"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .[].env.l[0] = 9", r#"{"a":{"env":{"X":1,"l":[9,2]}},"b":{"env":{"X":1,"l":[9,2]}},"c":{"env":{"X":5,"l":[9]}}}"#),
        (OUTSIDE, ".svcs | .a.env |= (.X = 9)", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | with(.[]; .env.X = 9)", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":9,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | with(.a.env; .X = 9)", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .[] |= (.env.X = 9)", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":9,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env.X = 9 | .b.env.X", r#"9"#),
        (OUTSIDE, ".svcs | .a.env.X = 9 | .b.env.X += 1", r#"{"a":{"env":{"X":10,"l":[1,2]}},"b":{"env":{"X":10,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env = 3", r#"{"a":{"env":3},"b":{"env":{"X":1,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a = .b | .a.env.X = 7", r#"{"a":{"env":{"X":7,"l":[1,2]}},"b":{"env":{"X":7,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env.X = 9 | keys", r#"["a","b","c"]"#),
        (OUTSIDE, ".svcs | [.[].env.X] ", r#"[1,1,5]"#),
        (OUTSIDE, ".svcs | .a.env.X = 9 | .a", r#"{"env":{"X":9,"l":[1,2]}}"#),
        (OUTSIDE, ".svcs.a | .env.X = 9", r#"{"env":{"X":9,"l":[1,2]}}"#),
        (OUTSIDE, ".svcs.a | .env.X += 1", r#"{"env":{"X":2,"l":[1,2]}}"#),
        (OUTSIDE, ".svcs.a.env | .X = 9", r#"{"X":9,"l":[1,2]}"#),
        (INSIDE, ".svcs | .[].env.X += 1", r#"{"base":{"X":3,"l":[1,2],"env":{"X":1}},"a":{"env":{"X":3,"l":[1,2],"env":{"X":1}}},"b":{"env":{"X":3,"l":[1,2],"env":{"X":1}}}}"#),
        (INSIDE, ".svcs | . | .[].env.X += 1", r#"{"base":{"X":3,"l":[1,2],"env":{"X":1}},"a":{"env":{"X":3,"l":[1,2],"env":{"X":1}}},"b":{"env":{"X":3,"l":[1,2],"env":{"X":1}}}}"#),
        (INSIDE, ".svcs | .[].env.X = 9", r#"{"base":{"X":9,"l":[1,2],"env":{"X":9}},"a":{"env":{"X":9,"l":[1,2],"env":{"X":9}}},"b":{"env":{"X":9,"l":[1,2],"env":{"X":9}}}}"#),
        (INSIDE, ".svcs | .a.env.X = 9", r#"{"base":{"X":9,"l":[1,2]},"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | . | .a.env.X = 9", r#"{"base":{"X":9,"l":[1,2]},"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .a.env.X += 1", r#"{"base":{"X":2,"l":[1,2]},"a":{"env":{"X":2,"l":[1,2]}},"b":{"env":{"X":2,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | del(.a.env.X)", r#"{"base":{"l":[1,2]},"a":{"env":{"l":[1,2]}},"b":{"env":{"l":[1,2]}}}"#),
        (INSIDE, ".svcs | . | del(.a.env.X)", r#"{"base":{"l":[1,2]},"a":{"env":{"l":[1,2]}},"b":{"env":{"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .[].env.l[0] = 9", r#"{"base":{"X":1,"l":[9,2],"env":{"l":[9]}},"a":{"env":{"X":1,"l":[9,2],"env":{"l":[9]}}},"b":{"env":{"X":1,"l":[9,2],"env":{"l":[9]}}}}"#),
        (INSIDE, ".svcs | .a.env |= (.X = 9)", r#"{"base":{"X":9,"l":[1,2]},"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | with(.[]; .env.X = 9)", r#"{"base":{"X":9,"l":[1,2],"env":{"X":9}},"a":{"env":{"X":9,"l":[1,2],"env":{"X":9}}},"b":{"env":{"X":9,"l":[1,2],"env":{"X":9}}}}"#),
        (INSIDE, ".svcs | with(.a.env; .X = 9)", r#"{"base":{"X":9,"l":[1,2]},"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .[] |= (.env.X = 9)", r#"{"base":{"X":9,"l":[1,2],"env":{"X":9}},"a":{"env":{"X":9,"l":[1,2],"env":{"X":9}}},"b":{"env":{"X":9,"l":[1,2],"env":{"X":9}}}}"#),
        (INSIDE, ".svcs | .a.env.X = 9 | .b.env.X", r#"9"#),
        (INSIDE, ".svcs | .a.env.X = 9 | .b.env.X += 1", r#"{"base":{"X":10,"l":[1,2]},"a":{"env":{"X":10,"l":[1,2]}},"b":{"env":{"X":10,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .a.env = 3", r#"{"base":{"X":1,"l":[1,2]},"a":{"env":3},"b":{"env":{"X":1,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .a = .b | .a.env.X = 7", r#"{"base":{"X":7,"l":[1,2]},"a":{"env":{"X":7,"l":[1,2]}},"b":{"env":{"X":7,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .a.env.X = 9 | keys", r#"["base","a","b"]"#),
        (INSIDE, ".svcs | [.[].env.X] ", r#"[null,1,1]"#),
        (INSIDE, ".svcs | .a.env.X = 9 | .a", r#"{"env":{"X":9,"l":[1,2]}}"#),
        (INSIDE, ".svcs.a | .env.X = 9", r#"{"env":{"X":9,"l":[1,2]}}"#),
        (INSIDE, ".svcs.a | .env.X += 1", r#"{"env":{"X":2,"l":[1,2]}}"#),
        (INSIDE, ".svcs.a.env | .X = 9", r#"{"X":9,"l":[1,2]}"#),
    ];
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
