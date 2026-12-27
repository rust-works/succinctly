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

/// Mappings built or merged by a filter (`+`, `*`, object construction, `del`, `pick`,
/// `with_entries`), read inside `map(...)`/`map_values(...)`, or bound behind `as` after a pipe
/// keep their key types (`KeyNotes`), so a numeric index into them names a matched member by the
/// key's own value as yq v4.53.3 does (`-o=json -I=0`).
#[test]
fn test_a_computed_mappings_key_types_stay_recorded_2435() -> Result<()> {
    let rows: &[(&str, &str)] = &[
        // Previously pinned computed-mapping, `map(...)`, and post-pipe `as` cases.
        ("(.a | . + {}) | .[5] | key", "\"5\"\n"),
        ("(.a | . + {}) | .[5] | path", "[\"a\",\"5\"]\n"),
        ("(.a | . + {}) | .[5] | key | tag", "\"!!str\"\n"),
        ("(.a | . + {}) | .[5] | key | line", "1\n"),
        (
            "(.a | . + {}) | .[5] | parent | [key, path]",
            "[\"a\",[\"a\"]]\n",
        ),
        ("[.a] | map(.[5] | key)", "[\"5\"]\n"),
        (".a | .[5] as $v | $v | key", "\"5\"\n"),
        // Built, merged, and constructed mappings.
        (
            "(.a | . + {\"x\": 1}) | .[5] | [key, path]",
            "[\"5\",[\"a\",\"5\"]]\n",
        ),
        ("({} + .a) | .[5] | [key, path]", "[\"5\",[\"5\"]]\n"),
        ("(.a * {}) | .[5] | [key, path]", "[\"5\",[\"a\",\"5\"]]\n"),
        ("(.a * .q) | .[5] | [key, path]", "[\"5\",[\"a\",\"5\"]]\n"),
        ("(.a * .q) | .[7] | [key, path]", "[7,[\"a\",7]]\n"),
        ("(.q * .a) | .[5] | [key, path]", "[\"5\",[\"q\",\"5\"]]\n"),
        ("(.q * .a) | .[7] | [key, path]", "[7,[\"q\",7]]\n"),
        ("(.q | . + {}) | .[7] | [key, path]", "[7,[\"q\",7]]\n"),
        ("(.q | . + {}) | .[7] | key | tag", "\"!!int\"\n"),
        ("(.q | . + {}) | .[7] | key | line", "3\n"),
        ("(.q | . + {}) | .[16] | [key, path]", "[16,[\"q\",16]]\n"),
        (
            "(.f | . + {}) | .[1.5] | [key, path]",
            "[1.5,[\"f\",\"1.5\"]]\n",
        ),
        (
            "(.f | . + {}) | .[1.0] | [key, path]",
            "[1.0,[\"f\",\"1.0\"]]\n",
        ),
        (
            "(.f | . + {}) | .[1e3] | [key, path]",
            "[1e3,[\"f\",\"1e3\"]]\n",
        ),
        (
            "(.t | . + {}) | .[5] | [key, path]",
            "[\"5\",[\"t\",\"5\"]]\n",
        ),
        ("(.t | . + {}) | .[6] | [key, path]", "[6,[\"t\",6]]\n"),
        ("(.b | . + {}) | .[5] | [key, path]", "[5,[\"b\",5]]\n"),
        ("(.b | . + {}) | .[1.5] | key", "1.5\n"),
        (
            "{\"-5\": \"s\"} | .[-5] | [key, path]",
            "[\"-5\",[\"-5\"]]\n",
        ),
        ("{-5: \"i\"} | .[-5] | [key, path]", "[-5,[-5]]\n"),
        (
            "5 as $k | (.b | . + {})[$k] | [key, path]",
            "[5,[\"b\",5]]\n",
        ),
        (
            "{\"5\": \"five\", 7: \"seven\"} | .[5] | [key, path]",
            "[\"5\",[\"5\"]]\n",
        ),
        (
            "{\"5\": \"five\", 7: \"seven\"} | .[7] | [key, path]",
            "[7,[7]]\n",
        ),
        ("{\"5\": \"five\"} | .[5] | key | tag", "\"!!str\"\n"),
        ("{5: \"five\"} | .[5] | key | tag", "\"!!int\"\n"),
        // Type-changing overrides in `+` and `*`.
        (
            "(.a | . + {\"5\": \"override\"}) | .[5] | key | tag",
            "\"!!str\"\n",
        ),
        (
            "(.a | . + {5: \"override\"}) | .[5] | [key, path]",
            "[5,[\"a\",5]]\n",
        ),
        (
            "(.a | . + {5: \"override\"}) | .[5] | key | tag",
            "\"!!int\"\n",
        ),
        (
            "(.q | . + {\"7\": \"override\"}) | .[7] | [key, path]",
            "[\"7\",[\"q\",\"7\"]]\n",
        ),
        (
            "(.q | . + {\"7\": \"override\"}) | .[7] | key | tag",
            "\"!!str\"\n",
        ),
        (
            "(.q | . + {7: \"override\"}) | .[7] | key | tag",
            "\"!!int\"\n",
        ),
        (
            "(.a * {5: \"override\"}) | .[5] | [key, path]",
            "[5,[\"a\",5]]\n",
        ),
        ("(.a * {5: \"override\"}) | .[5] | key | tag", "\"!!int\"\n"),
        (
            "(.q * {\"7\": \"override\"}) | .[7] | [key, path]",
            "[\"7\",[\"q\",\"7\"]]\n",
        ),
        (
            "(.q * {\"7\": \"override\"}) | .[7] | key | tag",
            "\"!!str\"\n",
        ),
        // `del`, `pick`, `with_entries`, and computed bracket keys on built mappings.
        (
            "(.a | del(.k)) | .[5] | [key, path]",
            "[\"5\",[\"a\",\"5\"]]\n",
        ),
        (
            "(.a | pick([\"5\"])) | .[5] | [key, path]",
            "[\"5\",[\"a\",\"5\"]]\n",
        ),
        ("(.q | pick([7])) | .[7] | [key, path]", "[7,[\"q\",7]]\n"),
        (
            "(.a | with_entries(.)) | .[5] | [key, path]",
            "[\"5\",[\"5\"]]\n",
        ),
        ("(.q | with_entries(.)) | .[7] | [key, path]", "[7,[7]]\n"),
        ("(.a | . + {})[5] | [key, path]", "[\"5\",[\"a\",\"5\"]]\n"),
        (
            "5 as $k | (.a | . + {})[$k] | [key, path]",
            "[\"5\",[\"a\",\"5\"]]\n",
        ),
        (
            "7 as $k | (.q | . + {})[$k] | [key, path]",
            "[7,[\"q\",7]]\n",
        ),
        // Inside `map(...)`, `map_values(...)`, and array iteration.
        ("[.a] | map(.[5] | path)", "[[0,\"5\"]]\n"),
        ("[.a] | map(.[5] | key | tag)", "[\"!!str\"]\n"),
        ("[.q] | map(.[7] | [key, path])", "[[7,[0,7]]]\n"),
        ("[.q] | map(.[16] | path)", "[[0,16]]\n"),
        (
            "[.a, .q, .b] | map(.[5] | [key, path])",
            "[[\"5\",[0,\"5\"]],[\"5\",[1,\"5\"]],[5,[2,5]]]\n",
        ),
        ("[.t] | map(.[5] | key)", "[\"5\"]\n"),
        ("[.t] | map(.[6] | key)", "[6]\n"),
        ("[.f] | map(.[1.5] | [key, path])", "[[1.5,[0,\"1.5\"]]]\n"),
        (
            "map_values(.[5] | key)",
            "{\"a\":\"5\",\"b\":5,\"q\":\"5\",\"f\":5,\"t\":\"5\"}\n",
        ),
        ("[.a] | .[] | .[5] | [key, path]", "[\"5\",[0,\"5\"]]\n"),
        (
            "5 as $k | [.a] | map(.[$k] | [key, path])",
            "[[\"5\",[0,\"5\"]]]\n",
        ),
        // Bound behind `as` after a pipe.
        (".a | .[5] as $v | $v | path", "[\"a\",\"5\"]\n"),
        (".a | .[5] as $v | $v | key | tag", "\"!!str\"\n"),
        (".a | .[5] as $v | $v | key | line", "1\n"),
        (".q | .[7] as $v | $v | [key, path]", "[7,[\"q\",7]]\n"),
        (".q | .[7] as $v | $v | key | line", "3\n"),
        (
            ".f | .[1.5] as $v | $v | [key, path]",
            "[1.5,[\"f\",\"1.5\"]]\n",
        ),
        (
            ".t | .[5] as $v | $v | [key, path]",
            "[\"5\",[\"t\",\"5\"]]\n",
        ),
        (".t | .[6] as $v | $v | [key, path]", "[6,[\"t\",6]]\n"),
        (".a as $m | $m[5] | [key, path]", "[\"5\",[\"a\",\"5\"]]\n"),
        (
            ".a as $m | $m | .[5] | [key, path]",
            "[\"5\",[\"a\",\"5\"]]\n",
        ),
        (
            "(.a | . + {}) | .[5] as $v | $v | [key, path]",
            "[\"5\",[\"a\",\"5\"]]\n",
        ),
    ];
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, ARGS)?;
        assert_eq!(code, 0, "exit code of {filter:?}");
        assert_eq!(&stdout, want, "{filter:?}");
    }
    let tagged_doc = "t: {!!str 5: s, !!int \"6\": i, !!float \"2.5\": fl, !custom 8: c}\n";
    let tagged_rows: &[(&str, &str)] = &[
        (
            "(.t | . + {}) | .[2.5] | [key, path]",
            "[2.5,[\"t\",\"2.5\"]]\n",
        ),
        ("({} + .t) | .[2.5] | [key, path]", "[2.5,[\"2.5\"]]\n"),
        (
            "(.t * {\"8\": \"override\"}) | .[8] | key | tag",
            "\"!custom\"\n",
        ),
        (
            "(.t *c {\"8\": \"override\"}) | .[8] | key | tag",
            "\"!!str\"\n",
        ),
        (
            "(.t | . + {\"8\": \"override\"}) | .[8] | key | tag",
            "\"!!str\"\n",
        ),
        ("[.t] | map(.[8] | key | tag)", "[\"!custom\"]\n"),
        (".t | .[8] as $v | $v | key | tag", "\"!custom\"\n"),
    ];
    for (filter, want) in tagged_rows {
        let (stdout, code) = run_yq_stdin(filter, tagged_doc, ARGS)?;
        assert_eq!(code, 0, "exit code of {filter:?}");
        assert_eq!(&stdout, want, "{filter:?}");
    }
    let extra_cases: &[(&str, &str, &str)] = &[
        (
            "t: {!!float \"5\": fi, !!float \"2.5\": fl}\n",
            "({} + .t) | .[\"5\"] | [key, (key | tag)]",
            "[5.0,\"!!float\"]\n",
        ),
        (
            "t: {!!float \"5\": fi, !!float \"2.5\": fl}\n",
            "({} + .t) | .[5] | [key, path, (key | tag)]",
            "[5.0,[5],\"!!float\"]\n",
        ),
        (
            "t: {!!float \"5\": fi, !!float \"2.5\": fl}\n",
            "({} + .t) | .[2.5] | [key, path, (key | tag)]",
            "[2.5,[\"2.5\"],\"!!float\"]\n",
        ),
        (
            "t: {!!float \"5\": fi, !!float \"2.5\": fl}\n",
            "(.t | . + {}) | .[5] | [key, path, (key | tag)]",
            "[5.0,[\"t\",5],\"!!float\"]\n",
        ),
        (
            "a: {\"true\": 1}\nb: {true: 1}\n",
            "(.a * {(\"true\"): 9}) | .[\"true\"] | [key, path, (key | tag), (key | line)]",
            "[\"true\",[\"a\",\"true\"],\"!!str\",1]\n",
        ),
        (
            "a: {\"true\": 1}\nb: {true: 1}\n",
            "(.b * {(\"true\"): 9}) | .[\"true\"] | [key, path, (key | tag)]",
            "[\"true\",[\"b\",\"true\"],\"!!str\"]\n",
        ),
    ];
    for (doc, filter, want) in extra_cases {
        let (stdout, code) = run_yq_stdin(filter, doc, ARGS)?;
        assert_eq!(code, 0, "exit code of {filter:?}");
        assert_eq!(&stdout, want, "{filter:?}");
    }
    Ok(())
}

/// #2435: absent-path `parent`/`parent(n)` vivification (pinned yq v4.53.3).
#[rustfmt::skip]
#[test]
fn test_absent_path_parent_vivifies_2435() -> Result<()> {
    let base = "a: {}\nz: [1]\n";
    let rows: &[(&str, &str, &str)] = &[
        (base, ".a.b | parent | parent", r#"{"a":{"b":null},"z":[1]}"#),
        (base, ".a.b.c | parent(3)", r#"{"a":{"b":{"c":null}},"z":[1]}"#),
        (base, ".x.y | parent | parent", r#"{"a":{},"z":[1],"x":{"y":null}}"#),
        (base, ".z[3].foo | parent | parent", r#"[1,null,null,{"foo":null}]"#),
        (base, ".a.b | parent | [key, path]", r#"["a",["a"]]"#),
        (base, ".a.b | parent | .b | parent", r#"{"b":null}"#),
        (base, ".a.b[2] | parent | parent | parent", r#"{"a":{"b":[null,null,null]},"z":[1]}"#),
        ("a: {x: 1}\n", ".a[5] | [path, parent, key]", r#"[["a",5],{"x":1,"5":null},5]"#),
        ("a: 1\n", ".a.b | parent", ""),
        ("a: ~\n", ".a.b | parent | parent", r#"{"a":{"b":null}}"#),
        ("a:\n", ".a.b | parent | parent", r#"{"a":{"b":null}}"#),
        ("a: {b: 1}\n", ".a.x.y | tostring | parent(3)", r#"{"a":{"b":1,"x":{"y":null}}}"#),
        ("a: {b: 1}\n", "(.a.x | parent) | tostring | parent", r#"{"a":{"b":1,"x":null}}"#),
        ("a: {b: 1}\n", "(.a.x | parent) | key | parent", r#"{"a":{"b":1,"x":null}}"#),
        ("a: [{b: 1}]\n", ".a[0].x | [path, parent(2)]", r#"[["a",0,"x"],[{"b":1,"x":null}]]"#),
        ("a: [{b: 1}, {c: 2}]\n", ".a[1:][0].missing | [path, parent, parent(2), parent(3)]", r#"[["a",0,"missing"],{"c":2,"missing":null},[{"c":2,"missing":null}],{"a":[{"b":1},{"c":2}]}]"#),
    ];
    for (doc, filter, want) in rows {
        let (s, c) = run_yq_stdin(filter, doc, ARGS)?;
        assert_eq!((s.trim(), c), (*want, 0), "{filter:?} on {doc:?}");
    }
    assert_eq!(run_yq_stdin(".a.b | parent", "a: {k: 1}\n---\nz: {}\n", &["ea", "-o=json", "-I=0"])?, ("{\"k\":1,\"b\":null}\n{\"b\":null}\n".into(), 0));
    assert_eq!(run_yq_stdin(".a.b | parent", base, &[])?, ("b: null\n".into(), 0));
    for (f, err) in [(".z[-5] | parent", "[-5] out of range, array size is 1"), (".a.b[-1] | parent", "[-1] out of range, array size is 0")] {
        let (s, e, c) = run_yq_stdin_with_stderr(f, base, ARGS)?;
        assert!((s.is_empty(), c) == (true, 1) && e.contains(err), "{f}: {e}");
    }
    Ok(())
}
