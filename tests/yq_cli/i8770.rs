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
