//! #6955: a pipe of scalar writes to paths apart, and an update by a string transform, hold no
//! presentation node for a silent field of a record that says something, and print what they
//! printed. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// Records with one quoted field, one commented field and silent ones beside them.
const RECORDS: &str = "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n";

/// A mapping with comments, a quoted and a single-quoted field, and silent ones beside them.
const MIXED: &str = "# head\na: 1\n\n# above b\nb: \"q\"\nc: x\nd:\n  e: 1\n  f: 's'\n# foot\n";

fn assert_yq_rows(rows: &[(&str, &[&str], &str, &str)]) -> Result<()> {
    for (doc, flags, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(code, 0, "{flags:?} {filter} over {doc:?}");
        assert_eq!(&out, expected, "{flags:?} {filter} over {doc:?}");
    }
    Ok(())
}

/// Scalar literals written to several static paths. The two chains that write one node twice, or
/// below a node they wrote, are reconciled a stage at a time over the full snapshot.
#[test]
fn test_a_pipe_of_scalar_writes_prints_what_yq_prints_6955() -> Result<()> {
    assert_yq_rows(&[
        (RECORDS, &[], ".[0].zzz = 1 | .[1].yyy = 2", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: 1\n- id: 1\n  name: Bob # note\n  age: 3\n  yyy: 2\n"),
        (RECORDS, &["-P"], ".[0].zzz = 1 | .[1].yyy = 2", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: 1\n- id: 1\n  name: Bob # note\n  age: 3\n  yyy: 2\n"),
        (RECORDS, &[], ".[].zzz = 1 | .[].yyy = \"x\"", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: 1\n  yyy: x\n- id: 1\n  name: Bob # note\n  age: 3\n  zzz: 1\n  yyy: x\n"),
        (RECORDS, &[], ".[0].metadata.created_at = \"x\" | .[0].id = 7 | .[1].name = \"Al\"", "- id: 7\n  name: Alice\n  metadata:\n    created_at: \"x\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Al # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.n = \"5\" | .[1].age |= true", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: \"5\"\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: true\n"),
        (RECORDS, &[], ".[0].metadata = 1 | .[1].name = null", "- id: 0\n  name: Alice\n  metadata: 1\n- id: 1\n  name: null # note\n  age: 3\n"),
        (MIXED, &[], ".a = 2 | .d.e = \"y\"", "# head\na: 2\n# above b\nb: \"q\"\nc: x\nd:\n  e: y\n  f: 's'\n# foot\n"),
        (MIXED, &["-P"], ".b = 2 | .d.g.h = 3", "# head\na: 1\n# above b\nb: 2\nc: x\nd:\n  e: 1\n  f: s\n  g:\n    h: 3\n# foot\n"),
        (MIXED, &[], "(.a = 2) | (.zzz.y = 1) | .c = \"z\"", "# head\na: 2\n# above b\nb: \"q\"\nc: z\nd:\n  e: 1\n  f: 's'\n# foot\n\nzzz:\n  y: 1\n"),
        (MIXED, &[], ".a = 2 | .a = 3 | .c = 4", "# head\na: 3\n# above b\nb: \"q\"\nc: 4\nd:\n  e: 1\n  f: 's'\n# foot\n"),
        (MIXED, &[], ".d = 1 | .d.e = 2", "# head\na: 1\n# above b\nb: \"q\"\nc: x\nd: 1\n# foot\n"),
        ("- # note\n  a: 1\n  b: \"q\"\n- a: 1\n  b: \"q\"\n", &[], ".[1].a = 2 | .[0].b = 3", "- # note\n  a: 1\n  b: 3\n- a: 2\n  b: \"q\"\n"),
        ("- [1, 2] # ec\n- a: 1\n  b: \"q\"\n  c: 2\n", &["-P"], ".[1].zzz = 1 | .[1].a = 5", "- - 1\n  - 2\n- # ec\n  a: 5\n  b: q\n  c: 2\n  zzz: 1\n"),
        ("a: !!null zzz\nb: \"q\"\nc: !!int x\nd: 1\n", &[], ".a = null | .d = 2", "a: !!null null\nb: \"q\"\nc: !!int x\nd: 2\n"),
        ("a: &x 1\nb: \"q\"\nc: 2\n", &[], ".a = 3 | .c = 4", "a: &x 3\nb: \"q\"\nc: 4\n"),
        ("a: 1\nb: \"q\"\nl: [1, 2] # l\n", &[], ".l[0] = 5 | .l[3] = 6", "a: 1\nb: \"q\"\nl: [5, 2, null, 6] # l\n"),
        ("a: 1\nb: \"q\"\nc: 2\n---\na: 3\nb: r # c\nc: 4\n", &[], ".a = 9 | .c = 8", "a: 9\nb: \"q\"\nc: 8\n---\na: 9\nb: r # c\nc: 8\n"),
    ])
}

/// `|=` of a string transform to a static path and to every item of a sequence.
#[test]
fn test_an_update_by_a_string_transform_prints_what_yq_prints_6955() -> Result<()> {
    assert_yq_rows(&[
        (RECORDS, &[], ".[].name |= upcase", "- id: 0\n  name: ALICE\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: BOB # note\n  age: 3\n"),
        (RECORDS, &["-P"], ".[].name |= downcase", "- id: 0\n  name: alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.created_at |= sub(\"T.*\"; \"\")", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].name |= trim", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (MIXED, &[], ".c |= upcase", "# head\na: 1\n# above b\nb: \"q\"\nc: X\nd:\n  e: 1\n  f: 's'\n# foot\n"),
        (MIXED, &[], ".d.f |= (. + \"x\" | upcase)", "# head\na: 1\n# above b\nb: \"q\"\nc: x\nd:\n  e: 1\n  f: 'SX'\n# foot\n"),
        ("a: \"x\" # c\nb: y\nl:\n  - p # one\n  - q\n", &[], ".l[] |= upcase", "a: \"x\" # c\nb: y\nl:\n  - P # one\n  - Q\n"),
        ("a: !!str x\nb: y\nc: !!null zzz\n", &[], ".a |= upcase", "a: !!str X\nb: y\nc: !!null zzz\n"),
    ])
}
