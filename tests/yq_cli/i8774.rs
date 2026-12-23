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
        // `..` is left as it was: it would match the written node twice.
        (".a.p = 2 | .. | select(. == 2)", SHARED, "2"),
        (".a.p = 2 | .b as $v | [$v]", SHARED, r#"[{"p":2}]"#),
        ("del(.a.p) | [.b]", SHARED, "[{}]"),
        (".b.p = 7 | [.a]", SHARED, r#"[{"p":7}]"#),
        (".a.p = 2 | {\"z\": .b}", NESTED, r#"{"z":{"q":{"p":2}}}"#),
        (".[0].p = 2 | .[1:]", LIST, r#"[{"q":{"p":2}}]"#),
        (".base.k = 2 | [.m.k]", MERGE, "[2]"),
        (".a.p = 2 | . * {}", SHARED, r#"{"a":{"p":2},"b":{"p":2}}"#),
        (".a.p = 2 | pick([\"b\"])", SHARED, r#"{"b":{"p":2}}"#),
        (".a.p = 2 | with_entries(.) | [.b]", SHARED, r#"[{"p":2}]"#),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter} {input:?}");
    }
    Ok(())
}

/// Writes that move, replace or create what an alias refers to are left as they were: copying by
/// position would be wrong there. Each expected value is yq's and was already right.
#[test]
fn a_write_that_replaces_or_moves_a_shared_node_leaves_the_read_alone_8774() -> anyhow::Result<()> {
    for (filter, input, expected) in [
        (".a = {\"p\": 5} | [.b]", "a: {p: &x 2}\nb: *x\n", "[2]"),
        (".a |= {\"p\": 5} | [.b]", "a: {p: &x 2}\nb: *x\n", "[2]"),
        (".a.p *=d [9] | [.b]", "a: {p: [&x 1, 3]}\nb: *x\n", "[1]"),
        (".b = .a | .a.p = 9 | [.b]", SHARED, r#"[{"p":1}]"#),
        ("del(.s[0]) | [.b]", "s: [0, &x 1, 2]\nb: *x\n", "[1]"),
        (
            ".b.z[] = 9 | [.b]",
            "a: &x {k: 1}\nb: *x\n",
            r#"[{"k":1,"z":[]}]"#,
        ),
        (".b[] = 1 | [.b]", "a: &x null\nb: *x\n", "[[]]"),
        (
            "(.. | select(tag == \"!!int\")) |= . + 1 | [.a.k]",
            "a: &x {k: 2}\nb: {<<: *x}\n",
            "[3]",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter} {input:?}");
    }
    Ok(())
}

#[test]
fn a_constructed_result_is_written_with_the_new_value_8774() -> anyhow::Result<()> {
    let (out, code) = run_yq_stdin(".a.p = 2 | [.b]", SHARED, &[])?;
    assert_eq!((out.as_str(), code), ("- {p: 2}\n", 0));
    Ok(())
}
