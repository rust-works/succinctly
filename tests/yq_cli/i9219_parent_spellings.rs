//! #9219: `(.d[0] | parent) |= reverse` and `with(.; .d[-1] = "s")` printed `false` and `null` for
//! mis-tagged `!!bool` and `!!null` scalars they did not replace. Every row was captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const FLOW: &str = "d: [!!null d0, !!bool d1] # c\nm: {t: !!bool t1}\n";
const BLOCK: &str = "d:\n  - !!null d0 # c0\n  - !!bool d1 # c1\nz: !!null z1\n";

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn a_reshape_through_parent_moves_each_item_with_its_text_9219() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (FLOW, "(.d[0] | parent) |= reverse", "d: [!!bool d1, !!null d0] # c\nm: {t: !!bool t1}\n"),
        (FLOW, "(.d[1] | parent) |= .[1:]", "d: [!!bool d1] # c\nm: {t: !!bool t1}\n"),
        (FLOW, "(.d[0] | parent) |= .[0:1]", "d: [!!null d0] # c\nm: {t: !!bool t1}\n"),
        (BLOCK, "(.d[0] | parent) |= reverse", "d:\n  - !!bool d1 # c1\n  - !!null d0 # c0\nz: !!null z1\n"),
        (BLOCK, "(.d[1] | parent) |= .[1:]", "d:\n  - !!bool d1 # c1\nz: !!null z1\n"),
    ];
    check(rows)
}

#[test]
fn a_lone_write_in_with_of_the_root_keeps_the_other_text_9219() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (FLOW, r#"with(.; .d[-1] = "s")"#, "d: [!!null d0, s] # c\nm: {t: !!bool t1}\n"),
        (FLOW, r#"with(.; .d[-1] |= "s")"#, "d: [!!null d0, s] # c\nm: {t: !!bool t1}\n"),
        (FLOW, "with(.; .d[-1] = null)", "d: [!!null d0, null] # c\nm: {t: !!bool t1}\n"),
        (BLOCK, r#"with(.; .d[-1] = "s")"#, "d:\n  - !!null d0 # c0\n  - s # c1\nz: !!null z1\n"),
    ];
    check(rows)
}

/// yq prints `!!null d1` here. Reading the `with` as its body would print `d0` on that item, so the
/// text is dropped instead.
#[test]
fn a_with_that_writes_several_nodes_puts_no_text_on_another_item_9219() -> Result<()> {
    check(&[(
        "[!!null d0, !!null d1, 1]\n",
        "with(.; .[(0,3)] = 5)",
        "[5, !!null null, 1, 5]\n",
    )])
}
