//! #6813: the results of a `PATH[]` fan-out that builds an object or an array holding the `length`
//! of a read (`(.tags | length)`) are written as they are produced too. What is printed is what it
//! was: every expected output is a live capture from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const USERS: &str = "users:
  - name: 'ann' # who
    tags: [a, \"b\"] # two
    addr: {zip: 0x1f, \"k\": 2}
  - name: bo
    tags: []
  - name: \"c\u{e9}\" # last
    tags: ~
    addr: {zip: abc}
";

const COUNTS: &str = ".users[] | {\"n\": .name, \"t\": (.tags | length)}";

const JSON: &[&str] = &["-o", "json", "-I0"];

fn check(filter: &str, input: &str, flags: &[&str], want: &str, want_code: i32) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
    assert_eq!(
        (out.as_str(), code),
        (want, want_code),
        "{filter} {flags:?} | {input}: {err}"
    );
    Ok(())
}

#[test]
fn constructions_with_a_length_match_yq_6813() -> Result<()> {
    let plain = "n: 'ann' # who\nt: 2\nn: bo\nt: 0\nn: \"c\u{e9}\" # last\nt: 0\n";
    check(COUNTS, USERS, &[], plain, 0)?;
    check(COUNTS, USERS, &["-e"], plain, 0)?;
    check(
        COUNTS,
        USERS,
        &["-P"],
        "n: ann # who\nt: 2\nn: bo\nt: 0\nn: c\u{e9} # last\nt: 0\n",
        0,
    )?;
    check(
        COUNTS,
        USERS,
        &["-0"],
        "n: 'ann' # who\nt: 2\0n: bo\nt: 0\0n: \"c\u{e9}\" # last\nt: 0\0",
        0,
    )?;
    check(
        COUNTS,
        USERS,
        JSON,
        "{\"n\":\"ann\",\"t\":2}\n{\"n\":\"bo\",\"t\":0}\n{\"n\":\"c\u{e9}\",\"t\":0}\n",
        0,
    )?;
    let array = ".users[] | [.name, (.tags | length), (.addr.zip | length)]";
    check(
        array,
        USERS,
        &[],
        "- 'ann' # who\n- 2\n- 4\n- bo\n- 0\n- 0\n- \"c\u{e9}\" # last\n- 0\n- 3\n",
        0,
    )?;
    check(
        array,
        USERS,
        JSON,
        "[\"ann\",2,4]\n[\"bo\",0,0]\n[\"c\u{e9}\",0,3]\n",
        0,
    )?;
    check(
        ".users[] | select(.name == \"bo\") | {\"t\": .tags | length}",
        USERS,
        &["-e"],
        "t: 0\n",
        0,
    )
}

/// Separators, a document that fails part way (nothing of it prints, #2392), an alias and JSON
/// input.
#[test]
fn documents_with_a_length_match_yq_6813() -> Result<()> {
    let counts = ".u[] | {\"x\": .n, \"l\": (.t | length)}";
    let docs = "u: [{n: 1, t: [1]}]\n---\nu: []\n---\nu: [{n: 2, t: [1, 2]}]\n";
    check(counts, docs, &[], "x: 1\nl: 1\n---\nx: 2\nl: 2\n", 0)?;
    check(counts, docs, &["-N"], "x: 1\nl: 1\nx: 2\nl: 2\n", 0)?;
    check(
        ".u[] | {\"l\": (.t | length)}",
        "u: [{t: [1]}]\n---\nu: [{t: [1]}, [1]]\n---\nu: [{t: [1, 2]}]\n",
        &[],
        "l: 1\n",
        1,
    )?;
    check(
        ".u[] | {\"l\": (.t[-2] | length)}",
        "u: [{t: [1, 22]}]\n---\nu: [{t: [1, 2]}, {t: [1]}]\n",
        &[],
        "l: 1\n",
        1,
    )?;
    check(
        ".u[] | {\"l\": (.t | length)}",
        "u: [{t: &x [1, 2]}, {t: *x}, {<<: {t: [1]}}]\n",
        &[],
        "l: 2\nl: 0\nl: 1\n",
        0,
    )?;
    check(
        counts,
        "{\"u\":[{\"n\":1.0,\"t\":{\"a\":1}},{\"n\":\"1\",\"t\":[1e2]}]}",
        &["-p", "json", "-o", "yaml"],
        "x: 1\nl: 1\nx: \"1\"\nl: 1\n",
        0,
    )
}
