//! #6813: a `PATH[]` fan-out filtered by a `select(...)` on the `length` of a read, or on `has` of
//! a literal key, is written as it is produced too. What is printed is what it was: every expected
//! output is a live capture from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const USERS: &str = "users:
  - name: 'ann' # who
    tags: [a, \"b\"] # two
    addr: {zip: 0x1f, \"k\": 2}
  - name: bo
    tags: []
  - name: \"c\u{e9}\" # last
    tags: xyz
    addr: {zip: abc}
";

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

/// A construction over the users `cond` keeps.
fn kept(cond: &str, flags: &[&str], want: &str) -> Result<()> {
    let filter = format!(".users[] | select({cond}) | {{\"n\": .name, \"z\": .addr.zip}}");
    check(&filter, USERS, flags, want, 0)
}

#[test]
fn selects_on_a_length_or_has_match_yq_6813() -> Result<()> {
    let plain = "n: 'ann' # who\nz: 0x1f\nn: \"c\u{e9}\" # last\nz: abc\n";
    kept("(.tags | length) > 0", &[], plain)?;
    kept(".tags | length > 0", &[], plain)?;
    kept("has(\"addr\")", &[], plain)?;
    kept(
        ".tags | length > 0",
        &["-P"],
        "n: ann # who\nz: 0x1f\nn: c\u{e9} # last\nz: abc\n",
    )?;
    kept(
        ".tags | length > 0",
        &["-0"],
        "n: 'ann' # who\nz: 0x1f\0n: \"c\u{e9}\" # last\nz: abc\0",
    )?;
    kept(".tags | length == 0", &["-e"], "n: bo\nz: null\n")?;

    let ann = "{\"n\":\"ann\",\"z\":31}\n";
    let bo = "{\"n\":\"bo\",\"z\":null}\n";
    let last = "{\"n\":\"c\u{e9}\",\"z\":\"abc\"}\n";
    kept(".tags | length > 0", JSON, &format!("{ann}{last}"))?;
    kept(".tags | length > 2 | not", JSON, &format!("{ann}{bo}"))?;
    kept(".tags | (length > 0 and length < 3)", JSON, ann)?;
    kept("0 < (.addr.zip | length) and .name != \"ann\"", JSON, last)?;
    kept("length > 2", JSON, &format!("{ann}{last}"))?;
    kept(".tags | length", JSON, &format!("{ann}{bo}{last}"))?;
    kept("(.tags | has(1)) == true", JSON, ann)?;
    kept(".addr | has(\"k\") | not", JSON, last)
}

/// A predicate that keeps nothing: a mapping is not built, and yq still builds one empty sequence.
#[test]
fn selects_that_keep_nothing_match_yq_6813() -> Result<()> {
    let mapping = ".users[] | select((.tags | length) > 9) | {\"n\": .name}";
    check(mapping, USERS, &[], "", 0)?;
    check(mapping, USERS, JSON, "", 0)?;
    check(mapping, USERS, &["-e"], "", 1)?;
    let sequence = ".users[] | select((.tags | length) > 9) | [.name]";
    check(sequence, USERS, &[], "[]\n", 0)?;
    check(sequence, USERS, JSON, "[]\n", 0)
}

/// Separators around documents that keep nothing, a document that fails part way (nothing of it
/// prints, #2392), an alias and JSON input.
#[test]
fn documents_filtered_by_a_length_match_yq_6813() -> Result<()> {
    let long = ".u[] | select((.t | length) > 1) | {\"x\": .n}";
    let docs = "u: [{n: 1, t: [1, 2]}]\n---\nu: [{n: 2, t: [1]}]\n---\nu: []\n---\nu: [{n: 3, t: [1, 2, 3]}]\n";
    check(long, docs, &[], "x: 1\n---\nx: 3\n", 0)?;
    check(long, docs, &["-e"], "x: 1\n---\nx: 3\n", 0)?;
    check(long, docs, &["-N"], "x: 1\nx: 3\n", 0)?;
    check(long, docs, JSON, "{\"x\":1}\n{\"x\":3}\n", 0)?;
    check(
        long,
        "u: [{n: 2, t: [1]}]\n---\nu: [{n: 3, t: [1, 2]}]\n",
        &[],
        "x: 3\n",
        0,
    )?;
    check(
        long,
        "u: [{n: 1, t: [1, 2]}]\n---\nu: [{n: 1, t: [1, 2]}, [1]]\n---\nu: [{n: 3, t: [1, 2]}]\n",
        &[],
        "x: 1\n",
        1,
    )?;
    check(
        ".u[] | select((.t[-2] | length) > 0) | {\"x\": .n}",
        "u: [{n: 1, t: [11, 2]}]\n---\nu: [{n: 1, t: [11, 2]}, {n: 2, t: [1]}]\n",
        &[],
        "x: 1\n",
        1,
    )?;
    check(
        long,
        "u: [{n: 1, t: &x [1, 2]}, {n: 2, t: *x}, {n: 3, <<: {t: [1, 2]}}, {n: 4}]\n",
        &[],
        "x: 1\nx: 3\n",
        0,
    )?;
    check(
        long,
        "{\"u\":[{\"n\":1.0,\"t\":[1,2]},{\"n\":\"1\",\"t\":\"1e2\"},{\"n\":2,\"t\":[]}]}",
        &["-p", "json", "-o", "yaml"],
        "x: 1\nx: \"1\"\n",
        0,
    )
}
