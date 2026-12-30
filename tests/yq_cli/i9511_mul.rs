//! A read's `*` refuses an alias node where yq does (#9511).
//!
//! yq multiplies by the text of an alias node, which is its name: every answer is yq v4.53.3's.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: &x 1\nb: *x\nc: 2\nf: 2.5\nneg: -1\ns: str\nz: null\nbt: true\nm: {k: 1}\n\
                   l: [1]\no: &o {p: 1}\noo: *o\nq: &q [1, 2]\nqq: *q\nem: []\naz: &az null\n\
                   zz: *az\nn: &2 3\nnn: *2\n";

const PARSE_X: &str = "Error: strconv.ParseInt: parsing \"x\": invalid syntax";
const MAP_LEFT: &str = "Error: cannot multiply !!map with ";
const MAP_RIGHT: &str = "Error: cannot multiply  with !!map";
const BOTH: &str = "Error: cannot multiply  with ";

fn assert_answers(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_read_refuses_an_alias_under_multiplication_9511() -> Result<()> {
    for (filter, want) in [
        // An alias on the left.
        (".b * 2", PARSE_X),
        (".b * .a", PARSE_X),
        (".b * .nn", PARSE_X),
        (".b * .f", "Error: cannot multiply  with !!float"),
        (".b * .s", "Error: cannot multiply  with !!str"),
        (".b * .bt", "Error: cannot multiply  with !!bool"),
        (".b * .l", "Error: cannot multiply  with !!seq"),
        (".b * .b", BOTH),
        (".oo * .b", BOTH),
        (".b * .zz", BOTH),
        (".oo * .m", MAP_RIGHT),
        (".oo *n .m", MAP_RIGHT),
        (".oo | . * {\"q\": 1}", MAP_RIGHT),
        // An alias on the right.
        (".m * .oo", MAP_LEFT),
        (".m *+ .oo", MAP_LEFT),
        ("{\"p\": 2} * .oo", MAP_LEFT),
        (".l *d .qq", "Error: cannot multiply !!seq with "),
        (".f * .b", "Error: cannot multiply !!float with "),
        ("2.5 * .b", "Error: cannot multiply !!float with "),
        (".s * .b", "Error: cannot multiply !!str with "),
        (".z * .oo", "Error: cannot multiply !!null with "),
        (".bt * .b", "Error: cannot multiply !!bool with "),
        (
            ".neg * .b",
            "Error: cannot repeat string by a negative number (-1)",
        ),
        // Inside a larger read.
        ("[.b * 2]", PARSE_X),
        ("{\"k\": .m * .oo}", MAP_LEFT),
        (".b * 2 | tojson", PARSE_X),
        (".b as $v | $v * 2", PARSE_X),
        (".oo as $v | .m * $v", MAP_LEFT),
        (".b * (.a + 1)", PARSE_X),
        ("(.a * .b) * 2", PARSE_X),
        ("(.b * null) * 2", PARSE_X),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        let got = (out.as_str(), err.lines().next(), code);
        assert_eq!(got, ("", Some(want), 1), "{filter}");
    }
    Ok(())
}

#[test]
fn a_product_yq_answers_is_not_refused_9511() -> Result<()> {
    assert_answers(
        DOC,
        &[
            // The alias itself.
            (".b * null", "1\n"),
            (".oo * .z", "{\"p\":1}\n"),
            (".a * .b", "1\n"),
            // The anchor's node, and what is reached through an alias, are no alias.
            (".a * .f", "2.5\n"),
            (".o * .m", "{\"p\":1,\"k\":1}\n"),
            (".oo.p * 2", "2\n"),
            (".f * .qq[0]", "2.5\n"),
            (".qq[] * 2", "2\n4\n"),
            ("[.b] * [.b]", "[1]\n"),
            ("{\"k\": .oo} * {\"k\": {\"p\": 3}}", "{\"k\":{\"p\":3}}\n"),
            // A builtin answers for the alias node.
            ("(.b | length) * 2", "0\n"),
            ("(.b | kind) * 2", "\"aliasalias\"\n"),
            // An operand that answers nothing, and a side yq does not run.
            (".b * .nope", ""),
            (".nope * .oo", ""),
            (".em[] * .b", ""),
            (".a // (.b * 2)", "1\n"),
            // An alias that a write rebound, or that was exploded, is one no more.
            (".b = 4 | .b * 2", "8\n"),
            (".oo = {\"p\": 2} | .m * .oo", "{\"k\":1,\"p\":2}\n"),
            ("explode(.) | .b * 2", "2\n"),
            ("[tojson, (.b * 2)] | .[1]", "2\n"),
        ],
    )?;
    // yq answers these from the alias's name, or skips the `*`. The value here is the anchor's.
    for filter in [
        ".c * .b",
        ".nn * .b",
        ".nn * .c",
        ".nn * .s",
        "(.nn + 0.5) * .b",
        "(.b != 1) // (.b * 2)",
        "(.b != 1) or (.b * 2)",
        "[.[] | select(. == 1) * 2]",
    ] {
        assert_eq!(run_yq_stdin(filter, DOC, &[])?.1, 0, "{filter}");
    }
    // `!foo "3"` is a number to yq.
    let tagged = "a: &x 1\nb: *x\nt: !foo \"3\"\n";
    assert_eq!(run_yq_stdin(".t * .b", tagged, &[])?.1, 0);
    // yq reads a repeated key from the last entry.
    let repeated = "x: &x 1\nr: *x\nr: 4\n";
    assert_answers(repeated, &[(".r * 2", "8\n"), ("2.5 * .r", "10.0\n")])
}
