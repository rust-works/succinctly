use super::*;
use EncodedStringStyle::{DoubleQuoted, Plain, SingleQuoted};

fn double_quoted(s: &str) -> String {
    let mut out = String::new();
    write_go_yaml_double_quoted(&mut out, s).unwrap();
    out
}

#[test]
fn plain_where_go_yaml_writes_plain() {
    for s in [
        "a",
        "abc",
        "a b",
        "a-b",
        "a.b",
        "a/b",
        "a=b",
        "a<b",
        "a>b",
        "a+b",
        "a$b",
        "a?b",
        "a,b",
        "a[b",
        "a]b",
        "a{b",
        "a}b",
        "a:b",
        "a#b",
        "a'b",
        "a\"b",
        "-x",
        "--",
        "?x",
        ":x",
        "::x",
        "é",
        "日本語",
        "a\u{a0}b",
        "yes",
        "No",
        "ON",
        "off",
        "y",
        "N",
        "inf",
        "Inf",
        "nan",
        "NaN",
        "12:30:45",
        "1:2",
        "1,000",
        "1.2.3",
        "1e",
        "1e+",
        "12abc",
        "abc12",
        "0x",
        "0x1p-2",
        ".",
        "..",
        ".a",
        ".iNf",
        "+inf",
        "+",
        "-x1",
        "_1",
        "_",
        // Underscores are only a digit separator between two digits.
        "._5",
        ".5_",
        ".5__0",
        // Shaped like a date and not one.
        "2001-12",
        "2001-1x-1",
        "2001-1/2",
        "1900-02-29",
        "2100-02-29",
        "2001-02-29",
        "2004-02-30",
        "2001-04-31",
    ] {
        assert_eq!(go_yaml_string_style(s, false), Some(Plain), "{s:?}");
    }
}

#[test]
fn double_quoted_where_the_string_would_read_back_as_another_type() {
    for s in [
        "",
        "~",
        "null",
        "Null",
        "NULL",
        "true",
        "True",
        "FALSE",
        "<<",
        "0",
        "1",
        "-1",
        "+1",
        "12",
        "1.5",
        ".5",
        "5.",
        "1e3",
        "1E3",
        "1e+3",
        "1.5e-3",
        "0x1f",
        "0X1F",
        "0o17",
        "0O17",
        "0b11",
        "1_000",
        "00",
        "07",
        "08",
        "0.0",
        "-0",
        "+0",
        "-0x1f",
        "+0b11",
        ".inf",
        "-.inf",
        "+.inf",
        ".Inf",
        ".INF",
        ".nan",
        ".NaN",
        ".NAN",
        "+.5",
        "-.5",
        "18446744073709551615",
        "99999999999999999999999",
        "2001-12-14",
        "2001-1-2",
        "2001-12-14T21:59:43.10-05:00",
        "2001-12-14t21:59:43Z",
        "2001-12-14 21:59:43",
        "2001-12-14 21:59:43.123456789012",
        "1_",
        "1__0",
        "0_",
        // A real date: 2004 and 2000 are leap years, April has 30 days.
        "2004-02-29",
        "2000-02-29",
        "2001-04-30",
        "2001-12-14T1:2:3+24:60",
        ".5_0",
        "1_0.5",
    ] {
        assert_eq!(go_yaml_string_style(s, false), Some(DoubleQuoted), "{s:?}");
    }
}

#[test]
fn plain_where_a_number_shaped_string_does_not_resolve() {
    // Out of range, so go-yaml leaves them strings.
    assert_eq!(
        go_yaml_string_style("0xFFFFFFFFFFFFFFFFF", false),
        Some(Plain),
        "a hex literal past u64 is not an int"
    );
    assert_eq!(
        go_yaml_string_style("-0x8000000000000001", false),
        Some(Plain)
    );
    assert_eq!(
        go_yaml_string_style("+9223372036854775808", false),
        Some(DoubleQuoted)
    );
    assert_eq!(
        go_yaml_string_style(&format!("1{}", "0".repeat(400)), false),
        Some(Plain),
        "a decimal that overflows to infinity is a string"
    );
    // Not timestamps.
    for s in [
        "2001-13-14",
        "2001-12-32",
        "2001-02-30",
        "2001-12-14T24:00:00Z",
        "2001-12-14T21:60:00Z",
        "2001-12-14T21:59:60Z",
        "2001-12-14T21:59:43",
        "2001-12-14T21:59:43+0500",
        "2001-12-14 21:59:43Z",
        "2001-12-14 ",
        "2001-12-14x",
        "01-12-14",
        "20011-12-14",
    ] {
        assert_ne!(go_yaml_string_style(s, false), Some(DoubleQuoted), "{s:?}");
    }
}

#[test]
fn single_quoted_where_plain_would_not_read_back() {
    for s in [
        "-",
        "- x",
        "---",
        "...",
        "?",
        "? x",
        ":",
        ": x",
        "::",
        ",",
        ", x",
        "[",
        "]",
        "[x]",
        "{",
        "}",
        "{x}",
        "#",
        "# x",
        "#x",
        "&",
        "&x",
        "& x",
        "*",
        "*x",
        "!",
        "!x",
        "!!str",
        "|",
        "| x",
        ">",
        "> x",
        "'",
        "'x'",
        "\"",
        "\"x\"",
        "%",
        "%x",
        "@",
        "@x",
        "`",
        "`x",
        "x ",
        " x",
        "  ",
        "x  ",
        " x ",
        "a: b",
        "a:",
        "a :",
        "a: ",
        "a #b",
        "a #",
        "key: value",
        "- item",
        "[a, b]",
        "{a: b}",
        "&amp;",
        "null ",
        "true ",
        "1 ",
        "0x1f ",
        " 0.5",
        "---x",
        "...x",
    ] {
        assert_eq!(go_yaml_string_style(s, false), Some(SingleQuoted), "{s:?}");
    }
}

#[test]
fn double_quoted_where_the_emitter_will_not_write_a_character_raw() {
    for s in [
        "a\tb",
        "\t",
        "a\u{1}b",
        "\u{1}",
        "a\u{7f}b",
        "\u{9f}",
        "a\u{feff}b",
        "\u{feff}",
        "a\u{fffe}b",
        "😀",
        "a😀b",
        "\u{10000}",
    ] {
        assert_eq!(go_yaml_string_style(s, false), Some(DoubleQuoted), "{s:?}");
    }
}

#[test]
fn a_string_with_a_line_break_is_not_decided_here() {
    for s in [
        "a\nb",
        "\n",
        "a\n",
        "\na",
        "a\r\nb",
        "a\u{85}b",
        "a\u{2028}b",
        "a\u{2029}b",
    ] {
        assert_eq!(go_yaml_string_style(s, false), None, "{s:?}");
    }
}

#[test]
fn single_quoted_writer_falls_back_to_double_quotes_for_an_unwritable_character_4858() {
    let single = |s: &str| {
        let mut out = String::new();
        write_go_yaml_single_quoted(&mut out, s).unwrap();
        out
    };
    assert_eq!(single("it's"), "'it''s'");
    assert_eq!(single("x\u{e9}y"), "'x\u{e9}y'");
    assert_eq!(single("x\u{7f}y"), "\"x\\x7Fy\"");
    assert_eq!(single("x\ty"), "\"x\\ty\"");
    assert_eq!(single("x\u{90}y"), "\"x\\x90y\"");
    assert_eq!(single("\u{feff}x"), "\"\\uFEFF\\x78\"");
    assert_eq!(single("x\u{1F600}"), "\"x\\U0001F600\"");
    // A line break is the line-break rules' business, not this predicate's.
    assert_eq!(single("x\u{2028}y"), "'x\u{2028}y'");
    assert!(has_unicode_line_separator("x\u{2028}y") && has_unicode_line_separator("\u{2029}"));
    assert!(!has_unicode_line_separator("plain") && !has_unicode_line_separator("a\nb\u{85}c"));
    assert!(!has_unicode_line_separator("caf\u{e9}"));
    // Only a string whose breaks are all U+2028/U+2029 is respelled; a `\n` keeps the source style.
    assert_eq!(
        go_yaml_unicode_separator_scalar("x\u{2028}y", "  ", 2).as_deref(),
        Some("'x\u{2028}  y'")
    );
    assert_eq!(
        go_yaml_unicode_separator_scalar("x\u{2028}y\nz", "  ", 2),
        None
    );
    assert_eq!(go_yaml_unicode_separator_scalar("plain", "  ", 2), None);
    // #6058: a source single-quoted scalar's `\n` is an empty line, indented after the break.
    assert_eq!(go_yaml_single_quoted_line_feed("plain", "  "), None);
    assert_eq!(
        go_yaml_single_quoted_line_feed("x\ny", "  ").as_deref(),
        Some("'x\n\n  y'")
    );
    assert_eq!(
        go_yaml_single_quoted_line_feed("x\n\ny", "    ").as_deref(),
        Some("'x\n\n\n    y'")
    );
    assert_eq!(
        go_yaml_single_quoted_line_feed("x\n", "  ").as_deref(),
        Some("'x\n\n'")
    );
    assert_eq!(
        go_yaml_single_quoted_line_feed("\nx", "  ").as_deref(),
        Some("'\n\n  x'")
    );
    assert_eq!(
        go_yaml_single_quoted_line_feed("it's\nx", "  ").as_deref(),
        Some("'it''s\n\n  x'")
    );
    // A space next to a break, or a character the emitter will not write raw: double quotes.
    assert_eq!(
        go_yaml_single_quoted_line_feed("x \ny", "  ").as_deref(),
        Some("\"x \\ny\"")
    );
    assert_eq!(
        go_yaml_single_quoted_line_feed("x\ny\tz", "  ").as_deref(),
        Some("\"x\\ny\\tz\"")
    );
    assert!(has_unwritable_char("a\tb") && !has_unwritable_char_in_block("a\tb"));
    assert!(has_unwritable_char_in_block("a\u{7f}b"));
    assert!(!has_unwritable_char("plain text\nsecond line"));
}

#[test]
fn double_quoted_writer_uses_go_yaml_escapes() {
    assert_eq!(double_quoted("1"), "\"1\"");
    assert_eq!(double_quoted(""), "\"\"");
    assert_eq!(double_quoted("a\"b\\c"), "\"a\\\"b\\\\c\"");
    assert_eq!(double_quoted("a\tb"), "\"a\\tb\"");
    assert_eq!(
        double_quoted("\u{0}\u{7}\u{8}\u{b}\u{c}\u{1b}"),
        "\"\\0\\a\\b\\v\\f\\e\""
    );
    assert_eq!(double_quoted("\u{1}\u{1f}"), "\"\\x01\\x1F\"");
    assert_eq!(double_quoted("\u{7f}"), "\"\\x7F\"");
    assert_eq!(double_quoted("\u{85}"), "\"\\N\"");
    assert_eq!(double_quoted("\u{9f}"), "\"\\x9F\"");
    assert_eq!(double_quoted("\u{feff}"), "\"\\uFEFF\"");
    assert_eq!(double_quoted("\u{ffff}"), "\"\\uFFFF\"");
    assert_eq!(double_quoted("😀"), "\"\\U0001F600\"");
    assert_eq!(double_quoted("é日\u{a0}"), "\"é日\u{a0}\"");
    // A leading BOM escapes everything after it, and only a leading one.
    assert_eq!(double_quoted("\u{feff}x"), "\"\\uFEFF\\x78\"");
    assert_eq!(
        double_quoted("\u{feff}\u{feff}x"),
        "\"\\uFEFF\\uFEFF\\x78\""
    );
    assert_eq!(
        double_quoted("\u{feff}xy\u{feff}z"),
        "\"\\uFEFF\\x78\\x79\\uFEFF\\x7A\""
    );
    assert_eq!(double_quoted("\u{feff}\u{a0}"), "\"\\uFEFF\\_\"");
    assert_eq!(
        double_quoted("\u{feff}é日😀"),
        "\"\\uFEFF\\xE9\\u65E5\\U0001F600\""
    );
    assert_eq!(
        double_quoted("\u{feff}\"\\ 5"),
        "\"\\uFEFF\\\"\\\\\\x20\\x35\""
    );
    assert_eq!(double_quoted("\u{feff}\u{7}\t"), "\"\\uFEFF\\a\\t\"");
    assert_eq!(double_quoted("x\u{feff}y"), "\"x\\uFEFFy\"");
    assert_eq!(double_quoted("\u{a0}\u{feff}x"), "\"\u{a0}\\uFEFFx\"");
    // A break the style function never routes here still has an escape.
    assert_eq!(double_quoted("a\nb\r"), "\"a\\nb\\r\"");
    assert_eq!(double_quoted("\u{2028}\u{2029}"), "\"\\L\\P\"");
}

#[test]
fn single_quoted_writer_doubles_the_quote() {
    let mut out = String::new();
    write_go_yaml_single_quoted(&mut out, "it's 'x'").unwrap();
    assert_eq!(out, "'it''s ''x'''");
    let mut out = String::new();
    write_go_yaml_single_quoted(&mut out, "- x").unwrap();
    assert_eq!(out, "'- x'");
}

#[test]
fn go_int_follows_parse_int_base_zero() {
    for s in [
        "0", "00", "07", "0x1f", "0X1F", "0b11", "0B11", "0o17", "-0x1f", "+5",
    ] {
        assert!(is_go_int(s), "{s:?}");
    }
    for s in [
        "", "-", "+", "08", "0x", "0b", "0o", "0b2", "0o8", "0xg", "1x", "--1",
    ] {
        assert!(!is_go_int(s), "{s:?}");
    }
    assert!(is_go_int("9223372036854775807"));
    assert!(is_go_int("-9223372036854775808"));
    assert!(is_go_int("18446744073709551615"));
    assert!(
        !is_go_int("+9223372036854775808"),
        "ParseUint takes no sign"
    );
    assert!(!is_go_int("-9223372036854775809"));
    assert!(!is_go_int("18446744073709551616"));
}

#[test]
fn yaml_style_float_is_the_yaml_v3_regex() {
    for s in [
        "1", "1.", "1.5", ".5", "+.5", "-1.5e3", "1e3", "1E+3", "5.e1", "0",
    ] {
        assert!(matches_yaml_float(s), "{s:?}");
    }
    for s in [
        "", ".", "+", "e3", "1e", "1e+", ".e3", "1.2.3", "1_0", "0x1", "inf", "1 ",
    ] {
        assert!(!matches_yaml_float(s), "{s:?}");
    }
}
/// Flow context (inside `[...]` or `{...}`) quotes what could end or restructure
/// the collection: `,`, `[`, `]`, `{`, `}` and `?` anywhere, and a `:` anywhere,
/// not only before a blank. Each row is a string yq v4.53.3 writes bare in a
/// block sequence and single-quoted in `{v: ['...']}` (#3588).
#[test]
fn flow_context_quotes_what_block_context_leaves_bare() {
    for s in [
        "a,b",
        "a[b",
        "a]b",
        "a{b",
        "a}b",
        "a?b",
        "12:30:45",
        "1:2",
        "1,000",
        "?x",
        ":x",
        "a:b",
        "a :b",
        "a, b",
        "http://x.y/z?q=1#f",
        "C:\\path",
        "${x}",
    ] {
        assert_eq!(
            go_yaml_string_style(s, false),
            Some(Plain),
            "{s:?} in block"
        );
        assert_eq!(
            go_yaml_string_style(s, true),
            Some(SingleQuoted),
            "{s:?} in flow"
        );
    }
    // Everything else answers the same in both contexts.
    for s in [
        "a", "a b", "a-b", "a.b", "a#b", "é", "yes", "-x", "a'b", "a\"b",
    ] {
        assert_eq!(go_yaml_string_style(s, true), Some(Plain), "{s:?}");
    }
    for s in ["1", "true", "", "a\tb", "2001-12-14", "\u{1F600}"] {
        assert_eq!(go_yaml_string_style(s, true), Some(DoubleQuoted), "{s:?}");
    }
    for s in ["- x", "a: b", "x ", " x", "#x", "---", "!x", "&x"] {
        assert_eq!(go_yaml_string_style(s, true), Some(SingleQuoted), "{s:?}");
        assert_eq!(go_yaml_string_style(s, false), Some(SingleQuoted), "{s:?}");
    }
    assert_eq!(go_yaml_string_style("a\nb", true), None);
}

#[test]
fn the_scalar_function_renders_each_style_and_declines_a_line_break() {
    assert_eq!(go_yaml_string_scalar("abc", false).as_deref(), Some("abc"));
    assert_eq!(go_yaml_string_scalar("1", false).as_deref(), Some("\"1\""));
    assert_eq!(go_yaml_string_scalar("", false).as_deref(), Some("\"\""));
    assert_eq!(
        go_yaml_string_scalar("- x", false).as_deref(),
        Some("'- x'")
    );
    assert_eq!(
        go_yaml_string_scalar("it's: x", false).as_deref(),
        Some("'it''s: x'")
    );
    assert_eq!(
        go_yaml_string_scalar("a\tb", false).as_deref(),
        Some("\"a\\tb\"")
    );
    assert_eq!(
        go_yaml_string_scalar("\u{1F600}", true).as_deref(),
        Some("\"\\U0001F600\"")
    );
    assert_eq!(go_yaml_string_scalar("a,b", false).as_deref(), Some("a,b"));
    assert_eq!(go_yaml_string_scalar("a,b", true).as_deref(), Some("'a,b'"));
    assert_eq!(go_yaml_string_scalar("a\nb", false), None);
    assert_eq!(go_yaml_string_scalar("a\u{2028}b", true), None);
    let mut out = String::from("k: ");
    assert!(write_go_yaml_string(&mut out, "1", false).unwrap().is_ok());
    assert_eq!(out, "k: \"1\"");
    assert!(write_go_yaml_string(&mut out, "a\nb", false).is_none());
    assert_eq!(out, "k: \"1\"", "a declined string writes nothing");
}

/// A JSON string is always a string, so it takes go-yaml's choice whatever it is
/// spelled like: `"1"` is `"1"`, a date is `"2001-12-14"`, a key `~` is `"~"`.
#[test]
fn dom_scalar_for_json_is_the_encoders_choice_for_keys_and_values() {
    for (s, expected) in [
        ("abc", "abc"),
        ("1", "\"1\""),
        ("true", "\"true\""),
        ("~", "\"~\""),
        ("2001-12-14", "\"2001-12-14\""),
        ("1_000", "\"1_000\""),
        ("<<", "\"<<\""),
        ("", "\"\""),
        ("- x", "'- x'"),
    ] {
        for is_key in [false, true] {
            assert_eq!(
                go_yaml_dom_scalar(s, false, true, is_key).as_deref(),
                Some(expected),
                "{s:?} key={is_key}"
            );
        }
    }
    assert_eq!(go_yaml_dom_scalar("a\nb", false, true, false), None);
}

/// A YAML document's key spelled like another type is a typed key: echoed as
/// it is (the empty one is left to the caller), never quoted into a string key.
#[test]
fn dom_scalar_for_a_yaml_key_echoes_a_typed_spelling() {
    for s in [
        "200",
        "-1",
        "~",
        "null",
        "true",
        "1.5",
        "0x1f",
        "1_000",
        "2001-12-14",
        "2001-12-14T01:02:03Z",
        "2001-12-14 21:59:43",
    ] {
        assert_eq!(
            go_yaml_dom_scalar(s, false, false, true).as_deref(),
            Some(s),
            "{s:?}"
        );
        // A timestamp with a time in it holds a `:`, which flow context quotes (#5469).
        let want_in_flow = if s.contains(':') {
            format!("'{s}'")
        } else {
            s.to_string()
        };
        assert_eq!(
            go_yaml_dom_scalar(s, true, false, true).as_deref(),
            Some(want_in_flow.as_str()),
            "{s:?} flow"
        );
    }
    assert_eq!(go_yaml_dom_scalar("", false, false, true), None);
    // Anything that is a string takes the encoder's choice.
    assert_eq!(
        go_yaml_dom_scalar("a b", false, false, true).as_deref(),
        Some("a b")
    );
    assert_eq!(
        go_yaml_dom_scalar("x: y", false, false, true).as_deref(),
        Some("'x: y'")
    );
    assert_eq!(
        go_yaml_dom_scalar("- x", false, false, true).as_deref(),
        Some("'- x'")
    );
    assert_eq!(
        go_yaml_dom_scalar("a,b", true, false, true).as_deref(),
        Some("'a,b'")
    );
}

/// A YAML document's string value with no style: a spelling this reader calls a
/// string but yq types (a timestamp, `0b11`, `<<`) is a plain scalar of that
/// type and is left to the caller to echo; one the reader types too (`1_000` and `0X1F`
/// among them, #8594) can only be a string that was quoted or computed, and is quoted.
#[test]
fn dom_scalar_for_a_yaml_value_leaves_a_yq_typed_plain_scalar_alone() {
    for s in [
        "2001-12-14",
        "2001-12-14T01:02:03Z",
        "0b11",
        "0O17",
        "1__0.5",
    ] {
        assert_eq!(go_yaml_dom_scalar(s, false, false, false), None, "{s:?}");
    }
    for (s, expected) in [
        // A plain `<<` value carries its `!!merge` tag and is written behind it, so one that
        // reaches here untagged is a string, quoted in either context (#5833).
        ("<<", "\"<<\""),
        ("true", "\"true\""),
        ("1", "\"1\""),
        ("null", "\"null\""),
        ("~", "\"~\""),
        (".inf", "\".inf\""),
        ("+.inf", "\"+.inf\""),
        ("", "\"\""),
        ("abc", "abc"),
        ("a b", "a b"),
        ("- x", "'- x'"),
        ("yes", "yes"),
        ("1_000", "\"1_000\""),
        ("0X1F", "\"0X1F\""),
    ] {
        assert_eq!(
            go_yaml_dom_scalar(s, false, false, false).as_deref(),
            Some(expected),
            "{s:?}"
        );
    }
    assert_eq!(go_yaml_dom_scalar("a\nb", false, false, false), None);
    assert_eq!(
        go_yaml_dom_scalar("<<", true, false, false).as_deref(),
        Some("\"<<\"")
    );
}

/// #3587: every row is yq v4.53.3's output for the string as a mapping value
/// (`yq -p json -o yaml`, indent step 2), the literal block where go-yaml's emitter
/// allows one and double quotes where not.
#[test]
fn a_line_break_gives_a_literal_block_or_double_quotes_3587() {
    let value = |s: &str| go_yaml_multiline_scalar(s, "  ", 2);
    for (s, expected) in [
        ("x\ny", "|-\n  x\n  y"),
        ("p\n", "|\n  p"),
        ("\n", "|+\n"),
        ("a\n\nb\n\n", "|+\n  a\n\n  b\n"),
        ("\n\nc", "|-\n\n\n  c"),
        ("a\tb\nc", "|-\n  a\tb\n  c"),
        // A leading space asks for the indentation indicator.
        (" x\ny", "|2-\n   x\n  y"),
        ("x\n y", "|-\n  x\n   y"),
        // Refused by the emitter: a space before a break, a trailing space, a
        // character it will not write raw.
        ("x \ny", "\"x \\ny\""),
        ("x\ny ", "\"x\\ny \""),
        ("x\r\ny", "\"x\\r\\ny\""),
        ("x\u{85}\ny", "\"x\\N\\ny\""),
        ("\n\u{1F600}", "\"\\n\\U0001F600\""),
        ("a\nb\u{7F}", "\"a\\nb\\x7F\""),
        // Only U+2028/U+2029: single quotes, a break written raw and the next
        // character indented.
        ("a\u{2028}b", "'a\u{2028}  b'"),
        ("\u{2028}", "'\u{2028}'"),
        ("a\u{2028}", "'a\u{2028}'"),
        ("it's\u{2029}x", "'it''s\u{2029}  x'"),
        // ... unless a space touches the break, or a tab is present.
        (" \u{2028}", "\" \\L\""),
        ("\u{2028} ", "\"\\L \""),
        ("\u{2028}\t", "\"\\L\\t\""),
        ("a\rb", "\"a\\rb\""),
    ] {
        assert_eq!(value(s).as_deref(), Some(expected), "{s:?}");
    }
    assert_eq!(value("no break"), None);
}

/// #3587: the one deliberate divergence. go-yaml tests only the first character of
/// the string for the indentation indicator, so `"\n a"` is written `|-` and reads
/// back as `"\na"` (yq cannot read its own output); a literal block looks past the
/// leading breaks instead, as `stream_yaml_block_scalar` does for a source block.
#[test]
fn a_literal_block_looks_past_leading_breaks_for_its_indicator_3587() {
    assert_eq!(
        go_yaml_multiline_scalar("\n a", "  ", 2).as_deref(),
        Some("|2-\n\n   a")
    );
    // So does a folded one (#8745).
    assert_eq!(
        go_yaml_block_scalar("\n a", true, "  ", 2).as_deref(),
        Some(">2-\n\n   a")
    );
}

/// #8745: between two lines a folded block has an empty line only where folding would
/// join them, and a kept run has none after its last line (#8749).
#[test]
fn a_folded_block_reads_back_as_its_string_8745() {
    let written = |s: &str| go_yaml_block_scalar(s, true, "  ", 2);
    for (s, want) in [
        ("a\nb\n", ">\n  a\n\n  b\n"),
        ("a\n  more\n", ">\n  a\n    more"),
        ("a\n  more\nb", ">-\n  a\n    more\n  b"),
        ("a\n\n  more", ">-\n  a\n\n    more"),
        ("a\n\tb", ">-\n  a\n  \tb"),
        ("a\n\n", ">+\n  a\n"),
        ("\ta", ">2-\n  \ta"),
        ("a\nb\n\n", ">+\n  a\n\n  b\n"),
        (" a\nb\nc", ">2-\n   a\n  b\n\n  c"),
    ] {
        assert_eq!(written(s).as_deref(), Some(want), "{s:?}");
    }
}

/// #3587: `yaml_emitter_check_simple_key`: a key over 128 bytes or with a break is
/// written `? key`, the scalar chosen as a value's is.
#[test]
fn explicit_keys_follow_the_emitters_simple_key_rule_3587() {
    let key = |s: &str| go_yaml_explicit_key_scalar(s, "  ", 2);
    assert_eq!(key("plain"), None);
    assert_eq!(key(&"k".repeat(128)), None);
    assert_eq!(key(&"k".repeat(129)), Some("k".repeat(129)));
    assert_eq!(
        key(&format!("{} x", "k".repeat(129))),
        Some(format!("{} x", "k".repeat(129)))
    );
    assert_eq!(
        key(&format!("- {}", "k".repeat(129))),
        Some(format!("'- {}'", "k".repeat(129)))
    );
    assert_eq!(key("a\nb").as_deref(), Some("|-\n  a\n  b"));
    assert_eq!(key("a\r").as_deref(), Some("\"a\\r\""));
    assert_eq!(key("a\u{2028}").as_deref(), Some("'a\u{2028}'"));
    // The long-key path takes the single-line quoting rule: a tab forces double quotes.
    assert_eq!(
        key(&format!("a\t{}", "k".repeat(129))).as_deref(),
        Some(&*format!("\"a\\t{}\"", "k".repeat(129)))
    );
}

/// #2796: the tag yaml.v3's `resolve` gives a plain scalar, which is what an assigned tag
/// is compared with. Every row is captured from yq v4.53.3 (`tag = "<tag>"` printing
/// nothing exactly when `<tag>` is the row's).
#[test]
fn plain_scalars_resolve_to_the_tag_go_yaml_compares_2796() {
    for (text, tag) in [
        ("", "!!null"),
        ("~", "!!null"),
        ("null", "!!null"),
        ("true", "!!bool"),
        ("False", "!!bool"),
        ("yes", "!!str"),
        ("1", "!!int"),
        ("0x1F", "!!int"),
        ("0o17", "!!int"),
        ("1_000", "!!int"),
        ("-5", "!!int"),
        ("1.5", "!!float"),
        ("1e3", "!!float"),
        (".5", "!!float"),
        (".inf", "!!float"),
        ("-.INF", "!!float"),
        (".nan", "!!float"),
        ("-0", "!!float"),
        ("2001-12-14", "!!timestamp"),
        ("<<", "!!merge"),
        ("x", "!!str"),
        ("1.2.3", "!!str"),
        ("0x", "!!str"),
    ] {
        assert_eq!(go_yaml_resolved_tag(text), tag, "{text:?}");
    }
}

/// #5467: a plain flow scalar is quoted by its characters alone, whatever type it reads as.
#[test]
fn flow_plain_scalar_quoting_follows_the_flow_indicators() {
    for s in [
        "x:y",
        "http://a",
        "12:30:45",
        "2001-12-14T21:59:43Z",
        "a?b",
        "?x",
        ":x",
        "x:",
        "a b:c d",
    ] {
        assert!(flow_plain_needs_single_quotes(s), "{s:?}");
    }
    for s in ["abc", "a b", "1", "true", "null", "1.5", "a#b", "-x", "a-b"] {
        assert!(!flow_plain_needs_single_quotes(s), "{s:?}");
    }
}
