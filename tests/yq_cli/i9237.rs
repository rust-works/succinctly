//! #9237: `from_yaml` around byte-order marks (`U+FEFF`): indicators/markers after a CRLF header
//! mark, lone `\r` in marked headers, skipped marks before `---`/`...`, unseparated second root
//! nodes, inline `<<` merge rendering, and tab-only lines without a slurped header. Every row was
//! verified live against yq v4.53.3 (`strenv(V) | from_yaml`, `-n -o=json -I=0`).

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
        ("\u{feff}---\r\n\u{feff}? a", r#"{"a":null}"#),
        ("\u{feff}---\r\n\u{feff}---", r#""---""#), ("\u{feff}---\r\n\u{feff}...", r#""...""#),
        ("\u{feff}---\r\n\u{feff}--- x", r#""--- x""#),
        ("\u{feff}---\r\n\u{feff}?\u{2028}b", r#"{"":null}"#),
        ("\u{feff}---\r\n\u{feff}?\u{85}b", r#"{"":null}"#),
        ("\u{feff}---\r\n\u{feff}?\u{2029}b", r#"{"":null}"#),
        ("\u{feff}\r\n\u{feff}\n---", r#""--""#), ("\u{feff}\r\n\u{feff}\r\nabc", r#""bc""#),
        ("---\r \u{feff}b", r#""b""#), ("---\r\r\u{feff}b", r#""b""#),
        ("---\r \u{feff}--- x", r#""x""#), ("# c\r\u{feff}b", "null"),
        ("# c\r\u{feff}b\nd: 1", r#"{"d":1}"#), ("--- \u{feff}x\ny", r#""xy""#),
        ("---\n\u{feff}\u{feff}---", r#""---""#), ("---\n\u{feff} --- x", r#""--- x""#),
        ("\n\u{feff}\u{feff}--- x", r#""--- x""#), ("---\n\u{feff}\r\n\u{feff}abc", r#""abc""#),
        ("---\u{feff} # c\nb: 1", "\"---\u{feff}\""), ("\u{feff}--- a\n# c\nb: 1", r#""a""#),
        ("\u{feff}\u{feff}a: 1\n\"q\"", r#"{"a":1}"#), ("\u{feff}\"a\"\nb: 1", r#""a""#),
        ("\u{feff}  a:\n   b: 1\n c: 2", r#"{"a":{"b":1}}"#),
        ("\u{feff}# c\n a: 1\n\"q\"", r#"{"a":1}"#),
        ("\u{feff}--- &a\n  b: 1\n c: 2", r#"{"b":1}"#),
        ("\u{feff}--- # c\n<<: {a: 1}", "{}"),
        ("\u{feff}\u{feff}\r# c", r#""c""#), ("\u{feff}\u{feff}\u{2028}# c", r#""c""#),
        ("\u{feff}\u{feff}\u{2029}# c", r#""c""#), ("\u{feff}\u{feff}\u{85}# c", r#""c""#),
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
        ("\u{feff}\u{feff}# c\n\n# d\nabc", r#""bc""#),
        ("\u{feff}\u{feff}# c\n # d\nabc", r#""bc""#),
        ("\u{feff}\u{feff}# c", "null"),
    ] {
        assert_eq!(yq(no_hp, text)?, (format!("{want}\n"), Some(0)), "no-hp {text:?}");
    }
    for text in ["\u{feff}\u{feff}# c\na: 1", "\t\n", " \t\n"] {
        assert_eq!(yq(no_hp, text)?, (String::new(), Some(1)), "no-hp {text:?}");
    }
    Ok(())
}
