//! `+` and `-` refuse an alias node on their right, as yq does (#9511).
//!
//! Every answer is yq v4.53.3's, except that yq writes each operand's path in the parentheses.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: &x 1\nb: *x\nc: 2\nm: {k: *x, l: [*x, 3]}\ns: str\nz: null\nem: []\n";

const ADD_INT: &str = "Error:  () cannot be added to a !!int ()";
const SUB_INT: &str = "Error:  () cannot be subtracted from !!int";

fn assert_answers(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn an_alias_on_the_right_of_plus_or_minus_is_refused_9511() -> Result<()> {
    for (filter, want) in [
        (".a + .b", ADD_INT),
        (".m - .b", "Error: maps not yet supported for subtraction"),
        ("1 + .b", ADD_INT),
        ("[1] - .b", "Error:  () cannot be subtracted from !!seq"),
        // The right side of `+=` and `-=`.
        ("(.b, .a) -= (.b)", SUB_INT),
        (".c += .b", ADD_INT),
        (".m.l[] += .m.k", ADD_INT),
        ("(.z, .c) += .b", ADD_INT),
        (".m | .l[1] += .k", ADD_INT),
        ("(.a, .b) *= (.a + .b)", ADD_INT),
        (".c = 1 - .b", SUB_INT),
        (".c = 2 * (.a + .b)", ADD_INT),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        let got = (out.as_str(), err.lines().next());
        assert_eq!((got, code), (("", Some(want)), 1), "{filter}");
    }
    Ok(())
}

#[test]
fn an_alias_yq_accepts_is_not_refused_9511() -> Result<()> {
    assert_answers(
        DOC,
        &["-o=json", "-I=0"],
        &[
            (".z + .b", "1\n"),
            (".m.l + .b", "[1,3,1]\n"),
            ("explode(.) | .a + .b", "2\n"),
            ("(.b = 1) as $q | .a + .b", "2\n"),
            ("select(.b = 1) | .a + .b", "2\n"),
            ("[(.b = 1), (.a + .b)] | .[1]", "2\n"),
            ("[tojson, (.a + .b)] | .[1]", "2\n"),
            ("[.b + .c, (.b + 0) + .b] | length", "2\n"),
            (".z += .b | .z", "1\n"),
            // The right side does not run where nothing is written, or after an absent operand.
            (".em[] = .a + .b | .em", "[]\n"),
            (".z = .nope * (.a + .b) | .z", "null\n"),
        ],
    )?;
    // yq answers these with the alias: a left operand that is one, or was computed from one, is
    // handed on. The value here is the arithmetic's.
    for filter in [".b += .b", ".c = (.b + 0) + .b", "(.a * .b) + .b"] {
        assert_eq!(run_yq_stdin(filter, DOC, &[])?.1, 0, "{filter}");
    }
    Ok(())
}

#[test]
fn a_write_yq_accepts_is_not_refused_9511() -> Result<()> {
    // An alias rebound to an equal value is one no more, and a fold's state never was the document.
    assert_answers(
        "a: &x 1\nb: *x\n",
        &["-o=json", "-I=0"],
        &[
            (".b = 1 | .a += .b | .a", "2\n"),
            ("(.b = 1) as $q | .a += .b | .a", "2\n"),
            (r#"1 as $i ireduce({"a":1,"b":1}; .a += .b) | .a"#, "2\n"),
        ],
    )?;
    // yq reads a merged key from the last source, and a repeated one from the last entry.
    let merged = "x: &x 1\nm: &m {j: *x}\no: &o {j: 7}\nn: {<<: [*m, *o]}\nc: 2\n";
    assert_eq!(run_yq_stdin(".c += .n.j", merged, &[])?.1, 0);
    let repeated = "x: &x 1\na: *x\na: 1\nc: 2\n";
    assert_eq!(run_yq_stdin(".c += .a | .c", repeated, &[])?.0, "3\n");
    Ok(())
}
