//! #9174: an update that sorts its node and then writes it orders alias keys by their anchor's
//! name, and a key the write adds stays last. Rows were captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "b: &aa xy\nc: &zz q\ne: {m: 1, *zz : 3, *aa : 2}\n";

fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

fn flow(e: &str) -> String {
    format!("b: &aa xy\nc: &zz q\ne: {{{e}}}\n")
}

#[test]
fn test_sort_keys_then_assign_orders_alias_keys_9174() -> Result<()> {
    let added = flow("*aa: 2, m: 1, *zz: 3, z: 1");
    let changed = flow("*aa: 2, m: 9, *zz: 3");
    let two = flow("*aa: 2, m: 1, *zz: 3, z: 1, a: 2");
    let comma = flow("*aa: 2, m: 2, *zz: 3, z: 1");
    let nested = flow("*aa: 2, m: 1, *zz: 3, y: {x: 1}");
    check(
        DOC,
        &[
            ("with(.e; sort_keys(.) | .z = 1)", &added),
            (".e |= (sort_keys(.) | .z = 1)", &added),
            (".e |= (sort_keys(.) | .z |= 1)", &added),
            ("with(.e; sort_keys(.) | .m = 9)", &changed),
            ("with(.e; sort_keys(.) | .z = 1 | .a = 2)", &two),
            ("with(.e; sort_keys(.) | .z = 1, .m += 1)", &comma),
            ("with(.e; sort_keys(.) | .y.x = 1)", &nested),
        ],
    )?;
    check(
        "b: &aa xy\nc: &zz q\ne:\n  m: 1\n  *zz : 3\n  *aa : 2\n",
        &[(
            "with(.e; sort_keys(.) | .z = 1)",
            "b: &aa xy\nc: &zz q\ne:\n  *aa : 2\n  m: 1\n  *zz : 3\n  z: 1\n",
        )],
    )
}

#[test]
fn test_sort_keys_then_delete_orders_alias_keys_9174() -> Result<()> {
    let z = flow("*aa: 2, m: 1, *zz: 3, z: 1");
    let (dz, dm) = (flow("*aa: 2, *zz: 3, z: 1"), flow("*aa: 2, *zz: 3, m: 9"));
    let pre = flow("*aa: 2, m: 1, z: 1, *zz: 3, y: 2");
    let (zd, zz) = (format!("{z}d: 1\n"), format!("{z}z: 1\n"));
    check(
        DOC,
        &[
            ("with(.e; sort_keys(.) | del(.m))", &flow("*aa: 2, *zz: 3")),
            ("with(.e; sort_keys(.) | del(.m) | .z = 1)", &dz),
            ("with(.e; sort_keys(.) | del(.m) | .m = 9)", &dm),
            ("with(.e; .z = 1 | sort_keys(.) | .y = 2)", &pre),
            (".d = 1 | with(.e; sort_keys(.) | .z = 1)", &zd),
            ("with(.e; sort_keys(.) | .z = 1) | .d = 1", &zd),
            (".. |= (sort_keys(.) | .z = 1)", &zz),
        ],
    )
}

#[test]
fn test_sort_keys_then_assign_in_each_mapping_9174() -> Result<()> {
    check(
        "n: &n zz\ng: [{p: 1, *n : 2}, {q: 0}]\n",
        &[(
            "with(.g[]; sort_keys(.) | .a = 1)",
            "n: &n zz\ng: [{*n: 2, p: 1, a: 1}, {q: 0, a: 1}]\n",
        )],
    )
}

/// A delete that can remove the sorted node shifts the items after it, so such a mapping is not
/// paired with the input's.
#[test]
fn test_sort_keys_then_delete_of_the_node_itself_9174() -> Result<()> {
    check(
        "n: &b c\ng: [{t: 1}, {t: 2, *b : 3, a: 0}]\n",
        &[(
            "with(.g[]; sort_keys(.) | del(select(.t == 1)))",
            "n: &b c\ng: [{a: 0, *b: 3, t: 2}]\n",
        )],
    )?;
    check(
        "n: &b c\ng: [{t: 1, *b : 1, a: 1}, {t: 2, *b : 3, a: 0}]\n",
        &[(
            "with(.g[0]; sort_keys(.) | del(.))",
            "n: &b c\ng: [{t: 2, *b: 3, a: 0}]\n",
        )],
    )
}
