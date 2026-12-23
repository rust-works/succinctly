//! #5429: a filter that builds a sequence out of document nodes keeps what each node carries -- its
//! explicit tag, trailing comment, anchor and quoting -- as `map(.)` and `.[0]` already did. A
//! CloudFormation `!Ref Bucket` came out as the plain string `Bucket` through `[.Outputs[]]`, an array
//! slice, `flatten`, `map_values` and `+` of two constructions. Every output is captured from yq
//! v4.53.3.
//!
//! The rows from `test_bound_variable_keeps_presentation_5429` on are ADR-0030 P2's first slice: an
//! array the evaluator builds from nodes carries each node's handle, which the printer resolves to
//! the node's presentation (a bound variable, a construction followed by another stage, `+` of
//! two constructions).

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o", "json", "-I0"];

/// Run every `(filter, want)` row over `input`; the row names the filter in its failure message.
fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "`{filter}`");
    }
    Ok(())
}

const CFN: &str = "Outputs:\n  BucketName:\n    Value: !Ref Bucket # the bucket\n  BucketArn:\n    Value: !GetAtt Bucket.Arn\n";

const REFS: &str = "- !Ref A\n- !Ref B\n- !Ref C\n";

const MIX: &str = "- \"x\" # c1\n- &an 2\n- [1, 2]\n";

const NEST: &str = "- [!Ref A, !Ref B]\n- [!Ref C]\n- !Ref D # d\n";

const FLOW: &str = "[!Ref A, !Ref B, \"x\"]\n";

const HEAD: &str = "# h\n- !Ref A # a\n# mid\n- [x, y] # n\n# f\n";

#[test]
fn test_cfn_template_keeps_presentation_5429() -> Result<()> {
    check(
        CFN,
        &[
            (
                "[.Outputs[]]",
                "- Value: !Ref Bucket # the bucket\n- Value: !GetAtt Bucket.Arn\n",
            ),
            (
                "[.Outputs[] | .Value]",
                "- !Ref Bucket # the bucket\n- !GetAtt Bucket.Arn\n",
            ),
            (
                ".Outputs | map_values(.Value)",
                "BucketName: !Ref Bucket # the bucket\nBucketArn: !GetAtt Bucket.Arn\n",
            ),
            (
                "[.Outputs.BucketName.Value] + [.Outputs.BucketArn.Value]",
                "- !Ref Bucket # the bucket\n- !GetAtt Bucket.Arn\n",
            ),
            (
                "[(.Outputs.BucketName.Value, .Outputs.BucketArn.Value)]",
                "- !Ref Bucket # the bucket\n- !GetAtt Bucket.Arn\n",
            ),
        ],
    )
}

#[test]
fn test_tagged_sequence_keeps_presentation_5429() -> Result<()> {
    check(
        REFS,
        &[
            ("[.[]]", "- !Ref A\n- !Ref B\n- !Ref C\n"),
            ("[.[] | select(true)]", "- !Ref A\n- !Ref B\n- !Ref C\n"),
            (".[1:]", "- !Ref B\n- !Ref C\n"),
            (".[:2]", "- !Ref A\n- !Ref B\n"),
            (".[-1:]", "- !Ref C\n"),
            (".[5:]", "[]\n"),
            (".[0:0]", "[]\n"),
            ("flatten", "- !Ref A\n- !Ref B\n- !Ref C\n"),
            ("flatten(0)", "- !Ref A\n- !Ref B\n- !Ref C\n"),
            ("[(.[0], .[1])]", "- !Ref A\n- !Ref B\n"),
            ("[.[0]] + [.[1]]", "- !Ref A\n- !Ref B\n"),
            (
                "map(. + \"!\") | map(.)",
                "- !Ref A!\n- !Ref B!\n- !Ref C!\n",
            ),
            ("map_values(.)", "- !Ref A\n- !Ref B\n- !Ref C\n"),
        ],
    )
}

#[test]
fn test_quoted_anchored_and_nested_keeps_presentation_5429() -> Result<()> {
    check(
        MIX,
        &[
            ("[.[]]", "- \"x\" # c1\n- &an 2\n- [1, 2]\n"),
            (".[0:3]", "- \"x\" # c1\n- &an 2\n- [1, 2]\n"),
            (".[1:]", "- &an 2\n- [1, 2]\n"),
        ],
    )
}

#[test]
fn test_nested_sequences_keeps_presentation_5429() -> Result<()> {
    check(
        NEST,
        &[
            ("flatten", "- !Ref A\n- !Ref B\n- !Ref C\n- !Ref D # d\n"),
            ("flatten(1)", "- !Ref A\n- !Ref B\n- !Ref C\n- !Ref D # d\n"),
            (
                "flatten(0)",
                "- [!Ref A, !Ref B]\n- [!Ref C]\n- !Ref D # d\n",
            ),
            (".[1:]", "- [!Ref C]\n- !Ref D # d\n"),
        ],
    )
}

#[test]
fn test_flow_sequence_keeps_presentation_5429() -> Result<()> {
    check(
        FLOW,
        &[
            ("[.[]]", "- !Ref A\n- !Ref B\n- \"x\"\n"),
            (".[1:]", "- !Ref B\n- \"x\"\n"),
            ("flatten", "[!Ref A, !Ref B, \"x\"]\n"),
            (".[:2]", "- !Ref A\n- !Ref B\n"),
        ],
    )
}

#[test]
fn test_head_and_foot_comments_keeps_presentation_5429() -> Result<()> {
    check(
        HEAD,
        &[
            ("flatten", "# h\n- !Ref A # a\n- x\n- y\n"),
            ("[.[]]", "- !Ref A # a\n# mid\n- [x, y] # n\n# f\n"),
            (".[0:2]", "- !Ref A # a\n# mid\n- [x, y] # n\n# f\n"),
        ],
    )
}

/// `-o=json` puts no tag, comment or quoting in its output, so the same filters answer as before.
#[test]
fn test_json_output_is_unchanged_5429() -> Result<()> {
    for (filter, want) in [
        ("[.[]]", "[\"A\",\"B\",\"C\"]\n"),
        (".[1:]", "[\"B\",\"C\"]\n"),
        ("flatten", "[\"A\",\"B\",\"C\"]\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, REFS, &["-o=json", "-I0"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "`{filter}`");
    }
    Ok(())
}

/// `map_values` over a sequence is `map`; computing new numbers keeps the sequence's flow style.
#[test]
fn test_map_values_over_a_sequence_5429() -> Result<()> {
    check("[1, 2]\n", &[("map_values(. + 1)", "[2, 3]\n")])
}

/// A key keeps its quoting and its comment through `map_values`.
#[test]
fn test_map_values_keeps_the_keys_5429() -> Result<()> {
    check(
        "'k j': !Foo v # c\nz: !Bar w\n",
        &[("map_values(.)", "'k j': !Foo v # c\nz: !Bar w\n")],
    )
}

const BOUND: &str = "a: &anc \"hi\" # c\nb: !!str 5 # bc\n";
const ITEMS: &str = "a:\n  - b: &x 1 # one\n  - b: !!str two # two\nc: 'q' # cq\n";
const SPELLED: &str = "a: 0x10\nb: 1.50\nc: ~\nd: Null\ne: 1e3\nf: yes\ng: 010\n";
const STYLED: &str = "a: [1, \"two\", {k: v}] # fc\ns: |\n  line1\n  line2\n";
const ARITH: &str = "n: 5 # n\na: &x !!str hi # c\n";
const ALIASED: &str = "a: &x 1 # ac\nb: *x\nc: [*x, &y 2, *y]\n";
const SHADOWED: &str = "m:\n  a: 1 # first\n  a: 2 # second\n  b: \"x\"\n";

/// A bound variable's node keeps its presentation in the sequence built from it, a scalar and a
/// sequence alike, and an anchor bound twice is declared twice, as yq declares it.
#[test]
fn test_bound_variable_keeps_presentation_5429() -> Result<()> {
    check(
        BOUND,
        &[
            (".a as $x | [$x]", "- &anc \"hi\" # c\n"),
            (".a as $x | [$x, 1]", "- &anc \"hi\" # c\n- 1\n"),
            (
                ".a as $x | [$x] + [$x]",
                "- &anc \"hi\" # c\n- &anc \"hi\" # c\n",
            ),
            (". as $r | [$r.a]", "- &anc \"hi\" # c\n"),
            (".a as $x | [$x | .]", "- &anc \"hi\" # c\n"),
        ],
    )?;
    check(
        ITEMS,
        &[
            (
                ".a as $x | [$x]",
                "- - b: &x 1 # one\n  - b: !!str two # two\n",
            ),
            (
                ".a as $x | [$x[]]",
                "- b: &x 1 # one\n- b: !!str two # two\n",
            ),
            (
                ".a as $x | {\"k\": [$x]}",
                "k:\n  - - b: &x 1 # one\n    - b: !!str two # two\n",
            ),
        ],
    )?;
    Ok(())
}

/// A sequence of nodes keeps their presentation through a stage after it and through `+` of two
/// such sequences, and inside a mapping built around it.
#[test]
fn test_construction_followed_by_a_stage_keeps_presentation_5429() -> Result<()> {
    check(
        BOUND,
        &[
            ("[.a] | .", "- &anc \"hi\" # c\n"),
            ("[.a, .b] | .", "- &anc \"hi\" # c\n- !!str 5 # bc\n"),
        ],
    )?;
    check(
        ITEMS,
        &[
            ("[.a] | .", "- - b: &x 1 # one\n  - b: !!str two # two\n"),
            ("[.a[].b] | .", "- &x 1 # one\n- !!str two # two\n"),
            (
                "[.a[].b] + [.c]",
                "- &x 1 # one\n- !!str two # two\n- 'q' # cq\n",
            ),
            (
                "{\"k\": [.a[].b] + [.c], \"z\": 1}",
                "k:\n  - &x 1 # one\n  - !!str two # two\n  - 'q' # cq\nz: 1\n",
            ),
        ],
    )?;
    check(ARITH, &[("[.n, .a] | .", "- 5 # n\n- &x !!str hi # c\n")])?;
    Ok(())
}

/// A null spelled `~` or `Null`, a number's spelling, a flow sequence and a literal block scalar.
#[test]
fn test_spelling_and_style_survive_a_bound_copy_5429() -> Result<()> {
    check(
        SPELLED,
        &[
            (
                ". as $r | [$r.a, $r.b, $r.c, $r.d, $r.e, $r.f, $r.g]",
                "- 0x10\n- 1.50\n- ~\n- Null\n- 1e3\n- yes\n- 010\n",
            ),
            (
                "[.[]] | .",
                "- 0x10\n- 1.50\n- ~\n- Null\n- 1e3\n- yes\n- 010\n",
            ),
        ],
    )?;
    check(
        STYLED,
        &[
            ("[.a] | .", "- [1, \"two\", {k: v}] # fc\n"),
            ("[.a[]] | .", "- 1\n- \"two\"\n- {k: v}\n"),
            (".a as $x | [$x]", "- [1, \"two\", {k: v}] # fc\n"),
            ("[.s] | .", "- |\n  line1\n  line2\n"),
        ],
    )?;
    Ok(())
}

/// Each spelling alone in its document, where no other byte of the text marks it as presentation:
/// yq v4.53.3 keeps every one through a copy, a bound copy and a concatenation, so nothing may
/// decide from the document's text that it has no presentation to keep.
#[test]
fn test_a_spelling_alone_in_its_document_survives_a_copy_5429() -> Result<()> {
    for (spelled, printed) in [
        (
            "True", "- True
",
        ),
        (
            "FALSE", "- FALSE
",
        ),
        (
            "", "-
",
        ),
        (
            "0x1F", "- 0x1F
",
        ),
        (
            "1e3", "- 1e3
",
        ),
        (
            "+5", "- +5
",
        ),
        (
            ".inf", "- .inf
",
        ),
        (
            "0o17", "- 0o17
",
        ),
        (
            "'x'", "- 'x'
",
        ),
    ] {
        let doc = format!("a: {spelled}\n");
        let twice = format!("{printed}{printed}");
        check(
            &doc,
            &[
                ("[.a] | .", printed),
                (".a as $x | [$x]", printed),
                ("[.a] + [.a]", &twice),
            ],
        )?;
    }
    Ok(())
}

/// An empty value inside a flow mapping that spans lines, whose punctuation (`{`, `,`, `}`) is on
/// lines other than the value's own: yq v4.53.3 prints the empty null as `-` on every one.
#[test]
fn test_an_empty_value_in_a_multi_line_flow_mapping_survives_a_copy_5429() -> Result<()> {
    for (doc, all) in [
        ("a: {\n  x: 1,\n  y: ,\n  z: 3\n}\n", "- 1\n-\n- 3\n"),
        ("a: {\n  x: 1,\n  y: }\n", "- 1\n-\n"),
        ("a: {\n  x: 1,\n  y: , z: 3\n}\n", "- 1\n-\n- 3\n"),
        ("a: {\n  x: 1,\n  y\n}\n", "- 1\n-\n"),
    ] {
        check(doc, &[(".a.y as $x | [$x]", "-\n"), ("[.a[]] + []", all)])?;
    }
    Ok(())
}

/// A long array of nodes is read against the whole document first, which must count every
/// spelling a node's own lines would: a `True` and an empty item after a hundred plain items.
#[test]
fn test_a_long_copy_keeps_a_spelling_the_document_holds_once_5429() -> Result<()> {
    let doc: String = (0..100).map(|i| format!("- {i}\n")).collect::<String>() + "- True\n-\n- x\n";
    for filter in [". as $r | [$r[]]", "[.[]] + []"] {
        let (stdout, code) = run_yq_stdin(filter, &doc, &[])?;
        assert_eq!(code, 0, "`{filter}`");
        assert!(
            stdout.ends_with("- 99\n- True\n-\n- x\n"),
            "`{filter}`: {stdout}"
        );
    }
    Ok(())
}

/// A `- # comment` above a block mapping item stays on the dash's line, as yq prints it, when the
/// item is copied through a variable (the tree of an item with nothing else to say is collapsed,
/// and the comment needs its first member).
#[test]
fn test_a_dash_comment_stays_on_the_dash_through_a_copy_5429() -> Result<()> {
    check(
        "a:\n  - # on dash\n    b: 1\n",
        &[
            (".a[0] as $x | [$x]", "- # on dash\n  b: 1\n"),
            ("[.a[]] + []", "- # on dash\n  b: 1\n"),
        ],
    )
}

/// ADR-0030 P2 point 7: yq keeps a node's presentation through arithmetic whose result is a copy of
/// the left operand, and clears it for `tostring` and `length`.
#[test]
fn test_arithmetic_keeps_or_clears_as_yq_does_5429() -> Result<()> {
    check(
        ARITH,
        &[
            ("[.n + 0]", "- 5 # n\n"),
            ("[.n * 1]", "- 5 # n\n"),
            ("[.a + \"\"]", "- &x !!str hi # c\n"),
            ("[.n + 1]", "- 6 # n\n"),
            ("[.a + \"!\"]", "- &x !!str hi! # c\n"),
            ("[.a | tostring]", "- hi\n"),
            ("[.a | length]", "- 2\n"),
        ],
    )?;
    Ok(())
}

/// succinctly never prints an `*alias` its output does not declare first (CLAUDE.md's soundness
/// rule, a recorded divergence): yq prints `- *x` for each of these filters, ahead of any `&x` or
/// with none at all, and then refuses its own output (`unknown anchor 'x' referenced`). The alias
/// is printed as its value, and an anchor declared earlier in the output (`&y`) is still aliased.
#[test]
fn test_alias_without_an_earlier_anchor_prints_its_value_5429() -> Result<()> {
    let rows = [
        ("[.b] + [.a]", "- 1\n- &x 1 # ac\n"),
        ("[.b, .a] | .", "- 1\n- &x 1 # ac\n"),
        (".b as $x | [$x]", "- 1\n"),
        ("[.c] | .", "- [1, &y 2, *y]\n"),
    ];
    check(ALIASED, &rows)?;
    for (filter, printed) in rows {
        let (json, code) = run_yq_stdin(".", printed, JSON)?;
        assert_eq!(code, 0, "`{filter}`'s output reads back: {json}");
    }
    Ok(())
}

/// Two rows an earlier slice left plain that a later one fixed (#5429): a repeated key's first
/// occurrence keeps its comment since the fifth slice, as yq does, and a bound scalar keeps its
/// presentation through arithmetic that leaves its value as it was since the scalars slice
/// (`i5429_scalars.rs`), as yq's copy of the left operand does.
#[test]
fn test_rows_an_earlier_slice_left_plain_now_keep_presentation_5429() -> Result<()> {
    check(
        SHADOWED,
        &[(
            ".m as $x | [$x]",
            "- a: 1 # first\n  a: 2 # second\n  b: \"x\"\n",
        )],
    )?;
    check(ARITH, &[(".n as $v | [$v + 0]", "- 5 # n\n")])
}

/// `-o=json` opens no presentation gate, and prints what it printed before.
#[test]
fn test_json_output_of_a_built_sequence_is_unchanged_5429() -> Result<()> {
    for (filter, want) in [
        (".a as $x | [$x]", "[[{\"b\":1},{\"b\":\"two\"}]]\n"),
        ("[.a[].b] + [.c]", "[1,\"two\",\"q\"]\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, ITEMS, JSON)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "`{filter}`");
    }
    Ok(())
}

// ADR-0030 P2's second slice: a mapping the evaluator builds from nodes carries, beside each entry
// copied from a node, that node's handle, which the printer resolves as it does an array
// element's (`{"k": $x}`, `[.items[] | {"name": .name}]`, `{"a": .a} | .`).

const OBJ: &str = "# head\na: &anc \"hi\" # ca\nm:\n  x: !!str 1 # cx\n  y: 'q' # cy\n  z: ~\nitems:\n  - name: 'one' # n1\n    spec: {r: 1}\n    other: 2\n  - name: two # n2\n    spec:\n      r: !!int 2 # r2\n    other: 3\n";

const OBJ_HEADS: &str =
    "items:\n  # hs\n  - \"s\" # c\n  # hm\n  - a: 1\nm:\n  # hk\n  k: 1 # kc\n";

const OBJ_ALIASED: &str = "a: &x 1 # ac\nb: *x\nn: 5 # n\ns: !!str hi # s\n";

const OBJ_MERGE: &str =
    "base: &base\n  p: 1 # p\n  q: 'two' # q\nb:\n  <<: *base\n  q: 3 # override\n  r: ~ # r\n";

/// Run `rows` over `input` and read every output back with `-o=json`.
fn check_read_back(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    check(input, rows)?;
    for (filter, printed) in rows {
        let (json, code) = run_yq_stdin(".", printed, JSON)?;
        assert_eq!(code, 0, "`{filter}`'s output reads back: {json}");
    }
    Ok(())
}

#[test]
fn test_mapping_built_from_nodes_keeps_presentation_5429() -> Result<()> {
    check_read_back(
        OBJ,
        &[
            (
                ".m as $x | {\"k\": $x}",
                "k:\n  x: !!str 1 # cx\n  y: 'q' # cy\n  z: ~\n",
            ),
            (".a as $x | {\"k\": $x}", "k: &anc \"hi\" # ca\n"),
            (
                "{\"a\": .a, \"m\": .m} | .",
                "a: &anc \"hi\" # ca\nm:\n  x: !!str 1 # cx\n  y: 'q' # cy\n  z: ~\n",
            ),
            (
                "{\"x\": .m.x, \"y\": .m.y} | .",
                "x: !!str 1 # cx\ny: 'q' # cy\n",
            ),
            (
                ".m as $x | {\"k\": [$x], \"j\": $x.y}",
                "k:\n  - x: !!str 1 # cx\n    y: 'q' # cy\n    z: ~\nj: 'q' # cy\n",
            ),
        ],
    )
}

/// A mapping built per element of a sequence, collected (`[.[] | {..}]`, `map({..})`) or
/// streamed (`.[] as $i | {..}`). A flow mapping keeps its style only as the first entry, as in
/// yq, which prints a later one as a block.
#[test]
fn test_mappings_built_per_element_keep_presentation_5429() -> Result<()> {
    let built =
        "- name: 'one' # n1\n  spec:\n    r: 1\n- name: two # n2\n  spec:\n    r: !!int 2 # r2\n";
    check_read_back(
        OBJ,
        &[
            ("[.items[] | {\"name\": .name, \"spec\": .spec}]", built),
            (".items | map({\"name\": .name, \"spec\": .spec})", built),
            (
                ".items[] as $i | {\"n\": $i.name}",
                "n: 'one' # n1\nn: two # n2\n",
            ),
            (
                ".items[0] as $i | {\"spec\": $i.spec, \"n\": $i.name}",
                "spec: {r: 1}\nn: 'one' # n1\n",
            ),
            (
                ".items[0] as $i | {\"n\": $i.name, \"spec\": $i.spec}",
                "n: 'one' # n1\nspec:\n  r: 1\n",
            ),
        ],
    )
}

/// A comment above a sequence item is printed below the entry a scalar item lands in; a key's own
/// head comment stays with the key in the document.
#[test]
fn test_head_comments_of_a_mapping_entry_5429() -> Result<()> {
    check_read_back(
        OBJ_HEADS,
        &[
            (".items[0] as $x | {\"k\": $x}", "k: \"s\" # c\n# hs\n"),
            (".m.k as $x | {\"k\": $x}", "k: 1 # kc\n"),
        ],
    )
}

/// A nested construction keeps its own entries' nodes; an entry read through a `<<` merge keeps
/// the node it was read from.
#[test]
fn test_nested_and_merged_entries_5429() -> Result<()> {
    check_read_back(
        OBJ_ALIASED,
        &[
            (".n as $n | {\"a\": {\"b\": $n}}", "a:\n  b: 5 # n\n"),
            ("{\"a\": .a, \"k\": .b} | .", "a: &x 1 # ac\nk: *x\n"),
        ],
    )?;
    check_read_back(
        OBJ_MERGE,
        &[(
            ".b as $x | {\"q\": $x.q, \"r\": $x.r}",
            "q: 3 # override\nr: ~ # r\n",
        )],
    )
}

/// An alias whose anchor the output declares later, or not at all, is printed as its value (the
/// recorded soundness divergence): yq prints `k: *x` first, and cannot read its output back.
#[test]
fn test_mapping_alias_without_an_earlier_anchor_prints_its_value_5429() -> Result<()> {
    check_read_back(
        OBJ_ALIASED,
        &[
            ("{\"k\": .b, \"a\": .a}", "k: 1\na: &x 1 # ac\n"),
            (".b as $b | {\"k\": $b, \"a\": .a}", "k: 1\na: &x 1 # ac\n"),
        ],
    )
}

/// What the mapping slice leaves as it was, recorded in `docs/compliance/yq/limitations.md` (a
/// repeated key's first occurrence keeps its comment since the fifth slice, and `{"n": .n} | .n += 1`
/// replays since #9171's second slice, both as yq does): an entry with several values (yq:
/// `k: 5 # n` / `k: !!str hi # s`); a computed key's own tag (yq: `!!str hi: 5 # n`); a key the
/// construction repeats (yq: `k: !!str hi # s`, the last value's tag and comment with the first
/// value's quoting, which no one node holds).
#[test]
fn test_rows_the_mapping_slice_leaves_plain_5429() -> Result<()> {
    check(
        SHADOWED,
        &[(
            ".m as $x | {\"k\": $x}",
            "k:\n  a: 1 # first\n  a: 2 # second\n  b: \"x\"\n",
        )],
    )?;
    check(
        OBJ_ALIASED,
        &[
            ("{\"n\": .n} | .n += 1", "n: 6 # n\n"),
            ("{\"k\": (.n, .s)}", "k: 5\nk: hi\n"),
            ("{(.s): .n}", "hi: 5 # n\n"),
            ("{\"k\": .n, \"k\": .s}", "k: hi\n"),
        ],
    )
}

/// `-o=json` opens no presentation gate, and prints a built mapping as it did before.
#[test]
fn test_json_output_of_a_built_mapping_is_unchanged_5429() -> Result<()> {
    for (filter, want) in [
        (
            ".m as $x | {\"k\": $x}",
            "{\"k\":{\"x\":\"1\",\"y\":\"q\",\"z\":null}}\n",
        ),
        (
            "[.items[] | {\"name\": .name, \"spec\": .spec}]",
            "[{\"name\":\"one\",\"spec\":{\"r\":1}},{\"name\":\"two\",\"spec\":{\"r\":2}}]\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, OBJ, JSON)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "`{filter}`");
    }
    Ok(())
}

/// The prefilter reads one line of content above the node before the copied one: an empty item's
/// `- # c` / `  # x` / `  !!str` stands above the node it is placed at, and yq prints those comments
/// with the next item. A check against a build with no prefilter over the repository's YAML found
/// this one (#5429).
#[test]
fn test_comments_above_an_empty_tagged_item_reach_the_next_copy_5429() -> Result<()> {
    check_read_back(
        "- # c\n  # x\n  !!str\n- 2\n",
        &[
            (".[1] as $x | [$x]", "# c\n# x\n- 2\n"),
            (".[1] as $x | {\"k\": $x}", "k: 2\n# c\n# x\n"),
            ("[.[]] + []", "- !!str\n# c\n# x\n- 2\n"),
        ],
    )
}

/// A comment on the line that opens a mapping belongs to its first key, which a copy of the key's
/// value does not carry (yq: `- 1`, `v: 1`). Every route that copies the value out prints it on the
/// value, the traced `[.k.b]` as much as the handles; recorded in `limitations.md`.
#[test]
fn test_a_mapping_opening_line_comment_on_a_copied_first_value_5429() -> Result<()> {
    let doc = "k: &tc # note\n  b: 1\nj: *tc\n";
    check(
        doc,
        &[
            ("[.k.b]", "- 1 # note\n"),
            (".k.b as $x | [$x]", "- 1 # note\n"),
            (".k.b as $x | {\"v\": $x}", "v: 1 # note\n"),
        ],
    )
}

/// Filler mapping entries, 32 bytes each, then one entry whose length makes the text exactly `at`
/// bytes long: what follows starts at byte `at` (the YAML index reads presentation in 4 KB
/// blocks, so 4095, 4096 and 4097 put a mark on either side of the first block boundary).
fn entries_to(at: usize) -> String {
    let mut text = String::new();
    let mut i = 0;
    while at - text.len() >= 96 {
        text.push_str(&format!("f{i:04}: {}\n", "x".repeat(24)));
        i += 1;
    }
    let rest = at - text.len();
    text.push_str(&format!("z: {}\n", "x".repeat(rest - 4)));
    text
}

/// [`entries_to`] for sequence items, with the index the next item will have.
fn items_to(at: usize) -> (String, usize) {
    let mut text = String::new();
    let mut i = 0;
    while at - text.len() >= 96 {
        text.push_str(&format!("- f{i:04} {}\n", "x".repeat(23)));
        i += 1;
    }
    let rest = at - text.len();
    text.push_str(&format!("- z{}\n", "x".repeat(rest - 4)));
    (text, i + 1)
}

/// Plain entries after the node, so that the document spans blocks no mark is in.
fn plain_tail(item: bool) -> String {
    (0..400)
        .map(|i| {
            if item {
                format!("- t{i:04} plain\n")
            } else {
                format!("t{i:04}: plain value\n")
            }
        })
        .collect()
}

#[test]
fn test_a_mark_on_a_block_boundary_reaches_its_node_5429() -> Result<()> {
    for at in [4095, 4096, 4097] {
        // A head comment starting at the byte, and a line comment ending the line there.
        let head = format!(
            "{}# head\nk: v # line\n{}",
            entries_to(at),
            plain_tail(false)
        );
        check(
            &head,
            &[
                (".k as $x | {\"v\": $x}", "v: v # line\n"),
                ("{\"v\": .k} | .", "v: v # line\n"),
                ("[.k]", "- v # line\n"),
            ],
        )?;
        let line = format!("{}k: v # line\n{}", entries_to(at - 5), plain_tail(false));
        check(
            &line,
            &[
                (".k as $x | {\"v\": $x}", "v: v # line\n"),
                ("{\"v\": .k} | .", "v: v # line\n"),
            ],
        )?;
        // The key in the block before its quoted value.
        let split = format!("{}k:\n  'v'\n{}", entries_to(at - 3), plain_tail(false));
        check(
            &split,
            &[(".k as $x | {\"v\": $x}", "v: 'v'\n"), ("[.k]", "- 'v'\n")],
        )?;
    }
    Ok(())
}

#[test]
fn test_a_head_comment_in_the_block_before_its_item_5429() -> Result<()> {
    // `# head` ends on the last byte of the first block and its item opens the next.
    let (items, at) = items_to(4096 - 7);
    let text = format!("{items}# head\n- v\n{}", plain_tail(true));
    check(
        &text,
        &[
            (&format!(".[{at}] as $x | [$x]"), "# head\n- v\n"),
            (&format!(".[{at}] as $x | {{\"k\": $x}}"), "k: v\n# head\n"),
            (&format!("[.[{at}]]"), "# head\n- v\n"),
        ],
    )?;
    // A blank line, or more than a block of them, parts the comment from the item in yq.
    for blank in [1, 5000] {
        let (items, at) = items_to(4000);
        let text = format!(
            "{items}# head\n{}- v\n{}",
            "\n".repeat(blank),
            plain_tail(true)
        );
        check(&text, &[(&format!(".[{at}] as $x | [$x]"), "- v\n")])?;
    }
    Ok(())
}

#[test]
fn test_an_empty_value_in_a_flow_mapping_blocks_after_its_brace_5429() -> Result<()> {
    // The `{` is blocks before `e: ,`, whose own lines hold nothing to read.
    let entries: String = (0..600).map(|i| format!("  a{i:04}: 1,\n")).collect();
    let text = format!(
        "big: {{\n{entries}  e: ,\n  q: 'x'\n}}\n{}",
        plain_tail(false)
    );
    check(
        &text,
        &[
            ("{\"e\": .big.e, \"q\": .big.q}", "e:\nq: 'x'\n"),
            ("[.big.e, .big.q]", "-\n- 'x'\n"),
        ],
    )
}

#[test]
fn test_a_header_comment_leaves_the_rest_of_the_document_plain_5429() -> Result<()> {
    // The common shape: one comment at the top, plain entries after it.
    let users: String = (0..2000)
        .map(|i| format!("  - name: n{i}\n    email: e{i}@x.org\n"))
        .collect();
    let text = format!("# generated users file\nusers:\n{users}");
    let (stdout, code) = run_yq_stdin("[.users[] | {\"n\": .name}] | .[1999]", &text, &[])?;
    assert_eq!((stdout.as_str(), code), ("n: n1999\n", 0));
    let (stdout, code) = run_yq_stdin(".users[1500] as $u | {\"e\": $u.email}", &text, &[])?;
    assert_eq!((stdout.as_str(), code), ("e: e1500@x.org\n", 0));
    Ok(())
}

#[test]
fn test_an_explicit_key_does_not_hide_a_later_mark_5429() -> Result<()> {
    // A key with no value (`? expl_key`) keeps the index's positions out of text order, which the
    // check that passes a plain node by its position cannot read: the bound node's tag and comment
    // were dropped (#9003 review). Captured from yq v4.53.3 at each padding.
    for n in [200, 250, 400] {
        let plain = |from: usize, to: usize| -> String {
            (from..to)
                .map(|i| format!("k{i:04}: val{i:04}\n"))
                .collect()
        };
        for key in ["? expl_key\n", "? a\n: b\n", "? [x, y]\n: z\n"] {
            let text = format!(
                "{}{key}target: !!str 7 # IMPORTANT\n{}",
                plain(0, n),
                plain(n, 2 * n)
            );
            check(
                &text,
                &[
                    (".target as $x | [$x]", "- !!str 7 # IMPORTANT\n"),
                    (".target as $x | {\"v\": $x}", "v: !!str 7 # IMPORTANT\n"),
                ],
            )?;
        }
    }
    Ok(())
}
