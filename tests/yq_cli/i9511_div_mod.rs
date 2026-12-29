//! `/` and `%` refuse an alias node on either side, as yq does (#9511).
//!
//! Every answer is yq v4.53.3's, except that yq writes each operand's path in the parentheses.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: &x 1\nb: *x\nc: 2\nf: 2.5\nm: {k: *x, l: [*x, 3]}\ns: str\nz: null\nem: []\n\
                   bt: true\no: &o {p: 1}\noo: *o\nq: &q [1, 2]\nqq: *q\nt: &t hey\ntt: *t\n";

const LEFT_INT: &str = "Error:  () cannot be divided by !!int ()";
const RIGHT_INT: &str = "Error: !!int () cannot be divided by  ()";

fn assert_refused(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        for args in [&[][..], &["-o=json", "-I=0"]] {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, args)?;
            let got = (out.as_str(), err.lines().next(), code);
            assert_eq!(got, ("", Some(*want), 1), "{filter} {args:?}");
        }
    }
    Ok(())
}

fn assert_answers(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_read_refuses_an_alias_under_division_9511() -> Result<()> {
    assert_refused(&[
        (".a / .b", RIGHT_INT),
        (".b / 2", LEFT_INT),
        (".b / .b", "Error:  () cannot be divided by  ()"),
        (".c % .b", "Error: !!int () cannot modulo by  ()"),
        (".b % 2", "Error:  () cannot modulo by !!int ()"),
        (".f / .b", "Error: !!float () cannot be divided by  ()"),
        (".z / .b", "Error: !!null () cannot be divided by  ()"),
        (".m / .b", "Error: !!map () cannot be divided by  ()"),
        (r#""a-b" / .tt"#, "Error: !!str () cannot be divided by  ()"),
        (r#".tt / "e""#, "Error:  () cannot be divided by !!str ()"),
        (".oo / 2", LEFT_INT),
        ("[.b / 2]", LEFT_INT),
        (".b | . / 2", LEFT_INT),
        (".m.l[] / 2", LEFT_INT),
        ("(.b // 9) / 2", LEFT_INT),
        (".b as $v | .c / $v", RIGHT_INT),
        (".b as $v | $v / 2", LEFT_INT),
        (".b / 2 | tojson", LEFT_INT),
    ])
}

#[test]
fn a_write_refuses_an_alias_under_division_9511() -> Result<()> {
    assert_refused(&[
        (".c = .b / 2", LEFT_INT),
        (".c = .c / .b", RIGHT_INT),
        (".b = .b % 2", "Error:  () cannot modulo by !!int ()"),
        (".c = [.b / 2]", LEFT_INT),
        (".c = (.b + 1) / 2", LEFT_INT),
        (".c += .c / .b", RIGHT_INT),
        (".a *= .c / .b", RIGHT_INT),
        (".b as $v | .c = $v / 2", LEFT_INT),
        (".d = 1 | .c = .b / 2", LEFT_INT),
        (".c = .b / 2 | .d = 1", LEFT_INT),
        (".a = 8 | .c = .b / 4", LEFT_INT),
        (".d = 1 | .b / 2", LEFT_INT),
        (".b |= . / 2", LEFT_INT),
        (".b |= 4 / .", RIGHT_INT),
        (".m |= .k / 2", LEFT_INT),
        (".m |= .l[1] / .k", RIGHT_INT),
        (".m |= (.l[1] = .l[1] / .k)", RIGHT_INT),
        ("(.b, .c) |= . / 2", LEFT_INT),
    ])
}

#[test]
fn a_division_yq_accepts_is_not_refused_9511() -> Result<()> {
    assert_answers(
        DOC,
        &[
            // The anchor's node, and what is reached through an alias, are no alias.
            (".a / 2", "0.5\n"),
            (".oo.p / 2", "0.5\n"),
            (".oo[] / 2", "0.5\n"),
            (".c / .qq[0]", "2.0\n"),
            (".c = .oo.p / 2 | .c", "0.5\n"),
            (".oo.p |= . / 2 | .o", "{\"p\":0.5}\n"),
            (".a |= . / 2 | .b", "0.5\n"),
            (".oo as $v | .c = $v.p / 2 | .c", "0.5\n"),
            // An operand that answers nothing, and a side yq does not run.
            (".b / .nope", ""),
            (".em[] / .b", ""),
            (".c = .b / .nope | .c", "2\n"),
            (".em[] = .c / .b | .em", "[]\n"),
            (".a // (.a / .b)", "1\n"),
            (".bt or (.a / .b)", "true\n"),
            // An alias that a write rebound, or that was exploded, is one no more.
            (".b = 4 | .b / 2", "2.0\n"),
            (".b = 1 | .c = .c / .b | .c", "2.0\n"),
            (".b = 4 | .b |= . / 2 | .b", "2.0\n"),
            (".m |= (.k = 4 | .l[1] = .k / 2) | .m.l[1]", "2.0\n"),
            ("(.b = 1) as $q | .a / .b", "1.0\n"),
            ("explode(.) | .b / 2", "0.5\n"),
            ("[tojson, (.b / 2)] | .[1]", "0.5\n"),
        ],
    )?;
    // yq reads a repeated key from the last entry.
    let repeated = "x: &x 1\nr: *x\nr: 4\nc: 8\n";
    assert_answers(
        repeated,
        &[
            (".r / 2", "2.0\n"),
            (".c / .r", "2.0\n"),
            (".c = .r / 2 | .c", "2.0\n"),
        ],
    )?;
    // yq multiplies the number an alias is named, and the product is no alias.
    let named = "a: &2 1\nb: *2\n";
    for filter in ["(.a * .b) / 2", "(.b * 1) / 2"] {
        assert_eq!(run_yq_stdin(filter, named, &[])?.1, 0, "{filter}");
    }
    Ok(())
}

#[test]
fn an_update_of_many_targets_finds_the_alias_in_one_9511() -> Result<()> {
    let doc = "a: &x 1\nb: *x\ni: [{n: 8, d: 2}, {n: 6, d: 3}]\nj: [{n: 8, d: 2}, {n: 6, d: *x}]\n";
    for filter in [
        ".j[] |= (.q = .n / .d)",
        ".j[] |= .n / .d",
        ".b as $v | .i[] |= .n / $v",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        let got = (out.as_str(), err.lines().next(), code);
        assert_eq!(got, ("", Some(RIGHT_INT), 1), "{filter}");
    }
    // No alias is in a target, so these keep the linear passes.
    assert_answers(
        doc,
        &[
            (
                ".i[] |= (.q = .n / .d) | .i",
                "[{\"n\":8,\"d\":2,\"q\":4.0},{\"n\":6,\"d\":3,\"q\":2.0}]\n",
            ),
            (".i[] |= .n / .d | .i", "[4.0,2.0]\n"),
            (
                ".i[].n |= 24 / . | .i",
                "[{\"n\":3.0,\"d\":2},{\"n\":4.0,\"d\":3}]\n",
            ),
            (".a as $v | .i[] |= .n / $v | .i", "[8.0,6.0]\n"),
        ],
    )
}
