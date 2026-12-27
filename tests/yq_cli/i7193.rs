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
    for (input, filter) in [
        ("r: [1, 2]\n", r#".r["1", "*"]"#),
        ("r: [10, 20]\n", r#".r[1, "*"]"#),
        (R, r#".q[1, "*"] = 9"#),
        ("r: ~\n", r#"del(.r[1, "*"])"#),
        ("r: ~\nk: 1\n", r#".r[.k, "*"] = 9"#),
        ("r: ~\nk: 1\n", r#"del(.r[.k, "*"])"#),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"]).unwrap();
        assert_eq!((out.as_str(), code), ("", 1), "`{filter}` over {input:?}");
    }
}

fn check_ln(input: &str, args: &[&str], cases: &[(&str, &str)]) {
    for &(f, exp) in cases {
        let got = run_yq_stdin(f, input, args).unwrap();
        assert_eq!(got, (format!("{exp}\n"), 0), "`{f}` ({args:?})");
    }
}

#[test]
fn a_number_boolean_or_null_key_before_a_pattern_is_matched() {
    let j = &["-o=json", "-I=0"];
    let r_cases = [
        (r#"[.r[1.50, "*"] | key]"#, r#"[1.50,"x",1.50]"#),
        (r#"[.r[0x10, "0x*"] | key]"#, "[16,16]"),
        (r#"[.r[1, "1", "*"] | key]"#, r#"[1,1,"x",1]"#),
        (r#"[.r[1, "*"] | path]"#, r#"[["r",1],["r","x"],["r",1]]"#),
        (r#".r[1, "*"] += 9"#, r#"{"r":{"x":10,"1":18}}"#),
        (r#".q[true, "*"] = 9"#, r#"{"r":{"x":1},"q":{"true":9}}"#),
    ];
    check_ln(R, j, &r_cases);
    let y_cases = [
        (r#".r[1, "*"] = 9"#, "r: {x: 9, 1: 9}"),
        (r#".r["1", "*"] = 9"#, r#"r: {x: 9, "1": 9}"#),
        (r#".r[true, "*"] = 9"#, "r: {x: 9, true: 9}"),
    ];
    check_ln(R, &[], &y_cases);
    let ex = [
        (r#"[.r[1, "*"] | key]"#, r#"[1,1,true,null,"x"]"#),
        (r#"[.r[true, "*"]]"#, r#"[null,"a","b","c",2,null]"#),
    ];
    check_ln("r: {1: a, True: b, ~: c, x: 2}\n", j, &ex);
    let m1 = [
        (r#"[.r["T*", "??"] | key]"#, r#"[true,"??"]"#),
        (r#".r["T*", "??"] = 9"#, r#"{"r":{"True":9,"??":9}}"#),
    ];
    check_ln("r: {True: 1}\n", j, &m1);
    let m2 = "a: &a {x: 1}\nr: {<<: *a, y: 2}\n";
    let m2_exp = |k| format!(r#"{{"a":{{"x":10}},"r":{{"x":10,"y":11,"{k}":18}}}}"#);
    check_ln(m2, j, &[(r#".r["zz", "*"] += 9"#, &m2_exp("zz"))]);
    check_ln(m2, j, &[(r#".r[1, "*"] += 9"#, &m2_exp("1"))]);
    let m2_e = [(r#".r[1, "*"] = 9"#, r#"{"a":{},"r":{"1":9}}"#)];
    check_ln("a: &a {}\nr: {<<: *a}\n", j, &m2_e);
    let nc = [
        (r#".r["zz", 1, "*"] = 9"#, r#"{"r":{"zz":9,"1":9}}"#),
        (r#"del(.r[true, "*"])"#, r#"{"r":{}}"#),
    ];
    check_ln("r: ~\n", j, &nc);
}

#[test]
fn a_computed_key_in_a_list_before_a_pattern_is_matched() {
    let (j, ea) = (&["-o=json", "-I=0"], &["ea", "-o=json", "-I=0"]);
    let pj = &["-p=json", "-o=json", "-I=0"];
    let d = "r: {x: 1}\np: zz\nk: 1\npat: \"a*\"\nstar: \"*\"\narr: [aa, bb]\n";
    let (p, ab) = ("r: {x: 1}\np: zz\n", "a: {x: 1}\nb: {y: 2}\np: zz\n");
    let d_cases = [
        (r#".r[.p, "*"]"#, "null\n1\nnull"),
        (r#"[.r[.p, "*"]?]"#, "[null,1,null]"),
        (r#"[.r[.arr[], "*"] | key]"#, r#"["aa","bb","x","aa","bb"]"#),
        (r#"[.r[.k, "*"] | key]"#, r#"[1,"x",1]"#),
        (r#"[.r[.pat, "?*"] | key]"#, r#"["a*","x","a*"]"#),
        (r#"[.r["ab", .pat, "*"] | key]"#, r#"["ab","ab","x","ab"]"#),
        ("[.r[.p, .star] | key]", r#"["zz","x","zz"]"#),
    ];
    check_ln(d, j, &d_cases);
    let p_exp = r#"{"r":{"x":10,"zz":18},"p":"zz"}"#;
    check_ln(p, j, &[(r#".r[.p, "*"] += 9"#, p_exp)]);
    let q_exp = r#"{"r":{"x":1},"p":"zz","q":{"zz":9}}"#;
    check_ln(p, j, &[(r#".q[.p, "*"] = 9"#, q_exp)]);
    let ab_c = [(r#"[(.a, .b)[.p, "*"]]"#, "[null,1,null,null,2,null]")];
    check_ln(ab, j, &ab_c);
    let ab_exp = "\"zz\"\n\"x\"\n\"zz\"\n\"zz\"\n\"y\"\n\"zz\"";
    check_ln(ab, ea, &[(r#"(.a, .b)[.p, "*"] | key"#, ab_exp)]);
    let p_ea = [(r#"(.r[.p, "*"]) | key"#, "\"zz\"\n\"x\"\n\"zz\"")];
    check_ln(p, ea, &p_ea);
    check_ln(p, &[], &[(r#"[.r][0:1][0][.p, "*"]"#, "null\n1\nnull")]);
    let md = [(r#"del(.r[.p, "*"])"#, r#"{"a":{},"r":{},"p":"zz"}"#)];
    check_ln("a: &a {x: 1}\nr: {<<: *a, y: 2}\np: zz\n", j, &md);
    let yn = [
        (r#".r[.k, "*"] = 9"#, "r: {x: 9, 1: 9}\nk: 1\nn: ~"),
        (r#".r[.n, "*"] = 9"#, "r: {x: 9, ~: 9}\nk: 1\nn: ~"),
    ];
    check_ln("r: {x: 1}\nk: 1\nn: ~\n", &[], &yn);
    let pj_c = [
        (r#".r[.p, "*"]"#, "null\n1\nnull"),
        (r#".r[.p, "*"] == 1"#, "false\ntrue\nfalse"),
    ];
    check_ln(r#"{"r":{"x":1},"p":"zz"}"#, pj, &pj_c);
}
