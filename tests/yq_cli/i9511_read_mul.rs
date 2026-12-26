//! Follow-up `#9511`: read `//`, `*`/`/`/`%`, alias-bound `$v`, `|=`/`with`, compound writes.
//! Every row was verified live against pinned yq v4.53.3 (with `()` in place of yq's path).

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str =
    "a: &x 1\nb: *x\nc: 2\nm: {k: *x, l: [*x, 3]}\ns: str\nz: null\nf: false\nem: []\n";
const SHORT: &str = "a: &x 1\nb: *x\n";
const ADD_INT: &str = "Error:  () cannot be added to a !!int ()";
const SUB_INT: &str = "Error:  () cannot be subtracted from !!int";

#[test]
#[rustfmt::skip]
fn alias_operand_read_mul_var_update_9511() -> Result<()> {
    let refused = |doc: &str, f: &str, want: &str| -> Result<()> {
        let (out, err, code) = run_yq_stdin_with_stderr(f, doc, &[])?;
        assert_eq!((out.as_str(), err.lines().next(), code), ("", Some(want), 1), "{f}");
        Ok(())
    };
    for f in ["(.a, .b) *= (.a + .b)", ".a *= (.a + .b)"] { refused(SHORT, f, ADD_INT)?; }
    for f in [
        ".a + (.b // 9)", ".a + (.nope // .b)", ".a + (.z // .b)", "(.nope // 1) + .b", "(1 // .b) + .b",
        ".a * 2 + .b", "(.a % 2) + .b", "1 + (.a * .b)", ".a + (.b * null)", "1 + (null + .b)",
        "1 + .b, .a + .c", "(1 + .c) + .b", "(1, .a) + .b", "(.s | length) + .b", "(.a * (1, 2)) + .b",
        "(.a * (.nope // 2)) + .b", ".b as $v | .a + $v", ".b as $v | 1 + $v", "(.a + .b) as $v | $v",
        ".a as $v | $v + .b", ".b as $v | .a + ($v // 9)", ".b as $v | .a * 2 + $v",
        ".m as $v | .a + $v.k", ".b as $v | (.a | select(true) + $v)", ".a + .b | to_yaml",
        ".a + .b | to_json", ".c *= (.a + .b)", ".d = 1 | .a *= (.a + .b)", ".b as $v | .a *= (.a + $v)",
        ". |= (.a + .b)", ". |= (.c = .a + .b)", ". |= (.a + .b) | .d = 1", ".b |= (1 + .)",
        "(.b, .) |= (.a + .b)", "(.a, .b) |= (1 + .)", "(.b, .a) |= (1 + .)", "(.c, .b) |= (1 + .)",
        ".m |= (.l[1] + .k)", ".m |= (.l[1] += .k)", "with(.m; .l[1] += .k)",
        ".m |= (.l[1] += .k | .k = 1)", ".b as $v | .m |= (.l[1] += $v)", ".b as $v | .c = .a + $v",
        ".b as $v | .c += $v", ".a as $v | .c = $v + .b", ".c as $v | .d = $v + .b",
        ".m.l[1] as $v | .c = $v + .b", "1 as $v | .c = $v + .b", ".b as $v | .b = 9 | .a + $v",
        ".b as $v | .a = 9 | .c = .a + $v", ".b as $v | .b = 1 | .c = .a + $v",
        ".b as $v | .d = 1 | .e = 2 | .a + $v", ".d = 1 | .a + .b", "(.d = 1 | .e = 2) | .a + .b",
    ] { refused(DOC, f, ADD_INT)?; }
    for (f, w) in [
        ("(.a / 2) + .b", "Error:  () cannot be added to a !!float ()"),
        ("(.a * (.c / 2)) + .b", "Error:  () cannot be added to a !!float ()"),
        ("({} + .em[]) + .b", "Error:  () cannot be added to a !!map ()"),
        (".a - (.b // 9)", SUB_INT), ("(.a * 2) - .b", SUB_INT), (".b as $v | .a - $v", SUB_INT),
        (".b as $v | [1] - $v", "Error:  () cannot be subtracted from !!seq"),
    ] { refused(DOC, f, w)?; }
    for d in ["a: &x null\nb: *x\nc: 1\n", "a: &x false\nb: *x\nc: 1\n"] {
        refused(d, ".c + (.b // 9)", ADD_INT)?; assert_eq!(run_yq_stdin("(.b // 9) + .b", d, &[])?.1, 0);
    }
    for (f, w) in [
        (".b as $v | [1] + $v", "[1,1]\n"), (".b as $v | null + $v", "1\n"),
        (".b = 9 | .b as $v | .a + $v", "10\n"), ("(.b = 1 | .d = 2) | .a + .b", "2\n"),
        ("(.d = 1 | (.b = 1, .c = 2)) | .a + .b", "2\n"), (".b = 1 | .a *= (.a + .b) | .a", "2\n"),
        (".b = 1 | .b as $v | .c = .a + $v | .c", "2\n"), (".b |= 1 | .c += .b | .c", "3\n"),
        (".m |= (.k = 1 | .l[1] += .k) | .m.l[1]", "4\n"), (". |= (.b = 1 | .a + .b)", "2\n"),
        (".a |= (1 + .) | .a", "2\n"), (".em[] *= (.a + .b) | .em", "[]\n"),
        ("(.b = 1) as $q | .b as $v | .a + $v", "2\n"),
    ] { assert_eq!(run_yq_stdin(f, DOC, &["-o=json", "-I=0"])?, (w.into(), 0), "{f}"); }
    assert_eq!(run_yq_stdin(".a |= (.a + .b)", SHORT, &[])?, (SHORT.into(), 0));
    for f in [
        "(.b // 9) + .b", "(.nope // .b) + .b", "(.z // .em[]) + .b", "(.a * .b) + .b", "(2 * .b) + .b",
        "(.b * null) + .b", "(.b + .c) + .b", "(null + .b) + .b", "({} - .em[]) + .b",
        ".b as $v | $v + .b", ".b as $v | ($v // 9) + .b", "(.b + 0) as $v | $v + .b",
        "(.a * .b) as $v | $v + .b", "(.b + .c | .) + .b", ".b as $v | [.b] | map(. + $v)",
        ".b as $v | [.b] | .[] + $v", ".b as $v | [.b] | .[0] + $v", r#".b as $v | {"k": .b} | .k + $v"#,
        ".b as $v | (.b + 1) | . + $v", ".b as $v | (.a * .b) | . + $v", ".b as $v | (2 * .b) | . + $v",
        ".b as $v | .a = 9 | .b + $v", "(.b + 0) as $v | .c = $v + .b", "(.b * null) as $v | .c = $v + .b",
        "(.b * null) as $v | .d = 1 | $v + .b", "(.b + .c) as $v | .c = $v + .b", "(2 * .b) as $v | .c = $v + .b",
        "([1] + .b) as $v | .c = $v + .b", ".c = (.a * .b) + .b", ".b |= (. + 1)",
        "(.m |= (.k = 1)), (.c += .m.k)", "(.b = 1), (. |= (.a + .b))",
    ] {
        assert_eq!(run_yq_stdin(f, DOC, &[])?.1, 0, "{f}"); assert_eq!(run_yq_stdin(f, DOC, &["-o=json", "-I=0"])?.1, 0, "{f} (json)");
    }
    let n2 = "a: &2 1\nb: *2\nc: 2\n";
    for (d, f) in [
        (n2, "1 + (.a * .b)"), (n2, "1 + (1 * .b)"), (n2, ".c = 1 + (.a * .b)"),
        ("a: &0x2 1\nb: *0x2\nc: 2\n", "1 + (.a * .b)"), ("a: &1.5 1\nb: *1.5\nc: 2\n", ".c = 1 + (2 * .b)"),
        ("x: &x 1\nb: *x\nm: &m {k: *x}\ny: *m\nc: 2\n", ".y.k as $v | .c = $v + .b"),
        ("x: &x 1\nb: *x\nm: &m {j: *x}\nn: {<<: *m}\nc: 2\n", ".n.j as $v | .c = $v + .b"),
    ] { assert_eq!(run_yq_stdin(f, d, &[])?.1, 0, "{f}"); }
    Ok(())
}
