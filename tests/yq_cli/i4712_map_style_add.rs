//! #4712: `tostring` and `map`/`filter` flow style, `map`/`map_values`/`sort_by`/`group_by`/
//! `unique_by` reading `line`/`column` after writes, and untouched fields/elements of `+` sums.
//! Every yq expectation was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
const JSON_IN: &[&str] = &["-p=json", "-o=json", "-I=0"];
const NULL_IN: &[&str] = &["-n", "-o=json", "-I=0"];
const JQ_EXT: &[&str] = &["--jq-extensions", "-o=json", "-I=0"];

const DOC_FLOW: &str = "x: 1\nfseq: &fs [1, 2] # lfs\nefseq: [] # lefs\nfmap: &fm {b: 1, c: 2} # lfm\nefmap: {} # lefm\nbseq:\n  - 1\nbmap:\n  b: 1\nafs: *fs\nnum: 42\nstr: \"hi\"\n";
const DOC_WRITE: &str = "x: 1\n\na:\n  b: 1\n  c: 2\nd:\n  b: 10\n  e: 20\ns1:\n  - 10\n  - 20\n  - 30\ns2:\n  - 40\nnl: null\n";
const DOC_NESTED: &str = "a:\n  - x: 1\n    y: 2\n  - x: 3\n    y: 4\nm2:\n  - [1, 2]\n  - [3, 4]\norig: &o\n  b: 1\n  c: 2\nal: *o\n";

fn check_rows(rows: &[(&str, &[&str], &str, &str)]) -> Result<()> {
    for &(doc, flags, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!(
            (code, stdout.as_str()),
            (0, expected),
            "`{filter}` ({flags:?}): {stderr:?}"
        );
    }
    Ok(())
}

/// `tostring` (`"double"` for non-strings) and `map`/`filter` keeping flow style on non-empty
/// containers, through writes, `+`, unions, bindings, and `parent`, while `jq` stays untouched.
#[test]
#[rustfmt::skip]
fn tostring_and_map_filter_style_4712() -> Result<()> {
    check_rows(&[
        (DOC_FLOW, JSON, ".num | tostring | [style, line]", "[\"double\",0]\n"),
        (DOC_FLOW, JSON, ".str | tostring | [style, line]", "[\"\",0]\n"),
        (DOC_FLOW, JSON, ".fmap | del(.b) | tostring | [style, line]", "[\"double\",0]\n"),
        ("{\"num\":42,\"s\":\"hi\"}", JSON_IN, "(.num | tostring | style), (.s | tostring | style)", "\"double\"\n\"\"\n"),
        ("", NULL_IN, "(123 | tostring | style), (\"hi\" | tostring | style)", "\"double\"\n\"\"\n"),
        (DOC_FLOW, JSON, ".fseq | map(.) | [line, column, style, anchor, line_comment, head_comment, foot_comment]", "[0,0,\"flow\",\"\",\"\",\"\",\"\"]\n"),
        (DOC_FLOW, JSON, ".fmap | map(.) | [line, column, style, anchor, line_comment]", "[0,0,\"flow\",\"\",\"\"]\n"),
        (DOC_FLOW, JSON, "(.bseq, .bmap) | map(.) | [line, style]", "[0,\"\"]\n[0,\"\"]\n"),
        (DOC_FLOW, JSON, ".fseq | map(.) | map(.) | [line, style]", "[0,\"flow\"]\n"),
        (DOC_FLOW, JSON, ".fmap | del(.b) | map(.) | [line, style]", "[0,\"flow\"]\n"),
        (DOC_FLOW, JSON, ".efmap | .b = 9 | map(.) | [line, style]", "[0,\"\"]\n"),
        (DOC_FLOW, JSON, ".fseq | map(select(false)) | .[0] = 9 | [line, style]", "[0,\"\"]\n"),
        (DOC_FLOW, JSON, "(.fseq | map(select(false))) + [3] | [line, style]", "[0,\"\"]\n"),
        (DOC_FLOW, JSON, "((.fseq | map(select(false))), (.fseq | map(.))) | . + [3] | [line, style]", "[0,\"\"]\n[0,\"flow\"]\n"),
        (DOC_FLOW, JSON, "(.efseq, .fseq) | . + [3] | [line, style]", "[3,\"\"]\n[2,\"flow\"]\n"),
        (DOC_FLOW, JSON, ".fseq | map(.) | [(sort | style), (length | style)]", "[\"flow\",\"\"]\n"),
        (DOC_FLOW, JSON, ".fseq | map(.) | . as $m | $m | [line, style]", "[0,\"flow\"]\n"),
        (DOC_FLOW, JSON, ".fseq | map(.) | .[0] | [style, (parent | style)]", "[\"\",\"flow\"]\n"),
        (DOC_FLOW, JSON, ".fseq | map(.) | [path, (key), (parent)]", "[[]]\n"),
        (DOC_FLOW, JSON, ".afs | map(.) | style", "\"\"\n"),
        (DOC_FLOW, JSON, "(.fseq, .efseq, .num) | filter(. > 1) | [line, style]", "[0,\"flow\"]\n[0,\"flow\"]\n[0,\"\"]\n"),
        ("{\"fseq\":[1,2]}", JSON_IN, ".fseq | map(.) | style", "\"\"\n"),
    ])?;
    let (stdout, code) = run_jq_stdin(".a | map(.) | style", "{\"a\":[1,2]}", &["-c"])?;
    assert_eq!((code, stdout.as_str()), (0, "\"\"\n"));
    Ok(())
}

/// `map`, `map_values`, `sort_by`, `group_by` and `unique_by` reading `line`/`column` after
/// writes, including nested/short-circuit/try shapes, `key`/`parent`, update bodies, and `map(map)`.
#[test]
#[rustfmt::skip]
fn map_and_by_key_positions_after_writes_4712() -> Result<()> {
    check_rows(&[
        (DOC_WRITE, JSON, ".a | del(.b) | map([line, column])", "[[5,6]]\n"),
        (DOC_WRITE, JSON, ".a | del(.b) | (map(line))", "[5]\n"),
        (DOC_WRITE, JSON, ".a | del(.b) | [line, map(line), map_values(line)]", "[4,[5],{\"c\":5}]\n"),
        (DOC_WRITE, JSON, ".a | del(.b) | map([key | line, key | column, parent | line])", "[[5,3,4]]\n"),
        (DOC_WRITE, JSON, ".a | .d = 9 | [map([line, column]), map_values(line)]", "[[[4,6],[5,6],[0,0]],{\"b\":4,\"c\":5,\"d\":0}]\n"),
        (DOC_WRITE, JSON, ".s1 | del(.[0]) | map([line, column])", "[[11,5],[12,5]]\n"),
        (DOC_WRITE, JSON, ".s1 | del(.[0]) | sort_by(0 - line)", "[30,20]\n"),
        (DOC_WRITE, JSON, ".s1 | del(.[0]) | [line, sort_by(0 - line), group_by(line), unique_by(line)]", "[10,[30,20],[[20],[30]],[20,30]]\n"),
        (DOC_WRITE, JSON, ".a |= (del(.b) | map(line))", "{\"x\":1,\"a\":[5],\"d\":{\"b\":10,\"e\":20},\"s1\":[10,20,30],\"s2\":[40],\"nl\":null}\n"),
        (DOC_WRITE, JSON, ".s1 |= (del(.[0]) | map(line))", "{\"x\":1,\"a\":{\"b\":1,\"c\":2},\"d\":{\"b\":10,\"e\":20},\"s1\":[11,12],\"s2\":[40],\"nl\":null}\n"),
        (DOC_NESTED, JSON, ".a | del(.[0]) | map([line, (.x | line), (.y | column)])", "[[4,4,8]]\n"),
        (DOC_NESTED, JSON, ".m2 | del(.[0][0]) | map(map(line))", "[[7],[8,8]]\n"),
        (DOC_WRITE, JSON, ".x | . = 2 | (false and (sort_by(line) == []))", "false\n"),
        (DOC_WRITE, JSON, ".x | . = 2 | (true or (sort_by(line) == []))", "true\n"),
        (DOC_WRITE, JSON, ".x | . = 2 | [1 // sort_by(line)]", "[1]\n"),
        (DOC_WRITE, JQ_EXT, ".a | del(.b) | [try map(error(\"boom\") | line) catch \"ok\"]", "[\"ok\"]\n"),
        (DOC_WRITE, JQ_EXT, ".a | del(.b) | [if false then map(error(\"boom\") | line) else line end]", "[4]\n"),
        (DOC_WRITE, JQ_EXT, ".a | del(.b) | [map(error(\"boom\") | line)?]", "[]\n"),
        ("{\"a\":{\"b\":1,\"c\":2}}", JSON_IN, ".a | del(.b) | map(line)", "[0]\n"),
    ])
}

/// Untouched fields/elements of `+` sums keep their source `line`/`column` while overwritten or
/// new literal members report `0` and sourced/multi-output/lost sums fail closed on `#9645`.
#[test]
#[rustfmt::skip]
fn untouched_members_of_add_sum_keep_positions_4712() -> Result<()> {
    check_rows(&[
        (DOC_WRITE, JSON, ".a + {\"z\": 1} | [line, column, (.b | line), (.b | column), (.c | line), (.z | line)]", "[4,3,4,6,5,0]\n"),
        (DOC_WRITE, JSON, ".a + {\"b\": 9} | [.b | line, .c | line]", "[0,5]\n"),
        (DOC_WRITE, JSON, ".a | . + {\"b\": 9} | map(line)", "[0,5]\n"),
        (DOC_WRITE, JSON, ".a | . + {\"b\": 9} | map(key | line)", "[4,5]\n"),
        (DOC_WRITE, JSON, ".a + {\"z\": 1} + {\"w\": 2} | [.b | line, .c | line, .z | line, .w | line]", "[4,5,0,0]\n"),
        (DOC_WRITE, JSON, ".a | . + {\"z\": 1} + {\"w\": 2} | [.b | line, .z | line, .w | line]", "[4,0,0]\n"),
        (DOC_WRITE, JSON, ".a | del(.b) | . + {\"z\": 1} | [.b | line, .c | line, .z | line]", "[0,5,0]\n"),
        (DOC_WRITE, JSON, "del(.x) | .a + {\"z\": 1} | [.b | line, .c | line, .z | line]", "[4,5,0]\n"),
        (DOC_WRITE, JSON, ".a + .d | .c | [line, column]", "[5,6]\n"),
        (DOC_WRITE, JSON, ".a + {\"z\": 1} | del(.[] | select(line == 0))", "{\"b\":1,\"c\":2}\n"),
        (DOC_WRITE, JSON, ".s1 + [99] | [line, column, (.[0] | line), (.[2] | line), (.[3] | line)]", "[10,3,10,12,0]\n"),
        (DOC_WRITE, JSON, ".s1 + [99] + [100] | [.[0] | line, .[3] | line, .[4] | line]", "[10,0,0]\n"),
        (DOC_WRITE, JSON, ".s1 + .s2 | [.[0] | line, .[2] | line]", "[10,12]\n"),
        (DOC_WRITE, JSON, ".nl + [99] | .[0] | line", "0\n"),
        (DOC_NESTED, JSON, ".al + {\"z\": 1} | [line, column, (.b | line), (.c | line), (.z | line)]", "[12,5,10,11,0]\n"),
        (DOC_NESTED, JSON, ".a[] | . + {\"z\": 1} | [.x | line, .y | line, .z | line]", "[2,3,0]\n[4,5,0]\n"),
        // Non-navigational or iterating left operand does not build a stale `pos_tree` from `base`
        // (intentional safe-zero fallback; yq v4.53.3 returns `[2,0]\n[4,0]\n` for `.a[] + {"z": 1}`).
        (DOC_NESTED, JSON, "(.orig | del(.b)) + {\"z\": 1} | .b | line", "0\n"),
        (DOC_NESTED, JSON, ".a[] + {\"z\": 1} | [.x | line, .z | line]", "[0,0]\n[0,0]\n"),
    ])?;
    for filter in [
        ".s1 + .s2 | del(.[] | select(line < 11))",
        ".s1 |= reverse | .s1 | . + [99] | del(.[] | select(line < 15))",
        ".a + ({\"b\": 9}, {\"c\": 8}) | del(.[] | select(line == 0))",
        "(.a + ({\"b\": 9}, {\"c\": 8})) + {\"z\": 1} | del(.[] | select(line == 0))",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC_WRITE, JSON)?;
        assert_eq!((code, stdout.as_str()), (1, ""), "{filter}: {stderr}");
        assert!(
            stderr.contains("cannot select what to write by line or column here"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
