//! #9215: a `del` at an index from a variable (`.n as $i | del(.d[$i])`) printed the items after the deleted
//! one with the comment, quotes, anchor and tag of the slot they moved into. Every row was captured from
//! yq v4.53.3.
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n";
const TAGGED: &str = "n: 0\nd: [!!null a, null, !!null b, !!bool c]\nz: !!null z1\n";
const ALIASED: &str = "n: 1\nb: &b\n  - x # cx\n  - \"y\" # cy\n  - &q 'z' # cz\nc: *b\ne: *q\n";

#[test]
fn a_del_at_an_index_from_a_variable_keeps_each_items_presentation_9215() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, ".n as $i | del(.d[$i])", "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, ".n as $i | del(.d[$i - 1], .m)", "n: 1 # cn\nneg: -1\nd:\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\n"),
        (DOC, ".n as $i | .neg as $j | del(.d[$i], .d[$j])", "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  - 'c' # cc\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "(.neg - 1) as $i | del(.d[$i])", "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "(.d | length) as $n | del(.d[$n - 2])", "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "(.d[] | select(. == \"b\") | key) as $i | del(.d[$i])", "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, ".s as $k | del(.m[$k], .d[0])", "n: 1 # cn\nneg: -1\nd:\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n"),
        (DOC, ".d[1] as $v | del(.d[] | select(. == $v))", "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, ".n as $i | .n = 2 | del(.d[$i]) | .z = 1", "n: 2 # cn\nneg: -1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\nz: 1\n"),
        (DOC, ".z = 3 | .n as $i | del(.d[$i])", "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\nz: 3\n"),
        (DOC, "(.n as $i | del(.d[$i])) | .z = 1", "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\nz: 1\n"),
        (DOC, ".neg as $i | .d += [\"q\"] | del(.d[$i - 1])", "n: 1 # cn\nneg: -1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\n  - q\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, ".neg as $i | del(.d[0]) | del(.d[$i])", "n: 1 # cn\nneg: -1\nd:\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, ".n as $i | .n = $i + 1 | del(.d[$i])", "n: 2 # cn\nneg: -1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ns: k1\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (TAGGED, ".n as $i | del(.d[$i])", "n: 0\nd: [null, !!null b, !!bool c]\nz: !!null z1\n"),
        (TAGGED, ".n as $i | del(.d[$i + 1], .z)", "n: 0\nd: [!!null a, !!null b, !!bool c]\n"),
        (TAGGED, ".n as $i | .n += 1 | del(.d[$i])", "n: 1\nd: [null, !!null b, !!bool c]\nz: !!null z1\n"),
        (ALIASED, ".n as $i | del(.b[$i])", "n: 1\nb: &b\n  - x # cx\n  - &q 'z' # cz\nc: *b\ne: *q\n"),
        (ALIASED, ".n as $i | del(.b[$i - 1], .e)", "n: 1\nb: &b\n  - \"y\" # cy\n  - &q 'z' # cz\nc: *b\n"),
    ];
    for &(doc, filter, expected) in rows {
        let res = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            res,
            (expected.into(), String::new(), 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}
