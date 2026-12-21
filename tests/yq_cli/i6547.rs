//! #6547: `del`, `delpaths`, `pick`, `omit`, `keys`, `key`, `to_entries`, `with_entries`, `+`, the
//! `-` of arrays, `contains` and `unique` read the type of each key from the mapping itself, so that the rules of #8726 (yq never deletes a key that
//! is an integer) and #8262 (`pick` and `omit` compare key nodes) also hold on a mapping that a
//! filter built. Expected values are yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I0"];

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, expected) in rows {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (format!("{expected}\n"), 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// Which keys count as integers, on the document's own mapping.
#[test]
#[rustfmt::skip]
fn a_key_is_an_integer_by_its_type_6547() -> Result<()> {
    check(&[
        ("1: a\n\"2\": b\n_3: c\n\"_4\": d\n", "del(.[])", r#"{"1":"a"}"#),
        ("!!int _3: a\n!t _4: b\n_5: c\n\"_6\": d\n", "del(.[])", r#"{"_3":"a","_4":"b"}"#),
        ("08: a\n1_0: b\n+5: c\n-6: d\n1__0: e\n-_7: f\n", "del(.[])",
            r#"{"08":"a","1_0":"b","+5":"c","-6":"d","1__0":"e","-_7":"f"}"#),
        ("_3: a\nb: 1\n", "del(.[\"_3\"])", r#"{"b":1}"#),
        ("_3: a\nb: 1\n", "delpaths([[\"_3\"]])", r#"{"b":1}"#),
        ("!!int _3: a\nb: 1\n", "del(.[\"_3\"])", r#"{"_3":"a","b":1}"#),
        ("!!int _3: a\nb: 1\n", "delpaths([[\"_3\"]])", r#"{"_3":"a","b":1}"#),
        ("m: {0x1: a, \"0x2\": b}\n", "del(.m[])", r#"{"m":{"0x1":"a"}}"#),
        ("m: {1: a, \"2\": b, c: d}\n", "del(.m[1], .m[\"2\"])", r#"{"m":{"1":"a","c":"d"}}"#),
        ("m: {1: a, \"2\": b, c: d}\n", "delpaths([[\"m\",1],[\"m\",\"2\"],[\"m\",\"c\"]])",
            r#"{"m":{"1":"a"}}"#),
        ("m: {1: {p: 1}, \"2\": b}\n", "del(.m[1].p)", r#"{"m":{"1":{},"2":"b"}}"#),
        ("m: {1: abc, \"2\": abc}\n", "del(.m[][0:1])", r#"{"m":{"1":"abc"}}"#),
        ("m: {1: a, \"2\": b}\n", "del(.m[] | select(. == \"a\" or . == \"b\"))",
            r#"{"m":{"1":"a"}}"#),
        ("{\"1\": 0, \"a\": 1}", "del(.[\"1\"])", r#"{"a":1}"#),
    ])
}

/// A path leaves an alias key that stands for an integer, and `.[]` takes every alias key along.
#[test]
#[rustfmt::skip]
fn del_of_an_alias_key_6547() -> Result<()> {
    let int = "k: &k 0\nm: {*k : 1}\n";
    let word = "k: &k z\nm: {*k : 1, q: 2}\n";
    check(&[
        (int, "del(.m[0])", r#"{"k":0,"m":{"0":1}}"#),
        (int, "del(.m[\"0\"])", r#"{"k":0,"m":{"0":1}}"#),
        (int, "delpaths([[\"m\",0]])", r#"{"k":0,"m":{"0":1}}"#),
        (int, ".m + {} | del(.[0])", r#"{"0":1}"#),
        (int, "del(.m[])", r#"{"k":0,"m":{}}"#),
        (int, ".m | del(.[])", "{}"),
        (int, ".m + {} | del(.[])", "{}"),
        (int, "del(.m[] | select(. == 1))", r#"{"k":0,"m":{}}"#),
        (int, "del(.m[] | select(. == 2)) | del(.m[0])", r#"{"k":0,"m":{"0":1}}"#),
        (word, "del(.m[])", r#"{"k":"z","m":{}}"#),
        (word, "del(.m[] | select(. == 1))", r#"{"k":"z","m":{"q":2}}"#),
        ("k: &k k\nm: {*k : 1, q: 2}\n", "del(.m.k)", r#"{"k":"k","m":{"q":2}}"#),
    ])
}

/// The type goes along into the mappings that a filter builds.
#[test]
#[rustfmt::skip]
fn a_built_mapping_keeps_its_integer_keys_6547() -> Result<()> {
    let doc = "m: {1: a, \"2\": b}\n";
    check(&[
        ("{}", "{(1):0,\"a\":1} | del(.[1])", r#"{"1":0,"a":1}"#),
        ("{}", "{(1):0,\"a\":1} | del(.[\"1\"])", r#"{"1":0,"a":1}"#),
        ("{}", "{\"1\":0} | del(.[1])", "{}"),
        ("{}", "{(1):0,\"2\":0} | del(.[])", r#"{"1":0}"#),
        (doc, ".m + {\"z\":1} | del(.[])", r#"{"1":"a"}"#),
        (doc, "{\"k\":.m} | del(.k[])", r#"{"k":{"1":"a"}}"#),
        (doc, "[.m] | del(.[0][])", r#"[{"1":"a"}]"#),
        (doc, ".m |= with_entries(.value = 1) | del(.m[])", r#"{"m":{"1":1}}"#),
        (doc, ".m as $x | $x | del(.[])", r#"{"1":"a"}"#),
        (doc, ".m | sort_keys(.) | del(.[])", r#"{"1":"a"}"#),
        (doc, ".m | omit([\"9\"]) | del(.[])", r#"{"1":"a"}"#),
        (doc, ".m[3] = 5 | .m[\"4\"] = 6 | del(.m[])", r#"{"m":{"1":"a","3":5}}"#),
        ("m: {1: a, \"2\": b}\nn: {3: c}\n", ".m * .n | del(.[])", r#"{"1":"a","3":"c"}"#),
        ("m: {1: a}\n", ".n = .m | del(.n[1]) | del(.m[])", r#"{"m":{"1":"a"},"n":{"1":"a"}}"#),
        (doc, ".m += {3: \"c\"} | del(.m[])", r#"{"m":{"1":"a","3":"c"}}"#),
        (doc, ".m *= {3: {4: 0}} | del(.m[3][]) | del(.m[])", r#"{"m":{"1":"a","3":{"4":0}}}"#),
    ])
}

/// `pick` and `omit` compare a key by its type and text, on a mapping that a filter built as well.
#[test]
#[rustfmt::skip]
fn pick_and_omit_read_the_type_of_a_built_mappings_keys_6547() -> Result<()> {
    let doc = "m: {1: a, \"2\": b}\n";
    let words = "m: {true: a, \"true\": b, null: c, \"null\": d}\n";
    check(&[
        (doc, ".m | pick([\"1\"])", "{}"),
        (doc, ".m | pick([1]) | pick([1])", r#"{"1":"a"}"#),
        (doc, ".m | pick([1,\"2\"]) | del(.[])", r#"{"1":"a"}"#),
        ("m: {1: a, \"1\": b}\n", ".m | pick([\"1\"]) | omit([1])", r#"{"1":"b"}"#),
        (words, ".m + {} | omit([true])", r#"{"true":"b","null":"c","null":"d"}"#),
        (words, ".m + {} | omit([null])", r#"{"true":"a","true":"b","null":"d"}"#),
        ("m: {1.5: a, \"1.5\": b}\n", "[.m] | .[0] | omit([1.5])", r#"{"1.5":"b"}"#),
        ("m: {!t 1: a, \"1\": b}\n", "[.m] | .[0] | omit([1])", r#"{"1":"b"}"#),
        ("k: &a 1\nm: {*a : x, \"1\": b}\n", "[.m] | .[0] | omit([1])", r#"{"1":"x","1":"b"}"#),
    ])
}

/// A key that a path write creates is a string where the path names it, and a number where the
/// path has a number.
#[test]
#[rustfmt::skip]
fn a_created_key_has_the_type_of_its_step_6547() -> Result<()> {
    check(&[
        ("m: {1: a}\n", ".m[\"2\"] = 3 | .m | omit([2])", r#"{"1":"a","2":3}"#),
        ("m: {1: a}\n", ".m[2] = 3 | .m | omit([2])", r#"{"1":"a"}"#),
        ("m: {}\n", ".m.true = 1 | .m | omit([\"true\"])", "{}"),
        ("m: {}\n", ".m.true = 1 | .m | omit([true])", r#"{"true":1}"#),
        ("m: {}\n", ".m[\"1.5\"] = 1 | .m | omit([\"1.5\"])", "{}"),
        ("m: {}\n", ".m[\"<<\"] = {\"z\":1} | .m | omit([\"<<\"])", "{}"),
    ])
}

/// `keys`, `to_entries` and `with_entries` hand on a key of a built mapping as what it is.
#[test]
#[rustfmt::skip]
fn keys_of_a_built_mapping_are_typed_6547() -> Result<()> {
    let doc = "m: {1: a, \"2\": b, 1.5: c, \"1.5\": d}\n";
    let two = "m: {1: a, \"2\": b}\n";
    let entries = concat!(
        r#"[{"key":1,"value":"a"},{"key":"2","value":"b"},"#,
        r#"{"key":1.5,"value":"c"},{"key":"1.5","value":"d"}]"#,
    );
    check(&[
        (doc, ".m + {} | keys", r#"[1,"2",1.5,"1.5"]"#),
        (doc, ".m + {} | to_entries", entries),
        (two, ".m + {} | with_entries(.value = .key)", r#"{"1":1,"2":"2"}"#),
        (two, ".m + {} | keys | contains([1])", "true"),
        ("x: 1\n", "{(1): 0, \"2\": 0} | keys", r#"[1,"2"]"#),
        ("x: 1\n", "{(1): 0, \"2\": 0} | to_entries", r#"[{"key":1,"value":0},{"key":"2","value":0}]"#),
        ("m: {}\n", ".m[1] = 1 | .m[\"2\"] = 2 | .m | keys", r#"[1,"2"]"#),
        (two, ".m + {} | keys | .[0]", "1"),
        (two, ".m + {} | keys | .[]", "1\n\"2\""),
        (two, ".m + {} | [keys | .[] | tag]", r#"["!!int","!!str"]"#),
        (two, "[.m] | .[0] | keys | length", "2"),
        (two, ".m + {} | keys | .[0] + 1", "2"),
        (two, ".m + {} | to_entries | .[0].key + 1", "2"),
        (two, ".m as $x | $x | keys", r#"[1,"2"]"#),
        (two, "{\"k\": .m} | .k | to_entries | .[].key", "1\n\"2\""),
        (two, ".m + {} | to_entries | from_entries", r#"{"1":"a","2":"b"}"#),
        (two, ".m + {} | with_entries(select(.key == 1))", r#"{"1":"a"}"#),
        (two, ".m + {} | with_entries(.key |= . + 1)", r#"{"2":"a","21":"b"}"#),
        ("1.0: e\n", ". + {} | keys", "[1.0]"),
        ("1e3: e\n", ". + {} | keys", "[1e3]"),
        ("!!str 1: a\n", ". + {} | keys", r#"["1"]"#),
        ("{\"1\": 0}", ". + {} | keys", r#"["1"]"#),
    ])
}

/// `key` on a member of a built mapping is the typed key.
#[test]
#[rustfmt::skip]
fn key_of_a_built_mappings_member_is_typed_6547() -> Result<()> {
    let doc = "m: {1: a, \"2\": b}\n";
    check(&[
        (doc, ".m + {} | [.[] | key]", r#"[1,"2"]"#),
        (doc, ".m + {} | [.[] | key | tag]", r#"["!!int","!!str"]"#),
        (doc, ".m + {} | .[1] | key", "1"),
        (doc, ".m + {} | .[\"2\"] | key", r#""2""#),
        (doc, ".m + {} | map_values(key)", r#"{"1":1,"2":"2"}"#),
        (doc, ".m as $x | [$x[] | key]", r#"[1,"2"]"#),
        (doc, "[.m] | .[0] | [.[] | key]", r#"[1,"2"]"#),
        (doc, "{\"k\": .m} | [.k[] | key]", r#"[1,"2"]"#),
        (doc, ".m[3] = 5 | [.m[] | key]", r#"[1,"2",3]"#),
        (doc, ".m[\"4\"] = 5 | [.m[] | key]", r#"[1,"2","4"]"#),
        (doc, ".m + {} | .[] | select(key == 1)", r#""a""#),
        (doc, ".m + {} | [.[] | key + 1]", r#"[2,"21"]"#),
        (doc, "del(.m[\"2\"]) | [.m[] | key]", "[1]"),
        (doc, ".m |= sort_keys(.) | [.m[] | key]", r#"[1,"2"]"#),
    ])
}

/// What a mapping's keys have in common says nothing of a key it lacks: `.["3"]` is a string step.
#[test]
#[rustfmt::skip]
fn key_of_an_absent_member_of_a_built_mapping_6547() -> Result<()> {
    let doc = "m: {1: a, \"2\": b, k: c}\n";
    check(&[
        (doc, ".m + {} | .[\"3\"] | key", r#""3""#),
        (doc, ".m + {} | .[\"4\"] | key | tag", r#""!!str""#),
        (doc, ".m + {} | .[\"1.5\"] | key", r#""1.5""#),
        (doc, "{\"z\": .m} | .z[\"3\"] | key", r#""3""#),
        (doc, ".m | .q = 1 | .[\"3\"] | key", r#""3""#),
        (doc, ".m + {} | .[\"1\"] | key", "1"),
    ])
}

/// A number key keeps its comments and its spelling through a listing, however it is written.
#[test]
fn an_oddly_spelled_number_key_keeps_its_comments_6547() -> Result<()> {
    let entries = "\"k\": 5 # c\n01: a # d\n1_0: b # e\n0x1: c # f\n";
    let doc = format!("m:\n  {}", entries.trim_end().replace('\n', "\n  "));
    for filter in [".m | with_entries(.)", ".m + {} | with_entries(.)"] {
        let (out, code) = run_yq_stdin(filter, &doc, &[])?;
        assert_eq!((out.as_str(), code), (entries, 0), "{filter}");
    }
    Ok(())
}

/// `+` takes a key of another type for another key, and overwrites the first entry of the same one.
#[test]
#[rustfmt::skip]
fn adding_mappings_compares_the_type_of_their_keys_6547() -> Result<()> {
    let doc = "a: {1: x, k: p}\nb: {\"1\": y, k: q}\nc: {1: u, \"1\": v}\nd: {\"1\": s, 1: t, 1: r}\n";
    let alias = "x: &k 1\na: {*k : 1}\nb: {*k : 1}\n";
    check(&[
        (doc, ".a + .b", r#"{"1":"x","k":"q","1":"y"}"#),
        (doc, ".b + .a", r#"{"1":"y","k":"p","1":"x"}"#),
        (doc, ".a + .b + .b", r#"{"1":"x","k":"q","1":"y"}"#),
        (doc, ".a + .b + .a", r#"{"1":"x","k":"p","1":"y"}"#),
        (doc, "{} + (.a + .b)", r#"{"1":"x","k":"q","1":"y"}"#),
        (doc, ".c + .a", r#"{"1":"x","1":"v","k":"p"}"#),
        (doc, ".a + .c", r#"{"1":"u","k":"p","1":"v"}"#),
        (doc, ".c + .d", r#"{"1":"r","1":"s"}"#),
        (doc, ".d + .c", r#"{"1":"v","1":"u","1":"r"}"#),
        (doc, ".a += .b | .a", r#"{"1":"x","k":"q","1":"y"}"#),
        (doc, "(.a + .b) | keys", r#"[1,"k","1"]"#),
        (doc, "(.a + .b) | length", "3"),
        (doc, "(.a + .b) | omit([1])", r#"{"k":"q","1":"y"}"#),
        // `*` finds a key by its text alone.
        (doc, ".a * .b", r#"{"1":"y","k":"q"}"#),
        // An alias is no other key, not even itself.
        (alias, ".a + .b", r#"{"1":1,"1":1}"#),
        ("a: {a: 2, a: 1}\nb: {a: 1, a: 2}\n", ".a + .b", r#"{"a":2,"a":1}"#),
    ])
}

/// Array `-`, `contains` and `unique` too.
#[test]
#[rustfmt::skip]
fn comparing_mappings_compares_the_type_of_their_keys_6547() -> Result<()> {
    let same = [
        "a: {1: x}\nb: {1: x}\n",
        "a: {\"1\": x}\nb: {'1': x}\n",
        "a: {1: x}\nb: {!!int \"1\": x}\n",
        "a: {!t 1: x}\nb: {1: x}\n",
        "a: {1: x, b: y}\nb: {b: y, 1: x}\n",
        "a: {1: x, \"1\": y}\nb: {1: x, \"1\": y}\n",
        "a: {true: x}\nb: {true: x}\n",
        "{\"a\": {\"1\": \"x\"}, \"b\": {\"1\": \"x\"}}",
    ];
    let other = [
        ("a: {1: x}\nb: {\"1\": x}\n", r#"[{"1":"x"}]"#),
        ("a: {!t 1: x}\nb: {\"1\": x}\n", r#"[{"1":"x"}]"#),
        ("a: {true: x}\nb: {\"true\": x}\n", r#"[{"true":"x"}]"#),
        ("a: {null: x}\nb: {\"null\": x}\n", r#"[{"null":"x"}]"#),
        ("a: {k: {1: x}}\nb: {k: {\"1\": x}}\n", r#"[{"k":{"1":"x"}}]"#),
        ("a: {1: x, \"1\": y}\nb: {\"1\": x, 1: y}\n", r#"[{"1":"x","1":"y"}]"#),
        ("a: {a: 2, a: 1}\nb: {a: 2, a: 1}\n", r#"[{"a":2,"a":1}]"#),
    ];
    let contains = ".b as $y | .a | contains($y)";
    for doc in same {
        check(&[(doc, "[.a] - [.b]", "[]"), (doc, contains, "true")])?;
    }
    for (doc, left) in other {
        check(&[(doc, "[.a] - [.b]", left), (doc, contains, "false")])?;
    }
    let doc = "a: {1: x}\nb: {\"1\": x}\nc: {1: x}\n";
    check(&[
        (doc, "[.a, .b, .c] | unique", r#"[{"1":"x"},{"1":"x"}]"#),
        (doc, "[.a + {}, .b + {}, .c + {}] | unique | length", "2"),
        (doc, "[{\"k\": .a}, {\"k\": .b}] | unique | length", "2"),
        (doc, ".a | contains({\"1\": \"x\"})", "false"),
        (doc, ".b | contains({\"1\": \"x\"})", "true"),
        (doc, "[.a] | contains([{(1): \"x\"}])", "true"),
        (doc, "[.a] - [{\"1\": \"x\"}]", r#"[{"1":"x"}]"#),
        (doc, "[.b] - [{\"1\": \"x\"}]", "[]"),
    ])
}

/// A key that the filter has as a string without knowing whether it is one is the same key as the
/// typed one and as the string (#2802): taken for another, `+` would write it twice.
#[test]
#[rustfmt::skip]
fn a_key_of_a_type_that_is_not_known_is_compared_by_its_text_6547() -> Result<()> {
    let typed = "m: {true: a, ~: b, 2020-01-01: c, 1.5: d, 0x1: e, 01: f, 1: g}\n";
    let quoted = "m: {\"true\": a, \"~\": b, \"2020-01-01\": c, \"1.5\": d, \"0x1\": e, \"01\": f, \"1\": g}\n";
    for doc in [typed, quoted] {
        check(&[
            (doc, ".m += (.m | with_entries(.value = 1)) | .m",
                r#"{"true":1,"~":1,"2020-01-01":1,"1.5":1,"0x1":1,"01":1,"1":1}"#),
            (doc, ".m += (.m | to_entries | from_entries) | .m | length", "7"),
            (doc, "[.m] - [.m | with_entries(.)]", "[]"),
            (doc, "(.m | with_entries(.)) as $x | .m | contains($x)", "true"),
            // A fold builds its object from the variable's value, which no filter spelled.
            (doc, ".m += (.m | to_entries | .[] as $e ireduce ({}; . + {($e.key): 2})) | .m",
                r#"{"true":2,"~":2,"2020-01-01":2,"1.5":2,"0x1":2,"01":2,"1":2}"#),
            (doc, "(.m | to_entries | .[] as $e ireduce ({}; . + {($e.key): 2})) + .m | length", "7"),
            (doc, "[.m] - [.m | to_entries | .[] as $e ireduce ({}; . + {($e.key): $e.value})]", "[]"),
        ])?;
    }
    let both = "m: {}\nn: {true: 1, ~: 2, 0x1: 3, 1.5: 4}\n";
    check(&[
        (both, ".m[true] = 9 | .m += .n | .m", r#"{"true":1,"~":2,"0x1":3,"1.5":4}"#),
        (both, ".m[~] = 9 | .m += .n | .m", r#"{"~":2,"true":1,"0x1":3,"1.5":4}"#),
        (both, ".m[1.5] = 9 | .m += .n | .m | length", "4"),
        // A string that the filter spells is one.
        ("m: {true: a}\n", ".m + {\"true\": 9}", r#"{"true":"a","true":9}"#),
        ("m: {true: a}\n", ".m + {(true): 9}", r#"{"true":9}"#),
        ("m: {true: a, 1: b}\n", "\"x\" as $x | .m + (select(false) | {(true): 9, (1): 8})", r#"{"true":9,"1":8}"#),
        ("m: {true: a}\n", ".m += {\"true\": 9} | .m", r#"{"true":"a","true":9}"#),
        ("m: {true: a}\n", ".m.z = 5 | .m += {\"true\": 9} | .m", r#"{"true":"a","z":5,"true":9}"#),
    ])?;
    // Beside a string of the same text, the entries of a key whose type is not known pair up in order.
    let both = "m: {true: a, \"true\": b, null: c, \"null\": d, 1.5: e, \"1.5\": f}\n";
    check(&[
        (both, "[.m | with_entries(.)] - [.m]", "[]"),
        (both, "[.m] - [.m | with_entries(.)]", "[]"),
        (both, "(.m | with_entries(.)) as $x | .m | contains($x)", "true"),
        (both, ".m as $m | .m | with_entries(.) | contains($m)", "true"),
    ])?;
    // A filter may also reorder them, and each entry then finds its partner wherever it is.
    let reversed = "(.m | to_entries | reverse | from_entries)";
    for doc in [both, "m: {\"true\": b, true: a, k: 1}\n"] {
        check(&[
            (doc, format!(".m as $m | {reversed} | contains($m)").as_str(), "true"),
            (doc, format!("{reversed} as $x | .m | contains($x)").as_str(), "true"),
            (doc, format!("[{reversed}] - [.m]").as_str(), "[]"),
            (doc, format!("[.m] - [{reversed}]").as_str(), "[]"),
        ])?;
    }
    // Still, each entry needs a partner of its own value.
    check(&[(
        "m: {true: a, \"true\": b}\n",
        "[{\"true\": \"a\", \"x\": 1} | with_entries(.key |= \"true\")] - [.m]",
        r#"[{"true":"a","true":1}]"#,
    )])
}

/// Two keys of one text are written apart, so that both read back as what they are.
#[test]
fn two_keys_of_one_text_are_written_by_type_6547() -> Result<()> {
    let doc = "a: {1: x, k: p}\nb: {\"1\": y, k: q}\n";
    for (filter, args, want) in [
        (".a + .b", &[][..], "{1: x, k: q, \"1\": y}\n"),
        (".b + .a", &[], "{\"1\": y, k: p, 1: x}\n"),
        (".a + .b", &["-P"], "1: x\nk: q\n\"1\": y\n"),
        ("(.a + .b) | length", &[], "3\n"),
        ("[.a + .b] | .[0] | length", &[], "3\n"),
        (
            ".a += .b | .a += {1: 8} | .a",
            &[],
            "{1: 8, k: q, \"1\": y}\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?}");
        let (again, _) = run_yq_stdin(".", &out, args)?;
        assert_eq!(again, out, "{filter} reads back");
    }
    Ok(())
}

/// Each of two keys of one text keeps the comment its own side wrote, and an alias key its mark.
#[test]
fn two_keys_of_one_text_keep_their_comments_6547() -> Result<()> {
    let doc = "m:\n  1: a # ca\nn:\n  \"1\": y # cy\n";
    let both = "m:\n  1: a # ca\n  \"1\": b # cb\nn:\n  \"1\": y # cy\n";
    let alias = "x: &x z\nm: {*x : a}\n";
    for (doc, filter, want) in [
        (doc, ".m + .n", "1: a # ca\n\"1\": y # cy\n"),
        (doc, ".n + .m", "\"1\": y # cy\n1: a # ca\n"),
        (doc, ".m + .n + .m", "1: a # ca\n\"1\": y # cy\n"),
        (doc, ".m + {\"1\": 9}", "1: a # ca\n\"1\": 9\n"),
        (doc, ".q = .m + .n | .q", "1: a # ca\n\"1\": y # cy\n"),
        (
            "m:\n  # ha\n  1:\n    q: 1 # cq\nn:\n  \"1\": y\n",
            ".q = .m + .n + .m | .q",
            "# ha\n1:\n  q: 1 # cq\n\"1\": y\n",
        ),
        (
            "m:\n  '1': a\n  k: p # cp\n",
            ".m + {\"1\": .m.k}",
            "'1': p # cp\nk: p # cp\n",
        ),
        (
            "x: &x 1\nm:\n  1: a # ca\nn:\n  *x : y # cy\n",
            ".q = (.m + .n + .m) | .q | keys | length",
            "2\n",
        ),
        // The alias's mark goes with its anchor; the comments stay where they were.
        (
            "x: &x 1\nm:\n  1: a # ca\nn:\n  *x : y # cy\n",
            ".m + .n",
            "1: a # ca\n1: y # cy\n",
        ),
        (both, ".m + .n", "1: a # ca\n\"1\": y # cy\n"),
        (alias, ".m += {\"z\": 1}", "x: &x z\nm: {*x: a, z: 1}\n"),
        ("m: {!t z: a}\n", ".m += {\"z\": 1} | .m", "{!t z: 1}\n"),
    ] {
        let got = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(got, (want.to_string(), 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// `.` of a `|=` key rename is the key as what it is: a number key adds, a string key joins.
#[test]
#[rustfmt::skip]
fn a_rename_reads_the_typed_key_6547() -> Result<()> {
    let two = "m: {1: a, \"2\": b}\n";
    check(&[
        (two, "(.m[] | key) |= . + 1", r#"{"m":{"2":"a","21":"b"}}"#),
        (two, "(.m[] | key) |= . * 2", r#"{"m":{"2":"a","22":"b"}}"#),
        (two, "(.m[1] | key) |= . - 1", r#"{"m":{"0":"a","2":"b"}}"#),
        (two, "(.m[] | key) |= tag", r#"{"m":{"!!int":"a","!!str":"b"}}"#),
        (two, ".m += {} | (.m[] | key) |= . + 1", r#"{"m":{"2":"a","21":"b"}}"#),
        (two, ".m | (.[] | key) |= . + 1", r#"{"2":"a","21":"b"}"#),
        (two, "(.m[1] | key) |= . | .m | keys", r#"[1,"2"]"#),
        (two, "(.m[1] | key) |= tostring | .m | keys", r#"["1","2"]"#),
    ])?;
    for (filter, input, want) in [
        (
            "(.[] | key) |= . + 1",
            "1: x # c\n\"2\": y\n# h\n1.5: z\n",
            "2: x # c\n\"21\": y\n# h\n2.5: z\n",
        ),
        ("(.[] | key) |= . + 1", "&k 1: x\n", "&k 2: x\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter} on {input:?}");
    }
    Ok(())
}

/// A key is written as the type its mapping notes, whatever spelling the tree kept for its text: one
/// that came from another mapping, or that a filter made (#6547).
#[test]
fn a_lone_key_is_written_by_its_type_6547() -> Result<()> {
    for (doc, filter, want) in [
        (
            "m: {k: a}\nn: {\"2\": z}\n",
            ".m += .n | .m",
            "{k: a, \"2\": z}\n",
        ),
        (
            "m: {\"2\": b}\nn: {2: z}\n",
            ".m *= .n | del(.m[]) | .m",
            "{2: z}\n",
        ),
        (
            "l: [{1: x}, {\"1\": x}, {1: x}]\n",
            ".l -= [{\"1\": \"x\"}]",
            "l: [{1: x}, {1: x}]\n",
        ),
        (
            "a: {x: 3, y: 4}\n",
            "(.a.x | key) = (.a.y | tostring)",
            "a: {\"4\": 3, y: 4}\n",
        ),
        (
            "m: {}\n",
            ".m[\"1\"] = 5 | .m.z = 1",
            "m:\n  \"1\": 5\n  z: 1\n",
        ),
        ("a: 1\n", "{\"1\": .a}", "\"1\": 1\n"),
        (
            "a: 1\n",
            "select(false) | {(1): 2, (true): 3}",
            "1: 2\ntrue: 3\n",
        ),
        ("a: 1\n", "1 as $k | select(false) | {$k: 2}", "1: 2\n"),
        (
            "a: 1\n",
            "\"1\" as $k | select(false) | {$k: 2}",
            "\"1\": 2\n",
        ),
        // Beside a key of the same text and another type, a string is quoted whatever its text.
        (
            "m: {true: a}\n",
            ".m += {\"true\": 9}",
            "m: {true: a, \"true\": 9}\n",
        ),
        // A null, a boolean and `0x1` are keys of their own type that a filter notes as strings.
        ("m: {a: 1}\n", ".m[~] = 5", "m: {a: 1, ~: 5}\n"),
        ("m: {a: 1}\n", ".m[true] = 5", "m: {a: 1, true: 5}\n"),
        ("m: {a: 1}\n", ".m[0x1] = 5", "m: {a: 1, 0x1: 5}\n"),
    ] {
        let got = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(got, (want.to_string(), 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// A list or mapping key is the node it is (step 5 of ADR-0034): `keys`, `to_entries` and `key` give
/// it as that list or mapping, a copied mapping writes it back as `? [1, 2]`, and `pick` and `omit`
/// find it there. JSON prints it as `""`, as yq does.
#[test]
#[rustfmt::skip]
fn a_collection_key_is_the_node_it_is_6547() -> Result<()> {
    let d0 = "m: {? [1, 2] : a, x: e, 1: f}\nn: {? {a: 1} : b, y: g}\n";
    let d1 = "m: {? [1, 2] : a, x: e}\n---\nm: {? [3] : b, x: f}\n";
    let d2 = "w: 1\n? - p\n  - q\n: v\n";
    let d3 = "m: {? [1, 2] : a, x: e, 1: f}\n";
    let d4 = "? {a: 1}\n: v\nw: 1\n";
    let d5 = "a:\n  ? - 1\n  : x\nb:\n  ? - 1\n  : y\nc:\n  ? - 2\n  : x\n";
    let d6 = "m: {? [] : a}\nn: {? {} : b}\n";
    let d7 = "m:\n  ? {1: x, !t q: 2, ? [3] : 4}\n  : v\n";
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (d0, "{\"k\": .m} | .k | omit([[1,2]])", &["-o=json", "-I=0"], "{\"x\":\"e\",\"1\":\"f\"}\n"),
        (d0, ".m + {\"z\": 1} | omit([[1,2]])", &["-o=json", "-I=0"], "{\"x\":\"e\",\"1\":\"f\",\"z\":1}\n"),
        (d0, ".m * {\"z\": 1} | pick([[1,2], \"z\"])", &["-o=json", "-I=0"], "{\"\":\"a\",\"z\":1}\n"),
        (d0, ".m | sort_keys(.) | omit([[1,2]])", &["-o=json", "-I=0"], "{\"1\":\"f\",\"x\":\"e\"}\n"),
        (d1, ".m |= omit([[1,2]])", &["ea", "-o=json", "-I=0"], "{\"m\":{\"x\":\"e\"}}\n{\"m\":{\"\":\"b\",\"x\":\"f\"}}\n"),
        (d1, ".m |= pick([[3]])", &["ea", "-o=json", "-I=0"], "{\"m\":{}}\n{\"m\":{\"\":\"b\"}}\n"),
        (d1, "[.m] | .[0] | omit([[1,2]])", &["ea", "-o=json", "-I=0"], "{\"x\":\"e\"}\n"),
        (d2, ". as $x | $x", &["-o=yaml"], "w: 1\n? - p\n  - q\n: v\n"),
        (d2, ".", &["-P"], "w: 1\n? - p\n  - q\n: v\n"),
        (d2, "sort_keys(.)", &["-o=yaml"], "? - p\n  - q\n: v\nw: 1\n"),
        (d2, ".w = 2", &["-o=yaml"], "w: 2\n? - p\n  - q\n: v\n"),
        (d2, ".m.x = 9", &["-o=yaml"], "w: 1\n? - p\n  - q\n: v\nm:\n  x: 9\n"),
        (d2, "with_entries(.)", &["-o=yaml"], "w: 1\n? - p\n  - q\n: v\n"),
        (d2, "to_entries | from_entries", &["-o=yaml"], "w: 1\n? - p\n  - q\n: v\n"),
        (d2, ".m |= with_entries(.)", &["-o=yaml"], "w: 1\n? - p\n  - q\n: v\nm: null\n"),
        (d2, "del(.w)", &["-o=yaml"], "? - p\n  - q\n: v\n"),
        (d2, "keys", &["-o=json", "-I=0"], "[\"w\",[\"p\",\"q\"]]\n"),
        (d2, "to_entries", &["-o=json", "-I=0"], "[{\"key\":\"w\",\"value\":1},{\"key\":[\"p\",\"q\"],\"value\":\"v\"}]\n"),
        (d2, "to_entries", &["-o=yaml"], "- key: w\n  value: 1\n- key:\n    - p\n    - q\n  value: v\n"),
        (d3, ". as $x | $x", &["-o=yaml"], "m: {? [1, 2] : a, x: e, 1: f}\n"),
        (d3, ".", &["-P"], "m:\n  ? - 1\n    - 2\n  : a\n  x: e\n  1: f\n"),
        (d3, "sort_keys(.)", &["-o=yaml"], "m: {? [1, 2] : a, x: e, 1: f}\n"),
        (d3, ".w = 2", &["-o=yaml"], "m: {? [1, 2] : a, x: e, 1: f}\nw: 2\n"),
        (d3, ".m.x = 9", &["-o=yaml"], "m: {? [1, 2] : a, x: 9, 1: f}\n"),
        (d3, "with_entries(.)", &["-o=yaml"], "m: {? [1, 2] : a, x: e, 1: f}\n"),
        (d3, "to_entries | from_entries", &["-o=yaml"], "m: {? [1, 2] : a, x: e, 1: f}\n"),
        (d3, ".m |= with_entries(.)", &["-o=yaml"], "m: {? [1, 2] : a, x: e, 1: f}\n"),
        (d3, "del(.w)", &["-o=yaml"], "m: {? [1, 2] : a, x: e, 1: f}\n"),
        (d3, ".m | keys", &["-o=json", "-I=0"], "[[1,2],\"x\",1]\n"),
        (d3, ".m | to_entries", &["-o=json", "-I=0"], "[{\"key\":[1,2],\"value\":\"a\"},{\"key\":\"x\",\"value\":\"e\"},{\"key\":1,\"value\":\"f\"}]\n"),
        (d3, ".m | keys", &["-o=yaml"], "- [1, 2]\n- x\n- 1\n"),
        (d3, "to_entries", &["-o=yaml"], "- key: m\n  value: {? [1, 2] : a, x: e, 1: f}\n"),
        (d4, ". as $x | $x", &["-o=yaml"], "? {a: 1}\n: v\nw: 1\n"),
        (d4, ".", &["-P"], "? a: 1\n: v\nw: 1\n"),
        (d4, "sort_keys(.)", &["-o=yaml"], "? {a: 1}\n: v\nw: 1\n"),
        (d4, ".w = 2", &["-o=yaml"], "? {a: 1}\n: v\nw: 2\n"),
        (d4, ".m.x = 9", &["-o=yaml"], "? {a: 1}\n: v\nw: 1\nm:\n  x: 9\n"),
        (d4, ".m |= with_entries(.)", &["-o=yaml"], "? {a: 1}\n: v\nw: 1\nm: null\n"),
        (d4, "del(.w)", &["-o=yaml"], "? {a: 1}\n: v\n"),
        (d4, "keys", &["-o=json", "-I=0"], "[{\"a\":1},\"w\"]\n"),
        (d4, "to_entries", &["-o=json", "-I=0"], "[{\"key\":{\"a\":1},\"value\":\"v\"},{\"key\":\"w\",\"value\":1}]\n"),
        (d4, "keys", &["-o=yaml"], "- {a: 1}\n- w\n"),
        (d4, "to_entries | from_entries | keys", &["-o=json", "-I=0"], "[{\"a\":1},\"w\"]\n"),
        (d4, ".* = \"W\"", &["-o=json", "-I=0"], "{\"\":\"W\",\"w\":\"W\"}\n"),
        (d3, "(.m + {\"\": 9}) | keys", &["-o=json", "-I=0"], "[[1,2],\"x\",1,\"\"]\n"),
        (d3, "(.m + {\"\": 9}) | to_entries | map(.key)", &["-o=json", "-I=0"], "[[1,2],\"x\",1,\"\"]\n"),
        (d5, "(.a + .b) | keys", &["-o=json", "-I=0"], "[[1]]\n"),
        (d5, "(.a + .c) | keys", &["-o=json", "-I=0"], "[[1],[2]]\n"),
        (d5, ".a + .c", &["-o=yaml"], "? - 1\n: x\n? - 2\n: x\n"),
        (d5, "[.a, .a, .c] | unique | map(keys)", &["-o=json", "-I=0"], "[[[1]],[[2]]]\n"),
        (d6, ". as $x | $x", &["-o=yaml"], "m: {[]: a}\nn: {{}: b}\n"),
        (d6, ".", &["-P"], "m:\n  []: a\nn:\n  {}: b\n"),
        (d7, ".m + {} | keys | .[0] | keys", &["-o=json", "-I=0"], "[1,\"q\",[3]]\n"),
        (d7, ".m | to_entries | from_entries | keys | .[0] | keys", &["-o=json", "-I=0"], "[1,\"q\",[3]]\n"),
    ];
    for &(doc, filter, args, expected) in rows {
        let got = run_yq_stdin(filter, doc, args)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter} {args:?} on {doc:?}");
    }
    Ok(())
}

/// A collection key keeps its own flow style through `to_entries`, `with_entries` and
/// `from_entries`, including after mapping copies and writes, while `-P` expands it to block style
/// and mutations to `.key` clear the inherited source (step 5d of ADR-0034, #6547).
#[test]
#[rustfmt::skip]
fn a_collection_key_keeps_its_flow_style_6547() -> Result<()> {
    let flow_seq = "? [1, 2]\n: v\nw: 1\n";
    let flow_map = "? {a: 1}\n: v\nw: 1\n";
    let blk_seq = "? - 1\n  - 2\n: v\nw: 1\n";
    let blk_map = "? a: 1\n: v\nw: 1\n";
    let m_flow = "m: {? [1, 2] : a, x: e, 1: f}\n";
    let m_blk_flow_keys = "m:\n  ? [1, 2]\n  : a\n  ? {b: 2}\n  : c\n  x: e\n";
    let m_seq_key = "m:\n  ? [1, 2]\n  : a\n  x: e\n";
    let m_map_key = "m:\n  ? {b: 2}\n  : c\n  x: e\n";
    let nested_blk = "? - [1, 2]\n  - {a: 3}\n: v\n";
    let nested_flow = "? [[1, 2], {a: 3}]\n: v\n";
    let nested_map = "? {a: [1, 2], b: {c: 3}}\n: v\n";
    let tagged_nested = "m:\n  ? {1: x, !t q: 2, ? [3] : 4}\n  : v\n";
    let multi = "? [1]\n: a\n? {b: 2}\n: c\n? - 3\n: d\n";
    let empty = "? []\n: a\n? {}\n: b\n";
    let ea_docs = "m: {? [1, 2] : a}\n---\nm: {? {b: 3} : c}\n";
    let yq_rows: &[(&str, &str, &[&str], &str)] = &[
        // Flow sequence key: direct, -P, -o=json, copied mapping, mutations on value, positioned.
        (flow_seq, "to_entries", &[], "- key: [1, 2]\n  value: v\n- key: w\n  value: 1\n"),
        (flow_seq, "to_entries", &["-P"], "- key:\n    - 1\n    - 2\n  value: v\n- key: w\n  value: 1\n"),
        (flow_seq, "to_entries", &["-o=json", "-I=0"], "[{\"key\":[1,2],\"value\":\"v\"},{\"key\":\"w\",\"value\":1}]\n"),
        (flow_seq, "with_entries(.)", &[], "? [1, 2]\n: v\nw: 1\n"),
        (flow_seq, "with_entries(.)", &["-P"], "? - 1\n  - 2\n: v\nw: 1\n"),
        (flow_seq, "to_entries | from_entries", &[], "? [1, 2]\n: v\nw: 1\n"),
        (flow_seq, "to_entries | from_entries", &["-P"], "? - 1\n  - 2\n: v\nw: 1\n"),
        (flow_seq, "with_entries(.value = 2)", &[], "? [1, 2]\n: 2\nw: 2\n"),
        (flow_seq, "with_entries(select(.value == \"v\"))", &[], "? [1, 2]\n: v\n"),
        (flow_seq, "with_entries(select(.value == \"v\") | .value |= upcase)", &[], "? [1, 2]\n: V\n"),
        (flow_seq, "with_entries(.value = key)", &[], "? [1, 2]\n: 0\nw: 1\n"),
        (flow_seq, "(. + {}) | to_entries", &[], "- key: [1, 2]\n  value: v\n- key: w\n  value: 1\n"),
        (flow_seq, "(. + {}) | to_entries", &["-P"], "- key:\n    - 1\n    - 2\n  value: v\n- key: w\n  value: 1\n"),
        (flow_seq, "(. + {}) | with_entries(.)", &[], "? [1, 2]\n: v\nw: 1\n"),
        (flow_seq, "(. + {}) | with_entries(.)", &["-P"], "? - 1\n  - 2\n: v\nw: 1\n"),
        (flow_seq, "(. + {}) | keys", &[], "- [1, 2]\n- w\n"),
        (flow_seq, "to_entries | .[0].key", &[], "[1, 2]\n"),
        (flow_seq, "to_entries | map(.key)", &[], "- [1, 2]\n- w\n"),
        (flow_seq, ".[] | key", &[], "[1, 2]\nw\n"),
        // Flow mapping key.
        (flow_map, "to_entries", &[], "- key: {a: 1}\n  value: v\n- key: w\n  value: 1\n"),
        (flow_map, "to_entries", &["-P"], "- key:\n    a: 1\n  value: v\n- key: w\n  value: 1\n"),
        (flow_map, "with_entries(.)", &[], "? {a: 1}\n: v\nw: 1\n"),
        (flow_map, "with_entries(.)", &["-P"], "? a: 1\n: v\nw: 1\n"),
        (flow_map, "to_entries | from_entries", &[], "? {a: 1}\n: v\nw: 1\n"),
        (flow_map, "to_entries | from_entries", &["-P"], "? a: 1\n: v\nw: 1\n"),
        (flow_map, "with_entries(.value = 2)", &[], "? {a: 1}\n: 2\nw: 2\n"),
        (flow_map, "(. + {}) | to_entries", &[], "- key: {a: 1}\n  value: v\n- key: w\n  value: 1\n"),
        (flow_map, "(. + {}) | to_entries", &["-P"], "- key:\n    a: 1\n  value: v\n- key: w\n  value: 1\n"),
        (flow_map, "(. + {}) | with_entries(.)", &[], "? {a: 1}\n: v\nw: 1\n"),
        (flow_map, "(. + {}) | with_entries(.)", &["-P"], "? a: 1\n: v\nw: 1\n"),
        (flow_map, "(. + {}) | to_entries | reverse | from_entries", &[], "w: 1\n? {a: 1}\n: v\n"),
        (flow_map, "(. + {}) | keys", &[], "- {a: 1}\n- w\n"),
        (flow_map, "(. + {}) | keys", &["-P"], "- a: 1\n- w\n"),
        (flow_map, "to_entries | .[0].key", &[], "{a: 1}\n"),
        // Block sequence and mapping keys stay block.
        (blk_seq, "to_entries", &[], "- key:\n    - 1\n    - 2\n  value: v\n- key: w\n  value: 1\n"),
        (blk_seq, "with_entries(.)", &[], "? - 1\n  - 2\n: v\nw: 1\n"),
        (blk_seq, "(. + {}) | to_entries", &[], "- key:\n    - 1\n    - 2\n  value: v\n- key: w\n  value: 1\n"),
        (blk_seq, "(. + {}) | with_entries(.)", &[], "? - 1\n  - 2\n: v\nw: 1\n"),
        (blk_map, "to_entries", &[], "- key:\n    a: 1\n  value: v\n- key: w\n  value: 1\n"),
        (blk_map, "with_entries(.)", &[], "? a: 1\n: v\nw: 1\n"),
        (blk_map, "(. + {}) | to_entries", &[], "- key:\n    a: 1\n  value: v\n- key: w\n  value: 1\n"),
        (blk_map, "(. + {}) | with_entries(.)", &[], "? a: 1\n: v\nw: 1\n"),
        // Nested mappings and write path (`.m |= with_entries(.)` runs without a presentation gate).
        (m_flow, ".m | to_entries", &[], "- key: [1, 2]\n  value: a\n- key: x\n  value: e\n- key: 1\n  value: f\n"),
        (m_flow, ".m | with_entries(.)", &[], "? [1, 2]\n: a\nx: e\n1: f\n"),
        (m_blk_flow_keys, ".m | to_entries", &[], "- key: [1, 2]\n  value: a\n- key: {b: 2}\n  value: c\n- key: x\n  value: e\n"),
        (m_blk_flow_keys, ".m | with_entries(.)", &[], "? [1, 2]\n: a\n? {b: 2}\n: c\nx: e\n"),
        (m_blk_flow_keys, ".m |= with_entries(.)", &[], "m:\n  ? [1, 2]\n  : a\n  ? {b: 2}\n  : c\n  x: e\n"),
        (m_seq_key, ".m |= with_entries(.)", &[], "m:\n  ? [1, 2]\n  : a\n  x: e\n"),
        (m_seq_key, ".m |= with_entries(.value |= upcase)", &[], "m:\n  ? [1, 2]\n  : A\n  x: E\n"),
        (m_map_key, ".m |= (to_entries | reverse | from_entries)", &[], "m:\n  x: e\n  ? {b: 2}\n  : c\n"),
        (m_seq_key, ".m |= with_entries(.)", &["-P"], "m:\n  ? - 1\n    - 2\n  : a\n  x: e\n"),
        (m_map_key, ".m |= with_entries(.)", &["-P"], "m:\n  ? b: 2\n  : c\n  x: e\n"),
        // Nested containers inside collection keys.
        (nested_blk, "to_entries", &[], "- key:\n    - [1, 2]\n    - {a: 3}\n  value: v\n"),
        (nested_flow, "to_entries", &[], "- key: [[1, 2], {a: 3}]\n  value: v\n"),
        (nested_flow, "with_entries(.)", &[], "? [[1, 2], {a: 3}]\n: v\n"),
        (nested_map, "to_entries", &[], "- key: {a: [1, 2], b: {c: 3}}\n  value: v\n"),
        (nested_map, "with_entries(.)", &[], "? {a: [1, 2], b: {c: 3}}\n: v\n"),
        (tagged_nested, ".m | to_entries", &[], "- key: {1: x, !t q: 2, ? [3] : 4}\n  value: v\n"),
        ("? [1, 2] # line\n: v\n", "to_entries", &[], "- key: [1, 2] # line\n  value: v\n"),
        // Multiple collection keys and entry reordering / filtering.
        (multi, "to_entries", &[], "- key: [1]\n  value: a\n- key: {b: 2}\n  value: c\n- key:\n    - 3\n  value: d\n"),
        (multi, "with_entries(.)", &[], "? [1]\n: a\n? {b: 2}\n: c\n? - 3\n: d\n"),
        (multi, "with_entries(.value = 9)", &[], "? [1]\n: 9\n? {b: 2}\n: 9\n? - 3\n: 9\n"),
        (multi, "to_entries | reverse | from_entries", &[], "? - 3\n: d\n? {b: 2}\n: c\n? [1]\n: a\n"),
        (multi, "with_entries(select(.value != \"c\"))", &[], "? [1]\n: a\n? - 3\n: d\n"),
        // Empty collection keys and literal constructed `from_entries`.
        (empty, "to_entries", &[], "- key: []\n  value: a\n- key: {}\n  value: b\n"),
        (empty, "with_entries(.)", &[], "[]: a\n{}: b\n"),
        (empty, "with_entries(.)", &["-P"], "[]: a\n{}: b\n"),
        ("{}", "[{\"key\": [1, 2], \"value\": \"a\"}] | from_entries", &[], "? - 1\n  - 2\n: a\n"),
        ("{}", "[{\"key\": {\"a\": 1}, \"value\": \"a\"}] | from_entries", &[], "? a: 1\n: a\n"),
        // Key replacements whose kind changes match yq directly.
        (flow_seq, "with_entries(select(.value == \"v\") | .key = \"z\")", &[], "z: v\n"),
        (flow_seq, "with_entries(select(.value == \"v\") | .key = {\"b\": 2})", &[], "? b: 2\n: v\n"),
        // `--eval-all` bridged collection keys.
        (ea_docs, "[.m] | .[0] | to_entries", &["ea"], "- key: [1, 2]\n  value: a\n"),
        (ea_docs, "[.m] | .[1] | to_entries", &["ea"], "- key: {b: 3}\n  value: c\n"),
        (ea_docs, "[.m] | .[0] | with_entries(.)", &["ea"], "? [1, 2]\n: a\n"),
        (ea_docs, "[.m] | .[1] | with_entries(.)", &["ea"], "? {b: 3}\n: c\n"),
        (ea_docs, "[.m] | .[0] | to_entries", &["ea", "-P"], "- key:\n    - 1\n    - 2\n  value: a\n"),
    ];
    for &(doc, filter, args, expected) in yq_rows {
        let got = run_yq_stdin(filter, doc, args)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter} {args:?} on {doc:?}");
    }
    // Presentation soundness: mutating or replacing `.key` clears `NodeSource` so a changed key
    // never inherits a stale handle or style (recorded in `docs/compliance/yq/limitations.md`).
    let sound_rows: &[(&str, &str, &str)] = &[
        (
            flow_seq,
            "with_entries(select(.value == \"v\") | .key += [3])",
            "? - 1\n  - 2\n  - 3\n: v\n",
        ),
        (
            flow_seq,
            "to_entries | (.[] | select(.value == \"v\") | .key[0]) = 9",
            "- key:\n    - 9\n    - 2\n  value: v\n- key: w\n  value: 1\n",
        ),
        (
            flow_seq,
            "to_entries | (.[] | select(.value == \"v\") | .key) = [9, 8]",
            "- key:\n    - 9\n    - 8\n  value: v\n- key: w\n  value: 1\n",
        ),
        // A leading head comment stays at the top of the output (matching yq v4.53.3) rather than
        // moving to a foot comment on `key:`, while the key's own line comment stays on `key:`.
        (
            "# head\n? [1, 2] # line\n: v\n",
            "to_entries",
            "# head\n- key: [1, 2] # line\n  value: v\n",
        ),
    ];
    for &(doc, filter, expected) in sound_rows {
        let got = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(got, (expected.to_string(), 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// Two or more collection keys (or a collection key beside a genuine `""` scalar key) in one
/// mapping stay distinct across materializing routes in yq mode (step 5e of ADR-0034, #6547).
/// Every expected output is live-verified against yq v4.53.3.
#[test]
#[rustfmt::skip]
fn multiple_collection_keys_in_one_mapping_6547() -> Result<()> {
    let two_seq = "m:\n  ? [1, 2]\n  : a\n  ? [3, 4]\n  : b\n";
    let two_map = "m:\n  ? {a: 1}\n  : x\n  ? {b: 2}\n  : y\n";
    let seq_map = "m:\n  ? [1, 2]\n  : x\n  ? {a: 1}\n  : y\n";
    let seq_empty = "m:\n  ? [1, 2]\n  : x\n  \"\": y\n";
    let empty_seq = "m:\n  \"\": y\n  ? [1, 2]\n  : x\n";
    let dup_seq = "m:\n  ? [1, 2]\n  : x\n  ? [1, 2]\n  : y\n";
    let mixed = "m:\n  ? [1, 2]\n  : a\n  ?\n    - 3\n    - 4\n  : b\n";
    let cmp_doc = "a:\n  ? [1, 2]\n  : x\n  ? [3, 4]\n  : y\nb:\n  ? [1, 2]\n  : x\nc:\n  ? [1, 2]\n  : x\n  ? [5, 6]\n  : y\n";
    let ea_doc = "m:\n  ? [1, 2]\n  : a\n  ? [3, 4]\n  : b\n---\nm:\n  ? {x: 1}\n  : c\n  \"\": d\n";
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (two_seq, ".m |= with_entries(.)", &[], "m:\n  ? [1, 2]\n  : a\n  ? [3, 4]\n  : b\n"),
        (two_seq, ".m |= with_entries(.value = .value + \"!\")", &[], "m:\n  ? [1, 2]\n  : a!\n  ? [3, 4]\n  : b!\n"),
        (two_seq, ".m as $x | $x", &[], "? [1, 2]\n: a\n? [3, 4]\n: b\n"),
        (two_seq, "[.m]", &[], "- ? [1, 2]\n  : a\n  ? [3, 4]\n  : b\n"),
        (two_seq, ".x = 1", &[], "m:\n  ? [1, 2]\n  : a\n  ? [3, 4]\n  : b\nx: 1\n"),
        (two_seq, ".m |= (. + .)", &[], "m:\n  ? [1, 2]\n  : a\n  ? [3, 4]\n  : b\n"),
        (two_seq, ".m |= (. * .)", &[], "m:\n  ? [1, 2]\n  : a\n  ? [3, 4]\n  : b\n"),
        (two_seq, ".m |= map_values(. + \"!\")", &[], "m:\n  ? [1, 2]\n  : a\n  ? [3, 4]\n  : b!\n"),
        (two_seq, "del(.m[\"\"])", &[], "m: {}\n"),
        (two_seq, ".m + {} | keys", JSON, "[[1,2],[3,4]]\n"),
        (two_seq, ".m + {} | omit([[1, 2]])", &[], "? [3, 4]\n: b\n"),
        (two_seq, ".m + {} | pick([[3, 4]])", &[], "? [3, 4]\n: b\n"),
        (two_seq, ".m + {} | .[] | key", &[], "[3, 4]\n"),
        // Two mapping keys, and sequence + mapping key.
        (two_map, ".m |= with_entries(.)", &[], "m:\n  ? {a: 1}\n  : x\n  ? {b: 2}\n  : y\n"),
        (two_map, ".m + {} | keys", JSON, "[{\"a\":1},{\"b\":2}]\n"),
        (seq_map, ".m |= with_entries(.)", &[], "m:\n  ? [1, 2]\n  : x\n  ? {a: 1}\n  : y\n"),
        (seq_map, ".m + {} | omit([[1, 2]])", &[], "? {a: 1}\n: y\n"),
        // Collection key beside a genuine `""` scalar key, in both orders.
        (seq_empty, ".m |= with_entries(.)", &[], "m:\n  ? [1, 2]\n  : x\n  \"\": y\n"),
        (seq_empty, ".m + {}", &[], "? [1, 2]\n: x\n\"\": y\n"),
        (seq_empty, ".m + {} | keys", JSON, "[[1,2],\"\"]\n"),
        (seq_empty, ".m + {} | omit([\"\"])", &[], "? [1, 2]\n: x\n"),
        (seq_empty, ".m + {} | omit([[1, 2]])", JSON, "{\"\":\"y\"}\n"),
        (seq_empty, ".m + {} | pick([\"\"])", JSON, "{\"\":\"y\"}\n"),
        (seq_empty, ".m + {} | pick([[1, 2]])", &[], "? [1, 2]\n: x\n"),
        (seq_empty, ".m + {} | .[\"\"]", JSON, "\"y\"\n"),
        (seq_empty, ".m + {} | del(.[\"\"])", &[], "{}\n"),
        (seq_empty, ".m |= map_values(. + \"!\")", &[], "m:\n  ? [1, 2]\n  : x\n  \"\": y!\n"),
        (empty_seq, ".m |= with_entries(.)", &[], "m:\n  \"\": y\n  ? [1, 2]\n  : x\n"),
        (empty_seq, ".m + {}", &[], "\"\": y\n? [1, 2]\n: x\n"),
        (empty_seq, ".m + {} | keys", JSON, "[\"\",[1,2]]\n"),
        (empty_seq, ".m + {} | .[\"\"]", JSON, "\"x\"\n"),
        (empty_seq, ".m |= map_values(. + \"!\")", &[], "m:\n  \"\": y\n  ? [1, 2]\n  : x!\n"),
        // Two identical collection keys, and mixed flow/block collection keys.
        (dup_seq, ".m + {}", &[], "? [1, 2]\n: x\n? [1, 2]\n: y\n"),
        (dup_seq, ".m |= with_entries(.)", &[], "m:\n  ? [1, 2]\n  : x\n  ? [1, 2]\n  : y\n"),
        (dup_seq, ".m + {} | omit([[1, 2]])", &[], "{}\n"),
        (dup_seq, ".m + {} | pick([[1, 2]])", &[], "? [1, 2]\n: x\n"),
        (mixed, ".m |= with_entries(.)", &[], "m:\n  ? [1, 2]\n  : a\n  ? - 3\n    - 4\n  : b\n"),
        (mixed, ".m + {} | with_entries(.)", &[], "? [1, 2]\n: a\n? - 3\n  - 4\n: b\n"),
        // Whole-mapping comparisons (`unique`, `contains`, array `-`) and `--eval-all`.
        (cmp_doc, "[.a, .a, .c] | unique | length", JSON, "2\n"),
        (cmp_doc, "[.a, .c] - [.a] | length", JSON, "1\n"),
        (cmp_doc, ".b as $b | .a | contains($b)", JSON, "true\n"),
        (cmp_doc, ".c as $c | .a | contains($c)", JSON, "false\n"),
        (ea_doc, "[.m]", &["ea"], "- ? [1, 2]\n  : a\n  ? [3, 4]\n  : b\n- ? {x: 1}\n  : c\n  \"\": d\n"),
        (ea_doc, ".m |= with_entries(.)", &["ea", "-o=json", "-I=0"], "{\"m\":{\"\":\"a\",\"\":\"b\"}}\n{\"m\":{\"\":\"c\",\"\":\"d\"}}\n"),
        (ea_doc, ".m | keys", &["ea", "-o=json", "-I=0"], "[[1,2],[3,4]]\n[{\"x\":1},\"\"]\n"),
    ];
    for &(doc, filter, args, expected) in rows {
        let got = run_yq_stdin(filter, doc, args)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter} {args:?} on {doc:?}");
    }
    Ok(())
}
