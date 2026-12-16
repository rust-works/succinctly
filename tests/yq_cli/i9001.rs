//! #9001: a write that replaces a container *above* a `<<` merge source leaves the merged members
//! as they were. The mappings that merged the source still share one node between them.
//!
//! Every expectation was captured from pinned yq v4.53.3 (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// Two mappings merging one anchored node, one of them with a key of its own.
const MERGED: &str = "w: {k: &x {n: 1}}\nb: {<<: *x}\nc: {<<: *x, m: 2}\n";

/// Three mappings merging it, in a sequence.
const LIST: &str = "w: {k: &x {n: 1}}\nl: [{<<: *x}, {<<: *x}, {<<: *x}]\n";

/// Two sources of one key, merged in both orders.
const TWO: &str =
    "s: {a: &a {n: 1, p: 1}}\nt: {z: &z {n: 2}}\nb: {<<: [*a, *z]}\nc: {<<: [*z, *a]}\n";

#[test]
fn replacing_above_a_merge_source_leaves_the_merged_members_9001() -> Result<()> {
    check(
        MERGED,
        &[
            (
                r#".w = {"k": {"n": 5}}"#,
                r#"{"w":{"k":{"n":5}},"b":{"n":1},"c":{"n":1,"m":2}}"#,
            ),
            (r#".w = {}"#, r#"{"w":{},"b":{"n":1},"c":{"n":1,"m":2}}"#),
            (
                r#".w |= . * {"k": {"n": 5}}"#,
                r#"{"w":{"k":{"n":5}},"b":{"n":1},"c":{"n":1,"m":2}}"#,
            ),
            (
                r#".w *= {"k": {"o": 2}}"#,
                r#"{"w":{"k":{"n":1,"o":2}},"b":{"n":1},"c":{"n":1,"m":2}}"#,
            ),
            (
                r#"setpath(["w"]; {"k": {"n": 5}})"#,
                r#"{"w":{"k":{"n":5}},"b":{"n":1},"c":{"n":1,"m":2}}"#,
            ),
            (
                r#". = {"w": {"k": {"n": 5}}, "b": .b, "c": .c}"#,
                r#"{"w":{"k":{"n":5}},"b":{"n":1},"c":{"n":1,"m":2}}"#,
            ),
            (
                r#".w = {"k": {"n": 5}} | .w.k.n = 7"#,
                r#"{"w":{"k":{"n":7}},"b":{"n":1},"c":{"n":1,"m":2}}"#,
            ),
        ],
    )
}

#[test]
fn the_mappings_that_merged_it_still_share_the_node_9001() -> Result<()> {
    check(
        MERGED,
        &[
            (
                r#".w = {} | .b.n = 3"#,
                r#"{"w":{},"b":{"n":3},"c":{"n":3,"m":2}}"#,
            ),
            (
                r#".w = {} | .c.n = 3"#,
                r#"{"w":{},"b":{"n":3},"c":{"n":3,"m":2}}"#,
            ),
            (r#".w = {} | del(.b.n)"#, r#"{"w":{},"b":{},"c":{"m":2}}"#),
            (
                r#".w = {} | .b.q = 1"#,
                r#"{"w":{},"b":{"n":1,"q":1},"c":{"n":1,"m":2}}"#,
            ),
            (
                r#".w = {} | .b.n = 3 | .w = {"k": 1}"#,
                r#"{"w":{"k":1},"b":{"n":3},"c":{"n":3,"m":2}}"#,
            ),
        ],
    )
}

#[test]
fn replacing_one_of_them_leaves_the_others_9001() -> Result<()> {
    check(
        MERGED,
        &[
            (
                r#".w = {} | .b = {"z": 1}"#,
                r#"{"w":{},"b":{"z":1},"c":{"n":1,"m":2}}"#,
            ),
            (r#".w = {} | del(.b)"#, r#"{"w":{},"c":{"n":1,"m":2}}"#),
            (
                r#".w = {} | .b = {"z": 1} | .c.n = 3"#,
                r#"{"w":{},"b":{"z":1},"c":{"n":3,"m":2}}"#,
            ),
        ],
    )
}

#[test]
fn the_next_of_them_holds_the_node_for_the_rest_9001() -> Result<()> {
    check(
        LIST,
        &[
            (
                r#".w = {} | .l[0] = {"z": 1}"#,
                r#"{"w":{},"l":[{"z":1},{"n":1},{"n":1}]}"#,
            ),
            (
                r#".w = {} | .l[0] = {"z": 1} | .l[2].n = 3"#,
                r#"{"w":{},"l":[{"z":1},{"n":3},{"n":3}]}"#,
            ),
        ],
    )
}

#[test]
fn a_write_through_the_other_source_reaches_its_new_holder_9001() -> Result<()> {
    check(
        TWO,
        &[
            (
                r#".s = {} | .b.n = 3"#,
                r#"{"s":{},"t":{"z":{"n":3}},"b":{"n":1,"p":1},"c":{"n":3,"p":1}}"#,
            ),
            (
                r#".s = {} | del(.b.n)"#,
                r#"{"s":{},"t":{"z":{}},"b":{"n":1,"p":1},"c":{"n":1,"p":1}}"#,
            ),
            (
                r#".t = {} | .c.n = 3"#,
                r#"{"s":{"a":{"n":3,"p":1}},"t":{},"b":{"n":3,"p":1},"c":{"n":2,"p":1}}"#,
            ),
            (
                r#".t = {} | del(.c.n)"#,
                r#"{"s":{"a":{"p":1}},"t":{},"b":{"n":2,"p":1},"c":{"p":1,"n":2}}"#,
            ),
        ],
    )
}

#[test]
fn an_edit_of_the_mapping_holding_the_node_keeps_the_sharing_9001() -> Result<()> {
    check(
        MERGED,
        &[
            (
                r#".w = {} | .b += {"q": 1} | .b.n = 3"#,
                r#"{"w":{},"b":{"n":3,"q":1},"c":{"n":3,"m":2}}"#,
            ),
            (
                r#".w = {} | .b = .b * {"q": 1} | .c.n = 3"#,
                r#"{"w":{},"b":{"n":3,"q":1},"c":{"n":3,"m":2}}"#,
            ),
            (
                r#".w = {} | .b |= . * {"q": 1} | .b.n = 3"#,
                r#"{"w":{},"b":{"n":3,"q":1},"c":{"n":3,"m":2}}"#,
            ),
            (
                r#".w = {} | . = . | .b.n = 3"#,
                r#"{"w":{},"b":{"n":3},"c":{"n":3,"m":2}}"#,
            ),
        ],
    )
}

#[test]
fn a_mapping_rebound_earlier_does_not_hold_the_node_9001() -> Result<()> {
    check(
        MERGED,
        &[
            (
                r#".b = {"n": 9} | .w = {}"#,
                r#"{"w":{},"b":{"n":9},"c":{"n":1,"m":2}}"#,
            ),
            (
                r#".b = {"z": 1} | .w = {}"#,
                r#"{"w":{},"b":{"z":1},"c":{"n":1,"m":2}}"#,
            ),
            (
                r#".b = {"z": 1} | .w = {} | .c.n = 3"#,
                r#"{"w":{},"b":{"z":1},"c":{"n":3,"m":2}}"#,
            ),
        ],
    )
}

#[test]
fn a_write_at_or_below_the_source_still_reaches_the_merged_members_9001() -> Result<()> {
    check(
        MERGED,
        &[
            (
                r#".w.k = {"n": 5}"#,
                r#"{"w":{"k":{"n":5}},"b":{"n":5},"c":{"n":5,"m":2}}"#,
            ),
            (
                r#".w.k.n = 5"#,
                r#"{"w":{"k":{"n":5}},"b":{"n":5},"c":{"n":5,"m":2}}"#,
            ),
            (
                r#".w |= (.k.n = 5)"#,
                r#"{"w":{"k":{"n":5}},"b":{"n":5},"c":{"n":5,"m":2}}"#,
            ),
            (
                r#".w = .w | .w.k.n = 4"#,
                r#"{"w":{"k":{"n":4}},"b":{"n":4},"c":{"n":4,"m":2}}"#,
            ),
        ],
    )
}
