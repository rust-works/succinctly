//! #8325: a library walk over an object with a duplicate key reads the object jq reads, where the
//! later member replaces the earlier one in the earlier one's place.
//!
//! `eval_full`'s shipped route took `..`, `to_entries`, `map`, `add`, `flatten`, `join` and the
//! pairing of `min_by` and its siblings straight off the document, so over `{"a":1,"a":2}` it
//! walked both members: `[..] | length` was `3`, where `jq::eval`, `succinctly jq` and jq 1.7.1
//! answer `2`. Every row's answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) over the
//! document on stdin, with an error as `error: <message>`; each is then asked of every library
//! entry, with the call machine on and off.
//!
//! The call machine is switched process-wide, so the one test that does it holds the whole file.

use succinctly::jq::{
    eval, eval_full, eval_lenient, parse, set_call_machine, JqSemantics, OwnedValue, QueryResult,
    YqSemantics,
};
use succinctly::json::JsonIndex;

/// The last rows spell a repeated key two ways (`"a"` and `"\u0061"`), and repeat a key in an object
/// wider than the pairwise check (#8325).
///
/// `(document, program, jq 1.7.1's outputs one per line, or "error: <message>")`.
const ROWS: &[(&str, &str, &str)] = &[
    (r#"{"a":1,"a":2}"#, r"[..] | length", r"2"),
    (r#"{"a":1,"a":2}"#, r"[..]", r#"[{"a":2},2]"#),
    (r#"{"a":1,"a":2}"#, r"[.. | numbers]", r"[2]"),
    (r#"{"a":1,"a":2}"#, r"[limit(5; ..)]", r#"[{"a":2},2]"#),
    (r#"{"a":1,"a":2}"#, r"reduce .. as $x (0; .+1)", r"2"),
    (r#"{"a":1,"a":2}"#, r"def f: .; [..] | length", r"2"),
    (
        r#"{"a":1,"a":2}"#,
        r#"def f: if type == "array" then .[0] | f else . end; [..] | length"#,
        r"2",
    ),
    (
        r#"{"a":1,"a":2}"#,
        r"to_entries",
        r#"[{"key":"a","value":2}]"#,
    ),
    (r#"{"a":1,"a":2}"#, r"map(.)", r"[2]"),
    (r#"{"a":1,"a":2}"#, r"map(type)", r#"["number"]"#),
    (r#"{"a":1,"a":2}"#, r"add", r"2"),
    (r#"{"a":1,"a":2}"#, r"flatten", r"[2]"),
    (r#"{"a":1,"a":2}"#, r#"join(",")"#, r#""2""#),
    (
        r#"{"a":1,"a":2}"#,
        r"sort_by(.)",
        r#"error: object ({"a":2}) and array ([[2]]) cannot be sorted, as they are not both arrays"#,
    ),
    (
        r#"{"a":1,"a":2}"#,
        r"min_by(.)",
        r#"error: object ({"a":2}) and array ([[2]]) cannot be iterated over"#,
    ),
    (r#"{"a":1,"a":2}"#, r"[.. | tojson]", r#"["{\"a\":2}","2"]"#),
    (r#"{"a":1,"b":3,"a":2}"#, r"[..] | length", r"3"),
    (r#"{"a":1,"b":3,"a":2}"#, r"[..]", r#"[{"a":2,"b":3},2,3]"#),
    (r#"{"a":1,"b":3,"a":2}"#, r"[.. | numbers]", r"[2,3]"),
    (
        r#"{"a":1,"b":3,"a":2}"#,
        r"[limit(5; ..)]",
        r#"[{"a":2,"b":3},2,3]"#,
    ),
    (r#"{"a":1,"b":3,"a":2}"#, r"reduce .. as $x (0; .+1)", r"3"),
    (r#"{"a":1,"b":3,"a":2}"#, r"def f: .; [..] | length", r"3"),
    (
        r#"{"a":1,"b":3,"a":2}"#,
        r#"def f: if type == "array" then .[0] | f else . end; [..] | length"#,
        r"3",
    ),
    (
        r#"{"a":1,"b":3,"a":2}"#,
        r"to_entries",
        r#"[{"key":"a","value":2},{"key":"b","value":3}]"#,
    ),
    (r#"{"a":1,"b":3,"a":2}"#, r"map(.)", r"[2,3]"),
    (
        r#"{"a":1,"b":3,"a":2}"#,
        r"map(type)",
        r#"["number","number"]"#,
    ),
    (r#"{"a":1,"b":3,"a":2}"#, r"add", r"5"),
    (r#"{"a":1,"b":3,"a":2}"#, r"flatten", r"[2,3]"),
    (r#"{"a":1,"b":3,"a":2}"#, r#"join(",")"#, r#""2,3""#),
    (
        r#"{"a":1,"b":3,"a":2}"#,
        r"sort_by(.)",
        r#"error: object ({"a":2,"b":3}) and array ([[2],[3]]) cannot be sorted, as they are not both arrays"#,
    ),
    (
        r#"{"a":1,"b":3,"a":2}"#,
        r"min_by(.)",
        r#"error: object ({"a":2,"b":3}) and array ([[2],[3]]) cannot be iterated over"#,
    ),
    (
        r#"{"a":1,"b":3,"a":2}"#,
        r"[.. | tojson]",
        r#"["{\"a\":2,\"b\":3}","2","3"]"#,
    ),
    (r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#, r"[..] | length", r"4"),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"[..]",
        r#"[{"x":{"a":{"c":2}}},{"a":{"c":2}},{"c":2},2]"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"[.. | numbers]",
        r"[2]",
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"[limit(5; ..)]",
        r#"[{"x":{"a":{"c":2}}},{"a":{"c":2}},{"c":2},2]"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"reduce .. as $x (0; .+1)",
        r"4",
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"def f: .; [..] | length",
        r"4",
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r#"def f: if type == "array" then .[0] | f else . end; [..] | length"#,
        r"4",
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"to_entries",
        r#"[{"key":"x","value":{"a":{"c":2}}}]"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"map(.)",
        r#"[{"a":{"c":2}}]"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"map(type)",
        r#"["object"]"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"add",
        r#"{"a":{"c":2}}"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"flatten",
        r#"[{"a":{"c":2}}]"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r#"join(",")"#,
        r#"error: string ("") and object ({"a":{"c":2}}) cannot be added"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"sort_by(.)",
        r#"error: object ({"x":{"a":{...) and array ([[{"a":{"c"...) cannot be sorted, as they are not both arrays"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"min_by(.)",
        r#"error: object ({"x":{"a":{...) and array ([[{"a":{"c"...) cannot be iterated over"#,
    ),
    (
        r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#,
        r"[.. | tojson]",
        r#"["{\"x\":{\"a\":{\"c\":2}}}","{\"a\":{\"c\":2}}","{\"c\":2}","2"]"#,
    ),
    (r#"[{"a":1,"a":2},{"b":1,"b":2}]"#, r"[..] | length", r"5"),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"[..]",
        r#"[[{"a":2},{"b":2}],{"a":2},2,{"b":2},2]"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"[.. | numbers]",
        r"[2,2]",
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"[limit(5; ..)]",
        r#"[[{"a":2},{"b":2}],{"a":2},2,{"b":2},2]"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"reduce .. as $x (0; .+1)",
        r"5",
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"def f: .; [..] | length",
        r"5",
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r#"def f: if type == "array" then .[0] | f else . end; [..] | length"#,
        r"5",
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"to_entries",
        r#"[{"key":0,"value":{"a":2}},{"key":1,"value":{"b":2}}]"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"map(.)",
        r#"[{"a":2},{"b":2}]"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"map(type)",
        r#"["object","object"]"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"add",
        r#"{"a":2,"b":2}"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"flatten",
        r#"[{"a":2},{"b":2}]"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r#"join(",")"#,
        r#"error: string ("") and object ({"a":2}) cannot be added"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"sort_by(.)",
        r#"[{"a":2},{"b":2}]"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"min_by(.)",
        r#"{"a":2}"#,
    ),
    (
        r#"[{"a":1,"a":2},{"b":1,"b":2}]"#,
        r"[.. | tojson]",
        r#"["[{\"a\":2},{\"b\":2}]","{\"a\":2}","2","{\"b\":2}","2"]"#,
    ),
    (r#"{"a":[1],"a":[2,3]}"#, r"[..] | length", r"4"),
    (
        r#"{"a":[1],"a":[2,3]}"#,
        r"[..]",
        r#"[{"a":[2,3]},[2,3],2,3]"#,
    ),
    (r#"{"a":[1],"a":[2,3]}"#, r"[.. | numbers]", r"[2,3]"),
    (
        r#"{"a":[1],"a":[2,3]}"#,
        r"[limit(5; ..)]",
        r#"[{"a":[2,3]},[2,3],2,3]"#,
    ),
    (r#"{"a":[1],"a":[2,3]}"#, r"reduce .. as $x (0; .+1)", r"4"),
    (r#"{"a":[1],"a":[2,3]}"#, r"def f: .; [..] | length", r"4"),
    (
        r#"{"a":[1],"a":[2,3]}"#,
        r#"def f: if type == "array" then .[0] | f else . end; [..] | length"#,
        r"4",
    ),
    (
        r#"{"a":[1],"a":[2,3]}"#,
        r"to_entries",
        r#"[{"key":"a","value":[2,3]}]"#,
    ),
    (r#"{"a":[1],"a":[2,3]}"#, r"map(.)", r"[[2,3]]"),
    (r#"{"a":[1],"a":[2,3]}"#, r"map(type)", r#"["array"]"#),
    (r#"{"a":[1],"a":[2,3]}"#, r"add", r"[2,3]"),
    (r#"{"a":[1],"a":[2,3]}"#, r"flatten", r"[2,3]"),
    (
        r#"{"a":[1],"a":[2,3]}"#,
        r#"join(",")"#,
        r#"error: string ("") and array ([2,3]) cannot be added"#,
    ),
    (
        r#"{"a":[1],"a":[2,3]}"#,
        r"sort_by(.)",
        r#"error: object ({"a":[2,3]}) and array ([[[2,3]]]) cannot be sorted, as they are not both arrays"#,
    ),
    (
        r#"{"a":[1],"a":[2,3]}"#,
        r"min_by(.)",
        r#"error: object ({"a":[2,3]}) and array ([[[2,3]]]) cannot be iterated over"#,
    ),
    (
        r#"{"a":[1],"a":[2,3]}"#,
        r"[.. | tojson]",
        r#"["{\"a\":[2,3]}","[2,3]","2","3"]"#,
    ),
    (r#"{"a":1,"\u0061":2}"#, r"[..] | length", r"2"),
    (r#"{"a":1,"\u0061":2}"#, r"[.[]]", r"[2]"),
    (r#"{"a":1,"\u0061":2}"#, r"map(.)", r"[2]"),
    (r#"{"a":1,"\u0061":2}"#, r"to_entries | length", r"1"),
    (r#"{"a":1,"b":3,"\u0061":2}"#, r"[..] | length", r"3"),
    (r#"{"a":1,"b":3,"\u0061":2}"#, r"[.[]]", r"[2,3]"),
    (r#"{"a":1,"b":3,"\u0061":2}"#, r"map(.)", r"[2,3]"),
    (r#"{"a":1,"b":3,"\u0061":2}"#, r"to_entries | length", r"2"),
    (r#"{"é":1,"\u00e9":2}"#, r"[..] | length", r"2"),
    (r#"{"é":1,"\u00e9":2}"#, r"[.[]]", r"[2]"),
    (r#"{"é":1,"\u00e9":2}"#, r"map(.)", r"[2]"),
    (r#"{"é":1,"\u00e9":2}"#, r"to_entries | length", r"1"),
    (r#"{"a":1,"\u0062":2}"#, r"[..] | length", r"3"),
    (r#"{"a":1,"\u0062":2}"#, r"[.[]]", r"[1,2]"),
    (r#"{"a":1,"\u0062":2}"#, r"map(.)", r"[1,2]"),
    (r#"{"a":1,"\u0062":2}"#, r"to_entries | length", r"2"),
    (r#"{"a":1}"#, r"[..] | length", r"2"),
    (r#"{"a":1}"#, r"[.[]]", r"[1]"),
    (r#"{"a":1}"#, r"map(.)", r"[1]"),
    (r#"{"a":1}"#, r"to_entries | length", r"1"),
    (r"{}", r"[..] | length", r"1"),
    (r"{}", r"[.[]]", r"[]"),
    (r"{}", r"map(.)", r"[]"),
    (r"{}", r"to_entries | length", r"0"),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k5":99}"#,
        r"[..] | length",
        r"21",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k5":99}"#,
        r"[.[]]",
        r"[0,1,2,3,4,99,6,7,8,9,10,11,12,13,14,15,16,17,18,19]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k5":99}"#,
        r"map(.)",
        r"[0,1,2,3,4,99,6,7,8,9,10,11,12,13,14,15,16,17,18,19]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k5":99}"#,
        r"to_entries | length",
        r"20",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"\u006b5":99}"#,
        r"[..] | length",
        r"21",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"\u006b5":99}"#,
        r"[.[]]",
        r"[0,1,2,3,4,99,6,7,8,9,10,11,12,13,14,15,16,17,18,19]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"\u006b5":99}"#,
        r"map(.)",
        r"[0,1,2,3,4,99,6,7,8,9,10,11,12,13,14,15,16,17,18,19]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"\u006b5":99}"#,
        r"to_entries | length",
        r"20",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19}"#,
        r"[..] | length",
        r"21",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19}"#,
        r"[.[]]",
        r"[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19}"#,
        r"map(.)",
        r"[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19}"#,
        r"to_entries | length",
        r"20",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k16":7}"#,
        r"[..] | length",
        r"18",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k16":7}"#,
        r"[.[]]",
        r"[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,7]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k16":7}"#,
        r"map(.)",
        r"[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,7]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k16":7}"#,
        r"to_entries | length",
        r"17",
    ),
    // #8338: backward key-span derivation edge cases (escaped quotes, trailing backslashes,
    // empty keys, whitespace around `:`, colons/commas inside keys, non-ASCII/escaped keys after
    // an ASCII prefix, shadowed containers/type-incompatible values, and 16/17-key boundaries).
    (r#"{"a\"b":1,"a\"b":2}"#, r"[..] | length", r"2"),
    (r#"{"a\"b":1,"a\"b":2}"#, r"[.[]]", r"[2]"),
    (r#"{"a\"b":1,"a\"b":2}"#, r"map(.)", r"[2]"),
    (r#"{"a\"b":1,"b":2}"#, r"[..] | length", r"3"),
    (r#"{"a\"b":1,"b":2}"#, r"[.[]]", r"[1,2]"),
    (r#"{"a\\b":1,"a\\b":2}"#, r"[..] | length", r"2"),
    (r#"{"a\\b":1,"a\\b":2}"#, r"map(.)", r"[2]"),
    (r#"{"a\\":1,"a\\":2}"#, r"[..] | length", r"2"),
    (r#"{"a\\":1,"a\\":2}"#, r"map(.)", r"[2]"),
    (r#"{"a\\\"b":1,"a\\\"b":2}"#, r"[..] | length", r"2"),
    (r#"{"a\\\"b":1,"b":2}"#, r"[..] | length", r"3"),
    (r#"{"a\\\"b":1,"b":2}"#, r"map(.)", r"[1,2]"),
    (r#"{"":1,"":2}"#, r"[..] | length", r"2"),
    (r#"{"":1,"":2}"#, r"map(.)", r"[2]"),
    (r#"{"":1,"a":2}"#, r"[..] | length", r"3"),
    (r#"{"":1,"a":2}"#, r"map(.)", r"[1,2]"),
    (r#"{"a":1,"":2,"":3}"#, r"[..] | length", r"3"),
    (r#"{"a":1,"":2,"":3}"#, r"map(.)", r"[1,3]"),
    (
        "{\t\"a\" \r\n : \t 1 , \n \"a\" : 2 }",
        r"[..] | length",
        r"2",
    ),
    ("{\t\"a\" \r\n : \t 1 , \n \"a\" : 2 }", r"map(.)", r"[2]"),
    (
        "{\t\"a\" \r\n : \t 1 , \n \"b\" : 2 }",
        r"[..] | length",
        r"3",
    ),
    ("{\t\"a\" \r\n : \t 1 , \n \"b\" : 2 }", r"map(.)", r"[1,2]"),
    (r#"{"a:b":1,"a:b":2}"#, r"[..] | length", r"2"),
    (r#"{"a,b":1,"b":2}"#, r"[..] | length", r"3"),
    (r#"{"a":1,"b":2,"\u0063":3}"#, r"[..] | length", r"4"),
    (r#"{"a":1,"b":2,"\u0063":3}"#, r"map(.)", r"[1,2,3]"),
    (r#"{"a":1,"b":2,"\u0061":3}"#, r"[..] | length", r"3"),
    (r#"{"a":1,"b":2,"\u0061":3}"#, r"map(.)", r"[3,2]"),
    (r#"{"a":1,"b":2,"é":3}"#, r"[..] | length", r"4"),
    (r#"{"a":1,"b":2,"é":3}"#, r"map(.)", r"[1,2,3]"),
    (r#"{"a":1,"b":2,"\u00e9":3,"é":4}"#, r"[..] | length", r"4"),
    (r#"{"a":1,"b":2,"\u00e9":3,"é":4}"#, r"map(.)", r"[1,2,4]"),
    (
        r#"{"a":{"x":1,"y":2},"b":3,"a":4}"#,
        r"[..]",
        r#"[{"a":4,"b":3},4,3]"#,
    ),
    (
        r#"{"a":{"x":1,"y":2},"b":3,"a":4}"#,
        r"[.. | numbers]",
        r"[4,3]",
    ),
    (r#"{"a":"bad","a":1}"#, r"map(. + 1)", r"[2]"),
    (r#"{"a":"bad","a":1}"#, r"add", r"1"),
    (r#"{"a":[1,2],"b":[3],"a":[4]}"#, r"flatten", r"[4,3]"),
    (r#"{"a":[1],"b":2,"a":3}"#, r#"join(",")"#, r#""3,2""#),
    (
        r#"{"a":{"key":"x","value":1},"b":{"key":"y","value":2},"a":{"key":"x","value":9}}"#,
        r"from_entries",
        r#"{"x":9,"y":2}"#,
    ),
    (
        r#"{"a":{"key":"x","value":1},"b":{"key":"y","value":2}}"#,
        r"from_entries",
        r#"{"x":1,"y":2}"#,
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15}"#,
        r"[..] | length",
        r"17",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15}"#,
        r"map(.)",
        r"[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k0":99}"#,
        r"[..] | length",
        r"16",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k0":99}"#,
        r"map(.)",
        r"[99,1,2,3,4,5,6,7,8,9,10,11,12,13,14]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16}"#,
        r"[..] | length",
        r"18",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16}"#,
        r"map(.)",
        r"[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k0":99}"#,
        r"[..] | length",
        r"17",
    ),
    (
        r#"{"k0":0,"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k0":99}"#,
        r"map(.)",
        r"[99,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]",
    ),
    // #8338: container member followed by distinct, wide, escaped, and duplicate siblings.
    (r#"{"a":[1,2],"b":3,"c":4}"#, r"[..] | length", r"6"),
    (r#"{"a":1,"b":[2,3]}"#, r"[..] | length", r"5"),
    (r#"{"a":[1,2],"\u0062":3}"#, r"[..] | length", r"5"),
    (r#"{"a":[1,2],"\u0061":3}"#, r"[..] | length", r"2"),
    (
        r#"{"a":[1,2],"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16}"#,
        r"[..] | length",
        r"20",
    ),
    (
        r#"{"a":[1,2],"k1":1,"k2":2,"k3":3,"k4":4,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"a":99}"#,
        r"[..] | length",
        r"17",
    ),
];

/// The outputs of `result` one per line, or `error: <message>`.
fn render(result: QueryResult<'_, Vec<u64>>) -> String {
    match result {
        QueryResult::Error(e) => format!("error: {}", e.message),
        other => other
            .collect_owned::<JqSemantics>()
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[test]
fn every_entry_walks_the_object_jq_reads_8325() {
    for machine in [true, false] {
        set_call_machine(machine);
        for &(doc, program, want) in ROWS {
            let json = doc.as_bytes();
            let index = JsonIndex::build(json);
            let expr = parse(program).expect("parses");
            let full = render(eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json)));
            let generic = render(eval::<Vec<u64>, JqSemantics>(&expr, index.root(json)));
            assert_eq!(
                full, want,
                "eval_full (machine {machine}): {program} over {doc}"
            );
            assert_eq!(
                generic, want,
                "eval (machine {machine}): {program} over {doc}"
            );
        }
    }
    set_call_machine(true);
}

/// `eval_lenient` carries only nodes of the document, so it is asked what it can answer there:
/// the nodes `..` reaches, which are the same ones jq's `..` outputs.
#[test]
fn eval_lenient_reaches_the_same_nodes_8325() {
    for (doc, want) in [
        (r#"{"a":1,"a":2}"#, 2),
        (r#"{"a":1,"b":3,"a":2}"#, 3),
        (r#"{"x":{"a":1,"a":{"c":1,"c":2}}}"#, 4),
        (r#"[{"a":1,"a":2},{"b":1,"b":2}]"#, 5),
    ] {
        let json = doc.as_bytes();
        let index = JsonIndex::build(json);
        let expr = parse("..").expect("parses");
        let got = eval_lenient::<Vec<u64>, JqSemantics>(&expr, index.root(json));
        assert_eq!(got.len(), want, "`..` over {doc}");
    }
}

/// yq mode iterates the same object, a repeated key once, where its `to_entries` and `keys` list
/// every occurrence. The answers were captured from Homebrew `yq` v4.53.3
/// (`yq -p json -o json -I0`) over the document on stdin.
#[test]
fn yq_mode_iterates_the_object_yq_reads_8325() {
    const YQ_ROWS: &[(&str, &str, &str)] = &[
        (r#"{"a":1,"a":2}"#, "[.[]]", "[2]"),
        (r#"{"a":1,"a":2}"#, "[..] | length", "2"),
        (r#"{"a":1,"a":2}"#, "map(.)", "[2]"),
        (r#"{"a":1,"a":2}"#, "to_entries | length", "2"),
        (r#"{"a":1,"b":3,"a":2}"#, "[.[]]", "[2,3]"),
        (r#"{"a":1,"b":3,"a":2}"#, "[..] | length", "3"),
        (r#"{"a":1,"b":3,"a":2}"#, "map(.)", "[2,3]"),
        (r#"{"a":1,"b":3,"a":2}"#, "to_entries | length", "3"),
        (r#"{"a":1,"a":5,"b":3}"#, "min", "3"),
        (r#"{"a":1,"a":5,"b":3}"#, "max", "5"),
    ];
    for &(doc, program, want) in YQ_ROWS {
        let json = doc.as_bytes();
        let index = JsonIndex::build(json);
        let expr = parse(program).expect("parses");
        let got = match eval_full::<Vec<u64>, YqSemantics>(&expr, index.root(json)) {
            QueryResult::Error(e) => format!("error: {}", e.message),
            other => other
                .collect_owned::<YqSemantics>()
                .iter()
                .map(OwnedValue::to_json)
                .collect::<Vec<_>>()
                .join("\n"),
        };
        assert_eq!(got, want, "yq eval_full: {program} over {doc}");
    }
}

/// #8338: malformed object text must never panic in `key_span_before_value`, and malformed
/// keys/delimiters must fall through to `effective_value_cursors_checked` and raise an error.
#[test]
fn malformed_objects_error_without_panicking_8338() {
    let malformed_errors = [
        r#"{"a":1, 2:3}"#,
        r#"{"a":1 : "b":2}"#,
        r#"{"a":1, "a" "b":2}"#,
        r#"{,"a":1,"b":2}"#,
        r#"{"a":1, foo"b":2}"#,
        r#"{{"x":1}:2,"b":3}"#,
        r#"{"a":1,"a":2,"c"}"#,
    ];
    for doc in malformed_errors {
        let json = doc.as_bytes();
        let index = JsonIndex::build(json);
        for program in ["[..] | length", "map(.)", "add", "flatten", r#"join(",")"#] {
            let expr = parse(program).expect("parses");
            let full = eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json));
            assert!(
                matches!(full, QueryResult::Error(_)),
                "expected error from eval_full for {program} on {doc}, got {full:?}"
            );
        }
    }
    // Truncated / unpaired single-field objects never panic.
    for doc in [r#"{"a"}"#, r#"{"a":1,"b"}"#, r#"{"a":1"#, r#"{""#] {
        let json = doc.as_bytes();
        let index = JsonIndex::build(json);
        for program in ["[..] | length", "map(.)"] {
            let expr = parse(program).expect("parses");
            let _ = eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json));
        }
    }
}

/// #8338: nested duplicate-key objects whose earlier sibling is a container must verify sibling
/// keys before descending, staying O(depth) rather than O(2^depth) on re-walks.
#[test]
fn nested_duplicate_keys_after_container_stay_linear_8338() {
    let depth = 40usize;
    for dup_key in [r#""a""#, r#""\u0061""#] {
        let mut doc = String::from("0");
        for _ in 0..depth {
            doc = format!(r#"{{"a":1,"b":{doc},{dup_key}:2}}"#);
        }
        let json = doc.as_bytes();
        let index = JsonIndex::build(json);
        for (program, want) in [
            ("[..] | length", (2 * depth + 1).to_string()),
            ("[.. | numbers] | length", (depth + 1).to_string()),
        ] {
            let expr = parse(program).expect("parses");
            let full = eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json));
            assert_eq!(
                render(full),
                want,
                "eval_full linearity for {program} with dup_key={dup_key}"
            );
        }
    }
}
