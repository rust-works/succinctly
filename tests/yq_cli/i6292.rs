//! #6292: a scalar under an explicit `!!bool` keeps the text it was written with (`yes`, `True`), so
//! `==`, an object key built from it, `join`, `unique` and the rest read that text, as yq does, and
//! YAML output writes it back behind its tag. Every expected value is a live capture from yq v4.53.3.
//! The untagged spellings are in `i2802_bools.rs`.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "k: !!bool yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n";

#[rustfmt::skip]
const KEYS_DOC: &str = "k: !!bool yes\nm: [{e: !!bool yes, n: 1}, {e: !!bool no, n: 2}, {e: !!bool yes, n: 3}]\nt: {\"yes\": 1, \"true\": 2}\nz: null\n";

/// Every word yq reads as a boolean under the tag, in its usual cases: equal to itself only.
#[rustfmt::skip]
const WORDS: &[(&str, &str, &str)] = &[
    ("k: !!bool yes\n", "[.k == \"yes\", .k != \"yes\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool Yes\n", "[.k == \"Yes\", .k != \"Yes\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool YES\n", "[.k == \"YES\", .k != \"YES\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool y\n", "[.k == \"y\", .k != \"y\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool Y\n", "[.k == \"Y\", .k != \"Y\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool on\n", "[.k == \"on\", .k != \"on\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool On\n", "[.k == \"On\", .k != \"On\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool ON\n", "[.k == \"ON\", .k != \"ON\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool no\n", "[.k == \"no\", .k != \"no\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool No\n", "[.k == \"No\", .k != \"No\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool NO\n", "[.k == \"NO\", .k != \"NO\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool n\n", "[.k == \"n\", .k != \"n\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool N\n", "[.k == \"N\", .k != \"N\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool off\n", "[.k == \"off\", .k != \"off\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool Off\n", "[.k == \"Off\", .k != \"Off\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool OFF\n", "[.k == \"OFF\", .k != \"OFF\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool True\n", "[.k == \"True\", .k != \"True\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool TRUE\n", "[.k == \"TRUE\", .k != \"TRUE\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,false,true]\n"),
    ("k: !!bool False\n", "[.k == \"False\", .k != \"False\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool FALSE\n", "[.k == \"FALSE\", .k != \"FALSE\", .k == true, .k == false, (.k | not), .k]", "[true,false,false,false,true,false]\n"),
    ("k: !!bool \"yes\"\n", "[.k == \"yes\", .k == true, .k]", "[true,false,true]\n"),
    ("k: !<tag:yaml.org,2002:bool> no\n", "[.k == \"no\", .k == false, .k]", "[true,false,false]\n"),
    ("k: !!bool true\n", "[.k == \"true\", .k == true, .k]", "[true,true,true]\n"),
];

/// Everything that reads a scalar's text; truthiness, `sort` and JSON output read the boolean.
#[rustfmt::skip]
const READS: &[(&str, &str, &str)] = &[
    (DOC, "\"yes\" == .k", "true\n"),
    (DOC, "select(.k == \"yes\") | .n", "1\n"),
    (DOC, ".[] | select(. == \"yes\")", "true\n"),
    (DOC, "[.l[] | . == \"yes\"]", "[true,false,false]\n"),
    (DOC, ".l | map(. == true)", "[false,true,false]\n"),
    (DOC, ".k as $v | $v == \"yes\"", "true\n"),
    (DOC, "{(.k): 1}", "{\"yes\":1}\n"),
    (DOC, ".k as $v | {($v): 1}", "{\"yes\":1}\n"),
    (DOC, "[.k, \"a\"] | join(\",\")", "\"yes,a\"\n"),
    (DOC, "[[.k, .o.z]] | .[] | @csv", "\"yes,no\"\n"),
    (DOC, ".k + \"x\"", "\"yesx\"\n"),
    (DOC, ".l - [true]", "[true,1]\n"),
    (DOC, ".l | contains([\"yes\"])", "false\n"),
    (DOC, ".l | unique", "[true,true,1]\n"),
    (DOC, "[.k, true] | group_by(.)", "[[true],[true]]\n"),
    (DOC, "[.k, true, false] | sort", "[false,true,true]\n"),
    (DOC, ".k and true", "true\n"),
    (DOC, ".o.z // \"alt\"", "\"alt\"\n"),
    (DOC, ".k | tostring", "\"yes\"\n"),
    (DOC, ".k | to_string", "\"yes\"\n"),
    (DOC, ".k | length", "3\n"),
    (DOC, ".k | tag", "\"!!bool\"\n"),
    (DOC, "[.k, .o]", "[true,{\"z\":false}]\n"),
    (DOC, ".k | @json", "\"true\"\n"),
    ("!!bool yes: 1\n", "(.[] | key) as $k | [$k == \"yes\", {($k): 1}]", "[true,{\"yes\":1}]\n"),
    ("a: !!bool True\np: True\n", ".a == .p", "true\n"),
];

/// YAML output keeps the text and the tag, on a node a write leaves, moves or copies.
#[rustfmt::skip]
const WRITES: &[(&str, &str, &str)] = &[
    (DOC, ".new = .k", "k: !!bool yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\nnew: !!bool yes\n"),
    (DOC, "[.k]", "- !!bool yes\n"),
    (DOC, ".l - [true]", "[!!bool yes, 1]\n"),
    (DOC, ".k = true", "k: !!bool true\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".n = 2", "k: !!bool yes\nn: 2\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".n = (.k == \"yes\")", "k: !!bool yes\nn: true\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".o |= with_entries(.)", "k: !!bool yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".o |= map_values(.)", "k: !!bool yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".o.z |= select(. != 1)", "k: !!bool yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".p = .o * {\"y\": 1}", "k: !!bool yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\np: {z: !!bool no, y: 1}\n"),
    (DOC, ".k *= null", "k: !!bool yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, "(.k | select(. == \"yes\")) = 5", "k: 5\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, "(.k | select(. == true)) = 5", "k: !!bool yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, "del(.l[] | select(. == \"yes\"))", "k: !!bool yes\nn: 1\nl: [true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".k style = \"double\"", "k: !!bool \"yes\"\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".k tag = \"!!str\"", "k: !!str yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".k tag = \"\"", "k: yes\nn: 1\nl: [!!bool yes, true, 1]\no: {z: !!bool no}\n"),
    (DOC, ".k", "yes\n"),
    ("a: &x !!bool yes\nb: *x\n", ".c = 1", "a: &x !!bool yes\nb: *x\nc: 1\n"),
    ("a: &x !!bool yes\nb: *x\n", "explode(.)", "a: !!bool yes\nb: !!bool yes\n"),
    ("!!bool yes: 1\n", "(.[] | key) as $k | .new = $k", "!!bool yes: 1\nnew: !!bool yes\n"),
];

/// `has` of an alias looks up the anchor's name, not the text the aliased value carries.
#[rustfmt::skip]
const ALIAS_HAS: &[(&str, &str, &str)] = &[
    ("a: &x !!bool True\nb: *x\nx: 1\n", "has(.b)", "true\n"),
    ("a: &x True\nb: *x\nTrue: 1\n", "has(.b)", "false\n"),
];

/// A computed key is the text, in a mapping that exists and in one the write builds.
#[rustfmt::skip]
const KEYS: &[(&str, &str, &str)] = &[
    (KEYS_DOC, ".m[] as $i ireduce({}; .r[$i.e] += 1)", "{\"r\":{\"yes\":2,\"no\":1}}\n"),
    (KEYS_DOC, ".m[] as $i ireduce({}; .[$i.e] += 1)", "{\"yes\":2,\"no\":1}\n"),
    (KEYS_DOC, ".m[] as $i ireduce({}; .r[$i.e] += [$i.n])", "{\"r\":{\"yes\":[1,3],\"no\":[2]}}\n"),
    (KEYS_DOC, ".k as $k | .nn[$k] = 9 | .nn[$k]", "9\n"),
    (KEYS_DOC, ".k as $k | .nn[$k] = 9 | .nn", "{\"yes\":9}\n"),
    (KEYS_DOC, ".k as $k | .z[$k] |= 9 | .z", "{\"yes\":9}\n"),
    (KEYS_DOC, ".k as $k | .z[$k]", "null\n"),
    (KEYS_DOC, ".nn[.k] = 9 | .nn", "{\"yes\":9}\n"),
    (KEYS_DOC, ".t[.k]", "1\n"),
    (KEYS_DOC, ".k as $k | .t[$k] = 9 | .t", "{\"yes\":9,\"true\":2}\n"),
    (KEYS_DOC, ".k as $k | del(.t[$k]) | .t", "{\"true\":2}\n"),
    (KEYS_DOC, ".k as $k | .t[$k] | [key, path]", "[\"yes\",[\"t\",\"yes\"]]\n"),
    (KEYS_DOC, ".k as $k | .nn[$k] = 2 | .nn[] | path", "[\"nn\",\"yes\"]\n"),
    (KEYS_DOC, ".k as $k | .t | has($k)", "true\n"),
];

fn assert_rows(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {input:?}");
    }
    Ok(())
}

#[test]
fn a_tagged_bool_equals_its_text_and_not_its_value_6292() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], WORDS)
}

#[test]
fn a_tagged_bool_is_read_by_its_text_6292() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], READS)
}

#[test]
fn a_tagged_bool_keys_a_mapping_by_its_text_6292() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], KEYS)
}

#[test]
fn a_tagged_bool_is_written_with_its_text_and_tag_6292() -> Result<()> {
    assert_rows(&[], WRITES)
}

#[test]
fn has_of_an_alias_to_a_spelled_bool_reads_the_anchor_name_6292() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], ALIAS_HAS)
}
