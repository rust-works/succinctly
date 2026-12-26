//! #9237: `from_yaml` around byte-order marks (`U+FEFF`), verified live against yq v4.53.3.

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
fn test_from_yaml_bom_remainder_9237() -> Result<()> {
    for (text, want) in [
        ("\u{feff}---\r\n\u{feff}? a", r#"{"a":null}"#), ("\u{feff}---\r\n\u{feff}---", r#""---""#),
        ("\u{feff}---\r\n\u{feff}...", r#""...""#), ("\u{feff}---\r\n\u{feff}--- x", r#""--- x""#),
        ("\u{feff}---\r\n\u{feff}?\u{2028}b", r#"{"":null}"#), ("\u{feff}---\r\n\u{feff}?\u{85}b", r#"{"":null}"#),
        ("\u{feff}---\r\n\u{feff}?\u{2029}b", r#"{"":null}"#), ("\u{feff}\r\n\u{feff}\n---", r#""--""#),
        ("\u{feff}\r\n\u{feff}\r\nabc", r#""bc""#), ("---\r \u{feff}b", r#""b""#),
        ("---\r\r\u{feff}b", r#""b""#), ("---\r \u{feff}--- x", r#""x""#), ("# c\r\u{feff}b", "null"),
        ("# c\r\u{feff}b\nd: 1", r#"{"d":1}"#), ("--- \u{feff}x\ny", r#""xy""#), ("---\n\u{feff}\u{feff}---", r#""---""#),
        ("---\n\u{feff} --- x", r#""--- x""#), ("\n\u{feff}\u{feff}--- x", r#""--- x""#),
        ("---\n\u{feff}\r\n\u{feff}abc", r#""abc""#), ("---\u{feff} # c\nb: 1", "\"---\u{feff}\""),
        ("\u{feff}--- a\n# c\nb: 1", r#""a""#), ("\u{feff}\u{feff}a: 1\n\"q\"", r#"{"a":1}"#),
        ("\u{feff}\"a\"\nb: 1", r#""a""#), ("\u{feff}  a:\n   b: 1\n c: 2", r#"{"a":{"b":1}}"#),
        ("\u{feff}# c\n a: 1\n\"q\"", r#"{"a":1}"#), ("\u{feff}--- &a\n  b: 1\n c: 2", r#"{"b":1}"#),
        ("\u{feff}--- # c\n<<: {a: 1}", "{}"), ("\u{feff}\u{feff}\r# c", r#""c""#),
        ("\u{feff}\u{feff}\u{2028}# c", r#""c""#), ("\u{feff}\u{feff}\u{2029}# c", r#""c""#),
        ("\u{feff}\u{feff}\u{85}# c", r#""c""#),
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (format!("{want}\n"), Some(0)), "{text:?}");
    }
    for text in [
        "--- \r\u{feff} \t\n", "\u{feff}\u{feff}\tb", "\u{feff}\t\n", "\u{feff} \t\n",
        "\u{feff}---\n\t\n", "\u{feff}---\n \t\n", "\u{feff}a:\n  b: 1\n c: 2",
        "\u{feff}\u{feff}a: 1\n@bad", "---\u{feff} # c\nb\nc: 1",
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (String::new(), Some(1)), "{text:?}");
    }
    let no_hp = &["--header-preprocess=false", "strenv(V) | from_yaml"];
    for (text, want) in [
        ("\u{feff}\u{feff}# c\n\n# d\nabc", r#""bc""#), ("\u{feff}\u{feff}# c\n # d\nabc", r#""bc""#),
        ("\u{feff}\u{feff}# c", "null"),
    ] {
        assert_eq!(yq(no_hp, text)?, (format!("{want}\n"), Some(0)), "no-hp {text:?}");
    }
    for text in ["\u{feff}\u{feff}# c\na: 1", "\t\n", " \t\n"] {
        assert_eq!(yq(no_hp, text)?, (String::new(), Some(1)), "no-hp {text:?}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn test_from_yaml_bom_tabs_and_comment_blocks_9237() -> Result<()> {
    for (text, want) in [
        ("\u{feff}# c\n\t# d\na", r#""a""#), ("\u{feff}# c\n \t# d\na", r#""a""#),
        ("\u{feff}# c\n\t\n# d\na", r#""a""#), ("\u{feff}# c\n \t\n# d\na", r#""a""#),
        ("\u{feff} # c\n\t# d\na", r#""a""#), ("\u{feff}---\n# c\n\t# d\n\t\n# e\na", r#""a""#),
        ("\u{feff}--- # c\n\t# d\na", r#""a""#), ("\u{feff}--- # c\n\t\n# d\na", r#""a""#),
        ("\u{feff}---\n# c\n\t# d", "null"), ("\u{feff}---\n# c\n\t\n# d", "null"),
        ("\u{feff}--- # c\n\t# d", "null"), ("---\n\u{feff}# c\n\t# d\na", r#""a""#),
        ("---\n\u{feff}# c\n\t\n# d", "null"), ("\u{feff}%YAML 1.1\n\t\n---\na", r#""a""#),
        ("\u{feff}%YAML 1.1\n\t# c\n\t# d\n---\na", r#""a""#),
        ("\u{feff}%YAML 1.1 # c\n\t\n---\na", r#""a""#), ("a: 1\n# c\n\t\n# d\nb: 2", r#"{"a":1,"b":2}"#),
        ("a: 1\n \t# d\nb: 2", r#"{"a":1,"b":2}"#), ("---\n\t# d\na", r#""a""#),
        ("---\n \t# d\na", r#""a""#), ("a: 1\n---\n# c\n\t\n# d\nb: 2", r#"{"a":1}"#),
        ("a: 1\n...\n# c\n\t\n# d\n---\nb", r#"{"a":1}"#),
        ("a: 1\n... # c\n\t# d\n---\nb", r#"{"a":1}"#),
        ("a: 1\n...\n%YAML 1.1\n\t\n---\nb", r#"{"a":1}"#),
        ("%TAG !e! tag:a:\n\t\n---\na", r#""a""#),
        ("\u{feff}\r\r\n\u{feff}a", r#""a""#), ("\u{feff} \r\r\n\u{feff}a", r#""a""#),
        ("\u{feff}\r---\r\n\u{feff}a", r#""a""#), ("\u{feff}---\r\r\n\u{feff}a", r#""a""#),
        ("\u{feff}---\u{2028}\r\n\u{feff}a", r#""a""#), ("\u{feff}---\u{85}\r\n\u{feff}a", r#""a""#),
        ("\u{feff}---\u{2029}\r\n\u{feff}a", r#""a""#), ("\u{feff}---\r# c\r\n\u{feff}a", "\"\u{feff}a\""),
        ("\u{feff}---\r\n\u{feff}# c\n \t# d\nabc", r#""bc""#),
        ("\u{feff}---\r\n\u{feff}# c\n\t\n# d\nabc", r#""bc""#),
        ("\u{feff}---\r\n\u{feff}# c\u{2028}# d\nabc", r#""d abc""#),
        ("\u{feff}---\r\n\u{feff}# c\n\t\na", "null"), ("\u{feff}---\r\n\u{feff}# c\n\t\n# d", "null"),
        ("\u{feff}\r\n\u{feff}# c\n \t# d\nabc", r#""bc""#),
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (format!("{want}\n"), Some(0)), "{text:?}");
    }
    for text in [
        "\u{feff}\t# c", "\u{feff} \t# c", "\u{feff}\n\t# c\na", "\u{feff}---\n\t# d\na",
        "\u{feff}---\n \t# d\na", "\u{feff}--- # c\n\t\na", "\u{feff}--- # c\u{2028}\t# d\na",
        "\u{feff}# c\n\t# d", "\u{feff}# c\n\t\n# d", "\u{feff}# c\n\t# d\n ", "\u{feff}# c\n\t",
        "\u{feff}# c\n\t\na", "\u{feff}# c\u{2028}\t# d\na", "\u{feff}# c\n\t\u{2028}# d\na",
        "---\n\u{feff}\t# c\na", "---\n\u{feff} \t# c\na", "---\n\u{feff}# c\n\t\na",
        "---\n\u{feff}\u{feff}\t# c\na", "\u{feff}\u{feff}\t# c", "\u{feff}\u{feff} \t# c\na",
        "\u{feff}%YAML 1.1\n\t\n\t\n---\na", "\u{feff}%YAML 1.1\n\n\t# c\n---\na",
        "\u{feff}%YAML 1.1\n\t# c\n\t\n---\na", "a: \"1\"\n \t# d\nb: 2", "a:\n \t# c\nb: 2",
        "a: 1\n---\n\t# d\nb: 2", "a: 1\n---\n \t# d\nb: 2", "a: 1\n...\n\t# c\n---\nb",
        "a: 1\n...\n \t# c\n---\nb", "\u{feff}---\r\t\r\n\u{feff}a",
        "\u{feff}---\u{2028}\t\r\n\u{feff}a", "\u{feff}---\r\n\u{feff}\t# c\na",
        "\u{feff}\r\n\u{feff}\t# c", "\u{feff}---\r\n\u{feff}# c\n\t",
        "\u{feff}---\r\n\u{feff}# c\n\t\n", "\u{feff}\r\n\u{feff}# c\n\t# d",
        "\u{feff}\r\n\u{feff}# c\n\t\na", "\u{feff}---\r\n\u{feff}# c\n\t\u{2028}",
        "!!str\n \t# c\n", "&a\n \t# c\n", "%TAG ! x:\n---\n \t# c\n",
        "%TAG !e! tag:a:\n\t\n\t\n---\na", "%TAG !e! tag:a:\n\n\t# c\n---\na",
    ] {
        assert_eq!(yq(&["strenv(V) | from_yaml"], text)?, (String::new(), Some(1)), "{text:?}");
    }
    let no_hp = &["--header-preprocess=false", "strenv(V) | from_yaml"];
    for (text, want) in [
        ("\u{feff}# c\n\t# d", "null"), ("\u{feff}# c\n\t\n# d", "null"),
        ("\u{feff}\u{feff}# c\n \t# d\nabc", r#""bc""#),
        ("\u{feff}\u{feff}# c\n\t\n# d\nabc", r#""bc""#),
        ("\u{feff}\u{feff}# c\u{2028}# d\nabc", r#""d abc""#),
        ("\u{feff}\u{feff}# c\u{2028}\t# d\nabc", r#""bc""#),
        ("\u{feff}\u{feff}# c\n\t\u{2028}# d\nabc", r#""d abc""#),
        ("\u{feff}\u{feff}# c\n\t\na", "null"), ("\u{feff}\u{feff}# c\n\ta", r#""a""#),
        ("\u{feff}\u{feff}# c\n\t# d", "null"), ("\u{feff}\u{feff}# c\n\t\u{2028} ", "null"),
    ] {
        assert_eq!(yq(no_hp, text)?, (format!("{want}\n"), Some(0)), "no-hp {text:?}");
    }
    for text in [
        "\t# c", " \t# c", "---\n\t# d\na", "---\n \t# d\na", "\u{feff}\t# c", "\u{feff} \t# c",
        "\u{feff}\u{feff}\t# c", "\u{feff}\u{feff}# c\n\t", "\u{feff}\u{feff}# c\n\t\n",
        "\u{feff}\u{feff}# c\n\n\t\na", "\u{feff}\u{feff}# c\n\t\u{2028}",
    ] {
        assert_eq!(yq(no_hp, text)?, (String::new(), Some(1)), "no-hp {text:?}");
    }
    Ok(())
}
