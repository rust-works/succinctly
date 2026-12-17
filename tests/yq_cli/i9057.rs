//! #9057: yq's `del(rhs)` removes what `rhs` names from its parents and hands its input node on,
//! so a `del(.)` after navigation still answers the node. Only a node with no parent (the document
//! root, a constructed value) leaves the stream. succinctly answered nothing for every `del(.)`,
//! which under `-i` emptied the file. Every expected output was captured from yq v4.53.3.

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_stdin;

const DOC: &str = "a: {x: 1, y: 2}\nb: 2\ns: [10, 20]\n";
const A: &str = "{\"x\":1,\"y\":2}\n";

/// Runs `filter` over [`DOC`] with compact JSON output and checks it prints `expected`.
fn answers(filter: &str, expected: &str) -> Result<()> {
    let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    Ok(())
}

#[test]
fn del_of_a_navigated_node_passes_it_on_9057() -> Result<()> {
    for filter in [
        ".a | del(.)",
        "(.a) | del(.)",
        ".a | . | del(.)",
        "(.a | .) | del(.)",
        ".a | (del(.))",
        ".a | del((.))",
        ".a | del(. | .)",
        ".a | del(., .)",
        ".a | del(select(true))",
        ".a | select(true) | del(.)",
        ".a | del(.) | del(.)",
        ".a | del(del(.))",
        ".a as $v | $v | del(.)",
        "(.a | del(.)) as $v | $v",
        ". as $d | $d.a | del(.)",
        "{\"k\": .a} | .k | del(.)",
        "[.a] | .[0] | del(.)",
    ] {
        answers(filter, A)?;
    }
    answers(".a.x | del(.)", "1\n")?;
    answers(".s[] | del(.)", "10\n20\n")?;
    answers(".[] | del(.)", "{\"x\":1,\"y\":2}\n2\n[10,20]\n")?;
    answers("(.a, .b) | del(.)", "{\"x\":1,\"y\":2}\n2\n")?;
    answers("[.a | del(.)]", "[{\"x\":1,\"y\":2}]\n")?;
    answers("{\"q\": (.a | del(.))}", "{\"q\":{\"x\":1,\"y\":2}}\n")?;
    Ok(())
}

#[test]
fn the_node_passed_on_keeps_its_place_9057() -> Result<()> {
    answers(".a | del(.) | key", "\"a\"\n")?;
    answers(".a | del(.) | path", "[\"a\"]\n")?;
    answers(".a | del(.) | length", "2\n")?;
    answers(".a | del(.) | .x", "1\n")?;
    answers(".a | del(.) | .x = 9", "{\"x\":9,\"y\":2}\n")?;
    Ok(())
}

/// The other targets of the same `del` are still removed from the node.
#[test]
fn the_other_targets_are_removed_from_the_node_9057() -> Result<()> {
    answers(".a | del(.x, .)", "{\"y\":2}\n")?;
    answers(".a | del(., .x)", "{\"y\":2}\n")?;
    answers(".a | del(..)", "{}\n")?;
    Ok(())
}

/// A target the in-place walk does not take (a `select` reading a spelled boolean) resolves its
/// paths first, and the targets beside the node itself are still removed there.
#[test]
fn a_resolved_del_removes_its_other_targets_9057() -> Result<()> {
    for filter in [
        ".a | del(.x, select(.x != \"q\"))",
        ".a | del(select(.x != \"q\"), .x)",
        ".a | del(.x, select(.x == true))",
    ] {
        let (stdout, code) = run_yq_stdin(filter, "a: {x: True, y: 2}\n", &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("{\"y\":2}\n", 0), "{filter}");
    }
    Ok(())
}

/// A node with no parent still leaves the stream, and a `|=` or `with` target deleting itself is
/// still deleted.
#[test]
fn a_del_of_a_root_or_of_an_update_target_still_deletes_9057() -> Result<()> {
    answers("del(.)", "")?;
    answers("select(true) | del(.)", "")?;
    answers("{\"a\":1} | del(.)", "")?;
    answers("1 | del(.)", "")?;
    answers(".a |= del(.)", "{\"b\":2,\"s\":[10,20]}\n")?;
    answers("with(.a; del(.))", "{\"b\":2,\"s\":[10,20]}\n")?;
    Ok(())
}

#[test]
fn in_place_writes_the_node_9057() -> Result<()> {
    let dir = TempDir::new()?;
    let file = dir.path().join("d.yaml");
    std::fs::write(&file, DOC)?;
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", ".a | del(.)"])
        .arg(&file)
        .status()?;
    assert!(status.success());
    assert_eq!(std::fs::read_to_string(&file)?, "{x: 1, y: 2}\n");
    Ok(())
}
