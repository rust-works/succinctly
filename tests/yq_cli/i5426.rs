//! #5426: `contains` reads a repeated mapping key's earliest entry, as yq v4.53.3 does
//! (`a: 1 / a: 2` is `contains({"a":1})` = true, `contains({"a":2})` = false).

use anyhow::Result;

use crate::run_yq_stdin;

const DUP: &str = "a: 1\na: 2\nb: 3\n";

#[test]
fn contains_reads_the_earliest_entry_of_a_repeated_key() -> Result<()> {
    for (filter, expected) in [
        (r#"contains({"a":1})"#, "true\n"),
        (r#"contains({"a":2})"#, "false\n"),
        (r#"contains({"a":3})"#, "false\n"),
        (r#"contains({"a":1,"b":3})"#, "true\n"),
        (r#"contains({"b":3})"#, "true\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, DUP, &["-o=json", "-I0"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn contains_without_a_repeated_key_is_unchanged() -> Result<()> {
    let (out, _) = run_yq_stdin(r#"contains({"a":2})"#, "a: 2\nb: 3\n", &["-o=json", "-I0"])?;
    assert_eq!(out, "true\n");
    Ok(())
}

#[test]
fn contains_reads_the_earliest_entry_at_every_depth() -> Result<()> {
    let doc = "x:\n  a: 1\n  a: 2\n  b: 3\nl:\n  - a: 1\n    a: 2\nt: 1\nt: 2\nt: 3\n";
    for (filter, expected) in [
        (".x | contains({\"a\":1})", "true\n"),
        (".x | contains({\"a\":2})", "false\n"),
        (".l | contains([{\"a\":1}])", "true\n"),
        (".l | contains([{\"a\":2}])", "false\n"),
        ("contains({\"t\":1})", "true\n"),
        ("contains({\"t\":3})", "false\n"),
        ("contains({\"x\":{\"a\":1}})", "true\n"),
        ("contains({\"x\":{\"a\":2}})", "false\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I0"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn object_slice_counts_a_repeated_keys_earlier_entries() -> Result<()> {
    // yq's child list is `[a,1,a,2,b,3]`: one key/value pair per entry, not per distinct key.
    for (filter, expected) in [
        (".[0:2]", "[\"a\",1]\n"),
        (".[1:]", "[1,\"a\"]\n"),
        (".[2:5]", "[\"a\",2,\"b\"]\n"),
        (".[-3:-1]", "[2,\"b\"]\n"),
        (".[:2]", "[\"a\",1]\n"),
        (".[5:]", "[]\n"),
        ("[.] | .[0] | .[1:4]", "[1,\"a\",2]\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, DUP, &["-o=json", "-I0"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn object_slice_without_a_repeated_key_is_unchanged() -> Result<()> {
    let (out, _) = run_yq_stdin(".[1:3]", "a: 1\nb: 2\nc: 3\n", &["-o=json", "-I0"])?;
    assert_eq!(out, "[1,\"b\"]\n");
    Ok(())
}

/// ADR-0027 P4: `sort_keys` keeps every entry of a repeated key and stable-sorts them. yq copies
/// the last value over the earlier entries (`{"a":2,"a":2,"b":3}`), which would destroy a
/// document value, so this is a recorded divergence (ADR-0018), not a match.
#[test]
fn sort_keys_stable_sorts_a_repeated_keys_entries() -> Result<()> {
    let (out, code) = run_yq_stdin(
        "sort_keys(.)",
        "b: 0\na: 1\nb: 5\na: 2\n",
        &["-o=json", "-I0"],
    )?;
    assert_eq!(
        (out.as_str(), code),
        ("{\"a\":1,\"a\":2,\"b\":0,\"b\":5}\n", 0)
    );
    let (out, _) = run_yq_stdin("sort_keys(.)", DUP, &["-o=json", "-I0"])?;
    assert_eq!(out, "{\"a\":1,\"a\":2,\"b\":3}\n");
    let (out, _) = run_yq_stdin(
        ".x | sort_keys(.)",
        "x:\n  b: 1\n  a: 1\n  b: 2\n",
        &["-o=json", "-I0"],
    )?;
    assert_eq!(out, "{\"a\":1,\"b\":1,\"b\":2}\n");
    Ok(())
}

#[test]
fn sort_keys_without_a_repeated_key_is_unchanged() -> Result<()> {
    let (out, _) = run_yq_stdin("sort_keys(.)", "b: 2\na: 1\n", &["-o=json", "-I0"])?;
    assert_eq!(out, "{\"a\":1,\"b\":2}\n");
    Ok(())
}

/// #5426: earlier repeated-key entries keep value anchors, aliases, comments, tags, styles,
/// nested container presentation, and key presentation on DOM / owned-value routes.
/// Rows captured live from yq v4.53.3 except ADR-0017 / ADR-0027 / #9464 rules noted inline.
#[test]
#[rustfmt::skip]
fn repeated_key_shadow_presentation_and_anchors_5426() -> Result<()> {
    const P: &[&str] = &["-P"];
    const E: &[&str] = &[];
    const AB: &str = "a: &x 1\nb: *x\na: 2\n";
    const T: &str = "t:\n  a: &x 1 # c\n  b: *x\nt: 2\n";
    const TA: &str = "t:\n  a: &x 1\n  b: *x\nt: 2\n";
    const MK: &str = "x: &a 1\nm:\n  k: *a\n  k: 2\n";
    for (flags, filter, doc, expected) in [
        (E, "[.] | .[0]", "a: &x 1\na: 2\n", "a: &x 1\na: 2\n"),
        (P, ".", "a: &x 1\na: 2\n", "a: &x 1\na: 2\n"),
        (E, ".z = 1", "a: &x 1\na: 2\n", "a: &x 1\na: 2\nz: 1\n"),
        (E, ".a = 9", "a: &x 1\na: 2\n", "a: &x 1\na: 9\n"),
        (E, "del(.b)", "a: &x 1\nb: 3\na: 2\n", "a: &x 1\na: 2\n"),
        (E, "[.] | .[0]", AB, AB),
        (P, ".", AB, AB),
        (E, ".z = 1", AB, "a: &x 1\nb: *x\na: 2\nz: 1\n"),
        (E, ".a = 9", AB, "a: &x 1\nb: *x\na: 9\n"),
        (E, ".b = 9", AB, "a: &x 1\nb: 9\na: 2\n"),
        (E, "explode(.)", AB, "a: 1\nb: 1\na: 2\n"),
        (E, "to_entries | from_entries", AB, AB),
        (E, ". as $m | [$m]", AB, "- a: &x 1\n  b: *x\n  a: 2\n"),
        (E, ".z = 1", "a: &x 1\na: &x 2\nb: *x\n", "a: &x 1\na: &x 2\nb: *x\nz: 1\n"),
        (E, ".z = 1", "a: &x 1\nc: *x\na: &x 2\nb: *x\n", "a: &x 1\nc: *x\na: &x 2\nb: *x\nz: 1\n"),
        (E, ".z = 1", "a: &x 1\na: &y 2\na: 3\nb: *x\nc: *y\n", "a: &x 1\na: &y 2\na: 3\nb: *x\nc: *y\nz: 1\n"),
        (P, ".", T, T),
        (E, ".z = 1", T, "t:\n  a: &x 1 # c\n  b: *x\nt: 2\nz: 1\n"),
        (E, "[.] | .[0]", T, T),
        (E, "explode(.)", TA, "t:\n  a: 1\n  b: 1\nt: 2\n"),
        (E, "explode(.t)", TA, TA),
        (E, ".z = 1", "a: &x\n  p: 1 # pc\na: 2\nb: *x\n", "a: &x\n  p: 1 # pc\na: 2\nb: *x\nz: 1\n"),
        (E, "pick([\"a\", \"b\"])", "a: &x 1\na: 2\nb: *x\n", "a: &x 1\nb: *x\n"),
        (E, "[.] | .[0]", "a: 1 # one\na: 2 # two\n", "a: 1 # one\na: 2 # two\n"),
        (E, "[.] | .[0]", "a: 1 # one\na: 2 # two\na: 3 # three\n", "a: 1 # one\na: 2 # two\na: 3 # three\n"),
        (E, "[.] | .[0]", "a: \"1\"\na: '2'\n", "a: \"1\"\na: '2'\n"),
        (E, "[.] | .[0]", "a: !t 1\na: 2\n", "a: !t 1\na: 2\n"),
        (E, "[.] | .[0]", "\"a\": 1\na: 2\n", "\"a\": 1\na: 2\n"),
        (E, "[.] | .[0]", "&k a: 1\na: 2\n", "&k a: 1\na: 2\n"),
        (E, ".z = 1", "{a: &x 1, b: *x, a: 2}\n", "{a: &x 1, b: *x, a: 2, z: 1}\n"),
        (E, ".y = .m", MK, "x: &a 1\nm:\n  k: *a\n  k: 2\ny:\n  k: *a\n  k: 2\n"),
        (E, ".m = 5", MK, "x: &a 1\nm: 5\n"),
        // Merge inside a shadow expands (clear_merge_records).
        (E, ".z = 1", "b: &b\n  p: 1\nt:\n  <<: *b\n  q: 2\nt: 5\n", "b: &b\n  p: 1\nt:\n  p: 1\n  q: 2\nt: 5\nz: 1\n"),
        // ADR-0017 soundness: deleted/reordered/exploded anchors drop dangling aliases.
        (E, "del(.a)", AB, "b: 1\n"),
        (E, "del(.x)", "x: &a 1\nk: *a\nk: 2\n", "k: 1\nk: 2\n"),
        (E, "del(.x)", "x: &a 1\nm:\n  t:\n    - *a\n  t: 2\n", "m:\n  t:\n    - 1\n  t: 2\n"),
        (E, "to_entries | reverse | from_entries", AB, "a: 2\nb: 1\na: &x 1\n"),
        (E, "explode(.m)", "m:\n  a: &x 1\n  a: 2\nn:\n  b: *x\n", "m:\n  a: 1\n  a: 2\nn:\n  b: 1\n"),
        // #9464: copied mapping drops shadow's anchor declaration and keeps its alias.
        (E, ".x = [.m]", "m:\n  a: &x 1\n  a: 2\n  b: *x\n", "m:\n  a: &x 1\n  a: 2\n  b: *x\nx:\n  - a: 1\n    a: 2\n    b: *x\n"),
        // ADR-0027 P4: stable sort keeps `a: &x 1` before `a: 2` and `b: *x`.
        (E, "sort_keys(.)", "a: &x 1\na: 2\nb: *x\n", "a: &x 1\na: 2\nb: *x\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{flags:?} {filter} over {doc:?}");
    }
    // Shadow anchor shadowing a merge source declines folding (covers shift_remove_declared_anchors_in_tree).
    let shadowed_merge = "b: &x\n  p: 1\nt:\n  - &x {p: 9}\n  - {&k a: 1, a: 2}\n  - *x\nt: 2\nc:\n  <<: *x\n  q: 2\n";
    let (out, code) = run_yq_stdin(".z = 1", shadowed_merge, E)?;
    assert_eq!(code, 0);
    assert!(out.contains("t:\n  - &x {p: 9}\n  - {&k a: 1, a: 2}\n  - *x\nt: 2\n"), "{out:?}");
    assert!(!out.contains("<<: *x") && out.contains("z: 1\n"), "{out:?}");
    let (rt, rc) = run_yq_stdin(".c", &out, &["-o=json", "-I0"])?;
    assert_eq!((rt.as_str(), rc), ("{\"p\":9,\"q\":2}\n", 0));
    // Non-mapping anchor in a shadow used by quoted `"<<"` is refused on explode(.) (matches yq v4.53.3).
    let (out, err, code) = crate::run_yq_stdin_with_stderr("explode(.)", "a: &x !foo 1\na: 2\nb:\n  \"<<\": *x\n", E)?;
    assert_eq!((out.as_str(), code), ("", 1));
    assert!(err.contains("sequence containing !foo"), "{err:?}");
    Ok(())
}
