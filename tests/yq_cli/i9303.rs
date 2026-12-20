//! #9303: a key written as a string in the filter lost its quotes when `+` or `*` added it to a
//! mapping (`.a + {"1": 4}` printed `1: 4`), so it read back as a number, a boolean or null. A
//! key spelled as one (`{1: 4}`, `{true: 4}`) is still written bare. Every expected output was
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const INPUT: &str = "a: {k: x}\nb:\n  1: y\nn: ~\nl: [p]\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (".a * {\"1\": 4, \"true\": 4}", "{k: x, \"1\": 4, \"true\": 4}\n"),
    (".a + {\"1\": 4}", "{k: x, \"1\": 4}\n"),
    ("{\"1\": 4} + .a", "\"1\": 4\nk: x\n"),
    (".a * {\"x\": {\"1\": 4}}", "{k: x, x: {\"1\": 4}}\n"),
    (".a + {\"x\": {\"null\": 4}}", "{k: x, x: {\"null\": 4}}\n"),
    (".a + ({\"1\": 4})", "{k: x, \"1\": 4}\n"),
    (".a * {\"~\": 1, \"\": 2}", "{k: x, \"~\": 1, \"\": 2}\n"),
    (".a + {\"b\": [{\"1\": 4}]}", "{k: x, b: [{\"1\": 4}]}\n"),
    (".a + ([{\"1\": \"k\"}] | .[0])", "{k: x, \"1\": k}\n"),
    (".n + {\"1\": 4}", "\"1\": 4\n"),
    (".zz + {\"1\": 4}", "\"1\": 4\n"),
    (".a + {\"1\": 4} + {\"2\": 4}", "{k: x, \"1\": 4, \"2\": 4}\n"),
    (".l + [{\"1\": 4}]", "[p, {\"1\": 4}]\n"),
    (".l * [{\"1\": 4}]", "[{\"1\": 4}]\n"),
    (".a *+ {\"l\": [{\"1\": 4}]}", "{k: x, l: [{\"1\": 4}]}\n"),
    (".a *n {\"1\": 4}", "{k: x, \"1\": 4}\n"),
    (".a *d {\"m\": {\"1\": 4}}", "{k: x, m: {\"1\": 4}}\n"),
    (".a * ({\"1\": 4} + {\"2\": 5})", "{k: x, \"1\": 4, \"2\": 5}\n"),
    (".a * [{\"1\": 4}][0]", "{k: x, \"1\": 4}\n"),
    (". + {\"1\": .a}", "a: {k: x}\nb:\n  1: y\nn: ~\nl: [p]\n\"1\": {k: x}\n"),
    ("{\"x\": .a, \"y\": (.a + {\"1\": 4})}", "x: {k: x}\ny:\n  k: x\n  \"1\": 4\n"),
    ("[.a + {\"1\": 4}]", "- {k: x, \"1\": 4}\n"),
    ("{\"1\": 4} * .b", "1: y\n"),
    (".a + {1: 4}", "{k: x, 1: 4}\n"),
    (".a + {(1+1): 4}", "{k: x, 2: 4}\n"),
    (".a + {true: 4}", "{k: x, true: 4}\n"),
    (".a + {null: 4}", "{k: x, null: 4}\n"),
    (".a * {2: {\"3\": 4}}", "{k: x, 2: {\"3\": 4}}\n"),
    ("{1: 4} + .a", "1: 4\nk: x\n"),
];

#[test]
fn a_string_key_from_a_literal_keeps_its_quotes_9303() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
