//! #9219: a plain `=` through `parent` (`(.m.t | parent) = .z`) printed the value (`null`, `false`)
//! where yq prints the text of the mis-tagged `!!bool` or `!!null` scalar it copied, and in a chain
//! of stages it dropped the text of every such scalar in the document. Every exact row was captured
//! from yq v4.53.3.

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
fn a_copy_to_the_parent_brings_the_source_text_9219() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, "(.m[] | parent) = .z", "n: 0\nd: [!!null d0, !!bool d1]\nm: !!null z1\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent) = .z", "n: 0\nd: !!null z1\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[] | parent(1)) = .m.t", "n: 0\nd: !!bool t1\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent | .[1]) = .z", "n: 0\nd: [!!null d0, !!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[] | parent | .[]) = .m.t", "n: 0\nd: [!!bool t1, !!bool t1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.n | parent | .m.t) = .z", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!null z1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.x.y | parent) = .z", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: !!null z1\n"),
        (DOC, "(.d[0] | parent, .n) = .z", "n: !!null z1\nd: !!null z1\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent) = .m", "n: 0\nd: {t: !!bool t1, u: !!null u1}\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent) = [.z]", "n: 0\nd: [!!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (BLOCK, "(.d[1] | parent | .[0]) = .z", "d:\n  - !!null z1 # zc\n  - !!bool d1\nm:\n  a: 1 # ac\n  b: !!null b1\nn: 1\nz: !!null z1 # zc\n"),
        (BLOCK, "(.m.a | parent) = .z", "d:\n  - q # c0\n  - !!bool d1\nm: !!null z1 # zc\nn: 1\nz: !!null z1 # zc\n"),
        (BLOCK, "(.m.b | parent | .[]) = .z", "d:\n  - q # c0\n  - !!bool d1\nm:\n  a: !!null z1 # zc\n  b: !!null z1 # zc\nn: 1\nz: !!null z1 # zc\n"),
    ];
    check(rows)
}

/// The path is read in the document the stages before it leave, and a later write still takes the
/// text of what it writes.
#[test]
fn a_write_to_the_parent_in_a_chain_keeps_the_other_text_9219() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, "(.d[0] | parent) = 5 | .m.t = null", "n: 0\nd: 5\nm: {t: null, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".m.t = null | (.d[0] | parent) = 5", "n: 0\nd: 5\nm: {t: null, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".n = 1 | (.d[0] | parent | .[1]) = .z", "n: 1\nd: [!!null d0, !!null z1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent) = .z | .z = 5", "n: 0\nd: !!null z1\nm: {t: !!bool t1, u: !!null u1}\nz: 5\n"),
        (DOC, "(.d[0] | parent | .[0]) = .z | .d[0] = null", "n: 0\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent) = .z | (.m.u | parent) = .z", "n: 0\nd: !!null z1\nm: !!null z1\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent) = .m.t | .m.t = false", "n: 0\nd: !!bool t1\nm: {t: !!bool false, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent) = 5 | .n += 1", "n: 1\nd: 5\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent) = 5 | del(.m.t)", "n: 0\nd: 5\nm: {u: !!null u1}\nz: !!null z1\n"),
        (DOC, "(.d[0] | parent | .[0]) = null | .n = 2", "n: 2\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
    ];
    check(rows)
}

/// Beside a `del` that moves items the target is not named, so each comment and text stays with the
/// item it was written on.
#[test]
fn a_parent_target_after_an_item_moving_del_keeps_comments_in_place_9219() -> Result<()> {
    let doc = "n: 0\nd:\n  - !!null d0 # zero\n  - !!bool d1 # one\n  - !!null d2 # two\nm: {t: !!bool t1}\nz: !!null z1\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (doc, "del(.d[0]) | (.m.t | parent) = 5", "n: 0\nd:\n  - !!bool d1 # one\n  - !!null d2 # two\nm: 5\nz: !!null z1\n"),
        (doc, r#"del(.d[0]) | (.m.t | parent | .[]) = "s""#, "n: 0\nd:\n  - !!bool d1 # one\n  - !!null d2 # two\nm: {t: s}\nz: !!null z1\n"),
        (doc, r#"del(.d[0]) | (.d[] | parent | .[]) = "s""#, "n: 0\nd:\n  - s # one\n  - s # two\nm: {t: !!bool t1}\nz: !!null z1\n"),
        (doc, "del(.d[0]) | (.d[] | parent) = .z // 1", "n: 0\nd: 1\nm: {t: !!bool t1}\nz: !!null z1\n"),
    ];
    check(rows)
}

/// Where the nodes cannot be told for certain the copy prints the value, as before: a number naming
/// a mapping's key, targets at different depths, and an anchor in the document, which gives up the
/// source's own text too. yq prints `!!null z1` (`!!null a1`) at the source and each target.
#[test]
fn an_uncertain_parent_target_takes_no_text_9219() -> Result<()> {
    let anchored = "n: 0\na: &a !!null a1\nd: [!!null d0]\n";
    for (doc, filter, text, times) in [
        (DOC, "(.m.t | parent | .[0]) = .z", "z1", 1),
        (DOC, "(.d[0] | parent, .m.t) = .z", "z1", 1),
        (anchored, "(.d[0] | parent) = .a", "a1", 0),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        assert_eq!(out.matches(text).count(), times, "{filter}: {out:?}");
    }
    Ok(())
}
