//! #9219: mis-tagged `!!bool` and `!!null` text through `sort_keys` chains, computed `|=`/`+=`
//! writes, `P |= . // rhs` truthy targets, and non-root `with(P; ..)` writes. Every exact row was
//! captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "n: 0\nd: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\n";
const BLOCK: &str = "z: !!null z1 # zc\nd:\n  - !!null d0 # c0\n  - !!bool d1 # c1\nm:\n  u: !!null u1 # cu\n  t: !!bool t1 # ct\nn: 0\n";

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
fn sort_keys_stages_keep_copies_and_mistagged_text_9219() -> Result<()> {
    let map_doc = "m: {u: !!null u1, t: !!bool t1}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, "sort_keys(.) | .d[0] = 5", "d: [5, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nn: 0\nz: !!null z1\n"),
        (DOC, r#"sort_keys(.m) | .d[-1] = "s""#, "n: 0\nd: [!!null d0, s]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, r#"sort_keys(.m) | .d[-1] |= "s""#, "n: 0\nd: [!!null d0, s]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, "sort_keys(..) | .d[.n] = .z", "d: [!!null z1, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nn: 0\nz: !!null z1\n"),
        (DOC, "sort_keys(.) | .x = .z", "d: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nn: 0\nz: !!null z1\nx: !!null z1\n"),
        (DOC, ".x = .z | sort_keys(.)", "d: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nn: 0\nx: !!null z1\nz: !!null z1\n"),
        (DOC, "sort_keys(.) | .x = .d | .x[0] = null", "d: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nn: 0\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (DOC, "sort_keys(.) | .d += [1]", "d: [!!null d0, !!bool d1, 1]\nm: {u: !!null u1, t: !!bool t1}\nn: 0\nz: !!null z1\n"),
        (DOC, ".d += [1] | sort_keys(.)", "d: [!!null d0, !!bool d1, 1]\nm: {u: !!null u1, t: !!bool t1}\nn: 0\nz: !!null z1\n"),
        (map_doc, "sort_keys(.m) | .x = .m", "m: {t: !!bool t1, u: !!null u1}\nx: {t: !!bool t1, u: !!null u1}\n"),
        (map_doc, "sort_keys(.m) | .x = .m | .m = 5", "m: 5\nx: {t: !!bool t1, u: !!null u1}\n"),
        (map_doc, "sort_keys(.m) | .m[(.m | keys[0])] |= false", "m: {t: !!bool false, u: !!null u1}\n"),
        (BLOCK, "sort_keys(.) | .d[.n] = .z", "d:\n  - !!null z1 # zc\n  - !!bool d1 # c1\nm:\n  u: !!null u1 # cu\n  t: !!bool t1 # ct\nn: 0\nz: !!null z1 # zc\n"),
        (BLOCK, r#"sort_keys(.m) | .d[-1] |= "s""#, "z: !!null z1 # zc\nd:\n  - !!null d0 # c0\n  - s # c1\nm:\n  t: !!bool t1 # ct\n  u: !!null u1 # cu\nn: 0\n"),
        (BLOCK, "sort_keys(.) | .x = .z", "d:\n  - !!null d0 # c0\n  - !!bool d1 # c1\nm:\n  u: !!null u1 # cu\n  t: !!bool t1 # ct\nn: 0\nz: !!null z1 # zc\nx: !!null z1 # zc\n"),
        (BLOCK, ".x = .z | sort_keys(.)", "d:\n  - !!null d0 # c0\n  - !!bool d1 # c1\nm:\n  u: !!null u1 # cu\n  t: !!bool t1 # ct\nn: 0\nx: !!null z1 # zc\nz: !!null z1 # zc\n"),
    ];
    check(rows)
}

#[test]
fn computed_updates_compounds_and_alt_targets_keep_untouched_text_9219() -> Result<()> {
    let pair = "d: [!!null d0, !!bool d1]\nm: [!!null m0, !!bool m1, !!null m2]\n";
    let yes_mix = "d: [!!null d0, !!bool yes, !!bool d1]\n";
    let nested_arr = "a: [[!!null a0, !!bool a1], [!!null b0, !!bool b1]]\n";
    let nested_map = "m: {a: {x: 1, t: !!bool t1}, b: {x: 2, u: !!null u1}}\n";
    let add_key = "k: x\nm: {t: !!bool t1}\nz: !!null z1\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, r#"(.d[-1], .m.u) |= "x""#, "n: 0\nd: [!!null d0, x]\nm: {u: x, t: !!bool t1}\nz: !!null z1\n"),
        (DOC, r#"(.d[-1], .m.u) |= "x" | .z = 5"#, "n: 0\nd: [!!null d0, x]\nm: {u: x, t: !!bool t1}\nz: 5\n"),
        (DOC, r#"(.d[-1], .z) |= "x""#, "n: 0\nd: [!!null d0, x]\nm: {u: !!null u1, t: !!bool t1}\nz: x\n"),
        (DOC, r#".d[-1] |= "s" | .m.t = 5"#, "n: 0\nd: [!!null d0, s]\nm: {u: !!null u1, t: 5}\nz: !!null z1\n"),
        (DOC, r#".m.t = 5 | .d[-1] |= "s""#, "n: 0\nd: [!!null d0, s]\nm: {u: !!null u1, t: 5}\nz: !!null z1\n"),
        (DOC, ".d[.n] += 1 | .m.t = 5", "n: 0\nd: [1, !!bool d1]\nm: {u: !!null u1, t: 5}\nz: !!null z1\n"),
        (DOC, ".d[.n] += .z", "n: 0\nd: [!!null z1, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\n"),
        (add_key, ".m[.k] += .z", "k: x\nm: {t: !!bool t1, x: !!null z1}\nz: !!null z1\n"),
        (DOC, r#".x = .d | .x[-1] |= "s""#, "n: 0\nd: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\nx: [!!null d0, s]\n"),
        (DOC, ".x = .d | .x[-1] |= null", "n: 0\nd: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\nx: [!!null d0, null]\n"),
        (DOC, ".x = .d | .x[.n] |= null", "n: 0\nd: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (DOC, ".x = .d | .x[.n] += 1", "n: 0\nd: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\nx: [1, !!bool d1]\n"),
        (DOC, r#"(.d[0] | parent | .[1]) |= "s" | .m.t = 5"#, "n: 0\nd: [!!null d0, s]\nm: {u: !!null u1, t: 5}\nz: !!null z1\n"),
        (DOC, "(.d[] | select(. == null) | parent) += [1]", "n: 0\nd: [!!null d0, !!bool d1, 1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\n"),
        (DOC, ".d[-1] |= .", DOC),
        (nested_arr, ".a[-1] += [1]", "a: [[!!null a0, !!bool a1], [!!null b0, !!bool b1, 1]]\n"),
        (nested_map, r#".m[] *= {"x": 2}"#, "m: {a: {x: 2, t: !!bool t1}, b: {x: 2, u: !!null u1}}\n"),
        ("d: [!!null d0, !!bool d1, !!null d2]\n", r#"del(.d[0]) | .d[-1] |= "s""#, "d: [!!bool d1, s]\n"),
        (pair, "(.d, .m[(0, 1)]) |= . // false", "d: [!!null d0, !!bool d1]\nm: [false, !!bool false, !!null m2]\n"),
        (pair, ". | (.d, .m[(0, 1)]) |= . // false", "d: [!!null d0, !!bool d1]\nm: [false, !!bool false, !!null m2]\n"),
        (pair, "(.d, .m[(0, 1)]) |= . // false | sort_keys(.)", "d: [!!null d0, !!bool d1]\nm: [false, !!bool false, !!null m2]\n"),
        (DOC, "(.d, .m.t) |= . // false", "n: 0\nd: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool false}\nz: !!null z1\n"),
        (yes_mix, ".d[] |= . // false", "d: [false, !!bool yes, !!bool false]\n"),
        ("a: !!bool \"yes\"\nb: !!bool \"maybe\"\n", ".[] |= . // false", "a: !!bool \"yes\"\nb: !!bool \"false\"\n"),
        ("m: {u: !!null u1, t: !!bool yes}\nd: [!!null d0, !!bool d1]\n", "sort_keys(.m) | (.d, .m[]) |= . // false", "m: {t: !!bool yes, u: false}\nd: [!!null d0, !!bool d1]\n"),
    ];
    check(rows)
}

#[test]
fn non_root_with_keeps_untouched_text_and_stays_sound_on_growth_9219() -> Result<()> {
    let keys3 = "m: {t: !!bool t1, u: !!null u1, v: !!null v1}\n";
    let comp_k = "m: {k: t, u: !!null u1, t: !!bool t1}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, r#"with(.d; .[-1] = "s")"#, "n: 0\nd: [!!null d0, s]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\n"),
        (DOC, r#"with(.d; .[-1] |= "s")"#, "n: 0\nd: [!!null d0, s]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\n"),
        (DOC, "with(.d; .[-1] = null)", "n: 0\nd: [!!null d0, null]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\n"),
        (DOC, "with(.d; . += [1])", "n: 0\nd: [!!null d0, !!bool d1, 1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\n"),
        (DOC, "with(.d; . |= . + [1])", "n: 0\nd: [!!null d0, !!bool d1, 1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\n"),
        (DOC, "with(.m; . |= . // false)", DOC),
        (DOC, r#"with(.missing; .["a", "b"] = 5)"#, "n: 0\nd: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nz: !!null z1\nmissing:\n  a: 5\n  b: 5\n"),
        (keys3, r#"with(.m; .["t", "v"] = 5)"#, "m: {t: 5, u: !!null u1, v: 5}\n"),
        (comp_k, "with(.m; .[.k] = 5)", "m: {k: t, u: !!null u1, t: 5}\n"),
        (comp_k, "sort_keys(.m) | with(.m; .[.k] = 5)", "m: {k: t, t: 5, u: !!null u1}\n"),
        (BLOCK, r#"with(.d; .[-1] |= "s")"#, "z: !!null z1 # zc\nd:\n  - !!null d0 # c0\n  - s # c1\nm:\n  u: !!null u1 # cu\n  t: !!bool t1 # ct\nn: 0\n"),
        (DOC, "sort_keys(.)", "d: [!!null d0, !!bool d1]\nm: {u: !!null u1, t: !!bool t1}\nn: 0\nz: !!null z1\n"),
        ("a: {b: [1, 2]}\nz: !!null z1\n", "with(.a.b; .[-1] = 5)", "a: {b: [1, 5]}\nz: !!null z1\n"),
    ];
    check(rows)?;
    // Soundness checks: multi-target array growth in `with`, computed reshape, nested write or
    // metadata-dependent `sort_keys`, and metadata-dependent stages never misattribute text.
    for (doc, filter, gone, kept) in [
        (
            "d: [!!null d0, !!null d1, 1]\nm: {t: !!bool t1}\n",
            "with(.d; .[(0, 3)] = 5)",
            &["d0"][..],
            &["t1"][..],
        ),
        (
            "m: {a: [!!null d0, !!null d1, 1], t: !!bool t1}\n",
            "with(.m; .a[(0, 3)] = 5)",
            &["d0"][..],
            &["t1"][..],
        ),
        (
            "a: [[!!bool a0, !!bool a1], [!!bool b0, !!bool b1]]\n",
            ".a[-1] |= reverse",
            &["b0", "b1"][..],
            &["a0", "a1"][..],
        ),
        (
            "a: [[!!bool a0, !!bool a1], [!!bool b0, !!bool b1]]\n",
            ".a[-1] = (.a[1] | reverse)",
            &[][..],
            &["a0", "a1", "[!!bool b1, !!bool b0]"][..],
        ),
        (
            "m: {u: !!null u1, t: !!bool t1} # c\n",
            r#"sort_keys(select(.m | line_comment == "c") | .m) | .m[(.m | keys[0])] |= false"#,
            &["t1"][..],
            &[][..],
        ),
        (
            "n: 0\nd: [!!null d0, !!bool keep0]\n---\nn: 0\nd: [!!null d0, !!bool d1]\n",
            ".n |= di | .d[.n] |= false",
            &["d1"][..],
            &[][..],
        ),
        (
            DOC,
            r#"with(.d[-1]; . = "s")"#,
            &["d1"][..],
            &["t1", "u1", "z1"][..],
        ),
        (
            DOC,
            "sort_keys(.m.t = false) | .x = .m.t",
            &["t1"][..],
            &[][..],
        ),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        for text in gone {
            assert!(!out.contains(text), "{filter}: {out:?}");
        }
        for text in kept {
            assert!(out.contains(text), "{filter}: {out:?}");
        }
    }
    Ok(())
}
