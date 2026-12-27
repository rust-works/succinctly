//! #9237: additional `from_yaml` / YAML BOM, CRLF buffer-emptying, comment-block tab
//! continuation, root plain-scalar tab, later-document scanner, and dedented indicator checks,
//! verified live against yq v4.53.3.

use std::process::Command;

use anyhow::Result;

use crate::run_yq_stdin;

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
fn test_from_yaml_bom_double_crlf_and_comment_continuations_9237() -> Result<()> {
    for (text, want) in [
        // Double-BOM CRLF chunks that empty go-yaml's buffer before a third BOM.
        ("\u{feff}\u{feff}\r\n\u{feff}b", r#""b""#),
        ("\u{feff}\u{feff} \r\n\u{feff}b", r#""b""#),
        ("\u{feff}\u{feff}\r \r\n\u{feff}b", r#""b""#),
        ("\u{feff}\u{feff}\u{2028} \r\n\u{feff}b", r#""b""#),
        ("\u{feff}\u{feff}\r\t\r\n\u{feff}b", r#""b""#),
        ("\u{feff}\u{feff}# c\u{2028} \r\n\u{feff}b", r#""b""#),
        ("\u{feff}\u{feff}\r\n\u{feff}\nabc", r#""bc""#),
        ("\u{feff}\u{feff} \r\n\u{feff}---", r#""---""#),
        ("\u{feff}\u{feff} \r\n\u{feff}# c\n\t# d\nabc", r#""bc""#),
        ("---\n\u{feff}\u{feff}\r\n\u{feff}b", r#""b""#),
        ("---\n\u{feff}\u{feff}\r\n\u{feff}", "null"),
        // Negative controls where go-yaml's buffer did not empty on CRLF.
        ("\u{feff}\u{feff}\r\r\n\u{feff}b", "\"\u{feff}b\""),
        ("\u{feff}\u{feff}\u{2028}\r\n\u{feff}b", "\"\u{feff}b\""),
        ("\u{feff}\u{feff}# c\r\n\u{feff}b", "\"\u{feff}b\""),
        ("\u{feff}\u{feff}# c\r \r\n\u{feff}b", "\"\u{feff}b\""),
        ("\u{feff}\u{feff}# c\r# d\r\n\u{feff}b", "\"\u{feff}b\""),
        ("---\n\u{feff}\u{feff}\r\r\n\u{feff}b", "\"\u{feff}b\""),
        // Bare sequence-item inline comments + tab-led comment continuations.
        ("- # c\n\t# d\n- a", r#"[null,"a"]"#), ("- # c\n \t# d\n- a", r#"[null,"a"]"#),
        ("- # c\n\t\n# d\n- a", r#"[null,"a"]"#), ("- # c\n\t# d\n  a", r#"["a"]"#),
        ("- # c\n\t\n# d\n  a", r#"["a"]"#), ("- # c\n\t# d\n  a: 1", r#"[{"a":1}]"#),
        ("- # c\n\t# d\n  - a", r#"[["a"]]"#), ("- # c\n\t# d\n  !!str\n- a", r#"["","a"]"#),
        ("-\n# c\n\t# d\n  !!str\n- a", r#"["","a"]"#), ("- # c\n\t# d\n|\n  x", r#"["x"]"#),
        ("- # c\n\t# d", "[null]"), ("- - # c\n\t# d\n  - a", r#"[[null,"a"]]"#),
        ("\u{feff}- # c\n\t# d\n- a", r#"[null,"a"]"#),
        ("k:\n  - # c\n\t# d\n  - a", r#"{"k":[null,"a"]}"#),
        ("? - # c\n\t# d\n  - a\n: 1", r#"{"":1}"#),
        ("? k\n: - # c\n\t# d\n  - a", r#"{"k":[null,"a"]}"#),
        ("--- - # c\n\t# d\n- a", r#"[null,"a"]"#), ("  --- # c\n\t# d\na", r#""a""#),
        ("---\n  --- # c\n\t# d\na", r#""a""#), ("  --- - # c\n\t# d\n- a", r#"[null,"a"]"#),
        ("# h\n  --- # c\n\t# d\na", r#""a""#), ("# h\n--- - # c\n\t# d\n- a", r#"[null,"a"]"#),
        ("a: \"1\" # c\n# d\n\t# e\nb: 2", r#"{"a":"1","b":2}"#),
        ("a: 1 # c\n# d\n\t# e\nb: 2", r#"{"a":1,"b":2}"#),
        // Root plain scalars followed by tab-only or tab-comment lines.
        ("a\n\t# d", r#""a""#), ("\u{feff}a\n\t# d", r#""a""#),
        ("\u{feff}a\n\t\n", r#""a""#), ("\u{feff}  a\n\t# c", r#""a""#),
        ("a\n\t# c\n\t# d", r#""a""#), ("\u{feff}a\n\t# c\nb", r#""a""#),
        // Later-document scanner comment-block and directive tab continuations.
        ("a: 1\n---\n# c\n\t# d\n[1", r#"{"a":1}"#),
        ("a: 1\n---\n# c\n\t\n# d\n[1", r#"{"a":1}"#),
        ("a: 1\n--- # c\n\t# d\n[1", r#"{"a":1}"#),
        ("a: 1\n--- # c\n\t\n# d\n[1", r#"{"a":1}"#),
        ("a: 1\n--- b\n# c\n\t\n# d\n[1", r#"{"a":1}"#),
        ("a: 1\n--- \"b\"\n# c\n\t\n# d\n[1", r#"{"a":1}"#),
        ("a: 1\n--- &p\n# c\n\t\n# d\n[1", r#"{"a":1}"#),
        ("a: 1\n--- |\n  x\n# c\n\t\n# d\n[1", r#"{"a":1}"#),
        ("a: 1\n...\n# c\n\t\n# d\n---\n[1", r#"{"a":1}"#),
        ("a: 1\n...\n%YAML 1.1\n\t\n---\n[1", r#"{"a":1}"#),
        ("a: 1\n...\n%YAML 1.1 # c\n\t# d\n---\n[1", r#"{"a":1}"#),
        ("a: 1\n...\n%YAML 1.1\n\t# c\n\t# d\n---\n[1", r#"{"a":1}"#),
        ("a: 1\n...\n%YAML 1.1\r\n\t\r\n---\n[1", r#"{"a":1}"#),
        ("a: 1\n...\n%YAML 1.1\r\n\t# c\r\n---\n[1", r#"{"a":1}"#),
        ("a: 1\n...\n%YAML 1.1 # c\r\n\t# d\r\n---\n[1", r#"{"a":1}"#),
        ("a: 1\n...\n%TAG ! x:\r\n\t\r\n---\n[1", r#"{"a":1}"#),
        // Unseparated second root with dedented block indicators.
        ("\u{feff}  a: 1\n: b", r#"{"a":1}"#), ("  a: 1\n: b", r#"{"a":1}"#),
        ("\u{feff}  a:\n    b: 1\n : c", r#"{"a":{"b":1}}"#),
        ("\u{feff}  ? a\n: c", r#"{"a":null}"#), ("\u{feff}  a: 1\n:\t# c", r#"{"a":1}"#),
        ("\u{feff}  a: 1\n?\t# c", r#"{"a":1}"#),
        ("\u{feff}  a: 1\n- # c\n\t# d", r#"{"a":1}"#),
        ("\u{feff}  a: 1\n: ", r#"{"a":1}"#), ("\u{feff}  a: 1\n:\u{2028}b", r#"{"a":1}"#),
        ("\u{feff}  a: 1\n: \u{2028}b", r#"{"a":1}"#), ("\u{feff}  a: 1\n-\u{2028}b", r#"{"a":1}"#),
        ("%YAML 1.1\n---\n  a: 1\n: b", r#"{"a":1}"#),
        ("\u{feff}%YAML 1.1\n---\n  a: 1\n: b", r#"{"a":1}"#),
        ("%TAG ! x:\n---\n  a: 1\n: b", r#"{"a":1}"#),
        ("# c\n\t# d\n  a: 1\n: b", r#"{"a":1}"#),
        ("\u{feff}# c\n\t# d\n  a: 1\n: b", r#"{"a":1}"#),
        ("\u{feff}# c\n\t\n# d\n  a: 1\n: b", r#"{"a":1}"#),
        (" ---\n  a: 1\n : b", r#"{"a":1}"#), (" %YAML 1.1\n  a: 1\n : b", r#"{"a":1}"#),
        ("\t---\n  a: 1\n: b", r#"{"a":1}"#), ("\t%YAML 1.1\n  a: 1\n: b", r#"{"a":1}"#),
        (" ---\n\u{feff}  a: 1\n : b", r#"{"a":1}"#),
        ("\u{feff}\r\n\u{feff}? a\nx: b", r#"{"a":"b"}"#),
        ("\u{feff}\r\n\u{feff}a: 1\n b: 2", r#"{"a":1,"b":2}"#),
        ("\u{feff}\r\n\u{feff}- a\nx- b", r#"["a","b"]"#),
        ("\u{feff}\u{feff}? a\n: b", r#"{"a":null}"#),
        ("\u{feff}\u{feff}a: 1\n: b", r#"{"a":1}"#),
        ("\u{feff}\r\n\u{feff}a: 1\n  b", r#"{"a":"1 b"}"#),
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (format!("{want}\n"), Some(0)), "{text:?}");
    }
    for text in [
        "\u{feff}\u{feff}\r\n\u{feff}", "\u{feff}\u{feff}\t\r\n\u{feff}b",
        "\u{feff}\u{feff}\r \t\r\n\u{feff}b", "- # c\n\t\n- a", "- # c\u{2028}\t# d\n- a",
        "- &a # c\n\t# d\n- b", "- !!str # c\n\t# d\n- b", "- x # c\n\t# d\n- y",
        "- \"x\" # c\n\t# d\n- y", "a: # c\n\t# d\nb: 2", "a: 1 # c\n\t# d\nb: 2",
        "a: 1 # c\n \t# d\nb: 2", "a: \"1\" # c\n\t# d\nb: 2", "a: {x: 1} # c\n\t# d\nb: 2",
        "a: &x 1\nb: *x # c\n\t# d\nc: 2", "? # c\n\t# d\n  a\n: 1",
        "- ? # c\n\t# d\n  a\n  : 1", "\u{feff}  --- # c\n\t# d\na", "a # c\n\t# d\n",
        "\"a\" # c\n\t# d\n", "a\n\t# c\n\t\n", "\u{feff}\"a\"\n\t# d", "!!str\n\t\n",
        "&a\n\t\n", "a: 1\n--- # c\n\t\n# d\n@bad", "a: 1\n---\n# c\u{2028}\t# d\n[1",
        "a: 1\n---\n# c\n\t\u{2028}# d\n[1", "a: 1\n---\n# c\n\t\n[1",
        "a: 1\n--- b # c\n\t# d\n[1", "a: 1\n--- b\n# c\u{2028}\t# d\n[1",
        "a: 1\n...\n%YAML 1.1\n\t\n\t\n---\n[1", "a: 1\n...\n%YAML 1.1 # c\n\t\n\t# d\n---\n[1",
        "a: 1\n: b", "  ? : x", "\u{feff}  a:\n    b: 1\n  : c", "\u{feff}  a: 1\n: @bad",
        "\u{feff}  a: 1\n- @bad", "\u{feff}  a: 1\n? @bad", "\u{feff}  a: 1\n:\tb",
        "\u{feff}  a: 1\n-\t# c", "\u{feff}  a: 1\n: # c\n\t# d", "\u{feff}  a: 1\n- # c\n\t\n",
        "\u{feff}  a: 1\n:\n@bad", "a:\n  --- # c\n\t# d\nb: 2", "a:\n  --- - # c\n\t# d\nb: 2",
        "a: 1\n  --- # c\n\t# d", "a: 1\n...\n  --- # c\n\t# d\na",
        "a: 1\n---\n  --- # c\n\t# d\nb: 2", "%TAG ! x:\n---\n  --- # c\n\t# d\na",
        "a: 1\n...\n%YAML 1.1\r\r\n\t\r\n---\n[1", "\u{feff}  a: 1\n- # c\u{2028}\t# d",
        "\u{feff}  a: 1\n:\u{2028}@bad", "\u{feff}  a: 1\n: \u{2028}@bad",
        "\u{feff}  a: 1\n-\u{2028}@bad", "\u{feff}# c\n: b", "   ---\n a: 1\n : b",
        "   %YAML 1.1\n a: 1\n : b", "\u{feff} ---\n  a: 1\n : b", "\u{feff}   ---\n a: 1\n : b",
        "\u{feff} %YAML 1.1\n  a: 1\n : b", "   ---\n\u{feff} a: 1\n : b",
        "\u{feff}\r\n\u{feff}a: 1\n: b", "\u{feff}\r\n\u{feff}a: 1\nb: 2",
        "\u{feff}\r\n\u{feff}- a\n- b", "\u{feff}\r\n\u{feff}? a\n\n: b",
        "\u{feff}\r\n\u{feff}a: 1\nx b",
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (String::new(), Some(1)), "{text:?}");
    }
    let no_hp = &["--header-preprocess=false", "strenv(V) | from_yaml"];
    for (text, want) in [
        ("\u{feff}\u{feff}\r\n\u{feff}b", r#""b""#),
        ("\u{feff}\u{feff}\r\r\n\u{feff}b", r#""b""#),
        ("\u{feff}a\n\t# d", r#""a""#),
        ("\u{feff}- # c\n\t# d\n- a", r#"[null,"a"]"#), ("   ---\na", r#""--- a""#),
        ("---\n---\nx", "null"),
    ] {
        assert_eq!(yq(no_hp, text)?, (format!("{want}\n"), Some(0)), "no-hp {text:?}");
    }
    for text in [
        "- &a # c\n\t# d\n- b", "a: 1 # c\n\t# d\nb: 2", "!!str\n\t\n", " ---\n  a: 1\n : b",
        "   ---\n a: 1\n : b", " %YAML 1.1\n  a: 1\n : b", "\t---\n  a: 1\n: b",
        "\t%YAML 1.1\n  a: 1\n: b", "   %YAML 1.1\n a: 1\n : b", "\u{feff}\u{feff}? a\n: b",
        "\u{feff}\u{feff}a: 1\n: b",
    ] {
        assert_eq!(yq(no_hp, text)?, (String::new(), Some(1)), "no-hp {text:?}");
    }
    let json = &["-o=json", "-I=0"];
    for (doc, want) in [
        ("- # c\n\t# d\n  a\n", r#"["a"]"#), ("- # c\n\t# d\n- a\n", r#"[null,"a"]"#),
        ("- # c\n\t# d\n  !!str\n- a\n", r#"["","a"]"#), ("a\n\t# d\n", r#""a""#),
    ] {
        assert_eq!(run_yq_stdin(".", doc, json)?, (format!("{want}\n"), 0), "stdin {doc:?}");
    }
    for doc in [
        "a: 1 # c\n\t# d\nb: 2\n", "- &a # c\n\t# d\n- b\n", "!!str\n\t\n",
        "a:\n  --- # c\n\t# d\nb: 2\n", "a: 1\n---\n  --- # c\n\t# d\nb: 2\n",
    ] {
        assert_eq!(run_yq_stdin(".", doc, json)?, (String::new(), 1), "stdin {doc:?}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn test_from_yaml_bom_chunks_tags_and_blocks_9237() -> Result<()> {
    for (text, want) in [
        // CRLF chunk emptying: Unicode-break comments, directives, bare tags, and negative controls.
        ("\u{feff}# c\u{2028}\r\n\u{feff}a", r#""a""#), ("\u{feff}# c\u{2029}\r\n\u{feff}a", r#""a""#), ("\u{feff}# c\u{85}\r\n\u{feff}a", r#""a""#),
        ("\u{feff} # c\u{2028}\r\n\u{feff}a", r#""a""#), ("\u{feff}# c\r\u{2028}\r\n\u{feff}a", r#""a""#), ("\u{feff}# c\r \u{2028}\r\n\u{feff}a", r#""a""#),
        ("\u{feff}# c\r\t# d\u{2028}\r\n\u{feff}a", r#""a""#), ("\u{feff}# c\u{2028}---\r\n\u{feff}a", r#""a""#), ("\u{feff}--- # c\u{2028}\r\n\u{feff}a", r#""a""#),
        ("\u{feff}---\t# c\u{2028}\r\n\u{feff}a", r#""a""#), ("\u{feff}--- # c\r\t# d\u{2028}\r\n\u{feff}a", r#""a""#), ("\u{feff}---\r# c\u{2028}\r\n\u{feff}a", r#""a""#),
        ("\u{feff}%YAML 1.1\r---\r\n\u{feff}a", r#""a""#), ("\u{feff}%YAML 1.1\u{2028}---\r\n\u{feff}a", r#""a""#), ("\u{feff}%YAML 1.1\r\t\r---\r\n\u{feff}a", r#""a""#),
        ("\u{feff}%YAML 1.1\r\t# c\u{2028}---\r\n\u{feff}a", r#""a""#), ("\u{feff}%YAML 1.1 # c\r\t# d\u{2028}---\r\n\u{feff}a", r#""a""#), ("\u{feff}%TAG ! x:\r---\r\n\u{feff}a", r#""a""#),
        ("\u{feff}%TAG ! x:\r\t# c\u{2028}---\r\n\u{feff}a", r#""a""#), ("\u{feff}!!str\r\n\u{feff}a", r#""a""#), ("\u{feff}!!str # c\r\n\u{feff}a", r#""a""#),
        ("\u{feff}--- !!str\r\n\u{feff}a", r#""a""#), ("\u{feff}!a\r\n\u{feff}a", r#""a""#), ("\u{feff}! \r\n\u{feff}a", r#""a""#),
        ("\u{feff}\u{feff}!!str\r\n\u{feff}a", r#""a""#), ("\u{feff}\u{feff}!!str # c\r\n\u{feff}a", r#""a""#), ("\u{feff}# c\r\r\n\u{feff}a", "\"\u{feff}a\""),
        ("\u{feff}# c\u{2028}# d\r\n\u{feff}a", "\"\u{feff}a\""), ("\u{feff}---\t# c\r\n\u{feff}a", "\"\u{feff}a\""), ("\u{feff}!\r\n\u{feff}a", "\"\u{feff}a\""), ("\u{feff}--- !\r\n\u{feff}a", "\"\u{feff}a\""),
        ("\u{feff}&a\r\n\u{feff}a", r#""a""#), ("\u{feff}&a # c\r\n\u{feff}a", r#""a""#), ("\u{feff}--- &a\r\n\u{feff}a", r#""a""#), ("\u{feff}&a b\r\n\u{feff}a", "\"b \u{feff}a\""), ("\u{feff}--- &a b\r\n\u{feff}a", "\"b \u{feff}a\""),
        // Bare tag lines and tagged mappings inside BOM chunks (col-0 BOM shift + CACHE(4)).
        ("\u{feff}\r\n\u{feff}!!str\nabc", r#""bc""#), ("\u{feff}\r\n\u{feff}!!str\na", r#""""#), ("\u{feff}\r\n\u{feff}!!str\n\tabc", r#""abc""#),
        ("\u{feff}\r\n\u{feff}!!str\n# c\nabc", r#""c abc""#), ("\u{feff}\r\n\u{feff}!!str\n # c\nabc", r#""bc""#), ("\u{feff}\r\n\u{feff}!!str\n\t# c\nabc", r#""bc""#),
        ("\u{feff}\r\n\u{feff}!!str # c\n# d\nab", r#""d ab""#), ("\u{feff}\r\n\u{feff}!!str # c\n\t# d\nab", r#""b""#), ("\u{feff}\r\n\u{feff}!!str\n\nabc", r#""abc""#),
        ("\u{feff}\r\n\u{feff}!!str\n\n\nab", r#""b""#), ("\u{feff}\r\n\u{feff}!foo\nab", r#""b""#), ("\u{feff}\r\n\u{feff}!\na", r#""a""#),
        ("\u{feff}\r\n\u{feff}!\nab", r#""b""#), ("\u{feff}\r\n\u{feff}!\na ", "null"), ("\u{feff}\r\n\u{feff}!!str a: 1\n b: 2", r#"{"a":1,"b":2}"#),
        // Block collections inside BOM chunks: quotes, flow colons, tags, tabs, comments, blank lines, block scalars, CACHE(4).
        ("\u{feff}\r\n\u{feff}\"a\": 1\n b: 2", r#"{"a":1,"b":2}"#), ("\u{feff}\r\n\u{feff}'a': 1\n b: 2", r#"{"a":1,"b":2}"#), ("\u{feff}\r\n\u{feff}a: \"1\"\n\tb: 2", r#"{"a":"1","b":2}"#),
        ("\u{feff}\r\n\u{feff}a: \"1\"\n\t", r#"{"a":"1"}"#), ("\u{feff}\r\n\u{feff}a: \"1\"\n", r#"{"a":"1"}"#), ("\u{feff}\r\n\u{feff}a: \"1\"\n # c\n# d\n b: 2", r#"{"a":"1","b":2}"#),
        ("\u{feff}\r\n\u{feff}a: \"1\"\n\t# c\n# d\n b: 2", r#"{"a":"1","b":2}"#), ("\u{feff}\r\n\u{feff}a: \"1\"\n\nb: 2", r#"{"a":"1","b":2}"#), ("\u{feff}\r\n\u{feff}a: \"1\"\n\t\n b: 2", r#"{"a":"1","b":2}"#),
        ("\u{feff}\r\n\u{feff}a: \"1\n2\"\n b: 3", r#"{"a":"1 2","b":3}"#), ("\u{feff}\r\n\u{feff}a: \"1\n2\"\n\tb: 3", r#"{"a":"1 2","b":3}"#), ("\u{feff}\r\n\u{feff}a: \"hello\\\\\"\n\tb: 2", r#"{"a":"hello\\","b":2}"#),
        ("\u{feff}\r\n\u{feff}a: 'it''s'\n\tb: 2", r#"{"a":"it's","b":2}"#), ("\u{feff}\r\n\u{feff}a: [1\n 2]\n\tb: 2", r#"{"a":["1 2"],"b":2}"#), ("\u{feff}\r\n\u{feff}a: {\"k\":\"v}\n2\"}\n\tb: 2", r#"{"a":{"k":"v} 2"},"b":2}"#),
        ("\u{feff}\r\n\u{feff}a: {\"k\":\"1\n,2\"}\n\tb: 2", r#"{"a":{"k":"1 ,2"},"b":2}"#), ("\u{feff}\r\n\u{feff}a: {a:\"1\n2\"}\n\tb: 2", r#"{"a":{"a:\"1 2\"":null},"b":2}"#),
        ("\u{feff}\r\n\u{feff}a: !!str |\n  \"x\n b: 2", r#"{"a":"\"x\n","b":2}"#), ("\u{feff}\r\n\u{feff}a: !!str\n\tb: 2", r#"{"a":"","b":2}"#), ("\u{feff}\r\n\u{feff}a: 1234\n", r#"{"a":1234}"#),
        ("\u{feff}\r\n\u{feff}a:\n\tb: 2", r#"{"a":null,"b":2}"#), ("\u{feff}\r\n\u{feff}a:\n# c\n b: 2", r#"{"a":"c","b":2}"#), ("\u{feff}\r\n\u{feff}a:\n\nb: 2", r#"{"a":null,"b":2}"#),
        ("\u{feff}\r\n\u{feff}a:\n\n b: 2", r#"{"a":{"b":2}}"#), ("\u{feff}\r\n\u{feff}a: [1]\n\tb: 2", r#"{"a":[1],"b":2}"#), ("\u{feff}\r\n\u{feff}a: 1 # c\n\tb: 2", r#"{"a":1,"b":2}"#),
        ("\u{feff}\r\n\u{feff}a: 1\n # c\n# d\n b: 2", r#"{"a":1,"b":2}"#), ("\u{feff}\r\n\u{feff}- # c\n# d\n - a", r#"[null,"a"]"#), ("\u{feff}\r\n\u{feff}- # c\n\t- a", r#"[null,"a"]"#),
        ("\u{feff}\r\n\u{feff}- # c\n\t\n - a", r#"[null,"a"]"#), ("\u{feff}\r\n\u{feff}- # c\n\t# d", "[null]"), ("\u{feff}\r\n\u{feff}a: |\n  x\n  y\n b: 2", r#"{"a":"x\ny\n","b":2}"#),
        ("\u{feff}\r\n\u{feff}a: |\n  x\n\n b: 2", r#"{"a":"x\n","b":2}"#), ("\u{feff}\r\n\u{feff}a: |\n  x\n # c\n b: 2", r#"{"a":"x\n","b":2}"#), ("\u{feff}\r\n\u{feff}a: 1\nb", r#"{"a":1}"#),
        ("\u{feff}\r\n\u{feff}a: 1\n\nb", r#"{"a":1}"#), ("\u{feff}\r\n\u{feff}a:\nb", r#"{"a":null}"#), ("\u{feff}\r\n\u{feff}-\na", "[null]"), ("\u{feff}\r\n\u{feff}?\na", r#"{"":null}"#),
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (format!("{want}\n"), Some(0)), "{text:?}");
    }
    for text in [
        "\u{feff}# c\r\t\u{2028}\r\n\u{feff}a", "\u{feff}%YAML 1.1\r\t\r\t\r---\r\n\u{feff}a", "\u{feff}&\r\n\u{feff}a", "\u{feff}\r\n\u{feff}\"a\": 1\nb: 2", "\u{feff}\r\n\u{feff}'a': 1\nb: 2",
        "\u{feff}\r\n\u{feff}a: \"1\"\nb: 2", "\u{feff}\r\n\u{feff}a: \"1\"\n# c\n b: 2", "\u{feff}\r\n\u{feff}a: \"1\"\n \tb: 2", "\u{feff}\r\n\u{feff}a: \"1\"\n\n b: 2",
        "\u{feff}\r\n\u{feff}a: \"1\"\n\n\nb: 2", "\u{feff}\r\n\u{feff}a: \"1\"\n\n\tb: 2", "\u{feff}\r\n\u{feff}a: \"1\n2\"\nb: 3", "\u{feff}\r\n\u{feff}a: {\"k\":\"v}\n2\"}\nb: 2",
        "\u{feff}\r\n\u{feff}a: !!str |\n  \"x\nb: 2", "\u{feff}\r\n\u{feff}a: !!str |\n  x\nb: 2", "\u{feff}\r\n\u{feff}a: !!str x\n\tb: 2", "\u{feff}\r\n\u{feff}!!str a: 1\nb: 2",
        "\u{feff}\r\n\u{feff}!!str\na: 1\n b: 2", "\u{feff}\r\n\u{feff}a: [1]\nb: 2", "\u{feff}\r\n\u{feff}a:\n\nb", "\u{feff}\r\n\u{feff}a:\n\n\nb: 2",
        "\u{feff}\r\n\u{feff}a: 1 # c\nb: 2", "\u{feff}\r\n\u{feff}a: 1 # c\n# d\n b: 2", "\u{feff}\r\n\u{feff}- # c\n\t", "\u{feff}\r\n\u{feff}a: 1\n\tb: 2",
        "\u{feff}\r\n\u{feff}a: 1\n\t", "\u{feff}\r\n\u{feff}a: 1\n\t# c\n b: 2", "\u{feff}\r\n\u{feff}a: 1\n\n\tb: 2", "\u{feff}\r\n\u{feff}a: 1\n\n# c\n b: 2",
        "\u{feff}\r\n\u{feff}a: 1\n b: 2\n\tc: 3", "\u{feff}\r\n\u{feff}a: x,y\n\tb: 2", "\u{feff}\r\n\u{feff}- a\n\t- b", "\u{feff}\r\n\u{feff}? a\n\t: b",
        "\u{feff}\r\n\u{feff}a: |\n  x\n  y\nb: 2", "\u{feff}\r\n\u{feff}a: |\n  x\n\tb: 2", "\u{feff}\r\n\u{feff}a: |2\n  x\n b: 2", "\u{feff}\r\n\u{feff}a: >\n  x\nb: 2",
        "\u{feff}\r\n\u{feff}a: 1\nbb", "\u{feff}\r\n\u{feff}a:\nbb", "\u{feff}\r\n\u{feff}-\nab", "\u{feff}\r\n\u{feff}?\nab",
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (String::new(), Some(1)), "{text:?}");
    }
    let no_hp = &["--header-preprocess=false", "strenv(V) | from_yaml"];
    for (text, want) in [
        ("\u{feff}\u{feff}!!str\nab", r#""b""#), ("\u{feff}\u{feff}!!str\n\tab", r#""ab""#), ("\u{feff}\u{feff}a: \"1\"\n\tb: 2", r#"{"a":"1","b":2}"#),
        ("\u{feff}\u{feff}a:\n# c\n b: 2", r#"{"a":"c","b":2}"#), ("\u{feff}\u{feff}- # c\n# d\n - a", r#"[null,"a"]"#), ("\u{feff}\u{feff}a: |\n  x\n b: 2", r#"{"a":"x\n","b":2}"#),
    ] {
        assert_eq!(yq(no_hp, text)?, (format!("{want}\n"), Some(0)), "no-hp {text:?}");
    }
    for text in [
        "\u{feff}\u{feff}\"a\": 1\nb: 2", "\u{feff}\u{feff}a: \"1\"\nb: 2", "\u{feff}\u{feff}a: \"1\n2\"\nb: 3",
        "\u{feff}\u{feff}a: 1\n\tb: 2", "\u{feff}\u{feff}- a\n\t- b", "\u{feff}\u{feff}a: |\n  x\nb: 2", "\u{feff}\u{feff}a: |\n  x\n\tb: 2",
    ] {
        assert_eq!(yq(no_hp, text)?, (String::new(), Some(1)), "no-hp {text:?}");
    }
    Ok(())
}
