//! `*=` and a write's `*` refuse an alias node beside a mapping, sequence, boolean or null (#9511).
//!
//! Every answer and error is yq v4.53.3's.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str =
    "a: &x 1\nb: *x\nc: 2\nz: null\nbt: true\nm: {k: 1}\nl: [1]\no: &o {p: 1}\noo: *o\n\
                   q: &q [1, 2]\nqq: *q\nem: []\nn: &2 3\nnn: *2\nu: [{k: 1}, *o]\n";

const MAP_LEFT: &str = "Error: cannot multiply !!map with ";
const SEQ_LEFT: &str = "Error: cannot multiply !!seq with ";
const NULL_LEFT: &str = "Error: cannot multiply !!null with ";
const BOOL_LEFT: &str = "Error: cannot multiply !!bool with ";
const MAP_RIGHT: &str = "Error: cannot multiply  with !!map";

fn assert_refused(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        for args in [&[][..], &["-o=json", "-I=0"]] {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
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
fn a_merge_write_refuses_an_alias_on_its_right_9511() -> Result<()> {
    assert_refused(
        DOC,
        &[
            (".m *= .oo", MAP_LEFT),
            (".m *=+ .oo", MAP_LEFT),
            (".m *=n .oo", MAP_LEFT),
            (".m *=? .oo", MAP_LEFT),
            (".m *=d .oo", MAP_LEFT),
            (".l *= .qq", SEQ_LEFT),
            (".m *= .b", MAP_LEFT),
            (".m *= .nn", MAP_LEFT),
            (".new *= .oo", NULL_LEFT),
            (".new.k *= .oo", NULL_LEFT),
            (".z *= .oo", NULL_LEFT),
            (".bt *= .b", BOOL_LEFT),
            ("(.m, .l) *= .oo", MAP_LEFT),
            ("(.c, .m) *= .oo", MAP_LEFT),
            (".u[0] *= .u[1]", MAP_LEFT),
            (".m *= (.oo, {\"z\": 1})", MAP_LEFT),
            (".m *= (.oo // {})", MAP_LEFT),
            (".m *= .oo + {\"z\": 1}", MAP_LEFT),
            // Beside another write.
            (".c = 5 | .m *= .oo", MAP_LEFT),
            (".m *= .oo | .c = 5", MAP_LEFT),
            (".oo.p = 5 | .m *= .oo", MAP_LEFT),
        ],
    )?;
    let merged = "b: &b {p: 1}\nm: {k: 1}\ns: {a: *b}\nw: {<<: *b, z: 2}\n";
    assert_refused(merged, &[(".m *= .s.a", MAP_LEFT)])
}

#[test]
fn a_product_in_a_write_refuses_an_alias_9511() -> Result<()> {
    assert_refused(
        DOC,
        &[
            (".x = .m * .oo", MAP_LEFT),
            (".x = .oo * .m", MAP_RIGHT),
            (".x = .nn * .m", MAP_RIGHT),
            (".x = .nn * .bt", "Error: cannot multiply  with !!bool"),
            (".x = .z * .nn", NULL_LEFT),
            // The write makes `.x` before its right side runs.
            (".x = .x * .oo", NULL_LEFT),
            (".x = {\"q\": 1} * .oo", MAP_LEFT),
            (".x = [.m * .oo]", MAP_LEFT),
            (".x = (.m * .oo | .k)", MAP_LEFT),
            (".x = (.nope // .m * .oo)", MAP_LEFT),
            (".m += .m * .oo", MAP_LEFT),
            (".oo as $v | .x = .m * $v", MAP_LEFT),
        ],
    )?;
    // Beside these the name of the alias does not matter in a read either.
    assert_refused(DOC, &[(".m * .nn", MAP_LEFT), (".nn * .m", MAP_RIGHT)])
}

#[test]
fn a_merge_write_yq_answers_is_not_refused_9511() -> Result<()> {
    assert_answers(
        DOC,
        &[
            // The anchor's node, and what is reached through an alias, are no alias.
            (".m *= .o | .m", "{\"k\":1,\"p\":1}\n"),
            (".m *= {\"y\": .oo} | .m", "{\"k\":1,\"y\":{\"p\":1}}\n"),
            (
                ".x = {\"q\": .oo} * {\"r\": 1} | .x",
                "{\"q\":{\"p\":1},\"r\":1}\n",
            ),
            // An alias times `null` is the alias.
            (".x = .oo * null | .x", "{\"p\":1}\n"),
            (".x = .oo * .x | .x", "{\"p\":1}\n"),
            // An operand that answers nothing, a side yq does not run, and no target.
            (".m *= .oo * .nope | .m", "{\"k\":1}\n"),
            (".m *= .nope * .oo | .m", "{\"k\":1}\n"),
            (".x = (.a // .m * .oo) | .x", "1\n"),
            (".em[] *= .oo | .em", "[]\n"),
            (".em[] = .m * .oo | .em", "[]\n"),
            // An alias that a write rebound, or that was exploded, is one no more.
            (".oo = {\"z\": 1} | .m *= .oo | .m", "{\"k\":1,\"z\":1}\n"),
            (".oo = {\"p\": 1} | .m *= .oo | .m", "{\"k\":1,\"p\":1}\n"),
            (".oo = .o | .m *= .oo | .m", "{\"k\":1,\"p\":1}\n"),
            (
                ". *= {\"oo\": {\"p\": 1}} | .m *= .oo | .m",
                "{\"k\":1,\"p\":1}\n",
            ),
            (
                ". *= {\"oo\": {\"p\": 1}} | .m * .oo",
                "{\"k\":1,\"p\":1}\n",
            ),
            ("explode(.) | .m *= .oo | .m", "{\"k\":1,\"p\":1}\n"),
        ],
    )?;
    // yq reads a repeated key from the last entry.
    let repeated = "r: {k: 1}\ns: &s {p: 1}\nt: *s\nt: {z: 1}\n";
    assert_answers(repeated, &[(".r *= .t | .r", "{\"k\":1,\"z\":1}\n")])?;
    // yq computes with the alias's name here. The value is the anchor's.
    for filter in [".c *= .nn", ".x = .c * .nn", ".x = .nn * .c"] {
        assert_eq!(run_yq_stdin(filter, DOC, &[])?.1, 0, "{filter}");
    }
    Ok(())
}
