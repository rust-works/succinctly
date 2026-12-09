//! #8572: static linear chain compound arithmetic (`+=`, `-=`, `*=`, `/=`, `%=`) and alternative
//! (`//=`) updates lower directly to [`Insn::ChainWalk`] on the call machine without setting
//! `Code::identities`, promoting document identities, or allocating per-element label/deletion
//! frames, matching `/usr/bin/jq` 1.7.1 across multi-output RHS, empty RHS, error ordering, side
//! effects, truthiness, negative/OOB indices, and all binary operator edge cases.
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
fn static_chain_compound_assign_operators_match_jq_8572() -> Result<()> {
    let rows = vec![
        // Core #8572 target and all 6 operators (constant and call RHS)
        (
            format!("{D}.users[].score += 1 | .users | length"),
            USERS,
            "2\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score += 1"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":601},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":21}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score += (1 | d(1))"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":601},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":21}]}\n",
            "",
            0,
        ),
        // RHS runs against outer `.` (the whole object), not the target leaf.
        (
            format!("{D}.users[].score += d(1)"),
            USERS,
            "",
            "jq: error (at <stdin>:0): number (600) and object ({\"users\":[{...) cannot be added\n",
            5,
        ),
        (
            format!("{D}.users[].score -= 10"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":590},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":10}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score -= (10 | d(1))"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":590},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":10}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score *= 2"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":1200},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":40}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score *= (2 | d(1))"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":1200},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":40}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score /= 4"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":150},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":5}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score /= (4 | d(1))"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":150},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":5}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score %= 7"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":5},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":6}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score %= (7 | d(1))"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":5},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":6}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score //= 99"),
            USERS,
            "{\"users\":[{\"id\":1,\"name\":\"Ann\",\"email\":\"a@example.com\",\"score\":600},{\"id\":2,\"name\":\"Bo\",\"email\":\"b@example.com\",\"score\":20}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.users[].score //= (99 | d(1))"),
            r#"{"users":[{"score":null},{"score":false},{"score":0}]}"#,
            "{\"users\":[{\"score\":99},{\"score\":99},{\"score\":0}]}\n",
            "",
            0,
        ),
        (
            format!("{D}[.users[].score += 1] | .[0].users | length"),
            USERS,
            "2\n",
            "",
            0,
        ),
        // Multi-output RHS and outer `.` field reads
        (
            format!("{D}.a[].b += (1, 2)"),
            r#"{"a":[{"b":10},{"b":20}]}"#,
            "{\"a\":[{\"b\":11},{\"b\":21}]}\n{\"a\":[{\"b\":12},{\"b\":22}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b += .x"),
            r#"{"x":10,"a":[{"b":1},{"b":2}]}"#,
            "{\"x\":10,\"a\":[{\"b\":11},{\"b\":12}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b -= (1, 2)"),
            r#"{"a":[{"b":10},{"b":20}]}"#,
            "{\"a\":[{\"b\":9},{\"b\":19}]}\n{\"a\":[{\"b\":8},{\"b\":18}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b *= (2, 3)"),
            r#"{"a":[{"b":10},{"b":20}]}"#,
            "{\"a\":[{\"b\":20},{\"b\":40}]}\n{\"a\":[{\"b\":30},{\"b\":60}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b /= (2, 5)"),
            r#"{"a":[{"b":10},{"b":20}]}"#,
            "{\"a\":[{\"b\":5},{\"b\":10}]}\n{\"a\":[{\"b\":2},{\"b\":4}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b %= (3, 4)"),
            r#"{"a":[{"b":10},{"b":20}]}"#,
            "{\"a\":[{\"b\":1},{\"b\":2}]}\n{\"a\":[{\"b\":2},{\"b\":0}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b //= (1, 2)"),
            r#"{"a":[{"b":null},{"b":false},{"b":0},{"b":""},{"b":5}]}"#,
            "{\"a\":[{\"b\":1},{\"b\":1},{\"b\":0},{\"b\":\"\"},{\"b\":5}]}\n{\"a\":[{\"b\":2},{\"b\":2},{\"b\":0},{\"b\":\"\"},{\"b\":5}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b //= (1, 2)"),
            r#"{"a":[{"b":10},{"b":20}]}"#,
            "{\"a\":[{\"b\":10},{\"b\":20}]}\n{\"a\":[{\"b\":10},{\"b\":20}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b //= .x"),
            r#"{"x":99,"a":[{"b":null},{"b":false},{"b":0}]}"#,
            "{\"x\":99,\"a\":[{\"b\":99},{\"b\":99},{\"b\":0}]}\n",
            "",
            0,
        ),
        // Empty RHS: zero outputs even on empty or non-object targets
        (
            format!("{D}.a[].b += empty"),
            r#"{"a":[{"b":1},{"b":2}]}"#,
            "",
            "",
            0,
        ),
        (format!("{D}.a[].b -= empty"), r#"{"a":[]}"#, "", "", 0),
        (format!("{D}.a[].b *= empty"), r#"{"a":[]}"#, "", "", 0),
        (format!("{D}.a[].b /= empty"), r#"{"a":[]}"#, "", "", 0),
        (format!("{D}.a[].b %= empty"), r#"{"a":[]}"#, "", "", 0),
        (format!("{D}.a[].b //= empty"), r#"{"a":[]}"#, "", "", 0),
        (format!("{D}.a[].b += empty"), r#"{"a":[5]}"#, "", "", 0),
        (format!("{D}.a[].b //= empty"), r#"{"a":[5]}"#, "", "", 0),
    ];
    check(&rows)
}

#[test]
fn static_chain_compound_assign_errors_and_edge_cases_match_jq_8572() -> Result<()> {
    let rows = vec![
        // Error ordering: RHS vs path walk vs arithmetic/type error
        (
            format!(r#"{D}.a[].b += error("rhs")"#),
            r#"{"a":[{"b":1},5]}"#,
            "",
            "jq: error (at <stdin>:0): rhs\n",
            5,
        ),
        (
            format!(r#"{D}.a[].b += error("rhs")"#),
            r#"{"a":[5]}"#,
            "",
            "jq: error (at <stdin>:0): rhs\n",
            5,
        ),
        (
            format!(r#"{D}.a[].b //= error("rhs")"#),
            r#"{"a":[5]}"#,
            "",
            "jq: error (at <stdin>:0): rhs\n",
            5,
        ),
        (
            format!(r#"{D}.a[].b += (1, error("rhs2"))"#),
            r#"{"a":[{"b":1},5]}"#,
            "",
            "jq: error (at <stdin>:0): Cannot index number with string \"b\"\n",
            5,
        ),
        (
            format!(r#"{D}.a[].b += (1, error("rhs2"))"#),
            r#"{"a":[{"b":1},{"b":2}]}"#,
            "{\"a\":[{\"b\":2},{\"b\":3}]}\n",
            "jq: error (at <stdin>:0): rhs2\n",
            5,
        ),
        (
            format!("{D}.a[].b -= 1"),
            r#"{"a":[{"b":1},5]}"#,
            "",
            "jq: error (at <stdin>:0): Cannot index number with string \"b\"\n",
            5,
        ),
        (
            format!("{D}try (.a[].b -= 1) catch ."),
            r#"{"a":[{"b":1},5]}"#,
            "\"Cannot index number with string \\\"b\\\"\"\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b? -= 1"),
            r#"{"a":[{"b":1},5,{"b":3}]}"#,
            "{\"a\":[{\"b\":0},5,{\"b\":2}]}\n",
            "",
            0,
        ),
        (
            format!("{D}(.a[].b)? -= 1"),
            r#"{"a":[{"b":1},5,{"b":3}]}"#,
            "{\"a\":[{\"b\":0},5,{\"b\":3}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[]?.b? += 1"),
            r#"{"a":42}"#,
            "{\"a\":42}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b += 1"),
            r#"{"a":[{"b":"s"},{"b":2}]}"#,
            "",
            "jq: error (at <stdin>:0): string (\"s\") and number (1) cannot be added\n",
            5,
        ),
        (
            format!("{D}.a[].b -= 1"),
            r#"{"a":[{"b":null},{"b":2}]}"#,
            "",
            "jq: error (at <stdin>:0): null (null) and number (1) cannot be subtracted\n",
            5,
        ),
        (
            format!("{D}.a[].b += 1"),
            r#"{"a":[{},{"b":2}]}"#,
            "{\"a\":[{\"b\":1},{\"b\":3}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b *= 2"),
            r#"{"a":[{},{"b":3}]}"#,
            "",
            "jq: error (at <stdin>:0): null (null) and number (2) cannot be multiplied\n",
            5,
        ),
        (
            format!("{D}.a[].b /= 2"),
            r#"{"a":[{},{"b":4}]}"#,
            "",
            "jq: error (at <stdin>:0): null (null) and number (2) cannot be divided\n",
            5,
        ),
        (
            format!("{D}.a[].b %= 2"),
            r#"{"a":[{},{"b":5}]}"#,
            "",
            "jq: error (at <stdin>:0): null (null) and number (2) cannot be divided (remainder)\n",
            5,
        ),
        // //= truthiness and null/false RHS
        (
            format!("{D}.a[].b //= 9"),
            r#"{"a":[{},{"b":false},{"b":0},{"b":""},{"b":[]},{"b":{}}]}"#,
            "{\"a\":[{\"b\":9},{\"b\":9},{\"b\":0},{\"b\":\"\"},{\"b\":[]},{\"b\":{}}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] //= 9"),
            r#"{"a":[null,false,0,"",[],{}]}"#,
            "{\"a\":[9,9,0,\"\",[],{}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b //= null"),
            r#"{"a":[{},{"b":false},{"b":0}]}"#,
            "{\"a\":[{\"b\":null},{\"b\":null},{\"b\":0}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[].b //= false"),
            r#"{"a":[{"b":null},{"b":1}]}"#,
            "{\"a\":[{\"b\":false},{\"b\":1}]}\n",
            "",
            0,
        ),
        // Negative/OOB indices, null root, identity root, nested fan-out, objects
        (
            format!("{D}.[-1].b += 1"),
            r#"[{"b":1},{"b":2}]"#,
            "[{\"b\":1},{\"b\":3}]\n",
            "",
            0,
        ),
        (
            format!("{D}.[-5].b += 1"),
            r#"[{"b":1},{"b":2}]"#,
            "",
            "jq: error (at <stdin>:0): Out of bounds negative array index\n",
            5,
        ),
        (
            format!("{D}.[-5].b //= 9"),
            r#"[{"b":1},{"b":2}]"#,
            "",
            "jq: error (at <stdin>:0): Out of bounds negative array index\n",
            5,
        ),
        (
            format!("{D}.[3].b += 1"),
            r#"[{"b":1}]"#,
            "[{\"b\":1},null,null,{\"b\":1}]\n",
            "",
            0,
        ),
        (
            format!("{D}.[3].b //= 9"),
            r#"[{"b":1}]"#,
            "[{\"b\":1},null,null,{\"b\":9}]\n",
            "",
            0,
        ),
        (format!("{D}.a.b += 1"), "null", "{\"a\":{\"b\":1}}\n", "", 0),
        (
            format!("{D}.a.b //= 9"),
            "null",
            "{\"a\":{\"b\":9}}\n",
            "",
            0,
        ),
        (format!("{D}. += 1"), "41", "42\n", "", 0),
        (format!("{D}. //= 9"), "null", "9\n", "", 0),
        (format!("{D}. //= 9"), "false", "9\n", "", 0),
        (format!("{D}. //= 9"), "0", "0\n", "", 0),
        (
            format!("{D}.a[].b[].c += 1"),
            r#"{"a":[{"b":[{"c":1},{"c":2}]},{"b":[]},{"b":[{"c":3}]}]}"#,
            "{\"a\":[{\"b\":[{\"c\":2},{\"c\":3}]},{\"b\":[]},{\"b\":[{\"c\":4}]}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.[].s += 1"),
            r#"{"x":{"s":1},"y":{"s":2}}"#,
            "{\"x\":{\"s\":2},\"y\":{\"s\":3}}\n",
            "",
            0,
        ),
        // Side effects in RHS run once per outer RHS output
        (
            format!("{D}.a[].b += (1 | debug)"),
            r#"{"a":[{"b":1},{"b":2}]}"#,
            "{\"a\":[{\"b\":2},{\"b\":3}]}\n",
            "[\"DEBUG:\",1]\n",
            0,
        ),
        (
            format!("{D}.a[].b += ((1, 2) | debug)"),
            r#"{"a":[{"b":1},{"b":2}]}"#,
            "{\"a\":[{\"b\":2},{\"b\":3}]}\n{\"a\":[{\"b\":3},{\"b\":4}]}\n",
            "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n",
            0,
        ),
        (
            format!("{D}.a[].b //= (9 | debug)"),
            r#"{"a":[{"b":null},{"b":false}]}"#,
            "{\"a\":[{\"b\":9},{\"b\":9}]}\n",
            "[\"DEBUG:\",9]\n",
            0,
        ),
        (
            format!("{D}.a[].b += (1 | debug)"),
            r#"{"a":[]}"#,
            "{\"a\":[]}\n",
            "[\"DEBUG:\",1]\n",
            0,
        ),
        // Arithmetic & binary operator semantics
        (
            format!("{D}.a[] *= -1"),
            r#"{"a":[0,1,-1]}"#,
            "{\"a\":[-0,-1,1]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] += 1"),
            r#"{"a":[9223372036854775807]}"#,
            "{\"a\":[9223372036854776000]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] /= 0"),
            r#"{"a":[1]}"#,
            "",
            "jq: error (at <stdin>:0): number (1) and number (0) cannot be divided because the divisor is zero\n",
            5,
        ),
        (
            format!("{D}.a[] %= 0"),
            r#"{"a":[1]}"#,
            "",
            "jq: error (at <stdin>:0): number (1) and number (0) cannot be divided (remainder) because the divisor is zero\n",
            5,
        ),
        (
            format!(r#"{D}.a[] += "!""#),
            r#"{"a":["hi","yo"]}"#,
            "{\"a\":[\"hi!\",\"yo!\"]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] += [3]"),
            r#"{"a":[[1,2],[4]]}"#,
            "{\"a\":[[1,2,3],[4,3]]}\n",
            "",
            0,
        ),
        (
            format!(r#"{D}.a[] += {{"c":3}}"#),
            r#"{"a":[{"b":1},{"b":2}]}"#,
            "{\"a\":[{\"b\":1,\"c\":3},{\"b\":2,\"c\":3}]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] -= [2]"),
            r#"{"a":[[1,2,3],[2]]}"#,
            "{\"a\":[[1,3],[]]}\n",
            "",
            0,
        ),
        (
            format!(r#"{D}.a[] *= {{"b":{{"y":2}}}}"#),
            r#"{"a":[{"b":{"x":1}}]}"#,
            "{\"a\":[{\"b\":{\"x\":1,\"y\":2}}]}\n",
            "",
            0,
        ),
        (
            format!(r#"{D}.a[] /= ",""#),
            r#"{"a":["a,b,c","x,y"]}"#,
            "{\"a\":[[\"a\",\"b\",\"c\"],[\"x\",\"y\"]]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] *= 3"),
            r#"{"a":["ab","c"]}"#,
            "{\"a\":[\"ababab\",\"ccc\"]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] *= 0"),
            r#"{"a":["ab"]}"#,
            "{\"a\":[\"\"]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] *= -1"),
            r#"{"a":["ab"]}"#,
            "{\"a\":[null]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] += 1.00"),
            r#"{"a":[null]}"#,
            "{\"a\":[1.00]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] //= 1.00"),
            r#"{"a":[null]}"#,
            "{\"a\":[1.00]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] += 0"),
            r#"{"a":[1.00]}"#,
            "{\"a\":[1]}\n",
            "",
            0,
        ),
        (
            format!("{D}.a[] //= 9"),
            r#"{"a":[1.00]}"#,
            "{\"a\":[1.00]}\n",
            "",
            0,
        ),
        // Composition with path(), del(), label numbering, ?//, input/inputs
        (
            format!("{D}(.a[].b += 1) | [., path(.a[].b)]"),
            r#"{"a":[{"b":1},{"b":2}]}"#,
            "[{\"a\":[{\"b\":2},{\"b\":3}]},[\"a\",0,\"b\"],[\"a\",1,\"b\"]]\n",
            "",
            0,
        ),
        (
            format!("{D}(.a[].b += 1) | del(.a[0])"),
            r#"{"a":[{"b":1},{"b":2}]}"#,
            "{\"a\":[{\"b\":3}]}\n",
            "",
            0,
        ),
        (
            format!("{D}(.a[].b += 1), (label $x | try (break $x) catch .)"),
            r#"{"a":[{"b":1},{"b":2}]}"#,
            "{\"a\":[{\"b\":2},{\"b\":3}]}\n{\"__jq\":2}\n",
            "",
            0,
        ),
        (
            format!("{D}([1] as [$x] ?// [$y] | .a[].b += $x)"),
            r#"{"a":[{"b":1},{"b":2}]}"#,
            "{\"a\":[{\"b\":2},{\"b\":3}]}\n",
            "",
            0,
        ),
        (
            format!("{D}input | .a += 1"),
            "null {\"a\":1}",
            "{\"a\":2}\n",
            "",
            0,
        ),
        (
            format!("{D}[inputs | .users[].score += 1 | .users | length]"),
            r#"null {"users":[{"score":1},{"score":2}]}"#,
            "[2]\n",
            "",
            0,
        ),
    ];
    check(&rows)
}
