//! Part of #4476: remaining non-`$y` derived `del()` target shapes walked in place by
//! `yq_del_walk_expr` — `..` / `...` through `select(...)` and deriving stages, root-preserving
//! `select(...)` + deriving stages, arithmetic / comparisons / `and` / `or` / `map(...)` /
//! `filter(...)` / other `Keeps` and `Detaches` deriving stages, `select(...)` after a deriving
//! stage, metadata selections with deriving tails, and preserved runtime/type errors.
//!
//! Every expected output and error was captured live from `/Users/jky/.local/bin/yq` v4.53.3
//! (and jq refusals from `/usr/bin/jq` 1.7.1).

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin, run_yq_stdin_with_stderr};

const DOC1: &str = r#"{"a":1,"b":2,"arr":[1,2,3]}"#;
const DOC2: &str = r#"{"a":1,"b":2,"c":3,"s":"x","arr":[1,2,3],"empty_arr":[],"o":{"p":5,"q":6},"empty_o":{},"t":true,"f":false,"z":null,"nested":[[1],[],[2,3]],"nested2":[[1],[2,3],[]]}"#;
const DOC_MIX: &str = r#"{"a":1,"b":"x","c":[1,2],"d":{"k":1}}"#;
const DOC_ALIAS: &str = "a: &x\n  p: 1\n  q: 2\nb: *x\nc: 3\n";
const DOC_SCALAR_ALIAS: &str = "a: &x 1\nb: *x\nc: 2\n";
const DOC_MERGED: &str = "base: &m\n  p: 1\n  q: 2\nderived:\n  <<: *m\n  q: 20\n  r: 30\n";
const DOC_STYLED: &str = "a: \"x\"\nb: 1\n";

fn assert_yq_json_rows(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter} over {doc}"
        );
    }
    Ok(())
}

/// `..` and `...` through `select(...)` and deriving stages, over plain JSON, scalars,
/// empty containers, commas, aliases, and update self-delete scopes.
#[test]
fn test_4476_recurse_derived_del_targets() -> Result<()> {
    assert_yq_json_rows(
        DOC1,
        &[
            (
                r#"del(.. | select(type == "!!int") | tostring)"#,
                "{\"arr\":[]}\n",
            ),
            (
                "del(.. | select(. == 2) | tostring)",
                "{\"a\":1,\"arr\":[1,3]}\n",
            ),
            ("del(.. | tostring)", "{}\n"),
            ("del(.. | length)", "{}\n"),
            ("del(.. | not)", "{}\n"),
            ("del(.. | @json)", "{}\n"),
            ("del(.. | tojson)", "{}\n"),
            ("del(.. | type)", "{}\n"),
            (
                r#"del(.. | select(tag == "!!int") | tostring)"#,
                "{\"arr\":[]}\n",
            ),
            (
                r#"del(.. | select(type == "!!int") | . + 1)"#,
                "{\"arr\":[]}\n",
            ),
            (
                r#"del(.. | select(type == "!!seq") | map(.))"#,
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            ("del(.. | map(.))", "{\"a\":1,\"b\":2,\"arr\":[]}\n"),
            (
                r#"del(.. | tostring | select(. == "2"))"#,
                "{\"a\":1,\"arr\":[1,3]}\n",
            ),
            ("del(.. | tostring | select(true))", "{}\n"),
            (
                "del(.. | tostring | select(false))",
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            (
                "del((.. | select(. == 2) | tostring), .a)",
                "{\"arr\":[1,3]}\n",
            ),
            (
                "del(.a, (.. | select(. == 2) | tostring))",
                "{\"arr\":[1,3]}\n",
            ),
            ("del(.a, (.. | tostring))", "{}\n"),
            ("del((.. | tostring), .a)", "{}\n"),
            (
                r#"del(.. | select(type == "!!map") | tostring)"#,
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            (
                r#"del(.a, (.. | select(type == "!!map") | tostring))"#,
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            (
                r#"del((.. | select(type == "!!map") | tostring), .a)"#,
                "{\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            ("del(... | tostring)", "{}\n"),
            (
                r#"del(... | select(type == "!!int") | tostring)"#,
                "{\"arr\":[]}\n",
            ),
            (
                r#"del(... | select(. == "a") | tostring)"#,
                "{\"b\":2,\"arr\":[1,2,3]}\n",
            ),
        ],
    )?;

    for (doc, filter, want) in [
        ("1", "del(.. | tostring)", "1\n"),
        ("{}", "del(.. | tostring)", "{}\n"),
        ("[]", "del(.. | tostring)", "[]\n"),
        ("[1,2,3]", "del(.. | tostring)", "[]\n"),
        ("[1,2,3]", r#"del(.. | select(type == "!!int") | tostring)"#, "[]\n"),
        (r#"{"a":1,"o":{"p":2}}"#, r#"del(.. | select(type == "!!map") | tostring)"#, "{\"a\":1}\n"),
        (r#"{"a":1,"b":[2,{"c":3}]}"#, r#"del(.. | select(type == "!!int") | . + 1)"#, "{\"b\":[{}]}\n"),
        (DOC_ALIAS, "del(.. | tostring)", "{}\n"),
        (DOC_ALIAS, r#"del(.. | select(type == "!!int") | tostring)"#, "{\"a\":{},\"b\":{}}\n"),
        (DOC_ALIAS, r#"del(.. | select(type == "!!int") | . + 1)"#, "{\"a\":{},\"b\":{}}\n"),
        (DOC_ALIAS, "del(.b | .. | tostring)", "{\"a\":{\"p\":1,\"q\":2},\"c\":3}\n"),
        (DOC_ALIAS, "del((.b | .. | tostring), .c)", "{\"a\":{\"p\":1,\"q\":2}}\n"),
        (DOC_ALIAS, "del(.c, (.b | .. | tostring))", "{\"a\":{\"p\":1,\"q\":2}}\n"),
        (DOC_SCALAR_ALIAS, r#"del(.. | select(type == "!!int") | tostring)"#, "{\"b\":1}\n"),
        (DOC_SCALAR_ALIAS, "del(.. | select(. == 1) | tostring)", "{\"b\":1,\"c\":2}\n"),
        // Merged mappings (`<<: *m`): `..` / `...` skip non-own merged keys so anchor keys are
        // never corrupted.
        (
            DOC_MERGED,
            "del(.derived | .. | select(. == 1) | tostring)",
            "{\"base\":{\"p\":1,\"q\":2},\"derived\":{\"p\":1,\"q\":20,\"r\":30}}\n",
        ),
        (
            DOC_MERGED,
            ".x = 1 | del(.derived | .. | tostring)",
            "{\"base\":{\"p\":1,\"q\":2},\"x\":1}\n",
        ),
        (
            DOC_MERGED,
            "del(.derived | .. | tostring)",
            "{\"base\":{\"p\":1,\"q\":2}}\n",
        ),
        (
            DOC_MERGED,
            "del(.derived | .. | select(. == 20) | tostring)",
            "{\"base\":{\"p\":1,\"q\":2},\"derived\":{\"p\":1,\"q\":2,\"r\":30}}\n",
        ),
        (
            DOC_MERGED,
            "del(.derived | .. | select(. == 30) | tostring)",
            "{\"base\":{\"p\":1,\"q\":2},\"derived\":{\"p\":1,\"q\":20}}\n",
        ),
        (
            DOC_MERGED,
            "del(.. | select(. == 1) | tostring)",
            "{\"base\":{\"q\":2},\"derived\":{\"q\":20,\"r\":30}}\n",
        ),
        (
            DOC_MERGED,
            "del(.. | select(. == 20) | tostring)",
            "{\"base\":{\"p\":1,\"q\":2},\"derived\":{\"p\":1,\"q\":2,\"r\":30}}\n",
        ),
        (DOC_MERGED, "del(.. | tostring)", "{}\n"),
        (
            DOC_MERGED,
            "del(.derived | ... | select(. == 1) | tostring)",
            "{\"base\":{\"p\":1,\"q\":2},\"derived\":{\"p\":1,\"q\":20,\"r\":30}}\n",
        ),
        (
            DOC_MERGED,
            r#"del(.derived | ... | select(. == "p") | tostring)"#,
            "{\"base\":{\"p\":1,\"q\":2},\"derived\":{\"p\":1,\"q\":20,\"r\":30}}\n",
        ),
        (
            DOC_MERGED,
            r#"del(.derived | ... | select(. == "r") | tostring)"#,
            "{\"base\":{\"p\":1,\"q\":2},\"derived\":{\"p\":1,\"q\":20}}\n",
        ),
        // `...` mapping-key node + arithmetic: yq keeps `IsMapKey` and retargets the sibling key
        // matching the computed scalar, whereas non-arithmetic deriving stages (`tostring`, `upcase`,
        // `==`, `and`/`or`) clear `IsMapKey` and delete the original key.
        (
            r#"{"a":1,"b":2}"#,
            r#"del(... | select(. == "a") | . + "x")"#,
            "{\"a\":1,\"b\":2}\n",
        ),
        (
            r#"{"a":1,"ax":2}"#,
            r#"del(... | select(. == "a") | . + "x")"#,
            "{\"a\":1}\n",
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(.a, (... | select(. == "a") | . + "x"))"#,
            "{\"b\":2}\n",
        ),
        (
            r#"{"a":1,"ax":2}"#,
            r#"del(.a, (... | select(. == "a") | . + "x"))"#,
            "{}\n",
        ),
        (
            r#"{"a":1,"aa":2,"b":2}"#,
            r#"del(... | select(. == "a") | . * 2)"#,
            "{\"a\":1,\"b\":2}\n",
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(... | select(. == "a") | . * 2)"#,
            "{\"a\":1,\"b\":2}\n",
        ),
        (
            r#"{"a":1,"a1":2}"#,
            r#"del(... | select(. == "a") | . + 1)"#,
            "{\"a\":1}\n",
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(... | select(. == "a") | . + 1)"#,
            "{\"a\":1,\"b\":2}\n",
        ),
        (
            r#"{"a":1,"xa":2}"#,
            r#"del(... | select(. == "a") | "x" + .)"#,
            "{\"a\":1,\"xa\":2}\n",
        ),
        (
            r#"{"a":1,"ax":2}"#,
            r#"del(... | select(. == "a") | . + "x" | tostring)"#,
            "{\"a\":1}\n",
        ),
        (
            r#"{"a":1,"ax":2}"#,
            r#"del(... | select(. == "a") | tostring | . + "x")"#,
            "{\"ax\":2}\n",
        ),
        (
            r#"{"a":1,"axy":2}"#,
            r#"del(... | select(. == "a") | (. + "x") | (. + "y"))"#,
            "{\"a\":1}\n",
        ),
        (
            r#"{"a":1,"ax":2,"AX":3}"#,
            r#"del(... | select(. == "a") | (. + "x") | upcase)"#,
            "{\"a\":1,\"AX\":3}\n",
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(... | select(. == "a") | . + "x" | parent)"#,
            "",
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(... | select(. == "a") | . == "a")"#,
            "{\"b\":2}\n",
        ),
        // Retargeting on merged mappings (`<<: *m`), aliases, and nested update scopes:
        // never corrupts a merged anchor key, deletes an own override key or chained own key,
        // updates through an anchor, stops at an untouched alias, and works inside `|=`/`with`.
        (
            "base: &m\n  ax: 2\n  p: 1\nderived:\n  <<: *m\n  a: 1\n",
            r#"del(.derived | ... | select(. == "a") | . + "x")"#,
            "{\"base\":{\"ax\":2,\"p\":1},\"derived\":{\"ax\":2,\"p\":1,\"a\":1}}\n",
        ),
        (
            "base: &m\n  ax: 2\n  p: 1\nderived:\n  <<: *m\n  a: 1\n",
            r#"del(.derived | ... | select(. == "a") | . + "x" | tostring)"#,
            "{\"base\":{\"ax\":2,\"p\":1},\"derived\":{\"ax\":2,\"p\":1,\"a\":1}}\n",
        ),
        (
            "base: &m\n  ax: 2\n  p: 1\nderived:\n  <<: *m\n  a: 1\n",
            r#"del(.derived | ... | select(. == "a") | . + "x" | parent)"#,
            "{\"base\":{\"ax\":2,\"p\":1}}\n",
        ),
        (
            "base: &m\n  ax: 2\n  p: 1\nderived:\n  <<: *m\n  a: 1\n",
            r#"del(.derived | ... | select(. == "a") | . + "x" | parent(1))"#,
            "{\"base\":{\"ax\":2,\"p\":1}}\n",
        ),
        (
            "base: &m\n  ax: 2\n  p: 1\nderived:\n  <<: *m\n  a: 1\n",
            r#"del(.derived | ... | select(. == "a") | . + "x" | parent(2))"#,
            "",
        ),
        (
            "base: &m\n  ax: 2\n  p: 1\nwrap:\n  derived:\n    <<: *m\n    a: 1\n",
            r#"del(.wrap.derived | ... | select(. == "a") | . + "x" | parent(1))"#,
            "{\"base\":{\"ax\":2,\"p\":1},\"wrap\":{}}\n",
        ),
        (
            "base: &m\n  ax: 2\n  p: 1\nwrap:\n  derived:\n    <<: *m\n    a: 1\n",
            r#"del(.wrap.derived | ... | select(. == "a") | . + "x" | parent(2))"#,
            "{\"base\":{\"ax\":2,\"p\":1}}\n",
        ),
        (
            "base: &m\n  ax: 2\n  p: 1\nderived:\n  <<: *m\n  a: 1\n",
            r#"del(.base.p, (.derived | ... | select(. == "a") | . + "x"))"#,
            "{\"base\":{\"ax\":2},\"derived\":{\"ax\":2,\"a\":1}}\n",
        ),
        (
            "base: &m\n  ax: 2\n  p: 1\nderived:\n  <<: *m\n  a: 1\n  ax: 20\n",
            r#"del(.derived | ... | select(. == "a") | . + "x")"#,
            "{\"base\":{\"ax\":2,\"p\":1},\"derived\":{\"ax\":2,\"p\":1,\"a\":1}}\n",
        ),
        (
            "base: &m\n  ax: 2\n  p: 1\nderived:\n  <<: *m\n  a: 1\n  axy: 9\n",
            r#"del(.derived | ... | select(. == "a") | (. + "x") | (. + "y"))"#,
            "{\"base\":{\"ax\":2,\"p\":1},\"derived\":{\"ax\":2,\"p\":1,\"a\":1}}\n",
        ),
        (
            "base: &m\n  a: 1\n  ax: 2\nref: *m\n",
            r#"del(.base | ... | select(. == "a") | . + "x")"#,
            "{\"base\":{\"a\":1},\"ref\":{\"a\":1}}\n",
        ),
        (
            "base: &m\n  a: 1\n  ax: 2\nref: *m\n",
            r#"del(.base | ... | select(. == "a") | . + "x" | parent)"#,
            "{\"ref\":{\"a\":1,\"ax\":2}}\n",
        ),
        (
            "base: &m\n  a: 1\n  ax: 2\nref: *m\n",
            r#"del(.ref | ... | select(. == "a") | . + "x")"#,
            "{\"base\":{\"a\":1,\"ax\":2},\"ref\":{\"a\":1,\"ax\":2}}\n",
        ),
        (
            "base: &m\n  a: 1\n  ax: 2\nref: *m\n",
            r#"del(.ref | ... | select(. == "a") | . + "x" | parent)"#,
            "{\"base\":{\"a\":1,\"ax\":2},\"ref\":{\"a\":1,\"ax\":2}}\n",
        ),
        (
            "base: &m\n  a: 1\n  ax: 2\nref: *m\n",
            r#"del(... | select(. == "a") | . + "x")"#,
            "{\"base\":{\"a\":1},\"ref\":{\"a\":1}}\n",
        ),
        (
            r#"{"o":{"a":1,"ax":2},"x":3}"#,
            r#".o |= del(... | select(. == "a") | . + "x")"#,
            "{\"o\":{\"a\":1},\"x\":3}\n",
        ),
        (
            r#"{"o":{"a":1,"ax":2},"x":3}"#,
            r#"with(.o; del(... | select(. == "a") | . + "x"))"#,
            "{\"o\":{\"a\":1},\"x\":3}\n",
        ),
        (
            r#"{"o":{"a":1,"b":2},"x":3}"#,
            r#".o |= del(... | select(. == "a") | . + "x")"#,
            "{\"o\":{\"a\":1,\"b\":2},\"x\":3}\n",
        ),
        (
            r#"{"o":{"a":1,"b":2},"x":3}"#,
            r#"with(.o; del(... | select(. == "a") | . + "x"))"#,
            "{\"o\":{\"a\":1,\"b\":2},\"x\":3}\n",
        ),
        (
            DOC2,
            ".o |= del(.. | tostring)",
            "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
        ),
        (
            DOC2,
            r#".o |= del(.. | select(type == "!!int") | tostring)"#,
            "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter} over {doc}"
        );
    }
    Ok(())
}

/// Root-preserving `select(...)` + deriving stage (both truthy and falsy, in commas, and inside
/// `.o |= ...` / `with(.o; ...)` self-delete scopes).
#[test]
fn test_4476_root_select_derived_del_targets() -> Result<()> {
    assert_yq_json_rows(
        DOC1,
        &[
            (
                "del(select(.a) | tostring)",
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            (
                "del(select(.zz) | tostring)",
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            (
                "del(select(true) | tostring)",
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            (
                "del(select(false) | tostring)",
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            (
                "del((select(.a) | tostring), .b)",
                "{\"a\":1,\"arr\":[1,2,3]}\n",
            ),
            (
                "del(.b, (select(.a) | tostring))",
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            (
                "del((select(.zz) | tostring), .b)",
                "{\"a\":1,\"arr\":[1,2,3]}\n",
            ),
            (
                "del(.b, (select(.zz) | tostring))",
                "{\"a\":1,\"arr\":[1,2,3]}\n",
            ),
            (
                r#"del(select(.a) | . + {"k": 1})"#,
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
            (
                "del(select(.a) | map(.))",
                "{\"a\":1,\"b\":2,\"arr\":[1,2,3]}\n",
            ),
        ],
    )?;

    assert_yq_json_rows(
        DOC2,
        &[
            (
                ".o |= del(select(.p) | tostring)",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            (
                "with(.o; del(select(.p) | tostring))",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            (
                ".o |= del(select(.zz) | tostring)",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            (
                r#".o |= del(select(.p) | . + {"k": 1})"#,
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
        ],
    )?;
    Ok(())
}

/// Arithmetic, comparisons, `and`/`or`, `select(...)` after a deriving stage, missing operands,
/// padding inside operands, and `parent` after derived values.
#[test]
fn test_4476_arith_compare_boolean_and_post_select_del_targets() -> Result<()> {
    let no_a = "{\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_b = "{\"a\":1,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_ab = "{\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_f = "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_z = "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_o = "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let unchanged = format!("{DOC2}\n");

    assert_yq_json_rows(
        DOC2,
        &[
            // Arithmetic: left operand keeps its slot; literal left is Parentless.
            ("del(.b + 1)", no_b),
            ("del(.b - 1)", no_b),
            ("del(.b * 2)", no_b),
            ("del(.b / 1)", no_b),
            ("del(.b % 2)", no_b),
            ("del(1 + .b)", &unchanged),
            ("del(.a + .b)", no_a),
            ("del(.a, (1 + .b))", &unchanged),
            ("del((1 + .b), .a)", no_a),
            ("del(.a, (.b + 1))", no_ab),
            ("del((.b + 1), .a)", no_ab),
            ("del(.b | . + 1)", no_b),
            ("del(.b | 1 + .)", &unchanged),
            ("del((.a, .b) | . + 1)", no_ab),
            ("del((.a, .b) + 1)", no_ab),
            ("del(.a | . + 1 | . + 2)", no_a),
            ("del((.zz // .b) | . + 1)", no_b),
            ("del((.z // .b) | . + 1)", no_b),
            (
                "del(.arr | . + [1])",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            ("del(.z + 1)", no_z),
            ("del(.zz + 1)", &unchanged),
            ("del(.a, (.zz + 1))", &unchanged),
            ("del((.zz + 1), .a)", no_a),
            ("del(.a, (.zz - 1))", no_a),
            ("del(.a, (.zz * 2))", no_a),
            ("del(.b + .zz)", no_b),
            ("del(.a, (.b + .zz))", no_ab),
            ("del(.zz + .b)", no_b),
            ("del(.a, (.zz + .b))", no_ab),
            ("del(.a, (.zz + .yy))", no_a),
            (
                "del(.arr[4] + 1)",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3,null],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            (
                "del(.arr[4] + 1 | select(false))",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3,null,null],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            (r#"del(. + {"k": 1})"#, &unchanged),
            (r#"del(.a, (. + {"k": 1}))"#, &unchanged),
            (r#"del((. + {"k": 1}), .a)"#, no_a),
            // Comparisons: left operand keeps its slot; empty left inherits right node.
            ("del(.b == 2)", no_b),
            ("del(2 == .b)", &unchanged),
            ("del(.a, (2 == .b))", &unchanged),
            ("del((2 == .b), .a)", no_a),
            ("del(.a, (.b == 2))", no_ab),
            ("del(.b != 2)", no_b),
            ("del(.b > 1)", no_b),
            ("del(.a, (.zz == .b))", no_ab),
            ("del(.a, (.zz < .b))", no_ab),
            ("del(.a, (.zz == null))", &unchanged),
            ("del(.a, (.zz == .yy))", &unchanged),
            ("del(.a, (.b == .zz))", no_ab),
            (
                "del(.arr[4] == null)",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3,null],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            (
                "del(null == .arr[4])",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3,null,null],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            // Boolean `and` / `or`: left operand slot, empty-left `or` inherits right, short-circuits.
            ("del(.b and true)", no_b),
            ("del(true and .b)", &unchanged),
            ("del(.a, (true and .b))", &unchanged),
            ("del((true and .b), .a)", no_a),
            ("del(.f and .b)", no_f),
            ("del(.z and .b)", no_z),
            ("del(.a, (.zz and .b))", &unchanged),
            ("del(.a, (.zz and .arr[4]))", &unchanged),
            ("del(.b and .zz)", no_b),
            ("del(.f or .b)", no_f),
            ("del(.b or .f)", no_b),
            ("del(.a, (false or .b))", &unchanged),
            ("del(.zz or .b)", no_b),
            ("del(.a, (.zz or .b))", no_ab),
            (
                "del(.a, (.zz or .arr[4]))",
                "{\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3,null],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            ("del(.a, (.zz or true))", &unchanged),
            ("del(.a, (.zz or .yy))", &unchanged),
            ("del(.f and error(\"boom\"))", no_f),
            (
                "del(.t or error(\"boom\"))",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            ("del(.f and .arr[4])", no_f),
            (
                "del(.t and .arr[4])",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3,null,null],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            (
                "del(.f or .arr[4])",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3,null,null],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            // `select(...)` after a deriving stage.
            ("del(.a | tostring | select(true))", no_a),
            ("del(.a | tostring | select(false))", &unchanged),
            (r#"del(.a | tostring | select(. == "1"))"#, no_a),
            (r#"del(.a | tostring | select(. == "2"))"#, &unchanged),
            ("del(.b + 1 | select(. == 3))", no_b),
            ("del(.b + 1 | select(. == 9))", &unchanged),
            (
                "del(.arr[] | select(. > 1) | . + 1 | select(. > 3))",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            (
                "del(.arr[] | . + 1 | select(. > 2))",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            ("del((.b and true) | select(.))", no_b),
            ("del((.f and true) | select(.))", &unchanged),
            ("del((.f and true) | select(not))", no_f),
            ("del(.b, (. | tostring | select(false)))", no_b),
            ("del(.b, (. | tostring | select(true)))", &unchanged),
            // Empty-context operand re-emission inside binary operators (may synthesize `If`).
            ("del(((1 | select(false)) // .zz) + .b)", no_b),
            ("del(((1 | select(false)) == .zz) or .b)", &unchanged),
            ("del(((1 | select(false)) as $x | $x) + .b)", no_b),
            ("del(.a, (((1 | select(false)) // .zz) + 1))", &unchanged),
            ("del(.a, (((1 | select(false)) == .zz) or false))", &unchanged),
            ("del(.a, (((1 | select(false)) as $x | $x) + 1))", &unchanged),
            // `parent` after derived values.
            ("del(.o.p + 1 | parent)", no_o),
            ("del(.o.p | tostring | parent)", no_o),
            (
                ".o |= del(.p + 1)",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
        ],
    )?;

    // In yq, `"x" + 1` concatenates to `"x1"` and deletes `.b`.
    assert_yq_json_rows(
        DOC_MIX,
        &[
            ("del(.b + 1)", "{\"a\":1,\"c\":[1,2],\"d\":{\"k\":1}}\n"),
            ("del((.a, .b) | . + 1)", "{\"c\":[1,2],\"d\":{\"k\":1}}\n"),
            ("del(.b * 2)", "{\"a\":1,\"c\":[1,2],\"d\":{\"k\":1}}\n"),
            ("del((.a, .c) | . + 1)", "{\"b\":\"x\",\"d\":{\"k\":1}}\n"),
        ],
    )?;
    Ok(())
}

/// `map(...)`, `filter(...)`, and other `Keeps`/`Detaches` deriving builtins and formats.
#[test]
fn test_4476_map_filter_and_other_deriving_stages() -> Result<()> {
    let unchanged = format!("{DOC2}\n");
    let no_a = "{\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_b = "{\"a\":1,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_s = "{\"a\":1,\"b\":2,\"c\":3,\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_arr = "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_empty_arr = "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_o = "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_empty_o = "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";
    let no_z = "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n";

    assert_yq_json_rows(
        DOC2,
        &[
            // `map(...)`: detaches non-empty containers, keeps scalars/empty/null, vivifies null.
            ("del(.arr | map(.))", &unchanged),
            ("del(.o | map(.))", &unchanged),
            ("del(.empty_arr | map(.))", no_empty_arr),
            ("del(.empty_o | map(.))", no_empty_o),
            ("del(.b | map(.))", no_b),
            ("del(.z | map(.))", no_z),
            ("del(.b | map(error(\"boom\")))", no_b),
            ("del(.empty_arr | map(error(\"boom\")))", no_empty_arr),
            ("del(.z | map(error(\"boom\")))", no_z),
            (
                "del(.z | map(.) | select(false))",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":[],\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            ("del(.a, (.arr | map(.)))", &unchanged),
            ("del((.arr | map(.)), .a)", no_a),
            (
                "del(.a, (.empty_arr | map(.)))",
                "{\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            ("del(.nested[] | map(.))", &unchanged),
            (
                "del(.nested2[] | map(.))",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":null,\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3]]}\n",
            ),
            ("del(.arr | map(.) | parent)", &unchanged),
            ("del(.empty_arr | map(.) | parent)", ""),
            // `filter(...)`: always Parentless, vivifies null, unwraps `[.[] | select(cond)]`.
            ("del(.arr | filter(. > 1))", &unchanged),
            ("del(.empty_arr | filter(. > 1))", &unchanged),
            ("del(.b | filter(. > 1))", &unchanged),
            ("del(.a, (.arr | filter(. > 1)))", &unchanged),
            ("del((.arr | filter(. > 1)), .a)", no_a),
            (
                "del(.a, (.arr | filter(. > 1) | select(length == 3)))",
                no_a,
            ),
            (
                "del(.a, (.arr | filter(. > 1) | select(length == 2)))",
                &unchanged,
            ),
            (
                "del(.a, (.z | filter(. > 1)))",
                "{\"a\":1,\"b\":2,\"c\":3,\"s\":\"x\",\"arr\":[1,2,3],\"empty_arr\":[],\"o\":{\"p\":5,\"q\":6},\"empty_o\":{},\"t\":true,\"f\":false,\"z\":[],\"nested\":[[1],[],[2,3]],\"nested2\":[[1],[2,3],[]]}\n",
            ),
            // Other `Keeps` and `Detaches` deriving stages & formats.
            ("del(.arr | sort)", no_arr),
            ("del(.arr | sort_by(.))", no_arr),
            ("del(.arr | reverse)", no_arr),
            ("del(.arr | unique)", no_arr),
            ("del(.arr | unique_by(.))", no_arr),
            ("del(.s | upcase)", no_s),
            ("del(.s | downcase)", no_s),
            ("del(.s | trim)", no_s),
            (r#"del(.s | split(","))"#, no_s),
            (r#"del(.arr | join(","))"#, no_arr),
            (r#"del(.s | sub("x"; "y"))"#, no_s),
            (r#"del(.s | match("x"))"#, no_s),
            (r#"del(.s | capture("(?<a>x)"))"#, no_s),
            (r#"del(.s | test("x"))"#, no_s),
            (r#"del(.s | contains("x"))"#, no_s),
            (r#"del(.o | has("p"))"#, no_o),
            ("del(.o | to_entries)", no_o),
            ("del(.o | to_entries | from_entries)", no_o),
            ("del(.o | with_entries(.))", &unchanged),
            ("del(.a, (.o | with_entries(.)))", &unchanged),
            ("del((.o | with_entries(.)), .a)", no_a),
            (r#"del(.o | pick(["p"]))"#, no_o),
            (r#"del(.o | omit(["p"]))"#, no_o),
            (r#"del(.o | pick(["p"]) | select(has("p")))"#, no_o),
            (r#"del(.o | pick(["p"]) | select(has("q")))"#, &unchanged),
            (r#"del(.o | omit(["p"]) | select(has("q")))"#, no_o),
            (r#"del(.o | omit(["p"]) | select(has("p")))"#, &unchanged),
            ("del(.arr | pick([0]))", no_arr),
            ("del(.arr | omit([0]))", no_arr),
            ("del(.arr | contains([1]))", no_arr),
            (r#"del(.o | contains({"p": 5}))"#, no_o),
            ("del(.o | keys)", &unchanged),
            ("del(.arr | any)", no_arr),
            ("del(.arr | all)", no_arr),
            ("del(.arr | any_c(. > 2))", no_arr),
            ("del(.arr | all_c(. > 0))", no_arr),
            ("del(.b | tonumber)", no_b),
            ("del(.s | @base64)", no_s),
            ("del(.s | @uri)", no_s),
            ("del(.s | @sh)", no_s),
            ("del(.o | @props)", no_o),
            ("del(.o | @yaml)", no_o),
            ("del(.a | to_json)", no_a),
            ("del(.a | to_yaml)", no_a),
        ],
    )?;

    // Padding inside `map(...)` / `filter(...)` persists on `doc`, and `from_yaml` / `from_json`
    // keep slot.
    for (doc, filter, want) in [
        (
            r#"{"arr":[[1],[2]]}"#,
            "del(.arr | map(.[3]) | select(false))",
            "{\"arr\":[[1,null,null,null],[2,null,null,null]]}\n",
        ),
        (
            r#"{"arr":[[1],[2]]}"#,
            "del(.arr | filter(.[3]) | select(false))",
            "{\"arr\":[[1,null,null,null],[2,null,null,null]]}\n",
        ),
        (
            r#"{"arr":[[1],[2]]}"#,
            "del(.arr | filter(.[3] == null) | select(false))",
            "{\"arr\":[[1,null,null,null],[2,null,null,null]]}\n",
        ),
        (r#"{"s":"a: 1"}"#, "del(.s | from_yaml)", "{}\n"),
        (r#"{"s":"{\"k\":1}"}"#, "del(.s | from_json)", "{}\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter} over {doc}"
        );
    }

    // Metadata selection with a deriving tail (`+`, `map`, `tostring`).
    for (filter, want) in [
        (r#"del(.. | select(style == "double") | . + "z")"#, "b: 1\n"),
        (r#"del(.. | select(style == "double") | map(.))"#, "b: 1\n"),
        (r#"del(.[] | select(style == "") | . + 1)"#, "a: \"x\"\n"),
        (r#"del(.. | select(style == "") | tostring)"#, "a: \"x\"\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC_STYLED, &[])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Genuine type/runtime errors inside deriving stages still raise as in yq v4.53.3 (never
/// silently dropped by a syntactic rewrite).
#[test]
fn test_4476_deriving_stage_errors_still_raise() -> Result<()> {
    for (doc, filter) in [
        (DOC2, "del(.b | . + [1])"),
        (DOC2, r#"del(.a | error("boom"))"#),
        (DOC2, "del(.s | tonumber)"),
        (DOC2, "del(.a | upcase)"),
        (DOC2, "del(.a | downcase)"),
        (DOC2, "del(.a | trim)"),
        (DOC2, r#"del(.a | split(","))"#),
        (DOC2, r#"del(.a | join(","))"#),
        (DOC2, "del(.a | sort)"),
        (DOC2, "del(.a | reverse)"),
        (DOC2, "del(.a | unique)"),
        (DOC2, "del(.a | to_entries)"),
        (DOC2, "del(.o | from_entries)"),
        (DOC2, "del(.a | with_entries(.))"),
        (DOC2, r#"del(.a | pick(["a"]))"#),
        (DOC2, "del(.arr | map(. + [1]))"),
        (DOC2, r#"del(.arr | map(error("boom")))"#),
        (DOC2, r#"del(.arr | filter(error("boom")))"#),
        (DOC2, "del(1 + .arr[4])"),
        (DOC1, "del(.. | . + 1)"),
        (DOC_MIX, "del(.b - 1)"),
        (DOC_MIX, "del(.a + .c)"),
        (DOC_MIX, "del((.a, .b) | . - 1)"),
        (DOC_MIX, "del(.d + 1)"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter} over {doc}");
        assert_ne!(err, "", "expected error stderr for {filter}");
    }

    // Metadata selection matching the root map followed by `. + 1` still raises, as in yq.
    let (out, err, code) =
        run_yq_stdin_with_stderr(r#"del(.. | select(style == "") | . + 1)"#, DOC_STYLED, &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "stderr={err}");
    assert_ne!(err, "");
    Ok(())
}

/// jq mode is strictly untouched: every derived `del(...)` target still raises jq's
/// `Invalid path expression` (captured from jq 1.7.1).
#[test]
fn test_4476_jq_mode_still_refuses_derived_del_targets() -> Result<()> {
    for filter in [
        "del(.. | tostring)",
        r#"del(.. | select(type == "number") | tostring)"#,
        "del(select(.a) | tostring)",
        "del(.b + 1)",
        "del(.arr[] | select(. > 1) | . + 1)",
        "del(.arr | map(.))",
        "del(.a | tostring | select(true))",
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, DOC1, &["-c"])?;
        assert_eq!((out.as_str(), code), ("", 5), "{filter}: {err}");
        assert!(err.contains("Invalid path expression"), "{filter}: {err}");
    }

    // Sanity check `run_yq_stdin` import is exercised alongside `run_yq_stdin_with_stderr`.
    let (out, code) = run_yq_stdin(
        "del(.. | select(. == 2) | tostring)",
        DOC1,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((out.as_str(), code), ("{\"a\":1,\"arr\":[1,3]}\n", 0));
    Ok(())
}
