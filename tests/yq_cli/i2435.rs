//! #2435 (the numeric-index slice): a numeric index that lands on an existing mapping member names
//! it by the matched key's own value, as a name does (#2801): `key` and `path` answer the string
//! for a quoted key (`"5":`) and the number for a plain one (`7:`), and the index when no member
//! has that text. Every row is captured from yq v4.53.3 (`-o=json -I=0`).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: {k: 1, \"5\": five}\nb: {k: 1}\nq: {\"5\": five, 7: seven, 0x10: h, \"x\": y}\nf: {1.5: x, 1.0: y, 1e3: z}\nt: {!!str 5: s, !!int \"6\": i}\n";
const ARGS: &[&str] = &["-o=json", "-I=0"];

/// `(filter, output)`.
const ROWS: &[(&str, &str)] = &[
    // A quoted key is a string: `key`, `path`, and the tag of each.
    (".a[5] | key", "\"5\"\n"),
    (".a[5] | path", "[\"a\",\"5\"]\n"),
    (".a | .[5] | path", "[\"a\",\"5\"]\n"),
    (".a[5] | [key, path]", "[\"5\",[\"a\",\"5\"]]\n"),
    (".a[5] | key | tag", "\"!!str\"\n"),
    (".q[5] | path", "[\"q\",\"5\"]\n"),
    ("(.a[5], .q[7]) | key", "\"5\"\n7\n"),
    // A plain number key stays the number, whatever its spelling (`0x10` is 16).
    (".q[7] | key", "7\n"),
    (".q[7] | path", "[\"q\",7]\n"),
    (".q[16] | path", "[\"q\",16]\n"),
    // A float key is a string to `path` (its spelling), as a name is; a tag decides the rest.
    (".f[1.5] | path", "[\"f\",\"1.5\"]\n"),
    (".f[1.0] | path", "[\"f\",\"1.0\"]\n"),
    (".f[1e3] | path", "[\"f\",\"1e3\"]\n"),
    (".t[5] | key", "\"5\"\n"),
    (".t[5] | path", "[\"t\",\"5\"]\n"),
    (".t[6] | path", "[\"t\",6]\n"),
    // No member with that text: the index is the component, as before.
    (".b[5] | key", "5\n"),
    (".b[5] | path", "[\"b\",5]\n"),
    // What a component is not: the position, the value and a write still find the member.
    (".a[5]", "\"five\"\n"),
    (".a[5] | parent | key", "\"a\"\n"),
    (".a[5] |= (. | key)", "{\"a\":{\"k\":1,\"5\":\"5\"},\"b\":{\"k\":1},\"q\":{\"5\":\"five\",\"7\":\"seven\",\"0x10\":\"h\",\"x\":\"y\"},\"f\":{\"1.5\":\"x\",\"1.0\":\"y\",\"1e3\":\"z\"},\"t\":{\"5\":\"s\",\"6\":\"i\"}}\n"),
    // The bound form always read the key node.
    (".a[5] as $x | $x | key", "\"5\"\n"),
];

#[test]
fn test_a_numeric_index_names_the_matched_key_by_its_own_value_2435() -> Result<()> {
    for (filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, DOC, ARGS)?;
        assert_eq!(code, 0, "exit code of {filter:?}");
        assert_eq!(&stdout, want, "{filter:?}");
    }
    Ok(())
}

/// What still differs, pinned so a change to it is a decision: a mapping a filter built, or one read
/// inside `map(...)` or behind an `as` binding after a pipe, keeps no key types, so a numeric index
/// into it names its member by the index (yq: `"5"` for a quoted key).
/// Each row is `(filter, what succinctly prints, what yq prints)`.
#[test]
fn test_a_computed_mappings_key_types_stay_recorded_2435() -> Result<()> {
    let rows: &[(&str, &str, &str)] = &[
        ("(.a | . + {}) | .[5] | key", "5\n", "\"5\"\n"),
        (
            "(.a | . + {}) | .[5] | path",
            "[\"a\",5]\n",
            "[\"a\",\"5\"]\n",
        ),
        ("[.a] | map(.[5] | key)", "[5]\n", "[\"5\"]\n"),
        (".a | .[5] as $v | $v | key", "5\n", "\"5\"\n"),
    ];
    for (filter, ours, yq) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, ARGS)?;
        assert_eq!(code, 0, "exit code of {filter:?}");
        assert_eq!(&stdout, ours, "{filter:?}");
        assert_ne!(
            ours, yq,
            "{filter:?} now matches yq: drop it from the limitations"
        );
    }
    Ok(())
}

/// #2435 (absent-path `parent` / `parent(n)` vivification): walking up from an absent position
/// synthesizes the vivified containers without mutating the shared source document. Every row is
/// captured live from `/Users/jky/.local/bin/yq` v4.53.3.
#[test]
fn test_absent_path_parent_vivifies_2435() -> Result<()> {
    let base = "a: {}\nz: [1]\n";
    #[rustfmt::skip]
    let base_rows: &[(&str, &str)] = &[
        (".a.b | parent", r#"{"b":null}"#),
        (".a.b | parent | parent", r#"{"a":{"b":null},"z":[1]}"#),
        (".a.b.c | parent", r#"{"c":null}"#),
        (".a.b.c | parent | parent", r#"{"b":{"c":null}}"#),
        (".a.b.c | parent(2)", r#"{"b":{"c":null}}"#),
        (".a.b.c | parent(3)", r#"{"a":{"b":{"c":null}},"z":[1]}"#),
        (".a.b.c | parent(4)", ""),
        (".a.b.c | parent(0)", "null"),
        (".x.y | parent", r#"{"y":null}"#),
        (".x.y | parent | parent", r#"{"a":{},"z":[1],"x":{"y":null}}"#),
        (".z[5] | parent", "[1,null,null,null,null,null]"),
        (".z[5] | parent | parent", r#"{"a":{},"z":[1,null,null,null,null,null]}"#),
        (".z[3].foo | parent", r#"{"foo":null}"#),
        (".z[3].foo | parent | parent", r#"[1,null,null,{"foo":null}]"#),
        (".a.b | parent | key", r#""a""#),
        (".a.b | parent | path", r#"["a"]"#),
        ("[.a.b | parent]", r#"[{"b":null}]"#),
        (".a.b | parent | .b", "null"),
        (".a.b | parent | .b | parent", r#"{"b":null}"#),
        (".a.b | parent | parent | .a", r#"{"b":null}"#),
        (".a.b? | parent", r#"{"b":null}"#),
        (".a.b[2] | parent", "[null,null,null]"),
        (".a.b[2] | parent | parent | parent", r#"{"a":{"b":[null,null,null]},"z":[1]}"#),
    ];
    for (filter, want) in base_rows {
        let (stdout, code) = run_yq_stdin(filter, base, ARGS)?;
        assert_eq!((stdout.trim(), code), (*want, 0), "{filter:?}");
    }
    #[rustfmt::skip]
    let other_rows: &[(&str, &str, &str)] = &[
        ("a: {x: 1}\n", ".a[5] | parent", r#"{"x":1,"5":null}"#),
        ("a: {x: 1}\n", ".a[5] | parent | parent", r#"{"a":{"x":1,"5":null}}"#),
        ("a: {x: 1}\n", ".a[5] | [path, parent, key]", r#"[["a",5],{"x":1,"5":null},5]"#),
        ("a: 1\n", ".a.b | parent", ""),
        ("a: null\n", ".a.b | parent", r#"{"b":null}"#),
        ("a: null\n", ".a.b | parent | parent", r#"{"a":{"b":null}}"#),
        ("a: null\n", ".a[2] | parent", "[null,null,null]"),
        ("a: ~\n", ".a.b | parent", r#"{"b":null}"#),
        ("a: ~\n", ".a.b | parent | parent", r#"{"a":{"b":null}}"#),
        ("a:\n", ".a.b | parent", r#"{"b":null}"#),
        ("a:\n", ".a.b | parent | parent", r#"{"a":{"b":null}}"#),
        ("null\n", ".a.b | parent", r#"{"b":null}"#),
        ("a: {b: 1}\n", ".a.x.y | tostring | parent(3)", r#"{"a":{"b":1,"x":{"y":null}}}"#),
        ("a: {b: 1}\n", "(.a.x | parent) | tostring | parent", r#"{"a":{"b":1,"x":null}}"#),
        ("a: {b: 1}\n", "(.a.x | parent) | key | parent", r#"{"a":{"b":1,"x":null}}"#),
        ("a: [{b: 1}]\n", ".a[0].x | [path, parent(2)]", r#"[["a",0,"x"],[{"b":1,"x":null}]]"#),
        ("a: [{b: 1}, {c: 2}]\n", ".a[1:][0].missing | parent", r#"{"c":2,"missing":null}"#),
        ("a: [{b: 1}, {c: 2}]\n", ".a[1:][0].missing | parent(2)", r#"[{"c":2,"missing":null}]"#),
        ("a: [{b: 1}, {c: 2}]\n", ".a[1:][0].missing | parent(3)", r#"{"a":[{"b":1},{"c":2}]}"#),
        ("a: [{b: 1}, {c: 2}]\n", ".a[1:][0].missing | [path, parent, parent(2), parent(3)]", r#"[["a",0,"missing"],{"c":2,"missing":null},[{"c":2,"missing":null}],{"a":[{"b":1},{"c":2}]}]"#),
    ];
    for (doc, filter, want) in other_rows {
        let (stdout, code) = run_yq_stdin(filter, doc, ARGS)?;
        assert_eq!((stdout.trim(), code), (*want, 0), "{filter:?} on {doc:?}");
    }
    for (doc, filter, args, want) in [
        (
            "a: {k: 1}\n---\nz: {}\n",
            ".a.b | parent",
            &["ea", "-o=json", "-I=0"][..],
            "{\"k\":1,\"b\":null}\n{\"b\":null}\n",
        ),
        (base, ".a.b | parent", &[][..], "b: null\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter:?} on {doc:?}");
    }
    for (filter, needle) in [
        (
            ".z[-5] | parent",
            "index [-5] out of range, array size is 1",
        ),
        (
            ".a.b[-1] | parent",
            "index [-1] out of range, array size is 0",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, base, ARGS)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter:?}: {stderr}");
        assert!(stderr.contains(needle), "{filter:?}: {stderr}");
    }
    Ok(())
}
