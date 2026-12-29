//! #9943: `.users[] | del(.tags)` with YAML output looked up each item's index by scanning the
//! list, for a path only a `del` of a variable reads, so it took time quadratic in the items.
//!
//! These lists are wider than a slot scan has to be to be remembered. Every expected value is
//! what yq v4.53.3 prints.

use std::fmt::Write as _;

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const ITEMS: usize = 80;

/// The text `item` gives for each index, one after another.
fn each(item: impl Fn(usize) -> String) -> String {
    (0..ITEMS).map(item).collect()
}

fn document() -> String {
    let mut doc = String::from("users:\n");
    for i in 0..ITEMS {
        let _ = write!(
            doc,
            "  - id: {i}\n    name: \"u{i}\" # n{i}\n    tags: [a, b]\n"
        );
    }
    doc.push_str("m:\n");
    for i in 0..ITEMS {
        let _ = write!(doc, "  k{i}:\n    v: {i}\n    w: {i}\n");
    }
    doc
}

fn check(filter: &str, flags: &[&str], want: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, &document(), flags)?;
    assert_eq!((code, out.as_str()), (0, want), "{filter}: {err}");
    Ok(())
}

#[test]
fn a_del_of_a_field_of_each_item_9943() -> Result<()> {
    let user = each(|i| format!("id: {i}\nname: \"u{i}\" # n{i}\n"));
    check(".users[] | del(.tags)", &[], &user)?;
    check(".users[] | . as $x | del(.tags)", &[], &user)?;
    check(".users[].tags | del(.[0])", &[], &each(|_| "[b]\n".into()))?;
    check(".m[] | del(.w)", &[], &each(|i| format!("v: {i}\n")))?;
    check(
        ".users | map(del(.tags))",
        &[],
        &each(|i| format!("- id: {i}\n  name: \"u{i}\" # n{i}\n")),
    )
}

/// The path still places a variable: one bound inside an item is deleted from that item alone, and
/// one bound to the item itself deletes nothing from it.
#[test]
fn a_del_of_a_variable_of_each_item_9943() -> Result<()> {
    let json = &["-o=json", "-I=0"];
    let list = |item: &dyn Fn(usize) -> String| {
        let items: Vec<String> = (0..ITEMS).map(item).collect();
        format!("[{}]\n", items.join(","))
    };
    let whole = |i: usize| format!(r#"{{"id":{i},"name":"u{i}","tags":["a","b"]}}"#);
    check(
        ".users | map(.tags as $x | del($x))",
        json,
        &list(&|i| format!(r#"{{"id":{i},"name":"u{i}"}}"#)),
    )?;
    check(
        ".m | map(.w as $x | del($x))",
        json,
        &list(&|i| format!(r#"{{"v":{i}}}"#)),
    )?;
    check(".users | map(. as $x | del($x))", json, &list(&whole))?;
    check(
        ".users[70].tags as $v | .users[] | del($v)",
        json,
        &each(|i| match i {
            70 => "{\"id\":70,\"name\":\"u70\"}\n".into(),
            _ => whole(i) + "\n",
        }),
    )
}
