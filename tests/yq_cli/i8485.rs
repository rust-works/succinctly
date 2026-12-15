//! #8485: `reverse`, `sort`, `sort_by`, and a second slice over a yq slice or collected sequence
//! preserve each element's comments, tags, quoting, anchors, and flow style (both on the reshaped
//! sequence and on elements read out of it by index or iteration), while enforcing anchor soundness
//! (rule 4(a) in `docs/compliance/yq/limitations.md`) so no dangling or forward-referenced `*alias`
//! is emitted.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Same `SEQ` fixture as `tests/yq_cli/i8444_slice_member.rs`.
const SEQ: &str = "k: 1\nj: 3\na: &arr\n  - &one {p: 1} # line of one\n  # head of two\n  - two # line of two\n  - *one # line of alias\n  - !!str 3 # tagged\n  - [3, 4]\n  # foot of a\nc: *arr\n";

/// Nested flow sequences from issue #8485 comment #issuecomment-7467735058.
const NESTED_FLOW: &str = "a: [[1, 2], [3, 4], [5, 6]]\n";

/// Duplicate values with distinct tags, quotes, and comments (tests index-based stability).
const DUP_SEQ: &str =
    "a:\n  - 1 # first one\n  - !!str 2 # tagged two\n  - 1 # second one\n  - '2' # quoted two\n";

/// Mapping elements with tie keys, anchors, and aliases for `sort_by(.k)`.
const OBJ_SEQ: &str = "a:\n  - &k2 {k: 2, v: \"b\"} # second\n  - {k: 1, v: 'a'} # first\n  - *k2 # alias of second\n  - {k: 1, v: \"a2\"} # tie first\n";

/// Alias sequence item carrying a comment directly after `-`.
const DASH_ALIAS: &str = "a:\n  - &one {p: 1} # line of one\n  - # d2\n    *one\n  - 3\n";

/// Rich scalar quoting, custom tags, and number/null spellings.
const RICH_SCALARS: &str = "a:\n  - 'single' # sc\n  - \"double\" # dc\n  - !Ref Bucket # ref\n  - 0x1F # hex\n  - ~ # tilde\n  - {k: 1} # flow map\n  # foot of map\n";

/// Sequence whose second element merges an anchor declared in the first element.
const MERGE_SEQ: &str = "a:\n  - &m {r: 3}\n  - <<: *m\n    s: 4\n";

fn assert_yaml_and_roundtrip(
    doc: &str,
    filter: &str,
    want_yaml: &str,
    want_json: &str,
) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (want_yaml, "", 0),
        "{filter}"
    );
    let (json, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
    assert_eq!(
        (json.as_str(), stderr.as_str(), code),
        (want_json, "", 0),
        "{filter} -o=json"
    );
    // Soundness check (rule 4(a)): emitted YAML must read back cleanly to the exact JSON value.
    let (read_back, stderr, code) = run_yq_stdin_with_stderr(".", &stdout, &["-o=json", "-I=0"])?;
    assert_eq!(
        (read_back.as_str(), stderr.as_str(), code),
        (want_json, "", 0),
        "{filter} read back"
    );
    Ok(())
}

#[test]
fn reverse_over_slice_or_collected_seq_keeps_presentation_and_soundness_8485() -> Result<()> {
    // Indexed element out of reversed slice / collected sequence matches live yq v4.53.3.
    let flow_tail_yaml = "[3, 4]\n# foot of a\n";
    let flow_tail_json = "[3,4]\n";
    for filter in [
        "[.a[]] | reverse | .[0]",
        ".a[1:] | reverse | .[0]",
        "[.a[1:][]] | reverse | .[0]",
        "[.a[1:] | .[]] | reverse | .[0]",
        ".a | .[1:] | reverse | .[0]",
        ".a | [.[]] | reverse | .[0]",
        ".k as $i | .a[$i:] | reverse | .[0]",
        "[.a[0], .a[4]] | reverse | .[0]",
        "[.a[0]] + [.a[4]] | reverse | .[0]",
        "[.a[0]] + [.a[4]] | .[1]",
        "([.a[]] | reverse)[0]",
        ".a[1:] | select(length > 0) | reverse | .[0]",
        ".a[1:] | reverse | .[0] | select(true)",
        ".a[1:] | reverse | .[0] | .",
    ] {
        assert_yaml_and_roundtrip(SEQ, filter, flow_tail_yaml, flow_tail_json)?;
    }

    // Negative index, bare scalar unwrapping, trailing nav past element, and standalone alias
    // soundness (#8521: standalone flow alias expands to `{p: 1} # line of alias`).
    assert_yaml_and_roundtrip(
        SEQ,
        "[.a[]] | reverse | .[-1]",
        "&one {p: 1} # line of one\n",
        "{\"p\":1}\n",
    )?;
    assert_yaml_and_roundtrip(
        SEQ,
        ".a[1:] | reverse | .[2]",
        "{p: 1} # line of alias\n",
        "{\"p\":1}\n",
    )?;
    assert_yaml_and_roundtrip(SEQ, ".a[1:] | reverse | .[3]", "two\n", "\"two\"\n")?;
    assert_yaml_and_roundtrip(SEQ, ".a[1:] | reverse | .[-1]", "two\n", "\"two\"\n")?;
    assert_yaml_and_roundtrip(SEQ, ".a[1:] | reverse | .[0] | .[0]", "3\n", "3\n")?;
    assert_yaml_and_roundtrip(
        SEQ,
        ".a[1:] | reverse | reverse | .[0]",
        "two\n",
        "\"two\"\n",
    )?;
    // Under default `--unwrapScalar=true`, bare `!!str 3` unwraps to `3` (matching live yq
    // v4.53.3; plain `3` reads back as an integer, so assert YAML and JSON directly).
    for filter in [
        ".k as $i | .a[1:] | reverse | .[$i]",
        ".a[1:] | reverse | .[1:3] | .[0]",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, SEQ, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("3\n", "", 0),
            "{filter}"
        );
        let (json, stderr, code) = run_yq_stdin_with_stderr(filter, SEQ, &["-o=json", "-I=0"])?;
        assert_eq!(
            (json.as_str(), stderr.as_str(), code),
            ("\"3\"\n", "", 0),
            "{filter} -o=json"
        );
    }
    // Under `--unwrapScalar=false`, `!!str 3 # tagged` keeps its tag and comment and round-trips
    // cleanly back to JSON `"3"` (verified live against yq v4.53.3).
    let (wrapped_yaml, stderr, code) = run_yq_stdin_with_stderr(
        ".a[1:] | reverse | .[1:3] | .[0]",
        SEQ,
        &["--unwrapScalar=false"],
    )?;
    assert_eq!(
        (wrapped_yaml.as_str(), stderr.as_str(), code),
        ("!!str 3 # tagged\n", "", 0)
    );
    let (read_back, stderr, code) =
        run_yq_stdin_with_stderr(".", &wrapped_yaml, &["-o=json", "-I=0"])?;
    assert_eq!(
        (read_back.as_str(), stderr.as_str(), code),
        ("\"3\"\n", "", 0)
    );
    let (wrapped_two, stderr, code) =
        run_yq_stdin_with_stderr(".a[1:] | reverse | .[3]", SEQ, &["--unwrapScalar=false"])?;
    assert_eq!(
        (wrapped_two.as_str(), stderr.as_str(), code),
        ("# head of two\ntwo # line of two\n", "", 0)
    );

    // Whole reversed sequences: rule 4(a) expands `*one` whenever `&one` is absent or appears
    // later in the reversed output, while keeping every comment, tag, anchor, and flow style.
    assert_yaml_and_roundtrip(
        SEQ,
        ".a[1:] | reverse",
        "- [3, 4]\n# foot of a\n\n- !!str 3 # tagged\n- p: 1\n  # line of alias\n# head of two\n- two # line of two\n",
        "[[3,4],\"3\",{\"p\":1},\"two\"]\n",
    )?;
    assert_yaml_and_roundtrip(
        SEQ,
        "[.a[]] | reverse",
        "- [3, 4]\n# foot of a\n\n- !!str 3 # tagged\n- p: 1\n  # line of alias\n# head of two\n- two # line of two\n- &one {p: 1} # line of one\n",
        "[[3,4],\"3\",{\"p\":1},\"two\",{\"p\":1}]\n",
    )?;

    // Dash-wrapper comment on an alias element stays attached across reverse.
    assert_yaml_and_roundtrip(
        DASH_ALIAS,
        ".a[0:] | reverse",
        "- 3\n# d2\n- p: 1\n- &one {p: 1} # line of one\n",
        "[3,{\"p\":1},{\"p\":1}]\n",
    )?;

    // Merge key `<<: *m` reordered before `&m` by `reverse` expands its merged members soundly
    // (rule 4(a)), where live yq v4.53.3 emits unreadable `- !!merge <<: *m` ahead of `- &m`.
    assert_yaml_and_roundtrip(
        MERGE_SEQ,
        ".a[0:] | reverse",
        "- r: 3\n  s: 4\n- &m {r: 3}\n",
        "[{\"r\":3,\"s\":4},{\"r\":3}]\n",
    )?;

    // Flow sequence sliced and reversed prints as block sequence (matching yq v4.53.3).
    assert_yaml_and_roundtrip(
        "a: [1, 2, 3] # flow comment\n",
        ".a[1:] | reverse",
        "- 3\n- 2\n",
        "[3,2]\n",
    )?;
    assert_yaml_and_roundtrip(
        "a: [1, 2, 3] # flow comment\n",
        "[.a[]] | reverse",
        "- 3\n- 2\n- 1\n",
        "[3,2,1]\n",
    )?;

    Ok(())
}

#[test]
fn sort_and_sort_by_over_slice_or_collected_seq_keep_presentation_8485() -> Result<()> {
    // `[.a[]] | sort_by(.) | .[0]` puts `&one {p: 1} # line of one` first in both yq and here.
    assert_yaml_and_roundtrip(
        SEQ,
        "[.a[]] | sort_by(.) | .[0]",
        "&one {p: 1} # line of one\n",
        "{\"p\":1}\n",
    )?;
    assert_yaml_and_roundtrip(SEQ, "[.a[]] | sort_by(.) | .[0].p", "1\n", "1\n")?;
    assert_yaml_and_roundtrip(
        SEQ,
        "[.a[]] | sort | .[0]",
        "&one {p: 1} # line of one\n",
        "{\"p\":1}\n",
    )?;

    // `[.a[]] | sort_by(.)`: `&one` stays before `*one`, so `*one` remains sound and keeps its
    // alias mark and comment alongside every other element's presentation.
    assert_yaml_and_roundtrip(
        SEQ,
        "[.a[]] | sort_by(.)",
        "- &one {p: 1} # line of one\n- *one # line of alias\n- [3, 4]\n# foot of a\n\n- !!str 3 # tagged\n# head of two\n- two # line of two\n",
        "[{\"p\":1},{\"p\":1},[3,4],\"3\",\"two\"]\n",
    )?;

    // `.a[1:] | sort_by(.)`: succinctly sorts `*one` by its resolved mapping value `{p: 1}`
    // (recorded alias-sort divergence in `docs/compliance/yq/limitations.md`) and preserves
    // presentation on every element (whole list and indexed elements).
    assert_yaml_and_roundtrip(
        SEQ,
        ".a[1:] | sort_by(.)",
        "- p: 1\n  # line of alias\n- [3, 4]\n# foot of a\n\n- !!str 3 # tagged\n# head of two\n- two # line of two\n",
        "[{\"p\":1},[3,4],\"3\",\"two\"]\n",
    )?;
    assert_yaml_and_roundtrip(
        SEQ,
        ".a[1:] | sort_by(.) | .[0]",
        "{p: 1} # line of alias\n",
        "{\"p\":1}\n",
    )?;
    assert_yaml_and_roundtrip(
        SEQ,
        ".a[1:] | sort_by(.) | .[1]",
        "[3, 4]\n# foot of a\n",
        "[3,4]\n",
    )?;
    assert_yaml_and_roundtrip(
        SEQ,
        ".a[1:] | sort | .[1]",
        "[3, 4]\n# foot of a\n",
        "[3,4]\n",
    )?;

    // Duplicate values with distinct tags/quotes/comments never steal presentation from each
    // other because `sort_by`/`reverse` permute exact element indices.
    assert_yaml_and_roundtrip(
        DUP_SEQ,
        ".a[0:] | reverse",
        "- '2' # quoted two\n- 1 # second one\n- !!str 2 # tagged two\n- 1 # first one\n",
        "[\"2\",1,\"2\",1]\n",
    )?;
    for filter in [
        ".a[0:] | sort_by(.)",
        "[.a[]] | sort_by(.)",
        ".a[0:] | sort",
    ] {
        assert_yaml_and_roundtrip(
            DUP_SEQ,
            filter,
            "- 1 # first one\n- 1 # second one\n- !!str 2 # tagged two\n- '2' # quoted two\n",
            "[1,1,\"2\",\"2\"]\n",
        )?;
    }

    // `sort_by(.k)` with tie keys, `&k2` anchor, and `*k2` alias matches live yq v4.53.3.
    let obj_sorted_yaml = "- {k: 1, v: 'a'} # first\n- {k: 1, v: \"a2\"} # tie first\n- &k2 {k: 2, v: \"b\"} # second\n- *k2 # alias of second\n";
    let obj_sorted_json = "[{\"k\":1,\"v\":\"a\"},{\"k\":1,\"v\":\"a2\"},{\"k\":2,\"v\":\"b\"},{\"k\":2,\"v\":\"b\"}]\n";
    for filter in [".a[0:] | sort_by(.k)", "[.a[]] | sort_by(.k)"] {
        assert_yaml_and_roundtrip(OBJ_SEQ, filter, obj_sorted_yaml, obj_sorted_json)?;
    }
    for filter in [".a[0:] | sort_by(.k) | .[0]", ".a[1:] | sort_by(.k) | .[0]"] {
        assert_yaml_and_roundtrip(
            OBJ_SEQ,
            filter,
            "{k: 1, v: 'a'} # first\n",
            "{\"k\":1,\"v\":\"a\"}\n",
        )?;
    }
    assert_yaml_and_roundtrip(
        OBJ_SEQ,
        "[.a[]] | sort_by(.k) | .[2]",
        "&k2 {k: 2, v: \"b\"} # second\n",
        "{\"k\":2,\"v\":\"b\"}\n",
    )?;

    Ok(())
}

#[test]
fn second_slice_and_nested_flow_index_keep_presentation_8485() -> Result<()> {
    // Second slice over a slice or collected sequence (pipe, chained, and computed bounds).
    let two_only_yaml = "# head of two\n- two # line of two\n";
    let two_only_json = "[\"two\"]\n";
    for filter in [
        ".a[1:] | .[0:1]",
        ".a[1:][0:1]",
        ".k as $i | .a[$i:] | .[0:1]",
        ".k as $i | .a[1:] | .[0:$i]",
    ] {
        assert_yaml_and_roundtrip(SEQ, filter, two_only_yaml, two_only_json)?;
    }

    for filter in [".a[1:] | .[1:3]", ".a[1:][1:3]"] {
        assert_yaml_and_roundtrip(
            SEQ,
            filter,
            "- p: 1\n  # line of alias\n- !!str 3 # tagged\n",
            "[{\"p\":1},\"3\"]\n",
        )?;
    }
    for filter in [".a[1:] | .[1:3] | .[0]", ".a[1:][1:3][0]"] {
        assert_yaml_and_roundtrip(SEQ, filter, "{p: 1} # line of alias\n", "{\"p\":1}\n")?;
    }
    assert_yaml_and_roundtrip(
        SEQ,
        ".a[1:] | .[0:(length - 2)]",
        "# head of two\n- two # line of two\n- p: 1\n  # line of alias\n",
        "[\"two\",{\"p\":1}]\n",
    )?;
    assert_yaml_and_roundtrip(
        SEQ,
        "[.a[]] | .[1:3]",
        "# head of two\n- two # line of two\n- p: 1\n  # line of alias\n",
        "[\"two\",{\"p\":1}]\n",
    )?;
    assert_yaml_and_roundtrip(SEQ, "[.a[]] | .[1:3] | .[0]", "two\n", "\"two\"\n")?;

    // Comment #issuecomment-7467735058: over `a: [[1, 2], [3, 4], [5, 6]]`, `.a[1:][1]` and
    // `.a[1:] | .[1]` print `[5, 6]`, as do second slices and reversed slices.
    for filter in [
        ".a[1:][1]",
        ".a[1:] | .[1]",
        ".a[1:][0:2][1]",
        ".a[1:] | reverse | .[0]",
    ] {
        assert_yaml_and_roundtrip(NESTED_FLOW, filter, "[5, 6]\n", "[5,6]\n")?;
    }
    assert_yaml_and_roundtrip(NESTED_FLOW, ".a[1:][0:1]", "- [3, 4]\n", "[[3,4]]\n")?;
    assert_yaml_and_roundtrip(
        NESTED_FLOW,
        ".a[1:] | reverse",
        "- [5, 6]\n- [3, 4]\n",
        "[[5,6],[3,4]]\n",
    )?;

    Ok(())
}

#[test]
fn edge_cases_empty_bounds_iterate_flags_and_multidoc_8485() -> Result<()> {
    // Empty slices and out-of-bounds positive/negative indices.
    assert_yaml_and_roundtrip(SEQ, ".a[99:] | reverse", "[]\n", "[]\n")?;
    assert_yaml_and_roundtrip(SEQ, ".a[99:] | .[0:1]", "[]\n", "[]\n")?;
    assert_yaml_and_roundtrip(SEQ, ".a[1:] | reverse | .[99]", "null\n", "null\n")?;
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a[1:] | reverse | .[-99]", SEQ, &[])?;
    assert!(
        code != 0 && stdout.is_empty() && stderr.contains("out of range"),
        "negative oob: code={code} stdout={stdout:?} stderr={stderr:?}"
    );
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(r#".a[1:] | sort_by(error("boom"))"#, SEQ, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: boom\n", 1)
    );

    // `select(false)` in pipe yields empty output.
    for filter in [
        ".a[1:] | select(false) | reverse | .[0]",
        ".a[1:] | reverse | .[0] | select(false)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, SEQ, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "", 0),
            "{filter}"
        );
    }

    // `.[]` iteration over a reshaped slice/collected sequence preserves element presentation.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a[1:] | reverse | .[]", SEQ, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "[3, 4]\n# foot of a\n3\n{p: 1} # line of alias\ntwo\n",
            "",
            0
        )
    );
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a[1:] | .[0:1] | .[]", SEQ, &[])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("two\n", "", 0));

    // Rich scalars: quotes, custom tags, hex/tilde spellings, and container foot comments.
    assert_yaml_and_roundtrip(
        RICH_SCALARS,
        ".a[0:] | reverse | .[0]",
        "{k: 1} # flow map\n# foot of map\n",
        "{\"k\":1}\n",
    )?;
    assert_yaml_and_roundtrip(RICH_SCALARS, ".a[0:] | reverse | .[1]", "~\n", "null\n")?;
    assert_yaml_and_roundtrip(RICH_SCALARS, ".a[0:] | reverse | .[2]", "0x1F\n", "31\n")?;
    assert_yaml_and_roundtrip(
        RICH_SCALARS,
        ".a[0:] | .[0:3]",
        "- 'single' # sc\n- \"double\" # dc\n- !Ref Bucket # ref\n",
        "[\"single\",\"double\",\"Bucket\"]\n",
    )?;

    // Root sequence slice + reverse.
    let root_seq = "- 1 # one\n# h2\n- 2 # two\n- [3, 4]\n# doc foot\n";
    assert_yaml_and_roundtrip(
        root_seq,
        ".[1:] | reverse | .[0]",
        "[3, 4]\n# doc foot\n",
        "[3,4]\n",
    )?;
    assert_yaml_and_roundtrip(root_seq, ".[1:] | .[0:1]", "# h2\n- 2 # two\n", "[2]\n")?;

    // `-P` strips flow style while keeping foot comment.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a[1:] | reverse | .[0]", SEQ, &["-P"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("- 3\n- 4\n# foot of a\n", "", 0)
    );

    // `-o=props` preserves comments through slice reshape.
    let props_doc = "a:\n  - 1\n  # head of two\n  - two # line of two\n  - !!str 3 # tagged\n";
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".a[1:] | reverse", props_doc, &["-o=props"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "# tagged\n0 = 3\n\n# head of two line of two\n1 = two\n",
            "",
            0
        )
    );
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".a[1:] | .[0:1]", props_doc, &["-o=props"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("# head of two line of two\n0 = two\n", "", 0)
    );

    // Multi-document YAML stream preserves each document's presentation independently.
    let multidoc = "a:\n  - 1\n  - [2, 3] # first\n---\na:\n  - 4\n  - [5, 6] # second\n";
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".a[1:] | reverse | .[0]", multidoc, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("[2, 3] # first\n---\n[5, 6] # second\n", "", 0)
    );
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a[1:] | .[0:1]", multidoc, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("- [2, 3] # first\n---\n- [5, 6] # second\n", "", 0)
    );

    // Slice of an alias node stays empty (`[]`) before reverse/slice (matching yq v4.53.3).
    assert_yaml_and_roundtrip(
        "x: &s [1, 2, 3]\na: *s\n",
        ".a[1:] | reverse",
        "[]\n",
        "[]\n",
    )?;

    Ok(())
}
