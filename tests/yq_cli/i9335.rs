//! #9335: `key`, `path` and `parent` in an update body after a write are still the target's.
//! Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;

const DOC: &str = "a: {n: 5, l: [3]}\nb: [7, 8]\n";

fn check(input: &str, cases: &[(&str, &str)]) {
    for &(filter, expected) in cases {
        assert_eq!(
            run_yq_stdin(filter, input, &["-o=json", "-I=0"]).unwrap(),
            (format!("{expected}\n"), 0),
            "`{filter}` over {input:?}"
        );
    }
}

#[test]
fn a_position_read_after_a_write_is_the_targets() {
    check(
        DOC,
        &[
            (
                ".a |= (.n = 9 | .m = key)",
                r#"{"a":{"n":9,"l":[3],"m":"a"},"b":[7,8]}"#,
            ),
            (
                "with(.a; .n = 9 | .m = key)",
                r#"{"a":{"n":9,"l":[3],"m":"a"},"b":[7,8]}"#,
            ),
            (
                "with(.a; .n = key | .m = key)",
                r#"{"a":{"n":"a","l":[3],"m":"a"},"b":[7,8]}"#,
            ),
            (
                ".a |= (.n = 9 | .m = path)",
                r#"{"a":{"n":9,"l":[3],"m":["a"]},"b":[7,8]}"#,
            ),
        ],
    );
}

#[test]
fn a_select_after_a_write_reads_the_position_and_the_writes_after_it_land() {
    let kept = r#"{"a":{"n":9,"l":[8]},"b":[7,8]}"#;
    check(
        DOC,
        &[
            (r#"with(.a; .n = 9 | select(key == "a") | .l[0] = 8)"#, kept),
            (r#".a |= (.n = 9 | select(key == "a") | .l[0] = 8)"#, kept),
            (
                r#"with(.a; select(key == "a") | .n = 9 | select(key == "a") | .l[0] = 8)"#,
                kept,
            ),
            (
                r#"with(.a; .n = 9 | select(parent | has("b")) | .l[0] = 8)"#,
                kept,
            ),
            (
                r#"with(.a; del(.n) | select(key == "a") | .l[0] = 8)"#,
                r#"{"a":{"l":[8]},"b":[7,8]}"#,
            ),
            (
                r#"with(.a; select(.l | key == "l") | .m = key)"#,
                r#"{"a":{"n":5,"l":[3],"m":"a"},"b":[7,8]}"#,
            ),
            (
                "with(.b[]; . = . + 1 | select(key == 0) | . = 1)",
                r#"{"a":{"n":5,"l":[3]},"b":[1,9]}"#,
            ),
            (
                r#"with(.a; select(path | .[-1] == "b") | .n = 9 | select(key == "b") | .l[0] = 8)"#,
                r#"{"a":{"n":5,"l":[3]},"b":[7,8]}"#,
            ),
        ],
    );
}

#[test]
fn parent_holds_what_the_writes_so_far_left() {
    check(
        DOC,
        &[(
            ".a |= (.n = 9 | .m = (parent | .a.n))",
            r#"{"a":{"n":9,"l":[3],"m":9},"b":[7,8]}"#,
        )],
    );
}

#[test]
fn a_document_with_an_anchor_elsewhere_keeps_the_position() {
    check(
        "x: &x {q: 1}\ny: *x\na: {n: 5}\n",
        &[(
            ".a |= (.n = 9 | .m = key)",
            r#"{"x":{"q":1},"y":{"q":1},"a":{"n":9,"m":"a"}}"#,
        )],
    );
}

#[test]
fn a_missing_target_with_no_condition_is_created_and_named() {
    check(
        DOC,
        &[(
            ".zz |= (.n = 9 | .m = key)",
            r#"{"a":{"n":5,"l":[3]},"b":[7,8],"zz":{"n":9,"m":"zz"}}"#,
        )],
    );
}
