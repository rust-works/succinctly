//! #9282: `*` copies the right key node over a key both sides have, as go-yaml's `Set` copies a
//! value. Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;

/// `filter` over `a: {<left>: x}` and `b: {<right>: y}`, in block style.
fn check(filter: &str, cases: &[(&str, &str, &str)]) {
    for &(left, right, expected) in cases {
        let input = format!("a:\n  {left}: x\nb:\n  {right}: y\n");
        assert_eq!(
            run_yq_stdin(filter, &input, &[]).unwrap(),
            (format!("{expected}\n"), 0),
            "`{filter}` over {input:?}"
        );
    }
}

#[test]
fn a_plain_left_key_takes_the_right_keys_quoting_tag_and_anchor() {
    check(
        ".a * .b",
        &[
            ("k", r#""k""#, r#""k": y"#),
            ("k", "'k'", "'k': y"),
            ("k", "!x k", "!x k: y"),
            ("k", "!!str k", "!!str k: y"),
            ("k", "&q k", "&q k: y"),
            ("&p k", "k", "k: y"),
            ("&p k", r#""k""#, r#""k": y"#),
        ],
    );
}

#[test]
fn a_quoted_or_tagged_left_key_keeps_its_own() {
    check(
        ".a * .b",
        &[
            (r#""k""#, "k", r#""k": y"#),
            (r#""k""#, "'k'", r#""k": y"#),
            (r#""k""#, "!x k", r#"!x "k": y"#),
            (r#""k""#, "&q k", r#"&q "k": y"#),
            ("!!str k", "k", "!!str k: y"),
            ("!x k", "k", "!x k: y"),
            ("!x k", r#""k""#, "!x k: y"),
            ("!x k", "&q k", "&q !x k: y"),
        ],
    );
}

#[test]
fn a_key_of_another_type_takes_the_right_keys_quoting_and_tag() {
    check(
        ".a * .b",
        &[
            ("!!int 1", r#""1""#, r#""1": y"#),
            (r#""1""#, "1", "1: y"),
            ("'1'", "1", "1: y"),
            (r#""true""#, "true", "true: y"),
            ("!!str 1", "1", "1: y"),
            ("!!int 1", "1", "!!int 1: y"),
            (r#""1""#, "'1'", r#""1": y"#),
        ],
    );
}

#[test]
fn every_merge_operator_but_plus_and_only_new_copies_the_key() {
    for filter in [".a *? .b", ".a *+ .b", ".a *d .b"] {
        check(
            filter,
            &[("k", r#""k""#, r#""k": y"#), ("&p k", "k", "k: y")],
        );
    }
    // A `!!merge` tag on the right key is not copied.
    check(".a * .b", &[(r#""k""#, "!!merge k", r#""k": y"#)]);
    check(
        ".a + .b",
        &[("k", r#""k""#, "k: y"), ("&p k", "k", "&p k: y")],
    );
    check(
        ".a *n .b",
        &[("k", r#""k""#, "k: x"), ("&p k", "k", "&p k: x")],
    );
}
