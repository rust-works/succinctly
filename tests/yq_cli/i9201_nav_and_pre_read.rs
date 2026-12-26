//! #9201: alias-bound variables follow writes below navigated stages (at or above the anchor or
//! alias) and writes preceded by or targeting reads of the variable. Every expected output was
//! captured live from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str =
    "a: &x [1, 2]\nc: *x\ne: &m {p: 1, q: [4]}\nf: *m\nl: [*x, *m]\ns: &s 1\nt: *s\nz: 0\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn test_9201_writes_below_navigated_stages() -> Result<()> {
    for (doc, rows) in [
        (DOC, &[
            (".c as $v | .a | .[0] = 7 | $v[0]", "7\n"), (".c as $v | .c | .[0] = 7 | $v[0]", "7\n"),
            (".c as $v | .a | . = 99 | . = 100 | $v", "100\n"), (".c as $v | .c | . = 99 | $v", "[1,2]\n"),
            (".c as $v | .c | . = [1, 2] | .[0] = 7 | $v", "[1,2]\n"), (".c as $v | .l | .[0][0] = 7 | $v[0]", "7\n"),
            (".c as $v | .l | .[0] = 99 | $v", "[1,2]\n"), (".f as $v | .e | .p = 7 | $v.p", "7\n"),
            (".c as $v | .a | del(.[0]) | $v", "[2]\n"), (".c as $v | .a | explode(.) | .[0] = 7 | $v[0]", "7\n"),
            (".c as $v | (.a | .[0] = 7) | .[1] = 8 | $v", "[7,8]\n"), (".c as $v | .z = 1 | .a | .[0] = 7 | $v[0]", "7\n"),
            (".c as $v | .a[0] = 5 | .c | .[0] = 7 | $v[0]", "7\n"), (".c as $v | .c = [8, 9] | .c | .[0] = 7 | $v[0]", "1\n"),
            (".c as $v | .z | . = 1 | $v[0]", "1\n"), (".c as $v | .a |= (select(true) | .[0] = 7) | $v[0]", "7\n"),
            (".c as $v | with(.a; . | .[0] = 7) | $v[0]", "7\n"), (".c as $v | . * {\"q\": 1} | .a[0] = 7 | $v[0]", "1\n"),
            // Bound to anchor itself: keeps bound snapshot.
            (".a as $v | .a | .[0] = 7 | $v[0]", "1\n"),
        ][..]),
        ("a: &x [1, 2]\nc: *x\nd: {p: *x}\nz: 0\n", &[(".d as $v | .a | .[0] = 7 | $v.p", "[7,2]\n")][..]),
    ] { check(doc, rows)?; }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn test_9201_pre_reads_target_reads_and_empty_reemit_probes() -> Result<()> {
    for (doc, rows) in [
        (DOC, &[
            (".c as $v | select($v[0] == 1) | .a[0] = 7 | $v[0]", "7\n"),
            (".c as $v | with(select($v[0] == 1); .a[0] = 7) | $v[0]", "7\n"),
            (".c as $v | with(select($v[0] == 2); .a[0] = 7) | $v", "[1,2]\n"),
            (".c as $v | .a[$v[0]] = 9 | $v", "[1,9]\n"), (".c as $v | .a[0] = $v[1] | $v", "[2,2]\n"),
            (".c as $v | .z = $v[1] | .a[0] = 7 | $v[0]", "7\n"), (".c as $v | .z = $v[1] | .a[0] = 7 | .z", "2\n"),
            (".c as $v | .a[0] = 7 | select($v[0] == 7) | .a[1] = 8 | $v", "[7,8]\n"),
            (".c as $v | select($v[0] == 1) | .c = \"k\" | .a[0] = 7 | $v[0]", "7\n"),
            (".c as $v | select($v[0] == 1) | .a[0] = 7 | del(.a) | $v[0]", "7\n"),
            (".a as $v | select($v[0] == 1) | .a[0] = 7 | $v[0]", "1\n"),
            (".c as $v | select($v[0] == 1) | .a[0] = 7 | .z | select(false) | $v[0]", "7\n2\n"),
            (".c as $v | select($v[0] == 2) | .a[0] = 7 | .z | select(false) | $v[0]", "1\n2\n"),
            (".c as $v | .a[0] = 7 | .z | (select($v[0] == 1) | 3)", "3\n"),
            (".c as $v | .z | select(select($v[0] == 1) | 3)", "0\n"),
            (".c as $v | .a[0] = 7 | [.z | select($v[0] == 1) | [.] | select(length == 0)]", "[[]]\n"),
            (".c as $v | .a[0] = 7 | [.z | select($v[0] == 7) | [.] | select(length == 0)]", "[]\n"),
            (".c as $v | select(.z | select($v[0] == 2) | [.] | select(length == 0)) | .a[0] = 7 | $v[0]", "7\n"),
            (".c as $v | select(.z | select($v[0] == 1) | [.] | select(length == 0)) | .a[0] = 7 | $v[0]", "1\n2\n"),
        ][..]),
        ("a: &x [1, 2]\nc: *x\nz: 0\n", &[
            (".c as $v | .a[0] = 7 | map_values(select($v[0] == 7) | [.] | select(.[0] == null)) | [.]", "[{\"a\":[7,2],\"c\":[7,2],\"z\":0}]\n"),
        ][..]),
        ("a: &x [1, 2]\nc: *x\ny: &y [5]\nd: {a: *y, b: *y}\n", &[
            (".c as $v | .z = $v[1] | .a[0] = 7 | .d | $v", "[7,2]\n"),
            (".c as $v | select($v[0] == 1) | .a[0] = 7 | .d | $v", "[7,2]\n"),
        ][..]),
        ("a: &x [1, 2]\nc: *x\nd: {p: *x}\nz: 0\n", &[
            (".d as $v | select($v.p[0] == 1) | .a[0] = 7 | $v.p[0]", "7\n"),
            (".d as $v | select($v.p[0] == 1) | .a[0] = 7 | .z | select(false) | {\"k\": 5}", "{\"k\":5}\n"),
        ][..]),
    ] { check(doc, rows)?; }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn test_9201_nav_and_pre_read_multidoc_yaml_and_errors() -> Result<()> {
    check("a: &x [1, 2]\nc: *x\n---\na: &x [10, 20]\nc: *x\n", &[
        (".c as $v | .a | .[0] = 7 | $v[0]", "7\n7\n"),
        (".c as $v | select($v[0] == 1) | .a[0] = 7 | $v[0]", "7\n10\n20\n"),
    ])?;
    for f in [".c as $v | .a | .[0] = 7 | $v[0]", ".c as $v | select($v[0] == 1) | .a[0] = 7 | $v[0]", ".c as $v | with(select($v[0] == 1); .a[0] = 7) | $v[0]"] {
        let (out, code) = run_yq_stdin(f, DOC, &[])?;
        assert_eq!((code, out.as_str()), (0, "7\n"), "{f}");
    }
    assert_ne!(run_yq_stdin(".c as $v | select($v[0] == 1) | .a[0] = error(\"boom\") | $v[0]", DOC, &["-o=json", "-I=0"])?.1, 0);
    Ok(())
}
