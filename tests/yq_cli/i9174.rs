//! #9174: `sort_keys` orders an alias key (`*aa : 2`) by its anchor's name, as yq does, not by the
//! text it resolves to. Rows without a note were captured from yq v4.53.3; the divergences are
//! recorded in `docs/compliance/yq/limitations.md`.

use anyhow::Result;

use crate::run_yq_stdin;

/// By name `aa` < `m` < `zz`; by text `zz`'s `q` comes before `aa`'s `xy`.
const FLOW: &str = "b: &aa xy\nc: &zz q\ne: {m: 1, *zz : 3, *aa : 2}\n";
const FLOW_SORTED: &str = "b: &aa xy\nc: &zz q\ne: {*aa: 2, m: 1, *zz: 3}\n";
const BLOCK: &str = "b: &aa xy\nc: &zz q\ne:\n  m: 1\n  *zz : 3\n  *aa : 2\nf: [{m: 1, *aa : 2}]\n";
/// One alias key that sorts first by name (`n`) and last by text (`zz`).
const SEQ: &str = "n: &n zz\ng: [{p: 1, *n : 2}, 5]\n";
const SEQ_SORTED: &str = "n: &n zz\ng: [{*n: 2, p: 1}, 5]\n";

fn check(input: &str, rows: &[(&str, &str)], args: &[&str]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((out.as_str(), code), (*expected, 0), "{filter} {args:?}");
    }
    Ok(())
}

#[test]
fn test_sort_keys_orders_alias_keys_by_anchor_name_9174() -> Result<()> {
    check(
        FLOW,
        &[
            ("sort_keys(.e)", FLOW_SORTED),
            (".e |= sort_keys(.)", FLOW_SORTED),
            ("sort_keys(..)", FLOW_SORTED),
            ("with(.e; sort_keys(.))", FLOW_SORTED),
            (
                ".d = 1 | (sort_keys(.e))",
                "b: &aa xy\nc: &zz q\ne: {*aa: 2, m: 1, *zz: 3}\nd: 1\n",
            ),
            (
                ".e.a = 1 | sort_keys(..)",
                "b: &aa xy\nc: &zz q\ne: {a: 1, *aa: 2, m: 1, *zz: 3}\n",
            ),
        ],
        &[],
    )?;
    check(
        FLOW,
        &[(
            "sort_keys(..)",
            "b = xy\nc = q\ne.xy = 2\ne.m = 1\ne.q = 3\n",
        )],
        &["-o", "props"],
    )
}

#[test]
fn test_sort_keys_alias_keys_in_block_mappings_9174() -> Result<()> {
    const E: &str = "b: &aa xy\nc: &zz q\ne:\n  *aa : 2\n  m: 1\n  *zz : 3\n";
    let only_e = format!("{E}f: [{{m: 1, *aa: 2}}]\n");
    let both = format!("{E}f: [{{*aa: 2, m: 1}}]\n");
    check(
        BLOCK,
        &[
            ("sort_keys(.e)", &only_e),
            (".e |= sort_keys(.)", &only_e),
            ("sort_keys(..)", &both),
            ("sort_keys(.e) | sort_keys(.f[0])", &both),
        ],
        &[],
    )?;
    check(
        BLOCK,
        &[(
            "sort_keys(..)",
            "b: &aa xy\nc: &zz q\ne:\n  *aa : 2\n  m: 1\n  *zz : 3\nf:\n  - *aa : 2\n    m: 1\n",
        )],
        &["-P"],
    )
}

#[test]
fn test_sort_keys_alias_keys_by_path_9174() -> Result<()> {
    check(
        SEQ,
        &[
            ("sort_keys(.g[0])", SEQ_SORTED),
            ("sort_keys(.g[-2])", SEQ_SORTED),
            ("sort_keys(.g[0]?)", SEQ_SORTED),
            ("sort_keys(.g[])", SEQ_SORTED),
            (".g[0] |= (sort_keys(.))", SEQ_SORTED),
        ],
        &[],
    )
}

#[test]
fn test_sort_keys_alias_key_comments_move_with_entries_9174() -> Result<()> {
    check(
        "k: &zz a\ne:\n  # hz\n  *zz : 1 # lz\n  # hm\n  m: 2 # lm\n",
        &[(
            "sort_keys(.e)",
            "k: &zz a\ne:\n  # hm\n  m: 2 # lm\n  # hz\n  *zz : 1 # lz\n",
        )],
        &[],
    )
}

/// An alias key whose anchor is not written before it prints its text, in yq's order, where yq
/// writes an `*alias` it cannot read back.
#[test]
fn test_sort_keys_alias_key_without_its_anchor_prints_text_9174() -> Result<()> {
    check(
        FLOW,
        &[("sort_keys(.e) | .e", "{xy: 2, m: 1, q: 3}\n")],
        &[],
    )?;
    check(
        SEQ,
        // The root is sorted too, which moves `g` above `n`.
        &[("sort_keys(..)", "g: [{zz: 2, p: 1}, 5]\nn: &n zz\n")],
        &[],
    )
}

/// Where two keys sort as one name yq writes one entry over the other; both are kept here.
#[test]
fn test_sort_keys_keeps_both_entries_of_one_name_9174() -> Result<()> {
    check(
        "e: {b: &b x, m: 1, *b : 2}\n",
        &[("sort_keys(.e)", "e: {b: &b x, *b: 2, m: 1}\n")],
        &[],
    )
}

/// A path that selects is left to the evaluator's order, which is yq's where the names and the
/// texts sort alike.
#[test]
fn test_sort_keys_through_a_select_with_an_alias_key_9174() -> Result<()> {
    const DOC: &str = "n: &a b\ne: {m: 1, *a : 2}\n";
    const SORTED: &str = "n: &a b\ne: {*a: 2, m: 1}\n";
    check(
        DOC,
        &[
            ("sort_keys(.e | select(true))", SORTED),
            ("(.e | select(true)) |= sort_keys(.)", SORTED),
        ],
        &[],
    )
}

/// A value alias of a re-sorted mapping takes the anchor's order and stays an alias.
#[test]
fn test_sort_keys_keeps_value_aliases_of_a_sorted_mapping_9174() -> Result<()> {
    const DOC: &str = "n: &n zz\na: &m {p: 1, *n : 2}\nb: *m\n";
    const SORTED: &str = "n: &n zz\na: &m {*n: 2, p: 1}\nb: *m\n";
    check(
        DOC,
        &[
            ("sort_keys(.a)", SORTED),
            // The root is sorted too, which moves `a` above `n`.
            ("sort_keys(..)", "a: &m {zz: 2, p: 1}\nb: *m\nn: &n zz\n"),
            // Sorting through the alias changes nothing.
            ("sort_keys(.b)", "n: &n zz\na: &m {p: 1, *n: 2}\nb: *m\n"),
        ],
        &[],
    )?;
    // A sequence under the re-ordered mapping still compares equal, so the alias is kept.
    check(
        "n: &n zz\na: &m {p: [1, {q: 2}], *n : 2}\nb: *m\n",
        &[(
            "sort_keys(.a)",
            "n: &n zz\na: &m {*n: 2, p: [1, {q: 2}]}\nb: *m\n",
        )],
        &[],
    )?;
    // A value written over the alias is kept, though `==` takes `1.0` for the anchor's `1`.
    check(
        "n: &n k\na: &m {p: 1, *n : 2}\nb: *m\n",
        &[(
            r#".b |= (. | {"p":1.0,"k":2}) | sort_keys(.a)"#,
            "n: &n k\na: &m {*n: 2, p: 1}\nb:\n  p: 1.0\n  k: 2\n",
        )],
        &[],
    )?;
    check(
        DOC,
        &[(
            "sort_keys(.a)",
            "n = zz\na.zz = 2\na.p = 1\nb.zz = 2\nb.p = 1\n",
        )],
        &["-o", "props"],
    )?;
    check(
        "n: &n zz\na: &m {x: {p: 1, *n : 2}}\nb: *m\n",
        &[(
            ".a.x |= sort_keys(.)",
            "n: &n zz\na: &m {x: {*n: 2, p: 1}}\nb: *m\n",
        )],
        &[],
    )?;
    check(
        "n: &n zz\na: &m {p: 1, *n : 2}\nl: [*m, 3]\nc: &m {r: 3, q: 4}\nd: *m\n",
        &[(
            "sort_keys(.a)",
            "n: &n zz\na: &m {*n: 2, p: 1}\nl: [*m, 3]\nc: &m {r: 3, q: 4}\nd: *m\n",
        )],
        &[],
    )
}

#[test]
fn test_sort_keys_alias_keys_general_forms_9174() -> Result<()> {
    let jdoc = "{\"b\":\"xy\",\"c\":\"q\",\"e\":{\"xy\":2,\"m\":1,\"q\":3}}\n";
    let jf = "sort_keys(.e)\nsort_keys(..)\n.e |= sort_keys(.)\nwith(.e; sort_keys(.))";
    for f in jf.lines() {
        check(FLOW, &[(f, jdoc)], &["-o=json", "-I=0"])?;
    }
    let fx = |body| format!("b: &aa xy\nc: &zz q\ne: {{{body}}}\n");
    let (ez, em) = (fx("*aa: 2, m: 1, *zz: 3, z: 1"), fx("*aa: 2, m: 9, *zz: 3"));
    let (dz, dm) = (fx("*aa: 2, *zz: 3, z: 1"), fx("*aa: 2, *zz: 3, m: 9"));
    let pre = fx("*aa: 2, m: 1, z: 1, *zz: 3, y: 2");
    let ex_s = "b: xy\nc: q\ne: {xy: 2, m: 1, q: 3}\n";
    let ex_t = "b: xy\nc: q\ne: {m: 1, q: 3, xy: 2}\n";
    let ex_d = "b: &aa xy\nc: &zz q\ne: {m: 1, q: 3, xy: 2}\nd: null\n";
    let ex_f = "sort_keys(.e) | .d = (explode(.e) | .m) | sort_keys(.e)";
    check(
        FLOW,
        &[
            ("sort_keys(..) | .d = 1", &format!("{FLOW_SORTED}d: 1\n")),
            ("sort_keys(.e) | .e.z = 1", &ez),
            ("sort_keys(.e) | .e.m = 9", &em),
            ("sort_keys(.e) | del(.e.m) | .e.z = 1", &dz),
            ("sort_keys(.e) | del(.e.m) | .e.m = 9", &dm),
            (".e.z = 1 | sort_keys(.e) | .e.y = 2", &pre),
            ("sort_keys(.e) | .e.z = 1 | sort_keys(.e) | .e.y = 2", &pre),
            ("sort_keys(..) | explode(.)", ex_s),
            ("explode(.) | sort_keys(..)", ex_t),
            ("sort_keys(.e) | explode(.) | sort_keys(.e)", ex_t),
            (ex_f, ex_d),
        ],
        &[],
    )?;
    let two = format!("{FLOW}f: {{m: 1, *zz : 3, *aa : 2}}\n");
    let two_s = format!("{FLOW_SORTED}f: {{*aa: 2, m: 1, *zz: 3}}\n");
    let anc = "n: &n zz\ne: {sub: {p: 1, *n : 2}}\nf: {sub: {p: 1, *n : 2}}\n";
    let (two_u, anc_u) = (two.replace(" :", ":"), anc.replace(" :", ":"));
    let gd = "b: &aa xy\nc: &zz q\ng: [{m: 1, *zz : 3, *aa : 2}]\nh: {m: 1, *zz : 3, *aa : 2}\n";
    let g_out = gd.replace(" :", ":");
    let sh = "n: &n zz\ng: [{p: 1, *n : 2}, {p: 1, *n : 2}]\n";
    let so = "n: &n zz\ng: [{p: 1, *n: 2}]\n";
    let d1 = "c: &z y\ng: [{m: 1, *z : 2}]\n";
    let o1 = "c: &z y\ng: [{*z: 2, m: 9}]\n";
    let d2 = "a: &a b\ng: [{m: 1, *a : 2}]\n";
    let o2 = "a: &a b\ng: [{*a: 2, c: 1, m: 1, y: 2}]\n";
    let d3 = "a: &a b\ne: {m: 1, *a : 2}\n";
    let o3 = "a: &a b\ne: {*a: 2, c: 1, m: 1, y: 2}\n";
    let d4 = "a: &a b\ne: {m: 1}\nf: {m: 1, *a : 2}\n";
    let o4 = "a: &a b\ne: {*a: 2, m: 1}\nf: {*a: 2, m: 1}\n";
    let del_f = "sort_keys(.g[0]) | .d = (del(.g[0].m) | 1) | .g[0].m = 9";
    let ov_f = "sort_keys(.e) | .e.c = 1 | sort_keys(..) | .e.y = 2";
    for (doc, filter, exp) in [
        (two.as_str(), "sort_keys(.e, .f)", two_s.as_str()),
        (two.as_str(), "(.e, .f) |= sort_keys(.)", two_s.as_str()),
        (two.as_str(), "sort_keys(.e) | .e = .f", two_u.as_str()),
        (sh, "sort_keys(.g[0]) | del(.g[0])", so),
        (anc, "sort_keys(.e.sub) | .e = .f", anc_u.as_str()),
        (gd, "sort_keys(.g[0]) | .g[-1] = .h", g_out.as_str()),
        (gd, "sort_keys(.g[]) | .g[0] = .h", g_out.as_str()),
        (d1, "sort_keys(.g[0]) | del(.g[-1].m) | .g[0].m = 9", o1),
        (d1, del_f, "c: &z y\ng: [{*z: 2, m: 9}]\nd: 1\n"),
        (d2, ".g[-1].c = 1 | sort_keys(.g[0]) | .g[0].y = 2", o2),
        (d3, ".e.c = 1 | sort_keys(..) | .e.y = 2", o3),
        (d3, ov_f, o3),
        (d4, "sort_keys(..) | .e = .f", o4),
    ] {
        check(doc, &[(filter, exp)], &[])?;
    }
    Ok(())
}
