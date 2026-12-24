//! A write or a `del` whose path goes on below the `<<` of a merge is made in the source (#9704).
//!
//! Outputs are from yq v4.53.3, but where a test says otherwise.

use crate::{run_yq_files, run_yq_stdin};
use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec"];
const DOC: &str = "x: &x {a: 2, b: 7}\nm:\n  <<: *x\n  c: 3\n";
const LIST: &str = "x: &x {a: 2}\ny: &y {b: 1}\nm:\n  <<: [*x, *y]\n  c: 3\n";
const CHAIN: &str = "x: &x {a: 2}\ny: &y\n  <<: *x\n  b: 1\nm:\n  <<: *y\n  c: 3\n";
const ITEMS: &str = "x: &x {a: 2}\nl:\n  - <<: *x\n    b: 1\n  - <<: *x\n    b: 2\n";
const ALIASED: &str = "x: &x {a: 2, b: 7}\no: &o\n  k:\n    <<: *x\n    c: 3\ny: *o\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        let got = (out.as_str(), code);
        assert_eq!(got, (*want, 0), "{args:?} {filter} {doc:?}");
    }
    Ok(())
}

#[test]
fn a_write_below_a_merge_key_reaches_the_source_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (r#".m."<<".k = 5"#, "x: &x {a: 2, b: 7, k: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m["<<"].k = 5"#, "x: &x {a: 2, b: 7, k: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m."<<".a = 5"#, "x: &x {a: 5, b: 7}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m."<<".a += 1"#, "x: &x {a: 3, b: 7}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m."<<".k.j = 5"#, "x: &x {a: 2, b: 7, k: {j: 5}}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#"(.m."<<".k, .m."<<".j) = 5"#, "x: &x {a: 2, b: 7, k: 5, j: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m."<<"[] = 5"#, "x: &x {a: 5, b: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m."<<" |= (.k = 5)"#, "x: &x {a: 2, b: 7, k: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#"with(.m."<<"; .k = 5)"#, "x: &x {a: 2, b: 7, k: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m."<<".k = 5 | .m."<<".k += 1"#, "x: &x {a: 2, b: 7, k: 6}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m."<<".k = .m.c"#, "x: &x {a: 2, b: 7, k: 3}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#"setpath(["m","<<","k"]; 5)"#, "x: &x {a: 2, b: 7, k: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#"delpaths([["m","<<","a"]])"#, "x: &x {b: 7}\nm:\n  !!merge <<: *x\n  c: 3\n"),
    ];
    check(DOC, &[], &rows)
}

#[test]
fn a_del_below_a_merge_key_reaches_the_source_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (r#"del(.m."<<".a)"#, "x: &x {b: 7}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#"del(.m."<<".a, .m.c)"#, "x: &x {b: 7}\nm:\n  !!merge <<: *x\n"),
        (r#"del(.m."<<"[] | select(. == 2))"#, "x: &x {b: 7}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#"del(.m."<<"[] | select(. == 99))"#, "x: &x {a: 2, b: 7}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m."<<".a = 5 | del(.m."<<".b)"#, "x: &x {a: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
    ];
    check(DOC, &[], &rows)
}

#[test]
fn an_update_body_writes_below_the_merge_key_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (r#".m |= (."<<".k = 5)"#, "x: &x {a: 2, b: 7, k: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#".m |= (."<<"[] = 5)"#, "x: &x {a: 5, b: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        (r#"with(.m; ."<<".k = 5 | .c = 9)"#, "x: &x {a: 2, b: 7, k: 5}\nm:\n  !!merge <<: *x\n  c: 9\n"),
        (r#".m |= del(."<<".a)"#, "x: &x {b: 7}\nm:\n  !!merge <<: *x\n  c: 3\n"),
    ];
    check(DOC, &[], &rows)
}

#[test]
fn an_item_of_a_merge_list_is_written_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (r#".m."<<"[0].k = 5"#, "x: &x {a: 2, k: 5}\ny: &y {b: 1}\nm:\n  !!merge <<: [*x, *y]\n  c: 3\n"),
        (r#".m."<<"[1].k = 5"#, "x: &x {a: 2}\ny: &y {b: 1, k: 5}\nm:\n  !!merge <<: [*x, *y]\n  c: 3\n"),
        (r#".m."<<"["1"].k = 5"#, "x: &x {a: 2}\ny: &y {b: 1, k: 5}\nm:\n  !!merge <<: [*x, *y]\n  c: 3\n"),
        (r#".m."<<"[].k = 5"#, "x: &x {a: 2, k: 5}\ny: &y {b: 1, k: 5}\nm:\n  !!merge <<: [*x, *y]\n  c: 3\n"),
        (r#".m."<<"[1][] = 5"#, "x: &x {a: 2}\ny: &y {b: 5}\nm:\n  !!merge <<: [*x, *y]\n  c: 3\n"),
        (r#"(.m."<<"[1].k | select(. == 99)) = 5"#, "x: &x {a: 2}\ny: &y {b: 1, k: null}\nm:\n  !!merge <<: [*x, *y]\n  c: 3\n"),
    ];
    check(LIST, &[], &rows)
}

#[test]
fn a_merge_of_a_merge_is_followed_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (r#".m."<<".b = 5"#, "{\"x\":{\"a\":2},\"y\":{\"a\":2,\"b\":5},\"m\":{\"a\":2,\"b\":5,\"c\":3}}\n"),
        (r#".m."<<".a = 5"#, "{\"x\":{\"a\":5},\"y\":{\"a\":5,\"b\":1},\"m\":{\"a\":5,\"b\":1,\"c\":3}}\n"),
        (r#".m."<<"."<<".a = 5"#, "{\"x\":{\"a\":5},\"y\":{\"a\":5,\"b\":1},\"m\":{\"a\":5,\"b\":1,\"c\":3}}\n"),
        (r#"del(.m."<<".b)"#, "{\"x\":{\"a\":2},\"y\":{\"a\":2},\"m\":{\"a\":2,\"c\":3}}\n"),
        (r#"del(.m."<<"."<<".a)"#, "{\"x\":{},\"y\":{\"b\":1},\"m\":{\"b\":1,\"c\":3}}\n"),
    ];
    check(CHAIN, JSON, &rows)
}

#[test]
fn a_merge_below_an_iteration_is_followed_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (r#".l[]."<<".k = 5"#, "x: &x {a: 2, k: 5}\nl:\n  - !!merge <<: *x\n    b: 1\n  - !!merge <<: *x\n    b: 2\n"),
        (r#".l[]."<<".a += 1"#, "x: &x {a: 4}\nl:\n  - !!merge <<: *x\n    b: 1\n  - !!merge <<: *x\n    b: 2\n"),
        (r#"(.l[] | select(.b == 1) | ."<<".k) = 5"#, "x: &x {a: 2, k: 5}\nl:\n  - !!merge <<: *x\n    b: 1\n  - !!merge <<: *x\n    b: 2\n"),
    ];
    check(ITEMS, &[], &rows)
}

#[test]
fn a_merge_reached_through_an_alias_is_followed_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (r#".y.k."<<".j = 5"#, "x: &x {a: 2, b: 7, j: 5}\no: &o\n  k:\n    !!merge <<: *x\n    c: 3\ny: *o\n"),
        (r#"del(.y.k."<<".a)"#, "x: &x {b: 7}\no: &o\n  k:\n    !!merge <<: *x\n    c: 3\ny: *o\n"),
        (r#"(.y.k."<<"[] | select(. == 99)) = 5"#, "x: &x {a: 2, b: 7}\no: &o\n  k:\n    !!merge <<: *x\n    c: 3\ny: *o\n"),
    ];
    check(ALIASED, &[], &rows)
}

#[test]
fn the_source_is_found_in_every_document_shape_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        ("x: &x {a: 2}\n<<: *x\nb: 1\n", JSON, r#"."<<".k = 5"#, "{\"x\":{\"a\":2,\"k\":5},\"a\":2,\"k\":5,\"b\":1}\n"),
        ("x: &x {a: 2}\n<<: *x\nb: 1\n", JSON, r#"del(."<<".a)"#, "{\"x\":{},\"b\":1}\n"),
        ("x: &x {a: 2}\nw: &w {a: 7}\nm: {<<: *x, c: 3, <<: *w}\n", JSON, r#".m."<<".k = 5 | [.x, .w]"#, "[{\"a\":2},{\"a\":7,\"k\":5}]\n"),
        ("x: &x {a: 2}\nm: {<<: *x, a: 7}\n", JSON, r#".m."<<".a = 5 | .x"#, "{\"a\":5}\n"),
        ("x: &x {}\nl: [{<<: *x}, {<<: *x}]\n", JSON, r#".l[]."<<".k += 1 | .x"#, "{\"k\":2}\n"),
        ("x: &x {a: 2, b: 7}\nm:\n  <<: *x\n  c: 3\n", JSON, r#".m."<<" = {"z": 1} | .m."<<".k = 5 | .x"#, "{\"a\":2,\"b\":7}\n"),
        ("x: &x {a: 2, b: 7}\nm:\n  <<: *x\n  c: 3\n", JSON, r#"del(.m."<<") | .m."<<".k = 5 | .x"#, "{\"a\":2,\"b\":7}\n"),
        ("x: &x {a: 2, b: 7}\nm:\n  <<: *x\n  c: 3\n", JSON, r#".m."<<".k = 5 | .m.k"#, "5\n"),
        ("x: &x {a: 2, b: 7}\nm:\n  <<: *x\n  c: 3\n", SPEC, r#".m."<<".k = 5"#, "x: &x {a: 2, b: 7, k: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"),
        ("x: &x {a: 2, b: 7}\nm:\n  <<: *x\n  c: 3\n", SPEC, r#"del(.m."<<".a)"#, "x: &x {b: 7}\nm:\n  !!merge <<: *x\n  c: 3\n"),
    ];
    for (doc, args, filter, want) in rows {
        check(doc, args, &[(filter, want)])?;
    }
    Ok(())
}

/// Where the source is not known the merge is still kept by a write that matches nothing (#9700): yq
/// adds `k: null` to `x` in the first row, and raises for the second.
#[test]
fn a_list_whose_item_is_not_known_keeps_the_merge_9704() -> Result<()> {
    let kept = LIST.replace("<<", "!!merge <<");
    let known = r#"(.m."<<"[0].k | select(. == 99)) = 5"#;
    check(LIST, SPEC, &[(known, &kept)])?;
    let list = r#"(.m."<<".k | select(. == 99)) = 5"#;
    check(LIST, &[], &[(list, &kept)])
}

#[test]
fn an_in_place_write_changes_the_source_9704() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    file.write_all(DOC.as_bytes())?;
    let (stdout, _, code) = run_yq_files(r#".m."<<".k = 5"#, &[file.path()], &["-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "x: &x {a: 2, b: 7, k: 5}\nm:\n  !!merge <<: *x\n  c: 3\n"
    );
    Ok(())
}

/// The layout read at a position does not speak for a mapping that a write put there.
#[test]
fn a_moved_or_replaced_mapping_does_not_reach_the_source_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        ("x: &x {a: 2}\nm: {<<: *x, b: 1}\n", r#".m |= pick(["b"]) | .m."<<".a = 9"#, "{\"a\":2}\n"),
        ("x: &x {a: 2}\nm: {<<: *x, b: 1}\n", r#".m |= pick(["b"]) | del(.m."<<".a)"#, "{\"a\":2}\n"),
        ("x: &x {a: 2}\nm: {<<: *x, b: 1}\n", r#".m |= with_entries(select(.key == "b")) | .m."<<".a = 9"#, "{\"a\":2}\n"),
        ("x: &x {a: 2}\nm: {<<: *x, b: 1}\n", r#".m = {"b": 1} | .m."<<".a = 9"#, "{\"a\":2}\n"),
        ("x: &x {a: 2}\nl: [{<<: *x, b: 1}, {c: 1}]\n", r#".l |= reverse | .l[0]."<<".a = 9"#, "{\"a\":2}\n"),
        ("x: &x {a: 2}\nl: [{<<: *x, b: 1}, {c: 1}]\n", r#".l = (.l | reverse) | .l[0]."<<".a = 9"#, "{\"a\":2}\n"),
        ("x: &x {a: 2}\nl: [{<<: *x, b: 1}, {c: 1}]\n", r#".l |= sort_by(.b) | del(.l[0]."<<".a)"#, "{\"a\":2}\n"),
        ("x: &x {}\nl: [{<<: *x}, {}]\n", r#".l |= reverse | .l[0]."<<".a = 9"#, "{}\n"),
        ("x: &x {a: 2}\nl: [{<<: *x, b: 1}, {c: 1}]\n", r#"del(.l[1]) | .l[0]."<<".a = 9"#, "{\"a\":9}\n"),
        ("x: &x {a: [1, 2, 3]}\nl: [{<<: *x}, {<<: *x}]\n", r#"del(.l[]."<<".a[0])"#, "{\"a\":[3]}\n"),
    ];
    for (doc, filter, want) in rows {
        check(doc, JSON, &[(&format!("{filter} | .x"), want)])?;
    }
    Ok(())
}

#[test]
fn an_index_past_a_skipped_list_item_names_no_other_9704() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        ("x: &x {a: 2}\ny: &y {b: 1}\nm: {<<: [*x, 5, *y]}\n", r#"del(.m."<<"[1].b)"#, "[{\"a\":2},{\"b\":1}]\n"),
        ("x: &x {a: 2}\ny: &y {b: 1}\nm: {<<: [*x, 5, *y]}\n", r#".m."<<"[1].b = 9"#, "[{\"a\":2},{\"b\":1}]\n"),
        ("x: &x {a: 2}\ny: &y {b: 1}\nm: {<<: [*x, 5, *y]}\n", r#".m."<<"[].a = 9"#, "[{\"a\":9},{\"b\":1,\"a\":9}]\n"),
        ("n: &n 5\nx: &x {a: 2}\ny: &y {b: 1}\nm: {<<: [*n, *x, *y]}\n", r#"del(.m."<<"[1].b)"#, "[{\"a\":2},{\"b\":1}]\n"),
        ("n: &n 5\nx: &x {a: 2}\ny: &y {b: 1}\nm: {<<: [*n, *x, *y]}\n", r#".m."<<"[0].a = 9"#, "[{\"a\":2},{\"b\":1}]\n"),
    ];
    for (doc, filter, want) in rows {
        check(doc, JSON, &[(&format!("{filter} | [.x, .y]"), want)])?;
    }
    Ok(())
}
