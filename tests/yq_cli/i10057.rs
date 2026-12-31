//! #10057: under `-P` a written `style` does not turn a number, bool or null into a string: yq takes
//! the style off again and writes the scalar of its own type.
//! Every expected output was captured live from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const SCALARS: &str = "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl: [2, \"3\"]\n";
const TAGGED: &str =
    "a: !!int 0x1F # c\nb: !!bool yes\nc: !!float 1\nd: !!str 5\ne: !foo 7\nf: !!null ~\n";
const ALIASED: &str = "a: &x 0x1F\nb: *x\n";
const KEYS: &str = "a: 1\n5: 2\n";
const PLAIN: &str = "a: 1\nb: 2\n";

#[rustfmt::skip]
const CASES: &[(&[&str], &str, &str, &str)] = &[
    (&["-P"], SCALARS, ".. style = \"double\"", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".. style = \"single\"", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".. style = \"literal\"", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".. style = \"folded\"", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".i style = \"double\" | .i += 1", "i: 2\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".f style = \"double\" | .f += 0.5", "i: 1\nh: 0x1F\nf: !!float 2\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".i style = \"double\" | .t |= not", "i: 1\nh: 0x1F\nf: 1.50\nt: false\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".. style = \"double\" | .l", "- 2\n- \"3\"\n"),
    (&["-P"], SCALARS, ".. style = \"double\" | sort_keys(.)", "e:\nf: 1.50\nh: 0x1F\ni: 1\nl:\n  - 2\n  - \"3\"\nn: ~\nq: \"1\"\ns: hi\nt: True\n"),
    (&["-P"], SCALARS, ".. style = \"double\" | del(.s)", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".. style = \"double\" | .. style = \"\"", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".i style = \"double\" | .i = \"3\"", "i: \"3\"\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, "with(.i; . style = \"double\" | . line_comment = \"c\")", "i: 1 # c\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".[] |= (. style = \"single\")", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".l | .[] style = \"double\"", "- 2\n- \"3\"\n"),
    (&["-P"], SCALARS, ".zz style = \"double\"", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\nzz: null\n"),
    (&["-P"], SCALARS, ".i style = \"double\" | .i tag = \"!!str\"", "i: \"1\"\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".i style = \"double\" | .i tag = \"!!int\"", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".i style = \"double\" | .i tag = \"!!float\"", "i: !!float 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".i tag = \"!!float\"", "i: !!float 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".h tag = \"!!bool\"", "i: 1\nh: !!bool 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".t tag = \"!!int\"", "i: 1\nh: 0x1F\nf: 1.50\nt: !!int True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".t style = \"double\" | .t tag = \"!foo\"", "i: 1\nh: 0x1F\nf: 1.50\nt: !foo True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], SCALARS, ".f tag = \"!!float\"", "i: 1\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\ns: hi\nq: \"1\"\nl:\n  - 2\n  - \"3\"\n"),
    (&["-P"], TAGGED, ".. style = \"double\"", "a: 0x1F # c\nb: !!bool yes\nc: !!float 1\nd: \"5\"\ne: !foo 7\nf: ~\n"),
    (&["-P"], TAGGED, ".", "a: 0x1F # c\nb: !!bool yes\nc: !!float 1\nd: \"5\"\ne: !foo 7\nf: ~\n"),
    (&["-P"], ALIASED, ".a style = \"double\"", "a: &x 0x1F\nb: *x\n"),
    (&["-P"], KEYS, "keys | .[] style = \"double\"", "- a\n- 5\n"),
    (&["-P"], "5\n", ". style = \"double\"", "5\n"),
    (&["-P", "-o=json", "-I=0"], PLAIN, ".a style = \"double\" | .b tag = \"!!str\"", "{\"a\":1,\"b\":\"2\"}\n"),
    (&[], PLAIN, ".a style = \"double\"", "a: \"1\"\nb: 2\n"),
];

#[test]
fn style_write_under_pretty_print_keeps_scalar_types_10057() -> Result<()> {
    for (args, doc, filter, want) in CASES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{args:?} {filter}"
        );
    }
    Ok(())
}
