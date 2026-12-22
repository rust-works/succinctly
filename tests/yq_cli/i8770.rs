//! #8770 (sound, index-exact slice): mis-tagged `!!bool`/`!!null` scalar text survives
//! `to_yaml`/`@yaml`, unwrapped bare-scalar and bound reads (`1 as $i | .c`, `.c as $v | $v`,
//! `-P`, `--eval-all`), and bare single-stage `|= reverse` (exact by index, including equal-valued
//! elements), while non-exact reorders and multi-stage writes conservatively drop mis-tagged text
//! rather than misattributing it onto the wrong element.
//!
//! Expected outputs were captured live from yq v4.53.3.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin};

fn assert_yq(doc: &str, args: &[&str], filter: &str, expected: &str) {
    let (out, code) = run_yq_stdin(filter, doc, args).unwrap();
    assert_eq!(
        (out.as_str(), code),
        (expected, 0),
        "{args:?} {filter} on {doc:?}"
    );
}

const DOC: &str = "c: !!bool maybe\nd: [!!null zzz, !!bool yes]\n";
const DOC_QUOTED: &str = "c: !!bool \"maybe\"\nd: !!null \"zzz\"\ne: !!null \"[x\"\n";
const DOC_MULTI: &str = "c: !!bool maybe\n---\nc: !!null zzz\n";

#[test]
fn bare_reverse_keeps_mistagged_text_by_exact_index() {
    let rows: &[(&str, &str, &str)] = &[
        (
            DOC,
            ".d |= reverse",
            "c: !!bool maybe\nd: [!!bool yes, !!null zzz]\n",
        ),
        (
            "[!!null zzz, !!bool yes]\n",
            ". |= reverse",
            "[!!bool yes, !!null zzz]\n",
        ),
        (
            "d: [!!bool maybe, !!bool nope]\n",
            ".d |= reverse",
            "d: [!!bool nope, !!bool maybe]\n",
        ),
        (
            "d: [!!bool maybe, !!bool false]\n",
            ".d |= reverse",
            "d: [!!bool false, !!bool maybe]\n",
        ),
        (
            "d: [!!null zzz, !!null ~]\n",
            ".d |= reverse",
            "d: [!!null ~, !!null zzz]\n",
        ),
        (
            "d: [{k: 2, v: !!bool maybe}, {k: 1, v: !!null zzz}]\n",
            ".d |= reverse",
            "d: [{k: 1, v: !!null zzz}, {k: 2, v: !!bool maybe}]\n",
        ),
        (DOC, ".d | reverse", "[!!bool yes, !!null zzz]\n"),
        (DOC, ".d | reverse | .[0]", "yes\n"),
        (DOC, ".d | reverse | .[1]", "zzz\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

#[test]
fn to_yaml_and_at_yaml_keep_mistagged_scalar_text() {
    let rows: &[(&str, &[&str], &str, &str)] = &[
        (DOC, &[], ".c | to_yaml", "maybe\n\n"),
        (DOC, &[], ".c | @yaml", "maybe\n\n"),
        (DOC, &[], ".d[0] | to_yaml", "zzz\n\n"),
        (DOC, &[], ".d[1] | to_yaml", "yes\n\n"),
        (
            DOC,
            &[],
            ". | to_yaml",
            "c: !!bool maybe\nd: [!!null zzz, !!bool yes]\n\n",
        ),
        (DOC, &[], ".d | to_yaml", "[!!null zzz, !!bool yes]\n\n"),
        (
            DOC,
            &["--unwrapScalar=false"],
            ".c | to_yaml",
            "|\n  !!bool maybe\n",
        ),
        (
            DOC,
            &["-o=json", "-I=0"],
            ".c | to_yaml",
            "\"!!bool maybe\\n\"\n",
        ),
        (
            DOC,
            &["-o=json", "-I=0"],
            ".d[0] | to_yaml",
            "\"!!null zzz\\n\"\n",
        ),
        (DOC_QUOTED, &[], ".c | to_yaml", "maybe\n\n"),
        (DOC_QUOTED, &[], ".d | to_yaml", "zzz\n\n"),
        (DOC_QUOTED, &[], ".e | to_yaml", "[x\n\n"),
        (
            DOC_QUOTED,
            &["--unwrapScalar=false"],
            ".e | to_yaml",
            "|\n  !!null \"[x\"\n",
        ),
        (DOC, &[], "1 as $i | .c | to_yaml", "maybe\n\n"),
        (DOC, &[], ".c as $v | $v | to_yaml", "maybe\n\n"),
        (DOC_MULTI, &[], ".c | to_yaml", "maybe\n\n---\nzzz\n\n"),
    ];
    for &(doc, args, filter, expected) in rows {
        assert_yq(doc, args, filter, expected);
    }
}

#[test]
fn bound_reads_and_unwrapped_scalars_keep_mistagged_text() {
    let rows: &[(&str, &[&str], &str, &str)] = &[
        (DOC, &[], "1 as $i | .c", "maybe\n"),
        (
            DOC,
            &["--unwrapScalar=false"],
            "1 as $i | .c",
            "!!bool maybe\n",
        ),
        (DOC, &["-o=json", "-I=0"], "1 as $i | .c", "false\n"),
        (DOC, &[], "1 as $i | .", DOC),
        (DOC, &[], "1 as $i | .d", "[!!null zzz, !!bool yes]\n"),
        (DOC, &[], "1 as $i | .d[0]", "zzz\n"),
        (DOC, &[], "1 as $i | .d[1]", "yes\n"),
        (DOC, &[], ".c as $v | $v", "maybe\n"),
        (DOC_QUOTED, &[], "1 as $i | .e", "[x\n"),
        (DOC, &[], "(.c = .c) | .c", "maybe\n"),
        (DOC, &[], "(.c = false) | .c", "false\n"),
        (
            DOC,
            &["-P"],
            ".",
            "c: !!bool maybe\nd:\n  - !!null zzz\n  - !!bool yes\n",
        ),
        (DOC, &["-P"], "1 as $i | .c", "maybe\n"),
        (DOC_MULTI, &[], "1 as $i | .c", "maybe\n---\nzzz\n"),
        (
            DOC_MULTI,
            &["--eval-all"],
            "select(di == 0) | .c",
            "maybe\n",
        ),
    ];
    for &(doc, args, filter, expected) in rows {
        assert_yq(doc, args, filter, expected);
    }
}

#[test]
fn inplace_bare_reverse_keeps_mistagged_text() -> Result<()> {
    let doc = "x: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\n";
    let dir = TempDir::new()?;
    let path = dir.path().join("reverse.yaml");
    std::fs::write(&path, doc)?;
    let (stdout, stderr, code) = run_yq_files(".d |= reverse", &[path.as_path()], &["-i"])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    let after = std::fs::read_to_string(&path)?;
    assert_eq!(
        after,
        "x: 1\nc: !!bool maybe\nd: [!!bool yes, !!null zzz]\n"
    );
    Ok(())
}

#[test]
fn non_exact_reorders_and_pipes_never_misattribute_mistagged_text() {
    // Repro 1: deleting the mis-tagged element and appending an equal-valued plain scalar must
    // never resurrect `maybe` onto the new element.
    let doc1 = "d: [!!bool maybe, false]\n";
    let filter1 = ".d |= (del(.[0]) | . + [false])";
    let (out1, code1) = run_yq_stdin(filter1, doc1, &[]).unwrap();
    assert_eq!(code1, 0);
    assert!(
        !out1.contains("maybe"),
        "{filter1} resurrected deleted maybe: {out1:?}"
    );
    assert_yq(
        doc1,
        &["-o=json", "-I=0"],
        filter1,
        "{\"d\":[false,false]}\n",
    );

    // Repro 2: non-bare piped reverse is conservatively dropped rather than relying on
    // value-based alignment that would put `maybe`/`maybe2` on the wrong elements.
    let doc2 = "d: [!!bool maybe, !!bool maybe2, false]\n";
    let filter2 = ".d |= (. | reverse)";
    let (out2, code2) = run_yq_stdin(filter2, doc2, &[]).unwrap();
    assert_eq!(code2, 0);
    assert!(
        !out2.contains("maybe") && !out2.contains("maybe2"),
        "{filter2} left mistagged text on non-bare reverse: {out2:?}"
    );
    assert_yq(
        doc2,
        &["-o=json", "-I=0"],
        filter2,
        "{\"d\":[false,false,false]}\n",
    );

    // Repro 3: `sort` over equal-valued nulls is conservatively dropped rather than placing `zzz`
    // at the wrong slot.
    let doc3 = "d: [!!null ~, !!null zzz]\n";
    let filter3 = ".d |= sort";
    let (out3, code3) = run_yq_stdin(filter3, doc3, &[]).unwrap();
    assert_eq!(code3, 0);
    assert!(
        !out3.contains("zzz"),
        "{filter3} left mistagged zzz on sort: {out3:?}"
    );
    assert_yq(doc3, &["-o=json", "-I=0"], filter3, "{\"d\":[null,null]}\n");

    // Pre-shift element write followed by reverse drops `.d`'s mis-tagged text cleanly while
    // leaving untouched sibling `.c` alone.
    let filter4 = ".d[0] = null | .d |= reverse";
    let (out4, code4) = run_yq_stdin(filter4, DOC, &[]).unwrap();
    assert_eq!(code4, 0);
    assert!(
        out4.starts_with("c: !!bool maybe\n"),
        "{filter4} dropped untouched sibling: {out4:?}"
    );
    assert!(
        !out4.contains("zzz"),
        "{filter4} leaked overwritten zzz: {out4:?}"
    );
    assert_yq(
        DOC,
        &["-o=json", "-I=0"],
        filter4,
        "{\"c\":false,\"d\":[true,null]}\n",
    );
}

const DOC_WRITES: &str =
    "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n";

/// What a `del` removes, for filters that write it again.
const DOC_DEL: &str = "n: 1\nm: {d: [!!null z1, 2], t: !!null z2, e: {t: !!null z3}}\n";

/// `op=`, a comma of targets and `with(P; write)` replace only what they write.
#[test]
fn a_compound_or_with_write_keeps_the_text_it_does_not_write() {
    let rows: &[(&str, &str)] = &[
        (".n += 2", "n: 3\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        (".n -= 2", "n: -1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        (".n *= 2", "n: 2\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        (".m.x += 1", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 2, t: !!bool maybe}\nz: null\n"),
        (".d += [1]", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes, 1]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        (".d += [false]", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes, false]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        (".d[0] += null", "n: 1\nc: !!bool maybe\nd: [!!null null, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        (".m += {\"y\": 2}", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe, y: 2}\nz: null\n"),
        (".m *= {\"x\": 2}", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 2, t: !!bool maybe}\nz: null\n"),
        (".m *= {\"t\": false}", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool false}\nz: null\n"),
        (".m *= {}", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        (".m += {}", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        (".[\"n\"] += 2", "n: 3\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        ("(.n, .m.x) += 1", "n: 2\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 2, t: !!bool maybe}\nz: null\n"),
        (".n += 1 | .n += 1", "n: 3\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        (".n += 1 | .c = false", "n: 2\nc: !!bool false\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        ("with(.n; . += 1)", "n: 2\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        ("with(.n; . = 3)", "n: 3\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        ("with(.c; . |= .)", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        ("with(.c; . = false)", "n: 1\nc: !!bool false\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\n"),
        ("with(.m; .x = 2)", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 2, t: !!bool maybe}\nz: null\n"),
        ("with(.m; .t = false)", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool false}\nz: null\n"),
        (". += {\"q\": 1}", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\nq: 1\n"),
        (". *= {\"q\": 1}", "n: 1\nc: !!bool maybe\nd: [!!null zzz, !!bool yes]\nm: {x: 1, t: !!bool maybe}\nz: null\nq: 1\n"),
    ];
    for &(filter, expected) in rows {
        assert_yq(DOC_WRITES, &[], filter, expected);
    }
}

/// Where a later stage may have moved the elements, the text is given up rather than misplaced,
/// where yq keeps it.
#[test]
fn a_removing_write_still_gives_the_text_up() {
    let (out, code) = run_yq_stdin(".d -= [1]", DOC_WRITES, &[]).unwrap();
    assert_eq!(code, 0);
    assert!(out.contains("c: !!bool maybe\n"), "{out:?}");
    assert!(!out.contains("zzz") && !out.contains("yes"), "{out:?}");
}

/// A write next to a `del` that moves elements, through an alias, or through a key that names an
/// integer: the text goes from the node that was written and from no other.
#[test]
fn the_written_node_is_found_past_moves_aliases_and_integer_keys() {
    let rows: &[(&str, &str, &str)] = &[
        (
            "d: [0, !!bool maybe]\n",
            "with(.d; .[1] = false | del(.[0]))",
            "d: [!!bool false]\n",
        ),
        (
            "d: [!!null z1, !!null z2]\n",
            "with(.d; .[1] = null | del(.[0]))",
            "d: [!!null null]\n",
        ),
        (
            "d: [!!null z1, 2, !!null z2]\n",
            "with(.d; .[2] = null | del(.[0]))",
            "d: [2, !!null null]\n",
        ),
        (
            "d: [!!null z1, !!null z2]\nc: 1\n",
            ".d[1] += null | del(.d[0])",
            "d: [!!null null]\nc: 1\n",
        ),
        (
            "d: [!!null z1, 2, !!null z2]\n",
            ".d[2] += null | del(.d[0])",
            "d: [2, !!null null]\n",
        ),
        (
            "d: [!!null z1, 2, !!null z2]\n",
            ".d[2] += null | del(.d[0], .d[1])",
            "d: [!!null null]\n",
        ),
        (
            "a: &x {t: !!null maybe, n: 1}\nb: *x\n",
            ".b.t += null",
            "a: &x {t: !!null null, n: 1}\nb: *x\n",
        ),
        (
            "a: &x {t: !!null maybe, n: 1}\nb: *x\n",
            ".b.n += 1 | .b.t += null",
            "a: &x {t: !!null null, n: 2}\nb: *x\n",
        ),
        (
            "m: {1: !!null maybe, a: 2}\n",
            ".m[1] += null",
            "m: {1: !!null null, a: 2}\n",
        ),
        (
            "m: {1: !!null maybe, a: 2}\n",
            ".m[1] = null",
            "m: {1: !!null null, a: 2}\n",
        ),
        (
            "m: {0x2: !!null zzz}\n",
            ".m[0x2] += null",
            "m: {0x2: !!null null}\n",
        ),
        (
            "d: [!!null zzz, 1]\n",
            ".d[\"0\"] += null",
            "d: [!!null null, 1]\n",
        ),
        (
            "d: [!!null zzz, 1]\n",
            ".d.0 += null",
            "d: [!!null null, 1]\n",
        ),
        (
            "c: !!bool maybe\nn: 1\nk: 2\n",
            ".n += 1 | del(.k)",
            "c: !!bool maybe\nn: 2\n",
        ),
        (
            "c: !!bool maybe\nn: 1\n",
            ".z += 1",
            "c: !!bool maybe\nn: 1\nz: 1\n",
        ),
        (
            "c: !!bool maybe\nd: [1]\n",
            ".d[1] += 1",
            "c: !!bool maybe\nd: [1, 1]\n",
        ),
        (
            "c: !!bool maybe\nm: {k: 2, n: 1}\n",
            "with(.m; .n += 1 | del(.k))",
            "c: !!bool maybe\nm: {n: 2}\n",
        ),
        (
            "c: !!null zzz\nn: 1\n",
            ".c.x += 1 | .n = 2",
            "c:\n  x: 1\nn: 2\n",
        ),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
    // The text of a deleted or overwritten element is not printed on another one. Where yq keeps
    // another element's text in these, it is given up: (document, filter, texts that must not show).
    let rows: &[(&str, &str, &[&str])] = &[
        (
            "d: [!!bool maybe, false]\n",
            "with(.d; del(.[0]))",
            &["maybe"],
        ),
        ("d: [!!bool maybe, false]\n", ".d |= del(.[0])", &["maybe"]),
        (
            "m: {a: [!!bool maybe, false]}\n",
            "with(.m; del(.a[0]))",
            &["maybe"],
        ),
        (
            "n: 1\nd: [!!null z1, a, !!null z2]\n",
            ".d |= del(.[0], .[1])",
            &["z1"],
        ),
        (
            "n: 1\nd: [!!null z1, a, !!null z2]\n",
            ".d |= (del(.[0]) | .[0] = \"b\")",
            &["z1"],
        ),
        (
            "n: 1\nd: [!!bool maybe, false]\n",
            ".n += 1 | del(.d[0]) | .d[1] = 5",
            &["maybe"],
        ),
        (
            "n: 1\nd: [!!bool maybe, false]\n",
            "del(.d[0]) | .d[1] = 5 | .n *= 2",
            &["maybe"],
        ),
        (
            "n: 1\nd: [!!bool maybe, false]\n",
            ".n -= 1 | del(.d[0]) | .d[1] = false",
            &["maybe"],
        ),
        (
            "a: &x [!!null z1, !!null z2]\nb: *x\n",
            ".b[0] += null",
            &["z1"],
        ),
        (
            "d: [!!null z1, !!null z2, 3]\n",
            ".d[\"-1\"] = null | .d += [5]",
            &["z1", "z2"],
        ),
        (
            "d: [!!bool m1, !!bool m2, !!bool m3]\n",
            "with(.d; .[3] = 2 | .[0] = null)",
            &["m1", "m2", "m3"],
        ),
        (
            "d: [!!bool m1, !!bool m2, !!bool m3]\n",
            "with(.d; .[\"0_0\"] = null) | with(.d; .[3] = [false])",
            &["m1", "m2", "m3"],
        ),
        (DOC_DEL, "with(.m; del(.d) | .d[1] = 2)", &["z1"]),
        (DOC_DEL, "del(.m.d) | (.m.d[1], .n) = 2", &["z1"]),
        (DOC_DEL, "with(.m; del(.d)) | .m.d[1] = 2", &["z1"]),
        (DOC_DEL, "with(.m; del(.t) | .t |= .)", &["z2"]),
        (DOC_DEL, "with(.m; del(.t) | .t = .t)", &["z2"]),
        (DOC_DEL, ".m |= del(.t) | .m.t |= .", &["z2"]),
        (DOC_DEL, "with(.m; del(.e) | .e.t |= .)", &["z3"]),
        (
            DOC_DEL,
            "with(.; del(.m) | .m.d[1] += 1)",
            &["z1", "z2", "z3"],
        ),
        (
            DOC_DEL,
            "del(.m.d) | .m.d[1] += 1 | .n line_comment = \"x\"",
            &["z1"],
        ),
        (DOC_DEL, ".n += (.m.t = null | 1)", &["z2"]),
        (DOC_DEL, ".m.d += [(.m.t = null | 1)]", &["z2"]),
    ];
    for &(doc, filter, gone) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!(code, 0, "{filter}");
        for text in gone {
            assert!(!out.contains(text), "{filter} on {doc:?}: {out:?}");
        }
    }
}

/// A string that yq reads as an index (`"0x0"`, `"1_"`) names that item, a mapping's key is named by
/// its text, and a write into a scalar other than a null changes nothing.
#[test]
fn a_write_names_the_node_by_yqs_own_rules() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("n: 1\nd: [!!null z1, !!null z2, 3]\n", ".d[1] += null | del(.d[\"0x0\"])", "n: 1\nd: [!!null null, 3]\n"),
        ("n: 1\nd: [!!null z1, !!null z2, 3]\n", "with(.d; .[1] = null | del(.[\"0x0\"]))", "n: 1\nd: [!!null null, 3]\n"),
        ("n: 1\nd: [!!null z1, !!null z2, 3]\n", ".d |= (.[1] = null | del(.[\"0_0\"]))", "n: 1\nd: [!!null null, 3]\n"),
        ("d: [{t: !!null z1}, {t: !!null z2}, 3]\n", ".d[1].t += null | del(.d[\"0x0\"])", "d: [{t: !!null null}, 3]\n"),
        ("n: 1\nd: [!!null z1, !!null z2, 3]\n", ".d[\"1_\"] += null", "n: 1\nd: [!!null z1, !!null null, 3]\n"),
        ("n: 1\nd: [!!null z1, !!null z2, 3]\n", ".d[\"0x1\"] += null", "n: 1\nd: [!!null z1, !!null null, 3]\n"),
        ("n: 1\nd: [!!null z1, !!null z2, 3]\n", ".d[\"-2\"] += null", "n: 1\nd: [!!null z1, !!null null, 3]\n"),
        ("n: 1\nd: [!!null z1, !!null z2, 3]\n", "with(.d; .[\"-2\"] = null)", "n: 1\nd: [!!null z1, !!null null, 3]\n"),
        ("d: [{t: !!null z1}, {t: !!null z2}, 3]\n", ".d[\"-2\"].t += null", "d: [{t: !!null z1}, {t: !!null null}, 3]\n"),
        ("d: [!!bool m1, !!bool m2]\n", ".d[\"-2\"] = 2 | .n = 3", "d: [2, !!bool m2]\nn: 3\n"),
        ("c: !!bool m1\nn: 1\n", ".c.x = 1", "c: !!bool m1\nn: 1\n"),
        ("c: !!bool \"maybe\"\nn: 1\n", ".c.x |= 1", "c: !!bool \"maybe\"\nn: 1\n"),
        ("c: !!bool yes\n", ".c[0] = 1", "c: !!bool yes\n"),
        ("e: !!int -0\n", ".e.x = 1", "e: !!int -0\n"),
        ("c: !!bool m1\nn: 1\n", "with(.c.x; . = 1)", "c: !!bool m1\nn: 1\n"),
        ("c: !!bool m1\nn: 1\n", ".c.x += 1", "c: !!bool m1\nn: 1\n"),
        ("c: !!bool m1\nn: 1\n", ".c.x = 1 | .n = 2", "c: !!bool m1\nn: 2\n"),
        ("c: !!null m1\nn: 1\n", ".c.x = 1", "c:\n  x: 1\nn: 1\n"),
        ("!!bool m1\n", ".x = 1", "m1\n"),
        ("m: {01: !!null z1, a: 2}\n", ".m[1] = null", "m: {01: !!null z1, a: 2, 1: null}\n"),
        ("m: {0o1: !!null z1, a: 2}\n", ".m[1] += null", "m: {0o1: !!null z1, a: 2, 1: null}\n"),
        ("m: {1: !!null z1, a: 2}\n", ".m[1] = null", "m: {1: !!null null, a: 2}\n"),
        ("m: {0: !!null zzz, 0x0: !!null yyy}\n", ".m[0] += null", "m: {0: !!null null, 0x0: !!null yyy}\n"),
        ("m: {0x2: !!null z1, a: 2}\n", ".m[0x2] += null", "m: {0x2: !!null null, a: 2}\n"),
        ("d: [!!bool m1]\n", ".d[\"0\"] |= sort_keys(.)", "d: [!!bool m1]\n"),
        ("d: [!!bool m1]\n", ".d[0] |= sort_keys(.)", "d: [!!bool m1]\n"),
        ("d: [!!bool m1]\n", ".d[0] |= (. | .)", "d: [!!bool m1]\n"),
        (DOC_DEL, "with(.m; del(.e.t) | .e.u = 1)", "n: 1\nm: {d: [!!null z1, 2], t: !!null z2, e: {u: 1}}\n"),
        (DOC_DEL, "del(.m.t) | .n += 1", "n: 2\nm: {d: [!!null z1, 2], e: {t: !!null z3}}\n"),
        (DOC_DEL, "del(.m.t.x) | .n += 1", "n: 2\nm: {d: [!!null z1, 2], t: !!null z2, e: {t: !!null z3}}\n"),
        ("d: {b: !!bool m1, a: 2}\n", ".d |= sort_keys(.)", "d: {a: 2, b: !!bool m1}\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

const DOC_BOUND: &str = "n: 1\nc: !!bool c1\nm: {t: !!bool t1}\nz: !!null z1\n";

/// A write in a bound value, a metadata write, a `sort_keys` or a right-hand side reaches the document
/// too, so the node it wrote does not print its old text. (yq keeps the text of the other nodes, which
/// is given up here.)
#[test]
fn a_write_inside_another_stage_does_not_keep_the_old_text() {
    for (filter, gone) in [
        ("(.c = false) as $x | .n += 1", "c1"),
        ("(.c = false | 1) as $x | .n += $x", "c1"),
        ("(.c |= false) as $x | .n += 1", "c1"),
        ("(.m.t |= null) as $x | .n += 1", "t1"),
        (".z = 1 | (.c = false) as $x | .n += 1", "c1"),
        ("1 as $y | (.c = false) as $x | .n += $y", "c1"),
        (".n line_comment = (.c = false | \"x\") | .n += 1", "c1"),
        ("sort_keys(.c = false) | .n += 1", "c1"),
        ("sort_keys(.m.t = null) | .n += 1", "t1"),
        ("sort_keys(.m | .t = null) | .n += 1", "t1"),
        (".n += 1 | with(.m; (.t = false) as $x | .u = 1)", "t1"),
        (".n += (.c = false | 1)", "c1"),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC_BOUND, &[]).unwrap();
        assert_eq!(code, 0, "{filter}");
        assert!(!out.contains(gone), "{filter}: {out:?}");
    }
}

/// The text a copy brings goes with the next write to the node, and stays through any other.
#[test]
fn a_write_after_a_copy_does_not_keep_the_copied_text() {
    let written = "n: !!null null\nc: !!bool c1\nm: {t: !!bool t1}\nz: !!null z1\n";
    let copied = "n: !!null z1\nc: !!bool c1\nm: {t: !!bool t1}\nz: !!null z1\n";
    for (filter, expected) in [
        (".n = .z | .n += null", written.to_string()),
        (".n = .z | .n -= null", written.to_string()),
        (".n = .z | .n = null", written.to_string()),
        (".n = .z | .n += .z", copied.to_string()),
        (".n = .z | .k += null", format!("{copied}k: null\n")),
        (".n = .z | (.n, .k) += null", format!("{written}k: null\n")),
    ] {
        assert_yq(DOC_BOUND, &[], filter, &expected);
    }
}

const COPY_QUOTED: &str =
    "n: 1\nd: [!!null 'd0', !!bool \"d1\"]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n";
const COPY_PLAIN: &str =
    "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n";
const COPY_KEYS: &str = "3: !!null k3\n4: [!!bool k4]\nd: [!!null d0]\nz: !!null z1\n";

/// A copied sequence or mapping brings the text of the mis-tagged scalars in it, to an integer key and
/// a nested target too, and keeps it when the source is written. A later write to the copy takes it away.
#[test]
fn a_copied_container_keeps_the_text_of_its_mistagged_scalars() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (COPY_QUOTED, ".[3] = .d", "n: 1\nd: [!!null 'd0', !!bool \"d1\"]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3: [!!null 'd0', !!bool \"d1\"]\n"),
        (COPY_QUOTED, ".[3][0] = .d", "n: 1\nd: [!!null 'd0', !!bool \"d1\"]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3:\n  - [!!null 'd0', !!bool \"d1\"]\n"),
        (COPY_QUOTED, ".x[0] = .d", "n: 1\nd: [!!null 'd0', !!bool \"d1\"]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx:\n  - [!!null 'd0', !!bool \"d1\"]\n"),
        (COPY_QUOTED, ".x = .d", "n: 1\nd: [!!null 'd0', !!bool \"d1\"]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null 'd0', !!bool \"d1\"]\n"),
        (COPY_QUOTED, ".x = .m", "n: 1\nd: [!!null 'd0', !!bool \"d1\"]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: {t: !!bool t1, u: !!null u1}\n"),
        (COPY_QUOTED, ".[3] = .z", "n: 1\nd: [!!null 'd0', !!bool \"d1\"]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3: !!null z1\n"),
        (COPY_PLAIN, ".[3] = .d", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".[3][0] = .d", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3:\n  - [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x[0] = .d", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx:\n  - [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x = .d", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x = .m", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: {t: !!bool t1, u: !!null u1}\n"),
        (COPY_PLAIN, ".[3] = .z", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3: !!null z1\n"),
        (COPY_PLAIN, ".[3] = .m", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3: {t: !!bool t1, u: !!null u1}\n"),
        (COPY_PLAIN, ".x.y = .m", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx:\n  y: {t: !!bool t1, u: !!null u1}\n"),
        (COPY_PLAIN, ".x = .d | .x[0] = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (COPY_PLAIN, ".x = .d | .x[1] = false", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool false]\n"),
        (COPY_PLAIN, ".x = .d | .x = [null, false]", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [null, false]\n"),
        (COPY_PLAIN, ".x = .m | .x.t = false", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: {t: !!bool false, u: !!null u1}\n"),
        (COPY_PLAIN, ".x = .d | .d = null", "n: 1\nd: null\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x = .d | .d[0] = null", "n: 1\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x = .d | .y = .x", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\ny: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".d += [5]", "n: 1\nd: [!!null d0, !!bool d1, 5]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (COPY_PLAIN, ".x[0] = .d | .x = [[null, false]]", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx:\n  - - null\n    - false\n"),
        (COPY_PLAIN, ".[3] = .d | .[3][0] = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3: [!!null null, !!bool d1]\n"),
        (COPY_PLAIN, ".[3] = .d | .[3] = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3: null\n"),
        (COPY_PLAIN, ".[3] = .z | .[3] += null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3: !!null null\n"),
        (COPY_PLAIN, "(.x, .y) = .d", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\ny: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".m = .d", "n: 1\nd: [!!null d0, !!bool d1]\nm: [!!null d0, !!bool d1]\nz: !!null z1\n"),
        (COPY_PLAIN, ".d = .m", "n: 1\nd: {t: !!bool t1, u: !!null u1}\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (COPY_PLAIN, ".d[0] = .m", "n: 1\nd: [{t: !!bool t1, u: !!null u1}, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (COPY_PLAIN, ".n = .d | .n[0] += null", "n: [!!null null, !!bool d1]\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (COPY_PLAIN, ".x = .d | .x |= [null, false]", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [null, false]\n"),
        (COPY_PLAIN, ".m.t = .d | .m.t[0] = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: [!!null null, !!bool d1], u: !!null u1}\nz: !!null z1\n"),
        (COPY_KEYS, ".a = .[3]", "3: !!null k3\n4: [!!bool k4]\nd: [!!null d0]\nz: !!null z1\na: !!null k3\n"),
        (COPY_KEYS, ".a = .[4]", "3: !!null k3\n4: [!!bool k4]\nd: [!!null d0]\nz: !!null z1\na: [!!bool k4]\n"),
        (COPY_KEYS, ".[4] = .d", "3: !!null k3\n4: [!!null d0]\nd: [!!null d0]\nz: !!null z1\n"),
        (COPY_KEYS, ".[3] = .d[0]", "3: !!null d0\n4: [!!bool k4]\nd: [!!null d0]\nz: !!null z1\n"),
        (COPY_KEYS, ".[3] = .z | .[3] = null", "3: !!null null\n4: [!!bool k4]\nd: [!!null d0]\nz: !!null z1\n"),
        (COPY_KEYS, ".[4][0] = .z", "3: !!null k3\n4: [!!null z1]\nd: [!!null d0]\nz: !!null z1\n"),
        (COPY_KEYS, ".[5] = .[4]", "3: !!null k3\n4: [!!bool k4]\nd: [!!null d0]\nz: !!null z1\n5: [!!bool k4]\n"),
        (COPY_KEYS, ".[4] = .d | .[4][0] = null", "3: !!null k3\n4: [!!null null]\nd: [!!null d0]\nz: !!null z1\n"),
        (COPY_PLAIN, ".[3] = .m | .m = {\"x\": 1}", "n: 1\nd: [!!null d0, !!bool d1]\nm: {x: 1}\nz: !!null z1\n3: {t: !!bool t1, u: !!null u1}\n"),
        (COPY_PLAIN, ".n = .z | .z = null", "n: !!null z1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null null\n"),
        (COPY_PLAIN, ".n = .z | .z = 5", "n: !!null z1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: 5\n"),
        (COPY_PLAIN, ".n = .z | del(.z)", "n: !!null z1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\n"),
        (COPY_PLAIN, ".x = .d | del(.d)", "n: 1\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x = .d | .x = .z | del(.z)", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nx: !!null z1\n"),
        (COPY_PLAIN, ".[3] = .m | del(.m)", "n: 1\nd: [!!null d0, !!bool d1]\nz: !!null z1\n3: {t: !!bool t1, u: !!null u1}\n"),
        (COPY_PLAIN, ".x = .d | .d = [null, false]", "n: 1\nd: [null, false]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".d[0] = null | .x = .d", "n: 1\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (COPY_PLAIN, ".d = [null, false] | .x = .d", "n: 1\nd: [null, false]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [null, false]\n"),
        (COPY_PLAIN, ".d = .m | .x = .d", "n: 1\nd: {t: !!bool t1, u: !!null u1}\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: {t: !!bool t1, u: !!null u1}\n"),
        (COPY_PLAIN, ".z = .d[0] | .x = .z", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null d0\nx: !!null d0\n"),
        (COPY_PLAIN, ".x = .z | .x = .d | .z = 1", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: 1\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, "(.x, .y) = .z", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: !!null z1\ny: !!null z1\n"),
        (COPY_PLAIN, "(.x, .y) = .d | .x[0] = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\ny: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, "(.x, .y) = .d | .y = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\ny: null\n"),
        (COPY_PLAIN, "(.n, .z) = .d | .x = .n", "n: [!!null d0, !!bool d1]\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: [!!null d0, !!bool d1]\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x = .d | .d[\"0\"] = null | .y = .d", "n: 1\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\ny: [!!null null, !!bool d1]\n"),
        (COPY_PLAIN, ".d[\"0\"] = null | .x = .d", "n: 1\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (COPY_PLAIN, ".m[\"t\"] = false | .x = .m", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool false, u: !!null u1}\nz: !!null z1\nx: {t: !!bool false, u: !!null u1}\n"),
        (COPY_PLAIN, "del(.m.t) | .x = .m", "n: 1\nd: [!!null d0, !!bool d1]\nm: {u: !!null u1}\nz: !!null z1\nx: {u: !!null u1}\n"),
        (COPY_PLAIN, ".x = .m | del(.m.t)", "n: 1\nd: [!!null d0, !!bool d1]\nm: {u: !!null u1}\nz: !!null z1\nx: {t: !!bool t1, u: !!null u1}\n"),
        (COPY_PLAIN, ".x = .m | .m.t = false | .y = .m", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool false, u: !!null u1}\nz: !!null z1\nx: {t: !!bool t1, u: !!null u1}\ny: {t: !!bool false, u: !!null u1}\n"),
        (COPY_PLAIN, ".x = .d | .y = .x | .x[0] = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\ny: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x += .d", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x += .d | .d = 1", "n: 1\nd: 1\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x.y = .m | .x = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: null\n"),
        (COPY_PLAIN, ".m.u = .d | .x = .m", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: [!!null d0, !!bool d1]}\nz: !!null z1\nx: {t: !!bool t1, u: [!!null d0, !!bool d1]}\n"),
        (COPY_PLAIN, ".x = .m | .m.u = .d", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: [!!null d0, !!bool d1]}\nz: !!null z1\nx: {t: !!bool t1, u: !!null u1}\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

const DOC_WALK: &str =
    "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n";
const DOC_WALK_ITEMS: &str = "[!!null r0, !!bool r1, 1]\n";

/// Targets in parentheses, under a binding, below a scalar and past the end of a sequence, and a mapping
/// merged into the document.
#[test]
fn a_write_keeps_the_text_of_every_node_it_does_not_name() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC_WALK, "with(.m; (.u += 1))", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 2}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, "with(.m; (.u = 2 | .u += 1))", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 3}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".x.y += 1", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\nx:\n  y: 1\n"),
        (DOC_WALK, ".q.r += 1", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\nq:\n  r: 1\n"),
        (DOC_WALK, ".d[5] += 1", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1, null, null, null, 1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".d[\"5\"] += 1", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1, null, null, null, 1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".s.x += 1", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".z.x += 1", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz:\n  x: 1\ns: ab\n"),
        (DOC_WALK, ".c.x.y += 1", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, "1 as $x | .n += $x", "n: 2\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, "(.n as $x | .m.u += $x)", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 2}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".n as $x | .d[0] += $x | .n += 1", "n: 2\nc: !!bool c1\nd: [1, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".n as $x | .m.u |= $x", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ". += {\"n\": 2}", "n: 2\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".n += 1 | .m.u += (.s | length)", "n: 2\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 3}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".n += 1 | .m", "{t: !!bool t1, u: 1}\n"),
        (DOC_WALK, ". *= {\"n\": 2}", "n: 2\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".m[7] += 1", "n: 1\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1, 7: 1}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK, ".n += 1 | del(.s)", "n: 2\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 1}\nz: !!null z1\n"),
        (DOC_WALK, ".n += 1 | .s as $q | .m.u += 1", "n: 2\nc: !!bool c1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: 2}\nz: !!null z1\ns: ab\n"),
        (DOC_WALK_ITEMS, ".[2] += 1", "[!!null r0, !!bool r1, 2]\n"),
        (DOC_WALK_ITEMS, ". += [5]", "[!!null r0, !!bool r1, 1, 5]\n"),
        (DOC_WALK_ITEMS, ".[\"2\"] += 1", "[!!null r0, !!bool r1, 2]\n"),
        (DOC_WALK_ITEMS, ".[\"-1\"] += 1", "[!!null r0, !!bool r1, 2]\n"),
        (DOC_WALK_ITEMS, ".[\"9\"] += 1", "[!!null r0, !!bool r1, 1, null, null, null, null, null, null, 1]\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

const COPY_ITEMS_ALIAS: &str = "n: 1\nd: &y [!!bool \"no2q\", 1]\ne: *y\nz: !!null z1\n";
const COPY_FIELDS_ALIAS: &str = "n: 1\nm: &x {t: !!bool t1, u: 1}\nb: *x\nz: !!null z1\n";
const COPY_ONE: &str = "n: 1\nz: !!null z1\n";

/// A write through an alias, or nested in another stage, reaches the source of a later copy without its path
/// saying so, and the copy then has the new value's text.
#[test]
fn a_copy_after_a_write_through_an_alias_takes_the_written_text() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (COPY_ITEMS_ALIAS, ".e[0] = false | .x.y = .d", "n: 1\nd: &y [!!bool \"false\", 1]\ne: *y\nz: !!null z1\nx:\n  y: [!!bool \"false\", 1]\n"),
        (COPY_ITEMS_ALIAS, ".x = .d | .e[0] = false", "n: 1\nd: &y [!!bool \"false\", 1]\ne: *y\nz: !!null z1\nx: [!!bool \"no2q\", 1]\n"),
        (COPY_ITEMS_ALIAS, ".x = .d", "n: 1\nd: &y [!!bool \"no2q\", 1]\ne: *y\nz: !!null z1\nx: [!!bool \"no2q\", 1]\n"),
        (COPY_ITEMS_ALIAS, ".n = 2 | .x = .d", "n: 2\nd: &y [!!bool \"no2q\", 1]\ne: *y\nz: !!null z1\nx: [!!bool \"no2q\", 1]\n"),
        (COPY_ITEMS_ALIAS, ".x.y = .d | .z = 1", "n: 1\nd: &y [!!bool \"no2q\", 1]\ne: *y\nz: 1\nx:\n  y: [!!bool \"no2q\", 1]\n"),
        (COPY_ITEMS_ALIAS, ".e[0] = false | .x = .z", "n: 1\nd: &y [!!bool \"false\", 1]\ne: *y\nz: !!null z1\nx: !!null z1\n"),
        (COPY_FIELDS_ALIAS, ".b.t = false | .x = .m", "n: 1\nm: &x {t: !!bool false, u: 1}\nb: *x\nz: !!null z1\nx: {t: !!bool false, u: 1}\n"),
        (COPY_FIELDS_ALIAS, ".x = .m | .b.t = false", "n: 1\nm: &x {t: !!bool false, u: 1}\nb: *x\nz: !!null z1\nx: {t: !!bool t1, u: 1}\n"),
        (COPY_FIELDS_ALIAS, ".b.t = false | .x.y = .m.t", "n: 1\nm: &x {t: !!bool false, u: 1}\nb: *x\nz: !!null z1\nx:\n  y: !!bool false\n"),
        (COPY_FIELDS_ALIAS, ".b.u = 2 | .x = .m", "n: 1\nm: &x {t: !!bool t1, u: 2}\nb: *x\nz: !!null z1\nx: {t: !!bool t1, u: 2}\n"),
        (COPY_ONE, ".n += (.z = null | 1) | .x = .z", "n: 2\nz: !!null null\nx: !!null null\n"),
        (COPY_PLAIN, "1 as $q | .x = .d", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

const COPY_ITEM: &str = "n: 0\nd: [!!null d0]\nz: !!null z1\n";
const COPY_SPELLED: &str = "1: !!null k1\nm: {1: !!null m1, 0x1: !!bool m2}\n";
const COPY_LONE: &str = "n: 0\nd: [!!null d0]\n";
const COPY_LONE_KEY: &str = "n: 0\nm: {t: !!null t1}\n";
const COPY_ITEMS_ALIAS_BOOL: &str = "n: 1\nd: &y [!!bool \"no2q\", 1]\ne: *y\nz: !!bool z1\n";

/// Every later write to a copy takes the old text from the node it writes, however its path names it and
/// wherever in the filter it is, and leaves it on the others.
#[test]
fn a_later_write_takes_the_copied_text_however_it_names_the_copy() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (COPY_PLAIN, ".x = .d | .x[\"1\"] = false", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool false]\n"),
        (COPY_PLAIN, ".x = .d | . += {\"n\": 2}", "n: 2\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (COPY_PLAIN, ".x = .d | . = {\"x\": [null, false]}", "x:\n  - null\n  - false\n"),
        (COPY_PLAIN, "(.[3], .y) = .z | .[] = null", "n: null\nd: null\nm: null\nz: !!null null\n3: !!null null\ny: !!null null\n"),
        (COPY_PLAIN, ".[3] = .z | .[\"3\"] = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n3: !!null null\n"),
        (COPY_PLAIN, ".x = .z | .x = .x", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: !!null z1\n"),
        (COPY_PLAIN, ".x = .d | .x = .x | .x[0] = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (COPY_PLAIN, ".m.t = .z | .m += {\"k\": 1}", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!null z1, u: !!null u1, k: 1}\nz: !!null z1\n"),
        (COPY_PLAIN, ".x = .d | (.x?)[0] = null", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (COPY_PLAIN, ".x = .z | .y = 1 | del(.y)", "n: 1\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: !!null z1\n"),
        (COPY_PLAIN, ".x = .d | ((.x | .[0]), .n) = null", "n: null\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (COPY_ITEM, ".x = .d | .x[\"-1\"] = null", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | .q = (.x[] = null | 1)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\nq: 1\n"),
        (COPY_ITEM, ".x = .d | .n = (.x[0] = null | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | (.x[0] = null) as $w | .n = 0", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | (.x[0] = null | 1) as $w | .n = 0", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | .n = (.x | .[0] = null | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | .n = (.n = 0 | .x[0] = null | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | .n = (del(.q) | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null d0]\n"),
        (COPY_ITEM, ".x = .d | .n = (.x[0] |= null | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | .n = (.x[0] += null | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | .n = ((.x[0] = null) as $w | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | .n = ([.x[0] = null] | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | .n = ((.x[0] = null, .n = 0) | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_ITEM, ".x = .d | .n = (.n = 0 | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null d0]\n"),
        (COPY_ITEM, ".n = (.n = 0 | 0) | .x = .d", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null d0]\n"),
        (COPY_ITEM, "(.n = 0) as $w | .x = .d", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null d0]\n"),
        (COPY_ITEM, ".x = .d | .n = (with(.x; .[0] = null) | 0)", "n: 0\nd: [!!null d0]\nz: !!null z1\nx: [!!null null]\n"),
        (COPY_SPELLED, ".m = .m | .m[0x1] = false", "1: !!null k1\nm: {1: !!null m1, 0x1: !!bool false}\n"),
        (COPY_SPELLED, ".m[1] = .[\"1\"]", "1: !!null k1\nm: {1: !!null k1, 0x1: !!bool m2}\n"),
        (COPY_SPELLED, ".x = .m | .x[0x1] = false", "1: !!null k1\nm: {1: !!null m1, 0x1: !!bool m2}\nx: {1: !!null m1, 0x1: !!bool false}\n"),
        (COPY_SPELLED, ".x = .m | .x[1] = null", "1: !!null k1\nm: {1: !!null m1, 0x1: !!bool m2}\nx: {1: !!null null, 0x1: !!bool m2}\n"),
        (COPY_SPELLED, ".m = .m | .m[\"1\"] = null", "1: !!null k1\nm: {1: !!null null, 0x1: !!bool m2}\n"),
        (COPY_SPELLED, ".x = .m[0x1]", "1: !!null k1\nm: {1: !!null m1, 0x1: !!bool m2}\nx: !!bool m2\n"),
        (COPY_ITEMS_ALIAS_BOOL, ".d[0] = .z | .e[0] = false", "n: 1\nd: &y [!!bool \"false\", 1]\ne: *y\nz: !!bool z1\n"),
        (COPY_ITEMS_ALIAS_BOOL, ".e[0] = .z | .d[0] = false", "n: 1\nd: &y [!!bool \"false\", 1]\ne: *y\nz: !!bool z1\n"),
        (COPY_ITEMS_ALIAS_BOOL, ".d[0] = .z | .n = 2", "n: 2\nd: &y [!!bool \"z1\", 1]\ne: *y\nz: !!bool z1\n"),
        (COPY_ITEMS_ALIAS_BOOL, ".x = .z | .e[0] = 1", "n: 1\nd: &y [1, 1]\ne: *y\nz: !!bool z1\nx: !!bool z1\n"),
        (COPY_LONE, ".x = .d | del(.d) | .x[-1] = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | .x[] = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | (.x[], .n) = null", "n: null\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | .x[.n] = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | (.x[] | select(. == null)) = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | (.x | .[] | select(. == null)) = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | (.x | select(.[0] == null))[0] = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | (.q // .x)[0] = null", "n: 0\nx: [!!null null]\nq: null\n"),
        (COPY_LONE, ".x = .d | del(.d) | (.x | parent | .x[0]) = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | .x[-1] += null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | (.x | (.[0], .[])) = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | (.x[0] | .)  = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | .n = 2", "n: 2\nx: [!!null d0]\n"),
        (COPY_LONE, ".x = .d | del(.d) | .n[] = 1", "n: 0\nx: [!!null d0]\n"),
        (COPY_LONE, ".x = .d | del(.d) | .q[] = 1", "n: 0\nx: [!!null d0]\nq: []\n"),
        (COPY_LONE_KEY, ".x = .m | del(.m) | .x.[] = null", "n: 0\nx: {t: !!null null}\n"),
        (COPY_LONE_KEY, ".x = .m | del(.m) | .x[] += null", "n: 0\nx: {t: !!null null}\n"),
        (COPY_LONE_KEY, ".x = .m | del(.m) | .x[\"t\", \"u\"] = null", "n: 0\nx: {t: !!null null, u: null}\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

/// The same where the output differs from yq's in the tag or style of the new node.
#[test]
fn a_copy_written_whole_does_not_print_the_copied_text() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (COPY_LONE, ".x = .d | del(.d) | . += {\"x\": [null]}", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | (.x | ..) = null", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | del(.d) | .x[0:1] = [null]", "n: 0\nx: [!!null null]\n"),
        (COPY_LONE_KEY, ".x = .m | del(.m) | .x += {\"t\": null}", "n: 0\nx: {t: !!null null}\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

const COPY_LONE_SCALAR: &str = "n: 0\nd: [!!null d0]\nz: !!null z1\n";

/// With a binding in the filter, a right side may be evaluated ahead of the copy: the write in it counts.
#[test]
fn a_nested_write_takes_the_text_copied_through_a_variable() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (COPY_LONE, ". as $r | .x = $r.d | .n = (.x[0] = null | 1)", "n: 1\nd: [!!null d0]\nx: [!!null null]\n"),
        (COPY_LONE, ". as $r | .x = $r.d | .n = (.x | .[0] = null | 1)", "n: 1\nd: [!!null d0]\nx: [!!null null]\n"),
        (COPY_LONE, ". as $r | .x = $r.d | .n = 1", "n: 1\nd: [!!null d0]\nx: [!!null d0]\n"),
        (COPY_LONE, ". as $r | .n = (.q = 1 | 2) | .x = $r.d", "n: 2\nd: [!!null d0]\nx: [!!null d0]\n"),
        (COPY_LONE, ".n as $k | .x = .d | .n = (.x[0] = null | $k)", "n: 0\nd: [!!null d0]\nx: [!!null null]\n"),
        (COPY_LONE, ".d as $r | .x = $r | .n = (.x[] = null | 1)", "n: 1\nd: [!!null d0]\nx: [!!null null]\n"),
        (COPY_LONE, ".d as $r | .x = $r | .x[-1] = null", "n: 0\nd: [!!null d0]\nx: [!!null null]\n"),
        (COPY_LONE, ". as $r | .n as $k | .x = $r.d | .n = (.x[0] = null | $k)", "n: 0\nd: [!!null d0]\nx: [!!null null]\n"),
        (COPY_LONE, ".x = .d | . as $r | .n = (.x[0] = null | 1)", "n: 1\nd: [!!null d0]\nx: [!!null null]\n"),
        (COPY_LONE_SCALAR, ". as $r | .x = $r.z | .n = (.x = null | 1)", "n: 1\nd: [!!null d0]\nz: !!null z1\nx: !!null null\n"),
        (COPY_LONE_SCALAR, ".z as $r | .x = $r | .n = (.x = null | 1)", "n: 1\nd: [!!null d0]\nz: !!null z1\nx: !!null null\n"),
        (COPY_LONE_SCALAR, ".z as $r | .x = $r | .n = 1", "n: 1\nd: [!!null d0]\nz: !!null z1\nx: !!null z1\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

const COPY_IN_ITEMS: &str = "d: [{t: 1, u: !!null u1}, !!bool d1]\nz: !!null z1\n";

/// One item written or cut into leaves the text of the others to a copy.
#[test]
fn a_copy_of_one_item_keeps_its_text_when_another_is_written() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (COPY_IN_ITEMS, ".d[1] = 5 | .x = .d[0]", "d: [{t: 1, u: !!null u1}, 5]\nz: !!null z1\nx: {t: 1, u: !!null u1}\n"),
        (COPY_IN_ITEMS, ".d[0].t = 5 | .x = .d[1]", "d: [{t: 5, u: !!null u1}, !!bool d1]\nz: !!null z1\nx: !!bool d1\n"),
        (COPY_IN_ITEMS, ".d[1] = false | .x = .d[1]", "d: [{t: 1, u: !!null u1}, !!bool false]\nz: !!null z1\nx: !!bool false\n"),
        (COPY_IN_ITEMS, "del(.d[0].t) | .x = .d[1]", "d: [{u: !!null u1}, !!bool d1]\nz: !!null z1\nx: !!bool d1\n"),
        (COPY_IN_ITEMS, "del(.d[0].t) | .x = .d[0]", "d: [{u: !!null u1}, !!bool d1]\nz: !!null z1\nx: {u: !!null u1}\n"),
        (COPY_IN_ITEMS, ".x[0] = .z | .x[\"-1\"] = null", "d: [{t: 1, u: !!null u1}, !!bool d1]\nz: !!null z1\nx:\n  - !!null null\n"),
        (COPY_IN_ITEMS, ".x[0] = .z | .x[1] = null", "d: [{t: 1, u: !!null u1}, !!bool d1]\nz: !!null z1\nx:\n  - !!null z1\n  - null\n"),
        (COPY_IN_ITEMS, ".x[1] = .z | .x[0] = null", "d: [{t: 1, u: !!null u1}, !!bool d1]\nz: !!null z1\nx:\n  - null\n  - !!null z1\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

/// A `+=` of a literal leaves the copied items and the keys it does not name as they were.
#[test]
fn a_merge_that_adds_nothing_keeps_the_copied_text() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (COPY_LONE, ".x = .d | .x += []", "n: 0\nd: [!!null d0]\nx: [!!null d0]\n"),
        (COPY_LONE, ".x = .d | .x += ([])", "n: 0\nd: [!!null d0]\nx: [!!null d0]\n"),
        (COPY_LONE_KEY, ".x = .m | .x += {}", "n: 0\nm: {t: !!null t1}\nx: {t: !!null t1}\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}

/// A nested write under a path that names its nodes only when it runs counts however the rest is spelled, and a stage
/// that writes nothing nested does not.
#[test]
fn a_nested_write_is_read_through_parentheses_pipes_and_computed_steps() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (COPY_LONE, ".x.a = .d | .n = ((.x[] | (.[0] | .)) = null | 0)", "n: 0\nd: [!!null d0]\nx:\n  a: [!!null null]\n"),
        (COPY_LONE, ".x.a = .d | .n = ((.x[] | (.[0])) = null | 0)", "n: 0\nd: [!!null d0]\nx:\n  a: [!!null null]\n"),
        (COPY_LONE, ".x.a = .d | .n = ((.x[] | .[(0)]) = null | 0)", "n: 0\nd: [!!null d0]\nx:\n  a: [!!null null]\n"),
        (COPY_LONE, ".x.a = .d | .n = ((.x[] | .[(0 + 0)]) = null | 0)", "n: 0\nd: [!!null d0]\nx:\n  a: [!!null null]\n"),
        (COPY_LONE, ".x.a = .d | .n = ((.x[] | .[]?) = null | 0)", "n: 0\nd: [!!null d0]\nx:\n  a: [!!null null]\n"),
        (COPY_LONE, ".x.a = .d | ((.x[] | .[(0)]) = null) as $q | .", "n: 0\nd: [!!null d0]\nx:\n  a: [!!null null]\n"),
        (COPY_LONE, ".x = .d | 1 as $q | del(.q)", "n: 0\nd: [!!null d0]\nx: [!!null d0]\n"),
        (COPY_LONE, ".x = .d | (.n = 0) as $q | del(.q)", "n: 0\nd: [!!null d0]\nx: [!!null d0]\n"),
        (COPY_LONE, ".x = .d | 1 as $q | .", "n: 0\nd: [!!null d0]\nx: [!!null d0]\n"),
    ];
    for &(doc, filter, expected) in rows {
        assert_yq(doc, &[], filter, expected);
    }
}
