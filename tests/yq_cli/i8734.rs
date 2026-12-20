//! #8734: `key` hands on the key *node* for a collection key, an empty null key and a key under any
//! explicit tag, so its value, position and tag are the key's own. Expected values are yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

/// The issue's rows: `key` has the key node's own position.
#[rustfmt::skip]
const POSITION: &[(&str, &str, &str)] = &[
    ("[x]: 1\n", ".[] | key | [line, column]", "[1,1]\n"),
    ("? {a: 1}\n: 2\n", ".[] | key | [line, column]", "[1,3]\n"),
    ("? - s\n: 1\n", ".[] | key | [line, column]", "[1,3]\n"),
    ("? []\n: 1\n", ".[] | key | [line, column]", "[1,3]\n"),
    ("{? {q: 1}: x}\n", ".[] | key | [line, column]", "[1,4]\n"),
    ("? &k [a, b]\n: 1\n", ".[] | key | [line, column]", "[1,3]\n"),
    ("? !t [a]\n: 1\n", ".[] | key | [line, column]", "[1,3]\n"),
    ("? - a\n  - b\n: v\nb: 2\n", ".[] | key | [line, column]", "[1,3]\n[4,1]\n"),
    ("!!int 5: 1\n", ".[] | key | [line, column]", "[1,1]\n"),
    ("!t 5: 1\n", ".[] | key | [line, column]", "[1,1]\n"),
    ("!t true: 1\n", ".[] | key | [line, column]", "[1,1]\n"),
    ("!t ~: 1\n", ".[] | key | [line, column]", "[1,1]\n"),
    ("!!null x: 1\n", ".[] | key | [line, column]", "[1,1]\n"),
    ("!!binary aGk=: 1\n", ".[] | key | [line, column]", "[1,1]\n"),
    ("!!int k: 1\n", ".[] | key | [line, column]", "[1,1]\n"),
    ("?", ".[] | key | [line, column]", "[1,2]\n"),
];

/// A collection key is the collection, through a binding, a collected body and later stages.
#[rustfmt::skip]
const COLLECTION: &[(&str, &str, &str)] = &[
    ("[x]: 1\n", ".[] | key", "[\"x\"]\n"),
    ("? {a: 1}\n: 2\n", ".[] | key", "{\"a\":1}\n"),
    ("? - s\n: 1\n", ".[] | key", "[\"s\"]\n"),
    ("? []\n: 1\n", ".[] | key", "[]\n"),
    ("{? {q: 1}: x}\n", ".[] | key", "{\"q\":1}\n"),
    ("? &k [a, b]\n: 1\n", ".[] | key", "[\"a\",\"b\"]\n"),
    ("[x]: 1\n", "[.[] | key]", "[[\"x\"]]\n"),
    ("? {a: 1}\n: 2\n", "[.[] | key]", "[{\"a\":1}]\n"),
    ("? - s\n: 1\n", "[.[] | key]", "[[\"s\"]]\n"),
    ("? []\n: 1\n", "[.[] | key]", "[[]]\n"),
    ("{? {q: 1}: x}\n", "[.[] | key]", "[{\"q\":1}]\n"),
    ("? &k [a, b]\n: 1\n", "[.[] | key]", "[[\"a\",\"b\"]]\n"),
    ("[x]: 1\n", ".[] | key | tag", "\"!!seq\"\n"),
    ("? {a: 1}\n: 2\n", ".[] | key | tag", "\"!!map\"\n"),
    ("? - s\n: 1\n", ".[] | key | tag", "\"!!seq\"\n"),
    ("? []\n: 1\n", ".[] | key | tag", "\"!!seq\"\n"),
    ("{? {q: 1}: x}\n", ".[] | key | tag", "\"!!map\"\n"),
    ("? &k [a, b]\n: 1\n", ".[] | key | tag", "\"!!seq\"\n"),
    ("[x]: 1\n", ".[] | key | kind", "\"seq\"\n"),
    ("? {a: 1}\n: 2\n", ".[] | key | kind", "\"map\"\n"),
    ("? - s\n: 1\n", ".[] | key | kind", "\"seq\"\n"),
    ("? []\n: 1\n", ".[] | key | kind", "\"seq\"\n"),
    ("{? {q: 1}: x}\n", ".[] | key | kind", "\"map\"\n"),
    ("? &k [a, b]\n: 1\n", ".[] | key | kind", "\"seq\"\n"),
    ("[x]: 1\n", ".[] | key | length", "1\n"),
    ("? {a: 1}\n: 2\n", ".[] | key | length", "1\n"),
    ("? - s\n: 1\n", ".[] | key | length", "1\n"),
    ("? []\n: 1\n", ".[] | key | length", "0\n"),
    ("{? {q: 1}: x}\n", ".[] | key | length", "1\n"),
    ("? &k [a, b]\n: 1\n", ".[] | key | length", "2\n"),
    ("[x]: 1\n", ".[] | key as $v | $v", "[\"x\"]\n"),
    ("? {a: 1}\n: 2\n", ".[] | key as $v | $v", "{\"a\":1}\n"),
    ("? - s\n: 1\n", ".[] | key as $v | $v", "[\"s\"]\n"),
    ("? []\n: 1\n", ".[] | key as $v | $v", "[]\n"),
    ("{? {q: 1}: x}\n", ".[] | key as $v | $v", "{\"q\":1}\n"),
    ("? &k [a, b]\n: 1\n", ".[] | key as $v | $v", "[\"a\",\"b\"]\n"),
    ("[x]: 1\n", ".[] | {\"k\": key}", "{\"k\":[\"x\"]}\n"),
    ("? {a: 1}\n: 2\n", ".[] | {\"k\": key}", "{\"k\":{\"a\":1}}\n"),
    ("? - s\n: 1\n", ".[] | {\"k\": key}", "{\"k\":[\"s\"]}\n"),
    ("? []\n: 1\n", ".[] | {\"k\": key}", "{\"k\":[]}\n"),
    ("{? {q: 1}: x}\n", ".[] | {\"k\": key}", "{\"k\":{\"q\":1}}\n"),
    ("? &k [a, b]\n: 1\n", ".[] | {\"k\": key}", "{\"k\":[\"a\",\"b\"]}\n"),
    ("[x]: 1\n", ".[] | key as $v | $v | [line, column]", "[1,1]\n"),
    ("? {a: 1}\n: 2\n", ".[] | key as $v | $v | [line, column]", "[1,3]\n"),
    ("? - s\n: 1\n", ".[] | key as $v | $v | [line, column]", "[1,3]\n"),
    ("? [x]\n: 1\nb: 2\n", "map(key as $v | $v)", "[[\"x\"],\"b\"]\n"),
    ("? [x]\n: 1\nb: 2\n", "sort_by(key)", "{\"\":1,\"b\":2}\n"),
    ("? [x]\n: 1\nb: 2\n", ".[] | key | .[]", "\"x\"\n"),
    ("? [x]\n: 1\nb: 2\n", ".[] | parent | key", ""),
];

/// Plain YAML output keeps the key node's style, tag and anchor.
#[rustfmt::skip]
const YAML: &[(&str, &str, &str)] = &[
    ("[x]: 1\n", ".[] | key", "[x]\n"),
    ("? {a: 1}\n: 2\n", ".[] | key", "{a: 1}\n"),
    ("? - s\n: 1\n", ".[] | key", "- s\n"),
    ("? []\n: 1\n", ".[] | key", "[]\n"),
    ("{? {q: 1}: x}\n", ".[] | key", "{q: 1}\n"),
    ("? &k [a, b]\n: 1\n", ".[] | key", "&k [a, b]\n"),
    ("? !t [a]\n: 1\n", ".[] | key", "!t [a]\n"),
    ("? - a\n  - b\n: v\nb: 2\n", ".[] | key", "- a\n- b\nb\n"),
    ("!!int 5: 1\n", ".[] | key", "5\n"),
    ("!t 5: 1\n", ".[] | key", "5\n"),
    ("!t true: 1\n", ".[] | key", "true\n"),
    ("[x]: 1\n", "[.[] | key]", "- [x]\n"),
    ("? {a: 1}\n: 2\n", "[.[] | key]", "- {a: 1}\n"),
    ("? - s\n: 1\n", "[.[] | key]", "- - s\n"),
    ("? []\n: 1\n", "[.[] | key]", "- []\n"),
    ("{? {q: 1}: x}\n", "[.[] | key]", "- {q: 1}\n"),
    ("? &k [a, b]\n: 1\n", "[.[] | key]", "- &k [a, b]\n"),
    ("? !t [a]\n: 1\n", "[.[] | key]", "- !t [a]\n"),
    ("? - a\n  - b\n: v\nb: 2\n", "[.[] | key]", "- - a\n  - b\n- b\n"),
    ("!!int 5: 1\n", "[.[] | key]", "- !!int 5\n"),
    ("!t 5: 1\n", "[.[] | key]", "- !t 5\n"),
    ("!t true: 1\n", "[.[] | key]", "- !t true\n"),
    ("? - s\n: 1\n", ".[] | key as $v | $v", "- s\n"),
    ("? []\n: 1\n", ".[] | key as $v | $v", "[]\n"),
];

/// A tagged key is its node: typed as the tag or the text says, with its own tag.
#[rustfmt::skip]
const TAGGED: &[(&str, &str, &str)] = &[
    ("!!int 5: 1\n", ".[] | key", "5\n"),
    ("!t 5: 1\n", ".[] | key", "5\n"),
    ("!t true: 1\n", ".[] | key", "true\n"),
    ("!t ~: 1\n", ".[] | key", "null\n"),
    ("!!null x: 1\n", ".[] | key", "null\n"),
    ("!!binary aGk=: 1\n", ".[] | key", "\"aGk=\"\n"),
    ("!!int 5: 1\n", ".[] | key | tag", "\"!!int\"\n"),
    ("!t 5: 1\n", ".[] | key | tag", "\"!t\"\n"),
    ("!t true: 1\n", ".[] | key | tag", "\"!t\"\n"),
    ("!t ~: 1\n", ".[] | key | tag", "\"!t\"\n"),
    ("!!null x: 1\n", ".[] | key | tag", "\"!!null\"\n"),
    ("!!binary aGk=: 1\n", ".[] | key | tag", "\"!!binary\"\n"),
    ("!!int 5: 1\n", "[.[] | key]", "[5]\n"),
    ("!t 5: 1\n", "[.[] | key]", "[5]\n"),
    ("!t true: 1\n", "[.[] | key]", "[true]\n"),
    ("!!int 5: 1\n", ".[] | key as $v | $v", "5\n"),
    ("!t 5: 1\n", ".[] | key as $v | $v", "5\n"),
    ("!t true: 1\n", ".[] | key as $v | $v", "true\n"),
    ("?", ".[] | key", "null\n"),
];

/// What the node route must leave as it was: `path`, `parent` and `del` through a key, untagged
/// typed keys, and a retyped tagged key read back as a key.
#[rustfmt::skip]
const UNCHANGED: &[(&str, &str, &str)] = &[
    ("[x]: 1\n", ".[] | key | path", "[\"\"]\n"),
    ("? {a: 1}\n: 2\n", ".[] | key | path", "[\"\"]\n"),
    ("? - s\n: 1\n", ".[] | key | path", "[\"\"]\n"),
    ("[x]: 1\n", ".[] | key | parent", "{\"\":1}\n"),
    ("? {a: 1}\n: 2\n", ".[] | key | parent", "{\"\":2}\n"),
    ("? - s\n: 1\n", ".[] | key | parent", "{\"\":1}\n"),
    ("[x]: 1\n", ".[] | path", "[\"\"]\n"),
    ("? {a: 1}\n: 2\n", ".[] | path", "[\"\"]\n"),
    ("? - s\n: 1\n", ".[] | path", "[\"\"]\n"),
    ("[x]: 1\n", "del(.[] | key)", "{}\n"),
    ("? {a: 1}\n: 2\n", "del(.[] | key)", "{}\n"),
    ("? - s\n: 1\n", "del(.[] | key)", "{}\n"),
    ("1: x\n01: y\n~: z\nTrue: w\n", ".[] | key", "1\n1\nnull\ntrue\n"),
    ("1: x\n01: y\n~: z\nTrue: w\n", ".[] | key | [line, column]", "[1,1]\n[2,1]\n[3,1]\n[4,1]\n"),
    ("!!null x: 1\n", "[.[] | {\"key\": key, \"value\": .}] | from_entries", "{\"x\":1}\n"),
];

/// `has` of a collection on a mapping answers what `has("")` does, whether the collection is written,
/// or is a key handed back; on an array it is `false`.
#[rustfmt::skip]
const HAS: &[(&str, &str, &str)] = &[
    ("? [x]\n: 1\n", "[has([1]), has([\"x\"]), has({\"a\":1}), has([]), has(\"\")]", "[true,true,true,true,true]\n"),
    ("\"\": 1\n", "[has([1]), has([\"x\"]), has({\"a\":1}), has([]), has(\"\")]", "[true,true,true,true,true]\n"),
    ("? {a: 1}\n: 1\n", "[has([1]), has([\"x\"]), has({\"a\":1}), has([]), has(\"\")]", "[true,true,true,true,true]\n"),
    ("b: 2\n", "[has([1]), has([\"x\"]), has({\"a\":1}), has([]), has(\"\")]", "[false,false,false,false,false]\n"),
    ("~: 1\n", "[has([1]), has([\"x\"]), has({\"a\":1}), has([]), has(\"\")]", "[false,false,false,false,false]\n"),
    ("? [x]\n: 1\n", ". as $d | .[] | key as $k | $d | has($k)", "true\n"),
    ("? {a: 1}\n: 1\n", ". as $d | .[] | key as $k | $d | has($k)", "true\n"),
    ("{? [x] : 1}\n", ". as $d | .[] | key as $k | $d | has($k)", "true\n"),
    ("[5]\n", "[has([0]), has({})]", "[false,false]\n"),
    ("? [x]\n: 1\n", ".b = 2 | has([1])", "true\n"),
    ("m: {\"\": 1}\n", ".m | select(has([1]))", "{\"\":1}\n"),
    ("m: {a: 1}\n", ".m | select(has([1]))", ""),
];

/// A null or bool that a tag makes one is read by its text in `has` and `to_string`, however the
/// node is reached, and prints as the null or bool it is.
#[rustfmt::skip]
const TAG_FORCED: &[(&str, &str, &str)] = &[
    ("!!null x: 1\n", "(.[] | key) as $k | [has($k), ($k | to_string), $k]", "[true,\"x\",null]\n"),
    ("!!null ~: 1\n", "(.[] | key) as $k | [has($k), ($k | to_string), $k]", "[true,\"~\",null]\n"),
    ("!!bool yes: 1\n", "(.[] | key) as $k | [has($k), ($k | to_string), $k]", "[true,\"yes\",true]\n"),
    ("!!bool True: 1\n", "(.[] | key) as $k | [has($k), ($k | to_string), $k]", "[true,\"True\",true]\n"),
    ("!!bool zz: 1\n", "(.[] | key) as $k | [has($k), ($k | to_string), $k]", "[true,\"zz\",false]\n"),
    ("!t True: 1\n", "(.[] | key) as $k | [has($k), ($k | to_string), $k]", "[true,\"True\",true]\n"),
    ("!!null ~: 1\n", ".[] | key | to_string", "\"~\"\n"),
    ("!!bool True: 1\n", ".[] | key | to_string", "\"True\"\n"),
    ("!!bool True: 1\n", ".[] | [key | to_string]", "[\"True\"]\n"),
    ("!!null x: 1\n", ".[] | key | [to_string]", "[\"x\"]\n"),
    ("a: !!bool True\n", ".a | to_string", "\"True\"\n"),
    ("a: !!null\n", ".a | to_string", "\"\"\n"),
    ("a: !!bool yes\nyes: 1\n", "has(.a)", "true\n"),
    ("a: !!bool True\nl: [1, 2]\n", ".a as $k | .l | has($k)", "false\n"),
    ("a: !!null 0\nl: [1, 2]\n", ".a as $k | .l | has($k)", "false\n"),
    ("a: &x !!bool True\nb: *x\nTrue: 1\n", "has(.b)", "false\n"),
    ("a: &x !!bool True\nb: *x\n", ".b | to_string", "\"*x\"\n"),
];

fn assert_rows(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {input:?}");
    }
    Ok(())
}

#[test]
fn a_collection_or_tagged_key_has_its_own_position_8734() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], POSITION)
}

#[test]
fn a_collection_key_is_the_collection_8734() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], COLLECTION)
}

#[test]
fn a_collection_or_tagged_key_is_printed_as_its_node_8734() -> Result<()> {
    assert_rows(&[], YAML)
}

#[test]
fn a_tagged_key_is_its_typed_node_8734() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], TAGGED)
}

#[test]
fn what_key_does_not_change_8734() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], UNCHANGED)
}

#[test]
fn has_of_a_collection_answers_has_of_an_empty_key_8734() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], HAS)
}

#[test]
fn a_tag_forced_null_or_bool_is_read_by_its_text_8734() -> Result<()> {
    assert_rows(&["-o=json", "-I=0"], TAG_FORCED)
}
