//! #8137: a key a write or a construction creates from a string the filter spells is a string, so
//! one spelled like a number, a bool, a null or a timestamp (`"1"`, `"01"`, `"0x1"`, `"true"`,
//! `"2021-01-01"`, `""`) is quoted, as yq quotes it, and reads back as a string key. It
//! used to print bare (`.m["1"] = 5` over `m: {a: 1}` was `m: {a: 1, 1: 5}`), an integer key once
//! read back. A key the mapping already held keeps its own spelling, and an integer index makes
//! an integer key. Every row was captured from yq v4.53.3; `APPENDED_ROWS` alone pins a gap.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_stdin};

/// `(filter, input, yq's output)`: a write that creates the key.
const CREATED_ROWS: &[(&str, &str, &str)] = &[
    (".m[\"1\"] = 5", "m: {a: 1}\n", "m: {a: 1, \"1\": 5}\n"),
    (".m[\"1\"] = 5", "m:\n  a: 1\n", "m:\n  a: 1\n  \"1\": 5\n"),
    (".m[\"01\"] = 5", "m: {a: 1}\n", "m: {a: 1, \"01\": 5}\n"),
    (
        ".m[\"01\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"01\": 5\n",
    ),
    (".m[\"0x1\"] = 5", "m: {a: 1}\n", "m: {a: 1, \"0x1\": 5}\n"),
    (
        ".m[\"0x1\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"0x1\": 5\n",
    ),
    (
        ".m[\"true\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"true\": 5}\n",
    ),
    (
        ".m[\"true\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"true\": 5\n",
    ),
    (
        ".m[\"null\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"null\": 5}\n",
    ),
    (
        ".m[\"null\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"null\": 5\n",
    ),
    (
        ".m[\"2021-01-01\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"2021-01-01\": 5}\n",
    ),
    (
        ".m[\"2021-01-01\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"2021-01-01\": 5\n",
    ),
    (".m[\"\"] = 5", "m: {a: 1}\n", "m: {a: 1, \"\": 5}\n"),
    (".m[\"\"] = 5", "m:\n  a: 1\n", "m:\n  a: 1\n  \"\": 5\n"),
    (".m[\"-1\"] = 5", "m: {a: 1}\n", "m: {a: 1, \"-1\": 5}\n"),
    (
        ".m[\"-1\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"-1\": 5\n",
    ),
    (".m[\"1e3\"] = 5", "m: {a: 1}\n", "m: {a: 1, \"1e3\": 5}\n"),
    (
        ".m[\"1e3\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"1e3\": 5\n",
    ),
    (
        ".m[\".inf\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, \".inf\": 5}\n",
    ),
    (
        ".m[\".inf\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \".inf\": 5\n",
    ),
    (
        ".m[\"True\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"True\": 5}\n",
    ),
    (
        ".m[\"True\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"True\": 5\n",
    ),
    (".m[\"0o7\"] = 5", "m: {a: 1}\n", "m: {a: 1, \"0o7\": 5}\n"),
    (
        ".m[\"0o7\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"0o7\": 5\n",
    ),
    (
        ".m[\"1_000\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"1_000\": 5}\n",
    ),
    (
        ".m[\"1_000\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"1_000\": 5\n",
    ),
    (".m[\"<<\"] = 5", "m: {a: 1}\n", "m: {a: 1, \"<<\": 5}\n"),
    (
        ".m[\"<<\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"<<\": 5\n",
    ),
    (".m[\"1\"] |= 5", "m: {a: 1}\n", "m: {a: 1, \"1\": 5}\n"),
    (".m[\"1\"] += 5", "m: {a: 1}\n", "m: {a: 1, \"1\": 5}\n"),
    (".m.\"1\" = 5", "m: {a: 1}\n", "m: {a: 1, \"1\": 5}\n"),
    (
        "setpath([\"m\", \"1\"]; 5)",
        "m: {a: 1}\n",
        "m: {a: 1, \"1\": 5}\n",
    ),
    (
        ".m[\"1\"][\"1\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"1\": {\"1\": 5}}\n",
    ),
    (".[\"1\"] = 5", "m: {a: 1}\n", "m: {a: 1}\n\"1\": 5\n"),
    (
        ".n = {\"1\": 5}",
        "m: {a: 1}\n",
        "m: {a: 1}\nn:\n  \"1\": 5\n",
    ),
    (".m += {\"1\": 9}", "m: {a: 1}\n", "m: {a: 1, \"1\": 9}\n"),
    (".m *= {\"1\": 9}", "m: {a: 1}\n", "m: {a: 1, \"1\": 9}\n"),
    (".m |= {\"1\": 1}", "m: {a: 1}\n", "m: {\"1\": 1}\n"),
    (".m[] = {\"1\": 1}", "m: {a: 1}\n", "m: {a: {\"1\": 1}}\n"),
    (
        ".m[\"1\"].x[\"1\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"1\":\n    x:\n      \"1\": 5\n",
    ),
    (
        ".m[\"true\"] |= 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"true\": 5}\n",
    ),
    (
        ".m[\"true\"] += 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"true\": 5}\n",
    ),
    (".m.\"true\" = 5", "m: {a: 1}\n", "m: {a: 1, \"true\": 5}\n"),
    (
        "setpath([\"m\", \"true\"]; 5)",
        "m: {a: 1}\n",
        "m: {a: 1, \"true\": 5}\n",
    ),
    (
        ".m[\"true\"][\"true\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"true\": {\"true\": 5}}\n",
    ),
    (".[\"true\"] = 5", "m: {a: 1}\n", "m: {a: 1}\n\"true\": 5\n"),
    (
        ".n = {\"true\": 5}",
        "m: {a: 1}\n",
        "m: {a: 1}\nn:\n  \"true\": 5\n",
    ),
    (
        ".m += {\"true\": 9}",
        "m: {a: 1}\n",
        "m: {a: 1, \"true\": 9}\n",
    ),
    (
        ".m *= {\"true\": 9}",
        "m: {a: 1}\n",
        "m: {a: 1, \"true\": 9}\n",
    ),
    (".m |= {\"true\": 1}", "m: {a: 1}\n", "m: {\"true\": 1}\n"),
    (
        ".m[] = {\"true\": 1}",
        "m: {a: 1}\n",
        "m: {a: {\"true\": 1}}\n",
    ),
    (
        ".m[\"true\"].x[\"true\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"true\":\n    x:\n      \"true\": 5\n",
    ),
    (".m[\"0x1\"] |= 5", "m: {a: 1}\n", "m: {a: 1, \"0x1\": 5}\n"),
    (".m[\"0x1\"] += 5", "m: {a: 1}\n", "m: {a: 1, \"0x1\": 5}\n"),
    (".m.\"0x1\" = 5", "m: {a: 1}\n", "m: {a: 1, \"0x1\": 5}\n"),
    (
        "setpath([\"m\", \"0x1\"]; 5)",
        "m: {a: 1}\n",
        "m: {a: 1, \"0x1\": 5}\n",
    ),
    (
        ".m[\"0x1\"][\"0x1\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, \"0x1\": {\"0x1\": 5}}\n",
    ),
    (".[\"0x1\"] = 5", "m: {a: 1}\n", "m: {a: 1}\n\"0x1\": 5\n"),
    (
        ".n = {\"0x1\": 5}",
        "m: {a: 1}\n",
        "m: {a: 1}\nn:\n  \"0x1\": 5\n",
    ),
    (
        ".m += {\"0x1\": 9}",
        "m: {a: 1}\n",
        "m: {a: 1, \"0x1\": 9}\n",
    ),
    (
        ".m *= {\"0x1\": 9}",
        "m: {a: 1}\n",
        "m: {a: 1, \"0x1\": 9}\n",
    ),
    (".m |= {\"0x1\": 1}", "m: {a: 1}\n", "m: {\"0x1\": 1}\n"),
    (
        ".m[] = {\"0x1\": 1}",
        "m: {a: 1}\n",
        "m: {a: {\"0x1\": 1}}\n",
    ),
    (
        ".m[\"0x1\"].x[\"0x1\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  \"0x1\":\n    x:\n      \"0x1\": 5\n",
    ),
    (".m[~] = 5", "m: {a: 1}\n", "m: {a: 1, ~: 5}\n"),
    (
        ".n = {\"~\": 5}",
        "m: {a: 1}\n",
        "m: {a: 1}\nn:\n  \"~\": 5\n",
    ),
    (".m.1 = 5", "m: {a: 1}\n", "m: {a: 1, \"1\": 5}\n"),
    (
        ".a[0][\"1\"] = 5",
        "a: [{x: 1}, {1: y}]\n",
        "a: [{x: 1, \"1\": 5}, {1: y}]\n",
    ),
    (
        ".a[][\"1\"] = 5",
        "a: [{x: 1}, {1: y}]\n",
        "a: [{x: 1, \"1\": 5}, {1: 5}]\n",
    ),
];

/// `(filter, input, yq's output)` over a mapping whose keys are typed or quoted in the source: a key
/// it already held, an integer index and a write elsewhere leave every key as it was.
const HELD_ROWS: &[(&str, &str, &str)] = &[
    (".m[\"1\"] = 5", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: 5, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n"),
    (".m[\"true\"] = 5", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: a, true: 5, \"2\": c, '0x1': d, 2021-01-01: e}\n"),
    (".m[\"2\"] = 5", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: a, true: b, \"2\": 5, '0x1': d, 2021-01-01: e}\n"),
    (".m[\"0x1\"] = 5", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: a, true: b, \"2\": c, '0x1': 5, 2021-01-01: e}\n"),
    (".m[1] = 5", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: 5, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n"),
    (".m[0x1] = 5", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: a, true: b, \"2\": c, '0x1': 5, 2021-01-01: e}\n"),
    (".x = 1", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\nx: 1\n"),
    (".m |= with_entries(.value = 0)", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: 0, true: 0, \"2\": 0, '0x1': 0, 2021-01-01: 0}\n"),
    (".m[\"9\"] = 5", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e, \"9\": 5}\n"),
    (".n = .m", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n", "m: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\nn: {1: a, true: b, \"2\": c, '0x1': d, 2021-01-01: e}\n"),
];

/// `(filter, input, yq's output)`: a pipe of several stages, where a stage before or after the
/// write can reorder, rename, fill or replace the node or write the key again as an integer. No
/// key is marked for such a filter, so an integer key yq prints bare stays bare here (a new string
/// key is left bare too, the gap `limitations.md` records).
const MULTI_STAGE_ROWS: &[(&str, &str, &str)] = &[
    (
        ".m[1] = 5 | .m[\"1\"] = 3",
        "m: {a: 1}\n",
        "m: {a: 1, 1: 3}\n",
    ),
    (
        ".m[\"1\"] = 5 | del(.m[\"1\"]) | .m[1] = 6",
        "m: {a: 1}\n",
        "m: {a: 1, 1: 6}\n",
    ),
    (".m[\"1\"] = 5 | .m = {1: 6}", "m: {a: 1}\n", "m: {1: 6}\n"),
    (
        ".m = {\"1\": 5} | .m = {1: 6}",
        "m: {a: 1}\n",
        "m: {1: 6}\n",
    ),
    (".m = {1: 6} | .m[\"1\"] = 3", "m: {a: 1}\n", "m: {1: 3}\n"),
    (
        ".m.x[\"1\"] = 5 | .m.x = {} | .m.x[1] = 6",
        "m: {a: 1}\n",
        "m: {a: 1, x: {1: 6}}\n",
    ),
    (
        ".a |= reverse | .a[0][\"1\"] = 5",
        "a: [{x: 1}, {1: y}]\n",
        "a: [{1: 5}, {x: 1}]\n",
    ),
    (
        "del(.a[0]) | .a[][\"1\"] = 5",
        "a: [{x: 1}, {1: y}]\n",
        "a: [{1: 5}]\n",
    ),
    (
        ".a |= [{}] + . | .a[1][\"1\"] = 5",
        "a: [{1: x}]\n",
        "a: [{}, {1: 5}]\n",
    ),
    (
        ".a |= sort_by(.k) | .a[1][\"1\"] = 5",
        "a: [{k: 2, 1: x}, {k: 1}]\n",
        "a: [{k: 1}, {k: 2, 1: 5}]\n",
    ),
    (
        "(.m | key) = \"n\" | .n[\"1\"] = 5",
        "m: {1: a}\n",
        "n: {1: 5}\n",
    ),
];

/// `(filter, input, yq's output)`: one key spelled two ways, by a `,` of paths or by a construction
/// with a literal and a computed or integer key of the same text, where yq keeps the integer key.
/// Such a write or construction marks nothing.
const SAME_TEXT_ROWS: &[(&str, &str, &str)] = &[
    ("(.m[1], .m[\"1\"]) += \"z\"", "m: {}\n", "m:\n  1: zz\n"),
    (
        "(.m[1], .m[\"1\"]) |= . + \"z\"",
        "m: {}\n",
        "m:\n  1: zz\n",
    ),
    (".m | (.[1], .[\"1\"]) += \"z\"", "m: {}\n", "1: zz\n"),
    (".m = {\"1\": 5, 1: 6}", "m: {}\n", "m:\n  1: 6\n"),
    (".m = {\"1\": 5, (1): 6}", "m: {}\n", "m:\n  1: 6\n"),
    ("{\"1\": 5, 1: 6}", "m: {}\n", "1: 6\n"),
    ("{\"1\": 5, (1): 6}", "m: {}\n", "1: 6\n"),
    (".m = {\"true\": 5, true: 6}", "m: {}\n", "m:\n  true: 6\n"),
    (
        ".m = {\"1\": 5, \"2\": 6}",
        "m: {}\n",
        "m:\n  \"1\": 5\n  \"2\": 6\n",
    ),
    (
        ".m[\"1\"] = 5",
        "x: &x {1: a}\nm: *x\n",
        "x: &x {1: 5}\nm: *x\n",
    ),
    (
        ".m[\"1\"] = 5",
        "m: {}\n---\nm: {1: a}\n",
        "m:\n  \"1\": 5\n---\nm: {1: 5}\n",
    ),
];

/// `(filter, input, yq's output)`: a construction that writes a literal key twice, whose last value
/// is the one kept, and a sequence construction, whose elements a generator or `empty` puts out of
/// step with its values. Neither marks anything, so what yq writes bare stays bare; a string key
/// inside a sequence construction is left bare too (`[{"1": 5}]`, the gap `limitations.md` records).
const REPEATED_ROWS: &[(&str, &str, &str)] = &[
    (
        "{\"a\": {\"1\": 5}, \"a\": {1: 6}}",
        "x: {1: a}\n",
        "a:\n  1: 6\n",
    ),
    (
        "{\"a\": {\"1\": 5}, \"a\": .x}",
        "x:\n  1: a\n",
        "a:\n  1: a\n",
    ),
    (
        "{\"a\": [{\"1\": 5}], \"a\": [.x]}",
        "x:\n  1: a\n",
        "a:\n  - 1: a\n",
    ),
    (
        ".n = {\"a\": {\"1\": 5}, \"a\": .x}",
        "x:\n  1: a\n",
        "x:\n  1: a\nn:\n  a:\n    1: a\n",
    ),
    (
        ".x |= {\"a\": {\"1\": 5}, \"a\": .}",
        "x: {1: a}\n",
        "x: {a: {1: a}}\n",
    ),
    (
        "[{\"1\": 5, \"z\": select(false)}, .l[]]",
        "l:\n  - 1: a\n  - 1: b\n",
        "- 1: a\n- 1: b\n",
    ),
];

/// `(filter, input, yq's output)`: a construction whose value can yield nothing (`.e[]`,
/// `select(false)`) leaves the document as it was, keys and all. A construction marks its keys only
/// when every value is a literal scalar or such a construction in turn, so a value that reads the
/// document leaves the keys bare (`{"1": .a}`, the gap `limitations.md` records).
const EMPTY_VALUE_ROWS: &[(&str, &str, &str)] = &[
    (
        ".a = {\"1\": .e[]}",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
    ),
    (
        ".a = {\"1\": select(false)}",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
    ),
    (
        ".a = {\"1\": 5, \"b\": .e[]}",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
    ),
    (
        ".a = {\"1\": (.a | select(false))}",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
    ),
    (
        ".a |= {\"1\": select(false)}",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
    ),
    (
        ".m = {\"2\": {\"1\": .e[]}}",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
    ),
    (
        ". = {\"a\": {\"1\": .e[]}}",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
    ),
    (
        ".s[] = {\"1\": .e[]}",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
    ),
    (
        ".s[0] = {\"1\": .e[]}",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
        "a:\n  1: x\nm:\n  2:\n    1: y\ns:\n  - 1: z\ne: []\n",
    ),
];

/// `(filter, input, yq's output)`: the walk over the written document. A merge keeps a held key and
/// writes no key it was told to skip (`*=?`), a copy keeps the copied node's own keys, a step the
/// writer cannot follow (an integer over a mapping, `0x0` over a sequence) leaves what is below it
/// as it was, and a sequence the write creates, or one with nothing to carry, is marked by slot.
const WALK_ROWS: &[(&str, &str, &str)] = &[
    (".m *=? {\"1\": 5, \"a\": 2}", "m: {a: 1}\n", "m: {a: 2}\n"),
    (".m *=? {\"1\": 5}", "m: ~\n", "m: {}\n"),
    (".m *= {\"1\": 9}", "m: {\"1\": a}\n", "m: {\"1\": 9}\n"),
    (".m *= {\"1\": 9}", "m: {'1': a}\n", "m: {'1': 9}\n"),
    (
        ".m *= {\"1\": 9, \"2\": 3}",
        "m:\n  \"1\": a\n",
        "m:\n  \"1\": 9\n  \"2\": 3\n",
    ),
    (
        ".m *=n {\"1\": 9, \"2\": 3}",
        "m: {\"1\": a}\n",
        "m: {\"1\": a, \"2\": 3}\n",
    ),
    (".m[\"1\"] = .m.a", "m: {a: 1}\n", "m: {a: 1, \"1\": 1}\n"),
    (
        ".m[\"1\"] = .j",
        "m:\n  a: 1\nj:\n  true: x\n",
        "m:\n  a: 1\n  \"1\":\n    true: x\nj:\n  true: x\n",
    ),
    (".m[1][\"1\"] = 5", "m: {1: {1: x}}\n", "m: {1: {1: 5}}\n"),
    (
        ".m[1][\"1\"] = 5",
        "m:\n  1:\n    \"1\": x\n",
        "m:\n  1:\n    \"1\": 5\n",
    ),
    (".a[0x0][\"1\"] = 5", "a: [{1: x}]\n", "a: [{1: 5}]\n"),
    (
        ".m.x[0][\"1\"] = 5",
        "m: {a: 1}\n",
        "m: {a: 1, x: [{\"1\": 5}]}\n",
    ),
    (
        ".m.x[0][\"1\"] = 5",
        "m:\n  a: 1\n",
        "m:\n  a: 1\n  x:\n    - \"1\": 5\n",
    ),
    (
        ".a[0][\"1\"] = 5",
        "a:\n  - x: 1\n",
        "a:\n  - x: 1\n    \"1\": 5\n",
    ),
    (
        ".a[][\"1\"] = 5",
        "a:\n  - x: 1\n  - 1: y\n",
        "a:\n  - x: 1\n    \"1\": 5\n  - 1: 5\n",
    ),
    (".[0][\"1\"] = 5", "- x: 1\n", "- x: 1\n  \"1\": 5\n"),
    (
        ".[][\"1\"] = 5",
        "- x: 1\n- 1: y\n",
        "- x: 1\n  \"1\": 5\n- 1: 5\n",
    ),
    (
        ".a[0][\"1\"] = 5",
        "m: 1 # c\na:\n  - x: 1\n",
        "m: 1 # c\na:\n  - x: 1\n    \"1\": 5\n",
    ),
    (".a[\"0\"][\"1\"] = 5", "a: [{1: x}]\n", "a: [{1: 5}]\n"),
    (
        ".a[\"0\"][\"1\"] = 5",
        "a:\n  - \"1\": x\n",
        "a:\n  - \"1\": 5\n",
    ),
];

/// `(filter, input, output here)`: `+=` appending a construction to a sequence marks nothing, so the
/// appended key stays bare, where yq prints `"1":` (the gap `limitations.md` records).
const APPENDED_ROWS: &[(&str, &str, &str)] = &[
    (".m += {\"1\": 5}", "m: [1]\n", "m: [1, {1: 5}]\n"),
    (".m += {\"1\": 5}", "m:\n  - 1\n", "m:\n  - 1\n  - 1: 5\n"),
];

/// `(filter, yq's output)` on `a: 1`: a construction's string-literal keys, and `{1: 5}`, whose
/// key yq types as an integer.
const CONSTRUCTED_ROWS: &[(&str, &str)] = &[
    ("{\"1\": 5}", "\"1\": 5\n"),
    ("{\"a\": {\"true\": 2}}", "a:\n  \"true\": 2\n"),
    ("{1: 5}", "1: 5\n"),
    ("{\"\": 5}", "\"\": 5\n"),
];

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, input, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_key_a_write_creates_is_a_string_8137() -> Result<()> {
    assert_rows(CREATED_ROWS)
}

#[test]
fn a_key_the_mapping_held_keeps_its_spelling_8137() -> Result<()> {
    assert_rows(HELD_ROWS)
}

#[test]
fn a_pipe_of_writes_leaves_an_integer_key_bare_8137() -> Result<()> {
    assert_rows(MULTI_STAGE_ROWS)
}

#[test]
fn one_key_spelled_two_ways_is_left_as_yq_writes_it_8137() -> Result<()> {
    assert_rows(SAME_TEXT_ROWS)?;
    let (stdout, code) = run_yq_stdin(r#".m["1"] = 5"#, "m: {}\n---\nm: {1: a}\n", &["ea"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("m:\n  \"1\": 5\n---\nm: {1: 5}\n", 0),
        "ea"
    );
    // `--jq-extensions` spells a key as a bare identifier, which yq (`{true: 5}`, no flag) reads as
    // the bool it names; the construction marks nothing.
    let (stdout, code) = run_yq_stdin(".m = {true: 5}", "m: {}\n", &["--jq-extensions"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("m:\n  true: 5\n", 0),
        "--jq-extensions"
    );
    Ok(())
}

#[test]
fn a_repeated_key_or_a_sequence_construction_marks_nothing_8137() -> Result<()> {
    assert_rows(REPEATED_ROWS)
}

#[test]
fn a_construction_that_can_yield_nothing_marks_nothing_8137() -> Result<()> {
    assert_rows(EMPTY_VALUE_ROWS)
}

#[test]
fn the_walk_marks_only_the_keys_the_write_created_8137() -> Result<()> {
    assert_rows(WALK_ROWS)
}

#[test]
fn a_construction_appended_to_a_sequence_marks_nothing_8137() -> Result<()> {
    assert_rows(APPENDED_ROWS)
}

#[test]
fn a_constructed_key_is_a_string_8137() -> Result<()> {
    for (filter, expected) in CONSTRUCTED_ROWS {
        let (stdout, code) = run_yq_stdin(filter, "a: 1\n", &[])?;
        assert_eq!((stdout.as_str(), code), (*expected, 0), "{filter}");
    }
    let (stdout, code) = run_yq_stdin(r#"{"1": 5, "true": {"null": 1}}"#, "", &["-n"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("\"1\": 5\n\"true\":\n  \"null\": 1\n", 0),
        "-n"
    );
    Ok(())
}

#[test]
fn the_other_routes_quote_a_created_key_8137() -> Result<()> {
    let (stdout, code) = run_yq_stdin(r#".m["1"] = 5"#, "m: {a: 1}\n", &["ea"])?;
    assert_eq!((stdout.as_str(), code), ("m: {a: 1, \"1\": 5}\n", 0), "ea");
    let (stdout, code) = run_yq_stdin(r#".m["1"] = 5"#, "m: {a: 1, \"2\": 2}\n", &["-P"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("m:\n  a: 1\n  \"2\": 2\n  \"1\": 5\n", 0),
        "-P"
    );
    let (stdout, code) = run_yq_stdin(
        r#".m["1"] = 5 | .n = {"true": 1}"#,
        r#"{"m": {"a": 1}}"#,
        &["-p", "json", "-o", "yaml"],
    )?;
    assert_eq!(
        (stdout.as_str(), code),
        ("m:\n  a: 1\n  \"1\": 5\nn:\n  \"true\": 1\n", 0),
        "-p json"
    );
    let mut file = NamedTempFile::new()?;
    write!(file, "m:\n  a: 1\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", r#".m["1"] = 5"#])
        .arg(file.path())
        .stdin(Stdio::null())
        .output()?;
    assert!(output.status.success(), "-i");
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "m:\n  a: 1\n  \"1\": 5\n",
        "-i"
    );
    Ok(())
}

/// The output reads back with the key's type: a string where the filter wrote one, the source's
/// integer and bool keys where it did not (yq: `- '!!str'` for `"1"`, `- '!!int'` for `1`).
#[test]
fn the_output_reads_back_with_string_keys_8137() -> Result<()> {
    for (filter, expected) in [
        (r#".m["1"] = 5"#, "- '!!str'\n- '!!str'\n"),
        (r#".m["true"] = 5"#, "- '!!str'\n- '!!str'\n"),
        (".m[1] = 5", "- '!!str'\n- '!!int'\n"),
    ] {
        let (written, code) = run_yq_stdin(filter, "m: {a: 1}\n", &[])?;
        assert_eq!(code, 0, "{filter}");
        let (types, code) = run_yq_stdin(".m | keys | map(type)", &written, &[])?;
        assert_eq!((types.as_str(), code), (expected, 0), "{filter}: {written}");
    }
    Ok(())
}

/// `succinctly jq` is unchanged: its keys are always strings, and JSON prints them quoted.
#[test]
fn jq_is_unchanged_8137() -> Result<()> {
    let (stdout, code) = run_jq_stdin(r#".m["1"] = 5"#, r#"{"m": {"a": 1}}"#, &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("{\"m\":{\"a\":1,\"1\":5}}\n", 0));
    Ok(())
}
