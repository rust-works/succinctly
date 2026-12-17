//! ADR-0030 P2, slice 4 (#5429): a built sequence or mapping keeps its presentation through a
//! further stage after its construction. The stage after a construction is evaluated over the built
//! value written out and indexed again (the re-index bridge), which dropped the handles beside it;
//! under the presentation gate the bridge now hands them back (`presentation_bridge`). Every
//! output is captured from yq v4.53.3 and read back by it.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o", "json", "-I0"];

const D: &str = "# head\na: &x !!str hi # ca\nb:\n  # bh\n  p: 1 # cp\n  q: 'two' # cq\nc:\n  - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n";

const ADV: &str = "base: &b\n  x: 1 # bx\n  y: !!str 2 # by\nal: *b\ns: [1, 'two', \"3\"] # flow\nf: 1.50 # f\nt: True # t\nn: ~ # n\n";

/// Run every `(filter, want)` row over `input`, then read every output back with `-o=json`; the
/// row names the filter in its failure message.
fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "`{filter}`");
        let (json, code) = run_yq_stdin(".", want, JSON)?;
        assert_eq!(code, 0, "`{filter}`'s output reads back: {json}");
    }
    Ok(())
}

/// A built sequence handed on whole by the stage after it (`select`, a rebinding, `//`, `[.] | .[0]`, `+ []`) keeps its elements' presentation: before, the stage wrote it out and indexed it again without its handles.
#[test]
fn test_a_built_sequence_keeps_presentation_through_a_pass_through_stage_5429() -> Result<()> {
    check(
        D,
        &[
            (
                "[.c[]] | select(true)",
                "- 1 # c0\n- \"two\" # c1\n- 3 # c2\n",
            ),
            (
                "[.c[]] | . as $y | $y",
                "- 1 # c0\n- \"two\" # c1\n- 3 # c2\n",
            ),
            (
                "[.c[]] | . // \"x\"",
                "- 1 # c0\n- \"two\" # c1\n- 3 # c2\n",
            ),
            (
                "[.c[]] | [.] | .[0]",
                "- 1 # c0\n- \"two\" # c1\n- 3 # c2\n",
            ),
            ("[.c[]] | . + []", "- 1 # c0\n- \"two\" # c1\n- 3 # c2\n"),
            (
                "[[.c[]]] | .[0] | select(true)",
                "- 1 # c0\n- \"two\" # c1\n- 3 # c2\n",
            ),
            (".a as $x | [$x] | select(true)", "- &x !!str hi # ca\n"),
            (".a as $x | [$x, $x] | select(true)", "- &x !!str hi # ca\n"),
        ],
    )
}

/// A built mapping does too.
#[test]
fn test_a_built_mapping_keeps_presentation_through_a_pass_through_stage_5429() -> Result<()> {
    check(
        D,
        &[
            ("{\"p\": .b.p, \"q\": .b.q} | select(true)", "p: 1 # cp\nq: 'two' # cq\n"),
            ("{\"p\": .b.p, \"q\": .b.q} | . as $o | $o", "p: 1 # cp\nq: 'two' # cq\n"),
            ("{\"p\": .b.p, \"q\": .b.q} | [.]", "- p: 1 # cp\n  q: 'two' # cq\n"),
            ("{\"x\": .b, \"y\": .c} | select(true)", "x:\n  # bh\n  p: 1 # cp\n  q: 'two' # cq\ny:\n  - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
        ],
    )
}

/// A mapping or sequence read out of a built value by the stage after it (`[.b] | [.[0]]`, `{..} | {"z": .y}`) keeps the presentation of the node it is a copy of.
#[test]
fn test_a_node_read_out_of_a_built_value_keeps_its_presentation_5429() -> Result<()> {
    check(
        D,
        &[
            ("[.b] | [.[0]]", "- # bh\n  p: 1 # cp\n  q: 'two' # cq\n"),
            ("[.b, .c] | [.[]]", "- # bh\n  p: 1 # cp\n  q: 'two' # cq\n- - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
            ("[.b, .c] | [.[1], .[0]]", "- - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n- # bh\n  p: 1 # cp\n  q: 'two' # cq\n"),
            ("[.b, .c] | .[] as $z | [$z]", "- # bh\n  p: 1 # cp\n  q: 'two' # cq\n- - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
            ("[.b, .c] | {\"k\": .[0]}", "k:\n  # bh\n  p: 1 # cp\n  q: 'two' # cq\n"),
            ("[.b, .c] | first(.[])", "# bh\np: 1 # cp\nq: 'two' # cq\n"),
            ("[.b, .c] | [.[] | select(true)]", "- # bh\n  p: 1 # cp\n  q: 'two' # cq\n- - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
            ("{\"x\": .b, \"y\": .c} | [.x, .y]", "- # bh\n  p: 1 # cp\n  q: 'two' # cq\n- - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
            ("{\"x\": .b, \"y\": .c} | {\"z\": .y}", "z:\n  - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
            ("{\"x\": .b, \"y\": .c} | [.[]]", "- # bh\n  p: 1 # cp\n  q: 'two' # cq\n- - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
            ("{\"x\": .b, \"y\": .c} | map_values(.)", "x:\n  # bh\n  p: 1 # cp\n  q: 'two' # cq\ny:\n  - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
            ("[[.c[]]] | [.[0]]", "- - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
        ],
    )
}

/// `to_entries` and `with_entries` of a built sequence or mapping keep each value's presentation, as they do over the document's own nodes.
#[test]
fn test_entries_of_a_built_value_keep_presentation_5429() -> Result<()> {
    check(
        D,
        &[
            ("[.c[]] | to_entries", "- key: 0\n  value: 1 # c0\n- key: 1\n  value: \"two\" # c1\n- key: 2\n  value: 3 # c2\n"),
            ("{\"p\": .b.p, \"q\": .b.q} | to_entries", "- key: p\n  value: 1 # cp\n- key: q\n  value: 'two' # cq\n"),
            ("[.b, .c] | to_entries", "- key: 0\n  value:\n    # bh\n    p: 1 # cp\n    q: 'two' # cq\n- key: 1\n  value:\n    - 1 # c0\n    - \"two\" # c1\n    - 3 # c2\n"),
            ("{\"x\": .b, \"y\": .c} | to_entries", "- key: x\n  value:\n    # bh\n    p: 1 # cp\n    q: 'two' # cq\n- key: y\n  value:\n    - 1 # c0\n    - \"two\" # c1\n    - 3 # c2\n"),
            ("[.c[]] | with_entries(.)", "0: 1 # c0\n1: \"two\" # c1\n2: 3 # c2\n"),
            ("{\"p\": .b.p, \"q\": .b.q} | with_entries(.)", "p: 1 # cp\nq: 'two' # cq\n"),
            ("{\"x\": .b, \"y\": .c} | with_entries(.)", "x:\n  # bh\n  p: 1 # cp\n  q: 'two' # cq\ny:\n  - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n"),
        ],
    )
}

/// Spellings, tags, flow style and anchors through the same stages.
#[test]
fn test_entries_keep_spelling_tags_and_anchors_5429() -> Result<()> {
    check(
        ADV,
        &[
            ("[.base] | select(true)", "- &b\n  x: 1 # bx\n  y: !!str 2 # by\n"),
            ("[.base, .base] | select(true)", "- &b\n  x: 1 # bx\n  y: !!str 2 # by\n- &b\n  x: 1 # bx\n  y: !!str 2 # by\n"),
            (".base as $x | [$x, $x] | select(true)", "- &b\n  x: 1 # bx\n  y: !!str 2 # by\n"),
            ("[.base.x, .base.x] | select(true)", "- 1 # bx\n- 1 # bx\n"),
            ("[.s[]] | select(true)", "- 1\n- 'two'\n- \"3\"\n"),
            ("[.s[]] | to_entries", "- key: 0\n  value: 1\n- key: 1\n  value: 'two'\n- key: 2\n  value: \"3\"\n"),
            ("[.f, .t, .n] | select(true)", "- 1.50 # f\n- True # t\n- ~ # n\n"),
            ("[.f, .t, .n] | to_entries", "- key: 0\n  value: 1.50 # f\n- key: 1\n  value: True # t\n- key: 2\n  value: ~ # n\n"),
            ("{\"f\": .f, \"t\": .t, \"n\": .n} | to_entries", "- key: f\n  value: 1.50 # f\n- key: t\n  value: True # t\n- key: n\n  value: ~ # n\n"),
            ("{\"f\": .f, \"t\": .t, \"n\": .n} | with_entries(.)", "f: 1.50 # f\nt: True # t\nn: ~ # n\n"),
            ("{\"x\": .base.x, \"y\": .base.y} | with_entries(select(.key == \"y\"))", "y: !!str 2 # by\n"),
            ("[.base.x, .base.y] | to_entries | from_entries", "0: 1 # bx\n1: !!str 2 # by\n"),
            ("[.base] | to_entries", "- key: 0\n  value: &b\n    x: 1 # bx\n    y: !!str 2 # by\n"),
        ],
    )
}

/// Stages that kept presentation before this slice, through the streaming route or the replay: pinned so the bridge's handles change none of them.
#[test]
fn test_stages_that_already_kept_presentation_5429() -> Result<()> {
    check(
        D,
        &[
            ("[.a] | .", "- &x !!str hi # ca\n"),
            ("[.a, .b] | .[1]", "# bh\np: 1 # cp\nq: 'two' # cq\n"),
            ("[.b] | .[0]", "# bh\np: 1 # cp\nq: 'two' # cq\n"),
            ("[.c[]] | first(.)", "1\n"),
            (".a as $x | [$x] | .[0]", "hi\n"),
            (
                ".b as $x | [$x] | .",
                "- # bh\n  p: 1 # cp\n  q: 'two' # cq\n",
            ),
            ("[.c[]] | .[]", "1\ntwo\n3\n"),
            ("[.c[]] | .[1:]", "- \"two\" # c1\n- 3 # c2\n"),
            ("[.c[]] | reverse", "- 3 # c2\n- \"two\" # c1\n- 1 # c0\n"),
            ("[.c[]] | map(.)", "- 1 # c0\n- \"two\" # c1\n- 3 # c2\n"),
            (
                ".b | to_entries",
                "- key: p\n  # bh\n  value: 1 # cp\n- key: q\n  value: 'two' # cq\n",
            ),
            (".b | with_entries(.)", "# bh\np: 1 # cp\nq: 'two' # cq\n"),
        ],
    )
}

/// What this slice leaves as it was, each a recorded gap (`docs/compliance/yq/limitations.md`): a
/// scalar the stage copies out of a built value into a new one (yq: `- 1 # c0`, `k: "two" # c1`),
/// a write to a built value (yq: `q: 'two' # cq`, decision 3's boundary), and arithmetic that
/// changes the value (yq: `- 2 # bx`, decision 10).
#[test]
fn test_rows_this_slice_leaves_plain_5429() -> Result<()> {
    check(
        D,
        &[
            ("[.c[]] | [.[]]", "- 1\n- two\n- 3\n"),
            ("[.c[]] | .[] as $z | [$z]", "- 1\n- two\n- 3\n"),
            ("[.c[]] | {\"k\": .[1]}", "k: two\n"),
            ("{\"p\": .b.p, \"q\": .b.q} | del(.p)", "q: two\n"),
            (
                "{\"p\": .b.p, \"q\": .b.q} | sort_keys(.)",
                "p: 1\nq: two\n",
            ),
        ],
    )?;
    check(
        ADV,
        &[(
            "[.base.x, .base.y] | map(. + 1) | select(true)",
            "- 2\n- \"21\"\n",
        )],
    )
}

/// `-o=json` opens no presentation gate and registers nothing with the bridge: it prints what it
/// printed before.
#[test]
fn test_json_output_after_a_stage_is_unchanged_5429() -> Result<()> {
    for (filter, want) in [
        ("[.c[]] | select(true)", "[1,\"two\",3]\n"),
        (
            "{\"p\": .b.p, \"q\": .b.q} | to_entries",
            "[{\"key\":\"p\",\"value\":1},{\"key\":\"q\",\"value\":\"two\"}]\n",
        ),
        (
            "[.b, .c] | [.[]]",
            "[{\"p\":1,\"q\":\"two\"},[1,\"two\",3]]\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, D, JSON)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "`{filter}`");
    }
    Ok(())
}
