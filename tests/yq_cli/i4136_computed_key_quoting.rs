//! #4136: computed, constructed, path-written, and `with_entries`/`from_entries` string keys
//! reading as another YAML type stay quoted while genuine non-string keys stay bare (yq v4.53.3).

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin};

const DOC1: &str = "k: 1.50\n";
const DOC2: &str = "k: \"5\"\nn: 5\nt: \"true\"\n";
const DOC3: &str = "b: true\nx: null\nf: 1.5\nts: 2020-01-01\nts_c: 2020-01-01 # c\nts_str: !!str 2020-01-01\nqts: \"2020-01-01\"\n";
const DOC4: &str = "true: 1\n5: 2\n1.50: 3\n~: 4\n";

fn check_yq(rows: &[(&str, &str, &[&str], &str)]) -> Result<()> {
    for &(doc, filter, flags, expected) in rows {
        let got = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((got.0.as_str(), got.1), (expected, 0), "{flags:?} {filter}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn test_4136_computed_string_keys_are_quoted() -> Result<()> {
    check_yq(&[
        (DOC1, "{(.k | tostring): 1}", &[], "\"1.50\": 1\n"),
        (DOC1, "{(\"1.50\"): 1}", &[], "\"1.50\": 1\n"),
        (DOC1, ". + {\"3\": 4}", &[], "k: 1.50\n\"3\": 4\n"),
        (DOC1, "{(\"5\"): 1}", &[], "\"5\": 1\n"),
        (DOC1, "{(\"True\"): 1}", &[], "\"True\": 1\n"),
        (DOC1, "{\"1\": 1}", &[], "\"1\": 1\n"),
        (DOC1, "{\"true\": 1}", &[], "\"true\": 1\n"),
        // Over `k: "5" / n: 5 / t: "true"`
        (DOC2, ". + {\"3\": 4}", &[], "k: \"5\"\nn: 5\nt: \"true\"\n\"3\": 4\n"),
        (DOC2, ". * {\"3\": 4}", &[], "k: \"5\"\nn: 5\nt: \"true\"\n\"3\": 4\n"),
        (DOC2, "{(.n): 1}", &[], "5: 1\n"),
        (DOC2, "{\"1\": 1}", &[], "\"1\": 1\n"),
        (DOC2, "to_entries | from_entries", &[], DOC2),
        (DOC2, "{(\"5\"): 1}", &[], "\"5\": 1\n"),
        (DOC2, "{(.k): 1}", &[], "\"5\": 1\n"),
        (DOC2, "{(.t): 1}", &[], "\"true\": 1\n"),
        (DOC2, "{(.k | tostring): 1}", &[], "\"5\": 1\n"),
        (DOC2, "{(\"True\"): 1}", &[], "\"True\": 1\n"),
        (DOC2, "{(\"null\"): 1}", &[], "\"null\": 1\n"),
        (DOC2, "{(\"~\"): 1}", &[], "\"~\": 1\n"),
        (DOC2, "{(\"1.5\"): 1}", &[], "\"1.5\": 1\n"),
        (DOC2, "[{(\"5\"): 1}]", &[], "- \"5\": 1\n"),
        (DOC2, "[{(\"true\"): 1}]", &[], "- \"true\": 1\n"),
        (DOC2, "[{\"true\": 1}]", &[], "- \"true\": 1\n"),
        (DOC2, ".z = {(\"5\"): 1}", &[], "k: \"5\"\nn: 5\nt: \"true\"\nz:\n  \"5\": 1\n"),
        (DOC2, ".z = {(\"true\"): 1}", &[], "k: \"5\"\nn: 5\nt: \"true\"\nz:\n  \"true\": 1\n"),
        (DOC2, ".z = {\"true\": .n}", &[], "k: \"5\"\nn: 5\nt: \"true\"\nz:\n  \"true\": 5\n"),
        (DOC2, "{(\"tr\" + \"ue\"): .n}", &[], "\"true\": 5\n"),
        (DOC2, "{~: .n}", &[], "~: 5\n"),
        (DOC2, ". + {(\"5\"): 1}", &[], "k: \"5\"\nn: 5\nt: \"true\"\n\"5\": 1\n"),
        (DOC2, ". + {(\"true\"): 1}", &[], "k: \"5\"\nn: 5\nt: \"true\"\n\"true\": 1\n"),
        (DOC2, ". + {(\"1.50\"): 1}", &[], "k: \"5\"\nn: 5\nt: \"true\"\n\"1.50\": 1\n"),
        (DOC2, ". * {(\"true\"): 1}", &[], "k: \"5\"\nn: 5\nt: \"true\"\n\"true\": 1\n"),
        // Computed expressions (`tostring`, concat, nested parens) vs plain typed scalars
        (DOC3, "{(.b | tostring): 1}", &[], "\"true\": 1\n"),
        (DOC3, "{(.x | tostring): 1}", &[], "\"null\": 1\n"),
        (DOC3, "{(.f | tostring): 1}", &[], "\"1.5\": 1\n"),
        (DOC3, "{(.ts | tostring): 1}", &[], "\"2020-01-01\": 1\n"),
        (DOC3, "{(.ts): 1}", &[], "2020-01-01: 1\n"),
        (DOC3, "{(.ts_c): 1}", &[], "2020-01-01: 1 # c\n"),
        (DOC3, "{(.ts_str): 1}", &[], "!!str 2020-01-01: 1\n"),
        (DOC3, "{(.qts): 1}", &[], "\"2020-01-01\": 1\n"),
        (DOC3, "{(.b): 1}", &[], "true: 1\n"),
        (DOC3, "{(.x): 1}", &[], "null: 1\n"),
        (DOC3, "{(.f): 1}", &[], "1.5: 1\n"),
        (DOC3, "{(\"tr\" + \"ue\"): 1}", &[], "\"true\": 1\n"),
        (DOC3, "{((.f | tostring) + \"0\"): 1}", &[], "\"1.50\": 1\n"),
        (DOC3, "{(.f + \"\"): 1}", &[], "\"1.5\": 1\n"),
        (DOC3, "{(.ts + \"24h\"): 1}", &[], "2020-01-02T00:00:00Z: 1\n"),
        (DOC3, "{(\"\" + .ts): 1}", &[], "\"2020-01-01\": 1\n"),
        (DOC3, "{(1 + 2): 1}", &[], "3: 1\n"),
        (DOC3, "{((\"True\")): 1}", &[], "\"True\": 1\n"),
        // Non-string literal and spelled-null keys stay bare
        ("null\n", "{~: 1}", &[], "~: 1\n"),
        ("null\n", "{(~): 1}", &[], "~: 1\n"),
        ("null\n", "{Null: 1}", &[], "Null: 1\n"),
        ("null\n", "{true: 1}", &[], "true: 1\n"),
        ("null\n", "{1.50: 1}", &[], "1.50: 1\n"),
    ])
}

/// Static path writes, compound/update assigns, `setpath`, `with_entries`, and `from_entries`.
#[test]
#[rustfmt::skip]
fn test_4136_path_writes_and_entries_quoting() -> Result<()> {
    check_yq(&[
        (DOC2, "{} | .[\"7\"] = 1", &[], "\"7\": 1\n"),
        (DOC2, "{} | .[7] = 1", &[], "7: 1\n"),
        (DOC2, "{} | .[\"true\"] = 1", &[], "\"true\": 1\n"),
        (DOC2, "{} | .[\"1.50\"] = 1", &[], "\"1.50\": 1\n"),
        (DOC2, "{} | .[true] = 1", &[], "true: 1\n"),
        (DOC2, ".[\"true\"] = 1", &[], "k: \"5\"\nn: 5\nt: \"true\"\n\"true\": 1\n"),
        (DOC2, "{\"a\": 1} | .[\"5\"] = 2", &[], "a: 1\n\"5\": 2\n"),
        (DOC2, "{\"a\": 1} | .[\"true\"] = 2", &[], "a: 1\n\"true\": 2\n"),
        ("m: {}\n", ".m[\"true\"] = 5 | .m.z = 1", &[], "m:\n  \"true\": 5\n  z: 1\n"),
        ("m: {}\n", ".m[\"1.50\"] = 5 | .m.z = 1", &[], "m:\n  \"1.50\": 5\n  z: 1\n"),
        ("m: {}\n", ".m[\"true\"] |= 5", &[], "m:\n  \"true\": 5\n"),
        ("m: {}\n", ".m[\"true\"] += 5", &[], "m:\n  \"true\": 5\n"),
        ("{a: 1}\n", ". + {\"3\": 4}", &[], "{a: 1, \"3\": 4}\n"),
        ("{a: 1}\n", ".[\"5\"] = 2", &[], "{a: 1, \"5\": 2}\n"),
        ("{a: 1}\n", ".[\"true\"] = 2", &[], "{a: 1, \"true\": 2}\n"),
        ("{}\n", "setpath([\"5\", \"true\"]; 1)", &[], "\"5\":\n  \"true\": 1\n"),
        ("{}\n", "setpath([\"1.50\"]; 1)", &[], "\"1.50\": 1\n"),
        // `with_entries` & `from_entries`
        (DOC2, "with_entries(.key = \"9\")", &[], "\"9\": \"5\"\n\"9\": 5\n\"9\": \"true\"\n"),
        (DOC2, "with_entries(.key = (.key | tostring))", &[], DOC2),
        (DOC2, "with_entries(.key |= tostring)", &[], DOC2),
        ("a: 1\n", "with_entries(.key = \"true\")", &[], "\"true\": 1\n"),
        ("a: 1\n", "with_entries(.key = \"~\")", &[], "\"~\": 1\n"),
        ("a: 1\n", "with_entries(.key = \"1.50\")", &[], "\"1.50\": 1\n"),
        ("a: 1\n", "with_entries(.value += 1 | .key = \"true\")", &[], "\"true\": 2\n"),
        ("a: 1\n", "with_entries(.key = \"true\" | . = {\"key\": 5, \"value\": 1})", &[], "5: 1\n"),
        ("a: 1\n", "with_entries(.key = 9)", &[], "9: 1\n"),
        ("a: 1\n", "with_entries(.key = true)", &[], "true: 1\n"),
        (DOC4, "with_entries(.key |= tostring)", &[], "\"true\": 1\n\"5\": 2\n\"1.50\": 3\n\"~\": 4\n"),
        ("- key: \"5\"\n  value: 1\n", "from_entries", &[], "\"5\": 1\n"),
        ("- key: 5\n  value: 1\n", "from_entries", &[], "5: 1\n"),
        ("- key: \"true\"\n  value: 1\n", "from_entries", &[], "\"true\": 1\n"),
        ("- key: true\n  value: 1\n", "from_entries", &[], "true: 1\n"),
        ("- key: \"1.50\"\n  value: 1\n", "from_entries", &[], "\"1.50\": 1\n"),
        ("- key: 1.50\n  value: 1\n", "from_entries", &[], "1.50: 1\n"),
        ("[{\"key\": \"5\", \"value\": 1}]\n", "from_entries", &["-P"], "\"5\": 1\n"),
        ("[{\"key\": 5, \"value\": 1}]\n", "from_entries", &["-P"], "5: 1\n"),
        ("[{\"key\": \"true\", \"value\": 1}]\n", "from_entries", &["-P"], "\"true\": 1\n"),
        ("[{\"key\": true, \"value\": 1}]\n", "from_entries", &["-P"], "true: 1\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn test_4136_formats_roundtrip_and_jq_mode() -> Result<()> {
    check_yq(&[
        ("null\n", "{(\"5\"): 1} | . style=\"flow\"", &[], "{\"5\": 1}\n"),
        ("null\n", "{(\"True\"): 1} | . style=\"flow\"", &[], "{\"True\": 1}\n"),
        ("{\"a\": 1}\n", ". + {\"3\": 4}", &["-p=json"], "a: 1\n\"3\": 4\n"),
        ("{\"n\": 5}\n", "{(.n): 1}", &["-p=json"], "5: 1\n"),
        ("{\"k\": \"5\"}\n", "{(.k): 1}", &["-p=json"], "\"5\": 1\n"),
        ("null\n", "{} | .[\"5\"] = 1", &["-p=json"], "\"5\": 1\n"),
        ("null\n", "{} | .[7] = 1", &["-p=json"], "7: 1\n"),
        ("null\n", "{(\"5\"): 1}", &["-p=json"], "\"5\": 1\n"),
        ("null\n", "{(\"5\"): 1}", &["-o=json", "-I=0"], "{\"5\":1}\n"),
        ("null\n", "{(\"1.50\"): 1}", &["-o=json", "-I=0"], "{\"1.50\":1}\n"),
        ("null\n", "{(\"True\"): 1}", &["-o=json", "-I=0"], "{\"True\":1}\n"),
        ("m: {}\n", "{\"1\": 1}", &["--jq-extensions"], "\"1\": 1\n"),
    ])?;

    // Round-trip: emitted YAML reads back with `!!str` key tag.
    for (doc, filter) in [
        (DOC1, "{(.k | tostring): 1}"),
        (DOC1, "{(\"True\"): 1}"),
        (DOC2, "{} | .[\"true\"] = 1"),
        ("a: 1\n", "with_entries(.key = \"1.50\")"),
    ] {
        let (yaml, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        let (tags, code) = run_yq_stdin("keys | map(tag)", &yaml, &[])?;
        assert_eq!((tags.as_str(), code), ("- '!!str'\n", 0), "{filter}: {yaml}");
    }

    // `succinctly jq` is untouched.
    let (out, code) = run_jq_stdin("{(\"5\"): 1, (\"True\"): 2}", "null", &["-c"])?;
    assert_eq!((out.as_str(), code), ("{\"5\":1,\"True\":2}\n", 0));
    Ok(())
}
