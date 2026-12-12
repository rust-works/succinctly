//! #8585: yq's bare `first` over a mapping answers the key *node* (not a plain string value),
//! preserving `path`, `[key]` -> `[]`, `is_key` -> `true`, key metadata (`line`, `column`, `tag`,
//! `style`, `anchor`, `line_comment`, `document_index`, `parent`), collection keys (`{? {q: 1}: x}`,
//! `{? [1]: x}`), typed/quoted/tagged/null keys, merge keys (`<<`), and alias non-dereferencing.
//! Every row is captured live from pinned `yq` v4.53.3 (and `/usr/bin/jq` 1.7.1 for jq parity).

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;

use crate::run_yq_stdin;

/// `(input, filter, stdout)` under `-o=json -I=0`.
#[rustfmt::skip]
const JSON_ROWS: &[(&str, &str, &str)] = &[
    // Basic mapping: key node path, key, is_key, parent, metadata.
    ("{a: 1}", "first", "\"a\"\n"),
    ("{a: 1}", "(first) | path", "[\"a\"]\n"),
    ("{a: 1}", "first | path", "[\"a\"]\n"),
    ("{a: 1}", "[(first) | key]", "[]\n"),
    ("{a: 1}", "[first | key]", "[]\n"),
    ("{a: 1}", "first | [key]", "[]\n"),
    ("{a: 1}", "first | key", ""),
    ("{a: 1}", "first | is_key", "true\n"),
    ("{a: 1}", "(first) | is_key", "true\n"),
    ("{a: 1}", "first | iskey", "true\n"),
    ("{a: 1}", "first | (is_key)", "true\n"),
    ("{a: 1}", "first | . | is_key", "true\n"),
    ("{a: 1}", "first | select(is_key)", "\"a\"\n"),
    ("{a: 1}", "first | select(is_key) | path", "[\"a\"]\n"),
    ("{a: 1}", "first | select(is_key) | [key]", "[]\n"),
    ("{a: 1}", "first as $k | $k | is_key", "true\n"),
    ("{a: 1}", "first as $k | $k | path", "[\"a\"]\n"),
    ("{a: 1}", "[first] | .[0] | is_key", "false\n"),
    ("{a: 1}", "[first] | .[0] | path", "[0]\n"),
    ("{a: 1}", "first | is_key | is_key", "false\n"),
    ("{a: 1}", "first | is_key | path", "[\"a\"]\n"),
    ("{a: 1}", "[first | is_key | key]", "[\"a\"]\n"),
    ("{a: 1}", "first | path | is_key", "false\n"),
    ("{a: 1}", "first | path | key", "\"a\"\n"),
    ("{a: 1}", "first | tostring | is_key", "false\n"),
    ("{a: 1}", "first | tostring | key", "\"a\"\n"),
    ("{a: 1}", "first | line", "1\n"),
    ("{a: 1}", "first | column", "2\n"),
    ("{a: 1}", "first | tag", "\"!!str\"\n"),
    ("{a: 1}", "first | style", "\"\"\n"),
    ("{a: 1}", "first | anchor", "\"\"\n"),
    ("{a: 1}", "first | document_index", "0\n"),
    ("{a: 1}", "first | parent", "{\"a\":1}\n"),
    ("{a: 1}", "first | parent | path", "[]\n"),
    ("{a: 1}", "first | parent | is_key", "false\n"),
    ("{a: 1}", "first | parent(2)", ""),
    ("{a: 1}", "first | kind", "\"scalar\"\n"),
    // Comments, line, column, anchor on mapping keys.
    ("a: 1\nb: 2\n", "first | line", "1\n"),
    ("a: 1\nb: 2\n", "first | column", "1\n"),
    ("\n  a: 1\n", "first | line", "1\n"),
    ("\n  a: 1\n", "first | column", "3\n"),
    ("&ka a: 1\n", "first | anchor", "\"ka\"\n"),
    ("# head\na: 1 # val\nb: 2\n", "first | head_comment", "\"\"\n"),
    ("# head\na: 1 # val\nb: 2\n", "first | line_comment", "\"\"\n"),
    ("? a # keyline\n: 1\n", "first | line_comment", "\"keyline\"\n"),
    // Complex / collection keys (flow explicit, flow implicit, block explicit, block implicit, null).
    ("{? {q: 1}: x}", "first", "{\"q\":1}\n"),
    ("{? {q: 1}: x}", "(first) | path", "[\"\"]\n"),
    ("{? {q: 1}: x}", "first | path", "[\"\"]\n"),
    ("{? {q: 1}: x}", "[(first) | key]", "[]\n"),
    ("{? {q: 1}: x}", "first | is_key", "true\n"),
    ("{? {q: 1}: x}", "first | line", "1\n"),
    ("{? {q: 1}: x}", "first | kind", "\"map\"\n"),
    ("{? {q: 1}: x}", "first | style", "\"flow\"\n"),
    ("{? {q: 1}: x}", "first | keys", "[\"q\"]\n"),
    ("{? {q: 1}: x}", "first | .q", "1\n"),
    ("{? {q: 1}: x}", "first | .q | path", "[\"\",\"q\"]\n"),
    ("{? {q: 1}: x}", "first | .q | is_key", "false\n"),
    ("{? {q: 1}: x}", "first | .q | parent | is_key", "true\n"),
    ("{? {q: 1}: x}", "first | .q | parent | path", "[\"\"]\n"),
    ("{? {q: 1}: x}", "first | .q | parent | parent", "{\"\":\"x\"}\n"),
    ("{? {q: 1}: x}", "first | parent", "{\"\":\"x\"}\n"),
    ("{? {q: 1}: x}", "first | parent | path", "[]\n"),
    ("{? {q: 1}: x}", "first | parent | is_key", "false\n"),
    ("{? &k {q: 1}: x}", "first | anchor", "\"k\"\n"),
    ("{? &k {q: 1}: x}", "first | column", "4\n"),
    ("{? &k {q: 1}: x}", "first | .q | parent | anchor", "\"k\"\n"),
    ("{? &k {q: 1}: x}", "first | .q | parent | column", "4\n"),
    ("{? !t {q: 1}: x}", "first | tag", "\"!t\"\n"),
    ("{? !t {q: 1}: x}", "first | .q | parent | tag", "\"!t\"\n"),
    ("{? {q: 1}: x}", "(first | .q) | path", "[\"\",\"q\"]\n"),
    ("? {q: 1} # cmt\n: x\n", "first | line_comment", "\"cmt\"\n"),
    ("? {q: 1} # cmt\n: x\n", "first | .q | parent | line_comment", "\"cmt\"\n"),
    ("? [1] # cmt\n: x\n", "first | line_comment", "\"cmt\"\n"),
    ("? [1] # cmt\n: x\n", "first | .[0] | parent | line_comment", "\"cmt\"\n"),
    ("? &k {q: 1}\n: x\n", "first | .q | parent | anchor", "\"k\"\n"),
    ("? &k {q: 1}\n: x\n", "first | .q | parent | column", "3\n"),
    ("? !t {q: 1}\n: x\n", "first | .q | parent | tag", "\"!t\"\n"),
    ("a: {? &k {q: 1}: x}\nb: *k\n", ".b | anchor", "\"\"\n"),
    ("a: {? !t &k {q: 1}: x}\nb: *k\n", ".b | tag", "\"\"\n"),
    ("{? [1]: x}", "first", "[1]\n"),
    ("{? [1]: x}", "(first) | path", "[\"\"]\n"),
    ("{? [1]: x}", "[(first) | key]", "[]\n"),
    ("{? [1]: x}", "first | is_key", "true\n"),
    ("{? [1]: x}", "first | .[0]", "1\n"),
    ("{? [1]: x}", "first | .[0] | path", "[\"\",0]\n"),
    ("{? [1]: x}", "first | .[0] | is_key", "false\n"),
    ("{? [1]: x}", "first | .[0] | parent | is_key", "true\n"),
    ("{? &k [1]: x}", "first | anchor", "\"k\"\n"),
    ("{? &k [1]: x}", "first | .[0] | parent | anchor", "\"k\"\n"),
    ("{? !t [1]: x}", "first | tag", "\"!t\"\n"),
    ("{? !t [1]: x}", "first | .[0] | parent | tag", "\"!t\"\n"),
    ("{? : x}", "first", "null\n"),
    ("{? : x}", "(first) | path", "[\"\"]\n"),
    ("{? : x}", "first | is_key", "true\n"),
    ("{? : x}", "first | tag", "\"!!null\"\n"),
    ("{{q: 1}: x}", "first", "{\"q\":1}\n"),
    ("{{q: 1}: x}", "first | path", "[\"\"]\n"),
    ("{{q: 1}: x}", "first | is_key", "true\n"),
    ("{[1]: x}", "first", "[1]\n"),
    ("{[1]: x}", "first | path", "[\"\"]\n"),
    ("{[1]: x}", "first | is_key", "true\n"),
    ("[1, 2]: x\n", "first", "[1,2]\n"),
    ("[1, 2]: x\n", "first | path", "[\"\"]\n"),
    ("[1, 2]: x\n", "first | is_key", "true\n"),
    ("{q: 1}: x\n", "first", "{\"q\":1}\n"),
    ("{q: 1}: x\n", "first | path", "[\"\"]\n"),
    ("{q: 1}: x\n", "first | is_key", "true\n"),
    ("?\n  q: 1\n: x\n", "first", "{\"q\":1}\n"),
    ("?\n  q: 1\n: x\n", "first | path", "[\"\"]\n"),
    ("?\n  q: 1\n: x\n", "first | .q | path", "[\"\",\"q\"]\n"),
    ("?\n  q: 1\n: x\n", "first | is_key", "true\n"),
    ("?\n  - 1\n  - 2\n: x\n", "first", "[1,2]\n"),
    ("?\n  - 1\n  - 2\n: x\n", "first | path", "[\"\"]\n"),
    ("?\n  - 1\n  - 2\n: x\n", "first | .[0] | path", "[\"\",0]\n"),
    ("?\n  - 1\n  - 2\n: x\n", "first | is_key", "true\n"),
    // Typed / quoted / tagged / numeric / bool / null / empty keys.
    ("{1: x}", "first", "1\n"),
    ("{1: x}", "first | tag", "\"!!int\"\n"),
    ("{1: x}", "first | type", "\"!!int\"\n"),
    ("{1: x}", "first | style", "\"\"\n"),
    ("{1: x}", "first | path", "[\"1\"]\n"),
    ("{1: x}", "[first | key]", "[]\n"),
    ("{1: x}", "first | is_key", "true\n"),
    ("{1: {2: x}}", ".[1].[2] | path", "[1,2]\n"),
    ("{1: {2: x}}", ".[1].[2] | key | path", "[1,\"2\"]\n"),
    ("{1: {2: x}}", "map(first | path)", "[[1,\"2\"]]\n"),
    ("{-3: x}", "first | path", "[\"-3\"]\n"),
    ("{0x10: x}", "first", "16\n"),
    ("{0x10: x}", "first | path", "[\"0x10\"]\n"),
    ("{true: x}", "first", "true\n"),
    ("{true: x}", "first | tag", "\"!!bool\"\n"),
    ("{true: x}", "first | path", "[\"true\"]\n"),
    ("{true: x}", "first | is_key", "true\n"),
    ("{null: x}", "first", "null\n"),
    ("{null: x}", "first | tag", "\"!!null\"\n"),
    ("{null: x}", "first | path", "[\"null\"]\n"),
    ("{null: x}", "first | is_key", "true\n"),
    ("{\"a\": x}", "first", "\"a\"\n"),
    ("{\"a\": x}", "first | style", "\"double\"\n"),
    ("{\"a\": x}", "first | tag", "\"!!str\"\n"),
    ("{\"a\": x}", "first | path", "[\"a\"]\n"),
    ("{'a': x}", "first | style", "\"single\"\n"),
    ("{!mytag a: x}", "first", "\"a\"\n"),
    ("{!mytag a: x}", "first | tag", "\"!mytag\"\n"),
    ("{!mytag a: x}", "first | path", "[\"a\"]\n"),
    ("{!mytag a: x}", "first | is_key", "true\n"),
    ("{\"1\": x}", "first", "\"1\"\n"),
    ("{\"1\": x}", "first | tag", "\"!!str\"\n"),
    ("{\"1\": x}", "first | style", "\"double\"\n"),
    ("{\"1\": x}", "first | path", "[\"1\"]\n"),
    ("{\"\": 1}", "first", "\"\"\n"),
    ("{\"\": 1}", "first | path", "[\"\"]\n"),
    ("{\"\": 1}", "[first | key]", "[]\n"),
    ("{\"\": 1}", "first | is_key", "true\n"),
    // Nested mappings via map, map_values, select.
    ("m:\n  a: 1\n  b: 2\n", "map(first | path)", "[[\"m\",\"a\"]]\n"),
    ("m:\n  a: 1\n  b: 2\n", "map(first | is_key)", "[true]\n"),
    ("m:\n  a: 1\n  b: 2\n", "map([first | key])", "[[]]\n"),
    ("m:\n  a: 1\n  b: 2\n", "map(first | line)", "[2]\n"),
    ("[{a: 1}, {b: 2}]", "map(first | path)", "[[0,\"a\"],[1,\"b\"]]\n"),
    ("[{a: 1}, {b: 2}]", "map(first | is_key)", "[true,true]\n"),
    ("[{a: 1}, {b: 2}]", "map([first | key])", "[[],[]]\n"),
    ("{a: {x: 1}, b: [10, 20]}", "map_values(first | is_key)", "{\"a\":true,\"b\":false}\n"),
    ("{a: {x: 1}, b: [10, 20]}", "map_values(first | path)", "{\"a\":[\"a\",\"x\"],\"b\":[\"b\",0]}\n"),
    ("{a: {x: 1}, b: [10, 20]}", "map_values([first | key])", "{\"a\":[],\"b\":[0]}\n"),
    ("{a: {? {q: 1}: x}, b: {? [2]: y}}", "map(first)", "[{\"q\":1},[2]]\n"),
    ("{a: {? {q: 1}: x}, b: {? [2]: y}}", "map_values(first)", "{\"a\":{\"q\":1},\"b\":[2]}\n"),
    ("a: {? {q: 1}: x}\n", "map_values(first | .q)", "{\"a\":1}\n"),
    ("a: {x: 1}\nb: {y: 2}\n", "map_values(first | line)", "{\"a\":1,\"b\":2}\n"),
    ("m: {x: {? {q: 1}: 1}}\n", "map_values(map(first))", "{\"m\":[{\"q\":1}]}\n"),
    ("m: {x: {? {q: 1}: 1}}\n", "map_values(map_values(first))", "{\"m\":{\"x\":{\"q\":1}}}\n"),
    ("a: {x: 1}\nb: &m {y: 2}\nc: *m\n", "map_values(first)", "{\"a\":\"x\",\"b\":\"y\",\"c\":\"y\"}\n"),
    ("a: {? &m {y: 2}: 1}\nb: *m\n", "map_values(first)", "{\"a\":{\"y\":2},\"b\":{\"y\":2}}\n"),
    ("a: {x: 1}\nb: 2\n", "map_values(first)", "{\"a\":\"x\",\"b\":2}\n"),
    ("a: {? {q: 1}: x}\n", "map_values(first | .q | path)", "{\"a\":[\"a\",\"\",\"q\"]}\n"),
    ("[{? {q: 1}: x}, []]", "map_values(first)", "[{\"q\":1},[]]\n"),
    ("[{? {q: 1}: x}, {y: 2}]\n", "map_values(first | line)", "[1,1]\n"),
    ("[{? {q: 1}: x}, {y: 2}]\n", "map_values(first | path)", "[[0,\"\"],[1,\"y\"]]\n"),
    ("a: {x: 1}\n", "map_values((first, \"z\"))", "{\"a\":\"x\"}\n"),
    ("[{a: 1}, [1, 2], 5]", "map(select(first | is_key))", "[{\"a\":1}]\n"),
    // Update / assignment pipes with `key | is_key` (must stay positioned).
    ("a: 1\n", ".a |= (key | is_key)", "{\"a\":true}\n"),
    ("a: 1\n", "with(.a; . = (key | is_key))", "{\"a\":true}\n"),
    ("a: {x: 1}\n", "with(.a; .b = (key | is_key))", "{\"a\":{\"x\":1,\"b\":true}}\n"),
    ("a: 1\nb: 2\n", "(.a, .b) |= (key | is_key)", "{\"a\":true,\"b\":true}\n"),
    ("a: 1\nb: 2\n", ".[] |= (key | is_key)", "{\"a\":true,\"b\":true}\n"),
    ("a: 1\n", ".a |= (key | [is_key])", "{\"a\":[true]}\n"),
    ("a: 1\n", ".a |= (key | select(is_key))", "{\"a\":\"a\"}\n"),
    ("a: 1\n", ".a |= (key | is_key | is_key)", "{\"a\":false}\n"),
    ("a: 1\n", ".a |= (key | is_key | key)", "{\"a\":\"a\"}\n"),
    ("a: 1\n", ".a |= (key | key)", "{\"a\":1}\n"),
    ("a: 1\n", ".a |= (key | path)", "{\"a\":[\"a\"]}\n"),
    ("a: 1\n", ".a |= (key | . | is_key)", "{\"a\":true}\n"),
    ("a: 1\n", ".a |= (key | select(is_key) | is_key)", "{\"a\":true}\n"),
    ("a: 1\n", ".a |= (tostring | is_key)", "{\"a\":false}\n"),
    ("a: 1\n", ". |= (key | is_key)", "{\"a\":1}\n"),
    // Empty, scalar, null, sequence controls.
    ("{}", "first", ""),
    ("{}", "first | path", ""),
    ("{}", "first | is_key", ""),
    ("[]", "first", ""),
    ("[]", "first | path", ""),
    ("[]", "first | is_key", ""),
    ("5", "first | path", ""),
    ("5", "first | is_key", ""),
    ("null", "first | path", ""),
    ("null", "first | is_key", ""),
    ("[10, 20]", "first", "10\n"),
    ("[10, 20]", "first | path", "[0]\n"),
    ("[10, 20]", "first | key", "0\n"),
    ("[10, 20]", "first | is_key", "false\n"),
    ("[10, 20]", "first | select(is_key)", ""),
    ("[10, 20]", "first | line", "1\n"),
    ("[10, 20]", "first | parent", "[10,20]\n"),
    ("[10, 20]", ".[0] | key | is_key", "true\n"),
    // Alias and merge keys.
    ("base: &b\n  x: 1\nm:\n  <<: *b\n  a: 2\n", "map(first)", "[\"x\",\"<<\"]\n"),
    ("base: &b\n  x: 1\nm:\n  <<: *b\n  a: 2\n", "map(first | tag)", "[\"!!str\",\"!!merge\"]\n"),
    ("base: &b\n  x: 1\nm:\n  <<: *b\n  a: 2\n", "map(first | is_key)", "[true,true]\n"),
    ("base: &b\n  x: 1\nm:\n  <<: *b\n  a: 2\n", "map(first | path)", "[[\"base\",\"x\"],[\"m\",\"<<\"]]\n"),
    ("<<: &b {x: 1}\na: 2\n", "first", "\"<<\"\n"),
    ("<<: &b {x: 1}\na: 2\n", "first | tag", "\"!!merge\"\n"),
    ("<<: &b {x: 1}\na: 2\n", "first | path", "[\"<<\"]\n"),
    ("<<: &b {x: 1}\na: 2\n", "first | is_key", "true\n"),
    ("a: &m {p: 1, q: 2}\nb: *m\n", "map(first)", "[\"p\"]\n"),
    ("a: &m {p: 1, q: 2}\nb: *m\n", "map(first | path)", "[[\"a\",\"p\"]]\n"),
    ("a: &m {p: 1, q: 2}\nb: *m\n", "map(first | is_key)", "[true]\n"),
    ("a: &s [1, 2]\nb: *s\n", "map(first)", "[1]\n"),
    // Owned route (via eval over constructed mappings).
    ("null", "{\"a\": 1} | eval(\"first\")", "\"a\"\n"),
    ("null", "{\"a\": 1} | eval(\"(first) | path\")", "[\"a\"]\n"),
    ("null", "{\"a\": 1} | eval(\"[(first) | key]\")", "[]\n"),
    ("null", "{\"a\": 1} | eval(\"first | is_key\")", "true\n"),
    ("null", "{\"a\": 1} | eval(\"first | parent\")", "{\"a\":1}\n"),
    ("[10, 20]", "eval(\"first | path\")", "[0]\n"),
    ("{}", "eval(\"first | path\")", ""),
    // Multi-document stream.
    ("a: 1\n---\nb: 2\n", "first | path", "[\"a\"]\n[\"b\"]\n"),
    ("a: 1\n---\nb: 2\n", "first | is_key", "true\ntrue\n"),
    ("a: 1\n---\nb: 2\n", "first | document_index", "0\n1\n"),
];

#[test]
fn bare_first_mapping_key_node_json_8585() -> Result<()> {
    for (input, filter, expected) in JSON_ROWS {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

/// Default YAML output for bare `first` on scalar, quoted, tagged, anchored, and collection keys.
#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str, &str)] = &[
    ("{a: 1}", "first", "a\n"),
    ("{\"a\": x}", "first", "a\n"),
    ("{'a': x}", "first", "a\n"),
    ("{!mytag a: x}", "first", "a\n"),
    ("&ka a: 1\n", "first", "a\n"),
    ("? a # keyline\n: 1\n", "first", "a\n"),
    ("{1: x}", "first", "1\n"),
    ("<<: &b {x: 1}\na: 2\n", "first", "<<\n"),
    ("{? {q: 1}: x}", "first", "{q: 1}\n"),
    ("{? &k {q: 1}: x}", "first", "&k {q: 1}\n"),
    ("{? &k {q: 1}: x}", "first | .q | parent", "&k {q: 1}\n"),
    ("{? !t {q: 1}: x}", "first", "!t {q: 1}\n"),
    ("{? !t {q: 1}: x}", "first | .q | parent", "!t {q: 1}\n"),
    ("? {q: 1} # cmt\n: x\n", "first", "{q: 1} # cmt\n"),
    ("{? {a: &b {z: 9}, m: {<<: *b}}: x}", "first", "{a: &b {z: 9}, m: {!!merge <<: *b}}\n"),
    ("x: {? {a: &b {z: 9}, m: {<<: *b}}: 1}\n", "map(first)", "- {a: &b {z: 9}, m: {!!merge <<: *b}}\n"),
    ("{? {a: &b {z: 9}, m: {<<: *b}}: x}", "first | .m | parent", "{a: &b {z: 9}, m: {!!merge <<: *b}}\n"),
    ("{? : x}", "first", "\n"),
    ("{? [1]: x}", "first", "[1]\n"),
    ("{? &k [1]: x}", "first", "&k [1]\n"),
    ("?\n  q: 1\n: x\n", "first", "q: 1\n"),
    ("?\n  - 1\n  - 2\n: x\n", "first", "- 1\n- 2\n"),
];

#[test]
fn bare_first_mapping_key_node_yaml_8585() -> Result<()> {
    for (input, filter, expected) in YAML_ROWS {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "yaml {filter} over {input:?}"
        );
    }
    Ok(())
}

/// `--eval-all` and `-p=json` routes.
#[test]
fn bare_first_mapping_key_node_eval_all_and_json_input_8585() -> Result<()> {
    for (flags, input, filter, expected) in [
        (
            &["--eval-all", "-o=json", "-I=0"][..],
            "a: 1\n---\nb: 2\n",
            "first",
            "\"a\"\n\"b\"\n",
        ),
        (
            &["--eval-all", "-o=json", "-I=0"][..],
            "a: 1\n---\nb: 2\n",
            "first | path",
            "[\"a\"]\n[\"b\"]\n",
        ),
        (
            &["--eval-all", "-o=json", "-I=0"][..],
            "a: 1\n---\nb: 2\n",
            "first | is_key",
            "true\ntrue\n",
        ),
        (
            &["--eval-all", "-o=json", "-I=0"][..],
            "a: 1\n---\nb: 2\n",
            "[first | key]",
            "[]\n",
        ),
        (
            &["-p=json", "-o=json", "-I=0"][..],
            "{\"a\": 1}",
            "first",
            "\"a\"\n",
        ),
        (
            &["-p=json", "-o=json", "-I=0"][..],
            "{\"a\": 1}",
            "first | path",
            "[\"a\"]\n",
        ),
        (
            &["-p=json", "-o=json", "-I=0"][..],
            "{\"a\": 1}",
            "[first | key]",
            "[]\n",
        ),
        (
            &["-p=json", "-o=json", "-I=0"][..],
            "{\"a\": 1}",
            "first | is_key",
            "true\n",
        ),
        (
            &["--jq-extensions", "-o=json", "-I=0"][..],
            "{a: 1}",
            "path(is_key)",
            "",
        ),
        (
            &["--jq-extensions", "-o=json", "-I=0"][..],
            "a: {x: 1}\n",
            "map_values(first | error(\"boom\"))?",
            "",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{flags:?} {filter} over {input:?}"
        );
    }
    // Non-optional error propagation in `map_values` with `first` (mapping and sequence).
    for input in ["a: {x: 1}\n", "[{x: 1}]\n"] {
        let (_, code) = run_yq_stdin("map_values(first | error(\"boom\"))", input, &[])?;
        assert_ne!(code, 0, "error should propagate over {input:?}");
    }
    Ok(())
}

/// jq mode parity control: bare `first` in `succinctly jq` remains jq's `.[0]` (`/usr/bin/jq` 1.7.1).
#[test]
fn jq_mode_bare_first_unchanged_8585() -> Result<()> {
    let run_jq = |input: &str, filter: &str| -> Result<(String, i32)> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["jq", "-c", filter])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.as_mut().unwrap().write_all(input.as_bytes())?;
        let out = child.wait_with_output()?;
        Ok((
            String::from_utf8(out.stdout)?,
            out.status.code().unwrap_or(-1),
        ))
    };

    assert_eq!(run_jq("[10, 20]", "first")?, ("10\n".into(), 0));
    assert_eq!(run_jq("[]", "first")?, ("null\n".into(), 0));
    assert_eq!(run_jq("null", "first")?, ("null\n".into(), 0));
    assert_eq!(run_jq("{\"a\": 1}", "first")?.1, 5);
    assert_eq!(run_jq("\"x\"", "first")?.1, 5);
    Ok(())
}
