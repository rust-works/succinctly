//! #6955: a write of `strenv(NAME)` and a `del` of several paths hold no presentation node for a
//! silent field of a record that says something, and print what they printed. Every row was
//! captured from yq v4.53.3, with the variables [`run`] sets.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;

/// Records with one quoted field, one commented field and silent ones beside them.
const RECORDS: &str = "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n";

/// A mapping with comments, a quoted and a single-quoted field, and silent ones beside them.
const MIXED: &str = "# head\na: 1\n\n# above b\nb: \"q\"\nc: x\nd:\n  e: 1\n  f: 's'\n# foot\n";

/// Runs `succinctly yq <flags> <filter>` over `doc`, with the variables the rows read set.
fn run(flags: &[&str], filter: &str, doc: &str) -> Result<(String, Option<i32>)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(flags)
        .arg(filter)
        .env("I6955_X", "v2")
        .env("I6955_N", "5")
        .env("I6955_E", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    // Dropped at the end of the statement, which closes the pipe.
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(doc.as_bytes())?;
    let output = child.wait_with_output()?;
    Ok((String::from_utf8(output.stdout)?, output.status.code()))
}

fn assert_yq_rows(rows: &[(&str, &[&str], &str, &str)]) -> Result<()> {
    for (doc, flags, filter, expected) in rows {
        let (out, code) = run(flags, filter, doc)?;
        assert_eq!(code, Some(0), "{flags:?} {filter} over {doc:?}");
        assert_eq!(&out, expected, "{flags:?} {filter} over {doc:?}");
    }
    Ok(())
}

/// Lone writes of a variable, and pipes of them. The one that writes `.a` twice, and the one in a
/// document with an alias, keep the full trees.
#[test]
fn test_a_write_of_a_variable_prints_what_yq_prints_6955() -> Result<()> {
    assert_yq_rows(&[
        (RECORDS, &[], ".[0].zzz = strenv(I6955_X)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: v2\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &["-P"], ".[0].zzz = strenv(I6955_X)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: v2\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.created_at = strenv(I6955_X)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"v2\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].name |= strenv(I6955_X)", "- id: 0\n  name: v2\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[1].name = strenv(I6955_N)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: \"5\" # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata = strenv(I6955_X)", "- id: 0\n  name: Alice\n  metadata: v2\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[].name = (strenv(I6955_X))", "- id: 0\n  name: v2\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: v2 # note\n  age: 3\n"),
        (RECORDS, &[], "(.[] | select(.id == 1)).name = strenv(I6955_X)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: v2 # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].id = strenv(I6955_N) | .[1].name = strenv(I6955_X) | .[1].age = 4", "- id: \"5\"\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: v2 # note\n  age: 4\n"),
        (RECORDS, &[], ".[0].\"1\" = strenv(I6955_X)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  \"1\": v2\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.tags[0] = strenv(I6955_X)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - v2\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.tags[2] = strenv(I6955_X)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n      - null\n      - v2\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (MIXED, &[], ".b = strenv(I6955_X)", "# head\na: 1\n# above b\nb: \"v2\"\nc: x\nd:\n  e: 1\n  f: 's'\n# foot\n"),
        (MIXED, &[], ".d.f = strenv(I6955_N)", "# head\na: 1\n# above b\nb: \"q\"\nc: x\nd:\n  e: 1\n  f: '5'\n# foot\n"),
        (MIXED, &[], ".d = strenv(I6955_X)", "# head\na: 1\n# above b\nb: \"q\"\nc: x\nd: v2\n# foot\n"),
        (MIXED, &["-P"], ".c = strenv(I6955_X) | .d.g.h = strenv(I6955_N)", "# head\na: 1\n# above b\nb: q\nc: v2\nd:\n  e: 1\n  f: s\n  g:\n    h: \"5\"\n# foot\n"),
        (MIXED, &[], ".c = strenv(I6955_E)", "# head\na: 1\n# above b\nb: \"q\"\nc: \"\"\nd:\n  e: 1\n  f: 's'\n# foot\n"),
        (MIXED, &[], ".a = strenv(I6955_X) | .a = 3", "# head\na: 3\n# above b\nb: \"q\"\nc: x\nd:\n  e: 1\n  f: 's'\n# foot\n"),
        ("a: !!null zzz\nb: \"q\"\nc: !!int x\nd: !!str 1\n", &[], ".d = strenv(I6955_X)", "a: !!null zzz\nb: \"q\"\nc: !!int x\nd: !!str v2\n"),
        ("a: &x 1\nb: \"q\"\nc: 2\n", &[], ".a = strenv(I6955_X)", "a: &x v2\nb: \"q\"\nc: 2\n"),
        ("a: {}\nb: \"q\"\nc: [1, 2] # l\n", &[], ".a.k = strenv(I6955_X)", "a:\n  k: v2\nb: \"q\"\nc: [1, 2] # l\n"),
        ("a: &x 1\nb: *x\nc: \"q\"\n", &[], ".a = strenv(I6955_X)", "a: &x v2\nb: *x\nc: \"q\"\n"),
        ("- # note\n  a: 1\n  b: \"q\"\n- a: 1\n  b: \"q\"\n", &[], ".[0].a = strenv(I6955_X)", "- # note\n  a: v2\n  b: \"q\"\n- a: 1\n  b: \"q\"\n"),
        ("a: 1\nb: \"q\"\nc: 2\n---\na: 3\nb: r # c\nc: 4\n", &[], ".a = strenv(I6955_X)", "a: v2\nb: \"q\"\nc: 2\n---\na: v2\nb: r # c\nc: 4\n"),
        ("null\n---\n# c\nnull\n", &[], ".a = strenv(I6955_X)", "a: v2\n---\n# c\na: v2\n"),
    ])
}

/// A `del` of several paths, which is reconciled once.
#[test]
fn test_a_del_of_several_paths_prints_what_yq_prints_6955() -> Result<()> {
    assert_yq_rows(&[
        (RECORDS, &[], "del(.[0].id, .[1].age)", "- name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n"),
        (RECORDS, &["-P"], "del(.[0].name, .[0].metadata.created_at)", "- id: 0\n  metadata:\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], "del(.[0].metadata.created_at, .[1].name)", "- id: 0\n  name: Alice\n  metadata:\n    n: 1\n    tags:\n      - t\n- id: 1\n  age: 3\n"),
        (RECORDS, &[], "del(.[0], .[1].id)", "- name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], "del(.[] | (.id, .age))", "- name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- name: Bob # note\n"),
        (MIXED, &[], "del(.a, .c)", "# head\n# above b\nb: \"q\"\nd:\n  e: 1\n  f: 's'\n# foot\n"),
        (MIXED, &[], "del(.b, .d.f)", "# head\na: 1\nc: x\nd:\n  e: 1\n# foot\n"),
        (MIXED, &["-P"], "del(.d, .a)", "# head\n# above b\nb: q\nc: x\n"),
        (MIXED, &[], "del(.d.e, .d.f)", "# head\na: 1\n# above b\nb: \"q\"\nc: x\nd: {}\n# foot\n"),
        ("l:\n  - a # one\n  - \"b\"\n  - c # three\nm: 1\n", &[], "del(.l[0], .m)", "l:\n  - \"b\"\n  - c # three\n"),
        ("l:\n  - a # one\n  - \"b\"\n  - c # three\nm: 1\n", &[], "del(.l[0], .l[2])", "l:\n  - \"b\"\nm: 1\n"),
        ("l:\n  - a # one\n  - \"b\"\n  - c # three\nm: 1\n", &[], "del(.l[-1], .m)", "l:\n  - a # one\n  - \"b\"\n"),
        ("a: 1\nc: \"q\"\nb:\n# h\n", &[], "del(.a, .b)", "c: \"q\"\n# h\n"),
        ("a: !!null zzz\nb: \"q\"\nc: !!int x\nd: 1\n", &[], "del(.b, .d)", "a: !!null zzz\nc: !!int x\n"),
        ("a: &x 1\nb: *x\nc: \"q\"\nd: 1\n", &[], "del(.b, .d)", "a: &x 1\nc: \"q\"\n"),
        ("\"1\": a\n&k c: 3\nd: 4\ne: \"q\"\n", &[], "del(.d, .e)", "\"1\": a\n&k c: 3\n"),
    ])
}
