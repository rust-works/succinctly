//! #9215: a write whose path names its nodes only when it runs (`.d[.n] = 5`, `.m[.n] = null`,
//! `(.d[.n], .m.t) = 5`) forgot the text of every mis-tagged `!!bool` and `!!null` scalar in the
//! document (`!!bool d1` printed as `!!bool false`), where yq keeps the text of each node the write
//! does not replace. The text is now forgotten only at the nodes `path(P)` names in the document
//! the write reads. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn a_computed_path_replaces_only_the_nodes_it_names_9215() -> Result<()> {
    check(&[
        (
            ".d[.n] = 5",
            "n: 0\nd: [5, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            ".d[.n] |= 5",
            "n: 0\nd: [5, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            ".d[.n] += 1",
            "n: 0\nd: [1, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            ".d[1 - 1] = null",
            "n: 0\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            ".d[.n] = null",
            "n: 0\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.d[.n], .m.t) = 5",
            "n: 0\nd: [5, !!bool d1]\nm: {t: 5, u: !!null u1}\nz: !!null z1\n",
        ),
    ])
}

#[test]
fn a_computed_key_that_makes_a_new_member_keeps_the_others_text_9215() -> Result<()> {
    check(&[
        (
            ".m[.n] = null",
            "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1, 0: null}\nz: !!null z1\n",
        ),
        (
            ".m[.n] = 5",
            "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1, 0: 5}\nz: !!null z1\n",
        ),
    ])
}

#[test]
fn a_fan_out_write_never_prints_old_text_over_a_new_equal_value_9215() -> Result<()> {
    check(&[(
        ".m[] = null",
        "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: null, u: !!null null}\nz: !!null z1\n",
    )])
}
