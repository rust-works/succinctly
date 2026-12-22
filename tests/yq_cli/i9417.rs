//! #9417: parenthesised groups and `as` bindings after a pipe step keep both live document
//! metadata (`style`, `line`, `tag`, `kind`, `anchor`, `alias`, comments) and computed or
//! missing-value positions (`key`, `path`, `parent`), without splitting between cursor and
//! owned-identity routes. Every expected output was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC_BASIC: &str = "x: {a: s, b: \"q\", c: 2020-01-01, d: !custom hi, n: 1}\nl: [1, 2]\n";

#[rustfmt::skip]
const BASIC_ROWS: &[(&str, &str)] = &[
    // Issue #9417 group 1: copy-route metadata + position together.
    (".x | (.b | [style, key])", "[\"double\",\"b\"]\n"),
    (".x | ((.b | select(style == \"\")) | key)", ""),
    // Issue #9417 group 2: key/path outside the enclosing parentheses.
    ("(.x | (.zz as $z | $z | select(style == \"double\") | [.])) | key", ""),
    ("(.x | (.zz as $z | $z | select(style == \"double\") | [.])) | path", "[]\n"),
    ("(.x | (.b as $z | $z | select(style == \"double\") | [.])) | [., key, path]", "[[\"q\"],\"b\",[\"x\",\"b\"]]\n"),
    ("(.x | (.a as $z | $z | select(style == \"double\") | [.])) | [., key, path]", "[[],[]]\n"),
    ("(.x | (.b | select(style == \"double\") | length)) | key", "\"b\"\n"),
    ("(.x | (.b | select(style == \"double\") | length)) | [key, path, style, line]", "[\"b\",[\"x\",\"b\"],\"\",0]\n"),
    ("(.x | (.b | select(style == \"\") | length)) | key", ""),
    ("(.x | (.b | select(style == \"double\") | [.])) | key", "\"b\"\n"),
    ("(.x | (.a | select(style == \"double\") | [.])) | key", ""),
    ("(.x | (.a | select(style == \"double\") | [.])) | path", "[]\n"),
    // Issue #9417 group 3a: out-of-bounds index inside an `as` source with metadata `select`.
    ("(.x, .l) | ((.[5] | select(style == \"\")) as $z | $z | parent)", "[1,2,null,null,null,null]\n"),
    ("(.x, .l) | ((.[5] | select(style == \"\")) as $z | $z | [key, path])", "[]\n[5,[\"l\",5]]\n"),
    ("(.x, .l) | ((.[5] | select(style == \"double\")) as $z | $z | parent)", ""),
    // Metadata/origin getters rebuild their output so downstream `tag`/`key` see the emitted scalar.
    (".x | (.n | tostring | style) | [., tag, key]", "[\"double\",\"!!str\",\"n\"]\n"),
    (".x | (.b | tostring | style) | [., tag, key]", "[\"\",\"!!str\",\"b\"]\n"),
    ("(\"a\" as $k | .x.c) | line | [., tag, key]", "[1,\"!!int\",\"c\"]\n"),
    ("(\"a\" as $k | .x.c) | style | [., tag, key]", "[\"\",\"!!str\",\"c\"]\n"),
    ("(\"a\" as $k | .x.c) | fi | [., tag, key]", "[0,\"!!int\",\"c\"]\n"),
    ("(\"a\" as $k | .x.c) | filename | [., tag, key]", "[\"-\",\"!!str\",\"c\"]\n"),
    ("(.x | (.c | select(tag == \"!!timestamp\") | line)) | [., tag, key]", "[1,\"!!int\",\"c\"]\n"),
    ("(.x | (.d | select(tag == \"!custom\") | length)) | [., key, path]", "[2,\"d\",[\"x\",\"d\"]]\n"),
    (".x | (.b | key | fi | key)", "\"b\"\n"),
    (".x | (.b | key | filename | key)", "\"b\"\n"),
    ("(\"a\" as $k | .x.b) | key | [(fi | key), (filename | key)]", "[\"b\",\"b\"]\n"),
    // Child metadata in `select`, alternatives, unions, and variable-copied containers.
    (".x | (select(.b | style == \"double\") | key)", "\"x\"\n"),
    (".x | (select(.b | style == \"\") | key)", ""),
    (".x | ((.zz // .b) | select(style == \"double\") | key)", "\"b\"\n"),
    (".x | ((.a, .b) | select(style == \"double\") | key)", "\"b\"\n"),
    (".x | (.b | select(style == \"double\") | (style, key))", "\"double\"\n\"b\"\n"),
    (".x as $v | $v | (.b | select(style == \"double\") | key)", "\"b\"\n"),
    (".x as $v | $v | (.b | select(style == \"\") | key)", ""),
    // Chained empty stages inside an `as` body re-emit through every empty stage before `rest`.
    (".x | (. as $v | select(false) | 1 | select(false) | 2) | path", "[]\n"),
    (".x | (. as $v | select(false) | 1 | select(false) | 2) | [., key, path]", "[2,[]]\n"),
    (".x | (. as $v | select(false) | 1 | select(false) | $v) | [style, key, path]", "[\"flow\",\"x\",[\"x\"]]\n"),
    (".x | (. as $v | select(false) | 1 | select(false)) | path", ""),
    ("(.x | (. as $v | select(false) | (1, 2))) + 10 | [., path]", "[11,[]]\n[12,[]]\n"),
];

// Issue #9417 group 3b: `as`-body empty-context re-emits keep empty collections unplaced while
// preserving bound variables' document identity.
const DOC_FLOW_MISSING: &str = "k: {a: 1}\n";

#[rustfmt::skip]
const FLOW_MISSING_ROWS: &[(&str, &str)] = &[
    ("[.k | . as $w | .b? | select(style == \"flow\") | [parent, ($w | key)] | key]", "[]\n"),
    ("[.k | . as $w | .b? | select(style == \"flow\") | [parent, ($w | key)] | path]", "[[]]\n"),
    ("[.k | . as $w | .b? | select(style == \"flow\") | [parent, ($w | key)]]", "[[]]\n"),
    (".k | . as $w | .b? | select(style == \"flow\") | $w | key", "\"k\"\n"),
    (".k | . as $w | .b? | select(style == \"flow\") | $w | [style, key, path]", "[\"flow\",\"k\",[\"k\"]]\n"),
    ("(.k | . as $w | .b? | select(style == \"flow\") | $w) | [style, key, path]", "[\"flow\",\"k\",[\"k\"]]\n"),
];

const DOC_FLOW_PRESENT: &str = "k: {b: {c: 1}}\n";

#[rustfmt::skip]
const FLOW_PRESENT_ROWS: &[(&str, &str)] = &[
    ("[.k | . as $w | .b? | select(style == \"flow\") | [parent, ($w | key)] | key]", "[\"b\"]\n"),
    (".k | . as $w | .b? | select(style == \"flow\") | [parent, ($w | key)]", "[{\"b\":{\"c\":1}},\"k\"]\n"),
];

const DOC_BLOCK_PRESENT: &str = "k:\n  b:\n    c: 1\n";

#[rustfmt::skip]
const BLOCK_PRESENT_ROWS: &[(&str, &str)] = &[
    ("[.k | . as $w | .b? | select(style == \"flow\") | [parent, ($w | key)] | key]", "[]\n"),
];

const DOC_STYLED: &str = "a:\n  b:\n    c: &anc 'q' # lc\n  l: [\"q\", \"r\"]\n";

#[rustfmt::skip]
const STYLED_ROWS: &[(&str, &str)] = &[
    (".a | (.b | (.c | select(style == \"single\") | key))", "\"c\"\n"),
    ("(.a | (.b | (.c | select(style == \"single\") | length))) | [., key, path]", "[1,\"c\",[\"a\",\"b\",\"c\"]]\n"),
    (".a | (.b | (.c | select(anchor == \"anc\" and line_comment == \"lc\") | [style, line, key]))", "[\"single\",3,\"c\"]\n"),
    (".a.l as $v | $v | (.[0] | [style, key, (key | path)])", "[\"double\",0,[]]\n"),
    (".a.l as $v | $v | (.[0] | select(style == \"double\") | key | path)", "[]\n"),
    (".a.l as $v | $v | (.[0] | select(style == \"\") | key)", ""),
    ("(.a.b, .a.l) | ((.[0] | select(style == \"double\")) as $z | $z | [., key, path, parent])", "[]\n[\"q\",0,[\"a\",\"l\",0],[\"q\",\"r\"]]\n"),
];

const DOC_ALIAS: &str = "base: &b {k: \"q\"}\nx: {r: *b, s: \"ok\"}\n";

#[rustfmt::skip]
const ALIAS_ROWS: &[(&str, &str)] = &[
    (".x | (.. | select(style == \"double\") | key)", "\"s\"\n"),
    (".x | (.. | [path, kind])", "[[\"x\"],\"map\"]\n[[\"x\",\"r\"],\"alias\"]\n[[\"x\",\"s\"],\"scalar\"]\n"),
    (".x | (... | [path, kind, is_key])", "[[\"x\"],\"map\",false]\n[[\"x\",\"r\"],\"scalar\",true]\n[[\"x\",\"r\"],\"alias\",false]\n[[\"x\",\"s\"],\"scalar\",true]\n[[\"x\",\"s\"],\"scalar\",false]\n"),
    (".x | (.r | select(alias == \"b\") | key)", "\"r\"\n"),
    (".x | (.r | (.k | select(style == \"double\") | [key, path]))", "[\"k\",[\"base\",\"k\"]]\n"),
];

const DOC_MERGE: &str = "base: &b\n  k: \"q\"\nm: &m\n  <<: *b\nx:\n  <<: *b\n  a: \"r\"\ny:\n  a: \"r\"\n  <<: *b\nalias_m: *m\ninline:\n  <<: {k: \"q\"}\n  a: 1\ns:\n  - a: 1\n  - <<: *b\n    k: \"r\"\n";

#[rustfmt::skip]
const MERGE_ROWS: &[(&str, &str)] = &[
    (".x | (.k | [style, key, path, (parent | path)])", "[\"double\",\"k\",[\"base\",\"k\"],[\"base\"]]\n"),
    (".x | (.[] | [style, key, path, (parent | path)])", "[\"double\",\"k\",[\"base\",\"k\"],[\"base\"]]\n[\"double\",\"a\",[\"x\",\"a\"],[\"x\"]]\n"),
    (".x | (.k | select(style == \"double\") | [key, path, (parent | path)])", "[\"k\",[\"base\",\"k\"],[\"base\"]]\n"),
    (".x as $v | $v | (.k | [style, key, path, (parent | path)])", "[\"double\",\"k\",[\"base\",\"k\"],[\"base\"]]\n"),
    (".alias_m as $v | $v | (.k | [style, key, path, (parent | path)])", "[\"double\",\"k\",[\"base\",\"k\"],[\"base\"]]\n"),
    // Inline `<<: {k: "q"}` keeps the mapping's own path (#6723) while keeping `k`'s style.
    (".inline | (.k | [style, key, path, (parent | path)])", "[\"double\",\"k\",[\"inline\",\"k\"],[\"inline\"]]\n"),
    (".inline | (.. | [path, kind, style])", "[[\"inline\"],\"map\",\"\"]\n[[\"inline\",\"<<\"],\"map\",\"flow\"]\n[[\"inline\",\"<<\",\"k\"],\"scalar\",\"double\"]\n[[\"inline\",\"a\"],\"scalar\",\"\"]\n"),
    (".x | (.. | [path, kind, style])", "[[\"x\"],\"map\",\"\"]\n[[\"x\",\"<<\"],\"alias\",\"\"]\n[[\"x\",\"a\"],\"scalar\",\"double\"]\n"),
    (".x | (.. | select(style == \"double\") | [key, path])", "[\"a\",[\"x\",\"a\"]]\n"),
    (".x | (... | [path, kind, is_key, style])", "[[\"x\"],\"map\",false,\"\"]\n[[\"x\",\"<<\"],\"scalar\",true,\"\"]\n[[\"x\",\"<<\"],\"alias\",false,\"\"]\n[[\"x\",\"a\"],\"scalar\",true,\"\"]\n[[\"x\",\"a\"],\"scalar\",false,\"double\"]\n"),
    (".y | (... | [path, kind, is_key, style])", "[[\"y\"],\"map\",false,\"\"]\n[[\"y\",\"a\"],\"scalar\",true,\"\"]\n[[\"y\",\"a\"],\"scalar\",false,\"double\"]\n[[\"y\",\"<<\"],\"scalar\",true,\"\"]\n[[\"y\",\"<<\"],\"alias\",false,\"\"]\n"),
    (".x as $v | $v | (.. | [path, kind, style])", "[[\"x\"],\"map\",\"\"]\n[[\"x\",\"<<\"],\"alias\",\"\"]\n[[\"x\",\"a\"],\"scalar\",\"double\"]\n"),
    (".x as $v | $v | (... | [path, kind, is_key, style])", "[[\"x\"],\"map\",false,\"\"]\n[[\"x\",\"<<\"],\"scalar\",true,\"\"]\n[[\"x\",\"<<\"],\"alias\",false,\"\"]\n[[\"x\",\"a\"],\"scalar\",true,\"\"]\n[[\"x\",\"a\"],\"scalar\",false,\"double\"]\n"),
    (".s[1:] | .[0] | (.. | [path, kind, style])", "[[\"s\",0],\"map\",\"\"]\n[[\"s\",0,\"<<\"],\"alias\",\"\"]\n[[\"s\",0,\"k\"],\"scalar\",\"double\"]\n"),
    (".s[1:] | .[0] | (1 as $k | .. | [path, kind, style])", "[[\"s\",0],\"map\",\"\"]\n[[\"s\",0,\"<<\"],\"alias\",\"\"]\n[[\"s\",0,\"k\"],\"scalar\",\"double\"]\n"),
];

const DOC_KEY_META: &str =
    "x:\n  &ka \"a\": 1\n  !kt b: 2\n  5: 3\n  c: 4 # vc\n  l: [4, 6]\nl:\n  - &kb \"k\": \"q\"\n";

#[rustfmt::skip]
const KEY_META_ROWS: &[(&str, &str)] = &[
    (".x | (... | select(is_key) | [., style, anchor, tag, kind, line, path])", "[\"a\",\"double\",\"ka\",\"!!str\",\"scalar\",2,[\"x\",\"a\"]]\n[\"b\",\"tagged\",\"\",\"!kt\",\"scalar\",3,[\"x\",\"b\"]]\n[5,\"\",\"\",\"!!int\",\"scalar\",4,[\"x\",\"5\"]]\n[\"c\",\"\",\"\",\"!!str\",\"scalar\",5,[\"x\",\"c\"]]\n[\"l\",\"\",\"\",\"!!str\",\"scalar\",6,[\"x\",\"l\"]]\n"),
    (".x | (... | select(is_key and style == \"double\") | [., anchor, path])", "[\"a\",\"ka\",[\"x\",\"a\"]]\n"),
    (".x | (.a | key | [tag, kind, style, anchor, line, path])", "[\"!!str\",\"scalar\",\"double\",\"ka\",2,[\"x\",\"a\"]]\n"),
    (".x | (.b | key | [tag, kind, style, line, path])", "[\"!kt\",\"scalar\",\"tagged\",3,[\"x\",\"b\"]]\n"),
    (".x | (.[5] | key | [., tag, kind, style, line, path])", "[5,\"!!int\",\"scalar\",\"\",4,[\"x\",\"5\"]]\n"),
    (".x as $v | $v | (.b | key | [tag, kind, style, line, path])", "[\"!kt\",\"scalar\",\"tagged\",3,[\"x\",\"b\"]]\n"),
    (".x as $v | $v | (.[5] | key | [., tag, kind, style, line, path])", "[5,\"!!int\",\"scalar\",\"\",4,[\"x\",\"5\"]]\n"),
    (".x as $v | $v | (... | select(is_key) | [., style, anchor, tag, line, path])", "[\"a\",\"double\",\"ka\",\"!!str\",2,[\"x\",\"a\"]]\n[\"b\",\"tagged\",\"\",\"!kt\",3,[\"x\",\"b\"]]\n[5,\"\",\"\",\"!!int\",4,[\"x\",\"5\"]]\n[\"c\",\"\",\"\",\"!!str\",5,[\"x\",\"c\"]]\n[\"l\",\"\",\"\",\"!!str\",6,[\"x\",\"l\"]]\n"),
    (".x as $v | $v | (.. | select(. == 6) | [path, (key | path)])", "[[\"x\",\"l\",1],[]]\n"),
    (".l as $v | $v | (.[0] | ... | select(is_key) | [., style, anchor, tag, path])", "[\"k\",\"double\",\"kb\",\"!!str\",[\"l\",0,\"k\"]]\n"),
    (".l as $v | $v | (.[0] | 1 as $k | ... | select(is_key) | [., style, anchor, tag, path])", "[\"k\",\"double\",\"kb\",\"!!str\",[\"l\",0,\"k\"]]\n"),
];

const DOC_COMPLEX_KEY: &str = "l:\n  - 1.5: \"flt\"\n    ? {p: 1}\n    : \"ck\"\n";

#[rustfmt::skip]
const COMPLEX_KEY_ROWS: &[(&str, &str)] = &[
    (".l[0:] | .[0] | (.. | [., path])", "[{\"1.5\":\"flt\",\"\":\"ck\"},[\"l\",0]]\n[\"flt\",[\"l\",0,\"1.5\"]]\n[\"ck\",[\"l\",0,\"\"]]\n"),
    (".l[0:] | .[0] | (1 as $k | .. | [., path])", "[{\"1.5\":\"flt\",\"\":\"ck\"},[\"l\",0]]\n[\"flt\",[\"l\",0,\"1.5\"]]\n[\"ck\",[\"l\",0,\"\"]]\n"),
    (".l[0:] | .[0] | (... | select(path | length == 3) | [., path, is_key])", "[1.5,[\"l\",0,\"1.5\"],true]\n[\"flt\",[\"l\",0,\"1.5\"],false]\n[{\"p\":1},[\"l\",0,\"\"],true]\n[\"ck\",[\"l\",0,\"\"],false]\n"),
    (".l[0:] | .[0] | (1 as $k | ... | select(path | length == 3) | [., path, is_key])", "[1.5,[\"l\",0,\"1.5\"],true]\n[\"flt\",[\"l\",0,\"1.5\"],false]\n[{\"p\":1},[\"l\",0,\"\"],true]\n[\"ck\",[\"l\",0,\"\"],false]\n"),
];

#[test]
fn group_after_pipe_keeps_metadata_and_position_9417() -> Result<()> {
    for (doc, rows) in [
        (DOC_BASIC, BASIC_ROWS),
        (DOC_FLOW_MISSING, FLOW_MISSING_ROWS),
        (DOC_FLOW_PRESENT, FLOW_PRESENT_ROWS),
        (DOC_BLOCK_PRESENT, BLOCK_PRESENT_ROWS),
        (DOC_STYLED, STYLED_ROWS),
        (DOC_ALIAS, ALIAS_ROWS),
        (DOC_MERGE, MERGE_ROWS),
        (DOC_KEY_META, KEY_META_ROWS),
        (DOC_COMPLEX_KEY, COMPLEX_KEY_ROWS),
    ] {
        for (filter, expected) in rows {
            let (stdout, stderr, code) =
                run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
            assert_eq!(
                (stdout.as_str(), code),
                (*expected, 0),
                "{filter}: {stderr}"
            );
        }
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".x | (1 as $k | recurse(.[]?; . != 1) | key)",
        "x: {a: 1, b: 2}\n",
        &["--jq-extensions", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), code),
        ("\"x\"\n\"b\"\n", 0),
        "recurse cond: {stderr}"
    );
    Ok(())
}
