//! #9967: a block node that a `*` merge write joins with a flow one turns flow (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "d: {cpu: 1}\nl: [1, 2]\ng:\n  name: a\n  r:\n    m: 1\n  b:\n    - 3\ns:\n  - name: a\n  - name: b\n    cpu: 2\n";

const G: &str = "g:\n  name: a\n  r:\n    m: 1\n  b:\n    - 3\n";
const G_FLOW: &str = "g: {name: a, r: {m: 1}, b: [3], cpu: 1}\n";
const S: &str = "  - name: a\n  - name: b\n    cpu: 2\n";
const S_FLOW: &str = "  - {name: a, cpu: 1}\n  - {name: b, cpu: 1}\n";

/// Runs `filter` on `doc` and expects `want`, which has to read back.
fn check(filter: &str, doc: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    let json = run_yq_stdin(filter, doc, &["-o=json"])?;
    assert_eq!(
        run_yq_stdin(".", want, &["-o=json"])?,
        json,
        "{filter}: read back"
    );
    Ok(())
}

/// Runs each filter on [`DOC`] and expects it with one text replaced.
fn check_edits(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, old, new) in rows {
        assert_eq!(DOC.matches(old).count(), 1, "{filter}");
        check(filter, DOC, &DOC.replacen(old, new, 1))?;
    }
    Ok(())
}

#[test]
fn a_block_mapping_merged_with_a_flow_one_turns_flow_9967() -> Result<()> {
    check_edits(&[
        (".g *= .d", G, G_FLOW),
        (".g *=+ .d", G, G_FLOW),
        (".g = .g * .d", G, G_FLOW),
        (".d as $x | .g *= $x", G, G_FLOW),
        (".s[] *= .d", S, S_FLOW),
        (".d as $x | .s[] *= $x", S, S_FLOW),
        (
            "(.s[] | select(.cpu)) *= .d",
            "  - name: b\n    cpu: 2\n",
            "  - {name: b, cpu: 1}\n",
        ),
        (
            ".g *= {\"r\": .d}",
            "  r:\n    m: 1\n",
            "  r: {m: 1, cpu: 1}\n",
        ),
    ])?;
    let merged = DOC.replacen(G, G_FLOW, 1).replacen("d: {cpu: 1}\n", "", 1);
    check(".g *= .d | del(.d)", DOC, &merged)?;
    check(
        "with(.g; . *= .d)",
        "g:\n  name: a\n  d: {x: 1}\n",
        "g: {name: a, d: {x: 1}, x: 1}\n",
    )
}

#[test]
fn a_block_sequence_replaced_by_a_flow_one_turns_flow_9967() -> Result<()> {
    let old = "  b:\n    - 3\n";
    check_edits(&[
        (".g *= {\"b\": .l}", old, "  b: [1, 2]\n"),
        (".g *=? {\"b\": .l}", old, "  b: [1, 2]\n"),
        (".g *= {\"z\": 1, \"b\": .l}", old, "  b: [1, 2]\n  z: 1\n"),
    ])
}

#[test]
fn a_merge_that_keeps_block_style_9967() -> Result<()> {
    let old = "  b:\n    - 3\n";
    check_edits(&[
        (".g *=n .d", old, "  b:\n    - 3\n  cpu: 1\n"),
        (".g *= {\"cpu\": 1}", old, "  b:\n    - 3\n  cpu: 1\n"),
        (".g *= {\"b\": [1]}", old, "  b:\n    - 1\n"),
        (
            ".g *=+ {\"b\": .l}",
            old,
            "  b:\n    - 3\n    - 1\n    - 2\n",
        ),
        // The second entry of a built mapping is a block one.
        (
            ".g *= {\"z\": 1, \"r\": .d}",
            "    m: 1\n  b:\n    - 3\n",
            "    m: 1\n    cpu: 1\n  b:\n    - 3\n  z: 1\n",
        ),
    ])?;
    // An empty or null target takes the members, not the style, and a tag is a style of its own.
    check(
        ".g *= .d | .h *= .d",
        "d: {cpu: 1}\ng: {}\nh:\n",
        "d: {cpu: 1}\ng:\n  cpu: 1\nh:\n  cpu: 1\n",
    )?;
    check(
        ".g *= .d",
        "d: {cpu: 1}\ng: !foo\n  a: 1\n",
        "d: {cpu: 1}\ng: !foo\n  a: 1\n  cpu: 1\n",
    )
}

#[test]
fn a_node_turned_flow_keeps_its_comments_and_texts_9967() -> Result<()> {
    check(
        ".g *= .d",
        "d: {cpu: 1} # dc\ng: # gc\n  # h\n  name: a # n\n  # h2\n  b: 1\nz: 1\n",
        "d: {cpu: 1} # dc\ng: {\n  # h\n  name: a, # n\n  # h2\n  b: 1, cpu: 1} # dc\nz: 1 # gc\n",
    )?;
    check(
        ".g *= .d",
        "d:\n  # dh\n  b: [1, 2]\n  # rh\n  r: {z: 1} # rc\ng:\n  # gh\n  b:\n    - 3\n  r: # gr\n    y: 2\n  c: 1\n",
        "d:\n  # dh\n  b: [1, 2]\n  # rh\n  r: {z: 1} # rc\ng:\n  # dh\n  b: [1, 2]\n  # rh\n  r: {y: 2, z: 1} # rc\n  c: 1 # gr\n",
    )?;
    check(
        ".s[] *= .d",
        "d: {cpu: 1}\ns:\n  # h\n  - name: a # n\n  # h2\n  - b: 1\nz: 1\n",
        "d: {cpu: 1}\ns:\n  # h\n  - {name: a, # n\n    cpu: 1}\n  # h2\n  - {b: 1, cpu: 1}\nz: 1\n",
    )?;
    check(
        ".g *= .d",
        "d: {l: 2}\ng:\n  m: |\n    a\n    b\n  t:\n    - q: 1\n      r: 2\n    - - x\n",
        "d: {l: 2}\ng: {m: \"a\\nb\\n\", t: [{q: 1, r: 2}, [x]], l: 2}\n",
    )
}

#[test]
fn a_node_turned_flow_keeps_its_anchors_9967() -> Result<()> {
    check(
        ".g *= .d",
        "d: {l: 2}\nq: &q 1\ng:\n  m: *q\n",
        "d: {l: 2}\nq: &q 1\ng: {m: *q, l: 2}\n",
    )?;
    // yq drops `&g` here and leaves `h: *g` without its anchor, which it cannot read back.
    check(
        ".g *= .d",
        "d: {cpu: 1}\ng: &g\n  a: 1\nh: *g\n",
        "d: {cpu: 1}\ng: &g {a: 1, cpu: 1}\nh: *g\n",
    )
}

/// yq turns these nodes flow. Where the comment is on a key's line it writes `{r:, # K` with the
/// value on the next line, which it mostly cannot read back, so the block node stays.
#[test]
fn a_node_that_would_lose_a_comment_stays_block_9967() -> Result<()> {
    check(
        ".g *= .d",
        "d: {cpu: 1}\ng:\n  r: # K\n    m: 1\n  l: # L\n    - 1\n",
        "d: {cpu: 1}\ng:\n  r: # K\n    m: 1\n  l: # L\n    - 1\n  cpu: 1\n",
    )?;
    // Each target on its own: the second item has no comment to lose.
    check(
        ".s[] *= .d",
        "d: {cpu: 1}\ns:\n  - r: # K\n      m: 1\n  - r:\n      m: 1\n",
        "d: {cpu: 1}\ns:\n  - r: # K\n      m: 1\n    cpu: 1\n  - {r: {m: 1}, cpu: 1}\n",
    )?;
    check(
        ".g *= .d",
        "d: {cpu: 1}\ng:\n  l:\n    - r: # K\n        m: 1\n",
        "d: {cpu: 1}\ng:\n  l:\n    - r: # K\n        m: 1\n  cpu: 1\n",
    )?;
    // Nothing below the mapping that stays block turns flow either.
    check(
        ".g *= .d",
        "d: {r: {q: 1}, l: [2]}\ng:\n  r: # K\n    m: 1\n  l:\n    - 1\n",
        "d: {r: {q: 1}, l: [2]}\ng:\n  r: # K\n    m: 1\n    q: 1\n  l:\n    - 2\n",
    )?;
    check(
        ".g *= .d",
        "d: {cpu: 1}\ng:\n  r: # K\n  q: 1\n",
        "d: {cpu: 1}\ng:\n  r: # K\n  q: 1\n  cpu: 1\n",
    )?;
    // A foot comment, and lines between a key and its value.
    check(
        ".g *= .d",
        "d: {cpu: 1}\ng:\n  l:\n    - 1\n    # F\n\n    - 2\n",
        "d: {cpu: 1}\ng:\n  l:\n    - 1\n    # F\n\n    - 2\n  cpu: 1\n",
    )?;
    check(
        ".g *= .d",
        "d: {cpu: 1}\ng:\n  r:\n    # V\n    1\n",
        "d: {cpu: 1}\ng:\n  r: 1\n  # V\n  cpu: 1\n",
    )
}
