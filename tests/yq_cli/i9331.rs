//! #9331: the stages of a `with` body after one that makes a new value (`length`, `[..]`, a slice) were
//! never evaluated, so an error in them was lost with exit code 0. yq evaluates them on that value and
//! discards the result: an error fails the `with`, and a write leaves the document alone.
//!
//! Every answer is yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const PLAIN: &str = "x: [{q: 1}, {q: 2}]\nm: {p: [1, 2], n: 3, o: {r: 5}}\n";
const ALIAS: &str = "x: &x [{q: 1}, {q: 2}]\nm: &m {p: [1, 2], n: 3, o: {r: 5}}\na: *x\nb: *m\n";

#[test]
fn an_error_after_a_value_stage_fails_the_with_9331() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (PLAIN, r#"with(.x; length | error("r"))"#, "Error: r"),
        (PLAIN, "with(.x; .[1:] | .[-9])", "Error: index [-9] out of range, array size is 1"),
        (PLAIN, "with(.x; map(.) | .[-9])", "Error: index [-9] out of range, array size is 2"),
        (PLAIN, "with(.x; [.[0]] | .[-9])", "Error: index [-9] out of range, array size is 1"),
        (PLAIN, r#"with(.x; reverse | error("r"))"#, "Error: r"),
        (PLAIN, "with(.m; keys | .[-9])", "Error: index [-9] out of range, array size is 3"),
        (PLAIN, r#"with(.m; {"k": .o} | error("r"))"#, "Error: r"),
        (PLAIN, "with(.m; .p[1:] | .[-9])", "Error: index [-9] out of range, array size is 1"),
        (PLAIN, "with(.m; [.p] | .[-9])", "Error: index [-9] out of range, array size is 1"),
        (ALIAS, r#"with(.a; length | error("r"))"#, "Error: r"),
        (ALIAS, "with(.a; .[1:] | .[-9])", "Error: index [-9] out of range, array size is 0"),
        (ALIAS, "with(.a; map(.) | .[-9])", "Error: index [-9] out of range, array size is 2"),
        (ALIAS, "with(.a; [.[0]] | .[-9])", "Error: index [-9] out of range, array size is 1"),
        (ALIAS, r#"with(.b; {"k": .o} | error("r"))"#, "Error: r"),
        (ALIAS, "with(.b; .p[1:] | .[-9])", "Error: index [-9] out of range, array size is 1"),
        (ALIAS, "with(.b; [.p] | .[-9])", "Error: index [-9] out of range, array size is 1"),
    ];
    for (doc, filter, error) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert_eq!(stderr.trim_end(), *error, "{filter}");
    }
    Ok(())
}

#[test]
fn a_write_after_a_value_stage_leaves_the_document_alone_9331() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (PLAIN, "with(.x; length | .[0] = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (PLAIN, "with(.x; .[1:] | .[0].q = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (PLAIN, "with(.x; [.[0]] | .[0] = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (PLAIN, "with(.x; map(.) | length)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (PLAIN, "with(.x; to_entries | del(.[0]))", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (PLAIN, "with(.m; keys | .[0] = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (PLAIN, "with(.m; [.p] | .[0][0] = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (PLAIN, r#"with(.m; {"k": .o} | .k.r = 9)"#, r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (PLAIN, "with(.m; with_entries(.) | .z = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (ALIAS, "with(.a; length | .[0] = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (ALIAS, "with(.a; .[1:] | .[0].q = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (ALIAS, "with(.a; [.[0]] | .[0] = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (ALIAS, "with(.a; map(.) | length)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (ALIAS, "with(.b; [.p] | .[0][0] = 9)", r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
        (ALIAS, r#"with(.b; {"k": .o} | .k.r = 9)"#, r#"{"x":[{"q":1},{"q":2}],"m":{"p":[1,2],"n":3,"o":{"r":5}},"a":[{"q":1},{"q":2}],"b":{"p":[1,2],"n":3,"o":{"r":5}}}"#),
    ];
    for (doc, filter, out) in rows {
        let (stdout, _, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}
