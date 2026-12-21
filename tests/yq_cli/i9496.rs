//! #9496: computed keys over `//`, `as`, or `+` kept losing position for a missing key, inside a
//! comma ahead of a non-position stage, or on a built value. Every row in `ROWS` and `ERR_ROWS`
//! was verified live against yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "m:\n  aa: &x {n: 1, a1: 2} # aa line\n  ab: {n: 3, a1: 4}\nr: n\narr: &a [10, 20] # arr line\nl: [{n: 5}]\nalias_aa: *x\nneg: -5\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    // Missing key on `//` or `as` (and alias) keeps parent's anchor, style, comments, and ancestry.
    ("(.m.aa // .m.ab)[\"zz\"] | parent | anchor", "\"x\"\n"),
    ("(.m.aa // .m.ab)[\"zz\"] | parent | [style, line_comment, line, path]", "[\"flow\",\"aa line\",2,[\"m\",\"aa\"]]\n"),
    ("(.m.aa // .m.ab)[\"zz\"] | parent(2) | [keys, (.aa | style)]", "[[\"aa\",\"ab\"],\"flow\"]\n"),
    ("(.m.aa // .m.ab)[\"zz\"] | [path, key, line, anchor]", "[[\"m\",\"aa\",\"zz\"],\"zz\",0,\"\"]\n"),
    ("(.m.aa as $v | $v)[\"zz\"] | parent | anchor", "\"x\"\n"),
    ("(.m.aa as $v | $v)[\"zz\"] | parent(2) | .aa | style", "\"flow\"\n"),
    ("(.m.zz // .m.aa)[\"zz\"] | parent | anchor", "\"x\"\n"),
    ("(.alias_aa // .m.ab)[\"zz\"] | parent | [path, anchor, style]", "[[\"m\",\"aa\"],\"x\",\"flow\"]\n"),
    ("(.m.aa // .m.ab)[.r + \"z\"] | parent | [anchor, style]", "[\"x\",\"flow\"]\n"),
    ("(.m.aa // .m.ab)[.r + \"z\"] | parent(2) | .aa | style", "\"flow\"\n"),
    ("(.m.aa as $v | $v)[.r + \"z\"] | parent | anchor", "\"x\"\n"),
    ("(.m.aa // .m.ab)[.missing] | parent | anchor", "\"x\"\n\"x\"\n"),
    ("(.arr // .l)[5] | parent | [length, style, anchor]", "[6,\"flow\",\"a\"]\n"),
    // `//` or `as` inside a comma ahead of stages that read no position.
    ("(.m.aa, (.m.zz // .m.ab))[.r] | parent(2) | .aa | style", "\"flow\"\n\"flow\"\n"),
    ("(.m.aa, (.m.ab as $v | $v))[.r] | parent(2) | .aa | style", "\"flow\"\n\"flow\"\n"),
    ("(.m.aa, (.m.zz // .m.ab))[\"zz\"] | parent | anchor", "\"x\"\n\"\"\n"),
    ("(.m.aa, (.m.zz // .m.ab))[.r + \"z\"] | parent(2) | .aa | style", "\"flow\"\n\"flow\"\n"),
    ("(.m.aa, (.m.zz // {\"n\": 9}))[.r] | parent | path", "[\"m\",\"aa\"]\n[]\n"),
    ("(.m.aa, (.m.zz // {\"n\": 9}))[.r] | parent(2) | .aa | style", "\"flow\"\n"),
    // Built targets (`+`, `*`, `del`, alias, wildcard, container-major, `?`, shadowed `as`).
    ("(.m.aa + {})[.r] | parent | keys", "[\"n\",\"a1\"]\n"),
    ("((.m.aa + {})[.r] | parent | keys | length) == 2", "true\n"),
    ("(.m.aa + {})[.r]? | parent | keys", "[\"n\",\"a1\"]\n"),
    ("(.m.aa + {\"z\": 9})[\"z\"] | parent | keys", "[\"n\",\"a1\",\"z\"]\n"),
    ("(.m.aa + {\"n\": 99})[.r] | parent | .n", "99\n"),
    ("(.m.aa + {\"n\": 99})[.r] | parent(2) | .aa.n", "1\n"),
    ("(.m.aa + {})[.r] | parent | [path, anchor, style, line_comment]", "[[\"m\",\"aa\"],\"x\",\"flow\",\"aa line\"]\n"),
    ("(.m.aa + {})[.r] | parent(2) | [keys, path]", "[[\"aa\",\"ab\"],[\"m\"]]\n"),
    ("(.m.aa + {})[\"zz\"] | parent | keys", ""),
    ("(.m.aa + {})[.r] | [path, key]", "[[\"m\",\"aa\",\"n\"],\"n\"]\n"),
    ("(.alias_aa + {})[.r] | parent | [path, anchor, alias, style]", "[[\"m\",\"aa\"],\"x\",\"\",\"flow\"]\n"),
    ("(.m.aa + {\"a2\": 9})[\"a\" + \"*\"] | parent | keys", "[\"n\",\"a1\",\"a2\"]\n[\"n\",\"a1\",\"a2\"]\n"),
    ("(.m.aa * {\"z\": 9})[.r] | parent | [keys, anchor, style]", "[[\"n\",\"a1\",\"z\"],\"\",\"flow\"]\n"),
    ("({} + .m.aa)[.r] | parent | [keys, path]", "[[\"n\",\"a1\"],[]]\n"),
    ("({} + .m.aa)[.r] | parent(2) | path", ""),
    ("(del(.m.aa.a1) | .m.aa)[.r] | parent | keys", "[\"n\"]\n"),
    ("(.m.aa, (.m.ab + {}))[.r, \"a1\"] | parent | path", "[\"m\",\"aa\"]\n[\"m\",\"aa\"]\n[\"m\",\"ab\"]\n[\"m\",\"ab\"]\n"),
    ("(.m.zz // (.m.ab + {}))[.r] | parent | path", "[\"m\",\"ab\"]\n"),
    (".m.ab as $v | (.m.zz as $v | $v + {})[.r] | parent | path", "[\"m\",\"ab\"]\n"),
    ("(.m.aa + {})[.missing] | parent | keys", "[\"n\",\"a1\"]\n[\"n\",\"a1\"]\n"),
    ("([10, 20] + [30])[5] | parent | length", "6\n"),
    ("(.arr + [])[.arr[5] | 0] | parent | length", "2\n"),
];

/// (filter, expected stderr substring).
#[rustfmt::skip]
const ERR_ROWS: &[(&str, &str)] = &[
    ("(.arr + [30])[.neg] | parent | length", "index [-5] out of range"),
    ("(.arr + [30])[.neg]? | parent | length", "index [-5] out of range"),
    ("(.m.aa + {})[error(\"e\")] | parent", "Error: e"),
    ("(.m.aa, (.m.ab + error(\"e\")))[.r] | parent | keys", "Error: e"),
    ("(.m.aa, (.m.ab + {}))[.r] | parent | error(\"e\")", "Error: e"),
];

#[test]
fn computed_key_missing_comma_and_built_keep_position_9496() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DOC, &["-o", "json", "-I", "0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    for (filter, needle) in ERR_ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DOC, &["-o", "json", "-I", "0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains(needle), "{filter}: {stderr}");
    }
    // #2435: a missing-key read does not fabricate a `null` entry in its parent mapping.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.m.aa // .m.ab)[\"zz\"] | parent | keys",
        DOC,
        &["-o", "json", "-I", "0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("[\"n\",\"a1\"]\n", 0), "{stderr}");
    Ok(())
}
