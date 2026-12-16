//! #9022: a variable bound to a constructed value is a new node, so writing it over an alias
//! replaces the alias, even where it equals the anchor's value.
//!
//! Every expectation was captured from pinned yq v4.53.3 (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\nx: 7\n";

const ROWS: &[(&str, &str)] = &[
    (
        r#"{"d": 1, "e": 2} as $x | .c = $x | .c.d = 9"#,
        r#"{"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":7}"#,
    ),
    (
        r#".x = 1 | {"d": 1, "e": 2} as $x | .c = $x | .c.d = 9"#,
        r#"{"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":1}"#,
    ),
    (
        r#"{"d": 1, "e": 2} as $x | .c2 = 1 | .c = $x | .c.d = 9"#,
        r#"{"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":1,"x":7}"#,
    ),
    (
        r#"{"d": 1, "e": 2} as $x | .c |= $x | .c.d = 9"#,
        r#"{"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":7}"#,
    ),
    (
        r#"({"d": 1, "e": 2}) as $x | .c = $x | .b.d = 8"#,
        r#"{"b":{"d":8,"e":2},"c":{"d":1,"e":2},"c2":{"d":8,"e":2},"x":7}"#,
    ),
    (
        r#"({"d": 1, "e": 2} + {}) as $x | .c = $x | .c.d = 9"#,
        r#"{"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":7}"#,
    ),
    (
        r#"({"d": 1, "e": 2} | select(true)) as $x | .c = $x | .c.d = 9"#,
        r#"{"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":7}"#,
    ),
    (
        r#"({"d": 1, "e": 2} // 1) as $x | .c = $x | .c.d = 9"#,
        r#"{"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":7}"#,
    ),
    // A variable bound to the alias node itself still links.
    (
        r#".c2 as $x | .c = $x | .c.d = 9"#,
        r#"{"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":7}"#,
    ),
];

#[test]
fn a_constructed_variable_replaces_an_alias_9022() -> Result<()> {
    for (filter, out) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A constructed variable stays parentless in `del`, as it was before the tag.
const DEL_ROWS: &[(&str, &str)] = &[
    (r#"{"k":1} as $v | del($v, .a)"#, r#"{"e":[1],"z":2}"#),
    (r#"{"k":1} as $v | del(.a, $v)"#, r#"{"a":1,"e":[1],"z":2}"#),
    (
        r#"{"k":1} as $v | del(.a, (.e[] | $v))"#,
        r#"{"a":1,"e":[1],"z":2}"#,
    ),
    (r#"[1] as $v | del($v, .a)"#, r#"{"e":[1],"z":2}"#),
    (r#"[1] as $v | del(.a, $v, .z)"#, r#"{"a":1,"e":[1]}"#),
    (
        r#"{"k":1} as $v | $v as $w | del($w, .a)"#,
        r#"{"e":[1],"z":2}"#,
    ),
];

#[test]
fn a_constructed_variable_is_still_parentless_in_del_9022() -> Result<()> {
    for (filter, out) in DEL_ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "a: 1\ne: [1]\nz: 2\n", &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
