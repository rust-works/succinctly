//! #9171 (parts 1-3): scalars copied out of a built sequence or mapping keep their tags,
//! comments, anchors, quoting and spellings (part 1), `with_entries` with `sort_keys`/`del` plus
//! static writes and `sort_keys(.)`/`sort_keys(..)` after built mappings keep entry presentation
//! (part 2), and static writes plus `sort_keys(..)` after built sequences do the same (part 3).
//! Every output is captured from yq v4.53.3 and read back by it.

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

/// `with_entries` combined with `sort_keys` or `del` keeps key tags, quotes, comments, and value
/// presentation without misattributing duplicate keys or dangling aliases (#9171 part 2).
#[test]
fn test_with_entries_and_sort_keys_or_del_9171() -> Result<()> {
    check(
        "!!int \"1\": b\n",
        &[
            ("with_entries(.) | sort_keys(.)", "!!int \"1\": b\n"),
            ("sort_keys(.) | with_entries(.)", "!!int \"1\": b\n"),
        ],
    )?;
    check(
        "b: \"1\"\na: 'x' # c\n",
        &[
            ("with_entries(.) | sort_keys(.)", "a: 'x' # c\nb: \"1\"\n"),
            ("sort_keys(.) | with_entries(.)", "a: 'x' # c\nb: \"1\"\n"),
            ("with_entries(.) | del(.b)", "a: 'x' # c\n"),
        ],
    )?;
    check(
        "c: 3 # cc\nb: \"1\" # cb\na: 'x' # ca\n",
        &[
            (
                "with_entries(select(.key != \"b\")) | sort_keys(.)",
                "a: 'x' # ca\nc: 3 # cc\n",
            ),
            (
                "sort_keys(.) | with_entries(select(.key != \"b\"))",
                "a: 'x' # ca\nc: 3 # cc\n",
            ),
        ],
    )?;
    check(
        "b: # kb\n  x: 1 # cx\na: 2 # ca\n",
        &[
            (
                "with_entries(.) | sort_keys(.)",
                "a: 2 # ca\nb: # kb\n  x: 1 # cx\n",
            ),
            (
                "sort_keys(.) | with_entries(.)",
                "a: 2 # ca\nb: # kb\n  x: 1 # cx\n",
            ),
        ],
    )?;
    check(
        "b:\n  z: \"1\" # cz\n  y: 'x' # cy\na: 2 # ca\n",
        &[(
            "with_entries(.) | sort_keys(..)",
            "a: 2 # ca\nb:\n  y: 'x' # cy\n  z: \"1\" # cz\n",
        )],
    )?;
    check(
        "b: \"1\" # cb\na: 'x' # ca\n",
        &[(
            "with_entries(.key = \"a\" + .key) | sort_keys(.)",
            "aa: 'x' # ca\nab: \"1\" # cb\n",
        )],
    )?;
    // Non-mapping and `-o=json` stay intact.
    check(
        "- a\n- b\n",
        &[("with_entries(.) | sort_keys(.)", "0: a\n1: b\n")],
    )?;
    let (stdout, code) = run_yq_stdin("with_entries(.) | sort_keys(.)", "b: 1\na: 2\n", JSON)?;
    assert_eq!((stdout.as_str(), code), ("{\"a\":2,\"b\":1}\n", 0));
    Ok(())
}

/// Writes and key reorders after a built mapping keep untouched entries' presentation and update
/// modified entries following yq's rules (#9171 part 2).
#[test]
fn test_built_mapping_writes_and_sort_keys_9171() -> Result<()> {
    let pq = "p: 1 # cp\nq: 'two' # cq\n";
    let ba = "a: 'x' # ca\nb: \"1\" # cb\n";
    check(
        pq,
        &[
            ("{\"p\": .p, \"q\": .q} | del(.p)", "q: 'two' # cq\n"),
            (
                "{\"p\": .p, \"q\": .q} | .p = 9",
                "p: 9 # cp\nq: 'two' # cq\n",
            ),
            (
                "{\"p\": .p, \"q\": .q} | .r = 3",
                "p: 1 # cp\nq: 'two' # cq\nr: 3\n",
            ),
            ("{\"p\": .p, \"q\": .q} | del(.p, .q)", "{}\n"),
            (
                "{\"p\": .p, \"q\": .q} | .p |= . + 1",
                "p: 2 # cp\nq: 'two' # cq\n",
            ),
        ],
    )?;
    check(
        "n: 1 # cn\nq: 'two' # cq\n",
        &[(
            "{\"n\": .n, \"q\": .q} | .n += 1",
            "n: 2 # cn\nq: 'two' # cq\n",
        )],
    )?;
    check(
        ba,
        &[
            (
                "{\"b\": .b, \"a\": .a} | sort_keys(.)",
                "a: 'x' # ca\nb: \"1\" # cb\n",
            ),
            (
                "{\"b\": .b, \"a\": .a} | del(.b) | sort_keys(.)",
                "a: 'x' # ca\n",
            ),
            ("{\"a\": .a} | .b = 1", "a: 'x' # ca\nb: 1\n"),
        ],
    )?;
    check(
        "a: {z: 1, y: 2}\nb: \"3\" # cb\n",
        &[(
            "{\"a\": .a, \"b\": .b} | sort_keys(..)",
            "a: {y: 2, z: 1}\nb: \"3\" # cb\n",
        )],
    )?;
    check(
        "l:\n  - z: 1 # cz\n    y: 2 # cy\n",
        &[(
            "{\"l\": .l} | sort_keys(..)",
            "l:\n  - y: 2 # cy\n    z: 1 # cz\n",
        )],
    )?;
    check(
        "b: \"1\" # cb\n",
        &[("{\"a\": {\"b\": .b}} | del(.a.b)", "a: {}\n")],
    )?;
    // Rebuilding drops outer alias identity cleanly; soundness drops the mismatched `*a`.
    check(
        "p: &a 1 # cp\nq: *a\n",
        &[
            ("{\"p\": .p, \"q\": .q} | .p = 9", "p: &a 9 # cp\nq: 1\n"),
            ("{\"p\": .p, \"q\": .q} | del(.p)", "q: 1\n"),
        ],
    )?;
    // Duplicate-key `sort_keys(.)` declines replay in YAML mode and stays readable (ADR-0027 P4).
    let (yaml, code) = run_yq_stdin(
        "sort_keys(.) | with_entries(.)",
        "b: 1\n\"b\": 2 # dup\na: 3\n",
        &[],
    )?;
    assert_eq!(code, 0);
    let (readback, code) = run_yq_stdin(".", &yaml, JSON)?;
    assert_eq!(
        (readback.as_str(), code),
        ("{\"a\":3,\"b\":1,\"b\":2}\n", 0)
    );
    Ok(())
}

/// Static writes, root `. += [...]`, and `sort_keys(..)` after built sequences (including
/// iterated operands and nested built collections) keep untouched elements' presentation
/// (#9171 part 3).
#[test]
fn test_built_sequence_writes_and_sort_keys_9171() -> Result<()> {
    let doc = "# head\na:\n  - 1 # a0\n  - \"two\" # a1\n  - 3 # a2\nb:\n  # bh\n  p: 1 # cp\n  q: 'two' # cq\nm:\n  z: \"1\" # cz\n  y: 'x' # cy\ns:\n  - 10 # s0\n  - 20 # s1\n";
    let tail = "- \"two\" # a1\n- 3 # a2\n";
    check(
        doc,
        &[
            ("[.a[0], .a[1], .a[2]] | del(.[0])", tail),
            ("[.a[0], .a[1], .a[2]] | del(.[0, 2])", "- \"two\" # a1\n"),
            ("[.a[0], .a[1], .a[2]] | del(.[0], .[1])", "- 3 # a2\n"),
            ("[.a[0], .a[1], .a[2]] | del(.[-2])", "- 1 # a0\n- 3 # a2\n"),
            ("[.a[0], .a[1]] | .[0] = 9", "- 9 # a0\n- \"two\" # a1\n"),
            (
                "[.a[0], .a[1]] | .[1] = \"new\"",
                "- 1 # a0\n- \"new\" # a1\n",
            ),
            ("[.a[0], .a[1]] | .[1] = 9", "- 1 # a0\n- 9 # a1\n"),
            ("[.a[0], .a[1]] | .[0] += 1", "- 2 # a0\n- \"two\" # a1\n"),
            (
                "[.a[0], .a[1]] | .[0] |= . + 1",
                "- 2 # a0\n- \"two\" # a1\n",
            ),
            (
                "[.a[0], .a[1]] | .[2] = 5",
                "- 1 # a0\n- \"two\" # a1\n- 5\n",
            ),
            ("[.a[0], .a[1]] | .[-1] = 9", "- 1 # a0\n- 9 # a1\n"),
            (
                "[.a[0], .a[1], .a[2]] | del(.[0]) | .[0] = \"next\"",
                "- \"next\" # a1\n- 3 # a2\n",
            ),
            (
                "[.b, .a[1]] | .[0].p = 9",
                "- # bh\n  p: 9 # cp\n  q: 'two' # cq\n- \"two\" # a1\n",
            ),
            (
                "[.b, .a[1]] | del(.[0].p)",
                "- q: 'two' # cq\n- \"two\" # a1\n",
            ),
            (
                "[.s, .m] | .[0][0] = 99",
                "- - 99 # s0\n  - 20 # s1\n- z: \"1\" # cz\n  y: 'x' # cy\n",
            ),
            (
                "{\"k\": [.a[0], .a[1]]} | .k[0] = 9",
                "k:\n  - 9 # a0\n  - \"two\" # a1\n",
            ),
            (
                "[.m, .a[1]] | sort_keys(..)",
                "- y: 'x' # cy\n  z: \"1\" # cz\n- \"two\" # a1\n",
            ),
            (
                "[{\"b\": .b.q, \"a\": .b.p}] | sort_keys(..)",
                "- a: 1 # cp\n  b: 'two' # cq\n",
            ),
            (
                "[{\"b\": .b.q, \"a\": .b.p}] | .[0].a = 9",
                "- b: 'two' # cq\n  a: 9 # cp\n",
            ),
            ("[.a[]] | del(.[0])", tail),
            ("[.a[]] | .[0] = 9", "- 9 # a0\n- \"two\" # a1\n- 3 # a2\n"),
            // Key head comment `# bh` belongs to key `p`, not the extracted value.
            ("[.b[]] | .[0] = 9", "- 9 # cp\n- 'two' # cq\n"),
            ("[.b[]] | del(.[0])", "- 'two' # cq\n"),
            (
                "[.a[0], .a[1]] | . += [5]",
                "- 1 # a0\n- \"two\" # a1\n- 5\n",
            ),
        ],
    )?;
    check(
        ADV,
        &[("[.n, .t, .f] | del(.[0])", "- True # t\n- 1.50 # f\n")],
    )?;
    // Anchor soundness (ADR-0018 rule 4(a)): never emit a dangling or mismatched `*x`.
    check(
        "c: &x !!str hi # ca\nd: *x\n",
        &[
            ("[.c, .d] | .[0] = \"z\"", "- &x !!str z # ca\n- !!str hi\n"),
            ("[.c, .d] | del(.[0])", "- !!str hi\n"),
        ],
    )?;
    // Duplicate-key mapping iteration declines replay cleanly and stays readable.
    let (yaml, code) = run_yq_stdin(
        "[.dup[]] | del(.[0])",
        "dup:\n  a: 1 # d1\n  a: 2 # d2\n  b: 3 # d3\n",
        &[],
    )?;
    assert_eq!(code, 0);
    let (readback, code) = run_yq_stdin(".", &yaml, JSON)?;
    assert_eq!((readback.as_str(), code), ("[3]\n", 0));
    let (stdout, code) = run_yq_stdin("[.a[]] | del(.[0])", doc, JSON)?;
    assert_eq!((stdout.as_str(), code), ("[\"two\",3]\n", 0));
    Ok(())
}
