//! #10094: a scalar given a quoting `style` and then another one was left a string: yq keeps one
//! style on a node, so the last write decides.
//! Every expected output was captured live from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const SCALARS: &str = "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n";
const TAGGED: &str = "a: !!int 0x1F\nb: !!null ~\nc: !!str 5\n";
const ALIASED: &str = "a: &x 3\nb: *x\nm: &y {k: 1}\n";
const TYPES: &str = "a: 1\nb: 2\nc: true\nd: 1.50\n";

/// `(arguments, document, filter, stdout)`.
#[rustfmt::skip]
const CASES: &[(&[&str], &str, &str, &str)] = &[
    (&[], SCALARS, r#".. style="double" | .. style="""#, "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm:\n  a: 1\n  b: x\n"),
    (&[], SCALARS, r#".. style="single" | .. style="""#, "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm:\n  a: 1\n  b: x\n"),
    (&[], SCALARS, r#".. style="literal" | .. style="""#, "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm:\n  a: 1\n  b: x\n"),
    (&[], SCALARS, r#".. style="folded" | .. style="""#, "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm:\n  a: 1\n  b: x\n"),
    (&[], SCALARS, r#".i style="double" | .i style="flow""#, "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i style="tagged""#, "i: !!int 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".. style="double" | (.i, .t) style="""#, "i: 3\nh: \"0x1F\"\nf: \"1.50\"\nt: True\nn: \"~\"\ne: \"\"\nm:\n  a: \"1\"\n  b: \"x\"\n"),
    (&[], SCALARS, r#".i style="double" | .i style="single" | .i style="""#, "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i style="" | .i style="single""#, "i: '3'\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .h style="""#, "i: \"3\"\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i += 1 | .i style="""#, "i: 4\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i = 5 | .i style="""#, "i: 5\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i = "5" | .i style="""#, "i: \"5\"\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i = null | .i style="""#, "i: null\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | del(.i) | .i style="""#, "h: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\ni: null\n"),
    (&[], SCALARS, r#".i style="double" | .i line_comment = "c" | .i style="""#, "i: 3 # c\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i style="" | .i += 1"#, "i: 4\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i style="" | .i"#, "3\n"),
    (&[], SCALARS, r#".i style="double" | with(.i; . style="")"#, "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#"with(.i; . style="double" | . style="")"#, "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i style |= """#, "i: 3\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], SCALARS, r#".i style="double" | .i tag="!!str" | .i style="""#, "i: \"3\"\nh: 0x1F\nf: 1.50\nt: True\nn: ~\ne:\nm: {a: 1, b: x}\n"),
    (&[], TAGGED, r#".. style="double" | .. style="""#, "a: 0x1F\nb: ~\nc: \"5\"\n"),
    (&[], ALIASED, r#".. style="double" | .. style="""#, "a: &x 3\nb: *x\nm: &y\n  k: 1\n"),
    (&[], ALIASED, r#".a style="double" | .a style="" | explode(.)"#, "a: 3\nb: 3\nm: {k: 1}\n"),
    (&["-o=toml"], TYPES, r#".. style="double" | .. style="""#, "a = 1\nb = 2\nc = true\nd = 1.50\n"),
    (&["-o=lua"], TYPES, r#".. style="double" | .. style="""#, "return {\n\t[\"a\"] = 1;\n\t[\"b\"] = 2;\n\t[\"c\"] = true;\n\t[\"d\"] = 1.50;\n};\n"),
    (&["-o=kyaml"], TYPES, r#".. style="double" | .. style="""#, "{\n  a: 1,\n  b: 2,\n  c: true,\n  d: 1.50,\n}\n"),
    (&["-o=json", "-I=0"], TYPES, r#".a style="double" | .a style="" | .b tag="!!str""#, "{\"a\":1,\"b\":\"2\",\"c\":true,\"d\":1.50}\n"),
    (&["-P"], TYPES, r#".. style="double" | .. style="""#, "a: 1\nb: 2\nc: true\nd: 1.50\n"),
];

#[test]
fn cleared_quoting_style_keeps_the_scalar_type_10094() -> Result<()> {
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
