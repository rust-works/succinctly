//! #2651: a mapping built on the right of `=` keeps what its nodes carry (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const ALIAS: &str = "a: \"1\"\nb: &anc [1, 2] # bc\nc: *anc # cc\nd: \"s\" # dc\n";
const PLAIN: &str = "d: \"s\" # dc\nm: {x: 1, y: {z: \"w\"}} # mc\nt: !!str 5\n";
const TARGETS: &str = "d: \"s\" # dc\ng:\n  # gh\n  k: old # oc\nh: {} # ec\n";

/// Runs each filter on `doc` and compares the output, which has to read back.
fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter}");
        assert_eq!(run_yq_stdin(".", &out, &["-o=json"])?.1, 0, "{filter}");
    }
    Ok(())
}

/// The output that a filter adds after `doc`, for the rows yq prints alike.
fn check_added(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, added) in rows {
        check(doc, &[(filter, &format!("{doc}{added}"))])?;
    }
    Ok(())
}

#[test]
fn an_alias_in_a_built_mapping_keeps_its_comment_2651() -> Result<()> {
    check_added(
        ALIAS,
        &[
            (".c as $x | .e = {\"k\": $x}", "e:\n  k: *anc # cc\n"),
            (
                ".e = {\"k\": .c, \"l\": [.c]}",
                "e:\n  k: *anc # cc\n  l:\n    - *anc # cc\n",
            ),
            (".c as $x | .e += {\"k\": $x}", "e:\n  k: *anc # cc\n"),
            (".c as $x | .e += [$x]", "e:\n  - *anc # cc\n"),
            (
                ".e = [{\"k\": .c}, .d]",
                "e:\n  - k: *anc # cc\n  - \"s\" # dc\n",
            ),
            (".e = {\"k\": .c} | .z = 1", "e:\n  k: *anc # cc\nz: 1\n"),
            (
                "(.e, .n) = {\"k\": .c}",
                "e:\n  k: *anc # cc\nn:\n  k: *anc # cc\n",
            ),
            (
                ".e = {\"k\": .d} | .e.l = .c",
                "e:\n  k: \"s\" # dc\n  l: *anc # cc\n",
            ),
        ],
    )
}

/// Rule 4(a): yq writes `k: *anc` above `&anc`, and declares `&anc` a second time.
#[test]
fn a_built_mapping_declares_no_anchor_and_leaves_no_dangling_alias_2651() -> Result<()> {
    check(
        ALIAS,
        &[(
            ".c as $x | .a = {\"k\": $x}",
            "a:\n  k: [1, 2] # cc\nb: &anc [1, 2] # bc\nc: *anc # cc\nd: \"s\" # dc\n",
        )],
    )?;
    check_added(
        ALIAS,
        &[(".b as $x | .e = {\"k\": $x}", "e:\n  k: [1, 2] # bc\n")],
    )
}

#[test]
fn a_built_mapping_keeps_quoting_tags_and_flow_style_2651() -> Result<()> {
    check_added(
        PLAIN,
        &[
            (
                ".m as $x | .e = {\"k\": $x}",
                "e:\n  k: {x: 1, y: {z: \"w\"}} # mc\n",
            ),
            // yq writes a flow mapping in block style once it is not in the first entry.
            (
                ".e = {\"j\": .m, \"k\": .m}",
                "e:\n  j: {x: 1, y: {z: \"w\"}} # mc\n  k:\n    x: 1\n    y:\n      z: \"w\"\n",
            ),
            (
                ".e = {\"j\": 1, \"k\": {\"z\": .m}}",
                "e:\n  j: 1\n  k:\n    z:\n      x: 1\n      y:\n        z: \"w\"\n",
            ),
            (
                ".e = {\"j\": 1, \"k\": [.m]}",
                "e:\n  j: 1\n  k:\n    - {x: 1, y: {z: \"w\"}} # mc\n",
            ),
            (
                ".e = {\"t\": .t, \"l\": {\"d\": .d}}",
                "e:\n  t: !!str 5\n  l:\n    d: \"s\" # dc\n",
            ),
            (
                ".e = [[.d, .m]]",
                "e:\n  - - \"s\" # dc\n    - {x: 1, y: {z: \"w\"}} # mc\n",
            ),
            // A later stage that writes the entry again leaves nothing of the first copy.
            (".e = {\"k\": .d} | .e = {\"k\": \"s\"}", "e:\n  k: s\n"),
        ],
    )?;
    check(
        "d: \"s\" # dc\n",
        &[(
            ".d as $x | .e = {\"k\": $x} | .d = \"t\"",
            "d: \"t\" # dc\ne:\n  k: \"s\" # dc\n",
        )],
    )
}

#[test]
fn a_built_mapping_replaces_what_its_target_carried_2651() -> Result<()> {
    check(
        TARGETS,
        &[
            (
                ".g = {\"k\": .d}",
                "d: \"s\" # dc\ng:\n  k: \"s\" # dc\nh: {} # ec\n",
            ),
            (
                ".g = {\"k\": .g.k}",
                "d: \"s\" # dc\ng:\n  k: old # oc\nh: {} # ec\n",
            ),
            (
                ".h = {\"k\": .d}",
                "d: \"s\" # dc\ng:\n  # gh\n  k: old # oc\nh:\n  k: \"s\" # dc\n",
            ),
        ],
    )?;
    // In a flow target yq writes the comment too, which breaks the line inside the braces.
    check(
        "d: \"s\" # dc\nf: {k: 'o'}\n",
        &[(".f = {\"k\": .d}", "d: \"s\" # dc\nf: {k: \"s\"}\n")],
    )
}

/// An entry rebuilt from itself is the node it was, so its aliases still resolve.
#[test]
fn a_mapping_rebuilt_from_its_own_entries_keeps_their_anchors_2651() -> Result<()> {
    let want = "g:\n  k: &y old # oc\n  m: 2\nh: *y\n";
    check(
        "g:\n  k: &y old # oc\n  n: 1\nh: *y\n",
        &[
            (".g = {\"k\": .g.k, \"m\": 2}", want),
            (".g.k as $x | .g = {\"k\": $x, \"m\": 2}", want),
            // yq declares `&y` again under `e`.
            (
                "(.g, .e) = {\"k\": .g.k}",
                "g:\n  k: &y old # oc\nh: *y\ne:\n  k: old # oc\n",
            ),
        ],
    )?;
    check(
        "- n:\n    p: &y [1, 2] # pc\n  q: 1\n- *y\n",
        &[(
            ".[0] = {\"n\": .[0].n}",
            "- n:\n    p: &y [1, 2] # pc\n- *y\n",
        )],
    )?;
    check(
        "g: &g\n  k: &y old # oc\n  n: 1\nh: *g\nz: *y\n",
        &[(
            ".g = {\"k\": .h.k, \"m\": 2}",
            "g: &g\n  k: &y old # oc\n  m: 2\nh: *g\nz: *y\n",
        )],
    )?;
    check(
        "g:\n  k: {a: 1} # oc\n  n: 1\n",
        &[(
            ".g = {\"m\": 2, \"k\": .g.k}",
            "g:\n  m: 2\n  k:\n    a: 1\n",
        )],
    )?;
    let flow = "f: {a: 1, # x\n  b: 2}\n";
    check(flow, &[(".f = {\"a\": .f.a, \"b\": .f.b}", flow)])
}

#[test]
fn an_empty_target_loses_its_comment_only_when_it_is_filled_2651() -> Result<()> {
    check(
        "d: \"s\" # dc\nh: {} # ec\n",
        &[
            (
                ".h = {\"k\": .d} | del(.h.k)",
                "d: \"s\" # dc\nh: {} # ec\n",
            ),
            (".h = {\"k\": .d} | .h = {}", "d: \"s\" # dc\nh: {} # ec\n"),
            (".h = {\"k\": .d} | .h = 5", "d: \"s\" # dc\nh: 5 # ec\n"),
        ],
    )?;
    check(
        "d: \"s\" # dc\ns: [] # sc\n",
        &[
            (
                ".s = [{\"k\": .d}]",
                "d: \"s\" # dc\ns:\n  - k: \"s\" # dc\n",
            ),
            (".s = [[.d]]", "d: \"s\" # dc\ns:\n  - - \"s\" # dc\n"),
            (
                ".s = [{\"k\": .d}] | del(.s[0])",
                "d: \"s\" # dc\ns: [] # sc\n",
            ),
        ],
    )
}
