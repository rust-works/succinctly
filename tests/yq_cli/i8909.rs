//! #8909: `to_yaml` of a collection holding an alias writes the value, where yq v4.53.3 writes a
//! `*name` that nothing declares and its own `from_yaml` refuses (ADR-0018 rule 4(a)).

use crate::run_yq_stdin;

#[test]
fn to_yaml_of_a_collection_writes_an_alias_as_its_value_8909() {
    for (filter, want) in [
        ("[.a[1]] | to_yaml", "- x"),
        ("{\"k\": .a[1]} | to_yaml", "k: x"),
        ("[.a[1]] | to_yaml | from_yaml", "- x"),
        (".a[1] | to_yaml", "*e0"),
        (".a | to_yaml", "[&e0 x, *e0]"),
    ] {
        let (out, code) = run_yq_stdin(filter, "a: [&e0 x, *e0]\n", &[]).expect("yq runs");
        assert_eq!((out.trim_end(), code), (want, 0), "{filter}");
    }
}
