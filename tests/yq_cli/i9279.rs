//! #9279: `-P` writes a scalar's explicit tag when the unquoted text would not resolve to it, for
//! a key as for a value. Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;

fn check(cases: &[(&str, &str)]) {
    for &(input, expected) in cases {
        let input = format!("{input}\n");
        assert_eq!(
            run_yq_stdin(".", &input, &["-P"]).unwrap(),
            (format!("{expected}\n"), 0),
            "`-P .` over {input:?}"
        );
    }
}

#[test]
fn a_key_keeps_a_tag_its_text_would_not_resolve_to() {
    check(&[
        ("!!bool yes: b", "!!bool yes: b"),
        ("!!float 1: b", "!!float 1: b"),
        (r#"!!float "1": b"#, "!!float 1: b"),
        ("!!int 'yes': b", "!!int yes: b"),
        (r#"!x "1": b"#, "!x 1: b"),
    ]);
}

#[test]
fn a_key_drops_a_tag_its_text_resolves_to() {
    check(&[
        ("!!timestamp 2001-12-14: b", "2001-12-14: b"),
        (r#"!!int "1": b"#, "1: b"),
    ]);
}

#[test]
fn a_str_tag_on_a_key_is_written_as_before() {
    check(&[
        ("!!str yes: b", "!!str yes: b"),
        (r#"!!str "1": b"#, r#""1": b"#),
        (r#""yes": b"#, r#""yes": b"#),
    ]);
}

#[test]
fn a_value_keeps_a_tag_its_text_would_not_resolve_to() {
    check(&[
        ("a: !!int abc", "a: !!int abc"),
        ("a: !!str yes", "a: !!str yes"),
        ("a: !!seq 1", "a: !!seq 1"),
        (r#"a: !x "1""#, "a: !x 1"),
        ("a: !!bool 'yes'", "a: !!bool yes"),
        ("a: !!null 2001-12-14", "a: !!null 2001-12-14"),
        ("a: !!float 0X2A", "a: !!float 0X2A"),
        ("a: !!float 1_000", "a: !!float 1_000"),
    ]);
}

#[test]
fn a_value_drops_a_tag_its_text_resolves_to() {
    check(&[
        ("a: !!timestamp 2001-12-14", "a: 2001-12-14"),
        ("a: !!str abc", "a: abc"),
        (r#"a: !!int "1""#, "a: 1"),
        ("a: !!str 2001-12-14", r#"a: "2001-12-14""#),
        // A number's text is judged the same way, whether or not yq could compute with it.
        ("a: !!int 0X2A", "a: 0X2A"),
    ]);
}
