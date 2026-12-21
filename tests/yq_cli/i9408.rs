//! #9408: yq computes arithmetic on a copy of its left operand, so arithmetic on `key` is still the
//! key node of its entry: `path` ends in the computed value, `parent` climbs to the container, and it
//! has no `key` of its own. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "s: [4, 6]\nm: {a: 1, b: {c: 2}}\ni: {7: x, true: y, 1.50: z}\nl: [[1, 2], [3]]\nq: {r: &x [[5]], t: *x}\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (".s[1] | key + 0 | path", "[\"s\",\"1\"]\n"),
    // A list index that is not there has no place; a mapping key that is not there keeps one.
    (".s[5] | key + 0 | path", "[]\n"),
    (".zz[0] | key + 0 | path", "[]\n"),
    (".s[5][0] | key + 0 | path", "[]\n"),
    (".s[2] | key + 0 | path", "[]\n"),
    (".s[5] | key + 1 | . == 6 | key", ""),
    (".s[-1] | key + 0 | path", "[\"s\",\"1\"]\n"),
    (".zz | key + 0 | path", "[\"zz0\"]\n"),
    (".m.zz | key + \"y\" | path", "[\"m\",\"zzy\"]\n"),
    (".s[1] | key - 1 | path", "[\"s\",\"0\"]\n"),
    (".s[1] | key / 4 | path", "[\"s\",\"0.25\"]\n"),
    (".s[1] | key + 0 | parent", "[4,6]\n"),
    (".s[] | [key + 10 | path]", "[[\"s\",\"10\"]]\n[[\"s\",\"11\"]]\n"),
    ("[.s[] | key + 10 | parent] | length", "2\n"),
    (".m.a | key + \"z\" | path", "[\"m\",\"az\"]\n"),
    (".m.a | key + \"z\" | parent", "{\"a\":1,\"b\":{\"c\":2}}\n"),
    (".m.b.c | key + \"x\" | parent | key", "\"b\"\n"),
    (".m.a | (key + \"z\") + \"y\" | [path, .]", "[[\"m\",\"azy\"],\"azy\"]\n"),
    (".m.a | key | . + \"q\" | . + \"r\" | [path, .]", "[[\"m\",\"aqr\"],\"aqr\"]\n"),
    (".m.a | key + \"z\" | key", ""),
    (".m.a | key + \"z\" | . == \"az\" | key", "\"az\"\n"),
    (".m.a | key + \"z\" | length | [path, key, parent]", "[[\"m\",\"az\"],\"az\",{\"a\":1,\"b\":{\"c\":2}}]\n"),
    (".m.a | key + \"z\" | . == \"az\" | parent | [key, line]", "[\"m\",2]\n"),
    (".m.a | key + \"z\" | length | . + 1 | [path, key]", "[[\"m\",\"az\"],\"az\"]\n"),
    (".m.a | (key + \"z\") as $x | $x | length | [path, key]", "[[\"m\",\"az\"],\"az\"]\n"),
    (".s[1] | key + 1 | tostring | [path, key]", "[[\"s\",2],2]\n"),
    (".i[\"7\"] | key + 1 | length | [path, key]", "[[\"i\",8],8]\n"),
    (".s | map(key + 1 | length | key)", "[1,2]\n"),
    (".s[1] | key | . + 0 | key", ""),
    (".s | map(key + 1 | path)", "[[\"s\",\"1\"],[\"s\",\"2\"]]\n"),
    (".m | map(key + \"z\" | path)", "[[\"m\",\"az\"],[\"m\",\"bz\"]]\n"),
    ("{\"a\": 1} | .a | key + \"z\" | path", "[\"az\"]\n"),
    (".m | to_entries | .[1] | .key | key + \"z\" | path", "[\"m\",1,\"keyz\"]\n"),
    (".m * {\"z\": 3} | .z | key + \"y\" | path", "[\"m\",\"zy\"]\n"),
    (".m.a | (key + \"z\") as $x | [$x | path, ($x | key)]", "[[\"m\",\"az\"]]\n"),
    (".m.a | select((key + \"z\" | path | .[-1]) == \"az\")", "1\n"),
    (".m.a | tostring | (key + \"x\") | path", "[\"m\",\"ax\"]\n"),
    (".s[1] | key | path", "[\"s\",\"1\"]\n"),
    ("[.s | (.[0] | (key, 0)) as $v | ($v | path)]", "[[\"s\",\"0\"],[]]\n"),
    (".s[1] | key // 3 | path", "[\"s\",\"1\"]\n"),
    (".i[] | key | path", "[\"i\",\"7\"]\n[\"i\",\"true\"]\n[\"i\",\"1.50\"]\n"),
    ("{\"a\": 1} | .a | key + \"z\" | parent", "{\"a\":1}\n"),
    ("{\"a\": 1} | map(key + \"z\" | path)", "[[\"az\"]]\n"),
    ("{\"a\": .m} | .a.a | key + \"z\" | path", "[\"a\",\"az\"]\n"),
    ("{\"z\": {\"a\": 1}} | .z | map(key + \"q\" | path)", "[[\"z\",\"aq\"]]\n"),
    (".m | with_entries(.value = 2) | .a | key + \"x\" | path", "[\"ax\"]\n"),
    (".s | del(.[0]) | map(key + 1 | path)", "[[\"s\",\"1\"]]\n"),
    (".l | del(.[0][0]) | map(map(key + 1 | path))", "[[[\"l\",0,\"1\"]],[[\"l\",1,\"1\"]]]\n"),
    (".l | map(map(key + 1 | path))", "[[[\"l\",0,\"1\"],[\"l\",0,\"2\"]],[[\"l\",1,\"1\"]]]\n"),
    (".l[] | map(key + 1 | path)", "[[\"l\",0,\"1\"],[\"l\",0,\"2\"]]\n[[\"l\",1,\"1\"]]\n"),
    (".q.t | map(map(key + 1 | path))", "[[[\"q\",\"r\",0,\"1\"]]]\n"),
    (".s | map(tostring | key + 1 | path)", "[[\"s\",\"1\"],[\"s\",\"2\"]]\n"),
    (".s | map(. + 1 | key + 1 | path)", "[[\"s\",\"1\"],[\"s\",\"2\"]]\n"),
    (".s | map(select(. > 4) | key + 1 | path)", "[[\"s\",\"2\"]]\n"),
    (".s | map((key + 1) as $k | $k | path)", "[[\"s\",\"1\"],[\"s\",\"2\"]]\n"),
    (".s | map(key - 1 | parent)", "[[4,6],[4,6]]\n"),
    (".s | map_values(key + 1 | path)", "[[\"s\",\"1\"],[\"s\",\"2\"]]\n"),
];

/// Answers that the key node's position leaves as they were.
#[rustfmt::skip]
const KEPT: &[(&str, &str)] = &[
    (".s[1] | . + 0 | path", "[\"s\",1]\n"),
    (".s[1] | 0 + key | path", "[]\n"),
    (".s[1] | key + 0 | tostring | [path, key]", "[[\"s\",1],1]\n"),
    (".s[1] | key | length | [path, key]", "[[\"s\",1],1]\n"),
    (".m.a | (key == \"a\") | [path, key]", "[[\"m\",\"a\"],\"a\"]\n"),
    (".m | to_entries | .[0] | key + 1 | path", "[]\n"),
    (".s | map(key + 1) | path", "[]\n"),
    (".s | map(.) | map(key + 1 | path)", "[[],[]]\n"),
    ("[.s[]] | map(key + 1 | path)", "[[],[]]\n"),
    (".s | map(.) | .[1] | key + 1 | path", "[]\n"),
    (".m | to_entries | map(key + 1 | path)", "[[],[]]\n"),
    ("{\"a\": .s} | .a | map(key + 1 | path)", "[[],[]]\n"),
    (".s | sort | .[1] | key + 1 | path", "[]\n"),
    (".s[0:2] | .[1] | key + 1 | path", "[]\n"),
    (".i[] | path", "[\"i\",7]\n[\"i\",\"true\"]\n[\"i\",\"1.50\"]\n"),
    (".s | sort | map(key + 1 | path)", "[[],[]]\n"),
    (".s | reverse | map(key + 1 | path)", "[[],[]]\n"),
    (".s | pick([0]) | map(key + 1 | path)", "[[]]\n"),
    (".s | omit([0]) | map(key + 1 | path)", "[[]]\n"),
    (".s[0:2] | map(key + 1 | path)", "[[],[]]\n"),
    (".s | . + [3] | map(key + 1 | path)", "[[],[],[]]\n"),
    (".l | flatten | map(key + 1 | path)", "[[],[],[]]\n"),
    (".l | map(reverse | map(key + 1 | path))", "[[[],[]],[[]]]\n"),
    (".l | map(.[0:1] | map(key + 1 | path))", "[[[]],[[]]]\n"),
    (".l | .[0] = [7, 8] | .[0] | map(key + 1 | path)", "[[],[]]\n"),
    ("[.s] | .[0] | map(key + 1 | path)", "[[],[]]\n"),
    ("{\"a\": .s} | .a | map(key + 1 | path)", "[[],[]]\n"),
    (".s | to_entries | map(key + 1 | path)", "[[],[]]\n"),
];

/// `(filter, yq's answer, this tool's)`: a list read through a variable, whose keys keep their
/// place here (#9467). Both answers are pinned, so a fix shows.
#[rustfmt::skip]
const THROUGH_A_VARIABLE: &[(&str, &str, &str)] = &[
    (".s as $x | $x | map(key + 1 | path)", "[[],[]]\n", "[[\"s\",\"1\"],[\"s\",\"2\"]]\n"),
    (".s as $x | $x[1] | key + 1 | path", "[]\n", "[\"s\",\"2\"]\n"),
];

/// The copy also keeps the key node's line, column, style and comments, and takes the tag of the
/// computed value.
const COMMENTED: &str = "a:\n  - v0\n  - v1\nm:\n  # hd\n  \"k1\": 1 # lc\n  ? k2\n  : 2\n  7: x\n";

#[rustfmt::skip]
const METADATA: &[(&str, &str)] = &[
    (".m.k1 | key + \"z\" | line", "6\n"),
    (".m.k1 | key + \"z\" | [line, column, style, tag, head_comment, path]", "[6,3,\"double\",\"!!str\",\"hd\",[\"m\",\"k1z\"]]\n"),
    (".m.k1 | key | . + \"z\" | [line, column, style, tag, head_comment, path]", "[6,3,\"double\",\"!!str\",\"hd\",[\"m\",\"k1z\"]]\n"),
    (".m.k2 | key + \"z\" | [line, column]", "[7,5]\n"),
    (".m.k1 | (key + \"z\") as $x | $x | line", "6\n"),
    (".m.k1 | (key + \"z\") + \"y\" | line", "6\n"),
    (".m[\"7\"] | key / 2 | [tag, line]", "[\"!!float\",9]\n"),
    (".a[1] | key + 1 | line", "0\n"),
    (".a[1] | key | . + 1 | [line, path]", "[0,[\"a\",\"2\"]]\n"),
    (".m | map(key | . + \"q\" | line)", "[6,7,9]\n"),
    (".a | map(key + 1 | [line, path])", "[[0,[\"a\",\"1\"]],[0,[\"a\",\"2\"]]]\n"),
    (".m | map(key + \"q\" | line)", "[6,7,9]\n"),
    (".m.k1 | (key == \"k1\") | line", "0\n"),
    (".m.k1 | key + \"z\" | tostring | line", "0\n"),
];

#[test]
fn arithmetic_on_a_key_keeps_its_line_9408() -> Result<()> {
    for (filter, expected) in METADATA {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, COMMENTED, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn arithmetic_on_a_key_of_a_list_read_through_a_variable_keeps_its_place_9467() -> Result<()> {
    for (filter, yq, ours) in THROUGH_A_VARIABLE {
        assert_ne!(yq, ours);
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (*ours, 0), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn arithmetic_on_a_key_stands_at_its_entry_9408() -> Result<()> {
    for (filter, expected) in ROWS.iter().chain(KEPT) {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
