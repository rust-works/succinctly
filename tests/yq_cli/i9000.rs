//! #9000: a write that replaces a container *above* an anchor, with a right side that edits no
//! node, leaves the anchored node as it was: nothing that now stands at its position is copied
//! into its aliases. A write that does edit the anchored node still reaches them.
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

/// An anchor and its alias side by side in a sequence, and one more alias outside it.
const SEQUENCE: &str = "items: [&p {n: 1}, *p, {n: 7}]\nq: *p\n";

/// A mapping holding an anchor and its alias, with a second alias outside it.
const MAPPING: &str =
    "a: &x {n: 1, m: [1, 2]}\nb: *x\nc: {n: 2}\nw:\n  k: &y {z: 1}\n  j: *y\nv: *y\n";

#[test]
fn replacing_the_sequence_holding_an_anchor_copies_nothing_into_its_aliases_9000() -> Result<()> {
    let prepended = r#"{"items":[{"n":5},{"n":1},{"n":1},{"n":7}],"q":{"n":1}}"#;
    let reversed = r#"{"items":[{"n":7},{"n":1},{"n":1}],"q":{"n":1}}"#;
    check(
        SEQUENCE,
        &[
            (r#".items = [{"n": 5}] + .items"#, prepended),
            (r#".items |= [{"n": 5}] + ."#, prepended),
            (r#"setpath(["items"]; [{"n": 5}] + .items)"#, prepended),
            (r#"with(.items; . = [{"n": 5}] + .)"#, prepended),
            (r#"with(.; .items = [{"n": 5}] + .items)"#, prepended),
            (
                r#".items = [{"n": 5}, {"n": 1}]"#,
                r#"{"items":[{"n":5},{"n":1}],"q":{"n":1}}"#,
            ),
            (".items |= reverse", reversed),
            (".items = (.items | sort_by(.n) | reverse)", reversed),
            (
                ".items = [.items[2]] + .items",
                r#"{"items":[{"n":7},{"n":1},{"n":1},{"n":7}],"q":{"n":1}}"#,
            ),
            (
                r#". = {"items": [{"n": 5}, {"n": 6}], "q": .q}"#,
                r#"{"items":[{"n":5},{"n":6}],"q":{"n":1}}"#,
            ),
        ],
    )
}

#[test]
fn aliases_left_outside_a_replaced_container_stay_one_node_9000() -> Result<()> {
    check(
        "s: {a: &p {n: 1}, b: *p}\nq: *p\nr: *p\n",
        &[
            (
                r#".s = {"a": {"n": 5}}"#,
                r#"{"s":{"a":{"n":5}},"q":{"n":1},"r":{"n":1}}"#,
            ),
            (
                r#".s = {"a": {"n": 5}} | .q.n = 3"#,
                r#"{"s":{"a":{"n":5}},"q":{"n":3},"r":{"n":3}}"#,
            ),
        ],
    )
}

/// With the anchored node gone, the aliases left are equals: a write *at* one rebinds it alone,
/// and a write *through* one reaches the rest, whichever of them it is.
#[test]
fn a_write_at_a_leftover_alias_rebinds_that_alias_alone_9000() -> Result<()> {
    let head = r#"{"s":{},"#;
    let at_q = format!(r#"{head}"q":{{"n":8}},"r":{{"n":1}},"t":{{"n":1}}}}"#);
    let scalar = format!(r#"{head}"q":5,"r":{{"n":3}},"t":{{"n":3}}}}"#);
    let deleted = format!(r#"{head}"r":{{"n":3}},"t":{{"n":3}}}}"#);
    check(
        "s: {a: &p {n: 1}, b: *p}\nq: *p\nr: *p\nt: *p\n",
        &[
            (r#".s = {} | .q = {"n": 8}"#, &at_q),
            (r#".s = {} | .q |= {"n": 8}"#, &at_q),
            (r#".s = {} | setpath(["q"]; {"n": 8})"#, &at_q),
            (".s = {} | .q = 5 | .t.n = 3", &scalar),
            (".s = {} | del(.q) | .r.n = 3", &deleted),
        ],
    )
}

/// The body of `with` or `|=` that writes to `.` itself replaces the target like `=` does.
#[test]
fn a_write_to_the_target_itself_inside_a_body_replaces_it_9000() -> Result<()> {
    let reversed = r#"{"items":[{"n":7},{"n":1},{"n":1}],"q":{"n":1}}"#;
    let appended = r#"{"items":[{"n":1},{"n":1},{"n":7},{"n":5}],"q":{"n":1}}"#;
    check(
        SEQUENCE,
        &[
            ("with(.items; . |= reverse)", reversed),
            (".items |= (. |= reverse)", reversed),
            (r#"with(.items; . += [{"n": 5}])"#, appended),
        ],
    )?;
    check(
        "a: [&p {n: 1}]\nq: *p\n",
        &[
            (
                r#"with(.a; . |= [{"n": 5}])"#,
                r#"{"a":[{"n":5}],"q":{"n":1}}"#,
            ),
            (
                r#"with(.a; . = [{"n": 5}])"#,
                r#"{"a":[{"n":5}],"q":{"n":1}}"#,
            ),
        ],
    )
}

#[test]
fn a_merge_written_above_an_anchor_leaves_its_aliases_9000() -> Result<()> {
    let head = r#"{"a":{"n":1,"m":[1,2]},"b":{"n":1,"m":[1,2]},"c":{"n":2},"#;
    let merged = format!(r#"{head}"w":{{"k":{{"z":2}},"j":{{"z":1}}}},"v":{{"z":1}}}}"#);
    let replaced = format!(r#"{head}"w":{{"k":{{"z":2}},"j":{{"z":3}}}},"v":{{"z":1}}}}"#);
    check(
        MAPPING,
        &[
            (r#".w = {"k": {"z": 2}, "j": {"z": 3}}"#, &replaced),
            (r#".w *= {"k": {"z": 2}}"#, &merged),
            (r#".w |= . * {"k": {"z": 2}}"#, &merged),
            (r#".w = (.w * {"k": {"z": 2}})"#, &merged),
            (r#".w += {"k": {"z": 2}}"#, &merged),
            (r#".w |= . + {"k": {"z": 2}}"#, &merged),
            (r#".w = .w + {"k": {"z": 2}}"#, &merged),
            (r#". *= {"w": {"k": {"z": 2}}}"#, &merged),
        ],
    )
}

#[test]
fn a_write_editing_the_anchored_node_still_reaches_its_aliases_9000() -> Result<()> {
    let five = r#"{"items":[{"n":5},{"n":5},{"n":7}],"q":{"n":5}}"#;
    let nine = r#"{"items":[{"n":9},{"n":9},{"n":7}],"q":{"n":9}}"#;
    let threes = r#"{"items":[{"n":3},{"n":3},{"n":3}],"q":{"n":3}}"#;
    check(
        SEQUENCE,
        &[
            (".items[0].n = 5", five),
            (".items |= (.[0].n = 5)", five),
            (". |= (.items[0].n = 5)", five),
            (r#".items[0] = {"n": 9}"#, nine),
            (r#".items[0] |= {"n": 9}"#, nine),
            (".items = .items | .q.n = 9", nine),
            (".items |= . | .items[0].n = 9", nine),
            (".items = [.items[] | .n = 3]", threes),
            (".items[] |= (.n = 3)", threes),
            (
                ".items[].n += 1",
                r#"{"items":[{"n":3},{"n":3},{"n":8}],"q":{"n":3}}"#,
            ),
            (
                r#".items += [{"n": 5}]"#,
                r#"{"items":[{"n":1},{"n":1},{"n":7},{"n":5}],"q":{"n":1}}"#,
            ),
        ],
    )?;
    let head = r#"{"a":{"n":1,"m":[1,2]},"b":{"n":1,"m":[1,2]},"c":{"n":2},"#;
    let z = |z: u8| format!(r#"{head}"w":{{"k":{{"z":{z}}},"j":{{"z":{z}}}}},"v":{{"z":{z}}}}}"#);
    let (three, five, nine) = (z(3), z(5), z(9));
    check(
        MAPPING,
        &[
            (".w |= (.k.z = 9)", &nine),
            (r#".w.k = {"z": 9}"#, &nine),
            (r#".w |= {"k": (.k | .z = 5), "j": .j}"#, &five),
            (".w |= with(.k; .z = 5)", &five),
            (r#".w.k *= {"z": 3}"#, &three),
        ],
    )
}

/// The YAML written back: yq's own where it can be read back, and no `*p` without a `&p`.
#[test]
fn a_replaced_anchor_is_not_written_back_with_the_new_value_9000() -> Result<()> {
    for (filter, out) in [
        (
            r#".items = [{"n": 5}] + .items"#,
            "items: [{n: 5}, &p {n: 1}, *p, {n: 7}]\nq: *p\n",
        ),
        // yq writes `q: *p` here, with no `&p` left to name.
        (
            r#".items = [{"n": 5}, {"n": 1}]"#,
            "items: [{n: 5}, {n: 1}]\nq:\n  n: 1\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, SEQUENCE, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
