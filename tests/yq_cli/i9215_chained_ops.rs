//! #9215: a sequence rebuilt by several steps in turn (`.x = (.d | sort | reverse)`) keeps the text of
//! its mis-tagged `!!bool` and `!!null` scalars. Every full row was captured from yq v4.53.3.
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = "d: [!!null d0, 5, !!bool d1, 3]\n";
const KEYED: &str = "d: [{k: 2, v: !!null b}, {k: 1, v: !!bool a}, {k: 2, v: !!null c}]\n";

#[test]
fn a_sequence_rebuilt_in_several_steps_keeps_tagged_text_9215() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, ".x = (.d | sort | reverse)", "d: [!!null d0, 5, !!bool d1, 3]\nx: [5, 3, !!bool d1, !!null d0]\n"),
        (DOC, ".d = (.d | sort | reverse)", "d: [5, 3, !!bool d1, !!null d0]\n"),
        (DOC, ".x = (.d | sort | unique | .[:2])", "d: [!!null d0, 5, !!bool d1, 3]\nx:\n  - !!null d0\n  - !!bool d1\n"),
        (DOC, ".x = (.d[1:] | reverse)", "d: [!!null d0, 5, !!bool d1, 3]\nx:\n  - 3\n  - !!bool d1\n  - 5\n"),
        (DOC, ".d = (.d | .[1:] | sort)", "d: [!!bool d1, 3, 5]\n"),
        (DOC, ".x = (.d | . - [5])", "d: [!!null d0, 5, !!bool d1, 3]\nx: [!!null d0, !!bool d1, 3]\n"),
        (DOC, ".x = (.d | . - [.[1]] | reverse)", "d: [!!null d0, 5, !!bool d1, 3]\nx: [3, !!bool d1, !!null d0]\n"),
        (DOC, ".x = (.d | sort | [.[1], .[0]])", "d: [!!null d0, 5, !!bool d1, 3]\nx:\n  - !!bool d1\n  - !!null d0\n"),
        (DOC, ".d |= (sort | [.[1], .[0]])", "d: [!!bool d1, !!null d0]\n"),
        (DOC, ".d |= ([.[2], .[9]] | reverse)", "d: [null, !!bool d1]\n"),
        (DOC, ".d |= (.[5:] | [.[0]])", "d: [null]\n"),
        (DOC, ".x = (.d | sort | reverse) | .d[0] = null", "d: [!!null null, 5, !!bool d1, 3]\nx: [5, 3, !!bool d1, !!null d0]\n"),
        (DOC, ".x = (.d | sort | reverse) | .x[3] = null", "d: [!!null d0, 5, !!bool d1, 3]\nx: [5, 3, !!bool d1, !!null null]\n"),
        (DOC, ".x = .d | .x = (.x | sort | reverse) | .x[0] = null", "d: [!!null d0, 5, !!bool d1, 3]\nx: [null, 3, !!bool d1, !!null d0]\n"),
        (KEYED, ".x = (.d | sort_by(.k) | reverse)", "d: [{k: 2, v: !!null b}, {k: 1, v: !!bool a}, {k: 2, v: !!null c}]\nx: [{k: 2, v: !!null c}, {k: 2, v: !!null b}, {k: 1, v: !!bool a}]\n"),
        (KEYED, ".d = (.d | unique_by(.k) | sort_by(.k))", "d: [{k: 1, v: !!bool a}, {k: 2, v: !!null b}]\n"),
        (KEYED, ".x = (.d | map(select(.k == 2)) | reverse)", "d: [{k: 2, v: !!null b}, {k: 1, v: !!bool a}, {k: 2, v: !!null c}]\nx: [{k: 2, v: !!null c}, {k: 2, v: !!null b}]\n"),
        ("d: {e: [!!null d0, 5, !!bool d1]}\n", ".x = (.d | .e | sort | reverse) | .d.e[2] = false", "d: {e: [!!null d0, 5, !!bool false]}\nx: [5, !!bool d1, !!null d0]\n"),
        ("d:\n  - !!bool d1 # c1\n  - 5\n  - !!null d0 # c0\nk: 1\n", ".x = (.d | sort | reverse)", "d:\n  - !!bool d1 # c1\n  - 5\n  - !!null d0 # c0\nk: 1\nx:\n  - 5\n  - !!bool d1 # c1\n  - !!null d0 # c0\n"),
        ("[!!null d0, 5, !!bool d1]\n", ". = (. | sort | reverse)", "[5, !!bool d1, !!null d0]\n"),
        ("x: [9] # cx\nd: [!!bool d1, 5, !!null d0]\n", ".x = (.d | sort | reverse)", "x: [5, !!bool d1, !!null d0] # cx\nd: [!!bool d1, 5, !!null d0]\n"),
        ("x: [9] # cx\nd: [!!bool d1, !!null d0]\n", ".x = (.d | sort)", "x: [!!null d0, !!bool d1] # cx\nd: [!!bool d1, !!null d0]\n"),
        ("x: !t [9]\nd: [!!bool d1, 5, !!null d0]\n", ".x = (.d | sort | reverse)", "x: !t [5, !!bool d1, !!null d0]\nd: [!!bool d1, 5, !!null d0]\n"),
    ];
    for &(doc, filter, expected) in rows {
        let res = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(res, (expected.into(), String::new(), 0), "{filter}");
    }
    Ok(())
}

/// Two nulls whose order `sort` takes from text the value does not hold, and a `map` write before
/// another step: the text is given up, where yq keeps it, and never put on another item.
#[test]
fn an_ambiguous_rebuild_in_several_steps_gives_up_the_text_9215() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &[&str])] = &[
        ("d: [!!null v2, 5, !!null v1]\n", ".d = (.d | sort | reverse)", &["v1", "v2"]),
        ("d: [~, 5, !!bool v1, null]\n", ".d = (.d | sort | reverse)", &["v1"]),
        ("d: [{a: 1, b: !!null v1}, {a: 2, b: 3}]\n", ".d = (.d | map(.a += 1) | reverse)", &["v1"]),
    ];
    for &(doc, filter, gone) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((err.as_str(), code), ("", 0), "{filter}");
        for text in gone {
            assert!(!out.contains(text), "{filter}: {out:?}");
        }
    }
    // Over a mapping with a comment, the copy alone gives it up.
    let doc = "x: {a: 1} # cx\nd: [!!bool d1, 5, !!null d0]\n";
    let (out, err, code) = run_yq_stdin_with_stderr(".x = (.d | sort | reverse)", doc, &[])?;
    assert_eq!((err.as_str(), code), ("", 0));
    let copy = out.strip_suffix("\nd: [!!bool d1, 5, !!null d0]\n");
    assert!(copy.is_some_and(|x| !x.contains("d1")), "{out:?}");
    Ok(())
}
