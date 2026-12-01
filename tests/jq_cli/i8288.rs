//! #8288 (#7977 step 9b): the call machine reads a large document through its index for less. A
//! field, an index, `type` and `length` over a node are read in one step, a jump tests a scalar
//! node without promoting it, and `EACH` over an object node checks its members whole and then
//! hands them out one at a time, as it already did an array's elements. A document shorter than
//! 4,096 bytes (an NDJSON record) is materialized without counting its nodes.
//!
//! Each row's expected output was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-c` over
//! [`document`]'s text. Over a malformed document, where jq 1.7.1 rejects the whole text, a run
//! over the document answers as `SUCCINCTLY_CALL_MACHINE=0` does
//! (`docs/compliance/jq/limitations.md`).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// `{"users": [...400 records...], "meta": {...}}`, over the 4,096 nodes a run over a document
/// needs. `meta` repeats the key `k` and holds a value of every kind, `null` and `false` among them.
fn document() -> String {
    let users: Vec<String> = (0..400)
        .map(|i| {
            let flag = ["true", "null", "false"][i % 3];
            format!(
                r#"{{"id":{i},"name":"u{i}","score":{},"flag":{flag},"n":1.0,"big":100000000000000000001,"e":1e2,"tags":["a","b{}"]}}"#,
                (i * 37) % 1000,
                i % 5
            )
        })
        .collect();
    let meta = r#"{"k":"v","n":null,"f":false,"t":true,"z":0,"a":[1,2],"o":{"p":1},"k":"w"}"#;
    format!(r#"{{"users":[{}],"meta":{meta}}}"#, users.join(",")) + "\n"
}

/// `(stdout, stderr, exit, runs over a document)` of `succinctly jq -c <filter> <file>`, with the
/// switch unset (`off: false`) or `=0`.
fn run(filter: &str, file: &Path, off: bool, dir: &Path) -> Result<(String, String, i32, usize)> {
    let log = dir.join("documents.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .arg("jq")
                .arg("-c")
                .arg(filter)
                .arg(file)
                .env("LC_ALL", "C")
                .env(DOCUMENT_LOG, &log);
            if off {
                command.env(SWITCH, "0");
            } else {
                command.env_remove(SWITCH);
            }
            command
        },
        None,
    )?;
    let runs = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == "document")
        .count();
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        runs,
    ))
}

const F: &str = "def f($n): if $n <= 0 then . else f($n - 1) end; ";

/// Every row runs over the document, answers as jq 1.7.1 does, and answers the same with the switch
/// off. Between them: `EACH` over an object node (a repeated key collapsed to its first position
/// and last value, a consumer that stops, every member's truthiness), a field, an index, `type`
/// and `length` over nodes of every kind, and their errors.
#[test]
fn reads_through_the_index_answer_as_jq_8288() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("users.json");
    std::fs::write(&file, document())?;
    let rows: &[(&str, &str)] = &[
        (
            "[.meta[] | f(0)]",
            "[\"w\",null,false,true,0,[1,2],{\"p\":1}]\n",
        ),
        ("[.meta | f(0) | .[]] | length", "7\n"),
        ("first(.users[7][] | f(0))", "7\n"),
        ("[limit(3; .users[7][] | f(1))]", "[7,\"u7\",259]\n"),
        (
            "[.users[] | f(0) | .flag // \"x\"] | map(select(. == \"x\")) | length",
            "266\n",
        ),
        ("[.users[] | f(0) | select(.flag)] | length", "134\n"),
        ("[.meta[] | f(0) | if . then 1 else 0 end] | add", "5\n"),
        (
            ".users[9] | f(0) | [.name, .tags[1], type, length, (.tags | length), (.name | length), (.score | type), (.flag | type)]",
            "[\"u9\",\"b4\",\"object\",8,2,2,\"number\",\"boolean\"]\n",
        ),
        (
            "[.users[] | f(0) | .[] | type | select(. == \"null\")] | length",
            "133\n",
        ),
        (".meta | f(0) | .k", "\"w\"\n"),
        (
            "try (.users[0] | f(0) | .name | .x) catch .",
            "\"Cannot index string with string \\\"x\\\"\"\n",
        ),
        (
            "try (.users[0] | f(0) | .tags | .x) catch .",
            "\"Cannot index array with string \\\"x\\\"\"\n",
        ),
        ("try (.users[0] | f(0) | .id | length) catch .", "0\n"),
        (
            ".users | f(0) | .[399].id, .[-1].id, .[400]",
            "399\n399\nnull\n",
        ),
        (
            "def c: if type == \"object\" or type == \"array\" then 1 + ([.[] | c] | add // 0) else 1 end; c",
            "4413\n",
        ),
        (
            "def s: if type == \"object\" or type == \"array\" then ([.[] | s] | add) // 0 elif type == \"number\" then . else 1 end; s",
            "39999999999999680000000\n",
        ),
    ];
    for (body, want) in rows {
        let program = format!("{F}{body}");
        let (out, err, code, runs) = run(&program, &file, false, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*want, "", 0),
            "{program}"
        );
        assert_eq!(runs, 1, "not run over the document: {program}");
        let (out, err, code, _) = run(&program, &file, true, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*want, "", 0),
            "off: {program}"
        );
    }
    Ok(())
}

/// Over a malformed document a run over it answers as the shipped route does: `EACH` over an object
/// with a missing comma raises the parse error before its first member, `.[]?` included, as does
/// `length`; a jump over an undecodable literal raises it, as its promotion did; what the program
/// never reads is not diagnosed, as on the shipped route.
#[test]
fn a_malformed_object_answers_as_the_shipped_route_8288() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let comma = dir.path().join("comma.json");
    std::fs::write(
        &comma,
        document().replacen("\"t\":true,", "\"t\":true \"q\":1,", 1),
    )?;
    let literal = dir.path().join("literal.json");
    std::fs::write(
        &literal,
        document().replacen("\"t\":true,", "\"t\":tru,", 1),
    )?;
    for (file, body, code) in [
        (&comma, "[.meta[] | f(0)]", 5),
        (&comma, "[.meta[]? | f(0)]", 5),
        (&comma, ".meta | f(0) | length", 5),
        (&comma, ".meta | f(0) | .n", 0),
        (&comma, ".meta | f(0) | .t | type", 0),
        (&literal, "[.meta[] | f(0) | if . then 1 else 0 end]", 5),
        (&literal, ".meta | f(0) | .t // 1", 5),
        (&literal, ".meta | f(0) | .t | type", 5),
        (&literal, ".meta | f(0) | length", 0),
        (&literal, "[.users[0][] | f(0)] | length", 0),
    ] {
        let program = format!("{F}{body}");
        let on = run(&program, file, false, dir.path())?;
        let off = run(&program, file, true, dir.path())?;
        assert_eq!(on.2, code, "{program}: {on:?}");
        assert_eq!(
            (on.0.as_str(), on.1.as_str(), on.2),
            (off.0.as_str(), off.1.as_str(), off.2),
            "{program}"
        );
        assert_eq!(on.3, 1, "not run over the document: {program}");
        if code == 5 {
            assert!(on.1.starts_with("jq: parse error: "), "{program}: {on:?}");
        }
    }
    Ok(())
}

/// An input shorter than 4,096 bytes is materialized without counting its nodes, and one that is
/// not is still read through its index: over NDJSON-style input of a small record, the large
/// document and another small record, only the large one is a run over a document. Captured from
/// jq 1.7.1: `1`, `"w"`, `3`.
#[test]
fn a_short_input_is_materialized_and_a_long_one_read_8288() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("mixed.json");
    std::fs::write(&file, format!("{{\"id\":1}}\n{}{{\"id\":3}}\n", document()))?;
    let program = "def f($n): if $n <= 0 then (.id // .meta.k) else f($n - 1) end; f(2)";
    let (out, err, code, runs) = run(program, &file, false, dir.path())?;
    assert_eq!((out.as_str(), err.as_str(), code), ("1\n\"w\"\n3\n", "", 0));
    assert_eq!(runs, 1);
    Ok(())
}
