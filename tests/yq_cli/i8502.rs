//! #8502: a mapping that merges a source which itself merges is written with every merged member,
//! so the output reads back whole. yq copies the source's own `<<` in as data and prints
//! `!!merge <<: *mid`, which cannot be read back without `mid`; written as the node it names
//! (`<<: {p: 1}`), as this did, the entry merges nothing and `p` and `q` are gone from the text.
//! Rule 4(a) in `docs/compliance/yq/limitations.md`. `-o=json` still lists the `<<` as yq does.

use anyhow::Result;

use crate::run_yq_stdin;

/// A merge of a source that itself merges.
const CHAIN: &str =
    "base: &base {p: 1, q: 2}\nmid: &mid\n  <<: *base\n  r: 3\na:\n  - <<: *mid\n    z: 3\n";
/// The same through two sources, with own keys beside the source's `<<` and the outer one: `p: 9`
/// and `q: 8` are listed, so the members fill in `s` alone.
const SOURCES: &str = "b1: &b1 {p: 1, q: 2}\nb2: &b2 {s: 4, p: 5}\nmid: &mid\n  p: 9\n  <<: [*b1, *b2]\n  r: 3\na:\n  <<: *mid\n  z: 3\n  q: 8\n";
/// Three links, and a source named twice at each.
const DEEP: &str = "x0: &x0 {k0: 0}\nx1: &x1 {<<: [*x0, *x0], k1: 1}\nx2: &x2 {<<: [*x1, *x1], k2: 2}\na: {<<: *x2}\n";

fn yq(input: &str, filter: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!(code, 0, "{filter} {args:?}: {out}");
    Ok(out)
}

#[test]
fn every_route_writes_a_nested_merge_that_reads_back_8502() -> Result<()> {
    let one = r#"{"p":1,"q":2,"r":3,"z":3}"#;
    let list = format!("[{one}]");
    let keyed = format!(r#"{{"k":{one}}}"#);
    let rows: [(&str, &[&str], &str); 11] = [
        // Streamed.
        (".a[0]", &[], one),
        (".a", &[], &list),
        // Owned.
        (".a[0]", &["-P"], one),
        (".a[0]", &["--arg", "n", "1"], one),
        (r#"{"k": .a[0]}"#, &[], &keyed),
        ("[.a[0]]", &[], &list),
        (". as $x | $x.a", &[], &list),
        (". as $x | $x | .a[0]", &[], one),
        (".a[] | split_doc", &[], one),
        (".a[0] | .", &[], one),
        (".a[0] | select(.z == 3)", &[], one),
    ];
    for (filter, args, want) in rows {
        let out = yq(CHAIN, filter, args)?;
        assert!(!out.contains("<<"), "{filter} {args:?}: {out}");
        let back = yq(&out, ".", &["-o=json", "-I=0"])?;
        assert_eq!(back.trim_end(), want, "{filter} {args:?}: {out}");
    }
    Ok(())
}

#[test]
fn deleting_a_merge_source_writes_its_members_8502() -> Result<()> {
    // `mid` loses `&base` so it expands, while `a[0]` still merges surviving `&mid` (#8721).
    assert_eq!(
        yq(CHAIN, "del(.base)", &[])?,
        "mid: &mid\n  p: 1\n  q: 2\n  r: 3\na:\n  - !!merge <<: *mid\n    z: 3\n"
    );
    Ok(())
}

#[test]
fn a_sequence_of_sources_resolves_alike_on_both_routes_8502() -> Result<()> {
    let want = "p: 9\ns: 4\nr: 3\nz: 3\nq: 8\n";
    assert_eq!(yq(SOURCES, ".a", &[])?, want);
    assert_eq!(yq(SOURCES, ".a | .", &[])?, want);
    let want = "- p: 9\n  s: 4\n  r: 3\n  z: 3\n  q: 8\n";
    assert_eq!(yq(SOURCES, "[.a]", &[])?, want);
    assert_eq!(yq(DEEP, ".a", &[])?, "{k0: 0, k1: 1, k2: 2}\n");
    assert_eq!(yq(DEEP, ".a", &["-P"])?, "k0: 0\nk1: 1\nk2: 2\n");
    Ok(())
}

#[test]
fn a_key_listed_beside_the_merge_keeps_its_value_8502() -> Result<()> {
    // A source overrides what it merges, and a mapping overrides what it merges from several
    // sources: neither may lose to the source's own `<<`.
    let source_override = "m0: &m0 {q: 7, n: 1}\nm1: &m1 {<<: *m0, q: 8}\na:\n  q: 1\n  <<: *m1\n";
    let own_override =
        "m0: &m0 {p: 1}\nm1: &m1 {<<: *m0}\nm2: &m2 {p: 2}\na:\n  <<: [*m1, *m2]\n  p: 7\n";
    for filter in [".a", ".a | ."] {
        assert_eq!(
            yq(source_override, filter, &[])?,
            "q: 8\nn: 1\n",
            "{filter}"
        );
        assert_eq!(yq(own_override, filter, &[])?, "p: 7\n", "{filter}");
    }
    let sources = "b1: &b1 {x: 1}\nb2: &b2 {x: 2, y: 2}\nm: &m {<<: [*b1, *b2]}\na: {<<: *m}\n";
    for filter in [".a", ".a | ."] {
        let out = yq(sources, filter, &["-o=json", "-I=0"])?;
        assert_eq!(out, "{\"<<\":[{\"x\":1},{\"x\":2,\"y\":2}]}\n", "{filter}");
        let back = yq(&yq(sources, filter, &[])?, ".x * 10 + .y", &[])?;
        assert_eq!(back, "12\n", "{filter}");
    }
    Ok(())
}

#[test]
fn a_merge_with_one_source_still_an_alias_is_left_to_it_8502() -> Result<()> {
    // `*b1` would still merge, and by yq's rules replace the `x: 0` written before it, so the
    // text would read back `x: 1` where the pipeline holds `x: 0` (`[.b1, .a] | .[1].x`): since
    // #8900 the copied `<<` is spliced into keys and the result reads back as it was produced.
    // yq's own `x` here is 1; that the pipeline holds 0 is the in-pipeline half of #8902.
    let input = "b1: &b1 {x: 1}\nb2: &b2 {s: 4}\nm: &m {x: 0, <<: [*b1, *b2]}\na: {<<: *m}\n";
    let out = yq(input, "[.b1, .a]", &[])?;
    assert_eq!(out, "- &b1 {x: 1}\n- {x: 0, s: 4}\n");
    Ok(())
}

#[test]
fn a_merge_whose_anchor_the_result_holds_is_kept_8502() -> Result<()> {
    assert_eq!(
        yq(CHAIN, "[.base, .a[0]]", &[])?,
        "- &base {p: 1, q: 2}\n- <<: *base\n  r: 3\n  z: 3\n"
    );
    let out = yq(DEEP, "[.x1, .a]", &[])?;
    assert!(out.ends_with("- {<<: [*x1, *x1], k2: 2}\n"), "{out}");
    let back = yq(&out, ".[1] | .k0 + .k1 + .k2", &[])?;
    assert_eq!(back, "3\n", "{out}");
    Ok(())
}

#[test]
fn json_output_still_lists_the_source_s_merge_key_8502() -> Result<()> {
    let want = r#"[{"<<":{"p":1,"q":2},"r":3,"z":3}]"#;
    for filter in ["[.a[0]]", ".a"] {
        let out = yq(CHAIN, filter, &["-o=json", "-I=0"])?;
        assert_eq!(out.trim_end(), want, "{filter}");
    }
    Ok(())
}

#[test]
fn a_merge_key_the_filter_or_the_text_wrote_is_left_alone_8502() -> Result<()> {
    // A `<<` with a mapping written in place merges nothing, in yq or here, and is not an alias
    // this resolves.
    let inline = "a:\n  <<:\n    p: 1\n  r: 2\n";
    assert_eq!(
        yq(inline, "[.a]", &[])?,
        "- !!merge <<:\n    p: 1\n  r: 2\n"
    );
    // One the filter writes replaces the merged copy, and its alias with it.
    let out = yq(CHAIN, r#".a[0]."<<" = {"n": 1}"#, &[])?;
    assert!(
        out.ends_with("  - <<:\n      n: 1\n    r: 3\n    z: 3\n"),
        "{out}"
    );
    Ok(())
}

#[test]
fn the_spec_reading_of_merges_is_unchanged_8502() -> Result<()> {
    let out = yq(CHAIN, "[.a[0]]", &["--yaml-fix-merge-anchor-to-spec"])?;
    assert_eq!(out, "- p: 1\n  q: 2\n  r: 3\n  z: 3\n");
    Ok(())
}

/// A source key's own quoting and comments come with its member, whichever route writes it.
#[test]
fn a_member_keeps_its_keys_presentation_8502() -> Result<()> {
    let input = "base: &base\n  # about p\n  \"p\": 1 # one\n  'q': 2\nmid: &mid\n  <<: *base\n  r: 3\na:\n  <<: *mid\n  z: 3\n";
    let want = "# about p\n\"p\": 1 # one\n'q': 2\nr: 3\nz: 3\n";
    assert_eq!(yq(input, ".a", &[])?, want);
    assert_eq!(yq(input, ".a | .", &[])?, want);
    assert_eq!(
        yq(input, "del(.base)", &[])?,
        "mid: &mid\n  # about p\n  \"p\": 1 # one\n  'q': 2\n  r: 3\na:\n  !!merge <<: *mid\n  z: 3\n"
    );
    Ok(())
}
