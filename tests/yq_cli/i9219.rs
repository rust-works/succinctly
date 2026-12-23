//! #9219: a copy to a target whose path names its nodes only when it runs (`.m[] = .z`,
//! `.d[.n] = .z`) printed the value (`null`, `false`) where yq prints the text of the mis-tagged
//! `!!bool` or `!!null` scalar it copied, and a computed target in a chain of stages gave up the
//! text of nodes it does not write. The presentation passes now read such an assignment as one to
//! the nodes the path names in the document its stage finds. Every exact row was captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n";
const BLOCK: &str =
    "d:\n  - q # c0\n  - !!bool d1\nm:\n  a: 1 # ac\n  b: !!null b1\nn: 1\nz: !!null z1 # zc\n";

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
fn a_copy_to_a_computed_target_brings_the_source_text_9219() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, ".m[] = .z", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!null z1, u: !!null z1}\nz: !!null z1\n"),
        (DOC, ".d[.n] = .z", "n: 0\nd: [!!null z1, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[.n] = .m.t", "n: 0\nd: [!!bool t1, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[1 - 1] = .z", "n: 0\nd: [!!null z1, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[-1] = .m.t", "n: 0\nd: [!!null d0, !!bool t1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[(0, 1)] = .z", "n: 0\nd: [!!null z1, !!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[5 - 3] = .z", "n: 0\nd: [!!null d0, !!bool d1, !!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[.n], .m.t) = .z", "n: 0\nd: [!!null z1, !!bool d1]\nm: {t: !!null z1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".m[\"t\" + \"\"] = .z", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!null z1, u: !!null u1}\nz: !!null z1\n"),
        (BLOCK, ".m[] = .z", "d:\n  - q # c0\n  - !!bool d1\nm:\n  a: !!null z1 # zc\n  b: !!null z1 # zc\nn: 1\nz: !!null z1 # zc\n"),
        (BLOCK, ".d[.n - 1] = .z", "d:\n  - !!null z1 # zc\n  - !!bool d1\nm:\n  a: 1 # ac\n  b: !!null b1\nn: 1\nz: !!null z1 # zc\n"),
    ];
    check(rows)
}

/// The source may be one of the targets: every target takes the node as the document had it.
#[test]
fn a_fan_out_over_its_own_source_copies_the_text_it_read_9219() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, ".d[] = .d[0]", "n: 0\nd: [!!null d0, !!null d0]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[] = .d[1]", "n: 0\nd: [!!bool d1, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".m[] = .m.t", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!bool t1}\nz: !!null z1\n"),
        (DOC, ".m[] = .m.u", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!null u1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[.n] = .d[.n]", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
    ];
    check(rows)
}

/// Each path is read in the document the stages before it leave, and a later write still takes the
/// text of what it writes.
#[test]
fn a_computed_target_in_a_chain_is_read_at_its_own_stage_9219() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, ".d[.n] = 5 | .m.t = null", "n: 0\nd: [5, !!bool d1]\nm: {t: null, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".m.t = null | .d[.n] = 5", "n: 0\nd: [5, !!bool d1]\nm: {t: null, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".n = 1 | .d[.n] = .z", "n: 1\nd: [!!null d0, !!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[.n] = .z | .z = 5", "n: 0\nd: [!!null z1, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: 5\n"),
        (DOC, ".d[.n] = .z | .d[0] = null", "n: 0\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[-1] = .z | .d[.n] = null", "n: 0\nd: [!!null null, !!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[.n] = .z | .d[.n + 1] = .z", "n: 0\nd: [!!null z1, !!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".m[.n] = .z", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1, 0: !!null z1}\nz: !!null z1\n"),
        (DOC, "del(.d[0]) | .d[.n] = .z", "n: 0\nd: [!!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d += [1] | .d[-1] = .z", "n: 0\nd: [!!null d0, !!bool d1, !!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
    ];
    check(rows)
}

/// Where the nodes cannot be told for certain the copy stays plain, as before: never the text on a
/// node the write may not have reached, or inside a copy that changed it.
#[test]
fn an_uncertain_computed_target_takes_no_text_9219() -> Result<()> {
    for (filter, text, times) in [
        ("(.d[] | select(. == null)) = .z", "z1", 1),
        ("(.d[], .n) = .z", "z1", 1),
        (".d[.n] = .d", "d0", 0),
        (".q[] = .z", "z1", 1),
        (".d[.n] = (.m.u = null | .z)", "u1", 0),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        assert_eq!(out.matches(text).count(), times, "{filter}: {out:?}");
    }
    Ok(())
}

/// A `del` that moves items beside a computed target: the text of a removed item is not printed on
/// one that stays. Where the chain is not replayed by stage the text of the others is given up,
/// which yq keeps (`!!null d2`).
#[test]
fn a_removed_item_leaves_no_text_on_a_survivor_9219() -> Result<()> {
    let doc = "n: 0\nd: [!!null d0, !!null d1, !!null d2]\n";
    for (filter, gone) in [
        (".d[.n] = .n + 1 | del(.d[1])", &["d0", "d1"]),
        (".n |= . + 1 | .d[.n] = null | del(.d[0])", &["d0", "d1"]),
        (".n = .n + 1 | .d[.n] = .z | del(.d[\"0\"])", &["d0", "d1"]),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        for text in gone {
            assert!(!out.contains(text), "{filter}: {out:?}");
        }
    }
    Ok(())
}

/// Beside `with(P; write)` or a key that counts from the end, a computed target leaves the text of
/// the nodes neither of them writes.
#[test]
fn a_computed_target_beside_a_with_keeps_untouched_text_9219() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, ".d[] = null | with(.m; .t = null)", "n: 0\nd: [!!null null, null]\nm: {t: null, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "with(.m; .t = null) | .d[] = null", "n: 0\nd: [!!null null, null]\nm: {t: null, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d[] = .n | with(.m; .t = null)", "n: 0\nd: [0, 0]\nm: {t: null, u: !!null u1}\nz: !!null z1\n"),
        ("d: [!!null d0, !!null d1]\ne: [!!null e0, !!null e1]\n", ".d[] = 5 | .e[\"-1\"] = 1", "d: [5, 5]\ne: [!!null e0, 1]\n"),
    ];
    check(rows)
}

/// A stage that yields nothing leaves no document to read a later path in, and an anchor may put
/// the written node elsewhere, so the copy there stays plain where yq prints `!!null a1`.
#[test]
fn a_computed_target_that_cannot_be_read_is_left_alone_9219() -> Result<()> {
    check(&[(DOC, "select(.n == 1) | .d[.n] = .z", "")])?;
    let doc = "n: 0\na: &a !!null a1\nd: [!!null d0]\n";
    let (out, stderr, code) = run_yq_stdin_with_stderr(".d[.n] = .a", doc, &[])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert!(!out.contains("!!null a1]"), "{out:?}");
    Ok(())
}
