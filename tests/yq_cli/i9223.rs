//! #9223: a write whose path computes a key from a node-metadata getter (`.a[0 | line] = 5`) ran
//! itself without end after an earlier write (`del(.n) | ...`, `.n = 1 | ...`) and aborted with a
//! stack overflow. The write's right side is swapped for `null` when yq never reads it (a target
//! that only creates, or a no-op through a scalar), and the swapped stage came back to the same
//! branch because its path still reads metadata. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

#[test]
fn a_write_through_a_scalar_by_a_line_key_after_a_del_is_a_noop_9223() -> Result<()> {
    let input = "n: 0\na: 1\n";
    for filter in [
        "del(.n) | .a[0 | line] = 5",
        "del(.n) | .a[0 | line] += 5",
        "del(.n) | .a[0 | column] = 5",
        "del(.n) | .a.b[0 | line] = 5",
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), ("a: 1\n", 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_computed_key_read_from_another_field_after_a_write_does_not_recurse_9223() -> Result<()> {
    let (stdout, code) = run_yq_stdin("del(.n) | .a[.k | line] = 5", "n: 0\na: 1\nk: t\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("a: 1\nk: t\n", 0));
    // Any earlier write did it, not only a `del`.
    let (stdout, code) = run_yq_stdin(".n = 1 | .a[0 | line] = 5", "n: 0\na: 1\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("n: 1\na: 1\n", 0));
    Ok(())
}

/// The filter of the issue. It exits 0 now; its output still differs from yq's through a
/// custom-tagged null (`u: !foo ~` is left alone by yq and given an array here, with or without
/// the `del` and the `line`), so only the exit code is pinned.
#[test]
fn the_filter_of_the_issue_exits_zero_9223() -> Result<()> {
    let input = "n: 0\ni: 1\nk: t\nd: [!foo null, !!null d0, !!bool d1, null, false]\nm: {t: !!bool t1, u: !foo ~, v: !!null v1}\nz: !!null z1\n";
    let (stdout, code) = run_yq_stdin("del(.n) | .m.u[.k | line].t = [null]", input, &[])?;
    assert_eq!(code, 0, "{stdout}");
    assert!(stdout.starts_with("i: 1\nk: t\n"), "{stdout}");
    Ok(())
}
