//! #10120: a key rename that builds the new name with a string builtin (`upcase`, `@base64`, `sub`,
//! `split`/`join`, interpolation) lost the document's comments, quoting and flow style. The rows are
//! live yq v4.53.3 captures.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "# head\na: 1 # one\n\"b\": \"x\"\n'c': {d: 1, \"e\": [f]} # two\n&an g: 3\n!!str h: 4\n";
const DASH: &str = "\"a-b\": 1 # x\nc: {d: 2} # y\n";

/// `(input, filter, yq's output)`.
#[rustfmt::skip]
const EXACT: &[(&str, &str, &str)] = &[
    (DOC, "(.[] | key) |= upcase",
        "# head\nA: 1 # one\n\"B\": \"x\"\n'C': {d: 1, \"e\": [f]} # two\n&an G: 3\n!!str H: 4\n"),
    ("A: 1 # one\n\"B\": [x] # two\n", "(.[] | key) |= downcase", "a: 1 # one\n\"b\": [x] # two\n"),
    // A plain key that now reads as another type is quoted.
    ("tRue: 1 # a\n\"nULL\": 2\niNf: 3 # c\n", "(.[] | key) |= upcase",
        "\"TRUE\": 1 # a\n\"NULL\": 2\nINF: 3 # c\n"),
    (DASH, r#"(.[] | key) |= upcase + "_k""#, "\"A-B_k\": 1 # x\nC_k: {d: 2} # y\n"),
    (DASH, r#"(.[] | key) |= (. + "z" | upcase)"#, "\"A-BZ\": 1 # x\nCZ: {d: 2} # y\n"),
    (DASH, r#"(.[] | key) |= sub("-"; "_")"#, "\"a_b\": 1 # x\nc: {d: 2} # y\n"),
    (DASH, r#"(.[] | key) |= (split("-") | join("_"))"#, "\"a_b\": 1 # x\nc: {d: 2} # y\n"),
    (DASH, r#"(.[] | key) |= "x\(.)""#, "\"xa-b\": 1 # x\nxc: {d: 2} # y\n"),
    (DASH, "(.[] | key) |= @base64", "\"YS1i\": 1 # x\nYw==: {d: 2} # y\n"),
];

#[test]
fn a_string_builtin_rename_keeps_the_keys_presentation() -> Result<()> {
    for (input, filter, expected) in EXACT {
        let (output, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(output, *expected, "{filter} over {input:?}");
    }
    Ok(())
}
