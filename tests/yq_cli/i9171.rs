//! #9171 (part 1): scalars copied out of a built sequence or mapping into a new sequence, mapping,
//! binding, concatenation, `unique`, `flatten`/`flatten(n)` or `map_values(.)` keep their tags,
//! comments, anchors, quoting and spellings. Every output is captured from yq v4.53.3 and read
//! back by it.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o", "json", "-I0"];
const D: &str = "# head\na: &x !!str hi # ca\nb:\n  # bh\n  p: 1 # cp\n  q: 'two' # cq\nc:\n  - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n";
const DUP: &str =
    "a:\n  - 1 # first\n  - \"two\" # s1\n  - 1 # second\n  - 2 # two\n  - \"two\" # s2\n";
const ADV: &str = "f: 1.50 # f\nt: True # t\nn: ~ # n\ne:\n";
const ANCHOR: &str = "a: &x !!str hi # ca\nb: *x\n";

fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "`{filter}`");
        let (json, code) = run_yq_stdin(".", want, JSON)?;
        assert_eq!(code, 0, "`{filter}`'s output reads back: {json}");
    }
    Ok(())
}

/// Scalars copied out of a built sequence or mapping into a new sequence, mapping, binding or
/// concatenation keep their handles across the re-index bridge.
#[test]
fn test_scalars_copied_from_built_collections_keep_presentation_9171() -> Result<()> {
    let c3 = "- 1 # c0\n- \"two\" # c1\n- 3 # c2\n";
    let c4 = format!("{c3}- 1 # c0\n");
    check(
        D,
        &[
            ("[.c[]] | [.[]]", c3),
            ("[.c[]] | [.[0], .[2]]", "- 1 # c0\n- 3 # c2\n"),
            ("[.c[]] | [.[0], 99, .[2]]", "- 1 # c0\n- 99\n- 3 # c2\n"),
            ("[.c[]] | {\"k\": .[1]}", "k: \"two\" # c1\n"),
            ("[.c[]] | .[] as $z | [$z]", c3),
            (
                "[.c[]] | .[] as $z | {\"k\": $z}",
                "k: 1 # c0\nk: \"two\" # c1\nk: 3 # c2\n",
            ),
            (
                "[.a] | . + [.[0]]",
                "- &x !!str hi # ca\n- &x !!str hi # ca\n",
            ),
            ("[.c[]] | . + [.[0]]", &c4),
            ("[.c[]] | [.[]] | [.[]]", c3),
            (
                "[.c[]] | [.[] | select(. != 3)]",
                "- 1 # c0\n- \"two\" # c1\n",
            ),
            (
                "{\"k\": .b.p, \"m\": .b.q} | [.k, .m]",
                "- 1 # cp\n- 'two' # cq\n",
            ),
            (
                "{\"k\": .b.p, \"m\": .b.q} | {\"x\": .m, \"y\": .k}",
                "x: 'two' # cq\ny: 1 # cp\n",
            ),
            (
                "{\"k\": .b.p, \"m\": .b.q} | .[] as $z | [$z]",
                "- 1 # cp\n- 'two' # cq\n",
            ),
            // Plain built array evaluated while an outer bridged document is registered.
            ("[.c[]] | (select(true) | [1, 2] | [.[]])", "- 1\n- 2\n"),
        ],
    )
}

/// `unique`, `flatten`/`flatten(n)` and `map_values(.)`/`map_values(select(..))` over built
/// collections preserve each kept element's presentation without misattributing duplicates.
#[test]
fn test_unique_flatten_and_map_values_over_built_collections_9171() -> Result<()> {
    let c3 = "- 1 # c0\n- \"two\" # c1\n- 3 # c2\n";
    let plain_then_c3 = format!("- 1\n- 2\n{c3}");
    let map_pq = "k: 1 # cp\nm: 'two' # cq\n";
    check(
        D,
        &[
            ("[.c[]] | unique", c3),
            ("[.c[]] | flatten", c3),
            ("[[.c[]]] | flatten", c3),
            ("[[.c[]]] | flatten(1)", c3),
            (
                "[[[.c[]]]] | flatten(1)",
                "- - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n",
            ),
            ("[.c[]] | flatten(0)", c3),
            ("[[1, 2], [.c[]]] | flatten(1)", &plain_then_c3),
            ("[[1, 2], [.c[]]] | flatten", &plain_then_c3),
            ("{\"k\": .b.p, \"m\": .b.q} | map_values(.)", map_pq),
            (
                "{\"k\": .b.p, \"m\": .b.q} | map_values(select(. == 1))",
                map_pq,
            ),
            (
                "{\"x\": [.c[]]} | map_values(.)",
                "x:\n  - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\n",
            ),
            ("[.c[]] | map_values(.)", c3),
            ("[.c[]] | map_values(select(. == 1))", c3),
        ],
    )?;
    check(
        DUP,
        &[(
            "[.a[]] | unique",
            "- 1 # first\n- \"two\" # s1\n- 2 # two\n",
        )],
    )
}

/// Spelled scalars (`1.50`, `True`, `~`, empty), anchors/aliases, conservative arithmetic, and
/// `-o=json` output.
#[test]
fn test_spelled_scalars_anchors_and_soundness_9171() -> Result<()> {
    let adv_seq = "- 1.50 # f\n- True # t\n- ~ # n\n-\n";
    check(
        ADV,
        &[
            ("[.f, .t, .n, .e] | [.[]]", adv_seq),
            ("[.f, .t, .n, .e] | unique", adv_seq),
            ("[.f, .t, .n, .e] | flatten", adv_seq),
            (
                "{\"f\": .f, \"t\": .t, \"n\": .n, \"e\": .e} | map_values(.)",
                "f: 1.50 # f\nt: True # t\nn: ~ # n\ne:\n",
            ),
        ],
    )?;
    check(
        ANCHOR,
        &[
            ("[.a, .b] | [.[]]", "- &x !!str hi # ca\n- *x\n"),
            (
                "{\"k\": .a, \"m\": .b} | map_values(.)",
                "k: &x !!str hi # ca\nm: *x\n",
            ),
        ],
    )?;
    // Arithmetic over a bridged scalar stays conservative so changed values or `!!binary`/`!!merge`
    // tags are never misattributed.
    check(D, &[("[.c[]] | [.[0] + 1]", "- 2\n")])?;
    check(
        "bn: !!binary aGk= # bn\n",
        &[("[.bn] | [.[0] + \"\"]", "- aGk=\n")],
    )?;
    let (stdout, code) = run_yq_stdin("[.c[]] | [.[]]", D, JSON)?;
    assert_eq!((stdout.as_str(), code), ("[1,\"two\",3]\n", 0));
    Ok(())
}
