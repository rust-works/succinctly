//! #9025: a scalar that arithmetic or a `*` merge gives another type does not keep the left
//! node's core tag. yq retags it (`!!int 5 + 1.5` is `!!float 6.5`, `!!int 5 + "a"` is
//! `!!str 5a`), where the traced reshape route printed `!!int 6.5` and `!!bool truea`, which yq
//! cannot read back or reads back as another value (ADR-0018 rule 4(a)). Every expected output and
//! read-back was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str =
    "k: !!int 5 # k\nf: 1.5\ns: a\nb: !!bool true # b\nm: !!int 4\nc: !foo 5 # c\nca: !foo x\n";

/// `(filter, yq's output, yq's read-back of that output as JSON)`.
const ROWS: &[(&str, &str, &str)] = &[
    // The issue's three rows.
    ("[.k + .f]", "- !!float 6.5 # k\n", "[6.5]"),
    ("[.k + .s]", "- !!str 5a # k\n", "[\"5a\"]"),
    ("[.b + .s]", "- !!str truea # b\n", "[\"truea\"]"),
    // Every operator: a core tag becomes the result's type, a quotient's always `!!float`.
    ("[.k - .f]", "- !!float 3.5 # k\n", "[3.5]"),
    ("[.k * .f]", "- !!float 7.5 # k\n", "[7.5]"),
    ("[.k * .s]", "- !!str aaaaa # k\n", "[\"aaaaa\"]"),
    ("[.k / 5]", "- !!float 1 # k\n", "[1.0]"),
    ("[.m / 2]", "- !!float 2\n", "[2.0]"),
    ("[.k % .f]", "- !!float 0.5 # k\n", "[0.5]"),
    ("{\"x\": .k + .f}", "x: !!float 6.5 # k\n", "{\"x\":6.5}"),
    ("[(.k + .f) + .s]", "- !!str 6.5a # k\n", "[\"6.5a\"]"),
    // A result of the left's own type keeps its tag.
    ("[.k + .k]", "- !!int 10 # k\n", "[10]"),
    ("[.k % 2]", "- !!int 1 # k\n", "[1]"),
    // A custom tag: the right's on a string the left was not, the left's own on a number.
    ("[.k + .ca]", "- !foo 5x # k\n", "[\"5x\"]"),
    ("[.c + 1.5]", "- !foo 6.5 # c\n", "[6.5]"),
    ("[.c + .s]", "- !!str 5a # c\n", "[\"5a\"]"),
];

/// A core tag that names no type of the result is the result's too, except `!!timestamp`, which a
/// duration moves.
#[test]
fn test_9025_other_core_tags_take_the_result_type() -> Result<()> {
    let doc = "bin: !!binary aGVsbG8=\nmg: !!merge x\nst: !!set x\nts: !!timestamp 2020-01-01T00:00:00Z\n";
    for (filter, want, json) in [
        ("[.bin + \"x\"]", "- !!str aGVsbG8=x\n", "[\"aGVsbG8=x\"]"),
        ("[.mg + \"y\"]", "- !!str xy\n", "[\"xy\"]"),
        ("[.st + \"a\"]", "- !!str xa\n", "[\"xa\"]"),
        (
            "[.ts + \"1h\"]",
            "- !!timestamp 2020-01-01T01:00:00Z\n",
            "[\"2020-01-01T01:00:00Z\"]",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
        assert_eq!(read_back(&out)?, json, "{filter}: read-back");
    }
    Ok(())
}

/// Read `yaml` back as JSON, as the check that what was printed is the value computed.
fn read_back(yaml: &str) -> Result<String> {
    let (out, code) = run_yq_stdin(".", yaml, &["-o=json", "-I0"])?;
    assert_eq!(code, 0, "read-back of {yaml:?}");
    Ok(out.trim_end().to_string())
}

#[test]
fn test_9025_arithmetic_retags_a_result_of_another_type() -> Result<()> {
    for &(filter, want, json) in ROWS {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
        assert_eq!(read_back(&out)?, json, "{filter}: read-back");
    }
    Ok(())
}

/// A `*` merge that replaces a scalar takes the right value's style and tag when its type differs
/// (`!!int 1` merged with `x` is `x`, `!!str 4` with `5` is `5`), keeps a custom tag on the left
/// (`!foo y`), and keeps the left's tag on a value of the same type (`!!int 7`, `!!str 5`).
#[test]
fn test_9025_merge_retags_a_replaced_scalar_of_another_type() -> Result<()> {
    let doc = "p: {a: !!int 1, b: !!bool true, c: !foo 3, d: !!str 4, e: !!int 2, h: !!str 4}\n\
               q: {a: x, b: 2.5, c: y, d: 5, e: 7, h: \"5\"}\n";
    let merged = "{a: x, b: 2.5, c: !foo y, d: 5, e: !!int 7, h: !!str 5}";
    let json = "{\"a\":\"x\",\"b\":2.5,\"c\":\"y\",\"d\":5,\"e\":7,\"h\":\"5\"}";
    let (out, code) = run_yq_stdin("[.p * .q]", doc, &["-I0"])?;
    assert_eq!(code, 0);
    assert_eq!(out, format!("- {merged}\n"));
    assert_eq!(read_back(&out)?, format!("[{json}]"));

    let (out, code) = run_yq_stdin(".x = .p * .q", doc, &["-I0"])?;
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!(
            "p: {{a: !!int 1, b: !!bool true, c: !foo 3, d: !!str 4, e: !!int 2, h: !!str 4}}\n\
             q: {{a: x, b: 2.5, c: y, d: 5, e: 7, h: \"5\"}}\nx: {merged}\n"
        )
    );
    let (x, code) = run_yq_stdin(".x", &out, &["-o=json", "-I0"])?;
    assert_eq!(code, 0);
    assert_eq!(x.trim_end(), json);
    Ok(())
}
