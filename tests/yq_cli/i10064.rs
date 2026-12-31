//! #10064: `keys` printed by the routes that build the document (`-P`, `-r=false`, `-c`, `--arg`)
//! keeps each key's type. They listed every key as a string, so `-P keys` over `8080: http` gave
//! `- "8080"`, and a collection key as `""`. Every expected output was captured from yq v4.53.3
//! (`--arg` is succinctly's own flag: its rows are yq's plain `keys`).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const TYPED: &str = "8080: a\n\"443\": b\n1.5: c\n1.0: d\ntrue: e\nnull: f\n~: g\nTrue: h\n01: i\n0x1F: j\n1e3: k\nx: l\n2024-01-01: m\n";
const TYPED_YAML: &str = "- 8080\n- \"443\"\n- 1.5\n- 1.0\n- true\n- null\n- ~\n- True\n- 01\n- 0x1F\n- 1e3\n- x\n- 2024-01-01\n";
const TAGGED: &str = "!!str 7: a\n!!int \"9\": b\n!!float 3: c\n!!bool \"true\": d\n!!null x: e\n&k 5: f\n!c 3: g\n&e : h\n? \n: i\n";
const TAGGED_YAML: &str = "- !!str 7\n- !!int \"9\"\n- !!float 3\n- !!bool \"true\"\n- !!null x\n- &k 5\n- !c 3\n- &e\n-\n";
const COLLECTIONS: &str = "? [1, x]\n: z\n? {a: 1}\n: y\n7: u\n";
const COMMENTED: &str = "1: a\n1: b\n# h\n2: c # d\n";
const NESTED: &str = "m: {8080: a, \"443\": b, true: c}\n";

/// `(document, flags, filter, expected output from yq v4.53.3)`.
#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    (TYPED, &["-P"], "keys", TYPED_YAML),
    (TYPED, &["-r=false"], "keys", TYPED_YAML),
    (TYPED, &["-c"], "keys", TYPED_YAML),
    (TYPED, &["--arg", "a", "b"], "keys", TYPED_YAML),
    (TYPED, &["-P", "-o=json"], "keys", "[\n  8080,\n  \"443\",\n  1.5,\n  1.0,\n  true,\n  null,\n  null,\n  true,\n  1,\n  31,\n  1e3,\n  \"x\",\n  \"2024-01-01\"\n]\n"),
    (TAGGED, &["-P"], "keys", "- \"7\"\n- 9\n- !!float 3\n- true\n- !!null x\n- &k 5\n- !c 3\n- &e\n-\n"),
    (TAGGED, &["-r=false"], "keys", TAGGED_YAML),
    (TAGGED, &["-c"], "keys", TAGGED_YAML),
    (TAGGED, &["-P", "-o=json"], "keys", "[\n  \"7\",\n  9,\n  3.0,\n  true,\n  null,\n  5,\n  3,\n  null,\n  null\n]\n"),
    (COLLECTIONS, &["-P"], "keys", "- - 1\n  - x\n- a: 1\n- 7\n"),
    (COLLECTIONS, &["-r=false"], "keys", "- [1, x]\n- {a: 1}\n- 7\n"),
    (COLLECTIONS, &["-P", "-o=json"], "keys", "[\n  [\n    1,\n    \"x\"\n  ],\n  {\n    \"a\": 1\n  },\n  7\n]\n"),
    (COMMENTED, &["-P"], "keys", "- 1\n- 1\n# h\n- 2\n"),
    (NESTED, &["-P"], ".m | keys", "- 8080\n- \"443\"\n- true\n"),
    (NESTED, &["-P", "-o=json"], ".m | keys", "[\n  8080,\n  \"443\",\n  true\n]\n"),
    ("- 1: a\n- true: a\n", &["-P"], ".[] | keys", "- 1\n- true\n"),
    ("12345678901234567890: a\n", &["-P"], "keys", "- 12345678901234567890\n"),
    // A JSON key is a string, and a text format prints a key's own text.
    ("{\"1\": 2, \"true\": 3}", &["-p=json", "-o=yaml", "-P"], "keys", "- \"1\"\n- \"true\"\n"),
    ("1: a\n2: b\n", &["-P", "-o=props"], "keys", "0 = 1\n1 = 2\n"),
    ("0x1F: a\n2: b\n", &["-P", "-o=csv"], "keys", "0x1F,2\n"),
];

#[test]
fn test_keys_keep_their_types_on_the_document_routes_10064() -> Result<()> {
    for (doc, args, filter, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "`{filter}` {args:?}");
    }
    Ok(())
}

/// A key past `i64` has no JSON number, so yq refuses the listing instead of rounding it.
#[test]
fn test_keys_refuse_an_integer_json_cannot_hold_10064() -> Result<()> {
    let doc = "a: 1\n12345678901234567890: b\n";
    let (out, err, code) = run_yq_stdin_with_stderr("keys", doc, &["-P", "-o=json"])?;
    assert_eq!((out.as_str(), code), ("", 1), "{err:?}");
    assert_eq!(
        err.trim_end(),
        "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"12345678901234567890\": value out of range"
    );
    Ok(())
}
