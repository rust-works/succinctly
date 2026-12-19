//! #9222: yq's `map_values(f)` is `.[] |= f`, so a `del` of the value itself removes that value. It
//! deleted the container, or nothing. Every row was captured from yq v4.53.3.

use crate::run_yq_stdin;

const DOC: &str =
    "a: {c: 1, b: 2} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n";

fn check(args: &[&str], rows: &[(&str, &str)]) {
    for &(filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, args).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
}

/// yq's `map_values(f)` is `.[] |= f`, and an update whose body deletes its own target removes it.
#[test]
fn a_del_of_the_value_in_map_values_removes_that_value_9222() {
    #[rustfmt::skip]
    check(&[], &[
        ("map_values(del(.))", "{}\n"),
        (".a |= map_values(del(.))", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".e |= map_values(del(.))", "a: {c: 1, b: 2} # A\nd: 3\ne: [] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        ("with(.a; map_values(del(.)))", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a | map_values(del(.))", "{} # A\n"),
        (".a |= map_values(del(line))", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values(del(.) | 5)", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        ("map_values(del(.), 1)", "{}\n"),
        (".a |= map_values(select(. == 1) | del(.))", "a: {b: 2} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values(del(select(. == 1)))", "a: {b: 2} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".e |= map_values(del(select(. == 2)))", "a: {c: 1, b: 2} # A\nd: 3\ne: [1, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        ("map_values(select(. == 3) | del(.))", "a: {c: 1, b: 2} # A\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values(. as $x | del(.))", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".e[0] as $v | .a |= map_values(del(select(. == $v)))", "a: {b: 2} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        ("map_values(with(.; del(.)))", "{}\n"),
        ("map_values((del(.)) // 4)", "{}\n"),
        (".nope |= map_values(del(.))", "a: {c: 1, b: 2} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\nnope: []\n"),
        (".t.z |= map_values(del(.))", "a: {c: 1, b: 2} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values(select(. == 1) |= del(.))", "a: {b: 2} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values(with(select(. == 1); del(.)))", "a: {b: 2} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values(.. |= del(.))", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values((. | select(. == 1)) |= del(.))", "a: {b: 2} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values((. // 1) |= del(.))", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values([del(.)])", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values([., del(.)])", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values([[del(.)]])", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values([del(.)] | length)", "a: {} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values([select(. == 1) | del(.)])", "a: {b: []} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a |= map_values([.] | del(.[0]))", "a: {c: [], b: []} # A\nd: 3\ne: [1, 2, 3] # E\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
    ]);
}

/// Only a `del` that names the value itself removes it.
#[test]
fn a_del_below_the_value_in_map_values_keeps_that_value_9222() {
    #[rustfmt::skip]
    check(&["-o=json", "-I0"], &[
        (".t |= map_values(del(.q))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{}}}\n"),
        (".t |= map_values(del(.q) | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{}}\n"),
        ("map_values(map_values(del(.)))", "{\"a\":{},\"d\":3,\"e\":[],\"t\":{}}\n"),
        ("[.a] | map_values(map_values(del(.)))", "[{}]\n"),
        (".t |= map_values(.q |= del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{}}}\n"),
        (".e |= map_values([.] | del(.[0]))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[[],[],[]],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a |= map_values([1, 2] | map(del(.)))", "{\"a\":{\"c\":[1,2],\"b\":[1,2]},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        ("map_values(del(.[]))", "{\"a\":{},\"d\":3,\"e\":[],\"t\":{}}\n"),
        (".t |= map_values((., .q) |= del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{}}\n"),
        ("map_values(.. |= del(.))", "{}\n"),
        (".t |= map_values([del(.q)])", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":[1],\"y\":[{}]}}\n"),
    ]);
}

/// yq deletes a node from its parent: a value computed from the target has the target's, a new one has none.
#[test]
fn a_del_of_a_new_node_in_an_update_deletes_nothing_9222() {
    #[rustfmt::skip]
    check(&["-o=json", "-I0"], &[
        ("map_values(\"k\" | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a |= map_values(\"k\" | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (\"k\" | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ({\"w\": 1} | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        ("map_values({\"w\": .} | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (\"a\\(.)\" | length | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (1 + . | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (. + 1 | del(.))", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ([1, 2] | del(.))", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (\"k\" | [.] | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (1 as $x | $x | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (. as $x | $x | del(.))", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (. as $x | 1 | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((\"k\", .) | del(.))", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((., \"k\") | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (\"k\" // . | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (null // . | del(.))", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (null // \"k\" | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (. as $i ireduce (0; . + 1) | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (\"k\" | . = 7 | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= [\"k\" | del(.)]", "{\"a\":{\"c\":[],\"b\":[]},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((\"k\" | del(.)) // 4)", "{\"a\":{\"c\":4,\"b\":4},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (strenv(HOME) | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        ("map_values(.. | select(tag == \"!!str\") | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        ("map_values(parent | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        ("with(.a; map_values(\"k\" | del(.)))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".e | map_values([.] | map(.) | del(.))", "[1,2,3]\n"),
        (".a | map_values([1, 2] | map(. + 1) | del(.))", "{\"c\":1,\"b\":2}\n"),
        (".t | map_values({\"w\": .} | keys | del(.))", "{\"z\":1,\"y\":{\"q\":1}}\n"),
        (".a | map_values(. and true | del(.))", "{\"c\":false,\"b\":false}\n"),
        (".a | map_values(.nope // 5 | del(.))", "{\"c\":1,\"b\":2}\n"),
        (".a[] |= ((\"k\" | del(.)) as $x | .)", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a | map_values((\"k\" | del(.)) as $x | .)", "{\"c\":1,\"b\":2}\n"),
        (".a[] |= ((. | del(.)) as $x | .)", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((5 | del(line)) as $x | $x)", "{\"a\":{\"c\":5,\"b\":5},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a | map_values(. as $i ireduce ((\"k\" | del(.)); .))", "{\"c\":1,\"b\":2}\n"),
    ]);
}

/// An item is deleted from its container, which the update does not write back; a value computed from the target deletes it.
#[test]
fn a_del_of_an_item_or_a_computed_value_follows_yq_9222() {
    #[rustfmt::skip]
    check(&["-o=json", "-I0"], &[
        (".a[] |= ([4, 3] | min | del(.))", "{\"a\":{\"c\":3,\"b\":3},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a | map_values([4, 3] | max | del(.))", "{\"c\":4,\"b\":4}\n"),
        (".a[] |= ([7] | .[0] | del(.))", "{\"a\":{\"c\":7,\"b\":7},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ([7] | .[0] as $x | $x | del(.))", "{\"a\":{\"c\":7,\"b\":7},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((1, ., 2) | del(.))", "{\"a\":{\"c\":1,\"b\":1},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ([4, 3] | sort | del(.))", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (true and . | del(.))", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a | map_values(true and . | del(.))", "{}\n"),
        (".a | map_values(tag | del(.))", "{}\n"),
        (".a | map_values(. == 1 | not | del(.))", "{}\n"),
        (".a[] |= ([4, 3] | length | del(.))", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ([4, 3] | keys | length | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((.q = 1, \"k\") | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((. and true) | del(.))", "{\"a\":{},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((true and .) | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (5 | del(line))", "{\"a\":{\"c\":5,\"b\":5},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a | map_values({\"w\": 1} | del(. | tag))", "{\"c\":{\"w\":1},\"b\":{\"w\":1}}\n"),
        (".a | map_values((select(. == 1), \"k\") | del(.))", "{\"c\":1,\"b\":2}\n"),
        (".a[] |= (\"k\", (\"k\" | del(.)))", "{\"a\":{\"c\":\"k\",\"b\":\"k\"},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (\"k\" | .. | del(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ([4, 3] | .[] |= del(.))", "{\"a\":{\"c\":[],\"b\":[]},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a | map_values(\"k\" | (. |= del(.)))", "{\"c\":\"k\",\"b\":\"k\"}\n"),
        (".a[] |= ({\"w\": 1} | del(.w))", "{\"a\":{\"c\":{},\"b\":{}},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ({\"w\": 1} | del(.. | select(. == 1)))", "{\"a\":{\"c\":{},\"b\":{}},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ([4, 3] | del(.[] | select(. == 4)))", "{\"a\":{\"c\":[3],\"b\":[3]},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a | map_values({\"w\": 1} | del(., .w))", "{\"c\":1,\"b\":2}\n"),
        (".a[] |= (\"k\" | del(., .))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (\"k\" | del(line, .))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (\"k\" | del(., line))", "{\"a\":{\"c\":\"k\",\"b\":\"k\"},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((\"k\" | del(.)) + 1)", "{\"a\":{\"c\":1,\"b\":1},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= (1 + (\"k\" | del(.)))", "{\"a\":{\"c\":1,\"b\":1},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a[] |= ((5 | del(line)) + 1)", "{\"a\":{\"c\":6,\"b\":6},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".a |= map_values(explode(.))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
    ]);
}

/// A comma of writes in the body makes each of them, as in `.[] |= (f, g)` (#6854).
#[test]
fn every_write_of_a_comma_in_map_values_is_made_9222() {
    #[rustfmt::skip]
    check(&["-o=json", "-I0"], &[
        (".t |= map_values(.q = 5, .r = 6)", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":5,\"r\":6}}}\n"),
        (".t | map_values((.q = 5, .r = 6))", "{\"z\":1,\"y\":{\"q\":5,\"r\":6}}\n"),
        ("with(.t; map_values((.q = 5, .r = 6)) | .z line_comment=\"H\")", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":5,\"r\":6}}}\n"),
        ("with(.t; map_values((.q = 5, .r = 6)))", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,2,3],\"t\":{\"z\":1,\"y\":{\"q\":5,\"r\":6}}}\n"),
        (".e |= map_values(1, 2)", "{\"a\":{\"c\":1,\"b\":2},\"d\":3,\"e\":[1,1,1],\"t\":{\"z\":1,\"y\":{\"q\":1}}}\n"),
        (".t | map_values(select(tag == \"!!map\") | . as $x | .q = $x.q, .r = 1)", "{\"z\":1,\"y\":{\"q\":1,\"r\":1}}\n"),
    ]);
}

/// A metadata write in the body is a stage of the filter, as it is in `.[] |= f` (#7069).
#[test]
fn a_metadata_write_in_map_values_is_made_9222() {
    #[rustfmt::skip]
    check(&[], &[
        ("map_values(. line_comment=\"H\")", "a: {c: 1, b: 2} # H\nd: 3 # H\ne: [1, 2, 3] # H\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".a | map_values(. line_comment=\"H\")", "{c: 1, # H\n  b: 2, # H\n} # A\n"),
        (".t | map_values(.q line_comment=\"H\")", "z: 1 # z\n# hy\ny: {q: 1, # H\n} # y\n"),
        ("map_values(. style=\"double\")", "a:\n  c: 1\n  b: 2\nd: \"3\" # A\ne:\n  - 1\n  - 2\n  - 3\nt: # T\n  z: 1 # z\n  # hy\n  y: {q: 1} # y\n"),
        (".e | map_values(. = 5 | . line_comment=\"H\")", "[5, # H\n  5, # H\n  5, # H\n] # E\n"),
    ]);
}
