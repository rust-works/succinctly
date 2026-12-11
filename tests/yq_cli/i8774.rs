//! #8774: a write through an anchor reaches its aliases when later stages read the document
//! instead of printing it (`.a.p = 2 | [.b]`). The expected values are yq v4.53.3's.

use crate::run_yq_stdin;

const SHARED: &str = "a: &x {p: 1}\nb: *x\n";
const NESTED: &str = "a: &x {p: 1}\nb: {q: *x}\n";
const LIST: &str = "- &x {p: 1}\n- q: *x\n";
const MERGE: &str = "base: &b {k: 1}\nm: {<<: *b, z: 3}\n";

#[test]
fn a_read_after_a_write_through_an_anchor_sees_it_8774() -> anyhow::Result<()> {
    for (filter, input, expected) in [
        (".a.p = 2 | [.b]", SHARED, r#"[{"p":2}]"#),
        (".a.p = 2 | .b | [.]", SHARED, r#"[{"p":2}]"#),
        (".a.p = 2 | [.b.p, .a.p]", SHARED, "[2,2]"),
        (".a.p = 2 | .a.p = 3 | [.b]", SHARED, r#"[{"p":3}]"#),
        (".a.p += 1 | .b.p + 10", SHARED, "12"),
        (".a.p = 2 | map(.p)", SHARED, "[2,2]"),
        (".a.p = 2 | .b as $v | [$v]", SHARED, r#"[{"p":2}]"#),
        ("del(.a.p) | [.b]", SHARED, "[{}]"),
        (".b.p = 7 | [.a]", SHARED, r#"[{"p":7}]"#),
        (".a.p = 2 | {\"z\": .b}", NESTED, r#"{"z":{"q":{"p":2}}}"#),
        (".[0].p = 2 | .[1:]", LIST, r#"[{"q":{"p":2}}]"#),
        (".base.k = 2 | [.m.k]", MERGE, "[2]"),
        (".a.p = 2 | . * {}", SHARED, r#"{"a":{"p":2},"b":{"p":2}}"#),
        (".a.p = 2 | pick([\"b\"])", SHARED, r#"{"b":{"p":2}}"#),
        (".a.p = 2 | with_entries(.) | [.b]", SHARED, r#"[{"p":2}]"#),
        (".a.p = 2 | sort_keys(.) | [.b]", SHARED, r#"[{"p":2}]"#),
        (".a.p = 2 | explode(.) | [.b]", SHARED, r#"[{"p":2}]"#),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (expected, 0),
            "{filter} {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_constructed_result_is_written_with_the_new_value_8774() -> anyhow::Result<()> {
    let (out, code) = run_yq_stdin(".a.p = 2 | [.b]", SHARED, &[])?;
    assert_eq!((out.as_str(), code), ("- p: 2\n", 0));
    Ok(())
}
