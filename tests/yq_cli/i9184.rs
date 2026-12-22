//! #9184: in yq, an absent-key traversal of a bound variable inside `+`, `and`, `or`, or `!=`
//! after an empty stage yields nothing, and a `. as $v` bound inside an update keeps its document
//! position (`path`, `key`, `line`, `column`) across empty-stage re-emits, chained empty stages,
//! and comma branches. Captured live from pinned `yq` v4.53.3 (`-o=json -I=0`) and `/usr/bin/jq` 1.7.1.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const ROOT: &str = "a: 1\nl: [1, 2]\nm: {p: 1}\n";
const ROOT_NULL: &str = "a: 1\nl: [1, 2]\nm: {p: 1}\nn: null\n";
const JSON_ROOT: &str = r#"{"a":1,"l":[1,2],"m":{"p":1}}"#;
const Y2J: &[&str] = &["-o=json", "-I=0"];
const J2J: &[&str] = &["-p=json", "-o=json", "-I=0"];

fn check(input: &str, flags: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

fn check_err(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, ROOT, Y2J)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", *expected, 1),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn absent_key_on_bound_var_after_empty_stage_yields_nothing_9184() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        // Issue repro rows, symmetric `+`, chained `+`, and read-only `and`/`or`/`!=`.
        (". as $v | select(false) | ($v.zz + 1)", ""),
        (". as $v | select(false) | (1 + $v.zz)", ""),
        (". as $v | select(false) | ($v.m.zz + 1)", ""),
        (". as $v | select(false) | ($v.zz + (1, error(\"boom\")))", ""),
        (".m |= (. as $v | select(false) | ($v.zz + 1))", "{\"a\":1,\"l\":[1,2],\"m\":{\"p\":1}}\n"),
        ("select(false) | ((1 | select(false)) + 2)", ""),
        ("select(false) | (2 + (1 | select(false)))", ""),
        (". as $v | select(false) | (($v.zz + 1) | 10)", "10\n"),
        (". as $v | select(false) | ($v.zz and true)", ""),
        (". as $v | select(false) | ($v.zz or true)", ""),
        (". as $v | select(false) | ($v.zz != null)", ""),
        (". as $v | select(false) | (($v.zz == null) and true)", ""),
        // Controls that must still answer as in yq.
        (". as $v | ($v.zz + 1)", "1\n"),
        (". as $v | select(false) | ($v.a + 1)", "2\n"),
        (". as $v | select(false) | ($v.l[9] + 1)", "1\n"),
        (". as $v | select(false) | $v.zz", "null\n"),
        (". as $v | select(false) | ($v.zz // 9)", "9\n"),
        (". as $v | select(false) | ($v.zz == null)", "true\n"),
        (". as $v | select(false) | ($v.zz | . + 1)", "1\n"),
        (".m |= (. as $v | (.zz | $v.zz + 1))", "{\"a\":1,\"l\":[1,2],\"m\":1}\n"),
        (". as $v | select(false) | (($v.zz, 2) + 10)", "12\n"),
    ];
    check(ROOT, Y2J, rows)?;
    #[rustfmt::skip]
    let errs: &[(&str, &str)] = &[
        (". as $v | select(false) | (error(\"boom\") + $v.zz)", "Error: boom"),
        (". as $v | select(false) | ((1, error(\"boom\")) + $v.zz)", "Error: boom"),
    ];
    check_err(errs)?;
    #[rustfmt::skip]
    let null_rows: &[(&str, &str)] = &[
        (". as $v | select(false) | ($v.n + 1)", "1\n"),
        (". as $v | select(false) | ($v.n and true)", "false\n"),
        (". as $v | select(false) | ($v.n or true)", "true\n"),
        (". as $v | select(false) | ($v.n != null)", "false\n"),
    ];
    check(ROOT_NULL, Y2J, null_rows)
}

#[test]
fn var_bound_in_update_keeps_position_and_line_column_9184() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        // All four issue repro rows + direct/nested update position reads.
        (".m |= (. as $v | (.zz | $v | line))", "{\"a\":1,\"l\":[1,2],\"m\":3}\n"),
        (".m |= (. as $v | (.zz | [$v | line, column]))", "{\"a\":1,\"l\":[1,2],\"m\":[3,0]}\n"),
        (".m |= (. as $v | [$v | line, column, path])", "{\"a\":1,\"l\":[1,2],\"m\":[3,4,[\"m\"]]}\n"),
        (".m |= (. as $v | (.zz | [$v | path]))", "{\"a\":1,\"l\":[1,2],\"m\":[[\"m\"]]}\n"),
        (".m |= (. as $v | $v | key)", "{\"a\":1,\"l\":[1,2],\"m\":\"m\"}\n"),
        (".m |= (. as $v | {\"x\": ($v | path)})", "{\"a\":1,\"l\":[1,2],\"m\":{\"x\":[\"m\"]}}\n"),
        (".l[] |= (. as $v | [$v | key, path, line, column])", "{\"a\":1,\"l\":[[0,[\"l\",0],2,5],[1,[\"l\",1],2,8]],\"m\":{\"p\":1}}\n"),
        // Empty-stage re-emits, chained empty stages, prefetches, and comma branches.
        (".m |= (. as $v | select(false) | ($v | [key, path, line, column]))", "{\"a\":1,\"l\":[1,2],\"m\":[\"m\",[\"m\"],3,4]}\n"),
        (".m |= (. as $v | {\"x\": (select(false) | ($v | path))})", "{\"a\":1,\"l\":[1,2],\"m\":{\"x\":[\"m\"]}}\n"),
        (".m |= (. as $v | [(select(false) | ($v | path)), (select(false) | 1)])", "{\"a\":1,\"l\":[1,2],\"m\":[[\"m\"],1]}\n"),
        (".m |= (. as $v | (select(false) | 1) | ($v | path))", "{\"a\":1,\"l\":[1,2],\"m\":[\"m\"]}\n"),
        (".m |= ((. as $v | select(false) | $v) | [key, path, line])", "{\"a\":1,\"l\":[1,2],\"m\":[\"m\",[\"m\"],3]}\n"),
        (".m |= ((. as $v | select(false) | 1) | select(false))", "{\"a\":1,\"l\":[1,2],\"m\":{\"p\":1}}\n"),
        (".m |= (. as $v | select(false) | (($v.zz + 1) | ($v | line)))", "{\"a\":1,\"l\":[1,2],\"m\":3}\n"),
        (".m |= (. as $v | {\"x\": (select(false) | (($v.zz + 1) | ($v | line)))})", "{\"a\":1,\"l\":[1,2],\"m\":{\"x\":3}}\n"),
        (".m |= (. as $v | ((select(false) | [key]), line))", "{\"a\":1,\"l\":[1,2],\"m\":[]}\n"),
        (".m |= (. as $v | ((select(false) | ($v | path)), line))", "{\"a\":1,\"l\":[1,2],\"m\":[\"m\"]}\n"),
        (".m |= (. as $v | ((select(false) | $v.zz + 1), ($v | path)))", "{\"a\":1,\"l\":[1,2],\"m\":[\"m\"]}\n"),
        (".m |= (. as $v | ((.p | 1 | select(false)), ($v | path)))", "{\"a\":1,\"l\":[1,2],\"m\":[\"m\"]}\n"),
        (".m |= (. as $v | ((.p | 1), ($v | path)))", "{\"a\":1,\"l\":[1,2],\"m\":1}\n"),
        (".m |= (. as $v | select(false) | (($v | key) + \"x\"))", "{\"a\":1,\"l\":[1,2],\"m\":\"mx\"}\n"),
        (".m |= (. as $v | select(false) | (($v.zz | key) + \"x\"))", "{\"a\":1,\"l\":[1,2],\"m\":{\"p\":1}}\n"),
        (".m |= (. as $v | select(false) | ($v.p + 1) | path)", "{\"a\":1,\"l\":[1,2],\"m\":[\"m\",\"p\"]}\n"),
        (".a |= (. as $v | (.zz | $v | [key, path, line, column]))", "{\"a\":[\"a\",[\"a\"],1,4],\"l\":[1,2],\"m\":{\"p\":1}}\n"),
        (".m | (. as $v | select(false) | ($v | [key, path, line]))", "[\"m\",[\"m\"],3]\n"),
        ("with(.m; . as $v | . = (select(false) | (1 as $x | [$x])[0] | path))", "{\"a\":1,\"l\":[1,2],\"m\":{\"p\":1}}\n"),
        ("with(.m; . as $v | . = (select(false) | ($v | path)))", "{\"a\":1,\"l\":[1,2],\"m\":[\"m\"]}\n"),
    ];
    check(ROOT, Y2J, rows)?;
    #[rustfmt::skip]
    let errs: &[(&str, &str)] = &[
        (".m |= (. as $v | {\"x\": (select(false) | ($v | error(key)))})", "Error: m"),
        (".m |= (. as $v | ((select(false) | ($v | error(key))), line))", "Error: m"),
        (".m |= (. as $v | ((select(false) | $v), line) | error(key))", "Error: m"),
        ("with(.m; . as $v | . = (select(false) | (error(\"boom\") as $x | [$x])[0] | path))", "Error: boom"),
    ];
    check_err(errs)?;
    #[rustfmt::skip]
    let json_rows: &[(&str, &str)] = &[
        (".m |= (. as $v | [$v | line, column, path])", "{\"a\":1,\"l\":[1,2],\"m\":[0,0,[\"m\"]]}\n"),
    ];
    check(JSON_ROOT, J2J, json_rows)?;
    #[rustfmt::skip]
    let jq_rows: &[(&str, &str)] = &[
        (". as $v | select(false) | ($v.zz + 1)", ""),
        (".m |= (. as $v | select(false) | ($v.zz + 1))", "{\"a\":1,\"l\":[1,2]}\n"),
    ];
    for (filter, expected) in jq_rows {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, JSON_ROOT, &["-c"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
