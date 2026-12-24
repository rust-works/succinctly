//! #9219: a write through `parent` (`(.d[0] | parent) = 5`) forgot the text of every mis-tagged
//! `!!bool` and `!!null` scalar in the document, where yq keeps the text of each node the write does
//! not replace. Every row was captured from yq v4.53.3.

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
fn a_write_to_the_parent_keeps_the_text_of_the_other_nodes_9219() -> Result<()> {
    check(&[
        (
            "(.d[0] | parent) = 5",
            "n: 0\nd: 5\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.d[] | parent) = 5",
            "n: 0\nd: 5\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.d[0] | parent) = null",
            "n: 0\nd: null\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.d[0] | parent, .m.t) = 5",
            "n: 0\nd: 5\nm: {t: 5, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.x.y | parent) = 5",
            "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: 5\n",
        ),
    ])
}

#[test]
fn a_write_under_the_parent_replaces_only_the_nodes_it_reaches_9219() -> Result<()> {
    check(&[
        (
            "(.n | parent | .d[0]) = 5",
            "n: 0\nd: [5, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.d[] | parent | .[0]) = 5",
            "n: 0\nd: [5, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.d[0] | parent(0)) = 5",
            "n: 0\nd: [5, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.d[0] | parent(2) | .z) = 5",
            "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: 5\n",
        ),
        (
            "(.d[0] | parent | .[2]) = 5",
            "n: 0\nd: [!!null d0, !!bool d1, 5]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
    ])
}

#[test]
fn a_write_to_the_parent_never_prints_old_text_over_a_new_equal_value_9219() -> Result<()> {
    check(&[
        (
            "(.d[0] | parent | .[0]) = null",
            "n: 0\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.d[0] | parent | .[0]) |= null",
            "n: 0\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.m.t | parent | .t) = false",
            "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool false, u: !!null u1}\nz: !!null z1\n",
        ),
        (
            "(.n | parent | .d[1]) = false",
            "n: 0\nd: [!!null d0, !!bool false]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n",
        ),
    ])
}

#[test]
fn an_append_to_the_parent_keeps_its_elements_text_9219() -> Result<()> {
    let appended =
        "n: 0\nd: [!!null d0, !!bool d1, 1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n";
    check(&[
        ("(.d[0] | parent) += [1]", appended),
        ("(.d[0] | parent) |= . + [1]", appended),
    ])
}
