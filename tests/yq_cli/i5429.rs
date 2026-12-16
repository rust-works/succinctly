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

/// What this slice leaves as it was, recorded in `docs/compliance/yq/limitations.md` (#5429): a
/// repeated key's first occurrence keeps no comment (yq: `a: 1 # first`), and a bound scalar loses
/// its presentation through arithmetic (yq: `- 5 # n`, a copy of the left operand).
#[test]
fn test_rows_this_slice_leaves_plain_5429() -> Result<()> {
    check(
        SHADOWED,
        &[(".m as $x | [$x]", "- a: 1\n  a: 2 # second\n  b: \"x\"\n")],
    )?;
    check(ARITH, &[(".n as $v | [$v + 0]", "- 5\n")])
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
