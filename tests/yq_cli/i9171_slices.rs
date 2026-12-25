//! #9171 (part 4): slice presentation across slice-into-construction, slice-after-slice,
//! held slices of built sequences, and sequence concatenation with slices.
//! Outputs are captured live from yq v4.53.3 and verified to read back under `-o=json` (with
//! recorded divergences for dangling aliases and `!!null []` noted inline).

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o", "json", "-I0"];
const SEQ: &str =
    "a:\n  - 1 # one\n  - \"two\" # two\n  - !!str three\n  - &f four # four\n  - 5\n";
const SEQ2: &str =
    "a:\n  - 1 # one\n  - \"two\" # two\n  - !!str three\nb:\n  - \"x\" # ex\n  - !!str y # why\n";
const FLOW: &str = "a: [1, \"two\", !!str three, 4] # flow\nb: [\"x\", 'y'] # fb\n";
const NESTED: &str = "a:\n  - 1 # a0\n  - {k: \"v\"} # a1\n  - # a2h\n    p: 1 # cp\n    q: 'two' # cq\n  - [10, \"20\"] # a3\n";
const ANCHORS: &str = "a:\n  - &x \"one\" # a0\n  - *x\n  - &y !!str three # a2\n  - *y\n";
const SPELLING: &str = "a:\n  - 1.50 # f\n  - True # t\n  - ~ # n\n  - 0x10 # hex\n  - \n";

fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "`{filter}`");
        let (json, code) = run_yq_stdin(".", want, JSON)?;
        assert_eq!(code, 0, "`{filter}`'s output reads back: {json}");
    }
    Ok(())
}

/// Elements read out of a slice into a construction or binding keep handles across both bridges.
#[test]
fn test_slice_into_construction_keeps_presentation_9171() -> Result<()> {
    let two = "- \"two\" # two\n";
    let two_three = "- \"two\" # two\n- !!str three\n";
    let tail4 = "- \"two\" # two\n- !!str three\n- &f four # four\n- 5\n";
    let nested_tail =
        "- {k: \"v\"} # a1\n- # a2h\n  p: 1 # cp\n  q: 'two' # cq\n- [10, \"20\"] # a3\n";
    check(
        SEQ,
        &[
            (".a[1:] | [.[0]]", two),
            (".a[1:3] | [.[]]", two_three),
            (".a[1:] | [.[0], .[1]]", two_three),
            (".a[1:] | {\"k\": .[0]}", "k: \"two\" # two\n"),
            (
                ".a[1:] | {\"k\": .[0], \"m\": .[2]}",
                "k: \"two\" # two\nm: &f four # four\n",
            ),
            ("1 as $i | .a[$i:] | [.[0]]", two),
            (".a[1:] | .[] as $x | [$x]", tail4),
            (".a[1:] | . as $s | [$s[0]]", two),
            (".a[10:] | [.[0]]", "- null\n"),
            (".a[1:1] | [.[]]", "[]\n"),
        ],
    )?;
    check(
        NESTED,
        &[
            (".a[1:] | [.[0]]", "- {k: \"v\"} # a1\n"),
            (".a[1:] | [.[0], .[1], .[2]]", nested_tail),
            (".a[1:] | {\"k\": .[0]}", "k: {k: \"v\"} # a1\n"),
        ],
    )
}

/// Further literal/computed slices after a stage that reads a slice keep element handles.
#[test]
fn test_further_slice_after_slice_stage_keeps_presentation_9171() -> Result<()> {
    let tail3 = "- !!str three\n- &f four # four\n- 5\n";
    let tail4 = "- \"two\" # two\n- !!str three\n- &f four # four\n- 5\n";
    let nested2 = "- # a2h\n  p: 1 # cp\n  q: 'two' # cq\n- [10, \"20\"] # a3\n";
    check(
        SEQ,
        &[
            (".a[1:] | length as $n | .[1:]", tail3),
            (".a[1:] | length as $n | .[1:$n]", tail3),
            (".a[1:] | . as $s | .[1:]", tail3),
            (".a[1:] | select(length > 1) | .[1:]", tail3),
            (".a[1:] | select(true) | .[0:]", tail4),
            (".a[1:] | 1 as $i | .[$i:]", tail3),
            (".a[1:] | length as $n | .[1:2]", "- !!str three\n"),
            (".a[1:] | length as $n | .[-2:]", "- &f four # four\n- 5\n"),
            (".a[1:] | length as $n | .[10:]", "[]\n"),
        ],
    )?;
    let flow_tail = "- \"two\"\n- !!str three\n- 4\n";
    let flow_all = "- 1\n- \"two\"\n- !!str three\n- 4\n";
    check(
        FLOW,
        &[
            (".a[1:] | length as $n | .[0:]", flow_tail),
            (".a | map(.) | .[0:]", flow_all),
        ],
    )?;
    check(
        "a: [1, 2] # flow\n",
        &[
            ("[.a] | .[0] | .[0:]", "- 1\n- 2\n"),
            ("[.a] as $b | $b[0][0:]", "- 1\n- 2\n"),
            ("[.a] as $b | ($b[0][0:] | to_yaml)", "- 1\n- 2\n\n"),
        ],
    )?;
    check(
        "a: [1, 2] # flow\nb: x\nc: y\n",
        &[(
            ".b = (.a | to_yaml) | .c = (.a[0:] | to_yaml)",
            "a: [1, 2] # flow\nb: |\n  [1, 2] # flow\nc: |\n  - 1\n  - 2\n",
        )],
    )?;
    check(NESTED, &[(".a[1:] | length as $n | .[1:]", nested2)])
}

/// Slices of built sequences held by a construction keep handles when read back.
#[test]
fn test_slice_of_built_sequence_read_back_keeps_presentation_9171() -> Result<()> {
    let tail4 = "- \"two\" # two\n- !!str three\n- &f four # four\n- 5\n";
    let tail3 = "- !!str three\n- &f four # four\n- 5\n";
    let nested_tail =
        "- {k: \"v\"} # a1\n- # a2h\n  p: 1 # cp\n  q: 'two' # cq\n- [10, \"20\"] # a3\n";
    check(
        SEQ,
        &[
            ("[.a[]] as $b | [$b[1:]] | .[0]", tail4),
            ("[.a[]] | .[1:] | [.[0]]", "- \"two\" # two\n"),
            ("[.a[]] as $b | [$b[1:]] | .[0][0]", "two\n"),
            ("[.a[]] as $b | [$b[1:]] | .[0][1:]", tail3),
            ("[.a[]] as $b | [$b[1:]] | select(true) | .[0]", tail4),
            ("[.a[]] as $b | {\"s\": $b[1:]} | .s", tail4),
            ("[.a[]] as $b | 1 as $i | [$b[$i:]] | .[0]", tail4),
            ("[.a[]] as $b | $b[1:] | [.[0]]", "- \"two\" # two\n"),
        ],
    )?;
    check(
        NESTED,
        &[
            ("[.a[]] as $b | [$b[1:]] | .[0]", nested_tail),
            ("[.a[]] | .[1:] | [.[0]]", "- {k: \"v\"} # a1\n"),
        ],
    )
}

/// Concatenating a slice and a document sequence in either order keeps both sides' handles.
#[test]
fn test_sequence_added_to_slice_keeps_both_sides_presentation_9171() -> Result<()> {
    let ab = "- \"two\" # two\n- !!str three\n- \"x\" # ex\n- !!str y # why\n";
    let ba = "- \"x\" # ex\n- !!str y # why\n- \"two\" # two\n- !!str three\n";
    let a_tail = "- \"two\" # two\n- !!str three\n";
    let ab1 = "- !!str three\n- \"x\" # ex\n- !!str y # why\n";
    let ba1 = "- !!str y # why\n- \"two\" # two\n- !!str three\n";
    let wrapped = "- - \"two\" # two\n  - !!str three\n  - \"x\" # ex\n  - !!str y # why\n";
    let ab_b1 = "- \"two\" # two\n- !!str three\n- !!str y # why\n";
    let a_plain = "- \"two\" # two\n- !!str three\n- plain\n";
    let ab_pick = "- \"two\" # two\n- \"x\" # ex\n";
    check(
        SEQ2,
        &[
            (".a[1:] + .b", ab),
            ("(.a[1:] + .b) | .[1:]", ab1),
            (".b + .a[1:]", ba),
            ("(.b + .a[1:]) | .[1:]", ba1),
            ("(.a[1:] + .b) as $x | [$x]", wrapped),
            ("1 as $i | .a[$i:] + .b", ab),
            ("1 as $i | .b + .a[$i:]", ba),
            (".a[1:] + .b[1:]", ab_b1),
            (".a[1:] + []", a_tail),
            ("[] + .a[1:]", a_tail),
            (".a[1:] + null", a_tail),
            ("null + .a[1:]", a_tail),
            (".a[1:] + [\"plain\"]", a_plain),
            ("(.a[1:] + .b) | [.[0], .[2]]", ab_pick),
        ],
    )?;
    let flow_ab = "- \"two\"\n- !!str three\n- 4\n- \"x\"\n- 'y'\n";
    let flow_ba1 = "- 'y'\n- \"two\"\n- !!str three\n- 4\n";
    check(
        FLOW,
        &[
            (".a[1:] + .b", flow_ab),
            ("(.b + .a[1:]) | .[1:]", flow_ba1),
            ("(.a[1:] + .b) | [.[0], .[3]]", "- \"two\"\n- \"x\"\n"),
        ],
    )
}

/// Spellings, in-scope anchors/aliases, dangling-alias soundness, non-array slices, and `-o=json`.
#[test]
fn test_slice_presentation_spellings_anchors_and_soundness_9171() -> Result<()> {
    let tail4 = "- True # t\n- ~ # n\n- 0x10 # hex\n-\n";
    let sp3 = "- ~ # n\n- 0x10 # hex\n-\n";
    let y_pair = "- &y !!str three # a2\n- *y\n";
    check(
        SPELLING,
        &[
            (".a[1:] | [.[0], .[1], .[2], .[3]]", tail4),
            (".a[1:] | length as $n | .[1:]", sp3),
            ("[.a[]] as $b | [$b[1:]] | .[0]", tail4),
        ],
    )?;
    check(
        ANCHORS,
        &[
            (".a[1:] | [.[1], .[2]]", y_pair),
            (".a[1:] | length as $n | .[1:]", y_pair),
            ("[.a[]] as $b | [$b[2:]] | .[0]", y_pair),
        ],
    )?;
    let (yaml, code) = run_yq_stdin(".a[1:] | [.[0]]", ANCHORS, &[])?;
    assert_eq!(code, 0);
    assert!(!yaml.contains("*x"), "dangling alias leaked: {yaml:?}");
    let (readback, code) = run_yq_stdin(".", &yaml, JSON)?;
    assert_eq!((readback.as_str(), code), ("[\"one\"]\n", 0));

    let non_arr = "s: \"abcd\" # str\no:\n  x: 1 # ox\n  y: \"two\" # oy\nn: ~ # nil\n";
    check(
        non_arr,
        &[
            (".s[1:] | length as $n | .[1:]", "cd\n"),
            (".s[1:] | [.[0]]", "[]\n"),
            // Recorded divergence (`docs/compliance/yq/limitations.md`): yq v4.53.3 prints
            // `!!null []\n` while succinctly prints `[]\n`.
            (".n[1:] | length as $n | .[1:]", "[]\n"),
        ],
    )?;
    // `!!null`-tagged sequence operand of `+` and sink-bridge error propagation.
    // `stamped_add_array_cursor` declines `!!null` containers and falls back to `to_owned_cursor`,
    // which currently reads a copied `!!null [1, 2]` as `[1, 2]` (`limitations.md`, #3563),
    // whereas yq v4.53.3 drops it to `null` (`- "x" # ex\n`).
    check(
        "a: !!null [1, 2]\nb:\n  - \"x\" # ex\n",
        &[(".b[0:] + .a", "- \"x\" # ex\n- 1\n- 2\n")],
    )?;
    let (stdout, code) = run_yq_stdin("1 as $i | .a[$i:] | [.[0], error(\"boom\")]", SEQ, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    let (stdout, code) = run_yq_stdin(".a[1:] + .b", SEQ2, JSON)?;
    assert_eq!(
        (stdout.as_str(), code),
        ("[\"two\",\"three\",\"x\",\"y\"]\n", 0)
    );
    Ok(())
}
