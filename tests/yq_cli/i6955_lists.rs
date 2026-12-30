//! #6955: a pipe of scalar writes and key `del`s, and a write of a literal list, hold no presentation
//! node for a silent field of a record that says something, and print what they printed. Every row
//! was captured from yq v4.53.3.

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

/// Those that delete a node another stage writes, a list's item or a key of each record keep the full
/// trees, as does the document with an alias.
#[test]
fn test_a_pipe_of_writes_and_key_dels_prints_what_yq_prints_6955() -> Result<()> {
    assert_yq_rows(&[
        (RECORDS, &[], ".[0].zzz = 1 | del(.[1].age)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: 1\n- id: 1\n  name: Bob # note\n"),
        (RECORDS, &[], "del(.[1].id) | .[0].zzz = \"v\"", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: v\n- name: Bob # note\n  age: 3\n"),
        (RECORDS, &["-P"], ".[0].name = \"x\" | del(.[0].metadata.created_at)", "- id: 0\n  name: x\n  metadata:\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], "del(.[0].id, .[0].metadata.n) | .[0].name = \"x\" | del(.[1].name)", "- name: x\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    tags:\n      - t\n- id: 1\n  age: 3\n"),
        (RECORDS, &[], ".[].age = 4 | del(.[0].metadata)", "- id: 0\n  name: Alice\n  age: 4\n- id: 1\n  name: Bob # note\n  age: 4\n"),
        (RECORDS, &[], "del(.[0].metadata.tags) | .[0].metadata.k = 1", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    k: 1\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], "del(.[0].id) | .[0].id = 5", "- name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  id: 5\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].zzz = 1 | del(.[0].metadata.tags[0])", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags: []\n  zzz: 1\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].id = 9 | del(.[].name)", "- id: 9\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  age: 3\n"),
        (MIXED, &[], ".a = 2 | del(.b)", "# head\na: 2\nc: x\nd:\n  e: 1\n  f: 's'\n# foot\n"),
        (MIXED, &[], "del(.d.e) | .c = \"y\"", "# head\na: 1\n# above b\nb: \"q\"\nc: y\nd:\n  f: 's'\n# foot\n"),
        (MIXED, &[], "del(.d.e, .d.f) | .d.g = 1", "# head\na: 1\n# above b\nb: \"q\"\nc: x\nd:\n  g: 1\n# foot\n"),
        (MIXED, &["-P"], ".c = \"y\" | del(.d)", "# head\na: 1\n# above b\nb: q\nc: y\n"),
        (MIXED, &[], "del(.a) | del(.d.f)", "# head\n# above b\nb: \"q\"\nc: x\nd:\n  e: 1\n# foot\n"),
        (MIXED, &[], "del(.a) | .a = 1", "# head\n# above b\nb: \"q\"\nc: x\nd:\n  e: 1\n  f: 's'\n# foot\n\na: 1\n"),
        ("a: 1\nc: \"q\"\nb:\n# h\n", &[], ".a = 2 | del(.b)", "a: 2\nc: \"q\"\n# h\n"),
        ("a: !!null zzz\nb: \"q\"\nc: !!int x\nd: 1\n", &[], ".d = 2 | del(.b)", "a: !!null zzz\nc: !!int x\nd: 2\n"),
        ("\"1\": a\n&k c: 3\nd: 4\ne: \"q\"\n", &[], "del(.d) | .e = \"r\"", "\"1\": a\n&k c: 3\ne: \"r\"\n"),
        ("\"1\": a\n&k c: 3\nd: 4\ne: \"q\"\n", &[], "del(.[\"1\"]) | .e = \"r\"", "&k c: 3\nd: 4\ne: \"r\"\n"),
        ("a: &x 1\nb: *x\nc: \"q\"\nd: 1\n", &[], ".d = 2 | del(.b)", "a: &x 1\nc: \"q\"\nd: 2\n"),
        ("{a: 1, b: \"q\", c: 2} # l\n", &[], ".a = 2 | del(.b)", "{a: 2, c: 2} # l\n"),
        ("- # note\n  a: 1\n  b: \"q\"\n- a: 1\n  b: \"q\"\n", &[], "del(.[0].a) | .[1].a = 2", "- b: \"q\"\n- a: 2\n  b: \"q\"\n"),
        ("a: 1\nb: \"q\"\nc: 2\n---\na: 3\nb: r # c\nc: 4\n", &[], ".a = 2 | del(.c)", "a: 2\nb: \"q\"\n---\na: 2\nb: r # c\n"),
    ])
}

/// The write of `(1, 2)`, which is two values, and the document with an alias keep the full trees.
#[test]
fn test_a_write_of_a_literal_list_prints_what_yq_prints_6955() -> Result<()> {
    assert_yq_rows(&[
        (RECORDS, &[], ".[0].zzz = [\"x\", \"y\"]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz:\n    - x\n    - y\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.tags = [\"x\", \"y\"]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - x\n      - y\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &["-P"], ".[0].metadata.tags += [\"x\", \"1\"]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n      - x\n      - \"1\"\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[1].name = [\"x\", \"y\"]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name:\n    - x\n    - y\n  age: 3 # note\n"),
        (RECORDS, &[], ".[].tags = [1, [2, 3]]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  tags:\n    - 1\n    - - 2\n      - 3\n- id: 1\n  name: Bob # note\n  age: 3\n  tags:\n    - 1\n    - - 2\n      - 3\n"),
        (RECORDS, &[], ".[0].metadata.tags |= . + [\"x\", \"y\"]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n      - x\n      - y\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata = {\"k\": [\"x\", \"y\"], \"j\": 1}", "- id: 0\n  name: Alice\n  metadata:\n    k:\n      - x\n      - y\n    j: 1\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[1].zzz = [{\"1\": 2}, {\"b\": [3, 4]}]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n  zzz:\n    - \"1\": 2\n    - b:\n        - 3\n        - 4\n"),
        (RECORDS, &[], ".[0].metadata.tags -= [\"t\", \"u\"]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags: []\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ". += [1, 2]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n- 1\n- 2\n"),
        (RECORDS, &[], ".[1].name = (1, 2)", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: 2 # note\n  age: 3\n"),
        (RECORDS, &[], "(.[] | select(.id == 1)).tags = [\"x\", \"y\"]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n  tags:\n    - x\n    - y\n"),
        (MIXED, &[], ".b = [\"x\", \"y\"]", "# head\na: 1\n# above b\nb:\n  - x\n  - y\nc: x\nd:\n  e: 1\n  f: 's'\n# foot\n"),
        (MIXED, &[], ".d = [1, 2]", "# head\na: 1\n# above b\nb: \"q\"\nc: x\nd:\n  - 1\n  - 2\n# foot\n"),
        (MIXED, &["-P"], ".d.e = [\"x\", \"y\"]", "# head\na: 1\n# above b\nb: q\nc: x\nd:\n  e:\n    - x\n    - y\n  f: s\n# foot\n"),
        (MIXED, &[], ".g += [\"x\", \"y\"]", "# head\na: 1\n# above b\nb: \"q\"\nc: x\nd:\n  e: 1\n  f: 's'\n# foot\n\ng:\n  - x\n  - y\n"),
        ("a: [] # e\nb: \"q\"\nc: [1, 2] # l\n", &[], ".a = [3, 4]", "a:\n  - 3\n  - 4\nb: \"q\" # e\nc: [1, 2] # l\n"),
        ("a: [] # e\nb: \"q\"\nc: [1, 2] # l\n", &[], ".c = [3, 4]", "a: [] # e\nb: \"q\"\nc: [3, 4] # l\n"),
        ("a: [] # e\nb: \"q\"\nc: [1, 2] # l\n", &[], ".c += [3, 4]", "a: [] # e\nb: \"q\"\nc: [1, 2, 3, 4] # l\n"),
        ("l:\n  - a # one\n  - \"b\"\n  - c # three\nm: 1\n", &[], ".l = [\"a\", \"z\"]", "l:\n  - a\n  - z\nm: 1\n"),
        ("l:\n  - a # one\n  - \"b\"\n  - c # three\nm: 1\n", &[], ".l += [\"a\", \"z\"]", "l:\n  - a # one\n  - \"b\"\n  - c # three\n  - a\n  - z\nm: 1\n"),
        ("a: !!null zzz\nb: \"q\"\nc: !!int x\nd: 1\n", &[], ".d = [1, 2]", "a: !!null zzz\nb: \"q\"\nc: !!int x\nd:\n  - 1\n  - 2\n"),
        ("a: &x 1\nb: *x\nc: \"q\"\n", &[], ".b = [1, 2]", "a: &x 1\nb:\n  - 1\n  - 2\nc: \"q\"\n"),
    ])
}
