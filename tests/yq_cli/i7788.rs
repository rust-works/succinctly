//! #7788: with `--jq-extensions`, a chain of defs in which each def calls the one below it twice,
//! and whose bottom def reads the position (`key`, `path`, `parent`, `file_index`), took time
//! exponential in the chain's length before any of it ran. The owned identity gate probed a call
//! by binding a fresh copy of its body, and an operand that reads the position asked the gate
//! again from zero unfolds; `path_context_single_native` read each call's body. Both walked the
//! chain as a tree of 2^N calls; both now decide a definition once per walk, and the gate also
//! a chain whose defs pass a parameter on.
//!
//! yq's lexer has no `def`, so there is no reference answer (ADR-0018 rule 5). Every row is 60
//! defs deep and never runs the top call, so the answers are the ones an empty input gives
//! (`map` over `[]`, `.[]` of `[]`); 21 defs took about 9 billion instructions before the fix.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `succinctly yq --jq-extensions -o=json -I=0 <program>` over `input`: stdout and exit status, or
/// `None` when it has not ended within `limit` (it is then killed). The rows below end in
/// milliseconds; the limit only keeps a regression from holding the suite.
fn run_within(program: &str, input: &str, limit: Duration) -> Option<(String, i32)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "--jq-extensions", "-o=json", "-I=0", program])
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawned");
    child
        .stdin
        .take()
        .expect("a pipe")
        .write_all(input.as_bytes())
        .expect("wrote the input");
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("polled") {
            break status;
        }
        if started.elapsed() > limit {
            child.kill().expect("killed");
            child.wait().expect("reaped");
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("a pipe")
        .read_to_string(&mut out)
        .expect("read");
    Some((out, status.code().unwrap_or(-1)))
}

const LIMIT: Duration = Duration::from_secs(60);

/// `def g0: <leaf>; def g1: g0 + g0; ... def g<levels>: g<levels-1> + g<levels-1>;`
fn doubling_chain(leaf: &str, levels: usize) -> String {
    let mut defs = format!("def g0: {leaf}; ");
    for k in 1..=levels {
        defs.push_str(&format!("def g{k}: g{} + g{}; ", k - 1, k - 1));
    }
    defs
}

/// The same chain with a parameter passed down: `def g1(f): g0(f) + g0(f); ...`.
fn doubling_chain_with_a_parameter(leaf: &str, levels: usize) -> String {
    let mut defs = format!("def g0(f): {leaf}; ");
    for k in 1..=levels {
        defs.push_str(&format!("def g{k}(f): g{}(f) + g{}(f); ", k - 1, k - 1));
    }
    defs
}

/// The positions the chain was walked from, `G` standing for the call, over `{"a": []}`, and the
/// answer at each. `G` never runs at any of them (no element, or an empty stream), so all the
/// time a row takes is the walks that decide how to run it.
const POSITIONS: &[(&str, &str)] = &[
    (".a | map(G)", "[]\n"),
    (".a[] | G", ""),
    (".a[] | select(G)", ""),
    (".a[] | [G]", "[]\n"),
    (".a | any(G)", "false\n"),
    (".a | first(.[] | G)", ""),
    (".a | [limit(1; .[] | G)]", "[]\n"),
    (".a | isempty(.[] | G)", "true\n"),
    (".a[] | {k: G}", ""),
    ("reduce .a[] as $i (0; G)", "0\n"),
    ("[foreach .a[] as $i (0; G)]", "[]\n"),
    (".a | sort_by(G)", "[]\n"),
    (".a[] |= G", "{\"a\":[]}\n"),
    (".a[] | G as $x | $x", ""),
    (".a | map(if . then G else . end)", "[]\n"),
    ("[.a[] | (key, G)]", "[]\n"),
    (".a | to_entries | map(G)", "[]\n"),
];

fn assert_every_position(leaf: &str) {
    for (defs, call) in [
        (doubling_chain(leaf, 60), "g60"),
        (doubling_chain_with_a_parameter(leaf, 60), "g60(.)"),
    ] {
        for (position, want) in POSITIONS {
            let program = format!("{defs}{}", position.replace('G', call));
            assert_eq!(
                run_within(&program, "{\"a\": []}", LIMIT),
                Some(((*want).to_string(), 0)),
                "{position} over a chain ending in `{leaf}`, called as `{call}`"
            );
        }
    }
}

#[test]
fn a_doubling_chain_reading_key_is_walked_once_7788() {
    assert_every_position("key");
}

#[test]
fn a_doubling_chain_reading_path_is_walked_once_7788() {
    assert_every_position("path");
}

#[test]
fn a_doubling_chain_reading_parent_is_walked_once_7788() {
    assert_every_position("parent");
}

#[test]
fn a_doubling_chain_reading_file_index_is_walked_once_7788() {
    assert_every_position("file_index");
}

#[test]
fn a_chain_runs_its_low_defs_beside_the_unrun_top_7788() {
    // The chain still evaluates: `g3` is eight `key`s, so `"x"` eight times at `.x` and the
    // element's index times eight in `.b`. The same answer as before the fix, at 10 defs.
    let program = format!(
        "{}.x | [g3, (.a | map(g60)), (.b | map(g3))]",
        doubling_chain("key", 60)
    );
    assert_eq!(
        run_within(&program, "x:\n  a: []\n  b: [1, 2]\n", LIMIT),
        Some(("[\"xxxxxxxx\",[],[0,8]]\n".to_string(), 0))
    );
}
