//! A bad `<<` inside a complex key (#8646). yq's JSON encoder refuses a `<<` source that is not a
//! mapping wherever the encoder reaches it, and it reaches a complex key's nodes, in document
//! order, though it writes the key as `""`: before the key's value and before a later `<<` of the
//! same mapping, under `--yaml-fix-merge-anchor-to-spec` and under the default reading. The default
//! reading also names an ordinary field's refusal before a later `<<` (as #8638 found for the spec
//! flag). Output is from yq v4.53.3 (`-o=json -I=0`).

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];
const DEFAULT: &[&str] = &["-o=json", "-I=0"];

/// Anchors the rows name: a scalar of each kind, a mapping, and mappings that hold a bad `<<` in a
/// member (`n2`), in their own `<<` (`n4`, `n6`) and in a complex key (`n5`).
const ANCHORS: &str = "x: &s 1\nt: &t true\nf: &f 1.5\nm: &m {k: 1}\nn2: &n2 {j: {<<: *t}}\n\
                       n4: &n4 {<<: {<<: *t}}\nn5: &n5 {? {<<: *s} : 1}\nn6: &n6 {<<: *n2}\n";

enum Want {
    Written(&'static str),
    Refused(&'static str),
}
use Want::{Refused, Written};

fn check(args: &[&str], anchors: bool, document: &str, filter: &str, want: Want) -> Result<()> {
    let input = if anchors {
        format!("{ANCHORS}{document}")
    } else {
        document.to_string()
    };
    match want {
        Written(json) => {
            let (out, code) = run_yq_stdin(filter, &input, args)?;
            assert_eq!(
                (out.trim_end(), code),
                (json, 0),
                "{args:?} {filter} over {input:?}"
            );
        }
        Refused(tag) => {
            let (_, err, code) = run_yq_stdin_with_stderr(filter, &input, args)?;
            let message = format!(
                "can only use merge anchors with maps (!!map) or sequences (!!seq) of maps, but \
                 got sequence containing {tag}"
            );
            assert_eq!(code, 1, "{args:?} {filter} over {input:?}: {err}");
            assert!(
                err.contains(&message),
                "{args:?} {filter} over {input:?}: {err}"
            );
        }
    }
    Ok(())
}

/// Flow and block keys, nested in a key or in a sequence key, a key of a merged source, and a
/// key before (but not after) the mapping's own bad `<<`.
#[test]
fn a_bad_merge_key_in_a_complex_key_is_refused_under_the_spec_flag() -> Result<()> {
    for (anchors, document, filter, want) in [
        (
            false,
            "a: {? {x: {<<: true}} : 1, <<: 1.5}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            false,
            "a: {? [{<<: true}] : 1, <<: 1.5}\n",
            ".a",
            Refused("!!bool"),
        ),
        (false, "a: {? {<<: true} : 1}\n", ".a", Refused("!!bool")),
        (
            false,
            "a:\n  ? {x: {<<: true}}\n  : 1\n  <<: 1.5\n",
            ".a",
            Refused("!!bool"),
        ),
        (false, "a:\n  ? <<: true\n  : 1\n", ".a", Refused("!!bool")),
        (false, "a: [{? {<<: true} : 1}]\n", ".a", Refused("!!bool")),
        (
            false,
            "a: {? {k: [{<<: true}]} : 1}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            false,
            "a: {? {<<: {x: {<<: true}}} : 1}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            false,
            "a: {<<: 1.5, ? {<<: true} : 1}\n",
            ".a",
            Refused("!!float"),
        ),
        (false, "? {<<: true}\n: 1\n", ".", Refused("!!bool")),
        (
            true,
            "a: {? {<<: [*f, *t]} : 1}\n",
            ".a",
            Refused("!!float"),
        ),
        (
            true,
            "b: &b {<<: *f}\na: {? *b : 1, <<: *t}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            false,
            "a: {{<<: true}: 1, <<: 1.5}\n",
            ".a",
            Refused("!!bool"),
        ),
        (false, "a: [{<<: true}: 1]\n", ".a", Refused("!!bool")),
        (
            false,
            "a: {? {? {<<: true} : 1} : 2}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            false,
            "a:\n  ? - <<: true\n  : 1\n",
            ".a",
            Refused("!!bool"),
        ),
        (false, "a: {&k {<<: true} : 1}\n", ".a", Refused("!!bool")),
        (
            false,
            "a:\n  ? &k {<<: true}\n  : 1\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            false,
            "a:\n  ? !!map {<<: true}\n  : 1\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            false,
            "a:\n  ? !!seq [{<<: true}]\n  : 1\n",
            ".a",
            Refused("!!bool"),
        ),
    ] {
        check(SPEC, anchors, document, filter, want)?;
    }
    Ok(())
}

/// The default reading refuses only an alias to a non-mapping, the last of a `<<` sequence.
#[test]
fn a_bad_merge_alias_in_a_complex_key_is_refused_under_the_default_reading() -> Result<()> {
    for (anchors, document, filter, want) in [
        (true, "a: {? {<<: *s} : 1}\n", ".a", Refused("!!int")),
        (
            true,
            "a: {? {<<: *s} : 1, <<: *t}\n",
            ".a",
            Refused("!!int"),
        ),
        (
            true,
            "a: {<<: *t, ? {<<: *s} : 1}\n",
            ".a",
            Refused("!!bool"),
        ),
        (true, "a: {? {<<: *s} : {<<: *t}}\n", ".a", Refused("!!int")),
        (
            true,
            "a: {? {<<: *s} : 1, ? {<<: *t} : 2}\n",
            ".a",
            Refused("!!int"),
        ),
        (true, "a: {? [1, {<<: *s}] : 1}\n", ".a", Refused("!!int")),
        (true, "a: {? {<<: [*f, *t]} : 1}\n", ".a", Refused("!!bool")),
        (
            true,
            "b: &b {<<: *f}\na: {? *b : 1, <<: *t}\n",
            ".a",
            Refused("!!bool"),
        ),
        (true, "a: {{<<: *s}: 1}\n", ".a", Refused("!!int")),
        (true, "a:\n  ? &k {<<: *s}\n  : 1\n", ".a", Refused("!!int")),
    ] {
        check(DEFAULT, anchors, document, filter, want)?;
    }
    Ok(())
}

/// What an alias names is written as it is, so only the mapping's own `<<` is named for `*m`.
#[test]
fn an_ordinary_fields_refusal_comes_before_a_later_merge_key_under_the_default_reading(
) -> Result<()> {
    for (anchors, document, filter, want) in [
        (true, "a: {y: {<<: *f}, <<: *t}\n", ".a", Refused("!!float")),
        (true, "a: {y: {<<: *m}, <<: *t}\n", ".a", Refused("!!bool")),
        (
            true,
            "a: {y: [{<<: *f}], <<: *t}\n",
            ".a",
            Refused("!!float"),
        ),
        (true, "a: {y: *m, <<: *t}\n", ".a", Refused("!!bool")),
    ] {
        check(DEFAULT, anchors, document, filter, want)?;
    }
    Ok(())
}

/// yq writes an alias-named source's members, so a bad `<<` inside one is reached: under the
/// default reading the source's own `<<` is a plain member (`n6`'s alias is not followed), and a
/// `<<` sequence is folded last listed first.
#[test]
fn a_source_an_alias_names_is_walked_member_by_member() -> Result<()> {
    for (args, anchors, document, filter, want) in [
        (
            SPEC,
            true,
            "n: &n {? {<<: *f} : 1}\na: {<<: *n}\n",
            ".a",
            Refused("!!float"),
        ),
        (
            DEFAULT,
            true,
            "n: &n {? {<<: *f} : 1}\na: {<<: *n}\n",
            ".a",
            Refused("!!float"),
        ),
        (
            DEFAULT,
            true,
            "a: {? {<<: *n2} : 1}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            DEFAULT,
            true,
            "a: {? {<<: *n2} : 1, <<: *f}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            DEFAULT,
            true,
            "a: {y: {<<: *n2}, <<: *f}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            DEFAULT,
            true,
            "a: {<<: [*f, *n2]}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            DEFAULT,
            true,
            "a: {<<: [*n2, *f]}\n",
            ".a",
            Refused("!!float"),
        ),
        (
            DEFAULT,
            true,
            "a: {<<: [*n2, *f, *n2]}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            DEFAULT,
            true,
            "a: {<<: [*f, *n5]}\n",
            ".a",
            Refused("!!int"),
        ),
        (
            DEFAULT,
            true,
            "a: {y: {<<: *n4}, <<: *f}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            DEFAULT,
            true,
            "a: {y: {<<: *n6}, <<: *f}\n",
            ".a",
            Refused("!!float"),
        ),
        (
            DEFAULT,
            true,
            "a: {y: {<<: [*n2, *m]}, <<: *f}\n",
            ".a",
            Refused("!!bool"),
        ),
        (
            DEFAULT,
            true,
            "a: {? {<<: *n5} : 1}\n",
            ".a",
            Refused("!!int"),
        ),
        (
            SPEC,
            true,
            "a: {? {<<: *n2} : 1}\n",
            ".a",
            Refused("!!bool"),
        ),
        (SPEC, true, "a: {<<: [*f, *n2]}\n", ".a", Refused("!!float")),
    ] {
        check(args, anchors, document, filter, want)?;
    }
    Ok(())
}

/// A key that is an alias is not walked, and a good `<<` in a key merges nothing into the mapping.
#[test]
fn a_complex_key_with_nothing_to_refuse_is_written_as_before() -> Result<()> {
    for (args, anchors, document, filter, want) in [
        (
            SPEC,
            true,
            "a: {? {<<: *m} : 1}\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            SPEC,
            true,
            "b: &b {<<: *f}\na: {? *b : 1}\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            DEFAULT,
            true,
            "a: {? {<<: *m} : 1}\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            DEFAULT,
            true,
            "b: &b {<<: *f}\na: {? *b : 1}\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            DEFAULT,
            false,
            "a: {? {<<: true} : 1}\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            SPEC,
            false,
            "a: {? {} : 1, ? [] : 2, <<: {k: 1}}\n",
            ".a",
            Written("{\"\":1,\"\":2,\"k\":1}"),
        ),
        (
            SPEC,
            false,
            "a: {? {x: 1} : 1, ? [1, {y: 2}] : 2, <<: {k: 1}}\n",
            ".a",
            Written("{\"\":1,\"\":2,\"k\":1}"),
        ),
        (
            SPEC,
            false,
            "a: {? {<<: {k: 1}} : 1}\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            SPEC,
            false,
            "a: {? {<<: true} : 1}\n",
            ".a | to_entries | length",
            Written("1"),
        ),
        (
            SPEC,
            false,
            "a: {? {<<: true} : 1}\n",
            ".a | keys | length",
            Written("1"),
        ),
        (
            DEFAULT,
            true,
            "a: {? {<<: *m} : {<<: *m}}\n",
            ".a",
            Written("{\"\":{\"k\":1}}"),
        ),
        (
            SPEC,
            true,
            "b: &b {<<: *f}\na:\n  ? *b\n  : 1\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            DEFAULT,
            true,
            "b: &b {<<: *f}\na:\n  ? *b\n  : 1\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            SPEC,
            true,
            "b: &b [{<<: *f}]\na:\n  ? *b\n  : 1\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            DEFAULT,
            true,
            "b: &b [{<<: *f}]\na:\n  ? *b\n  : 1\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (
            DEFAULT,
            false,
            "a:\n  ? !!map {<<: true}\n  : 1\n",
            ".a",
            Written("{\"\":1}"),
        ),
        (SPEC, true, "a: *n5\n", ".a", Written("{\"\":1}")),
        (DEFAULT, true, "a: *n5\n", ".a", Written("{\"\":1}")),
        (SPEC, true, "a: [*n5]\n", ".a", Written("[{\"\":1}]")),
        (DEFAULT, true, "a: [*n5]\n", ".a", Written("[{\"\":1}]")),
        (
            SPEC,
            true,
            "a: {y: *n5}\n",
            ".a",
            Written("{\"y\":{\"\":1}}"),
        ),
        (
            DEFAULT,
            true,
            "a: {y: *n5}\n",
            ".a",
            Written("{\"y\":{\"\":1}}"),
        ),
    ] {
        check(args, anchors, document, filter, want)?;
    }
    Ok(())
}
