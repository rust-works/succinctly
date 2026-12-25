//! #9421: empty-stage `error(pos)` in parenthesized pipes, `with` assignment right sides, and
//! non-collected update/comma branches raises `aborted`, and syntactic `=` right-side branches
//! naming the own target via `?` or identity pipes are dropped. Every row was captured live from
//! pinned yq v4.53.3 (and `/usr/bin/jq` 1.7.1 for jq-mode controls).

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = r#"{"a":{"n":1,"o":{"p":2}},"l":[3,4]}"#;
const DOC_YAML: &str = "a: 1\nb: 5\nm: {k: 1}\nl: [3, 4]\n";

fn assert_raises(filter: &str, doc: &str, args: &[&str], message: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", format!("Error: {message}").as_str(), 1),
        "{filter}"
    );
    Ok(())
}

fn assert_writes(filter: &str, doc: &str, args: &[&str], expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
    assert_eq!(
        (stdout.trim_end(), stderr.as_str(), code),
        (expected, "", 0),
        "{filter}"
    );
    Ok(())
}

#[test]
fn parenthesized_pipe_collected_error_of_position_aborts_9421() -> Result<()> {
    for filter in [
        ".a |= [select(false) | (error(key) | 1)]",
        ".a.n |= [select(false) | (error(path) | 1)]",
        ".a |= [select(false) | ((error(key) | 1))]",
        ".a |= [select(false) | (error(parent) | 1)]",
        ".a |= [select(false) | (error(parent(1)) | 1)]",
        ".a |= [select(false) | (error(line) | 1)]",
        ".a |= [select(false) | (error(key))]",
        ".a |= [(select(false) | error(key)) | 1]",
        ".a |= [select(false) | (error(key) | (1 | 2))]",
        ".a |= [select(false) | error(key) | key]",
        ".a |= [1 | select(false) | error(key) | 2]",
    ] {
        assert_raises(filter, DOC, &["-o=json", "-I=0"], "aborted")?;
    }
    // Control cases: reached error, non-position error, and stage before `error(line)`.
    assert_raises(
        ".a |= [select(true) | (error(key) | 1)]",
        DOC,
        &["-o=json", "-I=0"],
        "a",
    )?;
    assert_raises(
        ".a |= [select(false) | (error(1) | 2)]",
        DOC,
        &["-o=json", "-I=0"],
        "1",
    )?;
    assert_raises(
        ".a |= (select(true) | error(line))",
        DOC,
        &["-o=json", "-I=0"],
        "1",
    )?;
    assert_raises(
        ".a |= (select(false) | 1 | error(line))",
        DOC,
        &["-o=json", "-I=0"],
        "0",
    )
}

#[test]
fn with_assign_rhs_collected_error_of_position_aborts_9421() -> Result<()> {
    for filter in [
        "with(.a; . = [select(false) | error(key) | 1])",
        "with(.a; . = [select(false) | (error(key) | 1)])",
        "with(.a; . = [select(false) | error(path)])",
        "with(.a; . = [select(false) | error(key)])",
        "with(.a; . = [select(false) | error(parent)])",
        "with(.a; . = [select(false) | error(parent(1))])",
        "with(.a; . = [select(false) | error(line) | 1])",
        "with(.a; .n = [select(false) | error(key) | 1])",
        "with(.l[]; . = [select(. == 9) | error(key) | 1])",
        "with(.a; . = ([select(false) | error(key) | 1], 2))",
        "with(.a; . = [select(false) | error(key) | 1] | .)",
    ] {
        assert_raises(filter, DOC, &["-o=json", "-I=0"], "aborted")?;
    }
    // YAML output mode and reached error / no-op target controls.
    assert_raises(
        "with(.a; . = [select(false) | error(key) | 1])",
        "a: 1\n",
        &[],
        "aborted",
    )?;
    assert_raises(
        "with(.a; . = [select(true) | error(key) | 1])",
        DOC,
        &["-o=json", "-I=0"],
        "a",
    )?;
    assert_writes(
        "with(.a; .n.x = [select(false) | error(key) | 1])",
        DOC,
        &["-o=json", "-I=0"],
        DOC,
    )
}

#[test]
fn non_collected_empty_stage_error_of_position_aborts_9421() -> Result<()> {
    for filter in [
        ".l |= ((select(false) | error(key)), 2)",
        ".a |= ((select(false) | error(path)), 2)",
        ".a |= (2, (select(false) | error(key)))",
        ".a |= ((select(false) | (error(key) | 1)), 2)",
        ".a |= ((select(false) | error(line)), 2)",
        ".a |= ((select(false) | error(key) | key), 2)",
        ".a |= (select(false) | error(key))",
        ".a |= (select(false) | error(path))",
        ".a |= (select(false) | error(parent))",
        ".a |= (select(false) | error(parent(1)))",
        ".a |= (select(false) | error(line))",
        "with(.l; . = ((select(false) | error(key)), 2))",
        "with(.a; . = ((select(false) | error(path)), 2))",
        "with(.a; . = (2, (select(false) | error(key))))",
        "with(.a; . = (select(false) | error(key)))",
        "with(.a; . = (select(false) | error(path)))",
    ] {
        assert_raises(filter, DOC, &["-o=json", "-I=0"], "aborted")?;
    }
    // Control cases: no-op target skips RHS; empty stage with no re-emitting tail writes `2`.
    assert_writes(
        "with(.a; .n.x = ((select(false) | error(key)), 2))",
        DOC,
        &["-o=json", "-I=0"],
        DOC,
    )?;
    assert_writes(
        ".a |= ((1 | select(false)), 2)",
        DOC,
        &["-o=json", "-I=0"],
        r#"{"a":2,"l":[3,4]}"#,
    )
}

#[test]
fn syntactic_rhs_own_target_reads_with_optional_or_identity_pipe_9421() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (".a = (7, .a?)", DOC_YAML, r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (7, (. | .a))", DOC_YAML, r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (7, (.a | .))", DOC_YAML, r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (7, (. | . | .a?))", DOC_YAML, r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (r#".a = (7, .["a"]?)"#, DOC_YAML, r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (.a?, 7, .a?)", DOC_YAML, r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (select(false), .a?)", DOC_YAML, r#"{"a":1,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a? = (7, .a)", DOC_YAML, r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a? = (7, .a?)", DOC_YAML, r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".l[0] = (7, .l[0]?)", DOC_YAML, r#"{"a":1,"b":5,"m":{"k":1},"l":[7,4]}"#),
        (".l[0] = (7, (. | .l[0]))", DOC_YAML, r#"{"a":1,"b":5,"m":{"k":1},"l":[7,4]}"#),
        (".zz = (7, .zz?)", DOC_YAML, r#"{"a":1,"b":5,"m":{"k":1},"l":[3,4],"zz":7}"#),
        (".zz = (7, (. | .zz))", DOC_YAML, r#"{"a":1,"b":5,"m":{"k":1},"l":[3,4],"zz":7}"#),
        (".a | . = (7, .?)", DOC_YAML, "7"),
        (".a | . = (7, (. | .))", DOC_YAML, "7"),
        (".a.n = (7, .a.n?)", DOC, r#"{"a":{"n":7,"o":{"p":2}},"l":[3,4]}"#),
        (".a.n = (7, (. | .a.n))", DOC, r#"{"a":{"n":7,"o":{"p":2}},"l":[3,4]}"#),
        (".a.n = (7, (.a? | .n?))", DOC, r#"{"a":{"n":7,"o":{"p":2}},"l":[3,4]}"#),
        (".a.n = (7, (.a.n | .))", DOC, r#"{"a":{"n":7,"o":{"p":2}},"l":[3,4]}"#),
    ];
    for (filter, doc, expected) in rows {
        assert_writes(filter, doc, &["-o=json", "-I=0"], expected)?;
    }
    // YAML presentation (anchors and comments) stays intact.
    let yaml_doc = "a: &x \"1\" # c\nb: 5\n";
    for filter in [".a = (7, .a?)", ".a = (7, (. | .a))"] {
        let (out, code) = run_yq_stdin(filter, yaml_doc, &[])?;
        assert_eq!((out.as_str(), code), ("a: &x 7 # c\nb: 5\n", 0), "{filter}");
    }
    Ok(())
}

/// jq mode is unchanged (captured from `/usr/bin/jq` 1.7.1).
#[test]
fn jq_mode_is_unchanged_9421() -> Result<()> {
    for (filter, expected) in [
        (
            r#".a |= [select(false) | (error("x") | 1)]"#,
            r#"{"a":[],"b":5}"#,
        ),
        (
            r#".a |= ((select(false) | error("x")), 2)"#,
            r#"{"a":2,"b":5}"#,
        ),
        (".a = (7, .a?)", "{\"a\":7,\"b\":5}\n{\"a\":1,\"b\":5}"),
        (".a = (7, (. | .a))", "{\"a\":7,\"b\":5}\n{\"a\":1,\"b\":5}"),
    ] {
        let (stdout, stderr, code) =
            run_jq_stdin_with_stderr(filter, "{\"a\":1,\"b\":5}\n", &["-c"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
