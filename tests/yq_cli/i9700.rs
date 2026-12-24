//! A write whose filtered left side walks a `<<` step and matches nothing leaves the merge (#9700).
//!
//! Outputs are from yq v4.53.3, but where a test says otherwise.

use crate::{run_yq_files, run_yq_stdin};
use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

const DOC: &str = "x: &x {a: 2}\nm:\n  <<: *x\n  c: 3\nn: {d: 1}\n";
const KEPT: &str = "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 1}\n";

fn check(rows: &[(&str, &str, &str)], args: &[&str]) -> Result<()> {
    for (doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{args:?} {filter} {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn a_filtered_write_at_a_merge_key_that_matches_nothing_keeps_the_merge_9700() -> Result<()> {
    let filters = [
        r#"(.m."<<" | select(. == 99)) = 5"#,
        r#"(.m."<<" | select(. == 99)) |= 5"#,
        r#"(.m."<<" | select(. == 99)) += 5"#,
        r#"(.m."<<" | select(. == 99)) -= 5"#,
        r#"(.m."<<" | select(. == 99)) *= 5"#,
        r#"(.m["<<"] | select(. == 99)) = 5"#,
        r#"(.m | ."<<" | select(. == 99)) = .n"#,
        r#"(.m."<<" | select(. == 99)) = (.n | key)"#,
        r#"(.m."<<" | select(. == 99) | .k) = 5"#,
        r#"(.m."<<" | select(has("k"))) = 5"#,
        r#"(.m."<<".a | select(. == 99)) = 5"#,
        r#"(.m."<<"[] | select(. == 99)) = 5"#,
        r#"(.m."<<"[] | select(. == 99)) |= 5"#,
        r#"(.m."<<"[] | select(. == 99)) += 5"#,
        r#"(.m."<<"[] | select(. == 99)) line_comment = "x""#,
        r#"(.m."<<"[] | parent | select(. == 99)) = 5"#,
        r#"(.m."<<"[] | select(. == 99) | parent) = 5"#,
        r#"with(.m."<<"[] | select(. == 99); . = 5)"#,
        r#".m |= ((."<<"[] | select(. == 99)) = 5)"#,
        r#"(.m."<<" | parent | select(. == 99)) = 5"#,
        r#"(.m."<<" // .q | select(. == 99)) = 5"#,
        r#"(.m."<<" // .q | select(. == 99)) |= 5"#,
        r#"(.m."<<" | select(. == 99)) line_comment = "x""#,
        r#"(.m."<<" | select(. == 99)) style = "double""#,
        r#"with(.m."<<" | select(. == 99); . = 5)"#,
        r#"with(.m; (."<<" | select(. == 99)) = 5)"#,
        r#".m |= ((."<<" | select(. == 99)) = 5)"#,
    ];
    for filter in filters {
        check(&[(DOC, filter, KEPT)], &[])?;
        check(&[(DOC, filter, KEPT)], &["--yaml-fix-merge-anchor-to-spec"])?;
    }
    Ok(())
}

#[test]
fn the_rest_of_the_document_is_written_beside_the_kept_merge_9700() -> Result<()> {
    let root = "x: &x {a: 2}\n<<: *x\nb: 1\n";
    let list = "x: &x {a: 2}\ny: &y {c: 3}\nm:\n  <<: [*x, *y]\n  b: 1\n";
    let list_kept = "x: &x {a: 2}\ny: &y {c: 3}\nm:\n  !!merge <<: [*x, *y]\n  b: 1\n";
    let aliased = "x: &x {a: 2}\nm: &m\n  <<: *x\n  c: 3\ny: *m\n";
    let item = "x: &x {a: 2}\nl: [{<<: *x, b: 1}, {c: 1}]\n";
    #[rustfmt::skip]
    let rows = [
        (root, r#"(."<<" | select(. == 99)) = 5"#, "x: &x {a: 2}\n!!merge <<: *x\nb: 1\n"),
        (root, r#"(.b, ."<<" | select(. == 99)) = 5"#, "x: &x {a: 2}\n!!merge <<: *x\nb: 5\n"),
        (root, r#"(.b, ."<<" | select(. == 99)) |= 5"#, "x: &x {a: 2}\n!!merge <<: *x\nb: 5\n"),
        (list, r#"(.m."<<" | select(. == 99)) = 5"#, list_kept),
        (list, r#"(.m."<<"[0] | select(. == 99)) = 5"#, list_kept),
        (aliased, r#"(.y."<<" | select(. == 99)) = 5"#, "x: &x {a: 2}\nm: &m\n  !!merge <<: *x\n  c: 3\ny: *m\n"),
        (item, r#"(.l[0]."<<" | select(. == 99)) = 5"#, "x: &x {a: 2}\nl: [{!!merge <<: *x, b: 1}, {c: 1}]\n"),
        (DOC, r#".n.z = 1 | (.m."<<" | select(. == 99)) = 5"#, "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 1, z: 1}\n"),
    ];
    check(&rows, &[])?;
    let c_written = "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 5\nn: {d: 1}\n";
    #[rustfmt::skip]
    let below_a_comma = [
        (DOC, r#"(.n.d, (.m."<<"[] | select(. == 99))) = 5"#, "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 5}\n"),
        (DOC, r#"(.m | (.c, (."<<"[] | select(. == 99)))) = 5"#, c_written),
        (DOC, r#"(.m | (.c, (."<<"[] | select(. == 99)))) |= 5"#, c_written),
        (DOC, r#"(.m | (.c, (."<<" | select(. == 99)))) = 5"#, c_written),
        (DOC, r#"((.m."<<"[] | select(. == 99)) // .q) = 5"#, "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 1}\nq: 5\n"),
    ];
    check(&below_a_comma, &[])?;
    let json = "{\"x\":{\"a\":2},\"m\":{\"a\":2,\"c\":3},\"n\":{\"d\":1}}\n";
    check(
        &[(DOC, r#"(.m."<<" | select(. == 99)) = 5"#, json)],
        &["-o=json", "-I=0"],
    )
}

/// yq creates a `<<` that no merge of the document holds, and a key below one that a merge holds.
#[test]
fn a_merge_key_no_mapping_holds_is_still_created_9700() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (DOC, r#"(.zz."<<" | select(. == 99)) = 5"#, "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 1}\nzz:\n  \"<<\": null\n"),
        (DOC, r#"(.zz."<<" | select(. == 99)) |= 5"#, "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 1}\nzz:\n  \"<<\": null\n"),
        (DOC, r#"(.zz."<<"[] | select(. == 99)) = 5"#, "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 1}\nzz:\n  \"<<\": []\n"),
        (DOC, r#"(.n | (.d, (."<<"[] | select(. == 99)))) = 5"#, "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 5, \"<<\": []}\n"),
        (DOC, r#"(.n."<<" | select(. == 99)) = 5"#, "x: &x {a: 2}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 1, \"<<\": null}\n"),
        ("m: {b: 1}\n", r#"(.m."<<" | select(. == 99)) = 5"#, "m: {b: 1, \"<<\": null}\n"),
        ("m: {b: 1}\n", r#".m |= ((."<<" | select(. == 99)) = 5)"#, "m: {b: 1, \"<<\": null}\n"),
        ("n: {b: 1}\nm: {b: 1}\n", r#"(.n, .m."<<" | select(. == 99)) |= 5"#, "n: 5\nm: {b: 1, \"<<\": null}\n"),
        (DOC, r#"(.m."<<".k | select(. == 99)) = 5"#, "x: &x {a: 2, k: null}\nm:\n  !!merge <<: *x\n  c: 3\nn: {d: 1}\n"),
        ("x: &x {c: 1}\ny: *x\n", r#"(.y."<<" | select(. == 99)) = 5"#, "x: &x {c: 1, \"<<\": null}\ny: *x\n"),
    ];
    check(&rows, &[])
}

/// The recorded differences: the members of a merge stay, and what yq adds is left out.
#[test]
fn what_yq_creates_beside_a_merge_is_left_out_9700() -> Result<()> {
    let inline = "m:\n  <<: {a: 1}\n  c: 3\nn: {d: 1}\n";
    let expanded = "m:\n  a: 1\n  c: 3\nn: {d: 1}\n";
    #[rustfmt::skip]
    let rows = [
        // yq keeps `!!merge <<: {a: 1}`.
        (inline, r#"(.m."<<" | select(. == 99)) = 5"#, expanded),
        (inline, r#"(.m."<<" | select(. == 99)) |= 5"#, expanded),
        // yq adds `"<<": null` to `n`.
        (inline, r#"(.n."<<" | select(. == 99)) = 5"#, expanded),
        // yq adds `"<<": null` to `x`, and to `n` as well for `.[]`.
        (DOC, r#"(.x."<<" | select(. == 99)) = 5"#, KEPT),
        (DOC, r#"(.[]."<<" | select(. == 99)) = 5"#, KEPT),
        // yq replaces the merge by `5`.
        (DOC, r#"(.m."<<" | select(.a == 2)) = 5"#, KEPT),
    ];
    check(&rows, &[])?;
    let values = "x:\n  a: 2\nm:\n  a: 2\n  c: 3\nn:\n  d: 1\n";
    check(
        &[(DOC, r#"(.m."<<" | select(. == 99)) = 5"#, values)],
        &["--eval-all"],
    )
}

#[test]
fn an_in_place_write_keeps_the_merge_9700() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    file.write_all(DOC.as_bytes())?;
    let filter = r#"(.m."<<" | select(. == 99)) = 5"#;
    let (stdout, _, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(file.path())?, KEPT);
    Ok(())
}
