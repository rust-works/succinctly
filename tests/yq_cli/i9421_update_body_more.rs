//! #9421: navigated pipes with re-emitting stages and position reads (`path`/`parent`/`at_key`/
//! `line`/`column`), nested writes (`|=`/`=`/`+=`) whose filter/RHS re-emits, and compound
//! position-reading `error(...)` after an empty stage. Captured live from pinned yq v4.53.3
//! (and `/usr/bin/jq` 1.7.1 for jq-mode controls).

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const DOC: &str = r#"{"a":{"n":1,"o":{"p":2}},"l":[3,4]}"#;
const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_writes(filter: &str, doc: &str, args: &[&str], expected: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
    assert_eq!(
        (out.trim_end(), err.as_str(), code),
        (expected, "", 0),
        "{filter}"
    );
    Ok(())
}

fn assert_raises(filter: &str, doc: &str, args: &[&str], message: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
    let exp = format!("Error: {message}");
    assert_eq!(
        (out.as_str(), err.trim_end(), code),
        ("", exp.as_str(), 1),
        "{filter}"
    );
    Ok(())
}

#[test]
fn navigated_pipe_and_nested_write_reemit_9421() -> Result<()> {
    let yaml_doc = "a:\n  n: 1\n  o:\n    p: 2\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (".a |= [(.n | [(select(false) | [1]), path]), key]", DOC, r#"{"a":[[[],["a","n"]],"a"],"l":[3,4]}"#),
        (".a |= [(.n | [(select(false) | [key]), path]), key]", DOC, r#"{"a":[[[],["a","n"]],"a"],"l":[3,4]}"#),
        (".a |= [(.n | [(select(false) | [1]), parent | key]), key]", DOC, r#"{"a":[[[],"a"],"a"],"l":[3,4]}"#),
        (".a |= [(.n | [(select(false) | [1]), parent(0)]), key]", DOC, r#"{"a":[[[],1],"a"],"l":[3,4]}"#),
        (".a |= [(.n | [(select(false) | [1]), parent(9)]), key]", DOC, r#"{"a":[[[]],"a"],"l":[3,4]}"#),
        (".a |= [(.o | (.p | [(select(false) | [1]), path])), key]", DOC, r#"{"a":[[[],["a","o","p"]],"a"],"l":[3,4]}"#),
        (".a |= [(.o | [(select(false) | [1]), (.p | path), path]), key]", DOC, r#"{"a":[[[],["a","o","p"],["a","o"]],"a"],"l":[3,4]}"#),
        (".a |= [(.n | select(false) | [(select(false) | [1]), path]), key]", DOC, r#"{"a":[[],"a"],"l":[3,4]}"#),
        (".a |= [(.n | select(false) | path), (select(false) | [1]), key]", DOC, r#"{"a":[[],"a"],"l":[3,4]}"#),
        (".a |= [(.n | (select(false) | key)), key]", DOC, r#"{"a":["a"],"l":[3,4]}"#),
        (".a |= [(.n | [(select(false) | [1]), path] | length), key]", DOC, r#"{"a":[2,"a"],"l":[3,4]}"#),
        (".a |= [(.n | 1 | [(select(false) | [1]), key]), key]", DOC, r#"{"a":[[[]],"a"],"l":[3,4]}"#),
        (".a |= [((.n, .o) | [(select(false) | [1]), path] | select(false) | 9), key]", DOC, r#"{"a":[9,"a"],"l":[3,4]}"#),
        (".a |= [(.l[] | [(select(false) | [1]), path] | select(.[1][2] == 0) | [1]), key]", r#"{"a":{"l":[3,4]}}"#, r#"{"a":[[1],"a"]}"#),
        (".a |= [(.n | key | [(select(false) | [1]), key]), key]", DOC, r#"{"a":[[[]],"a"],"l":[3,4]}"#),
        (".a |= [(.n | key | [(select(false) | [1]), is_key]), key]", DOC, r#"{"a":[[[],true],"a"],"l":[3,4]}"#),
        (".a |= [(.n | key | [(select(false) | [1]), path]), key]", DOC, r#"{"a":[[[],["a","n"]],"a"],"l":[3,4]}"#),
        (".a |= [(.n | [(select(false) | [1]), path, line]), key]", yaml_doc, r#"{"a":[[[],["a","n"],2],"a"]}"#),
        (".a |= [(.n | [(select(false) | [1]), path, column]), key]", yaml_doc, r#"{"a":[[[],["a","n"],6],"a"]}"#),
        (".a |= [(.n | [(select(false) | [1]), path]), key]", "x: &x {n: 1}\na: *x\n", r#"{"x":{"n":1},"a":[[[],["x","n"]],"a"]}"#),
        (r#".a |= ((select(false) | 5) // (.n | [(select(false) | [1]), error(path | join("."))]))"#, DOC, r#"{"a":5,"l":[3,4]}"#),
        (r#".a |= [((select(false) | 5) // (.n | error("boom") | [(select(false) | [1]), path])), key]"#, DOC, r#"{"a":[5,"a"],"l":[3,4]}"#),
        (r#".a |= (key // (.n | [(select(false) | [1]), path, (1 - "x")]))"#, DOC, r#"{"a":"a","l":[3,4]}"#),
        (r#".a |= [(key // (.n | [(select(false) | [1]), path, (1 - "x")])), (select(false) | [1])]"#, DOC, r#"{"a":["a",[]],"l":[3,4]}"#),
        // Nested writes (`|=`, `=`, `+=`) whose own filter/RHS re-emits keep outer positions.
        (".a |= (.o |= [(select(false) | 5), key] | [.o, (.n | path)])", DOC, r#"{"a":[[5,"o"],["a","n"]],"l":[3,4]}"#),
        (".a |= (.o |= [(select(false) | [key]), key] | [.o, (.n | path), key])", DOC, r#"{"a":[[[],"o"],["a","n"],"a"],"l":[3,4]}"#),
        (".a |= (.n |= (select(false) | 5) | [.n, (.o | path)])", DOC, r#"{"a":[5,["a","o"]],"l":[3,4]}"#),
        (".a |= (.o = (select(false) | 5) | [.o, (.n | path)])", DOC, r#"{"a":[5,["a","n"]],"l":[3,4]}"#),
        (".a |= (.o = [(select(false) | 5), 2] | [.o, (.n | path)])", DOC, r#"{"a":[[5,2],["a","n"]],"l":[3,4]}"#),
        (".a |= (.n += (select(false) | 5) | [.n, (.o | path)])", DOC, r#"{"a":[6,["a","o"]],"l":[3,4]}"#),
        (".a |= (.o = [(select(false) | [key]), key] | [.o, (.n | path)])", DOC, r#"{"a":[[[],"a"],["a","n"]],"l":[3,4]}"#),
    ];
    for (filter, doc, expected) in rows {
        assert_writes(filter, doc, JSON, expected)?;
    }
    #[rustfmt::skip]
    let errs: &[(&str, &str)] = &[
        (".a |= [(.n | [(select(false) | error(key)), path]), key]", "aborted"),
        (".a |= [(.n | select(false) | error(key)), (select(false) | [1]), key]", "aborted"),
        (r#".a |= [(.n | [(select(false) | [1]), error(path | join("."))]), key]"#, "a.n"),
        (r#".a |= [(.n | error("boom") | [(select(false) | [1]), path]), key]"#, "boom"),
    ];
    for (filter, msg) in errs {
        assert_raises(filter, DOC, JSON, msg)?;
    }
    let (out, _, code) = run_yq_stdin_with_stderr(
        r#".a |= [(.n | [(select(false) | [1]), path, (1 - "x")]), key]"#,
        DOC,
        JSON,
    )?;
    assert_eq!((out.as_str(), code), ("", 1));
    Ok(())
}

#[test]
fn compound_error_of_position_after_empty_stage_aborts_9421() -> Result<()> {
    #[rustfmt::skip]
    let aborts: &[&str] = &[
        r#".a |= (select(false) | error(key + "x"))"#,
        r#".a |= [select(false) | error(key + "x") | 1]"#,
        r#".a |= ((select(false) | error(key + "x")), 2)"#,
        r#"with(.a; . = (select(false) | error(key + "x")))"#,
        r#"with(.a; . = (select(false) | error("x" + key)))"#,
        r#".a |= [select(false) | error(key + error("boom"))]"#,
        r#".a |= (select(false) | error(path | join(".")))"#,
        ".a |= (select(false) | error(parent(1) | key))",
        ".a |= (select(false) | error(line + 1))",
        ".a |= (select(false) | error(column + 1))",
        r#".a |= (select(false) | error(key // "d"))"#,
        r#".a |= (select(false) | error(key == "a"))"#,
        ".a |= (select(false) | error(key and true))",
        ".a |= (select(false) | error(key or true))",
    ];
    for filter in aborts {
        assert_raises(filter, DOC, JSON, "aborted")?;
    }
    #[rustfmt::skip]
    let controls: &[(&str, &str)] = &[
        (r#".a |= (select(false) | error((key, "x")))"#, "x"),
        (r#".a |= (select(false) | error("p-\(key)"))"#, "p-"),
        (r#".a |= [select(false) | error(error("boom") + key)]"#, "boom"),
        (r#".a |= (select(true) | error(key + "x"))"#, "ax"),
    ];
    for (filter, msg) in controls {
        assert_raises(filter, DOC, JSON, msg)?;
    }
    let (out, err, code) = run_yq_stdin_with_stderr(
        r#".a |= [select(false) | error((1 - "x") + key)]"#,
        DOC,
        JSON,
    )?;
    assert_eq!((out.as_str(), code), ("", 1));
    assert_ne!(err.trim_end(), "Error: aborted");
    assert_writes(
        r#"with(.a; .n.x = (select(false) | error(key + "x")))"#,
        DOC,
        JSON,
        DOC,
    )?;
    assert_writes(r#".r.x = (.b | error(key + "x"))"#, "r: 5\n", &[], "r: 5")
}

/// jq mode is unchanged (captured from `/usr/bin/jq` 1.7.1).
#[test]
fn jq_mode_controls_9421() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (".a |= [(.n | [(select(false) | [1]), .]), .]", r#"{"a":[[1],{"n":1,"o":{"p":2}}],"l":[3,4]}"#),
        (".a |= (.o |= [(select(false) | 5), .p] | [.o, .n])", r#"{"a":[[2],1],"l":[3,4]}"#),
        (r#".a |= (select(false) | error("x"))"#, r#"{"l":[3,4]}"#),
    ];
    for (filter, expected) in rows {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, DOC, &["-c"])?;
        assert_eq!(
            (out.trim_end(), err.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
