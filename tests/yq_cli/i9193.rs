//! #9193: `del(.d[] | select(...))` printed each array element after a deleted one with the comment,
//! tag, anchor and quotes of the slot it moved into. Every row was captured from yq v4.53.3.

use crate::run_yq_stdin;

const SCALARS: &str =
    "d:\n  - a # A\n  - b # B\n  - \"c\" # C\n  - b # B2\n  - 'e' # E\nn: 1 # n\n";
const MAPPINGS: &str = "d:\n  - {t: a} # A\n  - {t: b, u: !foo x} # B\n  - {t: \"c\", u: &z 0x1F} # C\n  - {t: b} # D\n";
const FLOW: &str = "d: [!!str 5, 0x1F, b, \"b\", !foo b, 1, ~, \"x\"] # L\n";
const NESTED: &str = "- t: b # 0\n  v: [1, \"b\", 3]\n- t: \"a\" # 1\n  v: [b, 'k']\n- t: b # 2\n";
const HEADS: &str =
    "d:\n  # ha\n  - a\n  # hb\n  - b\n  # hc\n  - \"c\"\ne: {x: b, y: 'q', z: b} # E\n";

#[test]
fn each_element_keeps_its_own_presentation_after_a_del_by_content_9193() {
    let rows: &[(&str, &str, &str)] = &[
        (
            SCALARS,
            "del(.d[] | select(. == \"b\"))",
            "d:\n  - a # A\n  - \"c\" # C\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.. | select(. == \"b\"))",
            "d:\n  - a # A\n  - \"c\" # C\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[0], (.d[] | select(. == \"b\")))",
            "d:\n  - \"c\" # C\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(. != \"b\"))",
            "d:\n  - b # B\n  - b # B2\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(. == \"zz\"))",
            "d:\n  - a # A\n  - b # B\n  - \"c\" # C\n  - b # B2\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(style == \"double\"))",
            "d:\n  - a # A\n  - b # B\n  - b # B2\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(line_comment == \"B\"))",
            "d:\n  - a # A\n  - \"c\" # C\n  - b # B2\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(line == 3))",
            "d:\n  - a # A\n  - \"c\" # C\n  - b # B2\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(key == 1))",
            "d:\n  - a # A\n  - \"c\" # C\n  - b # B2\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            ".n = 2 | del(.d[] | select(. == \"b\"))",
            "d:\n  - a # A\n  - \"c\" # C\n  - 'e' # E\nn: 2 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(. == \"b\")) | .n = 2",
            "d:\n  - a # A\n  - \"c\" # C\n  - 'e' # E\nn: 2 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(. == \"b\")) | .d[3] = 7",
            "d:\n  - a # A\n  - \"c\" # C\n  - 'e' # E\n  - 7\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(. == \"b\")) | .d[] |= .",
            "d:\n  - a # A\n  - \"c\" # C\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(. == \"b\")) | sort_keys(..)",
            "d:\n  - a # A\n  - \"c\" # C\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(. == \"b\")) | del(.d[0])",
            "d:\n  - \"c\" # C\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            SCALARS,
            "del(.d[] | select(. == \"b\" or . == \"c\"))",
            "d:\n  - a # A\n  - 'e' # E\nn: 1 # n\n",
        ),
        (
            MAPPINGS,
            "del(.d[] | select(.t == \"b\"))",
            "d:\n  - {t: a} # A\n  - {t: \"c\", u: &z 0x1F} # C\n",
        ),
        (
            MAPPINGS,
            "del(.d[] | select(.t == \"a\"))",
            "d:\n  - {t: b, u: !foo x} # B\n  - {t: \"c\", u: &z 0x1F} # C\n  - {t: b} # D\n",
        ),
        (
            MAPPINGS,
            "del(.d[] | select(has(\"u\")))",
            "d:\n  - {t: a} # A\n  - {t: b} # D\n",
        ),
        (
            MAPPINGS,
            "del(.d[] | select(.t == \"b\") | .t)",
            "d:\n  - {t: a} # A\n  - {u: !foo x} # B\n  - {t: \"c\", u: &z 0x1F} # C\n  - {} # D\n",
        ),
        (
            MAPPINGS,
            "del(.d[] | select(.t == \"b\")) | .d[].k = 5",
            "d:\n  - {t: a, k: 5} # A\n  - {t: \"c\", u: &z 0x1F, k: 5} # C\n",
        ),
        (
            FLOW,
            "del(.d[] | select(. == \"b\"))",
            "d: [!!str 5, 0x1F, 1, ~, \"x\"] # L\n",
        ),
        (
            FLOW,
            "del(.d[] | select(tag == \"!!str\"))",
            "d: [0x1F, !foo b, 1, ~] # L\n",
        ),
        (
            FLOW,
            "del(.d[] | select(tag == \"!foo\"))",
            "d: [!!str 5, 0x1F, b, \"b\", 1, ~, \"x\"] # L\n",
        ),
        (
            FLOW,
            "del(.d[] | select(. == 31))",
            "d: [!!str 5, 0x1F, b, \"b\", !foo b, 1, ~, \"x\"] # L\n",
        ),
        (
            NESTED,
            "del(.[] | select(.t == \"b\"))",
            "- t: \"a\" # 1\n  v: [b, 'k']\n",
        ),
        (
            NESTED,
            "del(.[].v[] | select(. == \"b\"))",
            "- t: b # 0\n  v: [1, 3]\n- t: \"a\" # 1\n  v: ['k']\n- t: b # 2\n",
        ),
        (
            NESTED,
            "del(.. | select(. == \"b\"))",
            "- v: [1, 3]\n- t: \"a\" # 1\n  v: ['k']\n- {}\n",
        ),
        (
            HEADS,
            "del(.d[] | select(. == \"a\"))",
            "d:\n  # hb\n  - b\n  # hc\n  - \"c\"\ne: {x: b, y: 'q', z: b} # E\n",
        ),
        (
            HEADS,
            "del(.d[] | select(. == \"b\"))",
            "d:\n  # ha\n  - a\n  # hc\n  - \"c\"\ne: {x: b, y: 'q', z: b} # E\n",
        ),
        (
            HEADS,
            "del(.e[] | select(. == \"b\"))",
            "d:\n  # ha\n  - a\n  # hb\n  - b\n  # hc\n  - \"c\"\ne: {y: 'q'} # E\n",
        ),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
}

/// `kind` is `alias` for the third item, which the `del` therefore keeps. The other items go, and the
/// flow style of the sequence stays. yq prints `d: [*a]`, without the `&a` it refers to.
#[test]
fn a_condition_on_an_alias_itself_leaves_the_sequence_as_it_was_9193() {
    let doc = "d: [&a b, \"c\", *a, 0x2]\nm: 1 # M\n";
    let (out, code) = run_yq_stdin("del(.d[] | select(kind == \"scalar\"))", doc, &[]).unwrap();
    assert_eq!((out.as_str(), code), ("d: [&a b]\nm: 1 # M\n", 0));
}

/// Many elements of one sequence, and one of each of many sequences: every one that stays has its own
/// comment and quotes.
#[test]
fn a_del_of_thousands_of_elements_keeps_the_others_in_place_9193() {
    let quote = |i: usize| if i.is_multiple_of(3) { "\"" } else { "" };
    let item = |i: usize| format!("- t: {q}k{i}{q} # c{i}\n  h: {}\n", i % 2, q = quote(i));
    let doc: String = (0..3000).map(item).collect();
    let odd: String = (0..3000).filter(|i| i % 2 == 1).map(item).collect();
    let (out, code) = run_yq_stdin("del(.[] | select(.h == 0))", &doc, &[]).unwrap();
    assert_eq!((out.as_str(), code), (odd.as_str(), 0));

    let nested = |i: usize, v: &str| format!("- v: [{v}'s', \"d\"] # c{i}\n");
    let doc: String = (0..1000).map(|i| nested(i, "x, ")).collect();
    let kept: String = (0..1000).map(|i| nested(i, "")).collect();
    let (out, code) = run_yq_stdin("del(.[].v[] | select(. == \"x\"))", &doc, &[]).unwrap();
    assert_eq!((out.as_str(), code), (kept.as_str(), 0));
}

/// Where a target stops the `del`, or pads a sequence, its paths are not what went: these elements
/// keep what they had.
#[test]
fn a_target_that_stops_or_pads_the_del_moves_no_presentation_9193() {
    let doc = "a: \"x\" # A\nd: [1, \"b\"] # D\n";
    for (filter, expected) in [
        ("del(.a, (1 | select(true)))", doc),
        ("del((.. | select(style == \"double\")), 1)", doc),
        (
            "del(.d[3] | select(false))",
            "a: \"x\" # A\nd: [1, \"b\", null, null] # D\n",
        ),
        ("del(.d[1] | select(false))", doc),
        (
            "del(.d[0] | select(. == 1))",
            "a: \"x\" # A\nd: [\"b\"] # D\n",
        ),
        ("del(.a[0] | select(true))", doc),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
}

const KEYS_ENV: &str = "env:\n  \"8080\": old\n  \"yes\": old\n  name: web\n";
const KEYS_M: &str = "m:\n  \"1\": b\n  k: c\n";
const KEYS_ODD: &str = "\"on\": b\n\"null\": b\n\"0x1\": b\nk: c\n";
const GAP: &str = "- v: [a, b] # v0\n- w: 1\n- v: [c, d] # v1\n";
const GAP_D: &str = "d:\n  - [a, \"b\"] # 0\n  - ~\n  - [c, d] # 2\n";
const TAGS: &str = "d: [{t: a}, {t: !foo b}]\ne: [{t: z}]\n";
const LEVELS: &str = "- v: [~, \"a\", {x: ~, y: 'q'}] # 0\n- ~\n- \"b\" # 2\n";

/// A string key that the `del` removed and a later write makes again is a string still, quoted where it
/// would read as another type. An integer in the path makes an integer key.
#[test]
fn a_string_key_written_again_after_the_del_stays_a_string_9193() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (KEYS_ENV, "del(.env[] | select(. == \"old\")) | .env[\"8080\"] = \"new\"", "env:\n  name: web\n  \"8080\": new\n"),
        (KEYS_ENV, "del(.. | select(. == \"old\")) | .env[\"8080\"] = \"new\"", "env:\n  name: web\n  \"8080\": new\n"),
        (KEYS_M, "del(.m[] | select(. == \"b\")) | .m[\"1\"] = 5", "m:\n  k: c\n  \"1\": 5\n"),
        (KEYS_M, "del(.m[] | select(. == \"b\")) | .m[\"1\"] += 5", "m:\n  k: c\n  \"1\": 5\n"),
        (KEYS_M, "del(.m[] | select(. == \"b\")) | .m[\"1\"] = .m.k", "m:\n  k: c\n  \"1\": c\n"),
        (KEYS_M, "del(.m[] | select(. == \"b\")) | .m += {\"1\": 5}", "m:\n  k: c\n  \"1\": 5\n"),
        (KEYS_M, "del(.m[] | select(. == \"b\")) | .m[1] = 5", "m:\n  k: c\n  1: 5\n"),
        (KEYS_M, "del(.m[\"1\"]) | .m[\"1\"] = 5", "m:\n  k: c\n  \"1\": 5\n"),
        (KEYS_M, "del(.m[\"1\"]) | .m[1] = 5", "m:\n  k: c\n  1: 5\n"),
        (KEYS_ODD, "del(.[] | select(. == \"b\")) | .[\"null\"] = 5", "k: c\n\"null\": 5\n"),
        (KEYS_ODD, "del(.[] | select(. == \"b\")) | .[\"0x1\"] = 5", "k: c\n\"0x1\": 5\n"),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
}

/// The same for a key that a write after another stage makes again, where the stages from the first
/// unread one are matched at once: a metadata write (`.m["1"] style="double"`) spells a key too.
#[test]
fn a_string_key_made_again_by_a_later_unread_stage_stays_a_string_9193() {
    const SEQ: &str = "m:\n  \"1\": b\n  k: c\nd: [a, \"b\", b]\n";
    const MAP: &str = "d:\n  \"1\": {k: 0}\n  x: {k: 0}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (SEQ, "del(.m[1]) | del(.m[] | select(. == \"b\")) | .m[\"1\"] style=\"double\"", "m:\n  k: c\n  \"1\": \"null\"\nd: [a, \"b\", b]\n"),
        (SEQ, "del(.m[1]) | .m[\"0x1\"] = \"n\" | .m[\"1\"] style=\"double\"", "m:\n  k: c\n  \"0x1\": n\n  \"1\": \"null\"\nd: [a, \"b\", b]\n"),
        (SEQ, "del(.d[0]) | del(.m[\"1\"]) | .m[\"1\"] style=\"double\"", "m:\n  k: c\n  \"1\": \"null\"\nd: [\"b\", b]\n"),
        (SEQ, "del(.d[0]) | del(.m[] | select(. == \"b\")) | .m[\"1\"] style=\"double\"", "m:\n  k: c\n  \"1\": \"null\"\nd: [\"b\", b]\n"),
        (SEQ, "del(.d[0]) | .x style=\"\" | .m[\"1\"] = 5 | .m = {1: 6}", "m:\n  1: 6\nd: [\"b\", b]\nx: null\n"),
        (MAP, "del(.d[1]) | .d[].k = 5 | .d[\"1\"] = 5", "d:\n  x: {k: 5}\n  \"1\": 5\n"),
        (MAP, "del(.d[1]) | .d[].k = 5 | .d[\"1\"].k = 5", "d:\n  x: {k: 5}\n  \"1\":\n    k: 5\n"),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
}

/// A `del` creates no key, so one write beside `del`s still writes the keys it spells as strings,
/// and a key a `del` removed comes back with the type the write spells: an integer in a path or in
/// a literal makes an integer key.
#[test]
fn a_write_beside_a_del_keeps_the_type_of_each_key_it_spells_9193() {
    const INT_AND_STR: &str = "m: {\"1\": b, 2: \"b\"}\nd: [a, b, \"c\"]\n";
    const INT: &str = "m: {1: b, k: c}\nd: [a, b, \"c\"]\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (INT_AND_STR, "del(.d[] | select(. == \"b\")) | .m = {\"1\": 6}", "m: {\"1\": 6}\nd: [a, \"c\"]\n"),
        (INT_AND_STR, "del(.d[0]) | .m = {\"1\": 6}", "m: {\"1\": 6}\nd: [b, \"c\"]\n"),
        (INT_AND_STR, "del(.d[0]) | .m |= {\"1\": 6}", "m: {\"1\": 6}\nd: [b, \"c\"]\n"),
        (INT_AND_STR, "del(.m[] | select(. == \"b\")) | .m = {\"1\": 6}", "m: {\"1\": 6}\nd: [a, b, \"c\"]\n"),
        (INT_AND_STR, "del(.m[] | select(. == \"b\")) | .m[\"1\"] = 6", "m: {2: \"b\", \"1\": 6}\nd: [a, b, \"c\"]\n"),
        (INT_AND_STR, "del(.m[\"1\"], .d[0]) | .m += {1: 6}", "m: {2: \"b\", 1: 6}\nd: [b, \"c\"]\n"),
        (INT, "del(.m[] | select(. == \"b\")) | .m[\"1\"] = 5", "m: {1: 5, k: c}\nd: [a, b, \"c\"]\n"),
        (INT, "del(.d[0]) | .m = {\"1\": 6}", "m: {\"1\": 6}\nd: [b, \"c\"]\n"),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
}

/// A sibling with nothing to iterate does not change what a condition on `key` picks.
#[test]
fn a_condition_on_the_key_beside_a_node_without_items_9193() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (GAP, "del(.[].v[] | select(key != 1))", "- v: [b] # v0\n- w: 1\n- v: [d] # v1\n"),
        (GAP, "del(.[].v[] | select(key != 1)) | .[0].k = 1", "- v: [b] # v0\n  k: 1\n- w: 1\n- v: [d] # v1\n"),
        (GAP, "del(.[].v[] | select(key == 1))", "- v: [a] # v0\n- w: 1\n- v: [c] # v1\n"),
        (GAP_D, "del(.d[][] | select(. == \"a\"))", "d:\n  - [\"b\"] # 0\n  - []\n  - [c, d] # 2\n"),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
}

/// A fan-out after the `del` does not hide what another stage writes outright, and `null`s go from
/// sequences at two levels.
#[test]
fn writes_around_a_fan_out_and_dels_at_two_levels_9193() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (TAGS, "del(.d[0]) | .d[] |= . | .d[0] = {\"t\": \"x\"}", "d: [{t: x}]\ne: [{t: z}]\n"),
        (TAGS, "del(.d[0]) | .d[] |= . | .d |= [{\"t\": \"n\"}]", "d: [{t: n}]\ne: [{t: z}]\n"),
        (TAGS, "del(.d[0]) | sort_keys(..) | .d[0] = {\"t\": \"x\"}", "d: [{t: x}]\ne: [{t: z}]\n"),
        (TAGS, "del(.d[0]) | .d[0].u = 1 | .d[] |= .", "d: [{t: !foo b, u: 1}]\ne: [{t: z}]\n"),
        (LEVELS, "del(.. | select(. == null))", "- v: [\"a\", {y: 'q'}] # 0\n- \"b\" # 2\n"),
        (LEVELS, "del(.[].v[] | select(. == null)) | del(.[1])", "- v: [\"a\", {x: ~, y: 'q'}] # 0\n- \"b\" # 2\n"),
        (LEVELS, "del(.[].v[] | select(. == \"a\")) | del(.[0])", "- ~\n- \"b\" # 2\n"),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
}

/// As many of one mapping's keys, and one key of each of many mappings.
#[test]
fn a_del_of_thousands_of_keys_keeps_the_others_9193() {
    let quote = |i: usize| if i.is_multiple_of(3) { "\"" } else { "" };
    let member = |i: usize| format!("k{i}: {q}v{}{q} # c{i}\n", i % 2, q = quote(i));
    let doc: String = (0..3000).map(member).collect();
    let odd: String = (0..3000).filter(|i| i % 2 == 1).map(member).collect();
    let (out, code) = run_yq_stdin("del(.[] | select(. == \"v0\"))", &doc, &[]).unwrap();
    assert_eq!((out.as_str(), code), (odd.as_str(), 0));

    let user = |i: usize, p: &str| format!("u{i}: {{{p}name: 'n'}} # c{i}\n");
    let doc: String = (0..3000).map(|i| user(i, "pass: x, ")).collect();
    let kept: String = (0..3000).map(|i| user(i, "")).collect();
    let (out, code) = run_yq_stdin("del(.[].pass)", &doc, &[]).unwrap();
    assert_eq!((out.as_str(), code), (kept.as_str(), 0));
}

const REPLAY_STYLED: &str = "d:\n  - {m: \"q\", c: 's'} # A\n  - {z: 1, m: 0x1F} # B\n  - {k: !!str 5, b: 2} # C\nn: 1 # n\n";
const REPLAY_NESTED: &str = "g:\n  d: [0x1, 2, \"x\"] # L\n  e: 1 # E\n";
const REPLAY_MAPS: &str = "d: [{t: !foo a, u: 1}, {t: b, u: !bar 2}, {t: 'c', u: \"3\"}]\n";

/// The stages after a `del` of a static item are replayed up to the first that names no one node, and what
/// follows is matched with the document they left: `del(.d[0]) | .n = 2 | sort_keys(..)`. A chain of `del`s
/// before one fan-out is #9187's.
#[test]
fn a_fan_out_after_a_del_and_other_writes_keeps_each_items_presentation() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (REPLAY_STYLED, "del(.d[0]) | .n = 2 | sort_keys(..)", "d:\n  - {m: 0x1F, z: 1} # B\n  - {b: 2, k: !!str 5} # C\nn: 2 # n\n"),
        (REPLAY_STYLED, "del(.d[0]) | .d[0].m = 3 | sort_keys(..)", "d:\n  - {m: 3, z: 1} # B\n  - {b: 2, k: !!str 5} # C\nn: 1 # n\n"),
        (REPLAY_STYLED, "(del(.d[0]) | .d[].m line_comment = \"w\")", "d:\n  - {z: 1, m: 0x1F, # w\n} # B\n  - {k: !!str 5, b: 2, m: null, # w\n} # C\nn: 1 # n\n"),
        (REPLAY_STYLED, "del(.d[0]) | .d[] style=\"\"", "d:\n  - z: 1\n    m: 0x1F\n  - # B\n    k: !!str 5\n    b: 2\nn: 1 # n\n"),
        (REPLAY_STYLED, "del(.d[0]) | (.d[] | select(.m == 31) | .u) = 3", "d:\n  - {z: 1, m: 0x1F} # B\n  - {k: !!str 5, b: 2} # C\nn: 1 # n\n"),
        (REPLAY_NESTED, "del(.g.d[1]) | .g.* |= .", "g:\n  d: [0x1, \"x\"] # L\n  e: 1 # E\n"),
        (REPLAY_MAPS, "del(.d[0]) | del(.d[].t)", "d: [{u: !bar 2}, {u: \"3\"}]\n"),
        (REPLAY_MAPS, "del(.d[0]) | del(.d[].u)", "d: [{t: b}, {t: 'c'}]\n"),
        (REPLAY_MAPS, "del(.d[1]) | del(.d[].t)", "d: [{u: 1}, {u: \"3\"}]\n"),
        (REPLAY_MAPS, "del(.d[0]) | del(.d[] | select(.t == \"b\"))", "d: [{t: 'c', u: \"3\"}]\n"),
        (REPLAY_MAPS, "del(.d[0]) | del(.d[].t) | sort_keys(..)", "d: [{u: !bar 2}, {u: \"3\"}]\n"),
        (REPLAY_MAPS, "del(.d[0]) | .d[0].u = 5 | .d[].t |= .", "d: [{t: b, u: !bar 5}, {t: 'c', u: \"3\"}]\n"),
        (REPLAY_MAPS, "del(.d[0]) | .n = 1 | sort_keys(..)", "d: [{t: b, u: !bar 2}, {t: 'c', u: \"3\"}]\nn: 1\n"),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
}

/// A later `.d = .e` replaces the array, so what the `del` removed from it does not matter.
#[test]
fn an_array_replaced_after_the_del_takes_the_copied_style() {
    let (out, code) = run_yq_stdin(
        "del(.d[]) | .d[] |= (.t = 2) | .d = .e",
        "d: [a, b]\ne: [{a: 1}]\n",
        &[],
    )
    .unwrap();
    assert_eq!((out.as_str(), code), ("d: [{a: 1}]\ne: [{a: 1}]\n", 0));
}
