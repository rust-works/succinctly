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

/// A `key` read after a climb and behind a `select` that lets nothing through
/// yields nothing, rather than the ancestor's component.
#[test]
fn a_climbed_key_behind_an_empty_select_yields_nothing() {
    check(
        DOC,
        &[
            (
                ".l[1].n |= [parent | select(key == 9) | key]",
                r#"{"m":{"n":3,"o":4},"k":1,"l":[5,{"n":[]}]}"#,
            ),
            // `parent(0)` climbs no level and is a climb all the same.
            (
                r#"with(.zz; .x = (parent(0) | select(key == "m") | key))"#,
                r#"{"m":{"n":3,"o":4},"k":1,"l":[5,{"n":6}],"zz":{"x":null}}"#,
            ),
            (
                r#"with(.l[1]; . = (parent(0) | select(key == "m") | key))"#,
                r#"{"m":{"n":3,"o":4},"k":1,"l":[5,{"n":6}]}"#,
            ),
        ],
    );
}

/// A known divergence, #9364: an alias target redirected to its anchor is not
/// positioned for a filter that climbs. yq writes `[0,1]` and `x: ["l"]`.
#[test]
fn an_alias_target_is_not_positioned_for_a_climb() {
    check(
        "x: &x {n: 1}\nl: [5, *x]\n",
        &[
            (
                ".l[] |= (parent(0) | key)",
                r#"{"x":{"n":1},"l":[0,{"n":1}]}"#,
            ),
            (
                "with(.l[1]; .x = (parent | path))",
                r#"{"x":{"n":1,"x":null},"l":[5,{"n":1,"x":null}]}"#,
            ),
        ],
    );
}
