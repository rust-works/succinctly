//! Follow-up `#9511`: write RHS shapes, multi-stage pipes, per-mapping `<<`, trailing encoders.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: &x 1\nb: *x\nc: 2\nm: {k: *x, l: [*x, 3]}\ns: str\nz: null\nem: []\n";
const ADD_INT: &str = "Error:  () cannot be added to a !!int ()";

fn assert_refused(doc: &str, filter: &str, want: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
    let got = (out.as_str(), err.lines().next(), code);
    assert_eq!(got, ("", Some(want), 1), "{filter}");
    Ok(())
}

#[test]
fn write_rhs_shapes_and_multi_stage_refused_9511() -> Result<()> {
    #[rustfmt::skip]
    let add_int = [
        ".c = [.a + .b]", r#".c = {"k": .a + .b}"#, ".c = {(.a + .b): 1}",
        ".c = (.a + .b, 1)", ".c += (.a, .b)", ".c += .m.l[]", ".c += .m[]",
        ".c = .a + .c + .b", ".c = .a + (.b + .c)", ".c = .a * 2 + .b",
        ".c = .a + (.b // 9)", ".c = .a + (.nope // .b)", ".c = .a + (.z // .b)",
        ".c = (.nope // 1) + .b", ".c = (.m | .l[1] + .k)", ".c = (.m | .l[1] + 1) + .b",
        ".c = (((.m | .l) | .[1]) + .m.k)", ".c = (1 + .b | . + 1)",
        ".c = (.a + .em[]) + .b", ".z = .nope + (.a + .b)",
        ".c += .b | .d = 1", ".d = 1 | .c += .b", ".a = 9 | .c += .b",
        ".d = .b | .c += .d", "[.c += .b]", ".a + .b | tojson", ".c += .b | tojson",
    ];
    for filter in add_int {
        assert_refused(DOC, filter, ADD_INT)?;
    }
    #[rustfmt::skip]
    let other = [
        (".c = ([1] - .b)", "Error:  () cannot be subtracted from !!seq"),
        (r#".c = ({"k": 1} + .b)"#, "Error:  () cannot be added to a !!map ()"),
        (r#".c = ({"a": .em[], "k": 1} + .b)"#, "Error:  () cannot be added to a !!map ()"),
    ];
    for (filter, want) in other {
        assert_refused(DOC, filter, want)?;
    }
    Ok(())
}

#[test]
fn write_rhs_rebind_merge_and_edge_cases_accepted_9511() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (".b = (1, 1) | .a += .b | .a", "2\n"), (".m.l[] = 1 | .a += .m.l[0] | .a", "2\n"),
        (".c = ([1] + .b) + .b | .c", "[1,1,1]\n"), (".c = (.a - .em[]) + 1 | .c", "1\n"),
        (".z = .nope * (.a + .b) | .z", "null\n"), (r#".c = ({"k": .em[]} + 1) | .c"#, "1\n"),
        (".c = {(.em[]): .a + .b} | .c", "2\n"), (".c = (.em[] | .a + .b) | .c", "2\n"),
        (".c = (.s | length) | .c", "3\n"), (".c = (length + .a) | .c", "8\n"),
        (".c = (.m.l[99] + 1) | .c", "1\n"), (".c = (.a.nope + 1) | .c", "1\n"),
        (".c = (.a[] + 1) | .c", "1\n"), (r#"{"a": 1, "b": 1} | .a += .b | .a"#, "2\n"),
        ("(.b | tojson), (.a + .b)", "\"1\\n\"\n2\n"), (".d = 1 | .c = .b[1:] | .c", "[]\n"),
        (".b = 1 | .a += .b | .a | tojson", "\"2\\n\"\n"),
    ];
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    #[rustfmt::skip]
    let ok = [
        ".c = (.b + .c) + .b", ".c = (.b // 9) + .b", ".c = (.z // .em[]) + .b",
        ".c = (.b * null) + .b", ".c = (.a * .b) + .b", r#".c = (.["b*"] + .a) + .b"#,
    ];
    for filter in ok {
        assert_eq!(run_yq_stdin(filter, DOC, &[])?.1, 0, "{filter}");
    }
    assert_eq!(run_yq_stdin(".c = (1 + .z)", DOC, &[])?.1, 1);
    assert_refused("a: &x 1\nb: *x\n", ".c = 0 | .c += .b", ADD_INT)?;
    let merged = "x: &x 1\nb: *x\nm: &m {j: *x}\no: &o {j: 7}\nn: {<<: [*m, *o], c: 2}\nc: 2\n";
    let merged_sub = "x: &x 1\nb: *x\nm: &m {p: *x}\no: &o {j: 7}\nn: {<<: [*m, *o], c: 2}\nc: 2\n";
    assert_refused(merged, ".c += .b", ADD_INT)?;
    assert_eq!(run_yq_stdin(".c += .n.j | .c", merged, &[])?.0, "9\n");
    assert_eq!(
        run_yq_stdin(".n | .c += .j | .c", merged_sub, &[])?.0,
        "9\n"
    );
    Ok(())
}
