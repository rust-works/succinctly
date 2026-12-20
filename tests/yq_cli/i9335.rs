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

#[test]
fn each_member_of_a_fan_out_target_reads_its_own_position() {
    let doc = "l:\n  - {q: 1}\n  - {q: 2}\n";
    check(
        doc,
        &[
            (
                ".l[] |= (.n = 9 | .m = key)",
                r#"{"l":[{"q":1,"n":9,"m":0},{"q":2,"n":9,"m":1}]}"#,
            ),
            (
                "with(.l[]; .n = 9 | .m = path)",
                r#"{"l":[{"q":1,"n":9,"m":["l",0]},{"q":2,"n":9,"m":["l",1]}]}"#,
            ),
            (
                ".l[] |= (.n = 9 | select(key >= 0) | .m = key)",
                r#"{"l":[{"q":1,"n":9,"m":0},{"q":2,"n":9,"m":1}]}"#,
            ),
        ],
    );
}

#[test]
fn a_nested_update_after_a_write_keeps_the_enclosing_position() {
    check(
        "x: {b: {c: 1}, d: 2}\n",
        &[
            (
                ".x |= (.b |= (.d = 1 | .c |= path))",
                r#"{"x":{"b":{"c":["x","b","c"],"d":1},"d":2}}"#,
            ),
            (
                ".x |= (.b |= (5 | . |= path) | .d |= path)",
                r#"{"x":{"b":[],"d":["x","d"]}}"#,
            ),
        ],
    );
}

#[test]
fn a_write_of_any_kind_leaves_the_position() {
    check(
        DOC,
        &[
            (
                "with(.a; sort_keys(.) | .m = key)",
                r#"{"a":{"l":[3],"n":5,"m":"a"},"b":[7,8]}"#,
            ),
            (
                ".a |= (.n = 9 | .l |= key)",
                r#"{"a":{"n":9,"l":"l"},"b":[7,8]}"#,
            ),
            (".a |= (. = {} | .m = key)", r#"{"a":{"m":"a"},"b":[7,8]}"#),
        ],
    );
}

#[test]
fn a_condition_after_a_write_creates_a_missing_or_null_target() {
    check(
        "a: null\n",
        &[
            (
                ".a |= (.n = 9 | select(key == \"a\") | .o = 1)",
                r#"{"a":{"n":9,"o":1}}"#,
            ),
            (
                ".zz |= (.n = 9 | select(key == \"zz\") | .o = 1)",
                r#"{"a":null,"zz":{"n":9,"o":1}}"#,
            ),
        ],
    );
}

/// A `with` body whose later stage reads a position is evaluated whole for its errors too, as
/// every body is: the guard #9320 needed for this is gone.
#[test]
fn a_with_body_keeps_its_errors_beside_a_later_position_read() {
    let doc = "a: {n: 1, l: [1, 2], o: {r: 5}}\n";
    let (_, code) = run_yq_stdin(
        "with(.a; (.k = key | length | . + {}) | .z = key)",
        doc,
        &[],
    )
    .unwrap();
    assert_eq!(code, 1);
    let unchanged = r#"{"a":{"n":1,"l":[1,2],"o":{"r":5}}}"#;
    check(
        doc,
        &[
            (
                r#"with(.a; (select(key != "a") | .k = 1) | .z = key)"#,
                unchanged,
            ),
            (
                r#"with(.a; (select(key != "a") | .k = 1) | select(key == "a") | .z = 1)"#,
                unchanged,
            ),
        ],
    );
    check(
        "tmpl: &t {n: 1}\nsvcs: {web: *t}\n",
        &[(
            r#"with((.svcs.web, .tmpl); .k = key | select(key == "tmpl") | .z = 1)"#,
            r#"{"tmpl":{"n":1,"k":"tmpl","z":1},"svcs":{"web":{"n":1,"k":"tmpl","z":1}}}"#,
        )],
    );
}

/// An alias target stays with the alias rules: a `parent` read in its body must not send the body
/// to the document, where the write after the `select` landed on the anchor (found in review).
#[test]
fn a_parent_read_on_an_alias_target_writes_nothing_through_it() {
    let doc = "tmpl: &t {n: 1, l: [1, 2]}\nsvcs: {web: *t, own: {n: 5, l: [3]}}\n";
    let unchanged =
        r#"{"tmpl":{"n":1,"l":[1,2]},"svcs":{"web":{"n":1,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#;
    let own =
        r#"{"tmpl":{"n":1,"l":[1,2]},"svcs":{"web":{"n":1,"l":[1,2]},"own":{"n":9,"l":[3]}}}"#;
    check(
        doc,
        &[
            (
                r#"with(.svcs.web; select((.n | parent | key) == "web") | .n = 9)"#,
                unchanged,
            ),
            (
                r#".svcs.web |= (select((.n | parent | key) == "web") | .n = 9)"#,
                unchanged,
            ),
            (
                r#"with(.svcs.own; select((.n | parent | key) == "own") | .n = 9)"#,
                own,
            ),
            (
                r#"with(.svcs.own; .n = 7 | select((.n | parent | key) == "own") | .n = 9)"#,
                own,
            ),
            // With an earlier write this is not yq's answer, which has `tmpl.n` 7 too (#9352):
            // pinned so that a change to the route is noticed.
            (
                r#"with(.svcs.web; .n = 7 | select((.n | parent | key) == "web") | .n = 9)"#,
                r#"{"tmpl":{"n":1,"l":[1,2]},"svcs":{"web":{"n":7,"l":[1,2]},"own":{"n":5,"l":[3]}}}"#,
            ),
        ],
    );
}
