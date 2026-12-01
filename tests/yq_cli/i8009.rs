//! #8009: yq decodes `env(NAME)` through the decoder `load` reads a file with, so the node it answers
//! keeps the presentation the variable's text was written with: a flow mapping or sequence stays
//! flow, and a comment or a tag stays where it was written. That holds where the node is the whole
//! result and where `=` or `|=` writes it under a field. Text with an anchor or an alias, a comment
//! beside a block node, and a filter that adds, merges or loads are not replayed. Every row was
//! captured from yq v4.53.3 with the variables below set.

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
    ("SUCCINCTLY_H8009", "# h\n{b: 1}"),
    ("SUCCINCTLY_L8009", "- 1\n- 2"),
    ("SUCCINCTLY_Q8009", "!!seq [1, 2]"),
    ("SUCCINCTLY_F8009", "{b: 1}\n# foot"),
    ("SUCCINCTLY_D8009", "--- {b: 1}"),
    ("SUCCINCTLY_R8009", "b: &a 1\nc: *a"),
    ("SUCCINCTLY_K8009", "# h\nb: 1"),
    ("SUCCINCTLY_E8009", "{}"),
];

/// A target with comments of its own around a block mapping.
const COMMENTED: &str = "# h\na: 1 # old\nc:\n  x: 1\n";

/// (flags, filter, stdin, yq's stdout), each with exit status 0 and nothing on stderr.
const ROWS: &[(&[&str], &str, &str, &str)] = &[
    (&[], "env(SUCCINCTLY_M8009)", MAP, "{b: 1}\n"),
    (&[], "env(SUCCINCTLY_S8009)", MAP, "[1, 2]\n"),
    (
        &[],
        "env(SUCCINCTLY_N8009)",
        MAP,
        "{b: [1, 2], c: {d: 1}}\n",
    ),
    (&[], "env(SUCCINCTLY_C8009)", MAP, "{b: 1} # c\n"),
    (&[], "env(SUCCINCTLY_T8009)", MAP, "!!map {b: 1}\n"),
    (&[], "(env(SUCCINCTLY_M8009))", MAP, "{b: 1}\n"),
    (&[], ".a = env(SUCCINCTLY_M8009)", MAP, "a: {b: 1}\nc: 2\n"),
    (&[], ".a |= env(SUCCINCTLY_S8009)", MAP, "a: [1, 2]\nc: 2\n"),
    (&[], ".a = env(SUCCINCTLY_M8009) | .a", MAP, "{b: 1}\n"),
    (
        &[],
        ".a = env(SUCCINCTLY_M8009)",
        "{a: 1}\n",
        "{a: {b: 1}}\n",
    ),
    // A write drops the decoded node's head comment, as yq's `UpdateAttributesFrom` does.
    (&[], ".a = env(SUCCINCTLY_H8009)", MAP, "a: {b: 1}\nc: 2\n"),
    (
        &["-P"],
        ".a = env(SUCCINCTLY_A8009)",
        MAP,
        "a:\n  b: 1\nc: 2\n",
    ),
    (
        &["-P"],
        ".a = env(SUCCINCTLY_H8009)",
        MAP,
        "a:\n  b: 1\nc: 2\n",
    ),
    (
        &[],
        ".c = env(SUCCINCTLY_M8009)",
        COMMENTED,
        "# h\na: 1 # old\nc: {b: 1}\n",
    ),
    (
        &[],
        ".c.x |= env(SUCCINCTLY_M8009)",
        COMMENTED,
        "# h\na: 1 # old\nc:\n  x: {b: 1}\n",
    ),
    (
        &["-n"],
        ".n.m = env(SUCCINCTLY_M8009)",
        "",
        "n:\n  m: {b: 1}\n",
    ),
    // A target that had a style keeps it, and a tag the node already has is not printed.
    (
        &[],
        ".a = env(SUCCINCTLY_L8009)",
        "a: [1]\nc: 2\n",
        "a: [1, 2]\nc: 2\n",
    ),
    (
        &[],
        ".a = env(SUCCINCTLY_Q8009)",
        "a: [1]\nc: 2\n",
        "a: [1, 2]\nc: 2\n",
    ),
    // A comment above a block mapping and an empty mapping that `+` adds to are not replayed: each
    // prints as it did, which is yq's output.
    (&[], ".a = env(SUCCINCTLY_K8009)", MAP, "a:\n  b: 1\nc: 2\n"),
    (&[], "env(SUCCINCTLY_E8009) | . + {\"z\": 1}", MAP, "z: 1\n"),
    (&[], "env(SUCCINCTLY_E8009)", MAP, "{}\n"),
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

/// (flags, filter, stdin, the output kept from before #8009, yq v4.53.3's output). Shapes the
/// replay does not follow print in block style, as they did; each is a recorded gap.
const KEPT: &[(&[&str], &str, &str, &str, &str)] = &[
    // A foot comment on a written node: yq prints `a: {b: 1,}` and the comment below it.
    (
        &[],
        ".a = env(SUCCINCTLY_F8009)",
        MAP,
        "a:\n  b: 1\nc: 2\n",
        "a: {b: 1,}\n# foot\n\nc: 2\n",
    ),
    // A tag over a node of the same kind.
    (
        &[],
        ".c = env(SUCCINCTLY_T8009)",
        COMMENTED,
        "# h\na: 1 # old\nc:\n  b: 1\n",
        "# h\na: 1 # old\nc: !!map {b: 1}\n",
    ),
    // A target with a line comment, which yq keeps on the written node.
    (
        &[],
        ".a = env(SUCCINCTLY_M8009)",
        COMMENTED,
        "# h\na:\n  b: 1\nc: # old\n  x: 1\n",
        "# h\na: {b: 1} # old\nc:\n  x: 1\n",
    ),
    // A write that creates the mappings on its path.
    (
        &[],
        ".n.m = env(SUCCINCTLY_M8009)",
        MAP,
        "a: 1\nc: 2\nn:\n  m:\n    b: 1\n",
        "a: 1\nc: 2\nn:\n  m: {b: 1}\n",
    ),
    // An alias a later write replaces: the value is right, without yq's `&a`.
    (
        &["-n"],
        "env(SUCCINCTLY_R8009) | .c = 2",
        "",
        "b: 1\nc: 2\n",
        "b: &a 1\nc: 2\n",
    ),
    // An anchor, and a comment beside a block node.
    (&[], "env(SUCCINCTLY_A8009)", MAP, "b: 1\n", "&x {b: 1}\n"),
    (
        &[],
        ".a = env(SUCCINCTLY_B8009)",
        MAP,
        "a:\n  k:\n    - 1\n    - 2\n  m: x\nc: 2\n",
        "a:\n  k: [1, 2]\n  m: x # c\nc: 2\n",
    ),
    // A leading `---`, which yq prints before the node.
    (&[], "env(SUCCINCTLY_D8009)", MAP, "b: 1\n", "---\n{b: 1}\n"),
    // `env(NAME)` inside a function body or a construction.
    (
        &[],
        "map_values(env(SUCCINCTLY_M8009))",
        MAP,
        "a:\n  b: 1\nc:\n  b: 1\n",
        "a: {b: 1}\nc: {b: 1}\n",
    ),
    (
        &[],
        "[env(SUCCINCTLY_M8009)]",
        MAP,
        "- b: 1\n",
        "- {b: 1}\n",
    ),
];

#[test]
fn env_value_outside_the_followed_shapes_prints_as_before_8009() -> Result<()> {
    for (args, filter, stdin, kept, yq) in KEPT {
        let got = run(args, filter, stdin)?;
        assert_ne!(kept, yq, "{filter}: a row that matches yq belongs in ROWS");
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*kept, "", 0),
            "{args:?} {filter} over {stdin:?}"
        );
    }
    Ok(())
}
