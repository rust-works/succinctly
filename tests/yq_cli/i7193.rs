//! #7193: yq steps the keys of a bracket's list in order, and a step into an absent key creates it,
//! so a later pattern in the list matches it. Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;

const R: &str = "r: {x: 1}\n";

fn check(cases: &[(&str, &str, &str)]) {
    for &(input, filter, expected) in cases {
        assert_eq!(
            run_yq_stdin(filter, input, &["-o=json", "-I=0"]).unwrap(),
            (expected.to_string(), 0),
            "`{filter}` over {input:?}"
        );
    }
}

#[test]
fn a_later_pattern_in_a_key_list_reads_the_key_an_earlier_one_created() {
    check(&[
        (R, r#".r["zz", "??"]"#, "null\nnull\n"),
        (R, r#".r["zz", "*"]"#, "null\n1\nnull\n"),
        (R, r#".["r"]["zz", "*"]"#, "null\n1\nnull\n"),
        (
            R,
            r#"[.r["zz", "*"] | path]"#,
            "[[\"r\",\"zz\"],[\"r\",\"x\"],[\"r\",\"zz\"]]\n",
        ),
        (R, r#".r["zz", "*"] | key"#, "\"zz\"\n\"x\"\n\"zz\"\n"),
        (R, r#".r["*", "zz", "*"]"#, "1\nnull\n1\nnull\n"),
        (
            R,
            r#".r["zz", "yy", "zz", "*"] | key"#,
            "\"zz\"\n\"yy\"\n\"zz\"\n\"x\"\n\"zz\"\n\"yy\"\n",
        ),
        (R, r#".r["b", "a*"] | key"#, "\"b\"\n\"a*\"\n"),
        (R, r#".q["zz", "*"] | key"#, "\"zz\"\n\"zz\"\n"),
        ("r: ~\n", r#"[.r["zz", "*"]]"#, "[null,null]\n"),
        ("r: {}\n", r#"[.r["", "*"] | key]"#, "[\"\",\"\"]\n"),
    ]);
}

#[test]
fn a_pattern_that_matches_nothing_creates_a_key_a_later_one_finds() {
    check(&[
        (R, r#".r["a*", "?*"] | key"#, "\"a*\"\n\"x\"\n\"a*\"\n"),
        (
            R,
            r#".r["a*", "?*", "*"] | key"#,
            "\"a*\"\n\"x\"\n\"a*\"\n\"x\"\n\"a*\"\n",
        ),
        (
            R,
            r#".r["ab", "a*", "?*"] | key"#,
            "\"ab\"\n\"ab\"\n\"x\"\n\"ab\"\n",
        ),
        (R, r#".r["a*", "a*"] | key"#, "\"a*\"\n\"a*\"\n"),
        (
            R,
            r#".r["ab", "a?", "zz", "z*", "*"] | key"#,
            "\"ab\"\n\"ab\"\n\"zz\"\n\"zz\"\n\"x\"\n\"ab\"\n\"zz\"\n",
        ),
    ]);
}

#[test]
fn a_key_that_is_there_is_found_once() {
    check(&[
        ("r: {zz: 3, y: 2}\n", r#".r["zz", "*"]"#, "3\n3\n2\n"),
        ("r: {y: 2, zz: ~}\n", r#".r["zz", "*"]"#, "null\n2\nnull\n"),
        (
            "r: {1: a, y: b}\n",
            r#".r["1", "*"]"#,
            "\"a\"\n\"a\"\n\"b\"\n",
        ),
        (
            "b: &b {q: 1}\nr: {<<: *b, x: 2}\n",
            r#".r["zz", "*"]"#,
            "null\n1\n2\nnull\n",
        ),
        (
            "b: &b {q: 1, zz: 4}\nr: {<<: *b, x: 2}\n",
            r#".r["zz", "*"]"#,
            "4\n1\n4\n2\n",
        ),
        (
            "b: &b {x: 1}\nr: *b\n",
            r#".r["zz", "*"]"#,
            "null\n1\nnull\n",
        ),
    ]);
}

#[test]
fn a_write_creates_no_key_named_by_the_pattern() {
    check(&[
        (
            R,
            r#".q["zz", "*"] = 9"#,
            "{\"r\":{\"x\":1},\"q\":{\"zz\":9}}\n",
        ),
        (
            R,
            r#".q["a*", "*"] = 9"#,
            "{\"r\":{\"x\":1},\"q\":{\"a*\":9}}\n",
        ),
        (
            R,
            r#".q["zz", "*"] += 9"#,
            "{\"r\":{\"x\":1},\"q\":{\"zz\":18}}\n",
        ),
        (R, r#".r["zz", "??"] += 9"#, "{\"r\":{\"x\":1,\"zz\":18}}\n"),
        (R, r#".r["zz", "*"] += 9"#, "{\"r\":{\"x\":10,\"zz\":18}}\n"),
        (
            R,
            r#".r["zz", "*"] |= . + 9"#,
            "{\"r\":{\"x\":10,\"zz\":18}}\n",
        ),
        (R, r#".r["zz", "*"] = 9"#, "{\"r\":{\"x\":9,\"zz\":9}}\n"),
        (
            R,
            r#".r["zz", "??"].k = 9"#,
            "{\"r\":{\"x\":1,\"zz\":{\"k\":9}}}\n",
        ),
        (
            R,
            r#"with(.q["zz", "*"]; . = 5)"#,
            "{\"r\":{\"x\":1},\"q\":{\"zz\":5}}\n",
        ),
        ("r: ~\n", r#".r["zz", "*"] = 5"#, "{\"r\":{\"zz\":5}}\n"),
    ]);
}

#[test]
fn del_and_read_only_reads_create_nothing() {
    check(&[
        (R, r#"del(.r["zz", "*"])"#, "{\"r\":{}}\n"),
        (R, r#"del(.q["zz", "*"])"#, "{\"r\":{\"x\":1}}\n"),
        ("r: ~\n", r#"del(.r["zz", "*"])"#, "{\"r\":{}}\n"),
        (R, r#"[1 + .r["zz", "??"]]"#, "[1]\n"),
        (
            R,
            r#".w = [.r["zz", "*"]]"#,
            "{\"r\":{\"x\":1},\"w\":[1]}\n",
        ),
        (R, r#"[.r["zz", "*"] as $i | $i]"#, "[1]\n"),
    ]);
}

#[test]
fn a_value_with_no_keys_is_read_as_before() {
    check(&[
        ("r: hi\n", r#"[.r["zz", "*"]]"#, "[]\n"),
        ("r: hi\n", r#".r["zz", "*"] = 5"#, "{\"r\":\"hi\"}\n"),
    ]);
}

#[test]
fn a_pattern_over_a_sequence_is_still_an_error() {
    let filter = r#".r["1", "*"]"#;
    let (out, code) = run_yq_stdin(filter, "r: [1, 2]\n", &["-o=json", "-I=0"]).unwrap();
    assert_eq!((out.as_str(), code), ("", 1));
}
