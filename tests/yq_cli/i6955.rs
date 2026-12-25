//! #6955: the snapshot a write is reconciled against holds no node for a silent scalar field of a
//! record that says something, and the write prints what it printed. Every yq-supported row was
//! captured from yq v4.53.3 (`-S` and `--tab` exercise succinctly CLI flags).

use anyhow::Result;

use crate::run_yq_stdin;

/// Records with one quoted field, one commented field and silent ones beside them.
const RECORDS: &str = "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n";

fn assert_yq_rows(rows: &[(&str, &[&str], &str, &str)]) -> Result<()> {
    for (doc, flags, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(code, 0, "{flags:?} {filter} over {doc:?}");
        assert_eq!(&out, expected, "{flags:?} {filter} over {doc:?}");
    }
    Ok(())
}

/// The writes that take the sparse snapshot: one literal to one static path.
#[test]
fn test_a_literal_write_beside_silent_fields_prints_what_yq_prints_6955() -> Result<()> {
    assert_yq_rows(&[
        (RECORDS, &[], ".[0].zzz = 1", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: 1\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &["-P"], ".[0].zzz = 1", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: 1\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[1].age |= \"x\"", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: x\n"),
        (RECORDS, &[], ".[0].metadata.n = 1", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.n = {\"k\": \"v\"}", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n:\n      k: v\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        ("# head\na: 1\n\n# above b\nb: \"q\"\nc: x\n# foot\n", &[], ".c = \"y\"", "# head\na: 1\n# above b\nb: \"q\"\nc: y\n# foot\n"),
        ("- # note\n  a: 1\n  b: \"q\"\n- a: 1\n  b: \"q\"\n", &[], ".[1].a = 2", "- # note\n  a: 1\n  b: \"q\"\n- a: 2\n  b: \"q\"\n"),
        ("- # note\n  a: 1\n  b: \"q\"\n- a: 1\n  b: \"q\"\n", &[], ".[0].a = 2", "- # note\n  a: 2\n  b: \"q\"\n- a: 1\n  b: \"q\"\n"),
        ("- [1, 2] # ec\n- a: 1\n  b: \"q\"\n  c: 2\n", &["-P"], ".[1].zzz = 1", "- - 1\n  - 2\n- # ec\n  a: 1\n  b: q\n  c: 2\n  zzz: 1\n"),
        ("a: 1\n\"1\": 2\n&k c: 3\nd: 4\n", &[], ".zzz = 1", "a: 1\n\"1\": 2\n&k c: 3\nd: 4\nzzz: 1\n"),
        ("a: 1\nb: ~\nc: 0x1F\nd: 4\n", &[], ".d = 5", "a: 1\nb: ~\nc: 0x1F\nd: 5\n"),
    ])
}

/// Writes that take the sparse snapshot and sparse reconcile: literal writes, `del`, `+=`/`-=`,
/// and `|=` arithmetic over plain paths, plus sparse read paths (`-P`, `-S`, `--tab`, `-o=props`).
#[test]
fn test_sparse_writes_and_reads_print_what_yq_prints_6955() -> Result<()> {
    assert_yq_rows(&[
        (RECORDS, &[], ".[].zzz = 1", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: 1\n- id: 1\n  name: Bob # note\n  age: 3\n  zzz: 1\n"),
        (RECORDS, &[], "(.[] | select(.id == 0)).zzz = 1", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  zzz: 1\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], "del(.[0].id)", "- name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], "del(.[0].metadata.created_at)", "- id: 0\n  name: Alice\n  metadata:\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.created_at = 2", "- id: 0\n  name: Alice\n  metadata:\n    created_at: 2\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].id += 1", "- id: 1\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].id -= 1", "- id: -1\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.n += 1.5", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 2.5\n    tags:\n      - t\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata.tags += [\"x\"]", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n      - x\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        (RECORDS, &[], ".[0].metadata += {\"k\": 1}", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n    k: 1\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        ("a: 1\nb: \"q\"\nc: {x: 1}\n", &[], ".a |= . + 1.5", "a: 2.5\nb: \"q\"\nc: {x: 1}\n"),
        ("a: !!int 5\nb: \"q\"\nc: 1\n", &[], ".a |= . + 1.5", "a: !!float 6.5\nb: \"q\"\nc: 1\n"),
        ("a: 10\nb: \"q\"\nc: 1\n", &[], ".a |= . - 3", "a: 7\nb: \"q\"\nc: 1\n"),
        ("a: 10\nb: \"q\"\nc: 1\n", &[], ".a |= . / 4", "a: 2.5\nb: \"q\"\nc: 1\n"),
        ("a: 10\nb: \"q\"\nc: 1\n", &[], ".a |= . % 3", "a: 1\nb: \"q\"\nc: 1\n"),
        (RECORDS, &[], ".[0].\"1\" = 2", "- id: 0\n  name: Alice\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  \"1\": 2\n- id: 1\n  name: Bob # note\n  age: 3\n"),
        ("- [1, 2] # ec\n- a: \"q\"\n  b: 2\n", &["-P"], ".[1].a = 1", "- - 1\n  - 2\n- # ec\n  a: 1\n  b: 2\n"),
        ("v: [{a: 1}\n  # f\n  ]\nw: 1\ny: 2\n", &["-P"], ".", "v:\n  - a: 1\nw: 1\n# f\n\ny: 2\n"),
        ("v: [{a: 1}\n  # f\n  ]\nw: 1\ny: 2\n", &["-P"], ".y = 3", "v:\n  - a: 1\nw: 1\n# f\n\ny: 3\n"),
        (RECORDS, &["-P"], ".", RECORDS),
        (RECORDS, &["-S"], ".", "- id: 0\n  metadata:\n    created_at: \"2024-01-01T12:00:00Z\"\n    n: 1\n    tags:\n      - t\n  name: Alice\n- age: 3\n  id: 1\n  name: Bob # note\n"),
        ("a:\n  b: \"q\"\n  c: 1\n", &["--tab"], ".", "a:\n\tb: \"q\"\n\tc: 1\n"),
        ("# hc\n- id: 0\n  name: \"Alice\"\n  age: 3\n", &["-o=props"], ".", "# hc\n0.id = 0\n0.name = Alice\n0.age = 3\n"),
    ])
}
