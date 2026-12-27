//! #9237: final `from_yaml` BOM slice — non-BOM/general-token CRLF chunk emptying, flow-depth
//! propagation, BOM-chunk root flow/block-scalar/quoted/plain shifting, UTF-8 rune `CACHE(4)` /
//! `CACHE(5)` boundaries, and go-yaml anchor/alias `is_bom(buffer, 0)` scan errors (yq v4.53.3).

use std::process::Command;

use anyhow::Result;

fn yq(args: &[&str], text: &str) -> Result<(String, Option<i32>)> {
    let out = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-n", "-o=json", "-I=0"])
        .args(args)
        .env("V", text)
        .output()?;
    Ok((
        String::from_utf8_lossy(&out.stdout).into_owned(),
        out.status.code(),
    ))
}

#[test]
#[rustfmt::skip]
fn test_from_yaml_bom_crlf_general_flow_and_anchors_9237() -> Result<()> {
    for (text, want) in [
        // Non-BOM/non-header CRLF buffer-emptying chunks and negative controls.
        ("!!str\r\n\u{feff}b", r#""b""#), ("!a\r\n\u{feff}b", r#""b""#), ("&a\r\n\u{feff}b", r#""b""#), ("!!str # c\r\n\u{feff}b", r#""b""#),
        ("&a # c\r\n\u{feff}b", r#""b""#), ("%TAG ! x:\r---\r\n\u{feff}b", r#""b""#), ("!!str\r\n\u{feff}", r#""""#), ("&a\r\n\u{feff}", "null"),
        ("%TAG ! x:\r---\r\n\u{feff}", "null"), ("!!str\r\n\u{feff}---", r#""---""#), ("!!str\r\n\u{feff}a: 1\n b: 2", r#"{"a":1,"b":2}"#), ("&a\r\n\u{feff}k: 1\n b: 2", r#"{"k":1,"b":2}"#),
        ("- \r\n\u{feff}b", r#"["b"]"#), ("? \r\n\u{feff}a", r#"{"a":null}"#), ("a: \r\n\u{feff} b", r#"{"a":"b"}"#), ("[ \r\n\u{feff}b]", r#"["b"]"#),
        ("a\r\n\u{feff}b", "\"a \u{feff}b\""), ("a: 1\r\n\u{feff}b: 2", "{\"a\":1,\"\u{feff}b\":2}"),
        // General-token CRLF chunks, UTF-8 rune CACHE(4)/CACHE(5) boundaries, and flow_depth propagation.
        ("\u{feff}- \r\n\u{feff}b", r#"["b"]"#), ("\u{feff}- \r\n\u{feff}a: 1\n b: 2", r#"[{"a":1,"b":2}]"#), ("\u{feff}-\r\r\n\u{feff}b", r#"["b"]"#), ("\u{feff}- # c\u{2028}\r\n\u{feff}b", r#"["b"]"#),
        ("\u{feff}? \r\n\u{feff}a", r#"{"a":null}"#), ("\u{feff}?\r\r\n\u{feff}a", r#"{"a":null}"#), ("\u{feff}? # c\r\n\u{feff}a", r#"{"a":null}"#), ("\u{feff}a: \r\n\u{feff} b", r#"{"a":"b"}"#),
        ("\u{feff}a:\t\r\n\u{feff}b", r#"{"a":"b"}"#), ("\u{feff}a: # c\r\n\u{feff} b", r#"{"a":"b"}"#), ("\u{feff}\"a\": \r\n\u{feff} b", r#"{"a":"b"}"#), ("\u{feff}!!str &a\r\n\u{feff}b", r#""b""#),
        ("\u{feff}&a !!str\r\n\u{feff}b", r#""b""#), ("\u{feff}!  \r\n\u{feff}a", r#""a""#), ("\u{feff}!!seq [ \r\n\u{feff}b]", r#"["b"]"#), ("\u{feff}[ \r\n\u{feff}ab,\ncd]", r#"["ab","d"]"#),
        ("\u{feff}[ \r\n\u{feff}ab,\n cd]", r#"["ab","cd"]"#), ("\u{feff}{ \r\n\u{feff}ab: 1,\ncd: 2}", r#"{"ab":1,"d":2}"#), ("\u{feff}[1, \r\n\u{feff}ab,\ncd]", r#"[1,"ab","d"]"#), ("\u{feff}[ # c\r\n\u{feff}ab]", r#"["ab"]"#),
        ("\u{feff}[\r\t\r\n\u{feff}b]", r#"["b"]"#), ("\u{feff}[ \r\n\u{feff}# c\n\t# d\nab]", r#"["b"]"#), ("\u{feff}[ \r\n\u{feff}]", "[]"), ("\u{feff}a: [ \r\n\u{feff}ab,\ncd]", r#"{"a":["ab","d"]}"#),
        ("\u{feff}[&a 1, \r\n\u{feff}*a]", "[1,1]"), ("\u{feff}\u{feff}[ \r\n\u{feff}ab,\ncd]", r#"["ab","d"]"#), ("\u{feff}\u{feff}a: \r\n\u{feff}  b", r#"{"a":"b"}"#), ("\u{feff}\u{feff}-\r\n\u{feff}b", "[null]"),
        ("\u{feff}\u{feff}[\r \r\n\u{feff}b]", r#"["b"]"#), ("\u{feff}\u{feff}[\r\r\n\u{feff}b]", "[\"\u{feff}b\"]"), ("\u{feff}\u{feff}a: 1\r \r\n\u{feff}b: 2", r#"{"a":1,"b":2}"#), ("\u{feff}\u{feff}a: 1\r\r\n\u{feff}b: 2", r#"{"a":1,"b":2}"#),
        ("\u{feff}\u{feff}a: 1\r\n\u{feff}b: 2", r#"{"a":1}"#), ("\u{feff}\u{feff}a: 12\r\n\u{feff}b: 2", r#"{"a":12,"b":2}"#), ("\u{feff}\u{feff}a\r \r\n\u{feff}b", "\"a\\n\u{feff}b\""), ("\u{feff}\u{feff}| \r\n\u{feff}  a", r#""""#),
        ("\u{feff}\u{feff}| # c\r\n\u{feff}  a", r#""""#), ("\u{feff}\u{feff}> \r\n\u{feff}  a", r#""""#), ("\u{feff}\u{feff}|+\r\n\u{feff}  a", r#""""#), ("\u{feff}\u{feff}\"a\r\n\u{feff}b\"", "\"a \u{feff}b\""),
        // Negative CRLF controls (UTF-8 rune CACHE(4)/CACHE(5), unclosed quotes, tagged short maps).
        ("\u{feff}[\r\n\u{feff}ab,\ncd]", "[\"\u{feff}ab\",\"cd\"]"), ("\u{feff}a: 1\r\n\u{feff}b: 2", "{\"a\":1,\"\u{feff}b\":2}"), ("\u{feff}a: é\r\n\u{feff}b: 2", "{\"a\":\"é\",\"\u{feff}b\":2}"), ("\u{feff}!!str a: 1\r\n\u{feff}b: 2", "{\"a\":1,\"\u{feff}b\":2}"),
        ("&x a: 1\r\n\u{feff}b: 2", "{\"a\":1,\"\u{feff}b\":2}"), ("\u{feff}a: \"\"\r\n\u{feff}b: 2", "{\"a\":\"\",\"\u{feff}b\":2}"), ("\u{feff}a: ''\r\n\u{feff}b: 2", "{\"a\":\"\",\"\u{feff}b\":2}"), ("\u{feff}a: [1]\r\n\u{feff}b: 2", "{\"a\":[1],\"\u{feff}b\":2}"),
        ("\u{feff}? a\r\n\u{feff}: b", "{\"a\":null,\"\u{feff}\":\"b\"}"), ("\u{feff}[1]\r\n\u{feff}@bad", "[1]"), ("\u{feff}[1]\r\n\u{feff}\t# c", "[1]"), ("\u{feff}a: \"1\r\n\u{feff}2\"", "{\"a\":\"1 \u{feff}2\"}"),
        ("\u{feff}\"a\r\r\n\u{feff}b\"", "\"a\\n\u{feff}b\""), ("\u{feff}a: \"1\r\"\r\n\u{feff}b: 2", "{\"a\":\"1 \",\"\u{feff}b\":2}"),
        // BOM chunks: root flow/block-scalar/quoted/plain shifting, rune CACHE(4)/CACHE(5), and flow plain scalars.
        ("\u{feff}\r\n\u{feff}[\nab,\ncd\n]", r#"["b","d"]"#), ("\u{feff}\r\n\u{feff}[\n12,\n34\n]", "[2,4]"), ("\u{feff}\r\n\u{feff}[\n\"ab\",\n\"cd\"\n]", r#"["ab\"","cd\""]"#), ("\u{feff}\r\n\u{feff}[\n 1\n]", "[1]"),
        ("\u{feff}\r\n\u{feff}[\n 12\n]", "[12]"), ("\u{feff}\r\n\u{feff}[\n 12\n]  ", "[12]"), ("\u{feff}\r\n\u{feff}[a\n] ", r#"["a"]"#), ("\u{feff}\r\n\u{feff}[\n é\n]", r#"["é"]"#),
        ("\u{feff}\r\n\u{feff}[a\n:b]", r#"["a :b"]"#), ("\u{feff}\r\n\u{feff}[a\n:, b]   ", r#"["a :","b"]"#), ("\u{feff}\r\n\u{feff}[\n \"a\"\n ]", r#"["a"]"#), ("\u{feff}\r\n\u{feff}[\n \"\"\n]", r#"[""]"#),
        ("\u{feff}\r\n\u{feff}[\n ''\n]", r#"[""]"#), ("\u{feff}\r\n\u{feff}[a,\nbc]", r#"["a","c"]"#), ("\u{feff}\r\n\u{feff}[a\nbc]", r#"["a bc"]"#), ("\u{feff}\r\n\u{feff}[\n# c\n ab\n]", r#"["c ab"]"#),
        ("\u{feff}\r\n\u{feff}[\n# c\n ab\n ]   ", r#"["c ab"]"#), ("\u{feff}\r\n\u{feff}[\n&xyz\n]", r#"["xyz"]"#), ("\u{feff}\r\n\u{feff}{\nab: 1,\ncd: 2\n}", r#"{"b":1,"d":2}"#), ("\u{feff}\r\n\u{feff}[1]\n\t# c", "[1]"),
        ("\u{feff}\r\n\u{feff}[1]\n\t\n", "[1]"), ("\u{feff}\r\n\u{feff}[1]\n@bad", "[1]"), ("\u{feff}\r\n\u{feff}!!seq [\nab,\ncd\n]", r#"["b","d"]"#), ("\u{feff}\r\n\u{feff}!\u{2028}a", r#""a""#),
        ("\u{feff}\r\n\u{feff}!\u{2028}ab", r#""b""#), ("\u{feff}\r\n\u{feff}|\n ab\n cd", r#""ab\ncd""#), ("\u{feff}\r\n\u{feff}|\nab\ncd", r#""""#), ("\u{feff}\r\n\u{feff}|2\n  ab\n cd", r#""ab\n""#),
        ("\u{feff}\r\n\u{feff}|1\n ab\n cd", r#""ab\ncd""#), ("\u{feff}\r\n\u{feff}|\n  x\n@bad", r#""x\n""#), ("\u{feff}\r\n\u{feff}|\n  x\n\n@bad", r#""x\n""#), ("\u{feff}\r\n\u{feff}>\nab\ncd", r#""""#),
        ("\u{feff}\r\n\u{feff}|+\n  x\n\n@bad", r#""x\n\n""#), ("\u{feff}\r\n\u{feff}|\n x\nab", r#""x\n""#), ("\u{feff}\r\n\u{feff}!!str |2\n  ab\n cd", r#""ab\n""#), ("\u{feff}\r\n\u{feff}|\n@bad", r#""""#),
        ("\u{feff}\r\n\u{feff}!!str |\nab\ncd", r#""""#), ("\u{feff}\r\n\u{feff}\"a\"\n\t# c", r#""a""#), ("\u{feff}\r\n\u{feff}\"a\"\n\t", r#""a""#), ("\u{feff}\r\n\u{feff}\"a\"\n@bad", r#""a""#),
        ("\u{feff}\r\n\u{feff}'a'\n\t# c", r#""a""#), ("\u{feff}\r\n\u{feff}!!str \"a\"\n\t# c", r#""a""#), ("\u{feff}\r\n\u{feff}a # c\n\t# d", r#""a""#), ("\u{feff}\r\n\u{feff}a # c\n\t# d\n@bad", r#""a""#),
        ("\u{feff}\r\n\u{feff}a # c\n@bad", r#""a""#), ("\u{feff}\r\n\u{feff}a\nbc", r#""a bc""#), ("\u{feff}\r\n\u{feff}a\n# c\n @bad", r#""a""#), ("\u{feff}\r\n\u{feff}a\n# c\n\t# d", r#""a""#),
        ("\u{feff}\r\n\u{feff}a\n---\n @bad", r#""a""#),
        // Anchor/alias CACHE(4) rune negative controls (unread < 4 shifts buffer before &/*).
        ("\u{feff}\r\n\u{feff}&a", "null"), ("\u{feff}\r\n\u{feff}&ab", "null"), ("\u{feff}\r\n\u{feff}&a\n", "null"), ("\u{feff}\r\n\u{feff}&a\u{2028}", "null"),
        ("\u{feff}\u{feff}&a\nabc", r#""abc""#), ("\u{feff}\r\n\u{feff}a: &xy", r#"{"a":null}"#), ("\u{feff}\r\n\u{feff}a: &x\n", r#"{"a":null}"#), ("\u{feff}\r\n\u{feff}- &xy", "[null]"),
        ("\u{feff}\r\n\u{feff}[1, &a]", "[1,null]"), ("\u{feff}\r\n\u{feff}!!str &a", r#""""#), ("\u{feff}\r\n\u{feff}a: 1\n b: &x", r#"{"a":1,"b":null}"#), ("\u{feff}\r\n\u{feff}a: \"&x 1\"\n b: 2", r#"{"a":"&x 1","b":2}"#),
        ("\u{feff}\r\n\u{feff}a: x&y 1\n b: 2", r#"{"a":"x&y 1","b":2}"#), ("\u{feff}\r\n\u{feff}a: 1 # &x\n b: 2", r#"{"a":1,"b":2}"#),
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (format!("{want}\n"), Some(0)), "{text:?}");
    }
    for text in [
        // CRLF chunk emptying -> shifted col-0 errors, tagged/anchored maps, bare directives, and anchor BOM errors.
        "!!str\r\n\u{feff}&a b", "a: 1 \r\n\u{feff}b: 2", "a # c\r\n\u{feff}@bad", "\"a\"\r\n\u{feff}\t# c", "\u{feff}a: 1 \r\n\u{feff}b: 2",
        "\u{feff}a: 12\r\n\u{feff}b: 2", "\u{feff}a: é \r\n\u{feff}b: 2", "\u{feff}!!str a: 12\r\n\u{feff}b: 2", "&x a: 12\r\n\u{feff}b: 2", "\u{feff}!!str &x a: 12\r\n\u{feff}b: 2",
        "\u{feff}a: \"1\"\r\n\u{feff}b: 2", "\u{feff}a: \"\" \r\n\u{feff}b: 2", "\u{feff}a: [1] \r\n\u{feff}b: 2", "\u{feff}a: 1 # c\r\r\n\u{feff}b: 2", "\u{feff}a: \"1\r2\"\r\n\u{feff}b: 2",
        "\u{feff}a: |  \r\n\u{feff}  x", "\u{feff}- # c\r\n\u{feff}b", "\u{feff}? a \r\n\u{feff}: b", "\u{feff}[1] \r\n\u{feff}@bad", "\u{feff}[1] \r\n\u{feff}\t# c",
        "\u{feff}[&a 1, \r\n\u{feff}*a  ]", "\u{feff}%YAML 1.1\r\n\u{feff}---\na", "%TAG ! x:\r\n\u{feff}---\na", "\u{feff}\u{feff}- \r\n\u{feff}b", "\u{feff}\u{feff}- \r \r\n\u{feff}b",
        "\u{feff}\u{feff}[ \r\n\u{feff}&a 1]", "\u{feff}\u{feff}# c\u{2028}",
        // BOM-chunk flow/block-scalar/quoted/plain errors and go-yaml anchor/alias BOM scan errors.
        "\u{feff}\r\n\u{feff}[\n1,\n2\n]", "\u{feff}\r\n\u{feff}[\n \"ab\"\n]", "\u{feff}\r\n\u{feff}[\n 1\n]   ", "\u{feff}\r\n\u{feff}[\n 12\n]   ", "\u{feff}\r\n\u{feff}[\n é\n]   ",
        "\u{feff}\r\n\u{feff}[a\n]   ", "\u{feff}\r\n\u{feff}[a\n# c\n b]", "\u{feff}\r\n\u{feff}[a\n: b]", "\u{feff}\r\n\u{feff}[a\n, b]", "\u{feff}\r\n\u{feff}[a\n:\n b]",
        "\u{feff}\r\n\u{feff}[a\n:\tb]", "\u{feff}\r\n\u{feff}[a\n[1]]", "\u{feff}\r\n\u{feff}[\n \"\"\n] ", "\u{feff}\r\n\u{feff}[\n ''\n] ", "\u{feff}\r\n\u{feff}[\n# c\n ab\n]   ",
        "\u{feff}\r\n\u{feff}{\n a: 1\n}   ", "\u{feff}\r\n\u{feff}[1]\n\t", "\u{feff}\r\n\u{feff}|\n  x\n\t# c", "\u{feff}\r\n\u{feff}|\n  x\n @bad", "\u{feff}\r\n\u{feff}|\n  x\n - @bad",
        "\u{feff}\r\n\u{feff}|\n  x\n: @bad", "\u{feff}\r\n\u{feff}|\nx@bad", "\u{feff}\r\n\u{feff}|\n x\nx@bad", "\u{feff}\r\n\u{feff}\"a\"\n @bad",
        "\u{feff}\r\n\u{feff}\"a\"\n\n\t# c", "\u{feff}\r\n\u{feff}a # c\n\t# d\n @bad", "\u{feff}\r\n\u{feff}a\n # c\n @bad", "\u{feff}\r\n\u{feff}&a\nabc", "\u{feff}\r\n\u{feff}&a b",
        "\u{feff}\r\n\u{feff}&abc", "\u{feff}\r\n\u{feff}&a \u{2028}", "\u{feff}\u{feff}&a b", "\u{feff}\r\n\u{feff}a: &x 1\n b: 2", "\u{feff}\r\n\u{feff}a: &x \n",
        "\u{feff}\r\n\u{feff}[&a 1]", "\u{feff}\r\n\u{feff}!!str &a b", "\u{feff}\r\n\u{feff}a: 1\n b: &xyz",
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (String::new(), Some(1)), "{text:?}");
    }
    let no_hp = &["--header-preprocess=false", "strenv(V) | from_yaml"];
    for (text, want) in [
        ("\u{feff}\u{feff}[\nab,\ncd\n]", r#"["b","d"]"#), ("\u{feff}\u{feff}{\nab: 1,\ncd: 2\n}", r#"{"b":1,"d":2}"#), ("\u{feff}\u{feff}\"a\"\n\t# c", r#""a""#), ("\u{feff}\u{feff}a # c\n\t# d", r#""a""#),
        ("\u{feff}\u{feff}|\nab\ncd", r#""""#), ("\u{feff}\u{feff}|\n ab\n cd", r#""ab\ncd""#), ("\u{feff}\u{feff}# c\u{2028}", "null"),
    ] {
        assert_eq!(yq(no_hp, text)?, (format!("{want}\n"), Some(0)), "no-hp {text:?}");
    }
    for text in ["\u{feff}\u{feff}&a\nabc", "\u{feff}\u{feff}&a b", "\u{feff}\u{feff}[\n \"ab\"\n]"] {
        assert_eq!(yq(no_hp, text)?, (String::new(), Some(1)), "no-hp {text:?}");
    }
    Ok(())
}
