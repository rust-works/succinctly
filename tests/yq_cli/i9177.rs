//! #9177: after a `del`, a write past the end of the same array printed each surviving element with
//! the comment, quotes, tag, anchor and text of the slot it moved into. Every row was captured from
//! yq v4.53.3.

use crate::run_yq_stdin;

const BLOCK: &str = "d:\n  - a # ca\n  - \"b\" # cb\n  - c # cc\nk: 1 # ck\n";
const FLOW: &str = "d: [!!bool maybe, false, &x a, !foo b, 0x1, 1, ~, null]\n";
const NESTED: &str = "m:\n  d:\n    - x: 1 # x0\n    - x: 2 # x1\nk: 1\n";
const ROOT: &str = "- a # ca\n- \"b\" # cb\n";

#[test]
fn each_element_keeps_its_own_presentation_9177() {
    let rows: &[(&str, &str, &str)] = &[
        (BLOCK, "del(.d[0]) | .d[2] = 5", "d:\n  - \"b\" # cb\n  - c # cc\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[4] = 5", "d:\n  - \"b\" # cb\n  - c # cc\n  - null\n  - null\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[1]) | .d[2] = 5", "d:\n  - a # ca\n  - c # cc\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[2]) | .d[2] = 5", "d:\n  - a # ca\n  - \"b\" # cb\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0], .d[1]) | .d[1] = 5", "d:\n  - c # cc\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | del(.d[0]) | .d[1] = 5", "d:\n  - c # cc\n  - 5\nk: 1 # ck\n"),
        (BLOCK, ".d[3] = 5 | del(.d[0])", "d:\n  - \"b\" # cb\n  - c # cc\n  - 5\nk: 1 # ck\n"),
        (BLOCK, ".d[5] = 5 | del(.d[0])", "d:\n  - \"b\" # cb\n  - c # cc\n  - null\n  - null\n  - 5\nk: 1 # ck\n"),
        (BLOCK, ".d[3] = 5 | del(.d[3])", "d:\n  - a # ca\n  - \"b\" # cb\n  - c # cc\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[2] = 5 | .d[3] = 6", "d:\n  - \"b\" # cb\n  - c # cc\n  - 5\n  - 6\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[0] = \"z\" | .d[2] = 5", "d:\n  - \"z\" # cb\n  - c # cc\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[2] = 5 | del(.d[0])", "d:\n  - c # cc\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[2] = [1]", "d:\n  - \"b\" # cb\n  - c # cc\n  - - 1\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[2].y = 1", "d:\n  - \"b\" # cb\n  - c # cc\n  - y: 1\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[2] |= 5", "d:\n  - \"b\" # cb\n  - c # cc\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[2] = .k", "d:\n  - \"b\" # cb\n  - c # cc\n  - 1 # ck\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[2] += 5", "d:\n  - \"b\" # cb\n  - c # cc\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .k = 2 | .d[2] = 5", "d:\n  - \"b\" # cb\n  - c # cc\n  - 5\nk: 2 # ck\n"),
        (BLOCK, "del(.d[-1]) | .d[2] = 5", "d:\n  - a # ca\n  - \"b\" # cb\n  - 5\nk: 1 # ck\n"),
        (BLOCK, "del(.d[0]) | .d[-1] = 5", "d:\n  - \"b\" # cb\n  - 5 # cc\nk: 1 # ck\n"),
        (BLOCK, "del(.d[7]) | .d[3] = 5", "d:\n  - a # ca\n  - \"b\" # cb\n  - c # cc\n  - 5\n  - null\n  - null\n  - null\nk: 1 # ck\n"),
        (BLOCK, "del(.d[]) | .d[1] = 5", "d:\n  - null\n  - 5\nk: 1 # ck\n"),
        (FLOW, "del(.d[0]) | .d[7] = 5", "d: [false, &x a, !foo b, 0x1, 1, ~, null, 5]\n"),
        (FLOW, "del(.d[4]) | .d[7] = 5", "d: [!!bool maybe, false, &x a, !foo b, 1, ~, null, 5]\n"),
        (FLOW, "del(.d[6]) | .d[7] = 5", "d: [!!bool maybe, false, &x a, !foo b, 0x1, 1, null, 5]\n"),
        (FLOW, "del(.d[2], .d[3]) | .d[6] = 5", "d: [!!bool maybe, false, 0x1, 1, ~, null, 5]\n"),
        (FLOW, "del(.d[0]) | .d[9] = 5", "d: [false, &x a, !foo b, 0x1, 1, ~, null, null, null, 5]\n"),
        (FLOW, ".d[8] = 5 | del(.d[0])", "d: [false, &x a, !foo b, 0x1, 1, ~, null, 5]\n"),
        (NESTED, "del(.m.d[0]) | .m.d[1] = 5", "m:\n  d:\n    - x: 2 # x1\n    - 5\nk: 1\n"),
        (NESTED, "del(.m.d[0]) | .m.d[1].x = 3", "m:\n  d:\n    - x: 2 # x1\n    - x: 3\nk: 1\n"),
        (NESTED, "del(.m.d[0].x) | .m.d[2] = 5", "m:\n  d:\n    - {}\n    - x: 2 # x1\n    - 5\nk: 1\n"),
        (ROOT, "del(.[0]) | .[1] = 5", "- \"b\" # cb\n- 5\n"),
        (ROOT, ".[2] = 5 | del(.[0])", "- \"b\" # cb\n- 5\n"),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
}

/// A stage that writes to a key with a comment and no value (`v: # c`) prints the value it wrote.
#[test]
fn a_value_written_where_it_was_absent_is_printed_9177() {
    const KEY: &str = "d: [a, b]\nv: # c\nk: 1\n";
    const ITEMS: &str = "d:\n  - v: # c0\n  - v: # c1\n  - v: # c2\n";
    const ROOT_ITEMS: &str = "- v: # c0\n- v: # c1\n- v: # c2\n";
    let rows: &[(&str, &str, &str)] = &[
        (KEY, ".v = 5 | .v = 6", "d: [a, b]\nv: 6 # c\nk: 1\n"),
        (KEY, ".v += 5 | .v = 6", "d: [a, b]\nv: 6 # c\nk: 1\n"),
        (KEY, ".v |= 5 | .v |= 6", "d: [a, b]\nv: 6 # c\nk: 1\n"),
        (
            KEY,
            "del(.d[1]) | .d[0] = 5 | .v = 6",
            "d: [5]\nv: 6 # c\nk: 1\n",
        ),
        (
            KEY,
            "del(.d[0]) | .d[1] = 5 | .v = \"s\"",
            "d: [b, 5]\nv: s # c\nk: 1\n",
        ),
        (
            KEY,
            ".d[2] = 5 | del(.d[0]) | .v = false",
            "d: [b, 5]\nv: false # c\nk: 1\n",
        ),
        (
            KEY,
            "del(.d[1]) | .d[0] = 5 | .v += 6",
            "d: [5]\nv: 6 # c\nk: 1\n",
        ),
        (
            KEY,
            "del(.d[1]) | .d[0] = 5 | .v = {\"y\": 2}",
            "d: [5]\nv: # c\n  y: 2\nk: 1\n",
        ),
        (
            KEY,
            ".v = 5 | .v = null | .v = 6",
            "d: [a, b]\nv: 6 # c\nk: 1\n",
        ),
        (
            KEY,
            "del(.d[0]) | .d[1] = 5 | .v = .k",
            "d: [b, 5]\nv: 1 # c\nk: 1\n",
        ),
        (
            KEY,
            "del(.d[0]) | .d[1] = 5 | .v.y = 2",
            "d: [b, 5]\nv: # c\n  y: 2\nk: 1\n",
        ),
        (
            ITEMS,
            "del(.d[0]) | .d[0].v = 5",
            "d:\n  - v: 5 # c1\n  - v: # c2\n",
        ),
        (
            ITEMS,
            "del(.d[0]) | .d[1].v = 5",
            "d:\n  - v: # c1\n  - v: 5 # c2\n",
        ),
        (
            ITEMS,
            "del(.d[2]) | .d[0].v = 5",
            "d:\n  - v: 5 # c0\n  - v: # c1\n",
        ),
        (
            ITEMS,
            "del(.d[0]) | .d[2].v = 5",
            "d:\n  - v: # c1\n  - v: # c2\n  - v: 5\n",
        ),
        (
            ITEMS,
            "del(.d[0]) | .d[1].v = 5 | .d[1].v = 6",
            "d:\n  - v: # c1\n  - v: 6 # c2\n",
        ),
        (
            ROOT_ITEMS,
            "del(.[0]) | .[1].v = 5",
            "- v: # c1\n- v: 5 # c2\n",
        ),
        (
            ROOT_ITEMS,
            ".[1:] | del(.[1]) | .[0].v = 5",
            "- v: 5 # c1\n",
        ),
        (
            "d: [a, b]\nv: # c\n  5\nk: 1\n",
            ".v = 5 | .v = null",
            "d: [a, b]\nv: null # c\nk: 1\n",
        ),
        (
            "d: [a, b]\nv: # c\n  5\nk: 1\n",
            "del(.d[0]) | .d[0] = 5 | .v = null",
            "d: [5]\nv: null # c\nk: 1\n",
        ),
        (
            "d: [a, b]\nv: # c\nk: 1\n",
            ".v = 5 | .v = null",
            "d: [a, b]\nv: null # c\nk: 1\n",
        ),
        (
            "d: [a, b]\nv: # c\nk: 1\n",
            "del(.d[1]) | .d[0] = 5 | .v = null",
            "d: [5]\nv: null # c\nk: 1\n",
        ),
        (
            "v: # c\n  5\nw: # cw\nk: 1\n",
            ".k = 2 | .k = 3 | .v = .w",
            "v: # c\nw: # cw\nk: 3\n",
        ),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
}
