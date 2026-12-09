//! #8358: static linear path chains with mid-chain `.[]`/`.[]?` (`.users[].score |= ...`,
//! `.users[].email |= ...`, nested fan-outs, per-step `?`, negative indices) are walked lazily by
//! `ChainWalk` on the call machine without tracking paths, promoting document identities, or
//! holding extra container handles, while programs that can observe `jv_identical` pointer
//! identity (#5223, #7401, #7489) still promote and match `/usr/bin/jq` 1.7.1 exactly.
//!
//! Every expected stdout, stderr, and exit code below was captured from `/usr/bin/jq` (1.7.1,
//! macOS arm64), and each row asserts the call machine took the program (`taken`).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
const USERS: &str = r#"{"users":[{"id":1,"name":"Ann","email":"a@example.com","score":600},{"id":2,"name":"Bo","email":"b@example.com","score":20}]}"#;

fn run(args: &[&str], stdin: &str, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .arg("jq")
                .args(args)
                .current_dir(dir)
                .env("LC_ALL", "C")
                .env(LOG, &log);
            command
        },
        Some(stdin.as_bytes()),
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "compiled")
            .map(|line| format!("{line}\n"))
            .collect(),
    ))
}

fn check(rows: &[(String, &str, &str, &str, i32)]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (program, stdin, want_out, want_err, want_code) in rows {
        let args = ["-c", program.as_str()];
        let (out, err, code, decisions) = run(&args, stdin, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*want_out, *want_err, *want_code),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
    }
    Ok(())
}

#[test]
fn static_chain_updates_and_edge_cases_match_jq_8358() -> Result<()> {
    let mut rows = vec![
        (
            format!("{D}.users[].score |= d(1) + 1 | .users | length"),
            USERS,
            "2\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score |= d(1) + 1"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":601},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":21}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score |= if . > 100 then empty else d(1) + 1 end"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\"},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":21}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[] |= if .score > 100 then empty else .score |= d(1) + 1 end"),
            USERS,
            "{\"users\":[{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":21}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score |= (d(1) + 1, d(1) + 2)"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":601},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":21}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b[].c |= d(1) + 1"),
            r#"{"a":[{"b":[{"c":1},{"c":2}]},{"b":[]},{"b":[{"c":3}]}]}"#,
            "{\"a\":[{\"b\":[{\"c\":2},{\"c\":3}]},{\"b\":[]},{\"b\":[{\"c\":4}]}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.[].s |= d(1) + 1"),
            r#"{"x":{"s":1},"y":{"s":2}}"#,
            "{\"x\":{\"s\":2},\"y\":{\"s\":3}}\n",
            "",
            0,
        ),
        (
            format!("{D}.[-1][].s |= d(1) + 1"),
            r#"[[{"s":1}],[{"s":10},{"s":20}]]"#,
            "[[{\"s\":1}],[{\"s\":11},{\"s\":21}]]\n",
            "",
            0,
        ),
        (
            format!("{D}.[][-1] |= d(1) + 1"),
            "[[1,2],[3,4]]",
            "[[1,3],[3,5]]\n",
            "",
            0,
        ),
        (
            format!("{D}.[][-1] |= empty"),
            "[[1,2],[3,4]]",
            "[[1],[3]]\n",
            "",
            0,
        ),
        (
            format!("{D}.[-5] |= d(1) + 1"),
            "[1,2]",
            "",
            "jq: error (at <stdin>:0): Out of bounds negative array index\n",
            5,
        ),
        (
            format!("{D}.[].score? |= d(1) + 1"),
            r#"[{"score":1},42,{"score":3}]"#,
            "[{\"score\":2},42,{\"score\":4}]\n",
            "",
            0,
        ),
        (
            format!("{D}(.[].score)? |= d(1) + 1"),
            r#"[{"score":1},42,{"score":3}]"#,
            "[{\"score\":2},42,{\"score\":3}]\n",
            "",
            0,
        ),
        (
            format!("{D}.a[]?.b? |= d(1) + 1"),
            r#"{"a":42}"#,
            "{\"a\":42}\n",
            "",
            0,
        ),
        (
            format!(r#"{D}.[].score |= error("boom")"#),
            r#"[{"score":1},42]"#,
            "",
            "jq: error (at <stdin>:0): boom\n",
            5,
        ),
        (
            format!("{D}.[].score |= d(1) + 1"),
            r#"[{"score":1},42]"#,
            "",
            "jq: error (at <stdin>:0): Cannot index number with string \"score\"\n",
            5,
        ),
        (
            format!("{D}try (.[].score |= d(1) + 1) catch ."),
            r#"[{"score":1},42]"#,
            "\"Cannot index number with string \\\"score\\\"\"\n",
            "",
            0,
        ),
        (
            format!("{D}.[0]? |= d(1) + 1"),
            r#"{"a":1}"#,
            "{\"a\":1}\n",
            "",
            0,
        ),
        (
            format!("{D}.a.b |= d(1) + 1"),
            "null",
            "{\"a\":{\"b\":1}}\n",
            "",
            0,
        ),
        (format!("{D}. |= d(1) + 1"), "41", "42\n", "", 0),
        (format!("{D}. |= empty"), "41", "null\n", "", 0),
        (
            format!("{D}input | .a |= d(0) + 1"),
            "null {\"a\":1}",
            "{\"a\":2}\n",
            "",
            0,
        ),
        (
            format!("{D}[inputs | .users[].score |= d(0) + 1 | .users | length]"),
            r#"null {"users":[{"score":1},{"score":2}]}"#,
            "[2]\n",
            "",
            0,
        ),
    ];
    #[cfg(feature = "regex")]
    rows.extend([
        (
            format!(r#"{D}.users[].email |= (sub("@example"; "@d") | d(0)) | .users | length"#),
            USERS,
            "2\n",
            "",
            0,
        ),
        (
            format!(r#"{D}.users[].email |= (sub("@example"; "@d") | d(0))"#),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@d.com\",\"score\":600},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@d.com\",\"score\":20}]}\n",
            "",
            0,
        ),
    ]);
    check(&rows)
}

#[test]
fn pointer_identity_cases_still_match_jq_8358() -> Result<()> {
    let rows = vec![
        (
            format!("{D}. as $r | [path(.a, .b), (try path($r.a) catch .), (try path(keys[]) catch .)] | d(0)"),
            r#"{"a":1,"b":1}"#,
            "[[\"a\"],[\"b\"],[\"a\"],\"Invalid path expression near attempt to iterate through [\\\"a\\\",\\\"b\\\"]\"]\n",
            "",
            0,
        ),
        (
            format!(r#"{D}[{{"k":1}},{{"k":1}}] | [path(.[0] | keys[]), (try path(.[0] | (.[1] | keys[])) catch .)] | d(0)"#),
            "null",
            "",
            "jq: error (at <stdin>:0): Invalid path expression near attempt to iterate through [\"k\"]\n",
            5,
        ),
        (
            format!("{D}. as $x | try path(.a | $x.b) catch . | d(0)"),
            r#"{"a":"s","b":"s"}"#,
            "\"Invalid path expression near attempt to access element \\\"b\\\" of {\\\"a\\\":\\\"s\\\",\\\"b\\\":\\\"s\\\"}\"\n",
            "",
            0,
        ),
        (
            format!("{D}. as $x | try path(.a | $x.b) catch . | d(0)"),
            r#"{"a":1,"b":1}"#,
            "\"Invalid path expression near attempt to access element \\\"b\\\" of {\\\"a\\\":1,\\\"b\\\":1}\"\n",
            "",
            0,
        ),
        (
            format!("{D}. as $r | [path(.a | .k), (try path(.a | $r.b.k) catch .), (try path(.a | ($r.b | keys[0])) catch .)] | d(0)"),
            r#"{"a":{"k":"k"},"b":{"k":"k"}}"#,
            "[[\"a\",\"k\"],\"Invalid path expression near attempt to access element \\\"b\\\" of {\\\"a\\\":{\\\"k\\\":\\\"k\\\"},\\\"b\\\":{\\\"k\\\":\\\"k\\\"}}\",\"Invalid path expression near attempt to access element \\\"b\\\" of {\\\"a\\\":{\\\"k\\\":\\\"k\\\"},\\\"b\\\":{\\\"k\\\":\\\"k\\\"}}\"]\n",
            "",
            0,
        ),
        (
            format!("{D}try path(input | .a) catch . | d(0)"),
            r#"null {"a":1}"#,
            "\"Invalid path expression near attempt to access element \\\"a\\\" of {\\\"a\\\":1}\"\n",
            "",
            0,
        ),
    ];
    check(&rows)
}
