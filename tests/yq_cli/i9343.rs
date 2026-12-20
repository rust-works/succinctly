//! #9343: an update filter can read `key`, `path` or `parent` after climbing with `parent`.
//! Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;

const DOC: &str = "m: {n: 3, o: 4}\nk: 1\nl: [5, {n: 6}]\n";

fn check(input: &str, cases: &[(&str, &str)]) {
    for &(filter, expected) in cases {
        assert_eq!(
            run_yq_stdin(filter, input, &["-o=json", "-I=0"]).unwrap(),
            (format!("{expected}\n"), 0),
            "`{filter}` over {input:?}"
        );
    }
}

/// `m.n` holds `value` afterwards, and nothing else changes.
fn m_n(value: &str) -> String {
    format!(r#"{{"m":{{"n":{value},"o":4}},"k":1,"l":[5,{{"n":6}}]}}"#)
}

#[test]
fn a_position_read_after_parent_is_the_ancestors() {
    let rows = [
        (".m.n |= (parent | key)", r#""m""#),
        (".m |= (.n |= (parent | key))", r#""m""#),
        ("with(.m.n; . = (parent | key))", r#""m""#),
        (".m.n |= (parent | path)", r#"["m"]"#),
        (".m.n |= (parent | parent | type)", r#""!!map""#),
        (".m.n |= (parent | parent(1) | path)", "[]"),
        (".m.n |= (parent(0) | key)", r#""n""#),
        (r#".m.n |= (parent | select(has("o")) | key)"#, r#""m""#),
        (".m.n |= (parent | . | key)", r#""m""#),
        (r#".m.n |= (parent | key | . + "x")"#, r#""mx""#),
        (".m.n |= [parent | key, key]", r#"["m","n"]"#),
        (r#".m.n |= select((parent | key) == "m") + 1"#, "4"),
        (".m.n |= (parent | parent | .k)", "1"),
    ];
    for (filter, value) in rows {
        check(DOC, &[(filter, &m_n(value))]);
    }
}

#[test]
fn a_climb_answers_in_a_sequence_and_runs_out_above_the_root() {
    check(
        DOC,
        &[
            (
                ".l[] |= (parent | key)",
                r#"{"m":{"n":3,"o":4},"k":1,"l":["l","l"]}"#,
            ),
            (
                ".l[1].n |= (parent | key)",
                r#"{"m":{"n":3,"o":4},"k":1,"l":[5,{"n":1}]}"#,
            ),
            (
                ".l[1].n |= (parent | parent | path)",
                r#"{"m":{"n":3,"o":4},"k":1,"l":[5,{"n":["l"]}]}"#,
            ),
            (".m.n |= (parent | parent | parent | key)", &m_n("3")),
            (
                ".m.n |= (parent | parent | parent | parent | key)",
                &m_n("3"),
            ),
            (".m |= (parent | key)", &m_n("3")),
        ],
    );
}
