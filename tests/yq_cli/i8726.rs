//! #8726: a write through an alias reaches the anchor's node when a step names a mapping key by a
//! number (`.m[0][0]` over `{0: *a}`) or a sequence index by a string (`.s["0"].p`), as yq reads
//! both. Every row is a live yq v4.53.3 capture (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;

const KEYED: &str = "x: &a [1, 2]\nm: {0: *a}\n";
const QUOTED: &str = "x: &a [1, 2]\nm: {\"0\": *a}\n";
const LIST: &str = "x: &a {p: 1}\ns: [*a]\n";
const MERGED: &str = "b: &b {0: 1, 1: 2}\nm: {<<: *b}\n";
const MERGED_QUOTED: &str = "b: &b {\"0\": 1, \"1\": 2}\nm: {<<: *b}\n";
const DEEP: &str = "b: &b {0: {q: 1}}\nm: {<<: *b}\n";
const SHIFTED: &str = "l: [0, &a {p: 1, q: 2}]\nm: *a\n";
const SEQ_ANCHOR: &str = "s: [&a [1, 2]]\ny: *a\n";
const MAP_INT_ANCHOR: &str = "m: {0: &a [1, 2]}\ny: *a\n";
const MAP_STR_ANCHOR: &str = "m: {\"0\": &a [1, 2]}\ny: *a\n";
const SLICE_MAP: &str = "x: &a [1, 2]\ns: [{0: *a}]\n";
const SLICE_MAP_QUOTED: &str = "x: &a [1, 2]\ns: [{\"0\": *a}]\n";
const SLICE_SEQ: &str = "x: &a [1, 2]\ns: [[*a]]\n";
const MAP_SEQ_ALIAS: &str = "x: &a [1, 2]\nm: {0: [*a]}\n";

/// (document, filter, what both print).
const ROWS: &[(&str, &str, &str)] = &[
    (KEYED, r".m[0][0] = 9", r#"{"x":[9,2],"m":{"0":[9,2]}}"#),
    (KEYED, r".m[0][0] += 1", r#"{"x":[2,2],"m":{"0":[2,2]}}"#),
    (
        KEYED,
        r".m[0][0] |= . + 1",
        r#"{"x":[2,2],"m":{"0":[2,2]}}"#,
    ),
    (KEYED, r".m[0][] |= 9", r#"{"x":[9,9],"m":{"0":[9,9]}}"#),
    (KEYED, r"del(.m[0][0])", r#"{"x":[2],"m":{"0":[2]}}"#),
    (
        KEYED,
        r#"setpath(["m", 0, 0]; 9)"#,
        r#"{"x":[9,2],"m":{"0":[9,2]}}"#,
    ),
    (
        KEYED,
        r#"delpaths([["m", 0, 0]])"#,
        r#"{"x":[2],"m":{"0":[2]}}"#,
    ),
    (QUOTED, r".m[0][0] = 9", r#"{"x":[9,2],"m":{"0":[9,2]}}"#),
    (LIST, r#".s["0"].p = 9"#, r#"{"x":{"p":9},"s":[{"p":9}]}"#),
    (LIST, r".s.0.p = 9", r#"{"x":{"p":9},"s":[{"p":9}]}"#),
    (LIST, r#".s["-1"].p = 9"#, r#"{"x":{"p":9},"s":[{"p":9}]}"#),
    (LIST, r#".s["0x0"].p = 9"#, r#"{"x":{"p":9},"s":[{"p":9}]}"#),
    (LIST, r#".s["0"][] = 7"#, r#"{"x":{"p":7},"s":[{"p":7}]}"#),
    (LIST, r#"del(.s["0"].p)"#, r#"{"x":{},"s":[{}]}"#),
    (
        LIST,
        r#"setpath(["s", "0", "p"]; 9)"#,
        r#"{"x":{"p":9},"s":[{"p":9}]}"#,
    ),
    (
        LIST,
        r#"delpaths([["s", "0", "p"]])"#,
        r#"{"x":{},"s":[{}]}"#,
    ),
    (
        MERGED,
        r".m[0] = 5",
        r#"{"b":{"0":5,"1":2},"m":{"0":5,"1":2}}"#,
    ),
    (
        MERGED,
        r".m[0] += 5",
        r#"{"b":{"0":6,"1":2},"m":{"0":6,"1":2}}"#,
    ),
    (
        MERGED,
        r"del(.m[0])",
        r#"{"b":{"0":1,"1":2},"m":{"0":1,"1":2}}"#,
    ),
    (
        MERGED,
        r#"del(.m["0"])"#,
        r#"{"b":{"0":1,"1":2},"m":{"0":1,"1":2}}"#,
    ),
    (
        MERGED,
        r"del(.m[0], .m[1])",
        r#"{"b":{"0":1,"1":2},"m":{"0":1,"1":2}}"#,
    ),
    (MERGED_QUOTED, r"del(.m[0])", r#"{"b":{"1":2},"m":{"1":2}}"#),
    (
        MERGED_QUOTED,
        r#"del(.m["0"])"#,
        r#"{"b":{"1":2},"m":{"1":2}}"#,
    ),
    (DEEP, r"del(.m[0].q)", r#"{"b":{"0":{}},"m":{"0":{}}}"#),
    (
        DEEP,
        r".m[0].q = 3",
        r#"{"b":{"0":{"q":3}},"m":{"0":{"q":3}}}"#,
    ),
];

/// Item 3: an anchor position shifted by an earlier deletion still tracks writes and deletions
/// through its alias (`-o=json -I=0`).
const SHIFTED_JSON_ROWS: &[(&str, &str)] = &[
    (r"del(.l[0]) | del(.m.p)", r#"{"l":[{"q":2}],"m":{"q":2}}"#),
    (
        r"del(.l[0]) | .m.p = 9",
        r#"{"l":[{"p":9,"q":2}],"m":{"p":9,"q":2}}"#,
    ),
    (
        r#"del(.l[0]) | delpaths([["m", "p"]])"#,
        r#"{"l":[{"q":2}],"m":{"q":2}}"#,
    ),
    (
        r#"del(.l[0]) | setpath(["m", "p"]; 9)"#,
        r#"{"l":[{"p":9,"q":2}],"m":{"p":9,"q":2}}"#,
    ),
    (r"del(.l[0], .m.p)", r#"{"l":[{"q":2}],"m":{"q":2}}"#),
];

/// Item 3 YAML output: anchor `&a` and alias `*a` stay intact past the shift.
const SHIFTED_YAML_ROWS: &[(&str, &str)] = &[
    (r"del(.l[0]) | del(.m.p)", "l: [&a {q: 2}]\nm: *a\n"),
    (r"del(.l[0]) | .m.p = 9", "l: [&a {p: 9, q: 2}]\nm: *a\n"),
    (
        r#"del(.l[0]) | delpaths([["m", "p"]])"#,
        "l: [&a {q: 2}]\nm: *a\n",
    ),
    (
        r#"del(.l[0]) | setpath(["m", "p"]; 9)"#,
        "l: [&a {p: 9, q: 2}]\nm: *a\n",
    ),
    (r"del(.l[0], .m.p)", "l: [&a {q: 2}]\nm: *a\n"),
];

/// Gap A: `leading_steps`, `concrete_steps`, `leaves_copy`, `is_alias_at`, `collapse_slice_member`,
/// `iterated_del_targets`, and `yq_del_step_index` all read each step by its container's kind.
const STEP_WALKER_JSON_ROWS: &[(&str, &str, &str)] = &[
    // `leading_steps` / `split_below_deleted_anchors`
    (SEQ_ANCHOR, r#"del(.s["0"], .y[0])"#, r#"{"s":[],"y":[2]}"#),
    (SEQ_ANCHOR, r"del(.s.0, .y[0])", r#"{"s":[],"y":[2]}"#),
    (SEQ_ANCHOR, r#"del(.s["-1"], .y[0])"#, r#"{"s":[],"y":[2]}"#),
    (
        SEQ_ANCHOR,
        r#"del(.s["0x0"], .y[0])"#,
        r#"{"s":[],"y":[2]}"#,
    ),
    (SEQ_ANCHOR, r#"del(.s["0"][0])"#, r#"{"s":[[2]],"y":[2]}"#),
    (
        SEQ_ANCHOR,
        r#".s["0"][0] = 9"#,
        r#"{"s":[[9,2]],"y":[9,2]}"#,
    ),
    (
        SEQ_ANCHOR,
        r#"delpaths([["s", "0"], ["y", 0]])"#,
        r#"{"s":[],"y":[2]}"#,
    ),
    (
        MAP_INT_ANCHOR,
        r"del(.m[0], .y[0])",
        r#"{"m":{"0":[2]},"y":[2]}"#,
    ),
    (MAP_STR_ANCHOR, r"del(.m[0], .y[0])", r#"{"m":{},"y":[2]}"#),
    (
        MAP_INT_ANCHOR,
        r#"del(.m["0"], .y[0])"#,
        r#"{"m":{"0":[2]},"y":[2]}"#,
    ),
    (
        MAP_STR_ANCHOR,
        r#"del(.m["0"], .y[0])"#,
        r#"{"m":{},"y":[2]}"#,
    ),
    // `collapse_slice_member` and `leaves_copy`
    (
        SLICE_MAP,
        r".s[0:1][0][0][0] = 9",
        r#"{"x":[9,2],"s":[{"0":[9,2]}]}"#,
    ),
    (
        SLICE_MAP,
        r#".s[0:1][0]["0"][0] = 9"#,
        r#"{"x":[9,2],"s":[{"0":[9,2]}]}"#,
    ),
    (
        SLICE_MAP_QUOTED,
        r".s[0:1][0][0][0] = 9",
        r#"{"x":[9,2],"s":[{"0":[9,2]}]}"#,
    ),
    (
        SLICE_MAP_QUOTED,
        r#".s[0:1][0]["0"][0] = 9"#,
        r#"{"x":[9,2],"s":[{"0":[9,2]}]}"#,
    ),
    (
        SLICE_SEQ,
        r#".s[0:1][0]["0"][0] = 9"#,
        r#"{"x":[9,2],"s":[[[9,2]]]}"#,
    ),
    (
        SLICE_SEQ,
        r#".s[0:1]["0"][0][0] = 9"#,
        r#"{"x":[9,2],"s":[[[9,2]]]}"#,
    ),
    (
        SLICE_SEQ,
        r#".s[0:1]["0"]["0"][0] = 9"#,
        r#"{"x":[9,2],"s":[[[9,2]]]}"#,
    ),
    (
        SLICE_MAP,
        r"del(.s[0:1][0][0][0])",
        r#"{"x":[2],"s":[{"0":[2]}]}"#,
    ),
    // `iterated_del_targets` and `yq_del_slice_provenance`
    (
        MAP_SEQ_ALIAS,
        r"del(.m[0][][0])",
        r#"{"x":[2],"m":{"0":[[2]]}}"#,
    ),
    (
        MAP_SEQ_ALIAS,
        r".m[0][][0] = 9",
        r#"{"x":[9,2],"m":{"0":[[9,2]]}}"#,
    ),
    (
        MAP_SEQ_ALIAS,
        r"del(.m[0][0:1][0][0])",
        r#"{"x":[2],"m":{"0":[[2]]}}"#,
    ),
    (
        MAP_SEQ_ALIAS,
        r".m[0][0:1][0][0] = 9",
        r#"{"x":[9,2],"m":{"0":[[9,2]]}}"#,
    ),
    // `concrete_steps` (`adopt_body_member_edits`, `apply_body_merge_key_deletes`,
    // `only_existing_merge`)
    (
        "b: &b {k: 1}\ns: [{<<: *b}]\n",
        r#".s["0"] |= (.k = 9)"#,
        r#"{"b":{"k":9},"s":[{"k":9}]}"#,
    ),
    (
        "b: &b {k: 1}\nm: {0: {<<: *b}}\n",
        r".m[0] |= (.k = 9)",
        r#"{"b":{"k":9},"m":{"0":{"k":9}}}"#,
    ),
    (
        "b: &b {k: 1}\ns: [{<<: *b}]\n",
        r#".s["0"] |= del(.["<<"])"#,
        r#"{"b":{"k":1},"s":[{}]}"#,
    ),
    (
        "b: &b {k: 1}\nm: {0: {<<: *b}}\n",
        r#".m[0] |= del(.["<<"])"#,
        r#"{"b":{"k":1},"m":{"0":{}}}"#,
    ),
    (
        "x: &a {p: 1}\ns: [{k: *a}]\n",
        r#".s["0"] *=? {"k": {"p": 9}}"#,
        r#"{"x":{"p":1},"s":[{"k":{}}]}"#,
    ),
    (
        "x: &a {p: 1}\nm: {0: {k: *a}}\n",
        r#".m[0] *=? {"k": {"p": 9}}"#,
        r#"{"x":{"p":1},"m":{"0":{"k":{}}}}"#,
    ),
    // `is_alias_at` (alias node properties inside `select` and `..` descent)
    (
        LIST,
        r#"del(.s["0"] | select(length == 0))"#,
        r#"{"x":{"p":1},"s":[]}"#,
    ),
    (
        LIST,
        r#"del(.s["0"] | select(has("p")))"#,
        r#"{"x":{"p":1},"s":[{"p":1}]}"#,
    ),
    (
        LIST,
        r#"(.s["0"] | select(length == 0)) = 9"#,
        r#"{"x":{"p":1},"s":[9]}"#,
    ),
    (
        "x: &a {p: 1}\nm: {\"0\": *a}\n",
        r"del(.m[0] | select(length == 0))",
        r#"{"x":{"p":1},"m":{}}"#,
    ),
    (
        "x: &a {p: 1}\nm: {0: *a}\n",
        r"del(.m[0] | select(length == 0))",
        r#"{"x":{"p":1},"m":{"0":{"p":1}}}"#,
    ),
    (
        "x: &a {p: 1}\nm: {0: *a}\n",
        r"(.m[0] | select(length == 0)) = 9",
        r#"{"x":{"p":1},"m":{"0":9}}"#,
    ),
    (
        LIST,
        r#".s["0"] |= (.. | select(type == "number")) = 9"#,
        r#"{"x":{"p":1},"s":[{"p":1}]}"#,
    ),
    (
        "x: &a {p: 1}\nm: {0: *a}\n",
        r#".m[0] |= (.. | select(type == "number")) = 9"#,
        r#"{"x":{"p":1},"m":{"0":{"p":1}}}"#,
    ),
];

/// Gap B: `del` and `delpaths` over mapping keys follow the document key's YAML tag — a key whose
/// tag is not `!!str` and whose text parses as `i64` is left untouched by every deletion shape,
/// while a `!!str` key (`"0"`, `'0'`, `!!str 0`, or JSON) and any non-`i64` key is deleted.
const DEL_KEY_TAG_JSON_ROWS: &[(&str, &str, &str)] = &[
    // Int-tagged key (`0`): every delete shape is a no-op
    ("m: {0: 1}\n", r"del(.m[0])", r#"{"m":{"0":1}}"#),
    ("m: {0: 1}\n", r#"del(.m["0"])"#, r#"{"m":{"0":1}}"#),
    ("m: {0: 1}\n", r"del(.m.0)", r#"{"m":{"0":1}}"#),
    ("m: {0: 1}\n", r"del(.m[0 + 0])", r#"{"m":{"0":1}}"#),
    ("m: {0: 1}\n", r#"del(.m[0, "0"])"#, r#"{"m":{"0":1}}"#),
    ("m: {0: 1}\n", r"del(.m[])", r#"{"m":{"0":1}}"#),
    (
        "m: {0: 1, 1: 2, a: 3}\n",
        r"del(.m[])",
        r#"{"m":{"0":1,"1":2}}"#,
    ),
    ("m: {0: 1}\n", r#"delpaths([["m", 0]])"#, r#"{"m":{"0":1}}"#),
    (
        "m: {0: 1}\n",
        r#"delpaths([["m", "0"]])"#,
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: {0: 1}\n",
        r"del(.. | select(. == 1))",
        r#"{"m":{"0":1}}"#,
    ),
    // String-tagged keys (`"0"`, `'0'`, `!!str 0`, JSON): every delete shape removes the key
    ("m: {\"0\": 1}\n", r"del(.m[0])", r#"{"m":{}}"#),
    ("m: {\"0\": 1}\n", r#"del(.m["0"])"#, r#"{"m":{}}"#),
    ("m: {\"0\": 1}\n", r"del(.m.0)", r#"{"m":{}}"#),
    ("m: {\"0\": 1}\n", r"del(.m[0 + 0])", r#"{"m":{}}"#),
    ("m: {\"0\": 1}\n", r#"del(.m[0, "0"])"#, r#"{"m":{}}"#),
    ("m: {\"0\": 1}\n", r"del(.m[])", r#"{"m":{}}"#),
    ("m: {\"0\": 1}\n", r#"delpaths([["m", 0]])"#, r#"{"m":{}}"#),
    (
        "m: {\"0\": 1}\n",
        r#"delpaths([["m", "0"]])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: {\"0\": 1}\n",
        r"del(.. | select(. == 1))",
        r#"{"m":{}}"#,
    ),
    ("m: {'0': 1}\n", r"del(.m[0])", r#"{"m":{}}"#),
    ("m: {'0': 1}\n", r#"del(.m["0"])"#, r#"{"m":{}}"#),
    ("m: {!!str 0: 1}\n", r"del(.m[0])", r#"{"m":{}}"#),
    ("m: {!!str 0: 1}\n", r#"del(.m["0"])"#, r#"{"m":{}}"#),
    ("{\"m\":{\"0\":1}}\n", r"del(.m[0])", r#"{"m":{}}"#),
    ("{\"0\":1}\n", r"del(.[0])", r"{}"),
    // Non-`!!str` explicit tags and alternate integer spellings vs non-`i64` keys
    ("m: {!!int \"0\": 1}\n", r"del(.m[0])", r#"{"m":{"0":1}}"#),
    (
        "m: {!!int \"0\": 1}\n",
        r#"del(.m["0"])"#,
        r#"{"m":{"0":1}}"#,
    ),
    ("m: {!custom 0: 1}\n", r"del(.m[0])", r#"{"m":{"0":1}}"#),
    ("m: {!custom \"0\": 1}\n", r"del(.m[0])", r#"{"m":{"0":1}}"#),
    ("m: {!!float 0: 1}\n", r"del(.m[0])", r#"{"m":{"0":1}}"#),
    ("m: {!!bool 0: 1}\n", r"del(.m[0])", r#"{"m":{"0":1}}"#),
    ("m: {!!int a: 1}\n", r"del(.m.a)", r#"{"m":{}}"#),
    ("m: {true: 1}\n", r"del(.m[true])", r#"{"m":{}}"#),
    ("m: {true: 1}\n", r#"del(.m["true"])"#, r#"{"m":{}}"#),
    ("m: {\"true\": 1}\n", r"del(.m[true])", r#"{"m":{}}"#),
    ("m: {null: 1}\n", r"del(.m[null])", r#"{"m":{}}"#),
    ("m: {null: 1}\n", r#"del(.m["null"])"#, r#"{"m":{}}"#),
    ("m: {\"null\": 1}\n", r"del(.m[null])", r#"{"m":{}}"#),
    ("m: {1.5: 1}\n", r"del(.m[1.5])", r#"{"m":{}}"#),
    ("m: {1.5: 1}\n", r#"del(.m["1.5"])"#, r#"{"m":{}}"#),
    ("m: {\"1.5\": 1}\n", r"del(.m[1.5])", r#"{"m":{}}"#),
    ("m: {0x0: 1}\n", r#"del(.m["0x0"])"#, r#"{"m":{"0x0":1}}"#),
    ("m: {\"0x0\": 1}\n", r#"del(.m["0x0"])"#, r#"{"m":{}}"#),
    (
        "m: {0o10: 1}\n",
        r#"del(.m["0o10"])"#,
        r#"{"m":{"0o10":1}}"#,
    ),
    ("m: {0b10: 1}\n", r#"del(.m["0b10"])"#, r#"{"m":{}}"#),
    (
        "m: {1_000: 1}\n",
        r#"del(.m["1_000"])"#,
        r#"{"m":{"1_000":1}}"#,
    ),
    ("m: {-1: 1}\n", r"del(.m[-1])", r#"{"m":{"-1":1}}"#),
    ("m: {-1: 1}\n", r#"del(.m["-1"])"#, r#"{"m":{"-1":1}}"#),
    ("m: {\"-1\": 1}\n", r"del(.m[-1])", r#"{"m":{}}"#),
    (
        "m: {9223372036854775807: 1}\n",
        r#"del(.m["9223372036854775807"])"#,
        r#"{"m":{"9223372036854775807":1}}"#,
    ),
    (
        "m: {9223372036854775808: 1}\n",
        r#"del(.m["9223372036854775808"])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: {-9223372036854775808: 1}\n",
        r#"del(.m["-9223372036854775808"])"#,
        r#"{"m":{"-9223372036854775808":1}}"#,
    ),
    (
        "m: {-9223372036854775809: 1}\n",
        r#"del(.m["-9223372036854775809"])"#,
        r#"{"m":{}}"#,
    ),
    // Duplicate keys: last entry's tag decides
    ("m: {0: 1, \"0\": 2}\n", r"del(.m[0])", r#"{"m":{}}"#),
    ("m: {0: 1, \"0\": 2}\n", r#"del(.m["0"])"#, r#"{"m":{}}"#),
    ("m: {\"0\": 2, 0: 1}\n", r"del(.m[0]) | .m[0]", r"1"),
    // Alias keys (`*k` has empty tag != `!!str`, so an integer-spelling alias key is int-keyed)
    (
        "k: &k 0\nm: {*k : 1}\n",
        r"del(.m[0])",
        r#"{"k":0,"m":{"0":1}}"#,
    ),
    (
        "k: &k \"0\"\nm: {*k : 1}\n",
        r"del(.m[0])",
        r#"{"k":"0","m":{"0":1}}"#,
    ),
    // Intermediate integer step in `delpaths` still descends
    (
        "m: {0: {a: 1}}\n",
        r#"delpaths([["m", 0, "a"]])"#,
        r#"{"m":{"0":{}}}"#,
    ),
    (
        "m: {\"0\": {a: 1}}\n",
        r#"delpaths([["m", 0, "a"]])"#,
        r#"{"m":{"0":{}}}"#,
    ),
    // Sibling writes, updates, and newly created keys
    (
        "m: {0: 1}\n",
        r".m.k = 2 | del(.m[0])",
        r#"{"m":{"0":1,"k":2}}"#,
    ),
    (
        "m: {0: 1}\n",
        r#".m.k = 2 | del(.m["0"])"#,
        r#"{"m":{"0":1,"k":2}}"#,
    ),
    (
        "m: {\"0\": 1}\n",
        r".m.k = 2 | del(.m[0])",
        r#"{"m":{"k":2}}"#,
    ),
    (
        "m: {\"0\": 1}\n",
        r#".m.k = 2 | del(.m["0"])"#,
        r#"{"m":{"k":2}}"#,
    ),
    ("m: {0: 1}\n", r".m[0] = 2 | del(.m[0])", r#"{"m":{"0":2}}"#),
    (
        "m: {0: 1}\n",
        r#".m["0"] = 2 | del(.m["0"])"#,
        r#"{"m":{"0":2}}"#,
    ),
    ("m: {\"0\": 1}\n", r".m[0] = 2 | del(.m[0])", r#"{"m":{}}"#),
    (
        "m: {\"0\": 1}\n",
        r#".m[0] = 2 | del(.m["0"])"#,
        r#"{"m":{}}"#,
    ),
    ("m: {}\n", r".m[0] = 1 | del(.m[0])", r#"{"m":{"0":1}}"#),
    ("m: {}\n", r#".m[0] = 1 | del(.m["0"])"#, r#"{"m":{"0":1}}"#),
    (
        "m: {}\n",
        r".m[0].a = 1 | del(.m[0])",
        r#"{"m":{"0":{"a":1}}}"#,
    ),
    ("m: {}\n", r".m[0] += 1 | del(.m[0])", r#"{"m":{"0":1}}"#),
    ("m: {}\n", r".m[0] |= 1 | del(.m[0])", r#"{"m":{"0":1}}"#),
    ("m: {}\n", r#".m["0"] = 1 | del(.m[0])"#, r#"{"m":{}}"#),
    ("m: {}\n", r#".m["0"] = 1 | del(.m["0"])"#, r#"{"m":{}}"#),
    ("m: {}\n", r".m = {0: 1} | del(.m[0])", r#"{"m":{"0":1}}"#),
    (
        "m: {0: 1}\n",
        r#".m = {"0": 1} | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: {0: 1}\n",
        r".x = .m | del(.x[0])",
        r#"{"m":{"0":1},"x":{"0":1}}"#,
    ),
    (
        "m: {\"0\": 1}\n",
        r".x = .m | del(.x[0])",
        r#"{"m":{"0":1},"x":{}}"#,
    ),
    // Sub-cursor pipe, update body, array rebase, aliases, and comma del
    ("m: {0: 1}\n", r".m | del(.[0])", r#"{"0":1}"#),
    ("m: {\"0\": 1}\n", r".m | del(.[0])", r"{}"),
    ("m: {0: 1}\n", r#".m | del(.["0"])"#, r#"{"0":1}"#),
    ("m: {\"0\": 1}\n", r#".m | del(.["0"])"#, r"{}"),
    ("m: {0: 1}\n", r".m |= del(.[0])", r#"{"m":{"0":1}}"#),
    ("m: {\"0\": 1}\n", r".m |= del(.[0])", r#"{"m":{}}"#),
    ("m: {0: 1}\n", r#".m |= del(.["0"])"#, r#"{"m":{"0":1}}"#),
    ("m: {\"0\": 1}\n", r#".m |= del(.["0"])"#, r#"{"m":{}}"#),
    (
        "s: [9, {0: 1}]\n",
        r"del(.s[0]) | del(.s[0][0])",
        r#"{"s":[{"0":1}]}"#,
    ),
    (
        "s: [9, {\"0\": 1}]\n",
        r"del(.s[0]) | del(.s[0][0])",
        r#"{"s":[{}]}"#,
    ),
    (
        "s: [9, {0: 1}]\n",
        r#"del(.s[0]) | del(.s[0]["0"])"#,
        r#"{"s":[{"0":1}]}"#,
    ),
    (
        "s: [9, {\"0\": 1}]\n",
        r#"del(.s[0]) | del(.s[0]["0"])"#,
        r#"{"s":[{}]}"#,
    ),
    (
        "a: &a {0: 1}\nb: *a\n",
        r"del(.b[0])",
        r#"{"a":{"0":1},"b":{"0":1}}"#,
    ),
    (
        "a: &a {\"0\": 1}\nb: *a\n",
        r"del(.b[0])",
        r#"{"a":{},"b":{}}"#,
    ),
    (
        "a: &a {0: 1}\nb: *a\n",
        r#"del(.b["0"])"#,
        r#"{"a":{"0":1},"b":{"0":1}}"#,
    ),
    (
        "a: &a {\"0\": 1}\nb: *a\n",
        r#"del(.b["0"])"#,
        r#"{"a":{},"b":{}}"#,
    ),
    ("m: {0: 1, a: 2}\n", r"del(.m[0], .m.a)", r#"{"m":{"0":1}}"#),
    ("m: {\"0\": 1, a: 2}\n", r"del(.m[0], .m.a)", r#"{"m":{}}"#),
    (
        "m: {0: 1, a: 2}\n",
        r#"del(.m["0"], .m.a)"#,
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: {\"0\": 1, a: 2}\n",
        r#"del(.m["0"], .m.a)"#,
        r#"{"m":{}}"#,
    ),
    // Non-root / constructed values must not inherit stale root int-key metadata (#8726).
    ("0: 99\n", r#"{"0": 1} | del(.["0"])"#, r"{}"),
    ("0: 99\n", r#"{"0": 1} | del(.[0])"#, r"{}"),
    ("0: 99\n", r"{0: 1} | del(.[0])", r#"{"0":1}"#),
    ("0: 99\n", r#"{0: 1} | del(.["0"])"#, r#"{"0":1}"#),
    (
        "m: {0: 1}\n",
        r#"{"m": {"0": 1}} | del(.m["0"])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: {0: 1}\n",
        r#"{"m": {"0": 1}} | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    (
        "0: 99\nm: {\"0\": 1}\n",
        r".m | .k = 2 | del(.[0])",
        r#"{"k":2}"#,
    ),
    (
        "0: 99\nm: {\"0\": 1}\n",
        r#".m | .k = 2 | del(.["0"])"#,
        r#"{"k":2}"#,
    ),
    (
        "m: {0: 1}\n",
        r".m | .k = 2 | del(.[0])",
        r#"{"0":1,"k":2}"#,
    ),
    (
        "0: 99\n",
        r#"[., {"0": 2}] | map(del(.[0]))"#,
        r#"[{"0":99},{}]"#,
    ),
    (
        "0: 99\na: {\"0\": 1}\nb: {0: 2}\n",
        r#"{"a": .a, "b": .b} | map_values(del(.[0]))"#,
        r#"{"a":{},"b":{"0":2}}"#,
    ),
    (
        "a: {\"0\": 1}\nb: {0: 2}\n",
        r"map_values(del(.[0]))",
        r#"{"a":{},"b":{"0":2}}"#,
    ),
    ("0: 99\n", r#"[{"0": 1}] | .[] | del(.[0])"#, r"{}"),
    (
        "0: 99\n",
        r#"[{0: 1}, {"0": 2}] | map(del(.[0]))"#,
        r#"[{"0":1},{}]"#,
    ),
    ("0: 99\n", r". | del(.[0])", r#"{"0":99}"#),
    // `|=` bodies fold int-key mutations back into the outer document (#8726).
    (
        "m: {}\n",
        r".m |= (.[0] = 1) | del(.m[0])",
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: {}\n",
        r#".m |= (.["0"] = 1) | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    (
        "s: [9, {0: 1}]\n",
        r".s |= del(.[0]) | del(.s[0][0])",
        r#"{"s":[{"0":1}]}"#,
    ),
    (
        "s: [9, {\"0\": 1}]\n",
        r".s |= del(.[0]) | del(.s[0][0])",
        r#"{"s":[{}]}"#,
    ),
    (
        "m: {0: 1}\n",
        r#".m |= {"0": 1} | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: {0: 1}\n",
        r#".m |= (. = {"0": 1}) | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: {\"0\": 1}\n",
        r".m |= {0: 1} | del(.m[0])",
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: {\"0\": 1}\n",
        r".m |= (. = {0: 1}) | del(.m[0])",
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: {0: 1}\n",
        r".m |= (.k = 2) | del(.m[0])",
        r#"{"m":{"0":1,"k":2}}"#,
    ),
    (
        "m: {0: 1}\n",
        r".m |= (. + {1: 2}) | del(.m[0], .m[1])",
        r#"{"m":{"0":1,"1":2}}"#,
    ),
    (
        "m: {0: 1}\n",
        r#".m |= (. + {"0": 2}) | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    // Pre-assignment coordinates for self-overwriting and multi-path assigns (#8726).
    (
        "a: [{0: 1}]\n",
        r".a = .a[0] | del(.a[0])",
        r#"{"a":{"0":1}}"#,
    ),
    (
        "a: [{0: 1}]\n",
        r".a = .a[-1] | del(.a[0])",
        r#"{"a":{"0":1}}"#,
    ),
    (
        "a: [9, {0: 1}]\n",
        r".a = .a[-1] | del(.a[0])",
        r#"{"a":{"0":1}}"#,
    ),
    (
        "a: [{\"0\": 1}]\n",
        r".a = .a[0] | del(.a[0])",
        r#"{"a":{}}"#,
    ),
    (
        "a: {0: 1}\nb: {\"0\": 2}\n",
        r"(.a, .b) = .a | del(.a[0], .b[0])",
        r#"{"a":{"0":1},"b":{"0":1}}"#,
    ),
    (
        "a: {0: 1}\nb: {\"0\": 2}\n",
        r"(.a, .b) = .b | del(.a[0], .b[0])",
        r#"{"a":{},"b":{}}"#,
    ),
    // `with` / eval_single wildcard bridge (#8726).
    ("m: {0: 1}\n", r"with(.m; del(.[0]))", r#"{"m":{"0":1}}"#),
    ("m: {\"0\": 1}\n", r"with(.m; del(.[0]))", r#"{"m":{}}"#),
    // Alias-sibling key creation, compound merges (+=, *=), duplicate & comma object literals.
    (
        "a: &a {}\nb: *a\n",
        r".a[0] = 1 | del(.a) | del(.b[0])",
        r#"{"b":{"0":1}}"#,
    ),
    (
        "a: &a {}\nb: *a\n",
        r".b[0] = 1 | del(.a) | del(.b[0])",
        r#"{"b":{"0":1}}"#,
    ),
    ("m: {}\n", r".m += {0: 1} | del(.m[0])", r#"{"m":{"0":1}}"#),
    ("m: {}\n", r#".m += {"0": 2} | del(.m[0])"#, r#"{"m":{}}"#),
    (
        "m: {0: 1}\n",
        r#".m += {"0": 2} | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: {0: 1}\n",
        r".m += {1: 2} | del(.m[0], .m[1])",
        r#"{"m":{"0":1,"1":2}}"#,
    ),
    ("m: {}\n", r".m *= {0: 1} | del(.m[0])", r#"{"m":{"0":1}}"#),
    (
        "m: {0: 1}\n",
        r#".m *= {"0": 2} | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: {\"0\": 1}\n",
        r".m *= {0: 2} | del(.m[0])",
        r#"{"m":{"0":2}}"#,
    ),
    (
        "m: {0: 1}\n",
        r".m *= {1: 2} | del(.m[0], .m[1])",
        r#"{"m":{"0":1,"1":2}}"#,
    ),
    (
        "m: {}\n",
        r#".m = {0: 1, "0": 2} | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: {}\n",
        r#".m = {"0": 2, 0: 1} | del(.m[0])"#,
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: {}\n",
        r#".m = ({"0": 1}, {0: 1}) | del(.m[0])"#,
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: {}\n",
        r#".m = ({0: 1}, {"0": 1}) | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    // Alias keys (both plain and quoted anchor) stay untouched by `del` in yq v4.53.3.
    (
        "k: &k \"0\"\nm: {*k: 1}\n",
        r"del(.m[0])",
        r#"{"k":"0","m":{"0":1}}"#,
    ),
    // Owned-to-JSON-cursor transitions must preserve live int_mapping_keys (#8726).
    (
        "m: [{0: 1}]\n",
        r".k = 1 | .m | .[0] | del(.[0])",
        r#"{"0":1}"#,
    ),
    (
        "m: [{0: 1}]\n",
        r".k = 1 | .m[-1] | del(.[0])",
        r#"{"0":1}"#,
    ),
    (
        "m: [{0: 1}]\n",
        r".k = 1 | (.m | .[-1]) | del(.[0])",
        r#"{"0":1}"#,
    ),
    (
        "m: [{0: 1}]\n",
        r#".k = 1 | .m["0"] | del(.[0])"#,
        r#"{"0":1}"#,
    ),
    (
        "m: [{0: 1}, {\"0\": 2}]\n",
        r".k = 1 | .m | map(del(.[0]))",
        r#"[{"0":1},{}]"#,
    ),
    (
        "m: {a: {0: 1}, b: {\"0\": 2}}\n",
        r".k = 1 | .m | map_values(del(.[0]))",
        r#"{"a":{"0":1},"b":{}}"#,
    ),
    (
        "m: [{0: 1}, {\"0\": 2}]\n",
        r".k = 1 | .m[] | del(.[0])",
        "{\"0\":1}\n{}",
    ),
    (
        "m: [{0: 1}]\n",
        r".m |= (.[0] | del(.[0]))",
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: [{\"0\": 1}]\n",
        r".k = 1 | .m | .[0] | del(.[0])",
        r"{}",
    ),
    (
        "0: 99\nm: [{\"0\": 1}]\n",
        r".k = 1 | .m | .[0] | del(.[0])",
        r"{}",
    ),
    // `|=` subpath commit resolves negative/string/int-mapping steps against pre-update target.
    (
        "m: [{0: 1}]\n",
        r".m |= .[-1] | del(.m[0])",
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: [{0: 1}]\n",
        r#".m |= .["0"] | del(.m[0])"#,
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: {0: {0: 1}}\n",
        r".m |= .[0] | del(.m[0])",
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: [{\"0\": 1}]\n",
        r".m |= .[-1] | del(.m[0])",
        r#"{"m":{}}"#,
    ),
    // Dynamic/computed integer index writes & object construction keep their integer key tag.
    (
        "m: {}\n",
        r"0 as $k | .m[$k] = 1 | del(.m[0])",
        r#"{"m":{"0":1}}"#,
    ),
    ("m: {}\n", r".m[0 + 0] = 1 | del(.m[0])", r#"{"m":{"0":1}}"#),
    (
        "m: {}\n",
        r#""0" as $k | .m[$k] = 1 | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    ("m: {}\n", r#".m["0" + ""] = 1 | del(.m[0])"#, r#"{"m":{}}"#),
    ("{}\n", r". = {(0 + 1): 5} | del(.[1])", r#"{"1":5}"#),
    ("{}\n", r#". = {("0" + ""): 5} | del(.[0])"#, r"{}"),
    ("{}\n", r"1 as $k | . = {($k): 5} | del(.[1])", r#"{"1":5}"#),
    ("{}\n", r"{(0 + 1): 5} | del(.[1])", r#"{"1":5}"#),
    (
        "m: {}\n",
        r"0 as $k | .m[$k] |= 1 | del(.m[0])",
        r#"{"m":{"0":1}}"#,
    ),
    (
        "m: {}\n",
        r"0 as $k | .m[$k] += 1 | del(.m[0])",
        r#"{"m":{"0":1}}"#,
    ),
    // Non-decimal NumberLiteral spellings keep their exact spelling in dynamic indexing & literals.
    (
        "k: 0x1\nm: {\"0x1\": 1, \"1\": 2}\n",
        r"del(.m[.k])",
        r#"{"k":1,"m":{"1":2}}"#,
    ),
    (
        "k: 01\nm: {\"01\": 1, \"1\": 2}\n",
        r"del(.m[.k])",
        r#"{"k":1,"m":{"1":2}}"#,
    ),
    (
        "k: 0x1\nm: {0x1: 1, \"1\": 2}\n",
        r"del(.m[.k])",
        r#"{"k":1,"m":{"0x1":1,"1":2}}"#,
    ),
    ("{}\n", r#". = {0x1: 5} | del(.["0x1"])"#, r#"{"0x1":5}"#),
    // Compound `|=` bodies containing mutating assigns/merges update int_mapping_keys on commit.
    (
        "m: [{0: 1}]\n",
        r#".m |= (.[0] | . = {"0": 1}) | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    (
        "m: [{0: 1}]\n",
        r".m |= (.[0] | .[1] = 2) | del(.m[1])",
        r#"{"m":{"0":1,"1":2}}"#,
    ),
    (
        "m: [{0: 1}]\n",
        r".m |= (.[0] | . += {1: 2}) | del(.m[0], .m[1])",
        r#"{"m":{"0":1,"1":2}}"#,
    ),
    (
        "m: [{0: 1}]\n",
        r#".m |= (.[0] | . += {"0": 2}) | del(.m[0])"#,
        r#"{"m":{}}"#,
    ),
    // Owned comma & recursive descent after a write preserve root int keys on `.` only.
    (
        "0: 99\n",
        r#".k = 1 | (., {"0": 2}) | del(.[0])"#,
        "{\"0\":99,\"k\":1}\n{}",
    ),
    (
        "0: 99\n",
        r".k = 1 | .. | del(.[0])",
        "{\"0\":99,\"k\":1}\n99\n1",
    ),
];

/// YAML presentation checks for Gap A and Gap B.
const YAML_PRESENTATION_ROWS: &[(&str, &str, &str)] = &[
    (LIST, r#".s["0"].p = 9"#, "x: &a {p: 9}\ns: [*a]\n"),
    (LIST, r#".s["0x0"].p = 9"#, "x: &a {p: 9}\ns: [*a]\n"),
    (KEYED, r".m[0][0] = 9", "x: &a [9, 2]\nm: {0: *a}\n"),
    (KEYED, r"del(.m[0][0])", "x: &a [2]\nm: {0: *a}\n"),
    (
        SLICE_MAP,
        r".s[0:1][0][0][0] = 9",
        "x: &a [9, 2]\ns: [{0: *a}]\n",
    ),
    (
        SLICE_MAP,
        r"del(.s[0:1][0][0][0])",
        "x: &a [2]\ns: [{0: *a}]\n",
    ),
    (
        SLICE_SEQ,
        r#".s[0:1]["0"]["0"][0] = 9"#,
        "x: &a [9, 2]\ns: [[*a]]\n",
    ),
    (
        MAP_INT_ANCHOR,
        r"del(.m[0], .y[0])",
        "m: {0: &a [2]}\ny: *a\n",
    ),
    (
        MAP_INT_ANCHOR,
        r#"del(.m["0"], .y[0])"#,
        "m: {0: &a [2]}\ny: *a\n",
    ),
    ("m: {0: 1}\n", r"del(.m[0])", "m: {0: 1}\n"),
    ("m: {0: 1}\n", r#"del(.m["0"])"#, "m: {0: 1}\n"),
    ("m: {\"0\": 1}\n", r"del(.m[0])", "m: {}\n"),
    ("m: {\"0\": 1}\n", r#"del(.m["0"])"#, "m: {}\n"),
    ("m: {0: 1, a: 2}\n", r"del(.m[0], .m.a)", "m: {0: 1}\n"),
    ("m: {\"0\": 1, a: 2}\n", r"del(.m[0], .m.a)", "m: {}\n"),
    (
        "s: [9, {0: &a 1}]\ny: *a\n",
        r"del(.s[0]) | del(.s[0][0])",
        "s: [{0: &a 1}]\ny: *a\n",
    ),
    (
        "m: {0: 1}\nother: {\"0\": 2}\n",
        r".m = .other | del(.m[0])",
        "m: {}\nother: {\"0\": 2}\n",
    ),
    (
        "m: {0: 1}\nother: {0: 2}\n",
        r".m = .other | del(.m[0])",
        "m: {0: 2}\nother: {0: 2}\n",
    ),
    (
        "m: {\"0\": 1}\nother: {0: 2}\n",
        r".m = .other | del(.m[0])",
        "m: {0: 2}\nother: {0: 2}\n",
    ),
    // Staged replay coverage: `ChainStage::Set`, `ChainStage::Del` (index & string-index), `DelItems`.
    ("m: {0: 1}\n", r#".m = {"0": 2} | del(.m[0])"#, "m: {}\n"),
    (
        "s: [9, {0: 1}]\na: 1\n",
        r".a = .s[1] | del(.s[0]) | del(.s[0][0])",
        "s: [{0: 1}]\na: {0: 1}\n",
    ),
    (
        "s: [8, 9, {0: 1}]\na: 1\n",
        r".a = .s[2] | del(.s[0], .s[1]) | del(.s[0][0])",
        "s: [{0: 1}]\na: {0: 1}\n",
    ),
    (
        "s: [8, 9, {0: 1}]\na: 1\n",
        r#".a = .s[2] | del(.s["0"]) | del(.s[1][0])"#,
        "s: [9, {0: 1}]\na: {0: 1}\n",
    ),
];

#[test]
fn a_step_read_by_the_containers_kind_writes_the_anchor() -> Result<()> {
    for &(doc, filter, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter} on {doc}");
    }
    Ok(())
}

#[test]
fn shifted_anchor_tracks_writes_and_deletions_through_alias() -> Result<()> {
    for &(filter, expected) in SHIFTED_JSON_ROWS {
        let (out, code) = run_yq_stdin(filter, SHIFTED, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (expected, 0),
            "-o=json {filter} on {SHIFTED}"
        );
    }
    for &(filter, expected) in SHIFTED_YAML_ROWS {
        let (out, code) = run_yq_stdin(filter, SHIFTED, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (expected, 0),
            "yaml {filter} on {SHIFTED}"
        );
    }
    Ok(())
}

#[test]
fn alias_step_walkers_read_each_step_by_container_kind() -> Result<()> {
    for &(doc, filter, expected) in STEP_WALKER_JSON_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter} on {doc}");
    }
    Ok(())
}

#[test]
fn del_mapping_key_follows_document_key_tag() -> Result<()> {
    for &(doc, filter, expected) in DEL_KEY_TAG_JSON_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter} on {doc}");
    }
    Ok(())
}

#[test]
fn yaml_presentation_keeps_anchors_and_untouched_int_keys() -> Result<()> {
    for &(doc, filter, expected) in YAML_PRESENTATION_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (expected, 0),
            "yaml {filter} on {doc}"
        );
    }
    // ADR-0018 rule 4(a): yq emits a dangling `y: *a` when `&a` is deleted alongside `.y[0]`;
    // succinctly resolves `*a` so the emitted YAML reads back cleanly with the expected value.
    for &(doc, filter, expected_json) in &[
        (SEQ_ANCHOR, r#"del(.s["0"], .y[0])"#, r#"{"s":[],"y":[2]}"#),
        (MAP_STR_ANCHOR, r"del(.m[0], .y[0])", r#"{"m":{},"y":[2]}"#),
    ] {
        let (yaml_out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "yaml {filter} on {doc}");
        assert!(
            !yaml_out.contains("*a"),
            "dangling *a for {filter}: {yaml_out:?}"
        );
        assert!(
            !yaml_out.contains("&a"),
            "unexpected &a for {filter}: {yaml_out:?}"
        );
        let (round_trip, rt_code) = run_yq_stdin(".", &yaml_out, &["-o=json", "-I=0"])?;
        assert_eq!(
            (round_trip.trim_end(), rt_code),
            (expected_json, 0),
            "round-trip {filter} on {yaml_out:?}"
        );
    }
    Ok(())
}

#[test]
fn collect_int_mapping_keys_does_not_blow_up_on_diamond_alias_dag() -> Result<()> {
    let mut seq_dag = String::from("m: {\"0\": 1}\nx0: &x0 [0]\n");
    for i in 1..=25 {
        seq_dag.push_str(&format!("x{i}: &x{i} [*x{}, *x{}]\n", i - 1, i - 1));
    }
    let (out, code) = run_yq_stdin(".m | del(.[0])", &seq_dag, &["-o=json", "-I=0"])?;
    assert_eq!((out.trim_end(), code), ("{}", 0));

    let mut map_dag = String::from("m: {0: 1}\nx0: &x0 {0: 1}\n");
    for i in 1..=25 {
        map_dag.push_str(&format!("x{i}: &x{i} [*x{}, *x{}]\n", i - 1, i - 1));
    }
    let (out, code) = run_yq_stdin(".m | del(.[0])", &map_dag, &["-o=json", "-I=0"])?;
    assert_eq!((out.trim_end(), code), (r#"{"0":1}"#, 0));
    Ok(())
}
