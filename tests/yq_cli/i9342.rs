//! #9342: in yq an update body runs at its target, so `path`, `key` and `parent` after a navigation
//! count from the document root: `.a |= (.k | path)` is `["a", "k"]`. `succinctly yq` counted from
//! the target. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "a: {n: 5, k: [1, 2]}\nb: {n: 1, k: [3]}\nl: [{n: 1, k: [7]}, {n: 2, k: [8, 9]}]\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    // The body navigates, then reads where it stands.
    (".a |= (.k | path)", "{\"a\":[\"a\",\"k\"],\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= (.k[] | [key, path])", "{\"a\":[0,[\"a\",\"k\",0]],\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= (.n + 1 | path)", "{\"a\":[\"a\",\"n\"],\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= (.k as $x | $x | path)", "{\"a\":[\"a\",\"k\"],\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= (.n = 9 | .k | path)", "{\"a\":[\"a\",\"k\"],\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= with_entries(.value = (.value | path))", "{\"a\":{\"n\":[\"a\",0,\"value\"],\"k\":[\"a\",1,\"value\"]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    // Several targets, each with its own position.
    (".l[] |= (.k | path)", "{\"a\":{\"n\":5,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[[\"l\",0,\"k\"],[\"l\",1,\"k\"]]}\n"),
    ("(.a, .b) |= (.k[0] | path)", "{\"a\":[\"a\",\"k\",0],\"b\":[\"b\",\"k\",0],\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    // A climb past the target reads the document as the update found it.
    (".a |= (.k | parent | .n)", "{\"a\":5,\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= (.n = 9 | .k | parent | .n)", "{\"a\":9,\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= (.k | parent | parent | keys)", "{\"a\":[\"a\",\"b\",\"l\"],\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".l[] |= (.k[0] | parent | parent | key)", "{\"a\":{\"n\":5,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[0,1]}\n"),
    (".l[] |= (.n = 9 | .m = (parent | length))", "{\"a\":{\"n\":5,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":9,\"k\":[7],\"m\":2},{\"n\":9,\"k\":[8,9],\"m\":2}]}\n"),
    // `parent(n)` climbs as `n` times `parent` does.
    (".a |= (.k[0] | parent(2) | .n)", "{\"a\":5,\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= (.k | parent(1) | .n)", "{\"a\":5,\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= (.k | parent(2) | keys)", "{\"a\":[\"a\",\"b\",\"l\"],\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".a |= (.k[0] | parent(3) | keys)", "{\"a\":[\"a\",\"b\",\"l\"],\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".l[] |= (.k[0] | parent(2) | key)", "{\"a\":{\"n\":5,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[0,1]}\n"),
    (".l[] |= (.k[0] | parent(3) | length)", "{\"a\":{\"n\":5,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[2,2]}\n"),
    (".a |= (.k | parent(9) | length)", "{\"a\":{\"n\":5,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".l[] |= (.n = 9 | .m = (parent(1) | length))", "{\"a\":{\"n\":5,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":9,\"k\":[7],\"m\":2},{\"n\":9,\"k\":[8,9],\"m\":2}]}\n"),
    (".a |= (.n = 9 | .k[0] | parent(2) | .n)", "{\"a\":9,\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    // An update inside the body stands below the outer target.
    (".a |= (.k |= (.[0] | path))", "{\"a\":{\"n\":5,\"k\":[\"a\",\"k\",0]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    ("with(.a; .n = (.k | path))", "{\"a\":{\"n\":[\"a\",\"k\"],\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    // yq's empty-stage rule still decides a nested pipe whose input is empty.
    (".a |= ((.q | select(. != null) | [path]) // 1)", "{\"a\":[],\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    // The update is itself a later stage, below the root.
    (".l | .[1] |= (.k | parent | path)", "[{\"n\":1,\"k\":[7]},[\"l\",1]]\n"),
    (".l | .[0] |= (.k |= (.[0] | path))", "[{\"n\":1,\"k\":[\"l\",0,\"k\",0]},{\"n\":2,\"k\":[8,9]}]\n"),
];

/// yq climbs to a node the update has changed and reads the new value; here such a body reads
/// nothing and writes nothing of its own (`docs/compliance/yq/limitations.md`): yq's answer, ours.
#[rustfmt::skip]
const CHANGED: &[(&str, &str, &str)] = &[
    (".a |= (.n = 9 | .n | parent | parent | .a.n)", "{\"a\":9,\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n", "{\"a\":{\"n\":9,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
    (".l[] |= (.n | parent | parent | .[1].n)", "{\"a\":{\"n\":5,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},2]}\n", "{\"a\":{\"n\":5,\"k\":[1,2]},\"b\":{\"n\":1,\"k\":[3]},\"l\":[{\"n\":1,\"k\":[7]},{\"n\":2,\"k\":[8,9]}]}\n"),
];

const SMALL: &str = "a: {n: 5, k: [1, 2]}\n";

#[rustfmt::skip]
const EMPTY_STAGE: &[(&str, &str)] = &[
    (".a |= (.k | select(false) | [4] | . |= path)", "{\"a\":[]}\n"),
    (".a |= (.k | select(false) | 3 | . |= key)", "{\"a\":3}\n"),
    (".a |= (.k[] | select(. > 5) | {\"w\": 1} | .w |= path)", "{\"a\":{\"w\":[\"w\"]}}\n"),
    (".a |= (.q[] | 3 | . |= path)", "{\"a\":[]}\n"),
    (".a.n |= (.n | (.[] as $i ireduce (0; $i)) | path)", "{\"a\":{\"n\":[],\"k\":[1,2]}}\n"),
    (".a |= (.k | select(key == \"k\") | [.] | . |= path)", "{\"a\":[\"a\",\"k\"]}\n"),
    (".a |= (.k | select(path | length == 2) | \"y\")", "{\"a\":\"y\"}\n"),
];

#[rustfmt::skip]
const AFTER_AN_UPDATE: &[(&str, &str)] = &[
    (".a |= (.n |= 8 | .k | . |= path)", "{\"a\":[\"a\",\"k\"]}\n"),
    (".a |= (.n += 1 | [.k] | . |= path)", "{\"a\":[\"a\"]}\n"),
    (".a |= (.n |= 8 | .n |= 9 | [.] | . |= path)", "{\"a\":[\"a\"]}\n"),
    (".a |= (with(.k; .[0] = 9) | .k | .[1] |= path)", "{\"a\":[9,[\"a\",\"k\",1]]}\n"),
    (".a |= (.n |= 8 | .k | .[0] |= 3 | .[1] |= (path | length))", "{\"a\":[3,3]}\n"),
    ("(.a + {}) | .n |= 8 | . |= path", "[\"a\"]\n"),
    ("(.a + {}) | .n |= 8 | .k |= path | .n |= path", "{\"n\":[\"a\",\"n\"],\"k\":[\"a\",\"k\"]}\n"),
    (".a | (.n + 1) | . |= 3 | . |= path", "[\"a\",\"n\"]\n"),
];

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_read_after_a_navigation_counts_from_the_root_9342() -> Result<()> {
    check(DOC, ROWS)
}

#[test]
fn a_climb_to_a_changed_node_reads_nothing_9342() -> Result<()> {
    let ours: Vec<(&str, &str)> = CHANGED.iter().map(|row| (row.0, row.2)).collect();
    check(DOC, &ours)
}

/// A stage after an empty one still gives its value, also when a later update reads a position.
#[test]
fn a_value_after_an_empty_stage_is_written_9342() -> Result<()> {
    check(SMALL, EMPTY_STAGE)
}

/// What follows a nested update stands where its own input does, not below that update's prefix.
#[test]
fn a_stage_after_a_nested_update_has_its_own_position_9342() -> Result<()> {
    check(SMALL, AFTER_AN_UPDATE)
}
