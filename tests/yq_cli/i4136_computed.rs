//! #4136 computed string keys (`TimeMark::Text`), lazy-object/folded-timestamp/`to_entries`
//! handling, `with_entries`/`from_entries`, and `.m["~"]`/`.m["Null"]` vs `.m[~]`/`.m[Null]`
//! (every row verified live against pinned yq v4.53.3 and jq 1.7.1).

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin};

const DOC: &str = "k: \"5\"\nn: 5\nt: \"true\"\nf: 1.50\nfs: \"1.50\"\nb: true\nu: null\nd: 2020-01-01\nds: \"2020-01-01\"\n";

fn check_yq(rows: &[(&str, &str, &[&str], &str)]) -> Result<()> {
    for &(doc, filter, flags, expected) in rows {
        let got = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((got.0.as_str(), got.1), (expected, 0), "{flags:?} {filter}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn test_4136_computed_keys_variables_and_timestamps() -> Result<()> {
    check_yq(&[
        // Arrays, writes, merges, and updates with dynamic computed keys
        (DOC, "[{(.t): 1}, {(.b): 1}, {(.ds): 1}, {(.d): 1}]", &[], "- \"true\": 1\n- true: 1\n- \"2020-01-01\": 1\n- 2020-01-01: 1\n"),
        (DOC, "[{(.k): 1}, {(.n): 1}, {(.fs): 1}, {(.f): 1}]", &[], "- \"5\": 1\n- 5: 1\n- \"1.50\": 1\n- 1.50: 1\n"),
        (DOC, ".z = {(.t): 1} | .z", &[], "\"true\": 1\n"),
        (DOC, ".z = {(.b): 1} | .z", &[], "true: 1\n"),
        (DOC, ".z = {(.ds): 1} | .z", &[], "\"2020-01-01\": 1\n"),
        (DOC, ".z = {(.d): 1} | .z", &[], "2020-01-01: 1\n"),
        (DOC, ".z = {(.fs): 1} | .z", &[], "\"1.50\": 1\n"),
        (DOC, ".z = {(.f): 1} | .z", &[], "1.50: 1\n"),
        ("t: \"true\"\nb: true\n", ". + {(.t): 1}", &[], "t: \"true\"\nb: true\n\"true\": 1\n"),
        ("t: \"true\"\nb: true\n", ". + {(.b): 1}", &[], "t: \"true\"\nb: true\ntrue: 1\n"),
        ("d: 2020-01-01\nds: \"2020-01-01\"\n", ". + {(.ds): 1}", &[], "d: 2020-01-01\nds: \"2020-01-01\"\n\"2020-01-01\": 1\n"),
        ("d: 2020-01-01\nds: \"2020-01-01\"\n", ". + {(.d): 1}", &[], "d: 2020-01-01\nds: \"2020-01-01\"\n2020-01-01: 1\n"),
        ("t: \"true\"\nb: true\n", ". * {(.t): 1}", &[], "t: \"true\"\nb: true\n\"true\": 1\n"),
        ("t: \"true\"\nb: true\n", ". * {(.b): 1}", &[], "t: \"true\"\nb: true\ntrue: 1\n"),
        ("m:\n  t: \"true\"\n", ".m |= {(.t): 1}", &[], "m:\n  \"true\": 1\n"),
        ("m:\n  b: true\n", ".m |= {(.b): 1}", &[], "m:\n  true: 1\n"),
        // Lazy object with plain timestamp key and multiline folded plain timestamp
        ("d: 2020-01-01\nobj:\n  a: 1\n", "{(.d): .obj}", &[], "2020-01-01:\n  a: 1\n"),
        ("d: 2020-01-01\n  10:00:00\n", "{(.d): 1}", &[], "2020-01-01 10:00:00: 1\n"),
        // Variables (`as $k`) distinguish strings from non-strings
        (DOC, "\"5\" as $k | {($k): 1}", &[], "\"5\": 1\n"),
        (DOC, "5 as $k | {($k): 1}", &[], "5: 1\n"),
        (DOC, "\"true\" as $k | {($k): 1}", &[], "\"true\": 1\n"),
        (DOC, "true as $k | {($k): 1}", &[], "true: 1\n"),
        (DOC, ".k as $k | {($k): 1}", &[], "\"5\": 1\n"),
        (DOC, ".n as $k | {($k): 1}", &[], "5: 1\n"),
        (DOC, ".t as $k | {($k): 1}", &[], "\"true\": 1\n"),
        (DOC, ".b as $k | {($k): 1}", &[], "true: 1\n"),
        (DOC, ".ds as $k | {($k): 1}", &[], "\"2020-01-01\": 1\n"),
        (DOC, ".d as $k | {($k): 1}", &[], "2020-01-01: 1\n"),
        (DOC, "(.b | tostring) as $k | {($k): 1}", &[], "\"true\": 1\n"),
        (DOC, "(.d | tostring) as $k | {($k): 1}", &[], "\"2020-01-01\": 1\n"),
        (DOC, "(\"tr\" + \"ue\") as $k | {($k): 1}", &[], "\"true\": 1\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn test_4136_spelled_null_brackets_entries_and_formats() -> Result<()> {
    check_yq(&[
        // Spelled-null brackets vs quoted string brackets (#8107 / #8182 / #4136)
        ("null\n", "{} | .[\"~\"] = 1", &[], "\"~\": 1\n"),
        ("null\n", "{} | .[~] = 1", &[], "~: 1\n"),
        ("null\n", "{} | .[\"Null\"] = 1", &[], "\"Null\": 1\n"),
        ("null\n", "{} | .[Null] = 1", &[], "Null: 1\n"),
        ("m: {}\n", ".m[\"~\"] = 5", &[], "m:\n  \"~\": 5\n"),
        ("m: {}\n", ".m[~] = 5", &[], "m:\n  ~: 5\n"),
        ("m:\n  ~: 1 # c\n", "(.m[~] | select(line_comment != \"\")) line_comment = \"d\"", &[], "m:\n  ~: 1 # d\n"),
        ("m:\n  ~: 1 # c\n", ".a = .m[~]", &[], "m:\n  ~: 1 # c\na: 1 # c\n"),
        // `with_entries` & `from_entries`
        ("a: 1\n", "with_entries(.key = \"9\") | .z = 1", &[], "\"9\": 1\nz: 1\n"),
        ("a: 1\n", "with_entries(.key = \"true\") | .z = 1", &[], "\"true\": 1\nz: 1\n"),
        ("a: \"true\"\n", "with_entries(.key = .value)", &[], "\"true\": \"true\"\n"),
        ("a: true\n", "with_entries(.key = .value)", &[], "true: true\n"),
        ("a: \"2020-01-01\"\n", "with_entries(.key = .value)", &[], "\"2020-01-01\": \"2020-01-01\"\n"),
        ("a: 2020-01-01\n", "with_entries(.key = .value)", &[], "2020-01-01: 2020-01-01\n"),
        ("a: 1.50\n", "with_entries(.key = (.value | tostring))", &[], "\"1.50\": 1.50\n"),
        ("null\n", "[{\"key\": \"true\", \"value\": 1}] | from_entries", &[], "\"true\": 1\n"),
        ("null\n", "[{\"key\": true, \"value\": 1}] | from_entries", &[], "true: 1\n"),
        ("null\n", "[{\"key\": \"~\", \"value\": 1}] | from_entries", &[], "\"~\": 1\n"),
        ("null\n", "[{\"key\": \"2020-01-01\", \"value\": 1}] | from_entries", &[], "\"2020-01-01\": 1\n"),
        ("true: 1\n\"true\": 2\n", "to_entries | from_entries", &[], "true: 1\n\"true\": 2\n"),
        ("2020-01-01: 1\n\"2020-01-01\": 2\n", "to_entries | from_entries", &[], "2020-01-01: 1\n\"2020-01-01\": 2\n"),
        ("true: 1\n5: 2\n", "to_entries | . + [{\"key\": \"false\", \"value\": 2}] | from_entries", &[], "true: 1\n5: 2\n\"false\": 2\n"),
        // `-p=json`, `-o=json`, `--jq-extensions`, and `jq` mode
        ("{\"k\":\"5\",\"t\":\"true\",\"n\":5,\"b\":true}\n", "[{(.t): 1}, {(.b): 1}, {(.k): 1}, {(.n): 1}]", &["-p=json"], "- \"true\": 1\n- true: 1\n- \"5\": 1\n- 5: 1\n"),
        ("{\"true\": 1}\n", "to_entries | from_entries", &["-p=json"], "\"true\": 1\n"),
        ("null\n", "\"true\" as $k | {($k): 1}", &["-o=json", "-I=0"], "{\"true\":1}\n"),
        ("m: {}\n", ".m = {true: 5}", &["--jq-extensions"], "m:\n  true: 5\n"),
    ])?;
    let (out, code) = run_jq_stdin("\"true\" as $k | {($k): 1}", "null", &["-c"])?;
    assert_eq!((out.as_str(), code), ("{\"true\":1}\n", 0));
    Ok(())
}
