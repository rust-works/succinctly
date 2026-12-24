//! #9174: a `.` after `sort_keys` changes nothing, so alias keys still sort by their anchor's name.
//! Rows captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// By name `aa` < `m` < `zz`; by text `zz`'s `q` comes before `aa`'s `xy`.
const DOC: &str = "b: &aa xy\nc: &zz q\ne: {m: 1, *zz : 3, *aa : 2}\n";
const SORTED: &str = "b: &aa xy\nc: &zz q\ne: {*aa: 2, m: 1, *zz: 3}\n";

#[test]
fn test_sort_keys_then_identity_orders_alias_keys_9174() -> Result<()> {
    let written = "b: &aa xy\nc: &zz q\ne: {*aa: 2, m: 1, *zz: 3, z: 1}\n";
    for (filter, expected) in [
        ("sort_keys(.e) | .", SORTED),
        (". | sort_keys(.e)", SORTED),
        ("(sort_keys(.e) | .) | .", SORTED),
        ("sort_keys(..) | .", SORTED),
        (".e |= sort_keys(.) | .", SORTED),
        (".e |= (sort_keys(.) | .)", SORTED),
        ("with(.e; sort_keys(.)) | .", SORTED),
        ("with(.e; . | sort_keys(.) | . | .z = 1) | .", written),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
