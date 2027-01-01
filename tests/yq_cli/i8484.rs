//! #8484: a write into a slice or a collected sequence (`.a[1:] | .[0] = "w"`,
//! `[.a[1:][]] | .[0] = "w"`, `[.a[]] | .[0] = "w"`, `[.a[1], .a[3], .a[4]] | .[0] = "w"`,
//! `.k as $i | .a[$i:] | .[0] = "w"`) preserves every element's comments, tags, quoting,
//! anchors, and flow style, while enforcing anchor soundness (rule 4(a) in
//! `docs/compliance/yq/limitations.md`) so no dangling or value-diverged `*alias` is emitted.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Same `SEQ` fixture as `tests/yq_cli/i8444_slice_member.rs`.
const SEQ: &str = "k: 1\nj: 3\na: &arr\n  - &one {p: 1} # line of one\n  # head of two\n  - two # line of two\n  - *one # line of alias\n  - !!str 3 # tagged\n  - [3, 4]\n  # foot of a\nc: *arr\n";

/// Scalar quoting and custom/core tag preservation across writes.
const QUOTED: &str = "a:\n  - 'single' # sc\n  - \"double\" # dc\n  - !Ref Bucket # ref\n  - !!str 3 # tagged\n  - plain # pc\n";

/// Scalar sequence items carrying foot comments.
const SCALAR_FOOT: &str = "a:\n  - 1 # one\n  # foot 1\n\n  - 2 # two\n  # foot 2\n";

/// Block sequence item with a comment directly after `-`.
const BARE_DASH: &str = "a:\n  -\n    k: v # on k\n  - # dash comment\n    p: q\n  -\n  - 4\n";

/// Root sequence with head and foot comments.
const ROOT_SEQ: &str = "# doc head\n- 1 # one\n# h2\n- 2\n- 3\n# doc foot\n";

/// Sequence with `<<` merge keys referencing anchors inside and outside the slice.
const MERGE_SEQ: &str =
    "base: &b {p: 1}\na:\n  - <<: *b\n    q: 2\n  - &m {r: 3}\n  - <<: *m\n    s: 4\n";

/// Alias sequence item carrying a comment directly after `-`.
const DASH_ALIAS: &str = "a:\n  - &one {p: 1} # line of one\n  - # d2\n    *one\n  - 3\n";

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
fn write_into_slice_or_collected_seq_keeps_presentation_and_anchor_soundness_8484() -> Result<()> {
    // `.a[1:] | .[0] = "w"` and `[.a[1:][]] | .[0] = "w"`: `&one` is outside the slice, so `*one`
    // expands soundly to its value while keeping `# line of alias`, `# head of two`,
    // `# line of two`, `!!str 3 # tagged`, `[3, 4]`, and `# foot of a`.
    let slice_write_yaml = "# head of two\n- w # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n";
    let slice_write_json = "[\"w\",{\"p\":1},\"3\",[3,4]]\n";
    for filter in [
        r#".a[1:] | .[0] = "w""#,
        r#"[.a[1:][]] | .[0] = "w""#,
        r#"[.a[1:] | .[]] | .[0] = "w""#,
        r#".a | .[1:] | .[0] = "w""#,
        r#".k as $i | .a[$i:] | .[0] = "w""#,
        r#".a[1:] | with(.[0]; . = "w")"#,
    ] {
        assert_yaml_and_roundtrip(SEQ, filter, slice_write_yaml, slice_write_json)?;
    }

    // `[.a[]] | .[0] = "w"` and `.a[0:] | .[0] = "w"`: `.[0]` keeps `&one` and `# line of one`,
    // while `.[2]` drops `*one` (its value is `{p: 1}`, whereas `&one` now holds `"w"`) so the
    // YAML reads back to the exact same value as `-o=json`.
    let full_overwrite_yaml = "- &one w # line of one\n# head of two\n- two # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n";
    let full_overwrite_json = "[\"w\",\"two\",{\"p\":1},\"3\",[3,4]]\n";
    for filter in [r#"[.a[]] | .[0] = "w""#, r#".a[0:] | .[0] = "w""#] {
        assert_yaml_and_roundtrip(SEQ, filter, full_overwrite_yaml, full_overwrite_json)?;
    }

    // Writing a sibling element while `&one` is untouched keeps `*one` intact (matches live yq).
    let sibling_write_yaml = "- &one {p: 1} # line of one\n# head of two\n- w # line of two\n- *one # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n";
    let sibling_write_json = "[{\"p\":1},\"w\",{\"p\":1},\"3\",[3,4]]\n";
    assert_yaml_and_roundtrip(
        SEQ,
        r#"[.a[]] | .[1] = "w""#,
        sibling_write_yaml,
        sibling_write_json,
    )?;

    // Nested write into `&one {p: 1}` updates `.[0]` in flow style while `.[2]` expands soundly.
    let nested_anchor_yaml = "- &one {p: 2} # line of one\n# head of two\n- two # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n";
    let nested_anchor_json = "[{\"p\":2},\"two\",{\"p\":1},\"3\",[3,4]]\n";
    for filter in ["[.a[]] | .[0].p = 2", ".a[0:] | .[0].p = 2"] {
        assert_yaml_and_roundtrip(SEQ, filter, nested_anchor_yaml, nested_anchor_json)?;
    }

    // Dash-wrapper comment on an alias sequence item (`- # d2\n  *one`) stays above the item
    // whether `*one` survives or expands soundly.
    assert_yaml_and_roundtrip(
        DASH_ALIAS,
        ".a[0:] | .[2] = 9",
        "- &one {p: 1} # line of one\n# d2\n- *one\n- 9\n",
        "[{\"p\":1},{\"p\":1},9]\n",
    )?;
    assert_yaml_and_roundtrip(
        DASH_ALIAS,
        ".a[1:] | .[1] = 9",
        "# d2\n- {p: 1}\n- 9\n",
        "[{\"p\":1},9]\n",
    )?;

    // Merge-key slice writes: `<<: *b` outside the slice expands soundly; `<<: *m` folds when
    // `&m` is unchanged and appends a local override key (`r: 3`, per #8721) when `&m` diverges
    // after the write so YAML read-back keeps the exact value (`r: 3, s: 4`).
    assert_yaml_and_roundtrip(
        MERGE_SEQ,
        ".a[0:] | .[0].q = 9",
        "- p: 1\n  q: 9\n- &m {r: 3}\n- !!merge <<: *m\n  s: 4\n",
        "[{\"p\":1,\"q\":9},{\"r\":3},{\"r\":3,\"s\":4}]\n",
    )?;
    let (yaml_out, yaml_err, yaml_code) =
        run_yq_stdin_with_stderr(".a[1:] | .[0].r = 9", MERGE_SEQ, &[])?;
    assert_eq!(
        (yaml_out.as_str(), yaml_err.as_str(), yaml_code),
        ("- &m {r: 9}\n- !!merge <<: *m\n  s: 4\n  r: 3\n", "", 0)
    );
    let (json_out, json_err, json_code) =
        run_yq_stdin_with_stderr(".a[1:] | .[0].r = 9", MERGE_SEQ, &["-o=json", "-I=0"])?;
    assert_eq!(
        (json_out.as_str(), json_err.as_str(), json_code),
        ("[{\"r\":9},{\"r\":3,\"s\":4}]\n", "", 0)
    );
    let (rt_out, rt_err, rt_code) =
        run_yq_stdin_with_stderr("sort_keys(..)", &yaml_out, &["-o=json", "-I=0"])?;
    assert_eq!(
        (rt_out.as_str(), rt_err.as_str(), rt_code),
        ("[{\"r\":9},{\"r\":3,\"s\":4}]\n", "", 0)
    );

    Ok(())
}

#[test]
fn write_operators_chained_writes_and_collected_shapes_8484() -> Result<()> {
    for (doc, filter, want) in [
        // Update `|=` and compound `+=`
        (
            SEQ,
            r#".a[1:] | .[0] |= . + "!""#,
            "# head of two\n- two! # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            r#".a[1:] | .[0] += "!""#,
            "# head of two\n- two! # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        // `del(...)` on a slice
        (
            SEQ,
            ".a[1:] | del(.[1])",
            "# head of two\n- two # line of two\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            r#".a[1:] | del(.[1]) | .[0] = "w""#,
            "# head of two\n- w # line of two\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        // Nested write into a flow sequence element
        (
            SEQ,
            ".a[1:] | .[3][0] = 9",
            "# head of two\n- two # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [9, 4]\n# foot of a\n",
        ),
        // Chained writes and sub-slices
        (
            SEQ,
            r#".a[1:] | .[0] = "w" | .[3] = "z""#,
            "# head of two\n- w # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- z\n# foot of a\n",
        ),
        (
            SEQ,
            r#".a[1:3] | .[0] = "w""#,
            "# head of two\n- w # line of two\n- {p: 1} # line of alias\n",
        ),
        (
            SEQ,
            r#".a[1:][1:] | .[0] = "w""#,
            "- w # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            r#".a[1:] | .[1:] | .[0] = "w""#,
            "- w # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        // Explicit collected sequence, array sum, and filtered collection
        (
            SEQ,
            r#"[.a[1], .a[3], .a[4]] | .[0] = "w""#,
            "# head of two\n- w # line of two\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            r#"[.a[1]] + [.a[3]] | .[0] = "w""#,
            "# head of two\n- w # line of two\n- !!str 3 # tagged\n",
        ),
        (
            SEQ,
            r#"[.a[] | select(tag == "!!str")] | .[0] = "w""#,
            "# head of two\n- w # line of two\n- !!str 3 # tagged\n",
        ),
        // Overlapping chained writes, self-deleting `with`, and copied/aliased RHS
        (
            SEQ,
            r#".a[1:] | .[0] = "w" | .[0] = "z""#,
            "# head of two\n- z # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            ".a[1:] | with(.[0]; del(.))",
            "- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            ".a[1:] | .[0] = .[2]",
            "# head of two\n- !!str 3 # tagged\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            "[.a[]] | .[1] = .[2]",
            "- &one {p: 1} # line of one\n# head of two\n- *one # line of alias\n- *one # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        // Root replacement to a bare scalar and missing trailing nav
        (SEQ, ".a[1:] | . = 5", "5\n"),
        (SEQ, r#".a[1:] | .[0] = "w" | .[99]"#, "null\n"),
        // Outer `as` binding referenced in write RHS, and `select(false)` inside `|=`
        (
            SEQ,
            ".k as $v | .a[1:] | .[0] = $v",
            "# head of two\n- 1 # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            r#".a[1:] | .[0] |= (select(false) | . = "w")"#,
            "# head of two\n- two # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        // Trailing static nav to a bare scalar keeps its source spelling (`0x1F`, `~`)
        ("a:\n  - 0\n  - 0x1F\n  - 2\n", ".a[1:] | .[1] = 9 | .[0]", "0x1F\n"),
        ("a:\n  - 0\n  - ~\n  - 2\n", ".a[1:] | .[1] = 9 | .[0]", "~\n"),
        // Tag assignment on a collected sequence element (live yq v4.53.3: `- "1"`).
        ("a: 1\nb: 2\n", "[.a] | .[0] tag = \"!!str\"", "- \"1\"\n"),
        // Overwriting tagged scalar keeps core tag for same type, drops for different type
        (
            SEQ,
            r#".a[1:] | .[2] = "w""#,
            "# head of two\n- two # line of two\n- {p: 1} # line of alias\n- !!str w # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            ".a[1:] | .[2] = 99",
            "# head of two\n- two # line of two\n- {p: 1} # line of alias\n- 99 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        // Appending and out-of-bounds padding
        (
            SEQ,
            r#".a[1:] | . += ["x"]"#,
            "# head of two\n- two # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n\n- x\n",
        ),
        // Trailing static navigation after write
        (SEQ, r#".a[1:] | .[0] = "w" | .[3]"#, "[3, 4]\n# foot of a\n"),
        (SEQ, r#".a[1:] | .[0] = "w" | .[0]"#, "w\n"),
        // Metadata writes on sliced/collected sequences
        (
            SEQ,
            r#".a[1:] | .[0] line_comment = "new""#,
            "# head of two\n- two # new\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        (
            SEQ,
            r#".a[1:] | .[0] style = "double""#,
            "# head of two\n- \"two\" # line of two\n- {p: 1} # line of alias\n- !!str 3 # tagged\n- [3, 4]\n# foot of a\n",
        ),
        // Quoting and custom tags
        (
            QUOTED,
            r#".a[0:] | .[0] = "x" | .[1] = "y" | .[2] = "NewBucket""#,
            "- 'x' # sc\n- \"y\" # dc\n- !Ref NewBucket # ref\n- !!str 3 # tagged\n- plain # pc\n",
        ),
        // Flow sequence slice writes as block (matching yq)
        ("a: [1, 2, 3]\n", ".a[1:] | .[0] = 9", "- 9\n- 3\n"),
        // Scalar foot comments, dash comments, and root sequence slices
        (
            SCALAR_FOOT,
            ".a[0:] | .[0] = 9",
            "- 9 # one\n# foot 1\n\n- 2 # two\n# foot 2\n",
        ),
        (
            SCALAR_FOOT,
            "[.a[]] | .[0] = 9",
            "- 9 # one\n# foot 1\n\n- 2 # two\n# foot 2\n",
        ),
        (
            BARE_DASH,
            r#".a[1:] | .[0].p = "z""#,
            "- # dash comment\n  p: z\n-\n- 4\n",
        ),
        (ROOT_SEQ, r#".[1:] | .[0] = "w""#, "# h2\n- w\n- 3\n# doc foot\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn edge_cases_empty_select_multidoc_and_flags_8484() -> Result<()> {
    // Empty slice write
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(r#".a[99:] | .[0] = "w""#, SEQ, &[])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("- w\n", "", 0));

    // `select(false)` in pipe must yield empty output (never overlay presentation on nothing)
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(r#".a[1:] | select(false) | .[0] = "w""#, SEQ, &[])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));

    // `-P` strips flow/tag/quote styles while keeping comments
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(r#".a[1:] | .[0] = "w""#, SEQ, &["-P"])?;
    assert!(
        code == 0
            && stderr.is_empty()
            && stdout.contains("# head of two\n- w # line of two\n")
            && stdout.contains("\"3\" # tagged")
            && stdout.contains("- - 3\n  - 4")
            && stdout.contains("# foot of a"),
        "-P output: {stdout}"
    );

    // `-o=json` with `tag =` updates the JSON value type
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(r#".a[1:] | .[2] tag = "!!int""#, SEQ, &["-o=json", "-I=0"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("[\"two\",{\"p\":1},3,[3,4]]\n", "", 0)
    );

    // Multi-document YAML stream preserves each document's presentation independently
    let multidoc = "a: [1, 2, 3]\n---\na:\n  - \"x\" # cx\n  - [4, 5]\n";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(r#".a[0:] | .[0] = "y""#, multidoc, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("- y\n- 2\n- 3\n---\n- \"y\" # cx\n- [4, 5]\n", "", 0)
    );

    // Slice of an alias node stays empty (`[]`) before write (matching yq)
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(r#".a[1:] | .[0] = "w""#, "x: &s [1, 2, 3]\na: *s\n", &[])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("- w\n", "", 0));

    // `-o=props` preserves comments across the slice write
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(r#".a[1:] | .[0] = "w""#, SEQ, &["-o=props"])?;
    assert!(
        code == 0
            && stderr.is_empty()
            && stdout.contains("# head of two line of two\n0 = w\n")
            && stdout.contains("# tagged\n2 = 3\n"),
        "-o=props output: {stdout}"
    );

    // Invalid metadata style write fails with no output (matching yq)
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(r#".a[1:] | .[0] style = "bogus""#, SEQ, &[])?;
    assert!(
        code != 0 && stdout.is_empty() && stderr.contains("unknown style bogus"),
        "invalid style: code={code} stdout={stdout:?} stderr={stderr:?}"
    );

    Ok(())
}

#[test]
fn filtered_dynamic_and_combined_deletes_never_steal_presentation_8484() -> Result<()> {
    let tagged_doc = "a:\n  - !Custom 1 # c0\n  - \"hello\" # c1\n  - {k: 1} # c2\n";
    let alias_doc = "a:\n  - &one {p: 1} # c0\n  - *one # c1\n  - two # c2\n  - !Ref Foo # c3\n";

    // 1. Filtered delete (`del(.[] | select(...))`) aligns survivors by value instead of stealing
    //    earlier elements' tags, anchors, or comments.
    assert_yaml_and_roundtrip(
        tagged_doc,
        ".a[0:] | del(.[] | select(. == 1))",
        "- \"hello\" # c1\n- {k: 1} # c2\n",
        "[\"hello\",{\"k\":1}]\n",
    )?;
    assert_yaml_and_roundtrip(
        alias_doc,
        r#".a[0:] | del(.[] | select(. == "two"))"#,
        "- &one {p: 1} # c0\n- *one # c1\n- !Ref Foo # c3\n",
        "[{\"p\":1},{\"p\":1},\"Foo\"]\n",
    )?;
    // On `alias_doc`, owned evaluation sees both `{p: 1}` elements as maps and deletes both;
    // surviving `two` and `!Ref Foo` must keep `# c2` and `!Ref`/`# c3` without stealing `&one` or
    // `# c0` from the deleted elements.
    assert_yaml_and_roundtrip(
        alias_doc,
        r#".a[0:] | del(.[] | select(kind == "map"))"#,
        "- two # c2\n- !Ref Foo # c3\n",
        "[\"two\",\"Foo\"]\n",
    )?;

    // 2. Bound and dynamic index deletes (`0 as $i | del(.[$i])`, `del(.[length - 4])`) remove
    //    index 0 (`&one # c0`) and keep `*one`'s `# c1`, `two # c2`, and `!Ref Foo # c3`.
    for filter in [
        "0 as $i | .a[0:] | del(.[$i])",
        ".a[0:] | del(.[length - 4])",
    ] {
        assert_yaml_and_roundtrip(
            alias_doc,
            filter,
            "- {p: 1} # c1\n- two # c2\n- !Ref Foo # c3\n",
            "[{\"p\":1},\"two\",\"Foo\"]\n",
        )?;
    }

    // 3. Delete followed by append on an alias-bearing sequence never steals `!Ref` or `# c3` onto
    //    the newly appended element and never steals `&one # c0` onto `*one`.
    assert_yaml_and_roundtrip(
        alias_doc,
        r#".a[0:] | del(.[0]) | . += ["z"]"#,
        "- {p: 1} # c1\n- two # c2\n- !Ref Foo # c3\n- z\n",
        "[{\"p\":1},\"two\",\"Foo\",\"z\"]\n",
    )?;

    // 4. Delete followed by non-literal append or `|= . + [...]` preserves surviving elements and
    //    leaves the appended element plain.
    assert_yaml_and_roundtrip(
        tagged_doc,
        ".a[0:] | del(.[0]) | . += [(. | length)]",
        "- \"hello\" # c1\n- {k: 1} # c2\n- 2\n",
        "[\"hello\",{\"k\":1},2]\n",
    )?;
    assert_yaml_and_roundtrip(
        tagged_doc,
        r#".a[0:] | del(.[0]) | . |= . + ["tail"]"#,
        "- \"hello\" # c1\n- {k: 1} # c2\n- tail\n",
        "[\"hello\",{\"k\":1},\"tail\"]\n",
    )?;
    assert_yaml_and_roundtrip(
        alias_doc,
        r#".a[0:] | del(.[0]) | . |= . + ["tail"]"#,
        "- {p: 1} # c1\n- two # c2\n- !Ref Foo # c3\n- tail\n",
        "[{\"p\":1},\"two\",\"Foo\",\"tail\"]\n",
    )?;

    // Nested static `del(.[0].k)` still preserves the surviving container's flow style & comment.
    assert_yaml_and_roundtrip(
        "a:\n  - {k: 1, m: 2} # c0\n  - {k: 3} # c1\n",
        ".a[0:] | del(.[0].k)",
        "- {m: 2} # c0\n- {k: 3} # c1\n",
        "[{\"m\":2},{\"k\":3}]\n",
    )?;

    Ok(())
}

#[test]
fn duplicate_values_with_unequal_multiplicity_or_reorder_drop_presentation_8484() -> Result<()> {
    let dup_x = "a:\n  - x # c0\n  - x # c1\n  - !T x # c2\n";
    let one_first = "a:\n  - &one {p: 1} # c0\n  - *one # c1\n  - {p: 1} # c2\n";
    let one_mid = "a:\n  - {p: 1} # c0\n  - &one {p: 1} # c1\n  - *one # c2\n";
    let tag_k = "a:\n  - {k: 1} # c0\n  - !T {k: 1} # c1\n";
    let swap_x = "a:\n  - x # c0\n  - !T x # c1\n";

    // Row 1: comma delete with a dynamic index over duplicate scalars drops ambiguous
    // presentation rather than stealing `# c0` onto the surviving `!T x # c2`.
    assert_yaml_and_roundtrip(
        dup_x,
        ".a[0:] | del(.[0], .[length - 2])",
        "- x\n",
        "[\"x\"]\n",
    )?;

    // Row 2: comma delete with a dynamic index over `&one`/`*one`/`{p: 1}` drops ambiguous
    // presentation rather than moving deleted `&one # c0` onto the surviving element.
    assert_yaml_and_roundtrip(
        one_first,
        ".a[0:] | del(.[0], .[length - 2])",
        "- p: 1\n",
        "[{\"p\":1}]\n",
    )?;

    // Row 3: `del(.[0])` followed by prepend of an equal value (`pool_count=2 != result_count=3`)
    // drops presentation on all 3 occurrences rather than stealing `&one`/`*one`/`# c1`/`# c2`.
    assert_yaml_and_roundtrip(
        one_mid,
        r#".a[0:] | del(.[0]) | . = [{"p": 1}] + ."#,
        "- p: 1\n- p: 1\n- p: 1\n",
        "[{\"p\":1},{\"p\":1},{\"p\":1}]\n",
    )?;

    // Row 4: non-leading dynamic deletes after `. |= .` drop ambiguous presentation rather than
    // copying `&one # c0` and `*one # c1` onto shifted slots.
    for filter in [
        ".a[0:] | . |= . | del(.[length - 3])",
        ".a[0:] | . |= . | del(.[length - 2])",
    ] {
        assert_yaml_and_roundtrip(
            one_first,
            filter,
            "- p: 1\n- p: 1\n",
            "[{\"p\":1},{\"p\":1}]\n",
        )?;
    }

    // Row 5: `del(.[0])` followed by scalar prepend (`pool_count=2 != result_count=3`) drops
    // ambiguous presentation rather than stealing `# c1` / `!T # c2` onto shifted slots.
    assert_yaml_and_roundtrip(
        dup_x,
        r#".a[0:] | del(.[0]) | . = ["x"] + ."#,
        "- x\n- x\n- x\n",
        "[\"x\",\"x\",\"x\"]\n",
    )?;

    // Row 6: dynamic delete after `. |= .` on duplicate scalars drops ambiguous presentation.
    assert_yaml_and_roundtrip(
        dup_x,
        ".a[0:] | . |= . | del(.[length - 2])",
        "- x\n- x\n",
        "[\"x\",\"x\"]\n",
    )?;

    // Row 7: filtered delete on a single index over equal-valued tagged/untagged maps drops
    // ambiguous presentation rather than stealing `# c0` onto `!T {k: 1} # c1`.
    assert_yaml_and_roundtrip(
        tag_k,
        ".a[0:] | del(.[0] | select(.k == 1))",
        "- k: 1\n",
        "[{\"k\":1}]\n",
    )?;

    // A construction of static reads keeps each node's own presentation (#10147, matches live yq).
    assert_yaml_and_roundtrip(
        swap_x,
        ".a[0:] | . = [.[1], .[0]]",
        "- !T x # c1\n- x # c0\n",
        "[\"x\",\"x\"]\n",
    )?;
    // Equal-multiplicity prepend (`pool_count == result_count == 2`, not order-preserving) and
    // no-`del` prepend (`pool_count=3 != result_count=4`) drop presentation rather than emitting
    // tags/comments on the wrong elements.
    assert_yaml_and_roundtrip(
        swap_x,
        r#".a[0:] | . = ["x"] + .[0:1]"#,
        "- x\n- x\n",
        "[\"x\",\"x\"]\n",
    )?;
    assert_yaml_and_roundtrip(
        dup_x,
        r#".a[0:] | . = ["x"] + ."#,
        "- x\n- x\n- x\n- x\n",
        "[\"x\",\"x\",\"x\",\"x\"]\n",
    )?;

    // Static single `del` followed by trailing append still preserves the exact surviving prefix
    // even when the appended value duplicates existing items (matches live yq).
    assert_yaml_and_roundtrip(
        dup_x,
        r#".a[0:] | del(.[0]) | . += ["x"]"#,
        "- x # c1\n- !T x # c2\n- x\n",
        "[\"x\",\"x\",\"x\"]\n",
    )?;

    // Value-colliding transforms or non-static deletes combined with colliding writes/appends drop
    // presentation rather than stealing `!T # c1` from a deleted or neighbouring element.
    let colliding = "a:\n  - 1 # c0\n  - !T 2 # c1\n";
    let colliding_three = "a:\n  - 1 # c0\n  - !T 2 # c1\n  - 3 # c2\n";
    assert_yaml_and_roundtrip(
        colliding,
        ".a[0:] | . |= [.[] + 1]",
        "- 2\n- 3\n",
        "[2,3]\n",
    )?;
    assert_yaml_and_roundtrip(
        colliding_three,
        ".a[0:] | del(.[] | select(. == 2)) | .[0] = 2",
        "- 2\n- 3\n",
        "[2,3]\n",
    )?;
    assert_yaml_and_roundtrip(
        colliding_three,
        ".a[0:] | del(.[] | select(. == 2)) | . += [2]",
        "- 1\n- 3\n- 2\n",
        "[1,3,2]\n",
    )?;

    Ok(())
}
