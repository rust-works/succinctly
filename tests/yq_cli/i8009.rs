//! #8009: yq decodes `env(NAME)` through the decoder `load` reads a file with, so the node it answers
//! keeps the presentation the variable's text was written with: a flow mapping or sequence stays
//! flow, and a comment, a tag or an anchor stays where it was written. That holds where the node is
//! the whole result and where `=` or `|=` writes it under a field. Every row was captured from yq
//! v4.53.3 with the variables below set.

use std::process::{Command, Stdio};

use anyhow::Result;

const MAP: &str = "a: 1\nc: 2\n";

/// The variables every row runs with.
const VARIABLES: &[(&str, &str)] = &[
    ("SUCCINCTLY_M8009", "{b: 1}"),
    ("SUCCINCTLY_S8009", "[1, 2]"),
    ("SUCCINCTLY_N8009", "{b: [1, 2], c: {d: 1}}"),
    ("SUCCINCTLY_C8009", "{b: 1} # c"),
    ("SUCCINCTLY_T8009", "!!map {b: 1}"),
    ("SUCCINCTLY_A8009", "&x {b: 1}"),
    ("SUCCINCTLY_B8009", "k: [1, 2]\nm: x # c"),
];

/// (flags, filter, stdin, yq's stdout), each with exit status 0 and nothing on stderr.
const ROWS: &[(&[&str], &str, &str, &str)] = &[
    (&[], "env(SUCCINCTLY_M8009)", MAP, "{b: 1}\n"),
    (&[], "env(SUCCINCTLY_S8009)", MAP, "[1, 2]\n"),
    (&[], "env(SUCCINCTLY_N8009)", MAP, "{b: [1, 2], c: {d: 1}}\n"),
    (&[], "env(SUCCINCTLY_C8009)", MAP, "{b: 1} # c\n"),
    (&[], "env(SUCCINCTLY_T8009)", MAP, "!!map {b: 1}\n"),
    (&[], "env(SUCCINCTLY_A8009)", MAP, "&x {b: 1}\n"),
    (&[], "(env(SUCCINCTLY_M8009))", MAP, "{b: 1}\n"),
    (&[], ".a = env(SUCCINCTLY_M8009)", MAP, "a: {b: 1}\nc: 2\n"),
    (&[], ".a |= env(SUCCINCTLY_S8009)", MAP, "a: [1, 2]\nc: 2\n"),
    (&[], ".a = env(SUCCINCTLY_A8009)", MAP, "a: {b: 1}\nc: 2\n"),
    (
        &[],
        ".n.m = env(SUCCINCTLY_M8009)",
        MAP,
        "a: 1\nc: 2\nn:\n  m: {b: 1}\n",
    ),
    (
        &[],
        ".a = env(SUCCINCTLY_B8009)",
        MAP,
        "a:\n  k: [1, 2]\n  m: x # c\nc: 2\n",
    ),
    (&[], ".a = env(SUCCINCTLY_M8009) | .a", MAP, "{b: 1}\n"),
    (&[], ".a = env(SUCCINCTLY_M8009)", "{a: 1}\n", "{a: {b: 1}}\n"),
    // `-P` prints every node in block style, as before.
    (&["-P"], "env(SUCCINCTLY_M8009)", MAP, "b: 1\n"),
    (
        &["-o", "json"],
        ".a = env(SUCCINCTLY_M8009)",
        MAP,
        "{\n  \"a\": {\n    \"b\": 1\n  },\n  \"c\": 2\n}\n",
    ),
];

fn run(args: &[&str], filter: &str, stdin: &str) -> Result<(String, String, i32)> {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg(filter)
        .envs(VARIABLES.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin.as_bytes())?;
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn env_value_keeps_its_presentation_8009() -> Result<()> {
    for (args, filter, stdin, want) in ROWS {
        let got = run(args, filter, stdin)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*want, "", 0),
            "{args:?} {filter} over {stdin:?}"
        );
    }
    Ok(())
}
