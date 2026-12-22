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

#[test]
fn a_later_write_to_a_copy_or_update_keeps_untouched_tagged_text_9215() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".x = .d | .x[0] = 5", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [5, !!bool d1]\n"),
        (".x = .d | .x += [5]", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1, 5]\n"),
        (".x = .d | del(.x[0])", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!bool d1]\n"),
        (".x = .d | del(.x[-1])", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0]\n"),
        (".x = .d | .n |= 1", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (".x = .d | .n |= . + 1", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (".d[0] |= null | .x = .d", "n: 0\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (".x = .d | .x[0] = null", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (".x = .d | .x[1] = false", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool false]\n"),
        (".x = .d | .x[0] |= .", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (".x = .d | .x[0] = .x[0]", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (".x = .d | .x[0] += null", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (".x = .d | .x[0] = .z | .z = 5", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: 5\nx: [!!null z1, !!bool d1]\n"),
        (".x = .d | .x[0] += .z", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null z1, !!bool d1]\n"),
        (".x = .d | .x += [.z]", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1, !!null z1]\n"),
        (".x = .d | .x[.n] = null", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (".x = .d | .x |= reverse", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!bool d1, !!null d0]\n"),
        (".x = .d | .x |= .[1:]", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!bool d1]\n"),
        (".x = .d | .x |= . + [5]", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1, 5]\n"),
        (".x = .d | with(.x; .[0] = 5)", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [5, !!bool d1]\n"),
        (".x = .d | .d[0] = 5", "n: 0\nd: [5, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (".x = .d | del(.d[0])", "n: 0\nd: [!!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (".x = .d | .y = .x | .y[0] = 5", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\ny: [5, !!bool d1]\n"),
        (".x = .m | .x.t = 5", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: {t: 5, u: !!null u1}\n"),
        (".x = .m | del(.x.t)", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: {u: !!null u1}\n"),
        (".x = .m | .x *= {\"t\": false}", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: {t: !!bool false, u: !!null u1}\n"),
        (".x = .m | .x += {\"w\": 5}", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: {t: !!bool t1, u: !!null u1, w: 5}\n"),
        (".x = [.z]", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx:\n  - !!null z1\n"),
        (".d |= .[1:]", "n: 0\nd: [!!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (".d = (.d | .[1:])", "n: 0\nd: [!!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (".d = (.d | reverse)", "n: 0\nd: [!!bool d1, !!null d0]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (".d |= . + [5]", "n: 0\nd: [!!null d0, !!bool d1, 5]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
    ];
    check(rows)
}

#[test]
fn copy_writes_over_plain_null_aliases_slices_and_soundness_9215() -> Result<()> {
    let alias_doc = "a: &a [!!null d0, !!bool d1]\nb: *a\nn: 0\n";
    let d_only = "d: [!!null d0, !!bool d1]\n";
    #[rustfmt::skip]
    let exact: &[(&str, &str, &str)] = &[
        ("n: null\nd: [!!null d0, !!bool d1]\n", ".x = .d | .x[0] = .n", "n: null\nd: [!!null d0, !!bool d1]\nx: [!!null null, !!bool d1]\n"),
        ("n: null\nd: [!!null d0, !!bool d1]\n", ".x = .d | .x[0] += .n", "n: null\nd: [!!null d0, !!bool d1]\nx: [!!null null, !!bool d1]\n"),
        (alias_doc, ".x = .a | del(.b) | .n |= 1", "a: &a [!!null d0, !!bool d1]\nn: 1\nx: [!!null d0, !!bool d1]\n"),
        (alias_doc, ".x = .a | .x[0] |= null", "a: &a [!!null d0, !!bool d1]\nb: *a\nn: 0\nx: [!!null null, !!bool d1]\n"),
        (alias_doc, ".x = .a | .x[0] |= .", "a: &a [!!null d0, !!bool d1]\nb: *a\nn: 0\nx: [!!null d0, !!bool d1]\n"),
        ("d: [!!null \"d0\", !!bool 'd1']\nn: 0\n", ".x = .d | .x[0] = null", "d: [!!null \"d0\", !!bool 'd1']\nn: 0\nx: [!!null \"null\", !!bool 'd1']\n"),
        ("s: [{n: 0, d: [!!null d0, !!bool d1], z: !!null z1}]\n", ".s[0:] | .[0].x = .[0].d | .[0].x[0] = 5", "- {n: 0, d: [!!null d0, !!bool d1], z: !!null z1, x: [5, !!bool d1]}\n"),
        ("s: [{n: 0, d: [!!null d0, !!bool d1], z: !!null z1}]\n", ".s[0:] | .[0].x = [.[0].z]", "- {n: 0, d: [!!null d0, !!bool d1], z: !!null z1, x: [!!null z1]}\n"),
        ("s: [{n: 0, d: [!!null d0, !!bool d1], z: !!null z1}]\n", ".s[0:] | .[0].x = .[0].d | .[0].n = 1", "- {n: 1, d: [!!null d0, !!bool d1], z: !!null z1, x: [!!null d0, !!bool d1]}\n"),
        ("x: [!!null x0, !!null x1]\nz: !!null z1\n", ".x = [.z]", "x: [!!null z1]\nz: !!null z1\n"),
        ("x: [!!null x0, !!null x1]\nz: !!null z1\n", ".x = [null]", "x: [null]\nz: !!null z1\n"),
        ("x: [!!null x0, !!null x1]\nz: !!null z1\n", ".x = [.z] | .x += [null]", "x: [!!null z1, null]\nz: !!null z1\n"),
        ("x: [!!null x0, !!null x1]\nz: !!null z1\n", ".x = [.z] | .x = .x + [null]", "x: [!!null z1, null]\nz: !!null z1\n"),
        ("x: [!!null x0, !!bool x1]\nz: !!null z1\n", ".x = [.z] | .x += [false]", "x: [!!null z1, false]\nz: !!null z1\n"),
        ("d: [!!null d0, !!null d1]\n", ".d |= .[1:]", "d: [!!null d1]\n"),
        ("d: [!!null d0, !!null d1]\n", ".d |= .[0:1]", "d: [!!null d0]\n"),
    ];
    for &(doc, filter, expected) in exact {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    // Soundness checks: never resurrect or leak mis-tagged text on overwritten/unrepresented slots.
    #[rustfmt::skip]
    let soundness: &[(&str, &str, &str, &[&str])] = &[
        (alias_doc, ".x = .a | .x |= [null, false]", "\nx:", &["d0", "d1"]),
        (DOC, ".x = .m | .x += .m", "\nx:", &["t1"]),
        (DOC, ".x = .d | .x -= .d", "\nx:", &["d0", "d1"]),
        (DOC, ".d |= . + [(.[0] = null | 5)]", "\nd:", &["d0"]),
        (DOC, ".x = .d | .n |= (parent | .x[0] = null | 1)", "\nx:", &["d0"]),
        (DOC, ".x = .d | with(.n; (parent | .x[0]) = null)", "\nx:", &["d0"]),
        (d_only, ".x = .d | .e = {\"f\": [null, false]} | .x = .e.f", "\nx:", &["d0", "d1"]),
        (d_only, ".x = .d | .e = [[null, false]] | .x = .e[0]", "\nx:", &["d0", "d1"]),
        ("d: [!!null d0, !!bool d1]\ne: {d: [null, false], x: [null, false]}\n", ".x = .d | . = .e", "", &["d0", "d1"]),
        ("d: {a: {b: null}, b: !!null d1}\n", ".x = .d | .x = .x.a", "\nx:", &["d1"]),
    ];
    for &(doc, filter, section, gone) in soundness {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        let tail = if section.is_empty() {
            out.as_str()
        } else {
            out.rsplit_once(section).map_or(out.as_str(), |(_, t)| t)
        };
        for text in gone {
            assert!(!tail.contains(text), "{filter}: {out:?}");
        }
    }
    let (out, stderr, code) = run_yq_stdin_with_stderr(".x = .d | .x += .d", DOC, &[])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert!(out.contains("x: [!!null d0, !!bool d1, "), "{out:?}");
    Ok(())
}
