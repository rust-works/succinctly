//! A read after a write that replaced an alias with an equal value refuses nothing (#10005).
//!
//! Every answer is yq v4.53.3's, except that yq writes each operand's path in the parentheses.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: &x 1\nb: *x\nc: 2\nn: {q: *x, r: 3}\nl: [*x, 4]\nm: &m {k: 1}\noo: *m\n\
                   p: {q: 1, r: 3}\ns: b\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

const DIV: &str = "Error: !!int () cannot be divided by  ()";
const ADD: &str = "Error:  () cannot be added to a !!int ()";
const SUB: &str = "Error:  () cannot be subtracted from !!int";

#[test]
fn an_alias_replaced_by_an_equal_value_is_not_refused_10005() -> Result<()> {
    for (filter, want) in [
        (r#". *= {"b": 1} | .c / .b"#, "2.0"),
        (r#". *= {"b": 1} | .c + .b"#, "3"),
        (r#". *= {"b": 1} | .c - .b"#, "1"),
        (r#". *= {"b": 1} | .c % .b"#, "0"),
        (r#". *= {"b": 1} | .c / .b | . + 1"#, "3.0"),
        (r#". *= {"b": 1} | . *= {"d": 1} | .c / .b"#, "2.0"),
        (r#". *=? {"b": 1} | .c / .b"#, "2.0"),
        (". *= {(.s): 1} | .c / .b", "2.0"),
        (r#". *= {"n": {"q": 1}} | .c / .n.q"#, "2.0"),
        (r#". *= {"oo": {"k": 1}} | (.oo * .m) + .m"#, r#"{"k":1}"#),
        (
            r#". *= {"oo": {"p": 1}} | (.m * .oo) + .m"#,
            r#"{"k":1,"p":1}"#,
        ),
        (
            r#". *= {"oo": {"k": 1}} | .oo | with_entries(.)"#,
            r#"{"k":1}"#,
        ),
        (r#". += {"b": 1} | .c / .b"#, "2.0"),
        (r#".n *= {"q": 1} | .c / .n.q"#, "2.0"),
        (".n *= .p | .c / .n.q", "2.0"),
        (r#"(.n, .p) *= {"q": 1} | .c / .n.q"#, "2.0"),
        (r#".n |= (. *= {"q": 1}) | .c / .n.q"#, "2.0"),
        (r#".n |= {"q": 1, "r": 3} | .c / .n.q"#, "2.0"),
        (r#".n = {"q": 1, "r": 3} | .c / .n.q"#, "2.0"),
        (".l *= [1, 4] | .c - .l[0]", "1"),
        (r#". = . * {"b": 1} | .c / .b"#, "2.0"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_eq!(
            (out.trim_end(), err.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    // The same for YAML output, over the document of the issue.
    let (out, code) = run_yq_stdin(r#". *= {"b": 1} | .c - .b"#, "a: &x 1\nb: *x\nc: 2\n", &[])?;
    assert_eq!((out.as_str(), code), ("1\n", 0));
    Ok(())
}

#[test]
fn an_alias_the_write_left_alone_is_still_refused_10005() -> Result<()> {
    for (filter, want) in [
        (r#". *= {"c": 3} | .c / .b"#, DIV),
        (r#". *= {"c": 3} | .c + .n.q"#, ADD),
        (r#". *= {"n": {"r": 1}} | .c / .n.q"#, DIV),
        (r#". *=n {"b": 1} | .c / .b"#, DIV),
        (r#". += {"c": 3} | .c / .b"#, DIV),
        (r#".n |= (. *= {"r": 1}) | .c / .n.q"#, DIV),
        (r#".n = {"q": 1, "r": 3} | .c / .b"#, DIV),
        (".l += [1] | .c - .l[0]", SUB),
        (".d = 1 | .c / .b", DIV),
        (".d = .b | .c / .d", DIV),
        (".oo.k = 1 | .c / .b", DIV),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let got = (out.as_str(), err.lines().next(), code);
        assert_eq!(got, ("", Some(want), 1), "{filter}");
    }
    Ok(())
}
