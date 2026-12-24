//! #9176: yq applies a bracket written straight after an operator's empty parentheses to the
//! operator's input, so `.a | length()[0]` is `.a | .[0] | length`. succinctly refused it.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: [[3,1,4],[2]]\ns: str\n";

fn answers(filter: &str, expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    Ok(())
}

#[test]
fn a_bracket_applies_to_the_operators_input_9176() -> Result<()> {
    answers(".a | length()[0]", "3\n")?;
    answers(".a | length() [1]", "1\n")?;
    answers(".a | length ( )()[0]", "3\n")?;
    answers(".a | length()[]", "3\n1\n")?;
    answers(".a | length()[0][]", "1\n1\n1\n")?;
    answers(".a | length()[0:1]", "1\n")?;
    answers(".a | length()[1:]", "1\n")?;
    answers(".a | length()[0][:1]", "1\n")?;
    answers(".a | length()[0]?", "3\n")?;
    answers(".a | length()[9]", "0\n")?;
    answers(".s | length()[0]", "")?;
    answers(".a | min()[0]", "1\n")?;
    answers(".a | to_string()[0]", "\"[3, 1, 4]\"\n")?;
    answers(".a | tag()[0]", "\"!!seq\"\n")?;
    answers(".a | @json()[0]", "\"[3,1,4]\"\n")
}

/// What follows the brackets is read on the operator's answer.
#[test]
fn what_follows_the_brackets_9176() -> Result<()> {
    answers(".a | length()[0].b", "")?;
    answers(".a | tag()[0].[0]", "")?;
    answers(".a | length()[0] | . + 1", "4\n")?;
    answers(".a | length()[0], 9", "3\n9\n")?;
    answers(".a | length()[], 9", "3\n1\n9\n")?;
    answers(".a | (length()[0], 9)", "3\n9\n")?;
    answers(".a | (length()[0]) + 1", "4\n")?;
    answers("[.a | length()[0]]", "[3]\n")?;
    answers(".a | length()[0] and false", "false\n")?;
    answers("{\"n\": (.a | length()[1])}", "{\"n\":1}\n")?;
    answers(".n = (.a | length()[0]) | .n", "3\n")
}

/// Arithmetic, a comparison, `//` and `as` read the node the brackets picked.
#[test]
fn an_operator_after_the_brackets_9176() -> Result<()> {
    answers(".a | length()[0] + 1", "4\n")?;
    answers(".a | length()[0] - 1", "2\n")?;
    answers(".a | length()[0] * 2", "6\n")?;
    answers(".a | length()[0] % 2", "1\n")?;
    answers(".a | length()[0] == 1", "false\n")?;
    answers(".a | length()[0] == .[0]", "true\n")?;
    answers(".a | length()[0] != 3", "false\n")?;
    answers(".a | length()[0] > 1", "true\n")?;
    answers(".a | length()[0] < 1", "false\n")?;
    answers(".a | length()[9] // 9", "0\n")?;
    answers(".a | length()[] + 1", "4\n2\n")?;
    answers(".a | length()[] + length", "6\n2\n")?;
    answers(".a | (length()[0] + 1) == 4", "true\n")?;
    answers(".a | length()[0] as $x | $x", "3\n")?;
    answers(".a | length()[] as $x | $x", "3\n1\n")?;
    answers(".a | length()[0] as $x | .", "[3,1,4]\n")
}

/// Shapes that are not modelled, or that yq refuses, stay refused.
#[test]
fn what_is_not_modelled_stays_refused_9176() -> Result<()> {
    for filter in [
        // yq answers these.
        ".a | min()[0] + 1",
        ".a | max()[0] == 1",
        ".a | min()[0] // 9",
        ".a | length()[.k]",
        ".a | parent()[0]",
        ".a | to_json()[0]",
        // yq answers these too: expressions that write.
        "(.a | length()[0]) = 9",
        ".a | length()[0] += 1",
        "del(.a | length()[0])",
        // Refused by yq too.
        "length()[0]",
        ".a | min()[0].b",
        ".a | length()[:1]",
        ".a | length()[ :1]",
        ".a | length()[:]",
        ".a | (length()[:1], 2)",
        ".a | min()[:1]",
        ".a | add()[0]",
        ".a | env()[0]",
        ".a | length[0]",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}
