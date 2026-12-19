//! #9284: a wildcard step is a path step for a write to a built value and for a `select` condition.
//! Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;

fn yq(filter: &str, input: &str) -> (String, i32) {
    run_yq_stdin(filter, input, &[]).unwrap()
}

fn check(cases: &[(&str, &str, &str)]) {
    for &(input, filter, expected) in cases {
        assert_eq!(
            yq(filter, input),
            (expected.to_string(), 0),
            "`{filter}` over {input:?}"
        );
    }
}

#[test]
fn a_write_to_a_built_value_leaves_the_document() {
    const DOC: &str = "m: ~\n";
    check(&[
        (DOC, r#"{"a": 1}.a* = 9"#, DOC),
        (DOC, r#"{"a": 1}["a*"] = 9"#, DOC),
        (DOC, r#"{"a": 1}["a*", "b"] = 9"#, DOC),
        (DOC, r#"{"a": 1}.a* |= 9"#, DOC),
        (DOC, r#"{"a": 1}.a* += 9"#, DOC),
        (DOC, r#"({"a": 1} | .a*) = 9"#, DOC),
        (DOC, "[1][0].a* = 9", DOC),
        (DOC, r#"{"a": {}}.a.b* = 9"#, DOC),
        (DOC, "(5 | .a*) = 9", DOC),
        (DOC, r#"del({"a": 1}.a*)"#, DOC),
        (DOC, r#"({"a": 1}.a*, .m) = 9"#, "m: 9\n"),
    ]);
}

#[test]
fn a_pattern_on_a_built_array_is_refused() {
    for filter in [
        "[1].a* = 9",
        r#"[1]["a*"] = 9"#,
        "[1].a* |= 3",
        r#"(.l + .l)["a*"] = 9"#,
        "del([1].a*)",
    ] {
        let (out, code) = yq(filter, "l: [1]\n");
        assert_eq!(out, "", "`{filter}`");
        assert_ne!(code, 0, "`{filter}`");
    }
}

#[test]
fn del_of_a_select_on_a_pattern_in_brackets_turns_a_null_into_a_mapping() {
    check(&[
        ("m: ~\n", r#"del(select(.m["a*"] == 1))"#, "m: {}\n"),
        ("m: ~\n", r#"del(.m | select(.["a*"] == 1))"#, "m: {}\n"),
        (
            "m: {a: 1}\nn: ~\n",
            r#"del(.[] | select(.["z*"] == 1))"#,
            "m: {a: 1}\nn: {}\n",
        ),
        ("m: ~\n", "del(select(.m.a* == 1))", "m: ~\n"),
        ("m: ~\n", "del(.m | select(.a* == 1))", "m: ~\n"),
    ]);
}

#[test]
fn an_update_of_a_built_value_still_runs_its_filter() {
    for filter in [
        r#"{"a": 1}.a* |= error("r")"#,
        r#"{"a": 1}["a*"] |= error("r")"#,
        r#"({"a": 1} | .a*) |= error("r")"#,
        r#"{"a": 1}.b* |= error("r")"#,
        r#"{"a": 1}.a* *= {"k": 1}"#,
        r#"{"a": {"b": 1}}.a* += 9"#,
        r#"{"a": 1}.b* *= 2"#,
        r#"{"a": 1}.a* -= "x""#,
    ] {
        let (out, code) = yq(filter, "m: ~\n");
        assert_eq!(out, "", "`{filter}`");
        assert_ne!(code, 0, "`{filter}`");
    }
}
