use super::*;
use crate::yaml::{YamlError, YamlIndex};

/// #6976: a document-start line is a `---` marker, not any line that begins with `---`: a key
/// such as `----` or `---a` is no marker, and its block scalar may not sit at column 0.
/// #6978: nor is a header that follows a key, a `- ` or a flow key on a real marker line.
#[test]
fn a_key_starting_with_three_dashes_is_not_a_document_start_line_6976() {
    // The header is the last `>` or `|` of the line, as `block_content_indent` is handed it.
    let is = |text: &str| {
        let bytes = text.as_bytes();
        let header = bytes
            .iter()
            .rposition(|&b| matches!(b, b'>' | b'|'))
            .unwrap_or(0);
        YamlString::is_document_start_line(bytes, header)
    };
    for marker in [
        "--- >",
        "--- |-",
        "---\t>",
        "  --- >",
        "--- >\r\n",
        "--- !!str >",
        "--- &a >",
        "--- &a !!str  |",
        "--- !<tag:yaml.org,2002:str> >",
        "---\t&a\t!t >",
        // A non-verbatim tag may end in `:` (`!x:` is a tag, not a key, #8822).
        "--- !x: >",
    ] {
        assert!(is(marker), "{marker:?} is a marker line");
    }
    // A marker with no header: the position is the marker's own.
    assert!(YamlString::is_document_start_line(b"---\n", 0));
    assert!(YamlString::is_document_start_line(b"---", 0));
    for key in [
        "----: >", "---a: >", "---: >", "--: >", "-- >", "- >", "a: >",
    ] {
        assert!(!is(key), "{key:?} is no marker line");
    }
    for after_marker in [
        "--- x: >",
        "--- x: |",
        "--- - >",
        "--- &a x: >",
        "--- !!str x: >",
        "--- [a]: >",
        "--- ? x: >",
        "--- &x: >",
        "--- !x : >",
    ] {
        assert!(
            !is(after_marker),
            "{after_marker:?}: the header belongs to a node on the marker line"
        );
    }
    // A `>` or `|` inside a trailing comment is no header, whatever precedes the comment.
    for in_comment in ["--- # c >", "--- &a # c |", "---\t#>"] {
        assert!(
            !is(in_comment),
            "{in_comment:?}: the header is in a comment"
        );
    }
    // The line the position is on decides, not the first line of the text.
    assert!(!YamlString::is_document_start_line(b"---\n----: >", 10));
    assert!(YamlString::is_document_start_line(b"a: 1\n--- >", 9));
}

/// #8798: a block scalar's base indent is the column of the innermost enclosing dash,
/// explicit `?` / `:` marker, or mapping key — whether the header sits on its own line
/// below the marker, after extra spaces past `-` / `?` / `:`, or after a collection on the
/// value side of an explicit entry.
#[test]
fn block_scalar_owner_column_after_markers_and_extra_spaces_8798() {
    for (doc, want) in [
        // Shape 1: header on its own line after an explicit marker
        ("- ?\n  |2-\n     x\n  : 1\n", r#"[{" x":1}]"#),
        ("- ? # c\n  |2-\n     x\n  : 1\n", r#"[{" x":1}]"#),
        ("- ? # comment:\n  |2-\n     x\n  : 1\n", r#"[{" x":1}]"#),
        ("- ? !tag\n  |2-\n     x\n  : 1\n", r#"[{" x":1}]"#),
        ("-   ?\n    |2-\n       x\n    : 1\n", r#"[{" x":1}]"#),
        ("- - ?\n    |2-\n       x\n    : 1\n", r#"[[{" x":1}]]"#),
        ("- ? k\n  :\n    |2-\n     x\n", r#"[{"k":" x"}]"#),
        ("- ? k\n  : -\n      |2-\n       x\n", r#"[{"k":[" x"]}]"#),
        (
            "- ? k\n  : a:\n      |2-\n       x\n",
            r#"[{"k":{"a":" x"}}]"#,
        ),
        (
            "- ? k\n  : ?\n      |2-\n       x\n    : 1\n",
            r#"[{"k":{" x":1}}]"#,
        ),
        // Shape 2: more than one space after `-`
        ("-  ? |2-\n     x\n   : 1\n", r#"[{"x":1}]"#),
        ("-   ? |2-\n      x\n    : 1\n", r#"[{"x":1}]"#),
        ("-  a: |2-\n     x\n", r#"[{"a":"x"}]"#),
        ("-   a: |2-\n      x\n", r#"[{"a":"x"}]"#),
        ("-  |2-\n   x\n", r#"[" x"]"#),
        ("-   -  |2-\n      x\n", r#"[["x"]]"#),
        ("-  -  a: |2-\n        x\n", r#"[[{"a":"x"}]]"#),
        ("-  &a k: |2-\n     x\n", r#"[{"k":"x"}]"#),
        ("-  k: &a |2-\n     x\n", r#"[{"k":"x"}]"#),
        ("-  \"a # b\": |2-\n     x\n", r#"[{"a # b":"x"}]"#),
        ("-  \"- a\": |2-\n     x\n", r#"[{"- a":"x"}]"#),
        // Shape 3: collection on the value side of an explicit entry
        ("- ? k\n  : - |2-\n      x\n", r#"[{"k":["x"]}]"#),
        ("- ? k\n  : a: |2-\n      x\n", r#"[{"k":{"a":"x"}}]"#),
        ("- ? k\n  : ? |2-\n      x\n    : 1\n", r#"[{"k":{"x":1}}]"#),
        ("? k\n: - |2-\n    x\n", r#"{"k":["x"]}"#),
        ("? k\n:  -  |2-\n     x\n", r#"{"k":["x"]}"#),
        ("? k\n: a: |2-\n    x\n", r#"{"k":{"a":"x"}}"#),
        ("? k\n:  a: |2-\n     x\n", r#"{"k":{"a":"x"}}"#),
        ("? k\n: &a b: |2-\n     x\n", r#"{"k":{"b":" x"}}"#),
        (
            "-  ? k\n   :  -  a: |2-\n           x\n",
            r#"[{"k":[{"a":"x"}]}]"#,
        ),
        // Quoted keys with marker-like prefixes at column 0
        ("\"- a\": |2-\n   x\n", r#"{"- a":" x"}"#),
        ("\": a\": |2-\n   x\n", r#"{": a":" x"}"#),
        ("\"? a\": |2-\n   x\n", r#"{"? a":" x"}"#),
        // CRLF and lone CR variants for own-line lookback
        ("- ?\r\n  |2-\r\n     x\r\n  : 1\r\n", r#"[{" x":1}]"#),
        ("- ?\r  |2-\r     x\r  : 1\r", r#"[{" x":1}]"#),
    ] {
        let bytes = doc.as_bytes();
        let index = YamlIndex::build(bytes).unwrap_or_else(|e| panic!("{doc:?}: {e:?}"));
        assert_eq!(index.root(bytes).to_json_document(), want, "{doc:?}");
    }
}

/// #6067: the writers that transcode a double-quoted body to JSON, and the one that streams it,
/// hand a body to [`decode_double_quoted`] when it holds a break they do not fold
/// ([`double_quoted_needs_decoder`]). The two must agree with the decoder on every body, or the
/// YAML and JSON outputs of one scalar differ: every body of up to six characters over the
/// breaks, blanks, a backslash, an `n` (so `\n` is an escape) and U+0085.
#[test]
fn the_json_writers_agree_with_the_decoder_on_every_short_body_6067() {
    const ALPHABET: [char; 8] = ['\\', '\n', '\r', ' ', '\t', 'a', 'n', '\u{85}'];
    let mut checked = 0usize;
    let mut body = String::new();
    // Odometer over the alphabet, lengths 1..=6.
    for len in 1..=6usize {
        let mut digits = vec![0usize; len];
        loop {
            body.clear();
            body.extend(digits.iter().map(|&d| ALPHABET[d]));
            // A body that does not decode (an escape that does not exist, a backslash at the
            // end) is an error in every writer and says nothing about the dispatch.
            if let Ok(decoded) = decode_double_quoted(body.as_bytes(), false) {
                let mut want = String::new();
                write_json_string(&mut want, &decoded);
                let text = format!("\"{body}\"");
                let scalar = YamlString::DoubleQuoted {
                    text: text.as_bytes(),
                    start: 0,
                    json_sourced: false,
                };
                let mut whole = String::new();
                write_yaml_string_to_json_at(&mut whole, &scalar).expect("decodes");
                assert_eq!(whole, want, "whole-document writer, body {body:?}");
                let mut streamed = String::new();
                stream_yaml_string_to_json(&mut streamed, &scalar)
                    .unwrap_or_else(|_| panic!("decodes: {body:?}"));
                assert_eq!(streamed, want, "streaming writer, body {body:?}");
                checked += 1;
            }
            // Next body.
            let mut at = len;
            loop {
                if at == 0 {
                    break;
                }
                at -= 1;
                digits[at] += 1;
                if digits[at] < ALPHABET.len() {
                    break;
                }
                digits[at] = 0;
                if at == 0 {
                    at = usize::MAX;
                    break;
                }
            }
            if at == usize::MAX {
                break;
            }
        }
    }
    assert!(checked > 100_000, "only {checked} bodies decoded");
}

/// #3600: a JSON document has no merge key, so its mappings list `<<` as the ordinary key it
/// is, where a plain `<<` read as YAML merges it in.
#[test]
fn test_json_sourced_mapping_has_no_merge_key_3600() {
    use crate::jq::document::DocumentValue;

    let text = br#"{"<<":{"y":1},"a":2}"#;
    let keys = |index: &YamlIndex| {
        let root = index.root(text);
        let mapping = root.first_child().expect("one document");
        let fields = mapping.value().as_object().expect("a mapping");
        let mut names = Vec::new();
        let mut rest = fields.clone();
        while let Some((field, next)) = rest.uncons() {
            names.push(field.key().as_str().expect("a string key").to_string());
            rest = next;
        }
        (names, fields.find("y").is_some())
    };
    let plain = b"{<<: {y: 1}, a: 2}";
    let plain_yaml = YamlIndex::build(plain).unwrap();
    let plain_root = plain_yaml.root(plain);
    let plain_mapping = plain_root.first_child().expect("one document");
    let plain_fields = plain_mapping.value().as_object().expect("a mapping");
    assert!(plain_fields.find("y").is_some());
    // Quoted, it is a string key to a YAML reader too (#8740).
    let yaml = YamlIndex::build(text).unwrap();
    assert_eq!(
        keys(&yaml),
        (vec!["<<".to_string(), "a".to_string()], false)
    );
    let json = YamlIndex::build_json_sourced(text).unwrap();
    assert_eq!(
        keys(&json),
        (vec!["<<".to_string(), "a".to_string()], false)
    );
}

/// #1881: the block-child step rounds `indent` up to the next multiple of the indent width.
#[test]
fn test_deeper_yaml_indent_rounds_up_to_the_next_multiple_1881() {
    // (indent width, -I) -> child width: exact multiples just add `-I`.
    for (width, step, want) in [
        (0, 2, 2),
        (2, 2, 4),
        (4, 4, 8),
        (4, 2, 6),
        (4, 3, 6),
        (4, 5, 5),
        (4, 6, 6),
        (6, 4, 8),
        (8, 4, 12),
        (5, 3, 6),
        (3, 1, 4),
        (3, 0, 3),
    ] {
        let indent = " ".repeat(width);
        assert_eq!(
            deeper_yaml_indent(&indent, step, ' ').len(),
            want,
            "{width} -> -I {step}"
        );
    }
    // The existing prefix is kept (a compact step is literal spaces even under `--tab`).
    assert_eq!(deeper_yaml_indent("  ", 1, '\t'), "  \t");
    assert_eq!(deeper_yaml_indent("", 1, '\t'), "\t");
}

/// #4923: the scientific writer asks the tie-break question about the mantissa's digits
/// instead of rewriting an owned `String`, so it has to hit exactly the doubles the rewrite
/// would: dyadic values on both sides of yq's `1e6`/`1e-4` thresholds and over a wide exponent
/// range, in both signs, where `{f:e}` can land on the away-from-zero side of an exact decimal
/// tie. Every tie found must come out one digit lower than the uncorrected `{f:e}` spelling.
#[test]
fn write_float_yq_scientific_agrees_on_exact_ties_4923() {
    let mut ties = 0;
    let mut checked = 0;
    for k in -1000..1000 {
        for odd in [1.0, 3.0, 5.0, 7.0, 9.0, 11.0, 13.0, 15.0, 33.0, 99.0] {
            for sign in [1.0, -1.0] {
                let f = sign * odd * (2.0f64).powi(k);
                if !f.is_finite() || !yq_float_is_scientific(f) {
                    continue;
                }
                let mut written = alloc::string::String::new();
                write_float_yq(&mut written, f).unwrap();
                assert_eq!(written, format_float_yq(f), "{f:e}");
                checked += 1;
                let sci = alloc::format!("{f:e}");
                let (mantissa, exp) = sci.split_once('e').unwrap();
                if crate::jq::shortest_decimal_is_wrong_tie(f, mantissa, exp.parse().unwrap()) {
                    ties += 1;
                    let uncorrected = alloc::format!(
                        "{mantissa}e{}{:02}",
                        if f.abs() < 1.0 { '-' } else { '+' },
                        exp.parse::<i32>().unwrap().unsigned_abs()
                    );
                    assert_ne!(written, uncorrected, "{f:e} is a tie and was not corrected");
                }
            }
        }
    }
    assert!(checked > 10_000, "{checked}");
    // A tie `jq_bare_float_display`'s own tests pin (#2542): one ULP off `2^-25`'s exact
    // `...3125e-8` midpoint, where Rust prints the odd digit and yq the even one.
    let mut written = alloc::string::String::new();
    write_float_yq(&mut written, 2.9802322387695313e-8).unwrap();
    assert_eq!(written, "2.9802322387695312e-08");
    assert!(ties > 0, "no exact tie among {checked} values");
}

/// #4915: the allocation-free float printer must spell every float exactly as
/// `format_float_yq` does -- ordinary magnitudes with an even or odd last digit, the exact
/// decimal ties the correction rewrites, the scientific range, and both signs.
#[test]
fn write_float_yq_agrees_with_format_float_yq_4915() {
    let mut cases: alloc::vec::Vec<f64> = alloc::vec![
        0.0,
        -0.0,
        0.5,
        -0.5,
        1.5,
        2.5,
        0.1,
        0.30000000000000004,
        123456.789,
        999999.5,
        1000000.5,
        1e-4,
        9.9999e-5,
        1e-5,
        1e20,
        -1e20,
        1.2345675e6,
        5e-324,
        f64::MAX,
        f64::MIN_POSITIVE,
    ];
    // Exact ties: halves and quarters at several magnitudes.
    for k in 0..64 {
        cases.push(f64::from(k) + 0.5);
        cases.push(f64::from(k) / 4.0);
        cases.push((2.0f64).powi(k - 20) * 1.5);
    }
    // A deterministic spread of bit patterns and decimal-looking values.
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for _ in 0..20_000 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let f = f64::from_bits(state);
        if f.is_finite() {
            cases.push(f);
        }
        let digits = (state >> 40) as f64;
        cases.push(digits / 10f64.powi(((state >> 8) % 12) as i32));
    }
    for f in cases {
        let mut fast = String::new();
        write_float_yq(&mut fast, f).unwrap();
        assert_eq!(fast, format_float_yq(f), "{f:e}");
    }
}

/// #2438: [`yq_float_is_scientific`] is stated arithmetically because it
/// runs once per document float on the DOM decode path, but the rule it
/// encodes is "`format!("{f:e}")`'s exponent is outside `-4..6`". This
/// keeps that string form as the *oracle* and asserts the two agree.
///
/// The grid is boundary-first, because that is the only place the two
/// could disagree: both boundaries, the double immediately below each,
/// and the extremes at either end of the range. `999999.9999999999` is
/// the decimal spelling of the double below `1e6`, kept as a literal so
/// the row is readable next to the computed one. The pseudorandom tail
/// (a plain LCG, no dev-dependency) covers the interior: half as raw bit
/// patterns, which spread over the whole exponent range, and half as
/// mantissa-times-power-of-ten values clustered around the boundaries,
/// which raw bits essentially never land near.
#[test]
fn yq_float_is_scientific_agrees_with_the_exponent_it_replaces() {
    /// The rule as originally written: read the exponent back out of
    /// Rust's shortest-round-trip exponential rendering.
    fn exponent_says_scientific(f: f64) -> bool {
        let sci = format!("{f:e}");
        let exp: i32 = sci
            .split_once('e')
            .expect("always has an 'e'")
            .1
            .parse()
            .expect("always a valid i32");
        !(-4..6).contains(&exp)
    }

    let below_1e_minus_4 = f64::from_bits(1e-4f64.to_bits() - 1);
    let below_1e6 = f64::from_bits(1e6f64.to_bits() - 1);
    let mut cases = vec![
        0.0,
        1e-4,
        below_1e_minus_4,
        1e6,
        below_1e6,
        999_999.999_999_999_9,
        5e-324,
        f64::MIN_POSITIVE,
        f64::MAX,
        1.0,
        0.5,
        99_999.0,
        100_000.0,
        1e-5,
        1e5,
    ];
    // Negatives of every row above: the predicate reads `f.abs()`, so a
    // sign that leaked into either side would show up only here.
    for i in 0..cases.len() {
        cases.push(-cases[i]);
    }
    // `-0.0` is not `-(0.0)` as a literal to the parser in every
    // position, so it is spelled out rather than relied on above.
    cases.push(-0.0);

    // A plain LCG (Knuth's MMIX constants) -- deterministic, no
    // dev-dependency, and the seed is fixed so a failure reproduces.
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    };
    for _ in 0..256 {
        let f = f64::from_bits(next());
        if f.is_finite() {
            cases.push(f);
        }
    }
    for _ in 0..256 {
        // Mantissa in [1, 10), exponent in -8..=8 -- straddles both
        // boundaries densely.
        let mantissa = 1.0 + (next() >> 11) as f64 / (1u64 << 53) as f64 * 9.0;
        let exp = (next() % 17) as i32 - 8;
        let f = mantissa * 10f64.powi(exp);
        if f.is_finite() {
            cases.push(f);
            cases.push(-f);
        }
    }

    for f in cases {
        assert_eq!(
            yq_float_is_scientific(f),
            exponent_says_scientific(f),
            "disagreed for {f:e} (bits {:#x})",
            f.to_bits()
        );
    }
}

/// Helper to get the first document from the root document array.
/// All YAML documents are wrapped in a virtual root sequence.
fn first_doc<W: AsRef<[u64]> + core::fmt::Debug>(root: YamlCursor<'_, W>) -> YamlValue<'_, W> {
    match root.value() {
        YamlValue::Sequence(elements) => elements
            .into_iter()
            .next()
            .expect("expected at least one document"),
        other => panic!("expected root to be document array (sequence), got {other:?}"),
    }
}

/// #1191/#1193 code review originally exercised `resolve_alias_chain`/
/// `resolve_alias_target_cursor` against a `depth`-hop alias chain built
/// via `a{i}: &a{i} *a{i-1}` (each link anchoring the previous alias).
/// #1374 closed that shape off at parse time (`&anchor *alias` is
/// invalid YAML -- an alias node carries no properties of its own, and
/// it was the *only* way to construct a chain more than one hop deep),
/// so a `YamlIndex::build`-produced index can no longer reach depth 2 by
/// any valid input. The 1-hop tests below cover the walk's entry and
/// exit; the `*_through_rewired_index` / `*_past_max_alias_chain_depth`
/// tests after them rebuild the multi-hop and ceiling cases on top of
/// `YamlIndex::rewire_alias_target` (test-only), which is the only way
/// left to put an alias behind an alias.
#[test]
fn test_as_str_resolves_one_hop_alias() {
    use crate::jq::document::DocumentValue;

    let yaml = "a0: &a0 hello\nz: *a0\n";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());
    let YamlValue::Mapping(fields) = first_doc(root) else {
        panic!("expected root document to be a mapping");
    };
    let z = fields.find("z").expect("z field must exist");
    assert_eq!(z.as_str().as_deref(), Some("hello"));
}

#[test]
fn test_tag_resolves_one_hop_alias() {
    let yaml = "a0: &a0 hello\nz: *a0\n";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());
    let YamlValue::Mapping(fields) = first_doc(root) else {
        panic!("expected root document to be a mapping");
    };
    let z_cursor = fields.find_cursor("z").expect("z field must exist");
    assert_eq!(z_cursor.tag(), "!!str");
}

/// The document every rewired-index test below starts from: two
/// ordinary 1-hop aliases of the same anchor.
const REWIRE_YAML: &str = "a0: &a0 hello\nb: *a0\nz: *a0\n";

/// Cursor to the value of top-level key `name` in the first document.
fn top_level_cursor<'a>(index: &'a YamlIndex, yaml: &'a str, name: &str) -> YamlCursor<'a> {
    let YamlValue::Mapping(fields) = first_doc(index.root(yaml.as_bytes())) else {
        panic!("expected root document to be a mapping");
    };
    fields
        .find_cursor(name)
        .unwrap_or_else(|| panic!("{name} field must exist"))
}

/// Builds `REWIRE_YAML` and repoints `z`'s alias at `target` (another
/// top-level key) via `YamlIndex::rewire_alias_target`. `"b"` yields the
/// 2-hop chain `z -> b -> a0` no valid document can spell since #1374;
/// `"z"` yields a self-loop, i.e. an unbounded chain in one node.
fn rewired_index(target: &str) -> YamlIndex {
    let mut index = YamlIndex::build(REWIRE_YAML.as_bytes()).unwrap();
    let target_bp = top_level_cursor(&index, REWIRE_YAML, target).bp_pos;
    let z_bp = top_level_cursor(&index, REWIRE_YAML, "z").bp_pos;
    index.rewire_alias_target(z_bp, target_bp);
    index
}

/// `resolve_alias_chain`'s loop body (the alias-behind-alias hop) is
/// unreachable from any parser-built index since #1374; this keeps it
/// exercised through `as_str`, the accessor #1191 first fixed.
#[test]
fn test_as_str_resolves_two_hop_alias_through_rewired_index() {
    use crate::jq::document::DocumentValue;

    let index = rewired_index("b");
    let z = top_level_cursor(&index, REWIRE_YAML, "z").value();
    assert_eq!(z.as_str().as_deref(), Some("hello"));
}

/// Same for `resolve_alias_target_cursor`'s loop body, via `tag()`
/// (#1193's cursor-side fix).
#[test]
fn test_tag_resolves_two_hop_alias_through_rewired_index() {
    let index = rewired_index("b");
    assert_eq!(top_level_cursor(&index, REWIRE_YAML, "z").tag(), "!!str");
}

/// `type_name`'s own `Alias` arm resolves the chain too (#1193/PR
/// #1314); it was only ever reached through the CLI tests #1374 removed,
/// so pin it directly, at 1 hop and at 2.
#[test]
fn test_type_name_resolves_alias_chain() {
    use crate::jq::document::DocumentValue;

    let plain = YamlIndex::build(REWIRE_YAML.as_bytes()).unwrap();
    assert_eq!(
        top_level_cursor(&plain, REWIRE_YAML, "z")
            .value()
            .type_name(),
        "string"
    );

    let rewired = rewired_index("b");
    assert_eq!(
        top_level_cursor(&rewired, REWIRE_YAML, "z")
            .value()
            .type_name(),
        "string"
    );
}

/// #1191 code review: a chain past `MAX_ALIAS_CHAIN_DEPTH` must panic
/// cleanly (a controlled `assert_depth` failure), not silently succeed
/// and not stack-overflow -- otherwise an off-by-one in
/// `resolve_alias_chain`'s loop would go uncaught. A self-looping alias
/// is that chain without the 65,537 nodes the pre-#1374 version built.
#[test]
#[should_panic(expected = "nesting depth exceeds limit")]
fn test_as_str_panics_past_max_alias_chain_depth() {
    use crate::jq::document::DocumentValue;

    let index = rewired_index("z");
    let _ = top_level_cursor(&index, REWIRE_YAML, "z").value().as_str();
}

/// #1193/PR #1314 code review: the same ceiling check for
/// `resolve_alias_target_cursor`, via `tag()`.
#[test]
#[should_panic(expected = "nesting depth exceeds limit")]
fn test_tag_panics_past_max_alias_chain_depth() {
    let index = rewired_index("z");
    let _ = top_level_cursor(&index, REWIRE_YAML, "z").tag();
}

/// #1247 coverage: `YamlStringError::message()`'s `InvalidUtf8` arm and
/// `Display` (which now defers to `message()`) were never directly
/// exercised by any test — `InvalidEscape` reaches `.message()`
/// indirectly through other decode-failure paths, but nothing calls
/// `Display` at all. Mirrors `JsonError`'s own `test_json_error_display`
/// in `src/json/light.rs`, which covers its sibling type's variants via
/// `.to_string()` the same way.
#[test]
fn test_yaml_string_error_display() {
    assert_eq!(
        YamlStringError::InvalidUtf8.to_string(),
        "invalid UTF-8 in string"
    );
    assert_eq!(
        YamlStringError::InvalidEscape.to_string(),
        "invalid escape sequence"
    );
}

/// #1247 code review: `string_decode_error()`'s `Alias` arm resolves the
/// *whole* alias chain first (mirroring `as_str`'s own #1191 fix, per
/// the doc comment directly above the `Alias` arm), so an alias to an
/// undecodable string still reports the decode failure instead of
/// silently answering "not a decode failure". Never exercised directly
/// before — originally built a 2-hop chain (`z` -> `a1` -> `a0`), but
/// #1374 closed off that anchor-on-alias shape at parse time (invalid
/// YAML -- an alias node carries no properties of its own, and it was
/// the only way to build a multi-hop chain), so this is now 1-hop
/// (`z` -> `a0`) terminating in a double-quoted string with an invalid
/// escape sequence (`\q`, not one of the recognized single-char
/// escapes), then calls `string_decode_error()` on the still-unresolved
/// `Alias` value.
#[test]
fn test_string_decode_error_resolves_alias_chain_1247() {
    use crate::jq::document::DocumentValue;

    let yaml = "a0: &a0 \"bad\\qescape\"\nz: *a0\n";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());
    let YamlValue::Mapping(fields) = first_doc(root) else {
        panic!("expected root document to be a mapping");
    };
    let z = fields.find("z").expect("z field must exist");
    assert!(
        matches!(&z, YamlValue::Alias { .. }),
        "expected z to still be an unresolved Alias value"
    );
    assert_eq!(z.string_decode_error(), Some("invalid escape sequence"));
}

#[test]
fn test_simple_mapping_navigation() {
    let yaml = b"name: Alice";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // First document should be a mapping
    match first_doc(root) {
        YamlValue::Mapping(fields) => {
            assert!(!fields.is_empty());
        }
        other => panic!("expected mapping, got {other:?}"),
    }
}

#[test]
fn test_double_quoted_string() {
    let yaml = b"name: \"Alice\"";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Root should be at position 0
    assert_eq!(root.text_position(), Some(0));

    // First document should be a mapping
    if let YamlValue::Mapping(fields) = first_doc(root) {
        assert!(!fields.is_empty());
        if let Some((field, _rest)) = fields.uncons() {
            // Key should be "name"
            if let YamlValue::String(k) = field.key() {
                assert_eq!(&*k.as_str().unwrap(), "name");
            } else {
                panic!("expected string key");
            }
            // Value should be "Alice"
            if let YamlValue::String(v) = field.value() {
                assert_eq!(&*v.as_str().unwrap(), "Alice");
            } else {
                panic!("expected string value");
            }
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_single_quoted_string() {
    let yaml = b"name: 'Alice'";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::String(s)) = fields.find("name") {
            assert_eq!(&*s.as_str().unwrap(), "Alice");
        }
    }
}

#[test]
fn test_unquoted_string() {
    let yaml = b"name: Alice";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::String(s)) = fields.find("name") {
            assert_eq!(&*s.as_str().unwrap(), "Alice");
        }
    }
}

#[test]
fn test_duplicate_mapping_key_find_is_last_wins() {
    // YAML 1.2 / yq: `.a` on a mapping with a duplicate key resolves to
    // the *last* occurrence, not the first (issue #174).
    let yaml = b"a: 1\na: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::String(s)) = fields.find("a") {
            assert_eq!(&*s.as_str().unwrap(), "2");
        } else {
            panic!("expected string scalar \"2\"");
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_mapping_find_skips_undecodable_key_1247() {
    // A key carrying a dangling non-continuable UTF-8 byte is a
    // structurally valid scalar that `as_str()` cannot decode. It used to
    // `?` out of `find` entirely, hiding the *valid* `b: 2` after it, so
    // `.b` answered `null` while `keys` still listed `b` (#1247).
    let yaml = b"\"a\xe4b\": 1\nb: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    let YamlValue::Mapping(fields) = first_doc(root) else {
        panic!("expected mapping");
    };
    // Deliberately not `{other:?}` in these panics: `YamlValue`'s `Debug`
    // reaches the shared index and prints it whole.
    if let Some(YamlValue::String(s)) = fields.find("b") {
        assert_eq!(&*s.as_str().unwrap(), "2");
    } else {
        panic!("find should reach b past an undecodable key");
    }
    let cursor = fields
        .find_cursor("b")
        .expect("find_cursor should reach b past an undecodable key");
    if let YamlValue::String(s) = cursor.value() {
        assert_eq!(&*s.as_str().unwrap(), "2");
    } else {
        panic!("find_cursor should reach the string scalar \"2\"");
    }
}

#[test]
fn test_escape_double_quote() {
    let s = YamlString::DoubleQuoted {
        text: b"\"hello\\nworld\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "hello\nworld");
}

#[test]
fn test_escape_single_quote() {
    let s = YamlString::SingleQuoted {
        text: b"'it''s'",
        start: 0,
    };
    assert_eq!(&*s.as_str().unwrap(), "it's");
}

// =========================================================================
// Comprehensive as_str() escape tests (old decode path)
// =========================================================================
// These tests verify the decode_double_quoted and decode_single_quoted
// functions handle all YAML escape sequences correctly.

#[test]
fn test_decode_double_quoted_tab_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"hello\\tworld\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "hello\tworld");
}

#[test]
fn test_decode_double_quoted_carriage_return_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"line\\rbreak\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "line\rbreak");
}

#[test]
fn test_decode_double_quoted_backslash_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"path\\\\to\\\\file\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "path\\to\\file");
}

#[test]
fn test_decode_double_quoted_quote_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"say \\\"hello\\\"\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "say \"hello\"");
}

#[test]
fn test_decode_double_quoted_null_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"null\\0char\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "null\0char");
}

#[test]
fn test_decode_double_quoted_bell_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"bell\\achar\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "bell\x07char");
}

#[test]
fn test_decode_double_quoted_backspace_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"back\\bspace\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "back\x08space");
}

#[test]
fn test_decode_double_quoted_formfeed_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"form\\ffeed\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "form\x0Cfeed");
}

#[test]
fn test_decode_double_quoted_vertical_tab_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"vert\\vtab\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "vert\x0Btab");
}

#[test]
fn test_decode_double_quoted_escape_char_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"esc\\echar\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "esc\x1Bchar");
}

#[test]
fn test_decode_double_quoted_hex_escape_non_ascii() {
    // \xNN with value > 0x7F takes the char::from_u32(val) path.
    let s = YamlString::DoubleQuoted {
        text: b"\"caf\\xe9\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "café");
}

#[test]
fn test_decode_double_quoted_unicode_escape() {
    // \uNNNN 4-digit escape -> char::from_u32(codepoint).
    let s = YamlString::DoubleQuoted {
        text: b"\"caf\\u00e9\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "café");
    let s2 = YamlString::DoubleQuoted {
        text: b"\"\\u1234\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s2.as_str().unwrap(), "\u{1234}");
}

#[test]
fn test_to_json_double_quoted_non_ascii_and_leading_plus() {
    // Exercises transcode_double_quoted_to_json (non-ASCII \x escape) and
    // write_yaml_scalar_as_json (leading-'+' integer and float).
    let yaml = b"s: \"caf\\xe9\"\ni: +123\nf: +1.5\n";
    let index = YamlIndex::build(yaml).unwrap();
    let json = index.root(yaml).to_json_document();
    assert!(json.contains("\"i\":123"), "got {json}");
    assert!(json.contains("\"f\":1.5"), "got {json}");
}

#[test]
fn test_stream_json_double_quoted_non_ascii_and_leading_plus() {
    // Streaming counterpart of the test above: exercises
    // stream_transcode_double_quoted_to_json and stream_yaml_scalar_as_json.
    let yaml = b"s: \"caf\\xe9\"\ni: +123\nf: +1.5\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_json_document(&mut out, IndentSpec::COMPACT, false)
        .unwrap();
    assert!(out.contains("\"i\":123"), "got {out}");
    assert!(out.contains("\"f\":1.5"), "got {out}");
}

/// Streaming counterpart of `test_transcode_double_quoted_next_line_escape`
/// / `test_transcode_double_quoted_nbsp_escape` — `stream_transcode_-
/// double_quoted_to_json`'s `\N`/`\_` branches had no dedicated test at
/// all before #532, which is how they were missed when the
/// `stream_json_escape` policy fix landed for the `\x`/`\u` escape
/// paths: both stream U+0085/U+00A0 as raw UTF-8, matching yq.
#[test]
fn test_stream_transcode_double_quoted_next_line_and_nbsp_escape() {
    let yaml = b"s: \"next\\Nline\"\nt: \"non\\_break\"\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_json_document(&mut out, IndentSpec::COMPACT, false)
        .unwrap();
    assert!(out.contains("\"s\":\"next\u{0085}line\""), "got {out}");
    assert!(out.contains("\"t\":\"non\u{00a0}break\""), "got {out}");
}

/// `\L`/`\P` (U+2028/U+2029) are the one pair still hardcoded rather than
/// routed through `stream_json_escape` — yq always JSON-escapes them,
/// even as raw literal bytes, unlike `\N`/`\_`. Pin that this streaming
/// path still escapes them after the #532 fix.
#[test]
fn test_stream_transcode_double_quoted_line_and_paragraph_separator_escape() {
    let yaml = b"s: \"line\\Lsep\"\nt: \"para\\Psep\"\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_json_document(&mut out, IndentSpec::COMPACT, false)
        .unwrap();
    assert!(out.contains("\"s\":\"line\\u2028sep\""), "got {out}");
    assert!(out.contains("\"t\":\"para\\u2029sep\""), "got {out}");
}

/// Issue #222: mapping keys are always strings and never dropped. An
/// alias key resolves to its anchored scalar (26DV, E76Z); a complex
/// (sequence/mapping/null) key becomes "" but keeps its entry. Both
/// emitter twins must produce identical JSON.
#[test]
fn test_mapping_keys_resolve_and_are_never_dropped() {
    let cases: &[(&[u8], &str)] = &[
        // Alias key resolves to the anchored scalar
        (
            b"top1:\n  key1: &a scalar1\ntop3:\n  *a : scalar3\n",
            "{\"top1\":{\"key1\":\"scalar1\"},\"top3\":{\"scalar1\":\"scalar3\"}}",
        ),
        // E76Z: alias keys both directions
        (b"&a a: &b b\n*b : *a\n", "{\"a\":\"b\",\"b\":\"a\"}"),
        // Complex (sequence) key -> "" but the entry survives
        (
            b"{a: [b, c], [d, e]: f}\n",
            "{\"a\":[\"b\",\"c\"],\"\":\"f\"}",
        ),
        // Explicit null key -> "" (kept)
        (b"? []\n: x\n", "{\"\":\"x\"}"),
    ];

    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        let mut streamed = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        let input = core::str::from_utf8(yaml).unwrap();
        assert_eq!(json, *expected, "to_json mismatch for {input:?}");
        assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
    }
}

/// `stream_json_document`/`to_json_document` unwrap a single-document
/// root (`bp_pos == 0` with exactly one element) but must pass multi-
/// document roots through as a JSON array, matching yq. Covers the
/// non-single-document fallback branch in `stream_json_document`.
#[test]
fn test_json_document_multi_doc_wraps_in_array() {
    let yaml = b"a: 1\n---\nb: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    let json = root.to_json_document();
    let mut streamed = String::new();
    root.stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
        .unwrap();

    assert_eq!(json, r#"[{"a":1},{"b":2}]"#);
    assert_eq!(streamed, json);
}

/// Issue #222: block scalars are always strings — never type-inferred
/// (`|- 123` is "123", not 123) and never null when empty (K858,
/// 2G84/02). Both emitter twins must agree.
#[test]
fn test_block_scalars_are_always_strings() {
    let cases: &[(&[u8], &str)] = &[
        (b"a: |-\n  123\n", "{\"a\":\"123\"}"),
        (b"a: |-\n  true\n", "{\"a\":\"true\"}"),
        (b"a: >-\n  null\n", "{\"a\":\"null\"}"),
        // K858: empty block scalars are "" (and keep chomping preserves \n)
        (
            b"strip: >-\n\nclip: >\n\nkeep: |+\n\n",
            "{\"strip\":\"\",\"clip\":\"\",\"keep\":\"\\n\"}",
        ),
    ];

    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        let mut streamed = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        let input = core::str::from_utf8(yaml).unwrap();
        assert_eq!(json, *expected, "to_json mismatch for {input:?}");
        assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
    }
}

/// Issue #344: keep chomping preserves the block's own empty lines, not the
/// break that ended the indicator line. That break belongs to the header's
/// `s-b-comment` (YAML 1.2 §8.1.1.2), so a block with no content lines *and*
/// no empty lines is `""` — the two used to be conflated and every such block
/// gained a `"\n"` it never had.
///
/// The boundary is one empty line, so both sides of it are pinned here. Note
/// `l-empty` ends in `b-as-line-feed`: a blank final line with no break is not
/// an empty line, which is why `a: |+\n   ` is `""` while `a: |+\n   \n` is
/// `"\n"`. Expected values are mikefarah/yq v4.53.3.
#[test]
fn test_content_less_keep_block_scalars_have_no_break() {
    let cases: &[(&[u8], &str)] = &[
        // Nothing at all after the header, with and without a final break
        (b"a: |+", "{\"a\":\"\"}"),
        (b"a: |+\n", "{\"a\":\"\"}"),
        (b"a: >+", "{\"a\":\"\"}"),
        (b"a: >+\n", "{\"a\":\"\"}"),
        // Explicit indentation indicator takes a different path into the
        // decoders and used to fabricate the same break (2G84/03)
        (b"a: |2+\n", "{\"a\":\"\"}"),
        (b"a: >2+\n", "{\"a\":\"\"}"),
        // The block need not be at EOF: a sibling key or a comment line ends
        // it just as well
        (b"a: |+\nb: 2\n", "{\"a\":\"\",\"b\":2}"),
        (b"a: >+\nb: 2\n", "{\"a\":\"\",\"b\":2}"),
        (b"a: |+\n# comment\n", "{\"a\":\"\"}"),
        // As a sequence item rather than a mapping value
        (b"- |+\n", "[\"\"]"),
        (b"- >+\n", "[\"\"]"),
        // Blank final line with no break: not an `l-empty`, so still ""
        (b"a: |+\n   ", "{\"a\":\"\"}"),
        // Boundary: one genuine empty line is one `\n`, and its leading
        // spaces are indentation, not content (JEF9/01)
        (b"a: |+\n\n", "{\"a\":\"\\n\"}"),
        (b"a: >+\n\n", "{\"a\":\"\\n\"}"),
        (b"a: |+\n   \n", "{\"a\":\"\\n\"}"),
        (b"a: |+\n\n\n", "{\"a\":\"\\n\\n\"}"),
        (b"a: |+\n  \n  \n", "{\"a\":\"\\n\\n\"}"),
        // Strip and clip were always right on these shapes — pin them so a
        // future fix cannot drift them the other way
        (b"a: |-\n", "{\"a\":\"\"}"),
        (b"a: |\n", "{\"a\":\"\"}"),
        (b"a: >-\n", "{\"a\":\"\"}"),
        (b"a: >\n", "{\"a\":\"\"}"),
    ];

    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        let mut streamed = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        let input = core::str::from_utf8(yaml).unwrap();
        assert_eq!(json, *expected, "to_json mismatch for {input:?}");
        assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
    }
}

/// Issue #222: quoted-string line folding must drop trailing *literal*
/// whitespace before a literal line break while preserving *escaped*
/// whitespace as content, and all three decoders — `as_str` (DOM),
/// `to_json_document` (String twin), `stream_json_document` (stream twin)
/// — must agree. Expected values are pinned by the YAML Test Suite
/// (DE56, NP9H, 6WPF, 7A4E, PRH3, NAT4) and mikefarah/yq v4.53.3.
#[test]
fn test_quoted_fold_whitespace_three_decoders_agree() {
    let cases: &[(&[u8], &str)] = &[
        // DE56: escaped tabs (\t and \<TAB>) are content and survive the
        // fold; literal tabs/spaces before the break fold away
        (b"\"1 trailing\\t\n    tab\"", "1 trailing\t tab"),
        (b"\"2 trailing\\t  \n    tab\"", "2 trailing\t tab"),
        (b"\"3 trailing\\\t\n    tab\"", "3 trailing\t tab"),
        (b"\"4 trailing\\\t  \n    tab\"", "4 trailing\t tab"),
        (b"\"5 trailing\t\n    tab\"", "5 trailing tab"),
        (b"\"6 trailing\t  \n    tab\"", "6 trailing tab"),
        // NP9H: literal tab before an escaped line break is content
        (
            b"\"folded \nto a space,\t\n \nto a line feed, or \t\\\n \\ \tnon-content\"",
            "folded to a space,\nto a line feed, or \t \tnon-content",
        ),
        // 6WPF: flow folding with empty lines
        (b"\"\n  foo \n \n    bar\n\n  baz\n\"", " foo\nbar\nbaz "),
        // 7A4E / PRH3: trailing space folds, leading tab on the
        // continuation line is indentation
        (
            b"\" 1st non-empty\n\n 2nd non-empty \n\t3rd non-empty \"",
            " 1st non-empty\n2nd non-empty 3rd non-empty ",
        ),
        (
            b"' 1st non-empty\n\n 2nd non-empty \n\t3rd non-empty '",
            " 1st non-empty\n2nd non-empty 3rd non-empty ",
        ),
        // NAT4: whitespace-only quoted strings
        (b"'  \n  '", " "),
        (b"\"  \n  \"", " "),
        (b"'\n\n  '", "\n"),
        // Escaped space before a fold is content (yq v4.53.3)
        (b"\"x\\ \ny\"", "x  y"),
        // Mid-line literal whitespace is content (yq v4.53.3)
        (b"\"a\tb\nc\"", "a\tb c"),
        (b"'a \t\nb'", "a b"),
    ];

    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();

        // DOM decoder (as_str)
        match first_doc(index.root(yaml)) {
            YamlValue::String(s) => {
                assert_eq!(
                    &*s.as_str().unwrap(),
                    *expected,
                    "as_str mismatch for {:?}",
                    core::str::from_utf8(yaml).unwrap()
                );
            }
            other => panic!("expected string document, got {other:?}"),
        }

        // String twin vs stream twin vs independently escaped expected
        let json = index.root(yaml).to_json_document();
        let mut streamed = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        let mut expected_json = String::new();
        write_json_string(&mut expected_json, expected);
        assert_eq!(
            json,
            expected_json,
            "to_json mismatch for {:?}",
            core::str::from_utf8(yaml).unwrap()
        );
        assert_eq!(
            streamed,
            expected_json,
            "stream_json mismatch for {:?}",
            core::str::from_utf8(yaml).unwrap()
        );
    }
}

/// #4913: go-yaml's scanner reads U+0085, U+2028 and U+2029 as line breaks inside a quoted
/// scalar and inside a flow collection's plain scalar. U+0085 folds like `\n`; U+2028/U+2029
/// stay in the value, and the blanks beside either are trimmed as beside any break. The
/// decoders (`as_str`) and both JSON writers (`to_json_document`, `stream_json_document`)
/// must agree, the last rows being near-misses that are not breaks. Expected JSON is
/// mikefarah/yq v4.53.3's `-o=json -I0` for the same text.
#[test]
fn test_unicode_line_breaks_fold_as_go_yaml_reads_them_4913() {
    let cases: &[(&str, &str)] = &[
        ("'x\u{85}y'", "\"x y\""),
        ("'x \u{85} y'", "\"x y\""),
        ("'x\u{2028}y'", "\"x\\u2028y\""),
        ("'x \u{2028} y'", "\"x\\u2028y\""),
        ("'x\t\u{2029}\ty'", "\"x\\u2029y\""),
        ("'x\u{85}\u{85}y'", "\"x\\ny\""),
        ("'x\n\u{85}y'", "\"x\\ny\""),
        ("'x\u{85}\ny'", "\"x\\ny\""),
        ("'x\u{2028}\ny'", "\"x\\u2028\\ny\""),
        ("'x\n\u{2028}y'", "\"x\\u2028y\""),
        ("'x\u{2028}\u{2028}y'", "\"x\\u2028\\u2028y\""),
        ("'x\r\u{85}y'", "\"x\\ny\""),
        ("'x\u{2028}\u{2029}y'", "\"x\\u2028\\u2029y\""),
        ("'x \n \u{2028} \n y'", "\"x\\u2028\\ny\""),
        ("'x\u{85}  \u{85}  y'", "\"x\\ny\""),
        ("'x\u{2026}y'", "\"x\u{2026}y\""),
        ("'x\u{e9}y'", "\"x\u{e9}y\""),
        ("'x\u{2027}y'", "\"x\u{2027}y\""),
        ("'x\u{202a}y'", "\"x\u{202a}y\""),
        ("'x\u{c2}y'", "\"x\u{c2}y\""),
        ("'x\u{2013}y'", "\"x\u{2013}y\""),
        ("\"x\u{85}y\"", "\"x y\""),
        ("\"x \u{85} y\"", "\"x y\""),
        ("\"x\u{2028}y\"", "\"x\\u2028y\""),
        ("\"x \u{2028} y\"", "\"x\\u2028y\""),
        ("\"x\t\u{2029}\ty\"", "\"x\\u2029y\""),
        ("\"x\u{85}\u{85}y\"", "\"x\\ny\""),
        ("\"x\n\u{85}y\"", "\"x\\ny\""),
        ("\"x\u{85}\ny\"", "\"x\\ny\""),
        ("\"x\u{2028}\ny\"", "\"x\\u2028\\ny\""),
        ("\"x\n\u{2028}y\"", "\"x\\u2028y\""),
        ("\"x\u{2028}\u{2028}y\"", "\"x\\u2028\\u2028y\""),
        ("\"x\r\u{85}y\"", "\"x\\ny\""),
        ("\"x\u{2028}\u{2029}y\"", "\"x\\u2028\\u2029y\""),
        ("\"x \n \u{2028} \n y\"", "\"x\\u2028\\ny\""),
        ("\"x\u{85}  \u{85}  y\"", "\"x\\ny\""),
        ("\"x\u{2026}y\"", "\"x\u{2026}y\""),
        ("\"x\u{e9}y\"", "\"x\u{e9}y\""),
        ("\"x\u{2027}y\"", "\"x\u{2027}y\""),
        ("\"x\u{202a}y\"", "\"x\u{202a}y\""),
        ("\"x\u{c2}y\"", "\"x\u{c2}y\""),
        ("\"x\u{2013}y\"", "\"x\u{2013}y\""),
        ("[x\u{85}y]", "[\"x y\"]"),
        ("[x \u{85} y]", "[\"x y\"]"),
        ("[x\u{2028}y]", "[\"x\\u2028y\"]"),
        ("[x \u{2028} y]", "[\"x\\u2028y\"]"),
        ("[x\u{85}\u{85}y]", "[\"x\\ny\"]"),
        ("[x\n\u{85}y]", "[\"x\\ny\"]"),
        ("[x\u{85}\ny]", "[\"x\\ny\"]"),
        ("[x\u{2028}\ny]", "[\"x\\u2028\\ny\"]"),
        ("[x\n\u{2028}y]", "[\"x\\u2028y\"]"),
        ("[x\u{2028}\u{2028}y]", "[\"x\\u2028\\u2028y\"]"),
        ("[x\r\u{85}y]", "[\"x\\ny\"]"),
        ("[x\u{2028}\u{2029}y]", "[\"x\\u2028\\u2029y\"]"),
        ("[x \n \u{2028} \n y]", "[\"x\\u2028\\ny\"]"),
        ("[x\u{85}  \u{85}  y]", "[\"x\\ny\"]"),
        ("[x\u{2026}y]", "[\"x\u{2026}y\"]"),
        ("[x\u{e9}y]", "[\"x\u{e9}y\"]"),
        ("[x\u{2027}y]", "[\"x\u{2027}y\"]"),
        ("[x\u{202a}y]", "[\"x\u{202a}y\"]"),
        ("[x\u{c2}y]", "[\"x\u{c2}y\"]"),
        ("[x\u{2013}y]", "[\"x\u{2013}y\"]"),
        // A backslash before any of the three continues the line (yq v4.53.3):
        ("\"x\\\u{85}   y\"", "\"xy\""),
        ("\"x\\\u{2028}   y\"", "\"xy\""),
        ("\"x\\\u{2029}\t y\"", "\"xy\""),
        ("\"x \\\u{85} y\"", "\"x y\""),
        ("\"x\\\u{85}\\\u{2028} y\"", "\"xy\""),
        ("\"x\\\n \\\u{85} y\"", "\"xy\""),
    ];
    assert!(cases.len() > 50, "the table lost rows");

    for (doc, expected_json) in cases {
        let yaml = doc.as_bytes();
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        let mut streamed = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        assert_eq!(&json, expected_json, "to_json mismatch for {doc:?}");
        assert_eq!(&streamed, expected_json, "stream_json mismatch for {doc:?}");

        // A quoted scalar at the root is also read by the DOM decoder.
        if !doc.starts_with('[') {
            match first_doc(index.root(yaml)) {
                YamlValue::String(s) => {
                    let mut as_json = String::new();
                    write_json_string(&mut as_json, &s.as_str().unwrap());
                    assert_eq!(&as_json, expected_json, "as_str mismatch for {doc:?}");
                }
                other => panic!("expected a string document for {doc:?}, got {other:?}"),
            }
        }
    }
}

/// #4913: the one-pass gate every scalar reader asks agrees with the three `contains` it
/// replaced plus a window scan for the three characters, at every length and alignment of a
/// body built from the bytes that matter (a quote, a backslash, both ASCII breaks, the lead
/// and continuation bytes of U+0085/U+2028/U+2029, their near-misses, plain text).
#[test]
fn test_body_is_verbatim_agrees_with_the_naive_gate_4913() {
    fn naive(bytes: &[u8], special: u8, unicode: bool) -> bool {
        let unicode_break = bytes.windows(2).any(|w| w == [0xC2, 0x85])
            || bytes
                .windows(3)
                .any(|w| w[0] == 0xE2 && w[1] == 0x80 && matches!(w[2], 0xA8 | 0xA9));
        if unicode && unicode_break {
            return false;
        }
        !bytes.contains(&special) && !bytes.contains(&b'\n') && !bytes.contains(&b'\r')
    }
    let alphabet: [&[u8]; 14] = [
        b"a",
        b"x",
        b" ",
        b"'",
        b"\\",
        b"\n",
        b"\r",
        b"\xC2\x85",
        b"\xE2\x80\xA8",
        b"\xE2\x80\xA9",
        b"\xE2\x80\xA6",
        b"\xC3\xA9",
        b"\xC2\xA0",
        b"\xE2\x80\xA7",
    ];
    let mut state = 0x4913_u64;
    let mut next = |n: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 33) as usize) % n
    };
    for case in 0..30_000 {
        let mut body = Vec::new();
        let pieces = next(14);
        for _ in 0..pieces {
            // Mostly plain text, so that a break is the exception, as in a document.
            let piece = if next(4) == 0 {
                alphabet[next(alphabet.len())]
            } else {
                alphabet[next(4)]
            };
            body.extend_from_slice(piece);
        }
        for (special, unicode) in [(b'\'', true), (b'\\', true), (b'\\', false), (b'\n', true)] {
            assert_eq!(
                body_is_verbatim(&body, special, unicode),
                naive(&body, special, unicode),
                "case {case}: {body:?}, special {special}, unicode {unicode}"
            );
        }
        assert_eq!(single_quoted_is_verbatim(&body), naive(&body, b'\'', true));
        assert_eq!(
            double_quoted_is_verbatim(&body, true),
            naive(&body, b'\\', false)
        );
        assert_eq!(
            double_quoted_is_verbatim(&body, false),
            naive(&body, b'\\', true)
        );
        assert_eq!(plain_is_verbatim(&body), naive(&body, b'\n', true));
    }
}

/// Every `ResolvedScalar` shape the two JSON-text writers can disagree
/// about, paired with source text that exercises each arm's own branch.
///
/// `Float` deliberately includes non-finite values: `resolve_plain`/
/// `resolve_tagged` never produce one (`parse_float` rejects an
/// overflowing literal to `Str` upstream), so these only reach the
/// defensive `None => "null"` arm -- which is exactly the kind of arm a
/// hand-maintained second copy used to be able to miss.
const RESOLVED_SCALAR_DRIFT_CASES: &[(ResolvedScalar, &str)] = &[
    (ResolvedScalar::Null, "null"),
    (ResolvedScalar::Null, "~"),
    (ResolvedScalar::Bool(true), "true"),
    (ResolvedScalar::Bool(false), "FALSE"),
    (ResolvedScalar::Int(0), "0"),
    (ResolvedScalar::Int(42), "0x2A"),
    (ResolvedScalar::Int(-1), "-1"),
    (ResolvedScalar::Int(i64::MIN), "-9223372036854775808"),
    (ResolvedScalar::Int(i64::MAX), "9223372036854775807"),
    // Preservable literals: echoed verbatim (#993).
    (ResolvedScalar::Float(1.0), "1.0"),
    (ResolvedScalar::Float(1.5), "1.50"),
    (ResolvedScalar::Float(f64::INFINITY), "1e400"),
    // Normalizable literals: rewritten to a JSON-safe spelling (#954).
    (ResolvedScalar::Float(1.0), "1."),
    (ResolvedScalar::Float(0.5), "+.5"),
    (ResolvedScalar::Float(1.0), "01.0"),
    // Neither: reconstructed, or nulled when JSON has no literal for it.
    (ResolvedScalar::Float(1.0), "not a float literal"),
    (ResolvedScalar::Float(1.0e21), "1.0e21"),
    (ResolvedScalar::Float(f64::INFINITY), ".inf"),
    (ResolvedScalar::Float(f64::NEG_INFINITY), "-.inf"),
    (ResolvedScalar::Float(f64::NAN), ".nan"),
    // Every escape class `stream_json_string`'s convention has to handle
    // (`write_json_body_yq`, which it delegates to, #2663), plus lengths on
    // both sides of the SIMD chunk thresholds.
    (ResolvedScalar::Str, ""),
    (ResolvedScalar::Str, "plain"),
    (ResolvedScalar::Str, "quote \" backslash \\"),
    (ResolvedScalar::Str, "tab \t newline \n return \r"),
    (
        ResolvedScalar::Str,
        "control \u{1} and \u{1f} and del \u{7f}",
    ),
    (
        ResolvedScalar::Str,
        "café ☮ 😁 multibyte past a 32-byte AVX2 chunk",
    ),
    (
        ResolvedScalar::Str,
        "a long ascii run with no escapes at all, comfortably past sixty-four bytes",
    ),
    (
        ResolvedScalar::Str,
        "long enough for the SIMD loop, then \" an escape near the very end",
    ),
];

/// `write_resolved_scalar_as_json` is the `&mut String` face of
/// `stream_resolved_scalar_as_json`; they must stay byte-identical.
///
/// They used to be two independently hand-maintained `match`es whose
/// `Str` arms did not even share an implementation -- the buffered one
/// scanned with SIMD, the streaming one byte-at-a-time (#965). This is
/// the regression guard for the collapse: if anyone re-splits them, or
/// adds a `ResolvedScalar` variant to one arm only, this fails.
#[test]
fn write_and_stream_resolved_scalar_as_json_agree() {
    for canonicalize in [false, true] {
        for (resolved, str_val) in RESOLVED_SCALAR_DRIFT_CASES {
            let mut buffered = String::new();
            write_resolved_scalar_as_json(&mut buffered, *resolved, str_val, canonicalize);

            let mut streamed = String::new();
            stream_resolved_scalar_as_json(&mut streamed, *resolved, str_val, canonicalize)
                .expect("writing into a String cannot fail");

            assert_eq!(
                buffered, streamed,
                "buffered/streaming drift for {resolved:?} with {str_val:?} \
                     (canonicalize={canonicalize})"
            );
        }
    }
}

/// Anchors a few of the drift cases to concrete output, so the test above
/// cannot pass by both writers becoming wrong in the same way.
#[test]
fn resolved_scalar_as_json_pins_the_awkward_arms() {
    let pin = |resolved: ResolvedScalar, str_val: &str, canonicalize: bool| {
        let mut out = String::new();
        write_resolved_scalar_as_json(&mut out, resolved, str_val, canonicalize);
        out
    };

    // i64::MIN is the one integer the hand-rolled digit loop cannot
    // negate, so it has its own branch in `write_i64`.
    assert_eq!(
        pin(ResolvedScalar::Int(i64::MIN), "-9223372036854775808", false),
        "-9223372036854775808"
    );
    assert_eq!(pin(ResolvedScalar::Int(0), "0", false), "0");
    // Hex is emitted from the parsed value, never echoed.
    assert_eq!(pin(ResolvedScalar::Int(42), "0x2A", false), "42");
    // A trailing zero survives (#993); a whole float keeps its `.0` (#169).
    assert_eq!(pin(ResolvedScalar::Float(1.5), "1.50", false), "1.50");
    assert_eq!(
        pin(ResolvedScalar::Float(1.0), "not a float literal", false),
        "1.0"
    );
    // ...but not once the scalar is known to be JSON-sourced (#996).
    assert_eq!(pin(ResolvedScalar::Float(1.5), "1.50", true), "1.5");
    // JSON has no `.inf`/`.nan` literal.
    assert_eq!(pin(ResolvedScalar::Float(f64::NAN), ".nan", false), "null");
    // yq's escape convention: `\u00xx` for C0, DEL left raw (#385).
    assert_eq!(
        pin(ResolvedScalar::Str, "a\u{1}b\u{7f}c", false),
        "\"a\\u0001b\u{7f}c\""
    );
    assert_eq!(
        pin(ResolvedScalar::Str, "q\"b\\t\tn\n", false),
        "\"q\\\"b\\\\t\\tn\\n\""
    );
}

/// Values ≥ 16 bytes with multibyte UTF-8, long enough to enter the SIMD
/// escape scanners (`find_json_escape`), including the 32-byte AVX2 loop.
const MULTIBYTE_JSON_VALUES: &[&str] = &[
    "love ♥ and peace ☮", // the original #230 repro value
    "café au lait, s'il vous plaît",
    "日本語のテキストはここにあります",
    "emoji 😁 in a string long enough for a full chunk",
];

fn multibyte_yaml() -> Vec<u8> {
    format!(
        "wanted: {}\nlatin: {}\ncjk: {}\nemoji: {}\n",
        MULTIBYTE_JSON_VALUES[0],
        MULTIBYTE_JSON_VALUES[1],
        MULTIBYTE_JSON_VALUES[2],
        MULTIBYTE_JSON_VALUES[3]
    )
    .into_bytes()
}

#[test]
fn test_to_json_multibyte_survives_simd_escape_scan() {
    // Regression test for the x86 signed-compare bug (#150/#230): the
    // AVX2/SSE2 `find_json_escape` kernels misread bytes >= 0x80 as
    // control characters, cutting multibyte UTF-8 mid-character (a panic
    // in callers slicing on the index, or corrupt output). On x86 this
    // drives the fixed kernels through the library `to_json()` /
    // `to_json_document()` path end-to-end.
    let yaml = multibyte_yaml();
    let index = YamlIndex::build(&yaml).unwrap();
    let json = index.root(&yaml).to_json_document();
    for expect in MULTIBYTE_JSON_VALUES {
        assert!(
            json.contains(expect),
            "multibyte content lost: {expect:?} not in {json}"
        );
    }

    // `to_json` (with the document wrapper) takes the same escape path.
    let wrapped = index.root(&yaml).to_json();
    assert!(wrapped.contains(MULTIBYTE_JSON_VALUES[0]), "got {wrapped}");
}

#[test]
fn test_stream_json_multibyte_survives_simd_escape_scan() {
    // Streaming counterpart of the test above (#150/#230).
    let yaml = multibyte_yaml();
    let index = YamlIndex::build(&yaml).unwrap();
    let mut out = String::new();
    index
        .root(&yaml)
        .stream_json_document(&mut out, IndentSpec::COMPACT, false)
        .unwrap();
    for expect in MULTIBYTE_JSON_VALUES {
        assert!(
            out.contains(expect),
            "multibyte content lost: {expect:?} not in {out}"
        );
    }
}

#[test]
fn test_stream_yaml_plain_scalars_verbatim() {
    // #175: source plain scalars must round-trip verbatim through the YAML
    // streaming path — preserving both type (`1`, `true`) and representation
    // (`1.0`, `.5`, `yes`), matching yq. Previously they were re-quoted as
    // strings (`a: "1"`).
    let yaml = b"a: 1\nb: true\nc: hello\nd: 1.0\ne: .5\nf: yes\ng: null\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(
        out,
        "a: 1\nb: true\nc: hello\nd: 1.0\ne: .5\nf: yes\ng: null"
    );
}

#[test]
fn test_stream_yaml_preserves_top_level_flow_container_style() {
    // #707: a node whose source used flow style must render as flow even
    // under the CLI's normal block `indent_spaces` (2), not just when the
    // whole document is forced flow via indent_spaces=0.
    let yaml = b"a: [1, 2, 3]\nb: {c: 1, d: 2}\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a: [1, 2, 3]\nb: {c: 1, d: 2}");
}

#[test]
fn test_stream_yaml_preserves_flow_sequence_nested_under_block_mapping() {
    // #707: a flow-styled value nested under a block mapping key stays
    // flow and inline, not exploded onto its own indented block lines.
    let yaml = b"top:\n  a: [1, 2, 3]\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "top:\n  a: [1, 2, 3]");
}

#[test]
fn test_stream_yaml_preserves_flow_sequence_item_nested_under_block_sequence() {
    // #707: a flow-styled sequence item nested under a block sequence
    // renders inline after `- `, not as its own nested block sequence.
    let yaml = b"a:\n  - [1, 2]\n  - 3\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a:\n  - [1, 2]\n  - 3");
}

#[test]
fn test_stream_yaml_preserves_flow_mapping_nested_under_block_mapping() {
    // #707: same as the sequence case above, but for a flow-styled
    // mapping value nested under a block mapping key.
    let yaml = b"a:\n  b: {x: 1, y: 2}\n  c: 3\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a:\n  b: {x: 1, y: 2}\n  c: 3");
}

#[test]
fn test_stream_yaml_flow_mapping_item_that_owns_a_foot_keeps_a_trailing_comma_5058() {
    // #5058: go-yaml writes `,}` for a non-empty flow mapping that owns a foot comment (yq v4.53.3).
    // An empty one, a flow sequence and an item whose comment heads the next item do not.
    for (yaml, expected) in [
        (
            &b"k:\n  - { a: 1, b: 2 }\n  # c\n"[..],
            "k:\n  - {a: 1, b: 2,}\n  # c",
        ),
        (
            b"k:\n  - { a: 1 } # l\n  # c\n",
            "k:\n  - {a: 1,} # l\n  # c",
        ),
        (b"k:\n  - {}\n  # c\n", "k:\n  - {}\n  # c"),
        (b"k:\n  - [1, 2]\n  # c\n", "k:\n  - [1, 2]\n  # c"),
        (
            b"k:\n  - { a: 1 }\n  # c\n  - 2\n",
            "k:\n  - {a: 1}\n  # c\n  - 2",
        ),
    ] {
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, expected, "{:?}", String::from_utf8_lossy(yaml));
    }
}

#[test]
fn test_stream_yaml_flow_and_block_siblings_are_independent() {
    // #707: per-node style, not a single document-wide switch — one
    // sibling stays flow while the other stays block.
    let yaml = b"a: [1, 2, 3]\nb:\n  x: 1\n  y: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a: [1, 2, 3]\nb:\n  x: 1\n  y: 2");
}

#[test]
fn test_stream_yaml_flow_in_flow_still_flow() {
    // Regression guard: flow nested inside flow (already-correct
    // pre-#707 behavior) keeps working once nodes can independently
    // opt into flow.
    let yaml = b"a: {b: [1, 2], c: {d: 3}}\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a: {b: [1, 2], c: {d: 3}}");
}

#[test]
fn test_stream_yaml_empty_flow_and_block_containers_unaffected() {
    // Empty containers are a special-cased early return regardless of
    // style, untouched by the #707 fix.
    let yaml = b"a: []\nb: {}\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a: []\nb: {}");
}

#[test]
fn test_stream_yaml_sequence_flow_style() {
    // #478: `stream_yaml_sequence` mirrors `stream_yaml_value`'s Sequence
    // flow/block duality, but its only caller (`--slurp`) always maps
    // `-I0` to indent_spaces=2 (yq_runner.rs's documented compact-YAML
    // quirk), so the flow-style (indent_spaces == 0) branch is
    // unreachable from the CLI. Exercise it directly as a library
    // caller would, combining cursors from two independent sources
    // (the reason this function exists over reusing `stream_yaml_value`'s
    // own Sequence arm, which requires one shared `YamlIndex`).
    let bytes_a = b"a: 1\n".to_vec();
    let index_a = YamlIndex::build(&bytes_a).unwrap();
    let bytes_b = b"b: 2\n".to_vec();
    let index_b = YamlIndex::build(&bytes_b).unwrap();

    let cursor_a = index_a.root(&bytes_a).first_child().unwrap();
    let cursor_b = index_b.root(&bytes_b).first_child().unwrap();

    let mut out = String::new();
    stream_yaml_sequence([cursor_a, cursor_b], &mut out, 0, 0, ' ', false).unwrap();
    assert_eq!(out, "[{a: 1}, {b: 2}]");
}

#[test]
fn test_stream_json_sequence_compact_and_pretty_757() {
    // #757: the JSON counterpart of `stream_yaml_sequence` above, added
    // for `map`'s CLI output streaming. Cursors from two independent
    // sources again — the point of a free function over
    // `stream_json_value`'s own Sequence arm, which walks one index's
    // cons-list. Duplicate mapping keys survive, which is what the
    // `OwnedValue`/`IndexMap` path this replaces could not represent.
    let bytes_a = b"a: 1\na: 2\n".to_vec();
    let index_a = YamlIndex::build(&bytes_a).unwrap();
    let bytes_b = b"b: {c: 3}\n".to_vec();
    let index_b = YamlIndex::build(&bytes_b).unwrap();

    let cursor_a = index_a.root(&bytes_a).first_child().unwrap();
    let cursor_b = index_b.root(&bytes_b).first_child().unwrap();

    let mut compact = String::new();
    stream_json_sequence([cursor_a, cursor_b], &mut compact, 0, 0, ' ', false).unwrap();
    assert_eq!(compact, r#"[{"a":1,"a":2},{"b":{"c":3}}]"#);

    let mut pretty = String::new();
    stream_json_sequence([cursor_a, cursor_b], &mut pretty, 0, 2, ' ', false).unwrap();
    assert_eq!(
            pretty,
            "[\n  {\n    \"a\": 1,\n    \"a\": 2\n  },\n  {\n    \"b\": {\n      \"c\": 3\n    }\n  }\n]"
        );
}

#[test]
fn test_stream_json_sequence_empty_757() {
    // The `[]` shortcut, mirroring `stream_yaml_sequence`'s own. Reached
    // by `map(f)` over an empty container, where `drain_atomic` yields no
    // elements at all.
    let bytes = b"a: 1\n".to_vec();
    let index = YamlIndex::build(&bytes).unwrap();
    let empty: [YamlCursor<'_, Vec<u64>>; 0] = [];

    let mut out = String::new();
    stream_json_sequence(empty, &mut out, 0, 2, ' ', false).unwrap();
    assert_eq!(out, "[]");
    // Silence the unused-binding warning while keeping the index alive
    // for the cursor lifetime the signature requires.
    let _ = index.root(&bytes);
}

#[test]
fn test_stream_yaml_sequence_block_style_mixed_container_and_scalar() {
    // Companion to `test_stream_yaml_sequence_flow_style` above: that one
    // covers the flow branch, this covers block style's two element
    // kinds (nested container vs. plain scalar) in the same pass.
    let bytes_a = b"a: 1\n".to_vec();
    let index_a = YamlIndex::build(&bytes_a).unwrap();
    let bytes_b = b"2\n".to_vec();
    let index_b = YamlIndex::build(&bytes_b).unwrap();

    let cursor_a = index_a.root(&bytes_a).first_child().unwrap();
    let cursor_b = index_b.root(&bytes_b).first_child().unwrap();

    let mut out = String::new();
    stream_yaml_sequence([cursor_a, cursor_b], &mut out, 0, 2, ' ', false).unwrap();
    // The mapping element renders in real yq's "compact" form (#785):
    // `- ` shares its line with the mapping's own first (and only)
    // field, rather than a bare `-` deferring the whole mapping to an
    // indented line of its own.
    assert_eq!(out, "- a: 1\n- 2");
}

#[test]
fn test_stream_yaml_multi_document_identity_streams_as_block_sequence() {
    // #746's `sort_keys`/`IndentSpec` threading touched
    // `stream_yaml_document`'s multi-document fallback line even though
    // its logic didn't change; exercise it directly rather than relying
    // on the single-document unwrap every other `stream_yaml_document`
    // test above takes.
    let yaml = b"a: 1\n---\nb: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    // Each mapping element renders in real yq's "compact" form (#785):
    // `- ` shares its line with the mapping's own first field, rather
    // than a bare `-` deferring the whole mapping to an indented line.
    assert_eq!(out, "- a: 1\n- b: 2");
}

#[test]
fn test_stream_yaml_sequence_item_anchor_stays_deferred_785() {
    // An anchor written on the item's own line (`- &x\n  ...`) occupies
    // the compact slot `stream_yaml_value`'s Sequence arm otherwise
    // gives to the value's first field/element, so the mapping stays
    // deferred to its own indented line rather than going compact -
    // matching real yq (verified against v4.53.3). Covers the
    // `cursor.anchor()` branch `stream_yaml_value`'s Sequence arm added
    // for #785.
    let yaml = b"- &x\n  a: 1\n  b: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "- &x\n  a: 1\n  b: 2");
}

#[test]
fn test_stream_yaml_sequence_item_anchor_stays_deferred_slurp_785() {
    // Same as `test_stream_yaml_sequence_item_anchor_stays_deferred_785`,
    // exercised through `stream_yaml_sequence` (the `--slurp` fast
    // path) instead of `stream_yaml_value`'s Sequence arm - covers the
    // equivalent `cursor.anchor()` branch added there for parity.
    let bytes_a = b"&x\n  a: 1\n  b: 2\n".to_vec();
    let index_a = YamlIndex::build(&bytes_a).unwrap();
    let cursor_a = index_a.root(&bytes_a).first_child().unwrap();

    let mut out = String::new();
    stream_yaml_sequence([cursor_a], &mut out, 0, 2, ' ', false).unwrap();
    assert_eq!(out, "- &x\n  a: 1\n  b: 2");
}

#[test]
fn test_stream_yaml_sequence_item_anchor_deferred_value_uses_compact_width_at_non_default_indent_slurp_1484(
) {
    // #1484: the `--slurp` counterpart of the
    // `..._1362` test below -- `stream_yaml_sequence`'s own
    // anchor/tag-deferred branch had the identical full-step-instead-
    // of-compact-width bug, invisible at the default `indent_spaces=2`
    // (where `deeper_yaml_indent`'s full step and `compact_yaml_indent`'s
    // fixed 2-column width coincide) but real at any wider setting.
    // Verified against real yq v4.53.3, which puts `a` at column 2 here
    // regardless of `indent_spaces`, not the pre-fix column 4.
    let bytes_a = b"&x\n  a: 1\n  b: 2\n".to_vec();
    let index_a = YamlIndex::build(&bytes_a).unwrap();
    let cursor_a = index_a.root(&bytes_a).first_child().unwrap();

    let mut out = String::new();
    stream_yaml_sequence([cursor_a], &mut out, 0, 4, ' ', false).unwrap();
    assert_eq!(out, "- &x\n  a: 1\n  b: 2");
}

#[test]
fn test_stream_yaml_sequence_item_anchor_deferred_value_uses_compact_width_at_non_default_indent_1362(
) {
    // #1362: at a non-default `--indent`, the anchor/tag deferred to its
    // own line (`- &x\n  ...`) must not push its value a full indent
    // step deeper -- it still occupies the `- ` slot, so the value nests
    // exactly as deep as `compact_yaml_indent` puts a non-anchored
    // element (2 columns), never `indent_spaces` columns. Verified
    // against real yq v4.53.3, which puts `a` at column 2 here (this
    // fixture has no outer nesting), not the pre-fix column 4 a bare
    // `deeper_yaml_indent` step produced.
    let yaml = b"- &x\n  a: 1\n  b: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(4), false)
        .unwrap();
    assert_eq!(out, "- &x\n  a: 1\n  b: 2");
}

#[test]
fn test_stream_yaml_sequence_item_dash_alone_mapping_value_not_truncated_835() {
    // #835: a block-sequence item whose value is a non-empty mapping,
    // written as a totally bare `-` on its own line (no anchor/tag,
    // nothing else on that line) followed by the indented mapping on
    // subsequent lines, used to re-serialize as a lone `-` with the
    // mapping silently dropped. `uncons_cursor` deliberately leaves such
    // a cursor pointed at the sequence-item *wrapper* (not the mapping
    // it defers to) for `corpus_stats`'s benefit; `is_yaml_cursor_container`
    // and `stream_yaml_value`'s `Mapping` arm both need
    // `YamlCursor::resolve_bare_seq_item` to see through it. Matches
    // real yq v4.53.3's "compact" re-serialization (#785).
    let yaml = b"-\n  a: 1\n  b: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "- a: 1\n  b: 2");
}

#[test]
fn test_stream_yaml_sequence_item_dash_alone_mapping_value_slurp_835() {
    // Same underlying bug as
    // `test_stream_yaml_sequence_item_dash_alone_mapping_value_not_truncated_835`,
    // exercised through `stream_yaml_sequence` (the `--slurp` fast path):
    // the single slurped "document" here is itself a one-item block
    // sequence whose item is a bare-dash-deferred mapping, so rendering
    // it recurses into `stream_yaml_value`'s Sequence arm - the same
    // `is_yaml_cursor_container`/`resolve_bare_seq_item` path, reached
    // through the other public entry point.
    let bytes_a = b"-\n  a: 1\n  b: 2\n".to_vec();
    let index_a = YamlIndex::build(&bytes_a).unwrap();
    let cursor_a = index_a.root(&bytes_a).first_child().unwrap();

    let mut out = String::new();
    stream_yaml_sequence([cursor_a], &mut out, 0, 2, ' ', false).unwrap();
    assert_eq!(out, "- - a: 1\n    b: 2");
}

/// Get the sole item's cursor from a single-document, single-element
/// top-level block sequence (`uncons_cursor` unresolved, as callers like
/// `is_yaml_cursor_container`/`stream_yaml_value` see it).
fn first_seq_item_cursor<'a, W: AsRef<[u64]> + core::fmt::Debug>(
    index: &'a YamlIndex<W>,
    yaml: &'a [u8],
) -> YamlCursor<'a, W> {
    let doc_cursor = index.root(yaml).first_child().unwrap();
    let YamlValue::Sequence(seq_elements) = doc_cursor.value() else {
        panic!("document should be a sequence");
    };
    seq_elements.uncons_cursor().unwrap().0
}

#[test]
fn test_is_yaml_cursor_container_needs_a_pre_resolved_cursor_835() {
    // Direct unit coverage of the classification bug (#835) and its
    // performance fix. `is_yaml_cursor_container` deliberately does
    // *not* resolve a bare `-` sequence-item wrapper itself (that
    // regressed the streaming render path when it did - see
    // `is_yaml_cursor_container`'s own doc comment), so it must return
    // `false` for a raw, unresolved wrapper even though the mapping it
    // wraps is non-empty...
    let yaml = b"-\n  a: 1\n  b: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let item_cursor = first_seq_item_cursor(&index, yaml);

    // The wrapper itself never has a TY bit - confirms this test is
    // actually exercising the wrapper case, not a cursor that was
    // already unwrapped by `uncons_cursor`.
    assert!(!item_cursor.is_container());
    assert!(!is_yaml_cursor_container(&item_cursor));

    // ...but correctly classifies as a container once resolved -
    // either explicitly (what `stream_yaml_value`'s callers do at their
    // own top level) or via `uncons_resolved_cursor` (what the
    // `Sequence` arm and the `DocumentElements` trait impl use at the
    // point a sequence item's cursor is extracted).
    let resolved = item_cursor.resolve_bare_seq_item();
    assert!(resolved.is_container());
    assert_ne!(resolved.bp_position(), item_cursor.bp_position());
    assert!(is_yaml_cursor_container(&resolved));

    let YamlValue::Sequence(seq_elements) = index.root(yaml).first_child().unwrap().value() else {
        panic!("document should be a sequence");
    };
    let (resolved_via_uncons, _rest) = seq_elements.uncons_resolved_cursor().unwrap();
    assert_eq!(resolved_via_uncons.bp_position(), resolved.bp_position());
    assert!(is_yaml_cursor_container(&resolved_via_uncons));
}

#[test]
fn test_resolve_bare_seq_item_is_noop_for_already_resolved_cursors_835() {
    // `resolve_bare_seq_item` must leave every non-wrapper shape
    // unchanged: a genuine container (compact-form item, already
    // unwrapped by `uncons_cursor`), a plain scalar, and a childless
    // (empty/null) bare-dash item.
    let compact = b"- a: 1\n  b: 2\n";
    let compact_index = YamlIndex::build(compact).unwrap();
    let compact_item = first_seq_item_cursor(&compact_index, compact);
    assert!(compact_item.is_container());
    assert_eq!(
        compact_item.resolve_bare_seq_item().bp_position(),
        compact_item.bp_position()
    );

    let scalar = b"- hello\n";
    let scalar_index = YamlIndex::build(scalar).unwrap();
    let scalar_item = first_seq_item_cursor(&scalar_index, scalar);
    assert!(!scalar_item.is_container());
    assert_eq!(
        scalar_item.resolve_bare_seq_item().bp_position(),
        scalar_item.bp_position()
    );

    let empty = b"-\n";
    let empty_index = YamlIndex::build(empty).unwrap();
    let empty_item = first_seq_item_cursor(&empty_index, empty);
    assert_eq!(
        empty_item.resolve_bare_seq_item().bp_position(),
        empty_item.bp_position()
    );
}

#[test]
fn test_stream_yaml_flow_mapping_sorts_keys_with_nonstring_key() {
    // `-S` with `IndentSpec::COMPACT` (forces flow style regardless of
    // source style, since `indent.width == 0`) and a non-string key,
    // covering `stream_yaml_value`'s flow-style `sort_keys` branch end
    // to end.
    //
    // A plain scalar key like `2` is *not* a non-string key here:
    // `YamlValue` has no `Int`/`Bool` variant at all (see its doc
    // comment) -- every scalar, key or value, resolves to `String`
    // (the `YamlString` sub-variant only distinguishes quote style),
    // and type resolution happens later at render time. An explicit
    // complex key (`? {a: 1}`) is genuinely outside the `String`
    // variant, and `key_string()`'s documented fallback for it is `""`.
    let yaml = b"k: hello\n? {a: 1}\n: v\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::COMPACT, true)
        .unwrap();
    // #8684: the collection key is written as one, as yq writes it in a flow mapping.
    assert_eq!(out, "{? {a: 1} : v, k: hello}");
}

#[test]
fn test_stream_yaml_flow_mapping_unsorted_with_nonstring_key() {
    // Same shape as above without `-S`: covers the flow style's
    // unsorted-loop non-string-key branch, which the sorted-loop test
    // above doesn't reach.
    let yaml = b"k: hello\n? {a: 1}\n: v\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(out, "{k: hello, ? {a: 1} : v}");
}

#[test]
fn test_stream_yaml_block_mapping_sorted_nested_and_nonstring_key() {
    // `-S` on a block-style mapping with an explicit complex key (see
    // the flow test above for why a plain scalar key doesn't exercise
    // this) that sorts before its string-keyed sibling (`key_string()`'s
    // `""` sorts first) and whose value is itself a nested non-empty
    // mapping: covers the sorted block loop's non-string-key branch and
    // its "nested container gets its own indented line" branch
    // together.
    let yaml = b"k: hello\n? {a: 1}\n:\n  y: 3\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), true)
        .unwrap();
    // #6496: the key is written as the flow mapping it is, as yq writes it.
    assert_eq!(out, "? {a: 1}\n: y: 3\nk: hello");
}

#[test]
fn test_stream_yaml_block_mapping_unsorted_nested_and_nonstring_key() {
    // Same shape as above without `-S`: covers the unsorted block
    // loop's non-string-key and nested-container branches, which the
    // sorted-loop test above doesn't reach (it's a separate code path,
    // not shared, since sorting needs to materialize into a `Vec` first).
    let yaml = b"k: hello\n? {a: 1}\n:\n  y: 3\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    // #6496: the key is written as the flow mapping it is, as yq writes it.
    assert_eq!(out, "k: hello\n? {a: 1}\n: y: 3");
}

#[test]
fn test_stream_yaml_alias_streams_as_yaml() {
    // `test_alias_resolves_wherever_the_anchor_is_in_scope` (below)
    // exercises `stream_json_value`'s `Alias` arm exclusively (its
    // cases assert JSON output, which has no alias syntax and so must
    // resolve); this covers the same input through `stream_yaml_value`'s
    // own `Alias` arm, reached via YAML-formatted output, which instead
    // preserves the alias literally rather than resolving it, matching
    // real yq (issue #712).
    let yaml = b"a: &x 1\nb: *x\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a: &x 1\nb: *x");
}

#[test]
fn test_stream_json_pretty_sorts_keys_with_quoted_and_nonstring_keys() {
    // `-S -o json` (pretty) on a *navigated* mapping cursor -- reached
    // via `stream_json` (what the M2 fast path calls for `.field`/
    // `.[0]`-style navigation results), not `stream_json_document`
    // (identity's `.` path): that one unwraps a single document through
    // the free function `stream_yaml_value_as_json` instead, never
    // touching `stream_json_value`'s own copy of this sort/key logic.
    //
    // A quoted key ("z") exercises the direct-transcode `Ok(true)` arm;
    // an explicit complex key (`? {a: 1}`) -- `YamlValue` has no
    // `Int`/`Bool` variant, so a plain scalar key like `2` is still
    // `String`, see
    // `test_stream_yaml_flow_mapping_sorts_keys_with_nonstring_key` --
    // exercises the non-string-key branch, together with the sorted
    // loop's indentation.
    let yaml = b"\"z\": 1\n? {a: 1}\n: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let doc_cursor = index.root(yaml).first_child().unwrap();
    let mut out = String::new();
    doc_cursor
        .stream_json(&mut out, IndentSpec::spaces(2), true)
        .unwrap();
    assert_eq!(out, "{\n  \"\": 2,\n  \"z\": 1\n}");
}

#[test]
fn test_stream_json_pretty_unsorted_with_quoted_and_nonstring_keys() {
    // Same shape as above without `-S`: covers `stream_json_value`'s
    // *unsorted* loop indentation, quoted-key, and non-string-key
    // branches, which the sorted-loop test above doesn't reach (it's a
    // separate code path, not shared).
    let yaml = b"\"z\": 1\n? {a: 1}\n: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let doc_cursor = index.root(yaml).first_child().unwrap();
    let mut out = String::new();
    doc_cursor
        .stream_json(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "{\n  \"z\": 1,\n  \"\": 2\n}");
}

#[test]
fn test_stream_json_sequence_of_mappings_sorts_keys_with_quoted_and_nonstring_keys() {
    // A mapping *nested inside a sequence* converts through the
    // free-function `stream_yaml_value_as_json` (not the cursor-method
    // `stream_json_value` the two tests above cover) --
    // `stream_json_value`'s own `Sequence` arm delegates to it per
    // element. Same key-shape coverage goal as those tests, plus a
    // plain unquoted key ("k") that the two tests above don't need: it
    // exercises this path's `Ok(false)`-then-`as_str`-success arm,
    // distinct from the quoted key's direct-transcode `Ok(true)`.
    let yaml = b"- \"z\": 1\n  k: 2\n  ? {a: 1}\n  : 3\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_json_document(&mut out, IndentSpec::spaces(2), true)
        .unwrap();
    assert_eq!(
        out,
        "[\n  {\n    \"\": 3,\n    \"k\": 2,\n    \"z\": 1\n  }\n]"
    );
}

#[test]
fn test_stream_json_sequence_of_mappings_unsorted_with_nonstring_key() {
    // Same shape as above without `-S`: covers
    // `stream_yaml_value_as_json`'s *unsorted* loop indentation,
    // plain-key, and non-string-key branches, which the sorted-loop
    // test above doesn't reach (it's a separate code path, not shared).
    let yaml = b"- \"z\": 1\n  k: 2\n  ? {a: 1}\n  : 3\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_json_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(
        out,
        "[\n  {\n    \"z\": 1,\n    \"k\": 2,\n    \"\": 3\n  }\n]"
    );
}

#[test]
fn test_stream_yaml_quoted_scalars_stay_quoted() {
    // #175: quoted source scalars are genuine strings and must keep their
    // quoting style so they don't turn into numbers/booleans on re-parse.
    let yaml = b"a: \"1\"\nb: 'true'\nc: \"hello\"\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a: \"1\"\nb: 'true'\nc: \"hello\"");
}

#[test]
fn test_stream_yaml_block_scalar_style_preserved_regardless_of_content_shape() {
    // Before #836, a block scalar's decoded value fell through to the
    // same smart-quoting path (needs_yaml_quoting / looks_like_yaml_
    // number) as any other decoded string, so a multiline value always
    // came back double-quoted with `\n` escapes and a value that merely
    // *looked* like a keyword/number lost its block style along with
    // it. Now every one of these keeps its source `|`/`>` style - the
    // shapes that used to need smart-quoting (multiline, `true`-
    // looking, number-looking, ...) are exactly why this covers so
    // many at once, not because they still take that path.
    let yaml = b"a: |-\n  hello\n  world\nb: |-\n  plain\nc: |-\n  true\nd: |-\n  123\ne: |-\n  1.5e+3\nf: |-\n  12x\ng: |-\n  1.5.5\nh: |-\n  +\ni: |-\n  +x\nj: |-\n  +5x\nk: >-\n  folded here\nl: |-\n  -foo\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    // Byte-for-byte match against the pinned real yq oracle (v4.53.3).
    assert_eq!(
        out,
        "a: |-\n  hello\n  world\n\
             b: |-\n  plain\n\
             c: |-\n  true\n\
             d: |-\n  123\n\
             e: |-\n  1.5e+3\n\
             f: |-\n  12x\n\
             g: |-\n  1.5.5\n\
             h: |-\n  +\n\
             i: |-\n  +x\n\
             j: |-\n  +5x\n\
             k: >-\n  folded here\n\
             l: |-\n  -foo"
    );
}

#[test]
fn test_stream_yaml_block_scalar_trailing_space_quoted() {
    // A literal block scalar preserves trailing spaces; the decoded value
    // cannot round-trip as a plain scalar and must be double-quoted.
    let yaml = b"t: |-\n  x \n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "t: \"x \"");
}

#[test]
fn test_needs_yaml_quoting_and_looks_like_yaml_number_malformed_shapes() {
    // Drives `needs_yaml_quoting`/`looks_like_yaml_number` directly with
    // the same malformed-number/keyword-looking shapes
    // `test_stream_yaml_block_scalar_style_preserved_regardless_of_
    // content_shape` used to exercise indirectly, before #836 made all
    // of them keep their block style instead of falling through to
    // smart quoting. Without this, a regression in either function
    // (e.g. misclassifying `+5x` as a number, or `1.5.5` as not one)
    // would ship with no test catching it - `needs_yaml_quoting`'s only
    // other caller here is `stream_yaml_nonstring_key`
    // (non-string/complex mapping keys), which no existing test drives
    // with numeric-edge-case content (#836 review).
    assert!(needs_yaml_quoting("true")); // resolves as a bool keyword
    assert!(needs_yaml_quoting("123")); // plain integer
    assert!(needs_yaml_quoting("1.5e+3")); // float with exponent
    assert!(!needs_yaml_quoting("12x")); // not a number: trailing non-digit
    assert!(!needs_yaml_quoting("1.5.5")); // not a number: two dots
    assert!(!needs_yaml_quoting("+x")); // not a number: sign with no digits after
    assert!(!needs_yaml_quoting("+5x")); // not a number: digits then non-digit
    assert!(!needs_yaml_quoting("+")); // `+` alone isn't a number and isn't a leading indicator (only `-` is)
    assert!(needs_yaml_quoting("-foo")); // leading `-` is a sequence indicator
                                         // #4858: a character the emitter will not write raw needs double quotes.
    assert!(needs_yaml_quoting("x\u{7f}y")); // DEL
    assert!(needs_yaml_quoting("x\u{90}y")); // C1 control
    assert!(needs_yaml_quoting("\u{feff}x")); // BOM
    assert!(needs_yaml_quoting("x\u{1F600}")); // astral
    assert!(!needs_yaml_quoting("x\u{e9}y")); // printable non-ASCII

    assert!(looks_like_yaml_number("123"));
    assert!(looks_like_yaml_number("-123"));
    assert!(looks_like_yaml_number("+123"));
    assert!(looks_like_yaml_number("1.5e+3"));
    assert!(looks_like_yaml_number("1.5e-3"));
    assert!(!looks_like_yaml_number(""));
    assert!(!looks_like_yaml_number("12x"));
    assert!(!looks_like_yaml_number("1.5.5"));
    assert!(!looks_like_yaml_number("+"));
    assert!(!looks_like_yaml_number("+x"));
    assert!(!looks_like_yaml_number("+5x"));
}

#[test]
fn test_stream_yaml_block_scalar_explicit_indent_digit_out_of_range_falls_back_to_quoted() {
    // The `succinctly yq` CLI's own `-I` flag caps at 7 (`0..=7`), so
    // `indent_spaces` can never reach double digits through the CLI -
    // but `stream_yaml_document`/`IndentSpec::spaces` are public
    // library API with no such range restriction, and YAML 1.2
    // §8.1.1.1 only allows a single digit (1-9) for an explicit
    // indent indicator. A content line needing the indicator at an
    // indent step the indicator can't represent must fall back to
    // quoting rather than emit an indicator that can't round-trip.
    let yaml = b"a: |2\n    foo\n  bar\nc: after\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(12), false)
        .unwrap();
    assert_eq!(out, "a: \"  foo\\nbar\\n\"\nc: after");
}

#[test]
fn test_stream_yaml_multiline_plain_folds_to_one_line() {
    // A multiline plain scalar decodes with folded spaces; verbatim
    // re-emission on one line preserves the decoded value. Blank lines
    // decode to `\n`, which cannot round-trip as a plain scalar: yq writes
    // it as a literal block in block context (#6737; it was double-quoted).
    let yaml = b"a: one\n  two\nb: one\n\n  two\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a: one two\nb: |-\n  one\n  two");
}

#[test]
fn test_long_plain_scalar_does_not_swallow_next_line() {
    // Regression for the SSE2 chunk-width bug found by the multibyte tests
    // above (#193): `skip_unquoted_simd` assumed `classify_yaml_chars`
    // scanned 32 bytes whenever 32 remained, but on non-AVX2 x86 the SSE2
    // classifier only scans 16 — so the parser skipped past the newline of
    // any plain scalar whose line ended in bytes 16..31 of the scan window
    // and folded the next mapping entry into the value. Pure ASCII, so the
    // failure is isolated to chunk-width accounting, not UTF-8 handling.
    let yaml = b"a: love and peace forever more x\nb: x\n";
    let index = YamlIndex::build(yaml).unwrap();
    let json = index.root(yaml).to_json_document();
    assert_eq!(json, r#"{"a":"love and peace forever more x","b":"x"}"#);
}

#[test]
fn test_decode_double_quoted_space_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"spaced\\ word\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "spaced word");
}

#[test]
fn test_decode_double_quoted_slash_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"path\\/to\\/file\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "path/to/file");
}

#[test]
fn test_decode_double_quoted_next_line_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"next\\Nline\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "next\u{0085}line");
}

#[test]
fn test_decode_double_quoted_nbsp_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"non\\_break\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "non\u{00A0}break");
}

#[test]
fn test_decode_double_quoted_line_separator_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"line\\Lsep\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "line\u{2028}sep");
}

#[test]
fn test_decode_double_quoted_paragraph_separator_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"para\\Psep\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "para\u{2029}sep");
}

#[test]
fn test_decode_double_quoted_hex_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"hex\\x41char\"", // \x41 = 'A'
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "hexAchar");
}

#[test]
fn test_decode_double_quoted_hex_control_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"ctrl\\x07char\"", // \x07 = bell
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "ctrl\x07char");
}

#[test]
fn test_decode_double_quoted_unicode_4digit_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"euro\\u20ACsign\"", // € = U+20AC
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "euro€sign");
}

#[test]
fn test_decode_double_quoted_unicode_8digit_escape() {
    let s = YamlString::DoubleQuoted {
        text: b"\"emoji\\U0001F600face\"", // 😀 = U+1F600
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "emoji😀face");
}

#[test]
fn test_decode_double_quoted_multiple_escapes() {
    let s = YamlString::DoubleQuoted {
        text: b"\"line1\\nline2\\ttabbed\\\\slash\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "line1\nline2\ttabbed\\slash");
}

#[test]
fn test_decode_double_quoted_escaped_newline_continuation() {
    // Backslash followed by actual newline = line continuation (no space)
    let s = YamlString::DoubleQuoted {
        text: b"\"line one\\\n  line two\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "line oneline two");
}

#[test]
fn test_decode_double_quoted_escaped_crlf_continuation() {
    let s = YamlString::DoubleQuoted {
        text: b"\"line one\\\r\n  line two\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "line oneline two");
}

/// #3380: a raw (unescaped) CR/LF byte inside a JSON string value is
/// literal content, not a YAML line-fold candidate -- confirmed live
/// against yq v4.53.3, which preserves it losslessly. Without
/// `json_sourced`, the identical byte sequence in a genuine
/// double-quoted YAML scalar folds per YAML 7.3 (see
/// `test_decode_double_quoted_escaped_crlf_continuation` above and
/// `transcode_double_quoted_to_json`'s own genuine-YAML-fold coverage
/// for that side).
#[test]
fn test_decode_double_quoted_json_sourced_raw_cr_not_folded_3380() {
    let s = YamlString::DoubleQuoted {
        text: b"\"x\ry\"",
        start: 0,
        json_sourced: true,
    };
    assert_eq!(&*s.as_str().unwrap(), "x\ry");
}

#[test]
fn test_decode_double_quoted_json_sourced_raw_lf_not_folded_3380() {
    let s = YamlString::DoubleQuoted {
        text: b"\"x\ny\"",
        start: 0,
        json_sourced: true,
    };
    assert_eq!(&*s.as_str().unwrap(), "x\ny");
}

#[test]
fn test_decode_double_quoted_json_sourced_raw_crlf_not_folded_3380() {
    let s = YamlString::DoubleQuoted {
        text: b"\"x\r\ny\"",
        start: 0,
        json_sourced: true,
    };
    assert_eq!(&*s.as_str().unwrap(), "x\r\ny");
}

/// The same raw byte, at the very same fixture, still folds when
/// `json_sourced` is false -- the flag is what changes the outcome,
/// not some other difference between these tests.
#[test]
fn test_decode_double_quoted_non_json_sourced_raw_cr_still_folds_3380() {
    let s = YamlString::DoubleQuoted {
        text: b"\"x\ry\"",
        start: 0,
        json_sourced: false,
    };
    assert_eq!(&*s.as_str().unwrap(), "x y");
}

/// #3589: Go's `encoding/json` (yq's JSON decoder) joins a high surrogate
/// escape and an *immediately following* low one into one character, and
/// reads every other surrogate escape as U+FFFD; the text after it decodes
/// normally. Each expected value is yq v4.53.3's.
#[test]
fn test_decode_double_quoted_json_sourced_surrogate_escapes_3589() {
    for (text, expected) in [
        (r#""\ud83d\ude00""#, "😀"),
        (r#""\uD83D\uDE00""#, "😀"),
        (r#""a\ud83d\ude00b""#, "a😀b"),
        (r#""\ud83d\ude00\ud83d\ude01""#, "😀😁"),
        (r#""\ud800\udc00""#, "\u{10000}"),
        (r#""\ud83d""#, "\u{FFFD}"),
        (r#""a\ud83d""#, "a\u{FFFD}"),
        (r#""\ude00""#, "\u{FFFD}"),
        (r#""\ude00\ud83d""#, "\u{FFFD}\u{FFFD}"),
        (r#""\ud83dx""#, "\u{FFFD}x"),
        (r#""\ud83d\u0041""#, "\u{FFFD}A"),
        (r#""\ud83d\n""#, "\u{FFFD}\n"),
        (r#""\ud83d\\ude00""#, "\u{FFFD}\\ude00"),
        (r#""\ud83d\ud83d\ude00""#, "\u{FFFD}😀"),
        (r#""\ud83d\ud83d""#, "\u{FFFD}\u{FFFD}"),
        // A BMP escape next to the surrogate range is unaffected.
        (r#""\ud7ff\ue000""#, "\u{D7FF}\u{E000}"),
    ] {
        let s = YamlString::DoubleQuoted {
            text: text.as_bytes(),
            start: 0,
            json_sourced: true,
        };
        assert_eq!(&*s.as_str().unwrap(), expected, "{text}");
    }
}

/// A YAML document has no such escape: go-yaml rejects a surrogate, and so
/// does this, for a pair and for a lone half alike.
#[test]
fn test_decode_double_quoted_non_json_sourced_surrogate_escape_is_an_error_3589() {
    for text in [r#""\ud83d\ude00""#, r#""\ud83d""#, r#""\ude00""#] {
        let s = YamlString::DoubleQuoted {
            text: text.as_bytes(),
            start: 0,
            json_sourced: false,
        };
        assert_eq!(s.as_str(), Err(YamlStringError::InvalidEscape), "{text}");
    }
}

/// go-yaml reads `\'` in a double-quoted scalar, which YAML 1.2 does not define; a JSON
/// string keeps refusing it, as yq's JSON reader does. All three decoders agree.
#[test]
fn test_decode_double_quoted_single_quote_escape_8759() {
    for (json_sourced, accepted) in [(false, true), (true, false)] {
        let text: &[u8] = br#""x\'y\'""#;
        let s = YamlString::DoubleQuoted {
            text,
            start: 0,
            json_sourced,
        };
        let body = &text[1..text.len() - 1];
        let mut transcoded = String::new();
        let mut streamed = String::new();
        let a = transcode_double_quoted_to_json(&mut transcoded, body, json_sourced);
        let b = stream_transcode_double_quoted_to_json(&mut streamed, body, json_sourced);
        if accepted {
            assert_eq!(s.as_str().unwrap(), "x'y'");
            assert_eq!((a, b), (Ok(()), Ok(())));
            assert_eq!(transcoded, r#""x'y'""#);
            assert_eq!(streamed, transcoded);
        } else {
            assert_eq!(s.as_str(), Err(YamlStringError::InvalidEscape));
            assert_eq!(a, Err(YamlStringError::InvalidEscape));
            assert_eq!(b, Err(YamlStringError::InvalidEscape));
        }
    }
}

/// #8801: cross-test proving `Parser::parse_double_quoted` (`build_semi_index_yq` and
/// `build_semi_index_json_strict`) NEVER accepts an escape that any of the three double-quoted
/// decoders (`decode_double_quoted`, `transcode_double_quoted_to_json`,
/// `stream_transcode_double_quoted_to_json`) refuses. Covers all 256 single-byte escapes,
/// multi-byte Unicode line breaks, and `\x`/`\u`/`\U` edge cases.
#[test]
fn test_parser_never_accepts_what_double_quoted_decoders_refuse_8801() {
    let check_body = |body: &[u8], json_sourced: bool| {
        let mut quoted = Vec::with_capacity(body.len() + 2);
        quoted.push(b'"');
        quoted.extend_from_slice(body);
        quoted.push(b'"');

        // Wrap in both a mapping value and a mapping key to test both parser paths.
        // Implicit flow mapping keys cannot span lines (`\n`/`\r`), so use an explicit flow
        // key when the body contains an ASCII line break.
        let mut as_val = b"{\"a\":".to_vec();
        as_val.extend_from_slice(&quoted);
        as_val.push(b'}');

        let has_line_break = body.contains(&b'\n')
            || body.contains(&b'\r')
            || body.windows(2).any(|w| w == [0xC2, 0x85])
            || body
                .windows(3)
                .any(|w| w == [0xE2, 0x80, 0xA8] || w == [0xE2, 0x80, 0xA9]);
        let mut as_key = if !json_sourced && has_line_break {
            b"{? ".to_vec()
        } else {
            b"{".to_vec()
        };
        as_key.extend_from_slice(&quoted);
        as_key.extend_from_slice(b":1}");

        let (parser_val_ok, parser_key_ok) = if json_sourced {
            (
                super::super::parser::build_semi_index_json_strict(&as_val).is_ok(),
                super::super::parser::build_semi_index_json_strict(&as_key).is_ok(),
            )
        } else {
            (
                super::super::parser::build_semi_index_yq(&as_val).is_ok(),
                super::super::parser::build_semi_index_yq(&as_key).is_ok(),
            )
        };
        assert_eq!(
            parser_val_ok, parser_key_ok,
            "parser key/value mismatch for body={body:?} json_sourced={json_sourced}"
        );

        let scalar = YamlString::DoubleQuoted {
            text: &quoted,
            start: 0,
            json_sourced,
        };
        let decoded_ok = decode_double_quoted(body, json_sourced).is_ok();
        let mut buf_json = String::new();
        let write_ok = write_yaml_string_to_json(&mut buf_json, &scalar).is_ok();
        let mut stream_json = String::new();
        let stream_ok = stream_yaml_string_to_json(&mut stream_json, &scalar).is_ok();

        if parser_val_ok {
            assert!(
                    decoded_ok,
                    "parser accepted what decode_double_quoted refused: body={body:?} json_sourced={json_sourced}"
                );
            assert!(
                    write_ok,
                    "parser accepted what write_yaml_string_to_json refused: body={body:?} json_sourced={json_sourced}"
                );
            assert!(
                    stream_ok,
                    "parser accepted what stream_yaml_string_to_json refused: body={body:?} json_sourced={json_sourced}"
                );
            assert_eq!(
                buf_json, stream_json,
                "transcoders disagreed for body={body:?} json_sourced={json_sourced}"
            );
        }
        if !json_sourced {
            // In YAML mode the parser predicate and decoder accept-set match everywhere except
            // `\/` (#8802): yq YAML mode deliberately refuses `\/` while the shared decoders
            // keep accepting it for library YAML 1.2 (`YamlIndex::build`), `-p json`, and
            // lossy `yq-locate`.
            if body == b"x\\/y" {
                assert!(
                    !parser_val_ok && decoded_ok && write_ok && stream_ok,
                    "expected yq YAML parser to refuse `\\/` while decoders still accept it"
                );
            } else {
                assert_eq!(
                    parser_val_ok, decoded_ok,
                    "YAML parser and decode_double_quoted disagreed: body={body:?}"
                );
            }
        }
    };

    // 1. All 256 single-byte escapes (followed by trailing `y`).
    for byte in 0..=u8::MAX {
        let body = [b'x', b'\\', byte, b'y'];
        check_body(&body, false);
        check_body(&body, true);
    }

    // 2. Multi-byte Unicode line breaks and malformed lead/continuation sequences.
    for body in [
        &b"x\\\xC2\x85y"[..],     // escaped NEL (U+0085)
        &b"x\\\xE2\x80\xA8y"[..], // escaped LS (U+2028)
        &b"x\\\xE2\x80\xA9y"[..], // escaped PS (U+2029)
        &b"x\\\xC2"[..],          // truncated NEL
        &b"x\\\xC2\x84y"[..],     // non-NEL C2 sequence
        &b"x\\\xE2\x80\xA7y"[..], // non-LS/PS E2 80 sequence
        &b"x\\\xE2\x80"[..],      // truncated LS/PS
        &b"x\\\r\ny"[..],         // escaped CRLF
    ] {
        check_body(body, false);
        check_body(body, true);
    }

    // 3. `\x`, `\u`, `\U` valid, truncated, non-hex, surrogate, and out-of-range edge cases.
    for body in [
        &b"\\x00"[..],
        &b"\\x41"[..],
        &b"\\xFF"[..],
        &b"\\x"[..],
        &b"\\x4"[..],
        &b"\\xzz"[..],
        &b"\\u0000"[..],
        &b"\\u0041"[..],
        &b"\\uFFFF"[..],
        &b"\\u"[..],
        &b"\\u12"[..],
        &b"\\u123"[..],
        &b"\\u00zz"[..],
        &b"\\uD800"[..],
        &b"\\uDBFF"[..],
        &b"\\uDC00"[..],
        &b"\\uDFFF"[..],
        &b"\\uD83D\\uDE00"[..],
        &b"\\uD83D\\u12"[..],
        &b"\\uD83D\\u00zz"[..],
        &b"\\U00000041"[..],
        &b"\\U0001F600"[..],
        &b"\\U0010FFFF"[..],
        &b"\\U"[..],
        &b"\\U0001F60"[..],
        &b"\\U0001F60z"[..],
        &b"\\U0000D800"[..],
        &b"\\U0000DFFF"[..],
        &b"\\U00110000"[..],
        &b"\\UFFFFFFFF"[..],
    ] {
        check_body(body, false);
        check_body(body, true);
    }
}

/// A second escape that is cut short is the same error a lone malformed
/// escape is, not a replacement character.
#[test]
fn test_decode_double_quoted_json_sourced_truncated_surrogate_pair_is_an_error_3589() {
    for text in [r#""\ud83d\ude""#, r#""\ud83d\u""#, r#""\ud83d\uzzzz""#] {
        let s = YamlString::DoubleQuoted {
            text: text.as_bytes(),
            start: 0,
            json_sourced: true,
        };
        assert_eq!(s.as_str(), Err(YamlStringError::InvalidEscape), "{text}");
    }
}

/// The three double-quoted decoders carry one `\u` definition
/// (`decode_u_escape`), so a surrogate escape means the same in each: the
/// decoded string, the JSON the transcoder builds and the one the streaming
/// transcoder writes all agree.
#[test]
fn test_json_sourced_surrogate_escapes_agree_across_the_three_decoders_3589() {
    for (text, expected) in [
        (r"\ud83d\ude00", "😀"),
        (r"a\ud83d\ude00b", "a😀b"),
        (r"\ud83d", "\u{FFFD}"),
        (r"\ude00", "\u{FFFD}"),
        (r"\ud83dx", "\u{FFFD}x"),
        (r"\ud83d\ud83d\ude00", "\u{FFFD}😀"),
    ] {
        let bytes = text.as_bytes();
        assert_eq!(
            decode_double_quoted(bytes, true).unwrap(),
            expected,
            "{text}"
        );
        let mut transcoded = String::new();
        transcode_double_quoted_to_json(&mut transcoded, bytes, true).unwrap();
        assert_eq!(transcoded, format!("\"{expected}\""), "{text}");
        let mut streamed = String::new();
        stream_transcode_double_quoted_to_json(&mut streamed, bytes, true).unwrap();
        assert_eq!(streamed, transcoded, "{text}");
    }
}

/// The four quoted-scalar transcoders (buffered and streaming, double- and
/// single-quoted) copy the text between YAML escapes and folds verbatim, and
/// that copy has to escape U+2028/U+2029 like every other route (#2607,
/// #2663). A separator raw in the source, beside each feature that forces a
/// transcode, comes out as `\u2028`/`\u2029` from all four, and `…`/`→`
/// (which share the separators' lead byte) stay raw.
#[test]
fn test_quoted_transcoders_escape_separators_in_copied_text_2663() {
    let ls = "\u{2028}";
    let ps = "\u{2029}";
    for dq in [
        format!("a{ls}b\\n c{ps}d"),
        format!("{ls}\\\" {ps}"),
        format!("x{ls}y\n  z{ps}"),
        format!("\u{2026} \u{2192} {ls}\\t{ps}\u{2026}"),
    ] {
        let bytes = dq.as_bytes();
        let mut buffered = String::new();
        transcode_double_quoted_to_json(&mut buffered, bytes, false).unwrap();
        let mut streamed = String::new();
        stream_transcode_double_quoted_to_json(&mut streamed, bytes, false).unwrap();
        assert_eq!(buffered, streamed, "{dq:?}");
        assert!(!buffered.contains(ls) && !buffered.contains(ps), "{dq:?}");
        assert_eq!(
            buffered.matches("\\u2028").count(),
            dq.matches(ls).count(),
            "{dq:?}"
        );
        assert_eq!(
            buffered.matches("\\u2029").count(),
            dq.matches(ps).count(),
            "{dq:?}"
        );
        assert_eq!(
            buffered.matches('\u{2026}').count(),
            dq.matches('\u{2026}').count(),
            "{dq:?}: near-miss code points stay raw"
        );
    }
    for sq in [
        format!("a{ls}b'' c{ps}d"),
        format!("x{ls}y\n  z{ps}"),
        format!("''{ls}\u{2026}{ps}''"),
    ] {
        let bytes = sq.as_bytes();
        let mut buffered = String::new();
        transcode_single_quoted_to_json(&mut buffered, bytes).unwrap();
        let mut streamed = String::new();
        stream_transcode_single_quoted_to_json(&mut streamed, bytes).unwrap();
        assert_eq!(buffered, streamed, "{sq:?}");
        assert!(!buffered.contains(ls) && !buffered.contains(ps), "{sq:?}");
        assert_eq!(
            buffered.matches("\\u2028").count(),
            sq.matches(ls).count(),
            "{sq:?}"
        );
        assert_eq!(
            buffered.matches("\\u2029").count(),
            sq.matches(ps).count(),
            "{sq:?}"
        );
    }
}

/// Trailing whitespace before the raw byte must not be trimmed either
/// when `json_sourced`: with no fold ahead, there is nothing to trim
/// it before (#3380's `scan_ws_run` gate).
#[test]
fn test_decode_double_quoted_json_sourced_trailing_space_before_raw_cr_kept_3380() {
    let s = YamlString::DoubleQuoted {
        text: b"\"x  \ry\"",
        start: 0,
        json_sourced: true,
    };
    assert_eq!(&*s.as_str().unwrap(), "x  \ry");
}

#[test]
fn test_decode_single_quoted_double_quote() {
    // " in single-quoted is literal (no escaping needed in YAML)
    let s = YamlString::SingleQuoted {
        text: b"'say \"hello\"'",
        start: 0,
    };
    assert_eq!(&*s.as_str().unwrap(), "say \"hello\"");
}

#[test]
fn test_decode_single_quoted_backslash() {
    // \ in single-quoted is literal (not an escape char)
    let s = YamlString::SingleQuoted {
        text: b"'path\\to\\file'",
        start: 0,
    };
    assert_eq!(&*s.as_str().unwrap(), "path\\to\\file");
}

// =========================================================================
// Flow style navigation tests (Phase 2)
// =========================================================================

#[test]
fn test_flow_sequence_navigation() {
    let yaml = b"items: [1, 2, 3]";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // First document should be a mapping with "items" key
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::Sequence(elements)) = fields.find("items") {
            let items: Vec<_> = elements.collect();
            assert_eq!(items.len(), 3);

            // Check first element
            if let YamlValue::String(s) = &items[0] {
                assert_eq!(&*s.as_str().unwrap(), "1");
            } else {
                panic!("expected string value for item");
            }
        } else {
            panic!("expected sequence for items");
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_flow_mapping_navigation() {
    let yaml = b"person: {name: Alice, age: 30}";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // First document should be a mapping with "person" key
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::Mapping(person_fields)) = fields.find("person") {
            // Check name
            if let Some(YamlValue::String(s)) = person_fields.find("name") {
                assert_eq!(&*s.as_str().unwrap(), "Alice");
            } else {
                panic!("expected name field");
            }

            // Check age
            if let Some(YamlValue::String(s)) = person_fields.find("age") {
                assert_eq!(&*s.as_str().unwrap(), "30");
            } else {
                panic!("expected age field");
            }
        } else {
            panic!("expected mapping for person");
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_flow_nested_navigation() {
    let yaml = b"data: {users: [{name: Alice}, {name: Bob}]}";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::Mapping(data_fields)) = fields.find("data") {
            if let Some(YamlValue::Sequence(users)) = data_fields.find("users") {
                let items: Vec<_> = users.collect();
                assert_eq!(items.len(), 2, "expected 2 users");

                // Check first user
                if let YamlValue::Mapping(user_fields) = &items[0] {
                    if let Some(YamlValue::String(s)) = user_fields.find("name") {
                        assert_eq!(&*s.as_str().unwrap(), "Alice");
                    }
                }

                // Check second user
                if let YamlValue::Mapping(user_fields) = &items[1] {
                    if let Some(YamlValue::String(s)) = user_fields.find("name") {
                        assert_eq!(&*s.as_str().unwrap(), "Bob");
                    }
                }
            } else {
                panic!("expected users sequence");
            }
        } else {
            panic!("expected data mapping");
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_flow_empty_sequence_navigation() {
    let yaml = b"items: []";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::Sequence(elements)) = fields.find("items") {
            let items: Vec<_> = elements.collect();
            assert_eq!(items.len(), 0, "expected empty sequence");
        } else {
            panic!("expected sequence for items");
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_flow_empty_mapping_navigation() {
    let yaml = b"data: {}";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::Mapping(data_fields)) = fields.find("data") {
            assert!(data_fields.is_empty(), "expected empty mapping");
        } else {
            panic!("expected mapping for data");
        }
    } else {
        panic!("expected mapping");
    }
}

// =========================================================================
// Block scalar navigation tests (Phase 3)
// =========================================================================

#[test]
fn test_block_literal_navigation() {
    let yaml = b"text: |\n  Line 1\n  Line 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::String(s)) = fields.find("text") {
            // Block literal preserves every line break verbatim
            assert_eq!(&*s.as_str().unwrap(), "Line 1\nLine 2\n");
        } else {
            panic!("expected string for text");
        }
    } else {
        panic!("expected mapping");
    }
}

/// #4959: clip chomping keeps one final break only if the text has one, so a literal block
/// that ends the input without it decodes without it (as the folded scalar does), whatever
/// the indentation, a CRLF body or a blank line inside.
#[test]
fn test_block_literal_clip_adds_no_break_at_eof_4959() {
    for (yaml, expected) in [
        ("a: |\n  x\n  y", "x\ny"),
        ("a: |\n  x\n  y\n", "x\ny\n"),
        ("a: |\n  x\n  y\n\n", "x\ny\n"),
        ("a: |\n  x\n\n  y", "x\n\ny"),
        ("a: |\n  x\r\n  y", "x\ny"),
        ("a: |2\n    x\n    y", "  x\n  y"),
        ("a: |\n x", "x"),
        ("a: |-\n  x\n  y", "x\ny"),
        ("a: |+\n  x\n  y", "x\ny"),
        ("a: |+\n  x\n  y\n\n", "x\ny\n\n"),
    ] {
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("{yaml:?}: expected mapping");
        };
        let Some(YamlValue::String(s)) = fields.find("a") else {
            panic!("{yaml:?}: expected string");
        };
        assert_eq!(&*s.as_str().unwrap(), expected, "{yaml:?}");
    }
}

#[test]
fn test_block_folded_navigation() {
    let yaml = b"text: >\n  First part\n  second part\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::String(s)) = fields.find("text") {
            // Block folded folds the break between two ordinary lines to a space
            assert_eq!(&*s.as_str().unwrap(), "First part second part\n");
        } else {
            panic!("expected string for text");
        }
    } else {
        panic!("expected mapping");
    }
}

/// Folded block scalar line folding, YAML 1.2 §8.1.3.
///
/// Every expectation below is the output of mikefarah/yq v4.53.3 on the
/// same input, not a transcription of the spec — the two disagreed on
/// nothing here, but yq is what `succinctly yq` claims to be a drop-in
/// replacement for.
///
/// Regression coverage for two defects that shipped together:
///
/// * #329 — a blank line produced N+1 newlines where the spec and yq give
///   N, because the folded break *and* the blank line both emitted one.
/// * `>+` dropped `b-chomped-last` entirely, so `>+` over `a\n` yielded
///   `"a"` instead of `"a\n"`.
///
/// Every input here ends in a line break. The shapes that do not are in
/// [`test_block_folded_unterminated_final_line`] — a distinction the first
/// round of this fix got wrong precisely because nothing covered it.
#[test]
fn test_block_folded_line_folding() {
    // (input, expected) — `fold` is the only key in each document
    assert_folded(&[
        // No blank lines: the break folds to a space
        (b"fold: >\n  a\n  b\n", "a b\n"),
        (b"fold: >\n  a\n", "a\n"),
        // N blank lines between ordinary lines give N newlines, not N+1 (#329)
        (b"fold: >\n  a\n\n  b\n", "a\nb\n"),
        (b"fold: >\n  a\n\n\n  b\n", "a\n\nb\n"),
        (b"fold: >\n  a\n\n\n\n  b\n", "a\n\n\nb\n"),
        // A whitespace-only line is a blank line
        (b"fold: >\n  a\n  \n  b\n", "a\nb\n"),
        // Blank lines before the first content line: one newline each
        (b"fold: >\n\n  a\n", "\na\n"),
        (b"fold: >\n\n\n  a\n", "\n\na\n"),
        // A more-indented line suppresses folding on both of its breaks,
        // and that break survives *in addition to* any blank lines
        (b"fold: >\n  a\n   x\n  b\n", "a\n x\nb\n"),
        (b"fold: >\n  a\n\n   x\n", "a\n\n x\n"),
        (b"fold: >\n  a\n   x\n\n  b\n", "a\n x\n\nb\n"),
        (b"fold: >\n  a\n\n   x\n  b\n", "a\n\n x\nb\n"),
        (b"fold: >\n  a\n\n   x\n\n  b\n", "a\n\n x\n\nb\n"),
        // Chomping: strip drops the tail, clip keeps one newline, ...
        (b"fold: >-\n  a\n", "a"),
        (b"fold: >-\n  a\n\n  b\n", "a\nb"),
        (b"fold: >\n  a\n\n\n", "a\n"),
        // ... and keep preserves the final break plus every trailing blank
        (b"fold: >+\n  a\n", "a\n"),
        (b"fold: >+\n  a\n\n  b\n", "a\nb\n"),
        (b"fold: >+\n  a\n\n\n", "a\n\n\n"),
        (b"fold: >+\n  a\n   x\n\n\n", "a\n x\n\n\n"),
        // Explicit indentation indicator takes the same path
        (b"fold: >2\n  a\n\n  b\n", "a\nb\n"),
        // CRLF input folds identically
        (b"fold: >\r\n  a\r\n\r\n  b\r\n", "a\nb\n"),
        (b"fold: >\r\n  a\r\n\r\n\r\n  b\r\n", "a\n\nb\n"),
    ]);
}

/// A folded block whose last line runs to EOF with no line break after it.
///
/// There is no `b-chomped-last` to keep in that case, so *no* chomping
/// indicator produces a trailing newline the text never had — `>`, `>-` and
/// `>+` over an unterminated `a` are all `"a"`. Every expectation is
/// mikefarah/yq v4.53.3's output on the same bytes.
///
/// This shape is easy to miss because it cannot be written into a fixture
/// file that a well-behaved editor will leave alone, and every input in
/// [`test_block_folded_line_folding`] ends in a break. The first cut of the
/// #329 fix emitted `b-chomped-last` unconditionally and so regressed all
/// of `>+` here while fixing the terminated cases.
#[test]
fn test_block_folded_unterminated_final_line() {
    assert_folded(&[
        // Clip: the folding rules are unchanged, only the tail differs
        (b"fold: >\n  a", "a"),
        (b"fold: >\n  a\n  b", "a b"),
        (b"fold: >\n  a\n\n  b", "a\nb"),
        (b"fold: >\n  a\n\n\n  b", "a\n\nb"),
        (b"fold: >\n  a\n   x", "a\n x"),
        (b"fold: >\n  a\n\n   x", "a\n\n x"),
        // Strip has nothing extra to strip
        (b"fold: >-\n  a", "a"),
        (b"fold: >-\n  a\n\n  b", "a\nb"),
        // Keep has nothing to keep — the case the guard on the tail exists for
        (b"fold: >+\n  a", "a"),
        (b"fold: >+\n  a\n\n  b", "a\nb"),
        (b"fold: >+\n  a\n   x", "a\n x"),
        // Explicit indentation indicator takes the same path
        (b"fold: >2+\n  a", "a"),
        (b"fold: >2\n  a\n\n  b", "a\nb"),
        // Trailing whitespace running to EOF is not a blank *line*: it has
        // no break, so it contributes nothing
        (b"fold: >+\n  a\n  ", "a\n"),
        (b"fold: >+\n  a\n\n  ", "a\n\n"),
        // A lone CR does terminate the line, so `b-chomped-last` survives
        (b"fold: >+\n  a\r", "a\n"),
        (b"fold: >\r\n  a\r\n\r\n  b", "a\nb"),
    ]);
}

/// #6393: a line of spaces wider than the indent has the extra spaces as its text, so it is a
/// content line (a more-indented one under `>`), at the end of the scalar and in front of the
/// first content line; a line no wider than the indent is blank. Expected values are
/// mikefarah/yq v4.53.3.
#[test]
fn test_block_folded_wide_whitespace_line_is_content_6393() {
    assert_folded(&[
        (b"fold: >\n  a\n    \nb: 1\n", "a\n  \n"),
        (b"fold: >\n  a\n   \nb: 1\n", "a\n \n"),
        (b"fold: >\n  a\n  \nb: 1\n", "a\n"),
        (b"fold: >-\n  a\n    \nb: 1\n", "a\n  "),
        (b"fold: >+\n  a\n    \n\nb: 1\n", "a\n  \n\n"),
        (b"fold: >\n  a\n    \n  b\n", "a\n  \nb\n"),
        (b"fold: >\n  a\n\n    \n  b\n", "a\n\n  \nb\n"),
        (b"fold: >2\n    \nb: 1\n", "  \n"),
        (b"fold: >2\n   \n  x\nb: 1\n", " \nx\n"),
    ]);
}

/// #6393, literal side: the same line is kept as written, and `|+` already did.
#[test]
fn test_block_literal_wide_whitespace_line_is_content_6393() {
    for (yaml, expected) in [
        (&b"lit: |\n  a\n    \nb: 1\n"[..], "a\n  \n"),
        (b"lit: |\n  a\n   \nb: 1\n", "a\n \n"),
        (b"lit: |\n  a\n  \nb: 1\n", "a\n"),
        (b"lit: |-\n  a\n    \nb: 1\n", "a\n  "),
        (b"lit: |+\n  a\n    \n\nb: 1\n", "a\n  \n\n"),
        (b"lit: |\n  a\n    \n    \nb: 1\n", "a\n  \n  \n"),
        (b"lit: |3\n    \nb: 1\n", " \n"),
        (b"lit: |\n     \n  # c\nb: 1\n", ""),
    ] {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("expected mapping for {:?}", String::from_utf8_lossy(yaml));
        };
        let Some(YamlValue::String(s)) = fields.find("lit") else {
            panic!("expected string for {:?}", String::from_utf8_lossy(yaml));
        };
        assert_eq!(
            &*s.as_str().unwrap(),
            expected,
            "{:?}",
            String::from_utf8_lossy(yaml)
        );
    }
}

/// Issue #344, folded side: with no content lines at all, keep chomping has
/// only the block's own empty lines to keep. The break that ended the
/// indicator line is the header's, not the scalar's, so a block with no
/// empty lines is `""` and not `"\n"`.
///
/// [`test_block_folded_unterminated_final_line`] already pins the same
/// "a run of spaces to EOF is not a line" rule for blocks that *do* have
/// content; these are the shapes where it is all the block consists of.
/// Expected values are mikefarah/yq v4.53.3.
#[test]
fn test_block_folded_content_less_keep() {
    assert_folded(&[
        (b"fold: >+", ""),
        (b"fold: >+\n", ""),
        // Explicit indentation indicator bypasses the empty-block branch
        (b"fold: >2+\n", ""),
        // A sibling key or a comment line ends the block just as EOF does
        (b"fold: >+\nother: 1\n", ""),
        (b"fold: >+\n# comment\n", ""),
        // No break, so no `l-empty` — still ""
        (b"fold: >+\n   ", ""),
        // Boundary: a real empty line is worth one `\n`, its indentation
        // stripped
        (b"fold: >+\n\n", "\n"),
        (b"fold: >+\n   \n", "\n"),
        (b"fold: >+\n\n\n", "\n\n"),
    ]);
}

/// Decode the sole `fold` key of each document and compare against the
/// pinned-yq expectation, so a new folding case is one line rather than a
/// copied loop.
fn assert_folded(cases: &[(&[u8], &str)]) {
    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("expected mapping for {:?}", String::from_utf8_lossy(yaml));
        };
        let Some(YamlValue::String(s)) = fields.find("fold") else {
            panic!("expected string for {:?}", String::from_utf8_lossy(yaml));
        };
        assert_eq!(
            &*s.as_str().unwrap(),
            *expected,
            "folding {:?}",
            String::from_utf8_lossy(yaml)
        );
    }
}

/// #6369: the go-yaml reading of a block scalar (`decode_block_unicode`) is the one the byte
/// decoders give wherever the text holds no NEL, LS or PS: every line-break spelling, blank
/// lines inside and trailing, lines past the indent, and a tab, under all three chomping
/// modes and both styles. The reading is only taken for a scalar that holds one of the three,
/// so this is what keeps the two from drifting apart on the text they share.
#[test]
fn the_go_yaml_reading_agrees_with_the_byte_decoders_without_a_unicode_break_6369() {
    let pieces: [&str; 9] = ["x", " y", "  z", "\n", "\r\n", "\r", "\t", "  ", "# c"];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut checked = 0;
    for _ in 0..6000 {
        let mut body = String::from("  first\n");
        for _ in 0..(next() % 9) {
            body.push_str(pieces[(next() % pieces.len() as u64) as usize]);
        }
        for (header, folded) in [("|", false), (">", true)] {
            for (suffix, chomping) in [
                ("", ChompingIndicator::Clip),
                ("-", ChompingIndicator::Strip),
                ("+", ChompingIndicator::Keep),
            ] {
                let text = format!("a: {header}{suffix}\n{body}");
                let bytes = text.as_bytes();
                let (start, _) =
                    YamlString::find_block_content_range(bytes, 3, chomping, None, false);
                let Some(indent) = YamlString::block_content_indent(bytes, 3, start, None) else {
                    continue;
                };
                let want = if folded {
                    decode_block_folded(bytes, 3, chomping, None, false)
                } else {
                    decode_block_literal(bytes, 3, chomping, None, false)
                };
                let got = decode_block_unicode(bytes, start, indent, chomping, folded);
                if let (Ok(want), Ok(got)) = (&want, &got) {
                    assert_eq!(want.as_ref(), got.as_str(), "{text:?}");
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 5000, "only {checked} agreeing cases");
}

/// #6820: a block scalar whose header line ends at NEL, LS or PS is listed in the index, like one
/// that holds the break in its body (#6369), and a header that ends at `\n` or `\r` is not, so a
/// document without the three pays nothing. The header's `|` is at offset 3 in every text below.
#[test]
fn a_header_that_ends_at_a_unicode_break_lists_the_scalar_6820() {
    for (text, listed) in [
        ("a: |\n  x\n", false),
        ("a: |\r\n  x\n", false),
        ("a: | # c\n  x\n", false),
        ("a: |  \n  x\n", false),
        ("a: |\u{85}  x\n", true),
        ("a: |\u{2028}  x\n", true),
        ("a: |\u{2029}  x\n", true),
        ("a: | \u{85}  x\n", true),
        ("a: | # c\u{2028}  x\n", true),
        ("a: |-\u{85}  x\n", true),
        // The em dash shares LS's lead bytes, and a no-break space NEL's: neither is a break.
        ("a: | # \u{2014}\n  x\n", false),
        ("a: | # \u{a0}\n  x\n", false),
    ] {
        let index = YamlIndex::build(text.as_bytes()).unwrap();
        assert_eq!(
            index.block_scalar_holds_unicode_break(3),
            listed,
            "{text:?}"
        );
    }
}

/// The folded decoder is reached through three different call paths; a fix
/// in one must not leave the others behind. Asserts the JSON each produces
/// for the #329 repro, terminated and unterminated.
#[test]
fn test_block_folded_blank_line_agrees_across_paths() {
    // (input, JSON both paths must produce) — pinned-yq output
    let cases: &[(&[u8], &str)] = &[
        (b"fold: >\n  a\n\n  b\n", r#"{"fold":"a\nb\n"}"#),
        // No final break: no `b-chomped-last`, even under keep chomping
        (b"fold: >+\n  a\n\n  b", r#"{"fold":"a\nb"}"#),
    ];

    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // DOM path (`to_json`) and streaming path (`stream_json`, P9)
        assert_eq!(
            root.to_json_document(),
            *expected,
            "DOM path for {:?}",
            String::from_utf8_lossy(yaml)
        );

        let mut streamed = String::new();
        root.stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        assert_eq!(
            streamed,
            *expected,
            "streaming path for {:?}",
            String::from_utf8_lossy(yaml)
        );
    }
}

#[test]
fn test_block_scalar_in_sequence() {
    // First test a simple sequence without block scalars to establish baseline
    let yaml_simple = b"- item1\n- item2\n";
    let index_simple = YamlIndex::build(yaml_simple).unwrap();
    let root_simple = index_simple.root(yaml_simple);

    if let YamlValue::Sequence(elements) = first_doc(root_simple) {
        let items: Vec<_> = elements.collect();
        assert_eq!(items.len(), 2, "simple: expected 2 items");
        // Check these work
        if let YamlValue::String(s) = &items[0] {
            assert_eq!(&*s.as_str().unwrap(), "item1");
        } else {
            panic!("simple: expected string for item1, got: {:?}", items[0]);
        }
    } else {
        panic!("simple: expected sequence");
    }

    // Now test with block scalar
    let yaml = b"- |\n  item\n- value\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(elements) = first_doc(root) {
        let items: Vec<_> = elements.collect();
        assert_eq!(items.len(), 2, "expected 2 items, got items: {items:?}");

        // First item is block literal
        if let YamlValue::String(s) = &items[0] {
            let decoded = s.as_str().unwrap();
            assert!(
                decoded.contains("item"),
                "first item should contain 'item', got: {decoded:?}"
            );
        } else {
            panic!("expected string for first item, got: {:?}", items[0]);
        }

        // Second item is regular value
        if let YamlValue::String(s) = &items[1] {
            assert_eq!(&*s.as_str().unwrap(), "value");
        } else {
            panic!("expected string for second item");
        }
    } else {
        panic!("expected sequence, got: {:?}", first_doc(root));
    }
}

// =========================================================================
// Anchor and alias navigation tests (Phase 4)
// =========================================================================

#[test]
fn test_anchor_and_alias_basic() {
    // Basic anchor and alias
    let yaml = b"anchor: &name value\nalias: *name";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Get the first document cursor
    let doc_cursor = root.first_child().expect("expected document");

    if let YamlValue::Mapping(fields) = doc_cursor.value() {
        // Check anchor value
        if let Some(YamlValue::String(s)) = fields.find("anchor") {
            assert_eq!(&*s.as_str().unwrap(), "value");
        } else {
            panic!("expected string for anchor");
        }

        // Check alias
        let fields = YamlFields::from_mapping_cursor(doc_cursor);
        if let Some((_field, _rest)) = fields.uncons() {
            // Skip first field (anchor)
            let fields = _rest;
            if let Some((field, _)) = fields.uncons() {
                // Second field is alias
                if let YamlValue::Alias {
                    anchor_name,
                    target,
                } = field.value()
                {
                    assert_eq!(anchor_name, "name");
                    // Target should resolve to the anchored value
                    assert!(target.is_some(), "alias should resolve to target");
                    if let Some(target_cursor) = target {
                        if let YamlValue::String(s) = target_cursor.value() {
                            assert_eq!(&*s.as_str().unwrap(), "value");
                        } else {
                            panic!("expected string for resolved alias");
                        }
                    }
                } else {
                    panic!("expected alias for second field value");
                }
            }
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_anchor_on_flow_mapping() {
    // Use flow style mapping since block style nested mappings have a separate issue
    let yaml = b"defaults: &defaults {key: value}\nother: *defaults";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Get the first document cursor
    let doc_cursor = root.first_child().expect("expected document");

    if let YamlValue::Mapping(fields) = doc_cursor.value() {
        // Check defaults mapping (flow style)
        if let Some(YamlValue::Mapping(default_fields)) = fields.find("defaults") {
            if let Some(YamlValue::String(s)) = default_fields.find("key") {
                assert_eq!(&*s.as_str().unwrap(), "value");
            } else {
                panic!("expected key in defaults");
            }
        } else {
            panic!("expected mapping for defaults");
        }

        // Check other (alias)
        let fields = YamlFields::from_mapping_cursor(doc_cursor);
        for field in fields {
            if let YamlValue::String(key) = field.key() {
                if key.as_str().unwrap() == "other" {
                    if let YamlValue::Alias {
                        anchor_name,
                        target,
                    } = field.value()
                    {
                        assert_eq!(anchor_name, "defaults");
                        assert!(target.is_some());
                    } else {
                        panic!("expected alias for 'other'");
                    }
                    return;
                }
            }
        }
        panic!("did not find 'other' field");
    }
    panic!("expected mapping");
}

#[test]
fn test_anchor_in_flow_sequence() {
    let yaml = b"items: [&first one, &second two, *first]";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::Sequence(elements)) = fields.find("items") {
            let items: Vec<_> = elements.collect();
            assert_eq!(items.len(), 3, "expected 3 items");

            // First item has anchor
            if let YamlValue::String(s) = &items[0] {
                assert_eq!(&*s.as_str().unwrap(), "one");
            } else {
                panic!("expected string for first item");
            }

            // Second item has anchor
            if let YamlValue::String(s) = &items[1] {
                assert_eq!(&*s.as_str().unwrap(), "two");
            } else {
                panic!("expected string for second item");
            }

            // Third item is alias
            if let YamlValue::Alias {
                anchor_name,
                target,
            } = &items[2]
            {
                assert_eq!(*anchor_name, "first");
                assert!(target.is_some());
            } else {
                panic!("expected alias for third item, got: {:?}", items[2]);
            }
        } else {
            panic!("expected sequence for items");
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_anchor_in_flow_mapping() {
    let yaml = b"data: {name: &n Alice, greeting: *n}";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Get the first document cursor
    let doc_cursor = root.first_child().expect("expected document");

    if let YamlValue::Mapping(fields) = doc_cursor.value() {
        if let Some(YamlValue::Mapping(data_fields)) = fields.find("data") {
            // Check name (has anchor)
            if let Some(YamlValue::String(s)) = data_fields.find("name") {
                assert_eq!(&*s.as_str().unwrap(), "Alice");
            } else {
                panic!("expected string for name");
            }

            // Check greeting (alias)
            // Navigate: doc_cursor -> first_child (data key) -> next_sibling (data value)
            let data_fields = YamlFields::from_mapping_cursor(
                doc_cursor.first_child().unwrap().next_sibling().unwrap(),
            );
            for field in data_fields {
                if let YamlValue::String(key) = field.key() {
                    if key.as_str().unwrap() == "greeting" {
                        if let YamlValue::Alias {
                            anchor_name,
                            target,
                        } = field.value()
                        {
                            assert_eq!(anchor_name, "n");
                            assert!(target.is_some());
                            return;
                        }
                        panic!("expected alias for greeting");
                    }
                }
            }
            panic!("did not find greeting field");
        }
        panic!("expected mapping for data");
    }
    panic!("expected mapping");
}

#[test]
fn test_inline_anchor_in_sequence() {
    let yaml = b"- &item value\n- *item";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(elements) = first_doc(root) {
        let items: Vec<_> = elements.collect();
        assert_eq!(items.len(), 2, "expected 2 items");

        // First item has anchor
        if let YamlValue::String(s) = &items[0] {
            assert_eq!(&*s.as_str().unwrap(), "value");
        } else {
            panic!("expected string for first item");
        }

        // Second item is alias
        if let YamlValue::Alias {
            anchor_name,
            target,
        } = &items[1]
        {
            assert_eq!(*anchor_name, "item");
            assert!(target.is_some());
        } else {
            panic!("expected alias for second item");
        }
    } else {
        panic!("expected sequence");
    }
}

/// Issue #328: an anchor on a block sequence item binds to the item's
/// value, whatever its kind. Before the fix, `- &m` followed by an indented
/// collection was read as a multi-line plain scalar (yielding `["k"]` with
/// the rest of the mapping leaking out as a sibling), and `- &m {...}` had
/// its anchor swallowed into the key text so the alias resolved to nothing.
///
/// Every expectation here is the output of mikefarah/yq v4.53.3, the same
/// oracle `tests/data/yq-golden/cases/anchored_seq_item_*` is captured from.
/// Note `- &a k: v` anchors the *key*, not the mapping — that is yq's
/// behaviour and matches how `parse_mapping_entry` treats `&a k: v`.
#[test]
fn test_anchored_sequence_item_with_collection_value() {
    let cases: &[(&[u8], &str)] = &[
        // Block mapping on the following lines - the headline #328 repro
        (
            b"list:\n  - &m\n    k: v\n  - *m\n",
            "{\"list\":[{\"k\":\"v\"},{\"k\":\"v\"}]}",
        ),
        // Block sequence on the following lines
        (
            b"items:\n  - &m\n    - a\n    - b\n  - *m\n",
            "{\"items\":[[\"a\",\"b\"],[\"a\",\"b\"]]}",
        ),
        // Flow mapping on the same line - the second #328 repro
        (
            b"items:\n  - &first {id: 1}\n  - *first\n",
            "{\"items\":[{\"id\":1},{\"id\":1}]}",
        ),
        // Flow sequence on the same line
        (
            b"items:\n  - &m [1, 2]\n  - *m\n",
            "{\"items\":[[1,2],[1,2]]}",
        ),
        // Compact mapping entry: the anchor binds to the key
        (
            b"items:\n  - &a k: v\n  - *a\n",
            "{\"items\":[{\"k\":\"v\"},\"k\"]}",
        ),
        // A trailing comment containing `: ` must not read as a mapping entry
        (
            b"list:\n  - &m # note: here\n    k: v\n  - *m\n",
            "{\"list\":[{\"k\":\"v\"},{\"k\":\"v\"}]}",
        ),
        // Blank line between the anchor and its value
        (
            b"list:\n  - &m\n\n    k: v\n  - *m\n",
            "{\"list\":[{\"k\":\"v\"},{\"k\":\"v\"}]}",
        ),
        // Value at exactly indent + 1, the boundary of "is this a child?"
        (b"- &m\n k: v\n- *m\n", "[{\"k\":\"v\"},{\"k\":\"v\"}]"),
        // Null value: the anchor still needs an explicit node to point at
        (b"items:\n  - &m\n  - *m\n", "{\"items\":[null,null]}"),
        // Null value at EOF
        (b"items:\n  - &m\n", "{\"items\":[null]}"),
        // A deeper comment line is not a value
        (b"items:\n  - &m\n    # c\n", "{\"items\":[null]}"),
        // A column-0 comment does not end the item
        (
            b"list:\n  - &m\n# c\n    k: v\n  - *m\n",
            "{\"list\":[{\"k\":\"v\"},{\"k\":\"v\"}]}",
        ),
        // Already worked before the fix - guard against regression
        (
            b"items:\n  - &s val\n  - *s\n",
            "{\"items\":[\"val\",\"val\"]}",
        ),
        (
            b"items:\n  - &m |\n    line\n  - *m\n",
            "{\"items\":[\"line\\n\",\"line\\n\"]}",
        ),
        // Sequence as an explicit-key value routes through the same parser
        (b"? k\n: - &m\n    a: 1\n", "{\"k\":[{\"a\":1}]}"),
    ];

    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        let mut streamed = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        let input = core::str::from_utf8(yaml).unwrap();
        assert_eq!(json, *expected, "to_json mismatch for {input:?}");
        assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
    }
}

/// Issue #328: an anchored sequence item exposes the kind of the collection
/// it names, and the alias resolves to that same collection rather than to
/// a stray scalar.
#[test]
fn test_anchored_sequence_item_alias_resolves_to_collection() {
    let yaml = b"list:\n  - &m\n    k: v\n  - *m\n";
    let index = YamlIndex::build(yaml).unwrap();

    let items: Vec<_> = match first_doc(index.root(yaml)) {
        YamlValue::Mapping(fields) => {
            let field = fields.into_iter().next().expect("one field");
            match field.value_cursor.value() {
                YamlValue::Sequence(elements) => elements.collect(),
                other => panic!("expected sequence, got {other:?}"),
            }
        }
        other => panic!("expected mapping, got {other:?}"),
    };
    assert_eq!(items.len(), 2, "expected 2 items");

    assert!(
        matches!(&items[0], YamlValue::Mapping(_)),
        "anchored item should be a mapping"
    );
    match &items[1] {
        YamlValue::Alias {
            anchor_name,
            target,
        } => {
            assert_eq!(*anchor_name, "m");
            let target = target.as_ref().expect("alias must resolve");
            assert!(
                matches!(target.value(), YamlValue::Mapping(_)),
                "alias must resolve to the anchored mapping"
            );
        }
        other => panic!("expected alias, got {other:?}"),
    }
}

/// Issue #339: an explicit key (`? `) at block-sequence-item position is a
/// mapping, not a plain scalar. Before the fix the item's dispatch had no
/// `?` arm, so `- ? e` fell through to `parse_value` and read as the scalar
/// `"? e"`, while the following `  : v` line landed in the *sequence* as a
/// phantom sibling: `["? e","v"]` instead of `[{"e":"v"}]`. No error — a
/// well-formed, wrong document.
///
/// The fix routes the item through the same `parse_explicit_key` the
/// mapping-level dispatch already uses, so these cases are the sequence-item
/// spelling of shapes that were already correct at top level and in
/// mapping-value position. Both spellings are asserted below for exactly
/// that reason: they must not drift apart again.
///
/// Every expectation is the output of mikefarah/yq v4.53.3, the same oracle
/// `tests/data/yq-golden/cases/explicit_key_seq_item_*` is captured from.
#[test]
fn test_explicit_key_as_sequence_item() {
    let cases: &[(&[u8], &str)] = &[
        // The headline #339 repro, and its null-value twin
        (b"- ? e\n  : v\n", "[{\"e\":\"v\"}]"),
        (b"- ? e\n", "[{\"e\":null}]"),
        // A following item is a sibling of the mapping, not of its value
        (b"- ? e\n  : v\n- x\n", "[{\"e\":\"v\"},\"x\"]"),
        // Further entries join the item's mapping rather than starting one
        (
            b"- ? e\n  : v\n  ? f\n  : w\n",
            "[{\"e\":\"v\",\"f\":\"w\"}]",
        ),
        (b"- ? e\n  : v\n  g: h\n", "[{\"e\":\"v\",\"g\":\"h\"}]"),
        // ...and an implicit entry first, explicit second
        (b"- g: h\n  ? e\n  : v\n", "[{\"g\":\"h\",\"e\":\"v\"}]"),
        // Each item gets its own mapping
        (b"- ? e\n- ? f\n", "[{\"e\":null},{\"f\":null}]"),
        // Key content on the following line
        (b"- ?\n    e\n  : v\n", "[{\"e\":\"v\"}]"),
        // Non-plain keys reach parse_explicit_key's own dispatch
        (b"- ? \"q k\"\n  : v\n", "[{\"q k\":\"v\"}]"),
        (b"- ? 'q k'\n  : v\n", "[{\"q k\":\"v\"}]"),
        (b"- ? |\n    lit\n  : v\n", "[{\"lit\\n\":\"v\"}]"),
        (b"- ? [1, 2]\n  : v\n", "[{\"\":\"v\"}]"),
        // The mapping's indent is the `?`'s own column, not `indent + 2`
        (b"-   ? e\n    : v\n", "[{\"e\":\"v\"}]"),
        // Nested one level down: the sequence is a mapping value
        (b"k:\n  - ? e\n    : v\n", "{\"k\":[{\"e\":\"v\"}]}"),
        // A sequence item inside an explicit key's value
        (b"? k\n: - ? e\n    : v\n", "{\"k\":[{\"e\":\"v\"}]}"),
        // Anchors compose with the new arm (#328 consumes `- &a` first)
        (b"- ? &a e\n  : v\n", "[{\"e\":\"v\"}]"),
        (b"- ? e\n  : &a v\n- *a\n", "[{\"e\":\"v\"},\"v\"]"),
        // `?` without a following space is a plain scalar, as in yq
        (b"- ?foo\n", "[\"?foo\"]"),
        // #324 composition: the arm's guard admits all three YAML 1.2 §5.4
        // line breaks, so the break form cannot change the structure
        (b"- ? e\r\n  : v\r\n", "[{\"e\":\"v\"}]"),
        (b"- ? e\r  : v\r", "[{\"e\":\"v\"}]"),
        // The same shapes in the positions that already worked - these are
        // the reference the sequence-item spelling must agree with
        (b"? e\n: v\n", "{\"e\":\"v\"}"),
        (b"m:\n  ? e\n  : v\n", "{\"m\":{\"e\":\"v\"}}"),
    ];

    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        let mut streamed = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        let input = core::str::from_utf8(yaml).unwrap();
        assert_eq!(json, *expected, "to_json mismatch for {input:?}");
        assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
    }
}

/// Issue #339: the item wrapper must expose a *mapping*, and its key must
/// be the key alone — the `? ` indicator is not part of the key text.
///
/// `to_json_document` alone cannot show this: a scalar item whose text
/// happened to be `{"e":"v"}` would serialize identically. This walks the
/// cursor to prove the BP tree really is `seq( item( map( key value ) ) )`.
#[test]
fn test_explicit_key_sequence_item_exposes_mapping() {
    let yaml = b"- ? e\n  : v\n";
    let index = YamlIndex::build(yaml).unwrap();

    let items: Vec<_> = match first_doc(index.root(yaml)) {
        YamlValue::Sequence(elements) => elements.collect(),
        other => panic!("expected sequence, got {other:?}"),
    };
    assert_eq!(items.len(), 1, "the `: v` line must not add an element");

    let fields = match &items[0] {
        YamlValue::Mapping(fields) => fields.clone(),
        other => panic!("expected mapping, got {other:?}"),
    };
    let field = fields.into_iter().next().expect("one field");
    assert_eq!(&*field.key().as_str().unwrap(), "e", "`? ` is not key text");
    match field.value_cursor.value() {
        YamlValue::String(s) => assert_eq!(&*s.as_str().unwrap(), "v"),
        other => panic!("expected string value, got {other:?}"),
    }
}

/// Issue #346: `? ` and a `: ` value indicator on the *same* line. Per YAML 1.2
/// §8.2.2 the node after `? ` is `s-l+block-indented`, which admits
/// `ns-l-compact-mapping` — so the whole `k: v` is a *mapping used as the key*,
/// and the entry has no value. yq renders that key `""` and the value null.
///
/// Before the fix `parse_explicit_key` stopped the key scalar at the `: ` and
/// returned mid-line. `count_indent` counts spaces forward from `self.pos` with
/// no line-start check, so the main loop re-derived that line's indent as 0 and
/// `parse_explicit_value` closed the mapping it should have been filling — which
/// is why the nested spellings silently lost the value (`{"m":{"k":null}}`) while
/// the top-level one survived intact and merely wrong (`{"k":"v"}`).
///
/// Every expectation is the output of mikefarah/yq v4.53.3, the same oracle
/// `tests/data/yq-golden/cases/explicit_key_same_line_*` is captured from.
#[test]
fn test_explicit_key_and_value_on_one_line() {
    let cases: &[(&[u8], &str)] = &[
        // The three positions from the issue - all were distinct corruptions
        (b"? k: v\n", "{\"\":null}"),
        (b"m:\n  ? k: v\n", "{\"m\":{\"\":null}}"),
        (b"- ? k: v\n", "[{\"\":null}]"),
        // An explicit value on the following line belongs to the complex key
        (b"? k: v\n: w\n", "{\"\":\"w\"}"),
        // A line back at the `?`'s column ends the key and is a sibling entry;
        // one at the key's own column joins the key mapping instead
        (b"? k: v\nj: u\n", "{\"\":null,\"j\":\"u\"}"),
        (b"? k: v\n  j: u\n", "{\"\":null}"),
        // The key mapping's indent is the key content's column, not the `?`'s
        (b"?   k: v\n    j: u\n: w\n", "{\"\":\"w\"}"),
        // Quoted keys reach parse_compact_mapping_entry's own key dispatch
        (b"? \"a\": v\n", "{\"\":null}"),
        (b"? 'a': v\n", "{\"\":null}"),
        // The value indicator has the identical mid-line defect
        (b"? a\n: b: c\n", "{\"a\":{\"b\":\"c\"}}"),
        (b"? a: b\n: c: d\n", "{\"\":{\"c\":\"d\"}}"),
        // YAML Test Suite case V9D5 - needs the key *and* value arms together
        (
            b"- sun: yellow\n- ? earth: blue\n  : moon: white\n",
            "[{\"sun\":\"yellow\"},{\"\":{\"moon\":\"white\"}}]",
        ),
        // A sequence key already worked; it must keep winning over the new arm,
        // whose `: ` scan would otherwise claim this line
        (b"? - a: b\n: v\n", "{\"\":\"v\"}"),
        // A following item is a sibling of the mapping, not of its value
        (b"- ? k: v\n- z\n", "[{\"\":null},\"z\"]"),
        // Two complex keys in one mapping - yq keeps both `""` entries
        (b"? k: v\n? a: b\n", "{\"\":null,\"\":null}"),
        // A tagged empty key inside the compact mapping (corpus M2N8/00 with a property: yq
        // refuses the bare `? : x`, #6325, and reads this)
        (b"? !!str : x\n", "{\"\":null}"),
        // #324 composition: the break form cannot change the structure
        (b"? k: v\r\n: w\r\n", "{\"\":\"w\"}"),
        (b"? k: v\r: w\r", "{\"\":\"w\"}"),
        // Negative pins - the new arm must not claim these
        // `:` without a following space is key text, not a value indicator
        (b"? k:v\n", "{\"k:v\":null}"),
        // The multi-line spelling, which was always correct
        (b"? k\n: v\n", "{\"k\":\"v\"}"),
        // Flow-collection keys keep their existing (still yq-divergent) handling
        (b"? []\n: x\n", "{\"\":\"x\"}"),
    ];

    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        let mut streamed = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        let input = core::str::from_utf8(yaml).unwrap();
        assert_eq!(json, *expected, "to_json mismatch for {input:?}");
        assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
    }
}

/// Issue #172: a non-scalar (sequence/flow-mapping) explicit key at
/// *ordinary mapping level* — not the sequence-item position #339 covers.
///
/// The original repro (`? - a\n  - b\n: value`) lost the whole entry
/// (`{}`). That was fixed as a side effect of two unrelated changes: #325
/// rewrote `parse_explicit_key` to delegate the key side to
/// `parse_sequence_item`, so the sequence/flow-collection key parses
/// correctly instead of corrupting the BP tree; #429 (closing #346) fixed
/// `parse_explicit_key`'s mid-line return, which had been making the main
/// loop misread the following line's indentation and, in nested
/// positions, drop the value along with the key. yq has no way to render
/// a non-scalar key, so it collapses to `""` on both sides — these cases
/// pin that the *value* now survives everywhere, not that the key
/// renders meaningfully.
///
/// Every expectation is the output of mikefarah/yq v4.53.3.
#[test]
fn test_explicit_non_scalar_key_at_mapping_level() {
    let cases: &[(&[u8], &str)] = &[
        // The headline #172 repro, and its no-value twin
        (b"? - a\n  - b\n: value\n", "{\"\":\"value\"}"),
        (b"? - a\n  - b\n", "{\"\":null}"),
        // Sibling entries around the explicit entry are unaffected
        (
            b"x: 1\n? - a\n  - b\n: value\ny: 2\n",
            "{\"x\":1,\"\":\"value\",\"y\":2}",
        ),
        // Two non-scalar-keyed entries in one mapping - yq keeps both `""`
        (b"? - a\n: v1\n? - b\n: v2\n", "{\"\":\"v1\",\"\":\"v2\"}"),
        // A flow mapping as the key, key and value on separate lines
        (b"? {a: 1}\n: value\n", "{\"\":\"value\"}"),
        // Key content (itself a block mapping) indented on the line after `?`
        (b"?\n  a: 1\n: value\n", "{\"\":\"value\"}"),
    ];

    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        let mut streamed = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();
        let input = core::str::from_utf8(yaml).unwrap();
        assert_eq!(json, *expected, "to_json mismatch for {input:?}");
        assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
    }
}

/// Issue #346: the key of `? k: v` must be a real *mapping* node.
///
/// `to_json_document` cannot show this — `key_string()` renders both a mapping
/// and an empty scalar as `""`, so a parser that emitted an empty scalar key
/// would produce byte-identical JSON while carrying a different tree. This walks
/// the cursor to prove the BP tree is `map( map( k v ) null )`.
#[test]
fn test_explicit_key_on_one_line_exposes_a_mapping_key() {
    let yaml = b"? k: v\n";
    let index = YamlIndex::build(yaml).unwrap();

    let fields = match first_doc(index.root(yaml)) {
        YamlValue::Mapping(fields) => fields,
        other => panic!("expected mapping, got {other:?}"),
    };
    let entries: Vec<_> = fields.into_iter().collect();
    assert_eq!(
        entries.len(),
        1,
        "`k: v` is one complex key, not two entries"
    );

    // The key is the compact mapping `{k: v}`, not the scalar `k`.
    let key_fields = match entries[0].key_cursor.value() {
        YamlValue::Mapping(key_fields) => key_fields,
        other => panic!("expected the key to be a mapping, got {other:?}"),
    };
    let key_entries: Vec<_> = key_fields.into_iter().collect();
    assert_eq!(
        key_entries.len(),
        1,
        "the owner's null must not land inside the key mapping"
    );
    assert_eq!(&*key_entries[0].key().as_str().unwrap(), "k");
    match key_entries[0].value_cursor.value() {
        YamlValue::String(s) => assert_eq!(&*s.as_str().unwrap(), "v"),
        other => panic!("expected string value, got {other:?}"),
    }

    // ...and the entry's own value is null - the owner's null landed on the
    // owner, not inside the key mapping as a stray third child.
    assert!(
        matches!(entries[0].value_cursor.value(), YamlValue::Null),
        "the complex key has no value"
    );
}

/// Issue #346: a `: value` line binds to the *entry*, never into the complex key.
///
/// `key_string()` flattens any complex key to `""`, so the JSON is `{"":"w"}`
/// whatever the tree underneath looks like — only the cursor separates "the key
/// is `{k: v}` and the value is `w`" from a key that swallowed one of them.
///
/// The discriminating case for the ownership change itself is
/// [`test_explicit_key_on_one_line_exposes_a_mapping_key`]: at EOF `end_document`
/// drains the stack, and keying the null on "the container being popped is a
/// `Mapping`" writes the owner's null into the key mapping, which loses the entry
/// entirely (`{}`). This shape survives that bug by luck — the stray child is
/// unpaired, so the field iterator drops it — which is exactly why it is pinned
/// separately rather than relied on.
#[test]
fn test_explicit_key_on_one_line_keeps_its_value_out_of_the_key() {
    let yaml = b"? k: v\n: w\n";
    let index = YamlIndex::build(yaml).unwrap();

    let fields = match first_doc(index.root(yaml)) {
        YamlValue::Mapping(fields) => fields,
        other => panic!("expected mapping, got {other:?}"),
    };
    let entries: Vec<_> = fields.into_iter().collect();
    assert_eq!(entries.len(), 1, "one entry: a complex key and `w`");

    let key_entries: Vec<_> = match entries[0].key_cursor.value() {
        YamlValue::Mapping(key_fields) => key_fields.into_iter().collect(),
        other => panic!("expected the key to be a mapping, got {other:?}"),
    };
    assert_eq!(
        key_entries.len(),
        1,
        "no null may be written into the key mapping when it is popped"
    );
    assert_eq!(&*key_entries[0].key().as_str().unwrap(), "k");

    match entries[0].value_cursor.value() {
        YamlValue::String(s) => assert_eq!(&*s.as_str().unwrap(), "w"),
        other => panic!("expected `w` as the value, got {other:?}"),
    }
}

#[test]
fn test_multiple_anchors() {
    let yaml = b"a: &x 1\nb: &y 2\nc: [*x, *y]";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        // Check a
        if let Some(YamlValue::String(s)) = fields.find("a") {
            assert_eq!(&*s.as_str().unwrap(), "1");
        }
        // Check b
        if let Some(YamlValue::String(s)) = fields.find("b") {
            assert_eq!(&*s.as_str().unwrap(), "2");
        }
        // Check c (sequence with aliases)
        if let Some(YamlValue::Sequence(elements)) = fields.find("c") {
            let items: Vec<_> = elements.collect();
            assert_eq!(items.len(), 2);

            if let YamlValue::Alias { anchor_name, .. } = &items[0] {
                assert_eq!(*anchor_name, "x");
            } else {
                panic!("expected alias for first element");
            }

            if let YamlValue::Alias { anchor_name, .. } = &items[1] {
                assert_eq!(*anchor_name, "y");
            } else {
                panic!("expected alias for second element");
            }
        } else {
            panic!("expected sequence for c");
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_undefined_alias_is_rejected() {
    // #372: this used to build successfully and leave the alias with
    // `target: None`, which rendered as `null` — an invented value for
    // input YAML 1.2 §7.1 calls invalid. It is now refused at build time,
    // as a cyclic alias always has been.
    let yaml = b"bad: *undefined";
    let err = YamlIndex::build(yaml).expect_err("undefined alias should not build");
    assert!(
        matches!(&err, YamlError::UnknownAnchor { name, .. } if name == "undefined"),
        "expected UnknownAnchor naming the anchor, got: {err:?}"
    );
}

#[test]
fn test_defined_alias_still_resolves() {
    // The other side of #372: a *resolvable* alias must be untouched. This
    // is the boundary the rejection above must not cross.
    let yaml = b"good: &a 1\nref: *a";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    let YamlValue::Mapping(fields) = first_doc(root) else {
        panic!("expected mapping");
    };
    for field in fields {
        if let YamlValue::String(key) = field.key() {
            if key.as_str().unwrap() == "ref" {
                if let YamlValue::Alias {
                    anchor_name,
                    target,
                } = field.value()
                {
                    assert_eq!(anchor_name, "a");
                    assert!(target.is_some(), "defined alias must resolve");
                    return;
                }
                panic!("expected alias for ref");
            }
        }
    }
    panic!("did not find ref field");
}

/// The boundary #372's rejection must not cross: wherever an anchor is in
/// scope, the alias still resolves to its value.
///
/// Rejecting a lookup miss is only safe if every anchor a document defines
/// is actually *registered*. Two paths recorded no anchor at all, so the
/// alias missed and — before the rejection landed — quietly yielded `null`:
/// a compact mapping entry inside a block sequence item (`- k: &a 1`) and a
/// document-root value (`--- &a 1`). Turning a miss into an error would
/// have converted those into a refusal to parse valid YAML, so this asserts
/// the resolved output rather than merely that the build succeeds.
#[test]
fn test_alias_resolves_wherever_the_anchor_is_in_scope() {
    // (input, expected JSON for the first document)
    let cases: &[(&[u8], &str)] = &[
        // Values.
        (b"a: &x 1\nb: *x", r#"{"a":1,"b":1}"#),
        (b"a: &x [1,2]\nb: *x", r#"{"a":[1,2],"b":[1,2]}"#),
        (b"- &x 1\n- *x", r"[1,1]"),
        (b"a: [&x 1, *x]", r#"{"a":[1,1]}"#),
        (b"a: {k: &x 1, b: *x}", r#"{"a":{"k":1,"b":1}}"#),
        // Anchor on a compact mapping entry's value, aliased from a later
        // entry of the same item, from a later item, and from outside the
        // sequence. This is the shape a Kubernetes manifest writes.
        (b"- a: &x 1\n  b: *x", r#"[{"a":1,"b":1}]"#),
        (b"- a: &x 1\n- b: *x", r#"[{"a":1},{"b":1}]"#),
        (b"l:\n  - a: &x 1\nr: *x", r#"{"l":[{"a":1}],"r":1}"#),
        // An anchor on a document-root value, the other path that recorded
        // nothing. Its node is on the `---` line here, so the anchor has
        // something to name — unlike `--- &x` alone, which names the
        // following document's placeholder and is rejected instead
        // (`test_build_rejects_alias_to_unknown_anchor_in_every_position`).
        (b"--- &x [1]", r"[1]"),
        // Keys.
        (b"&x k: 1\n*x: 2", r#"{"k":1,"k":2}"#),
        (b"- &x k: 1\n- *x: 2", r#"[{"k":1},{"k":2}]"#),
        (b"k: &x 1\n? *x\n: v", r#"{"k":1,"1":"v"}"#),
        // Flow-mapping keys (#405), the position #372 left inconsistent
        // with itself: a miss went through `parse_alias`'s lookup and
        // errored, while a hit bound the edge to the node `parse_alias`
        // opened *below* the already-open key, so the key kept no extent of
        // its own and rendered as `""`. Aliasing an anchored key and an
        // anchored value are separate targets, hence both.
        (b"{&x k: 1, *x: 2}", r#"{"k":1,"k":2}"#),
        (b"{k: &x 1, *x: 2}", r#"{"k":1,"1":2}"#),
        (b"a: {&x k: 1, *x: 2}", r#"{"a":{"k":1,"k":2}}"#),
        (b"[{&x k: 1}, {*x: 2}]", r#"[{"k":1},{"k":2}]"#),
        // Space before the `:`. Resolution is by BP position, not by
        // re-reading the alias name from text, so this isn't pinning name
        // lookup — it's a regression check that a stray space before the
        // colon still parses and resolves.
        (b"{&x k: 1, *x : 2}", r#"{"k":1,"k":2}"#),
        // Alias key with an implicit null value, which is the one flow
        // shape where the caller records the key's end and then writes an
        // empty value node.
        (b"{&x k: 1, *x}", r#"{"k":1,"k":null}"#),
        // Two aliases to one anchor: resolution is per-node, so the second
        // must not depend on the first having consumed the edge.
        (b"{&x k: 1, *x: 2, *x: 3}", r#"{"k":1,"k":2,"k":3}"#),
        // Flow-*sequence* implicit-mapping-entry keys (#409), a separate
        // bug from #405 above: the sequence loop consumed a leading `&`
        // or `*` before ever checking whether the item was a pair, so a
        // miss errored `expected ',' or ']'` instead of naming the
        // unknown anchor, and a hit either failed the same way (alias) or
        // bound to the mapping wrapper instead of the key (anchor).
        (b"[&x k: 1, *x: 2]", r#"[{"k":1},{"k":2}]"#),
        // Anchor on the key, aliased by a later plain (non-pair) item.
        (b"[&x k: 1, *x]", r#"[{"k":1},"k"]"#),
        // Anchored value in a block mapping, aliased as a flow-sequence
        // implicit-entry key nested in that mapping's value.
        (b"{a: &x 1, b: [*x: 2]}", r#"{"a":1,"b":[{"1":2}]}"#),
    ];
    for (yaml, expected) in cases {
        assert_eq!(
            first_doc_json(yaml),
            *expected,
            "in: {}",
            String::from_utf8_lossy(yaml)
        );
    }
}

/// An alias *is* a document (`--- *x`), the one alias position whose result
/// the first-document helper above cannot see.
///
/// Anchors carry across documents here, and `yq` v4.53.3 agrees, so the
/// second document is the anchored value rather than `null` as it was
/// before #372 routed this position through `parse_value`.
#[test]
fn test_alias_as_a_whole_document_resolves() {
    let yaml = b"a: &x 1\n--- *x";
    let index = YamlIndex::build(yaml).expect("builds");
    assert_eq!(index.root(yaml).to_json(), r#"[{"a":1},1]"#);
}

#[test]
fn test_block_nested_sequence() {
    // Block-style nested sequence (value on next line)
    let yaml = b"items:\n  - one\n  - two";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        for field in fields {
            let key = field.key();
            let val = field.value();

            if let YamlValue::String(k) = key {
                if k.as_str().unwrap() == "items" {
                    if let YamlValue::Sequence(elements) = val {
                        let items: Vec<_> = elements.collect();
                        assert_eq!(items.len(), 2, "expected 2 items, got: {items:?}");
                        if let YamlValue::String(s) = &items[0] {
                            assert_eq!(&*s.as_str().unwrap(), "one");
                        }
                        return;
                    }
                    panic!("expected sequence for items, got: {val:?}");
                }
            }
        }
        panic!("did not find items field");
    }
    panic!("expected mapping, got: {:?}", first_doc(root));
}

#[test]
fn test_block_nested_mapping() {
    // Block-style nested mapping (value on next line)
    let yaml = b"person:\n  name: Alice\n  age: 30";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(YamlValue::Mapping(person_fields)) = fields.find("person") {
            // Check name
            if let Some(YamlValue::String(s)) = person_fields.find("name") {
                assert_eq!(&*s.as_str().unwrap(), "Alice");
            } else {
                panic!("expected name field");
            }

            // Check age
            if let Some(YamlValue::String(s)) = person_fields.find("age") {
                assert_eq!(&*s.as_str().unwrap(), "30");
            } else {
                panic!("expected age field");
            }
        } else {
            panic!("expected mapping for person");
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_multiple_toplevel_nested_mappings() {
    // Multiple top-level keys, each with nested block-style mappings
    let yaml = b"server:\n  host: localhost\ndatabase:\n  host: db.example.com";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Get the first document (should be a mapping)
    if let YamlValue::Mapping(fields) = first_doc(root) {
        let all_fields: Vec<_> = fields.into_iter().collect();
        assert_eq!(
            all_fields.len(),
            2,
            "expected 2 fields (server, database), got {} fields",
            all_fields.len()
        );

        // Check field keys
        if let YamlValue::String(k) = all_fields[0].key() {
            assert_eq!(&*k.as_str().unwrap(), "server");
        } else {
            panic!("expected string key for first field");
        }

        if let YamlValue::String(k) = all_fields[1].key() {
            assert_eq!(&*k.as_str().unwrap(), "database");
        } else {
            panic!("expected string key for second field");
        }

        // Check that values are nested mappings
        if let YamlValue::Mapping(server_fields) = all_fields[0].value() {
            if let Some(YamlValue::String(s)) = server_fields.find("host") {
                assert_eq!(&*s.as_str().unwrap(), "localhost");
            } else {
                panic!("expected host field in server");
            }
        } else {
            panic!("expected mapping for server value");
        }

        if let YamlValue::Mapping(db_fields) = all_fields[1].value() {
            if let Some(YamlValue::String(s)) = db_fields.find("host") {
                assert_eq!(&*s.as_str().unwrap(), "db.example.com");
            } else {
                panic!("expected host field in database");
            }
        } else {
            panic!("expected mapping for database value");
        }
    } else {
        panic!("expected mapping");
    }
}

#[test]
fn test_multiline_double_quoted_simple() {
    // Simple line folding: newline becomes space
    let yaml = b"key: \"line one\n  line two\"";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Sequence(docs) = root.value() {
        let doc = docs.into_iter().next().unwrap();
        if let YamlValue::Mapping(fields) = doc {
            let field = fields.into_iter().next().unwrap();
            let value = field.value();
            if let YamlValue::String(s) = value {
                assert_eq!(&*s.as_str().unwrap(), "line one line two");
            } else {
                panic!("expected string value");
            }
        } else {
            panic!("expected mapping");
        }
    } else {
        panic!("expected sequence");
    }
}

#[test]
fn test_multiline_double_quoted_empty_line() {
    // Empty line becomes newline
    let yaml = b"key: \"line one\n\n  line two\"";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Sequence(docs) = root.value() {
        let doc = docs.into_iter().next().unwrap();
        if let YamlValue::Mapping(fields) = doc {
            let field = fields.into_iter().next().unwrap();
            let value = field.value();
            if let YamlValue::String(s) = value {
                assert_eq!(&*s.as_str().unwrap(), "line one\nline two");
            } else {
                panic!("expected string value");
            }
        } else {
            panic!("expected mapping");
        }
    } else {
        panic!("expected sequence");
    }
}

#[test]
fn test_multiline_double_quoted_escaped_newline() {
    // Escaped newline: no space added
    let yaml = b"key: \"line one\\\n  line two\"";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Sequence(docs) = root.value() {
        let doc = docs.into_iter().next().unwrap();
        if let YamlValue::Mapping(fields) = doc {
            let field = fields.into_iter().next().unwrap();
            let value = field.value();
            if let YamlValue::String(s) = value {
                assert_eq!(&*s.as_str().unwrap(), "line oneline two");
            } else {
                panic!("expected string value");
            }
        } else {
            panic!("expected mapping");
        }
    } else {
        panic!("expected sequence");
    }
}

#[test]
fn test_multiline_single_quoted_simple() {
    // Simple line folding in single-quoted strings
    let yaml = b"key: 'line one\n  line two'";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Sequence(docs) = root.value() {
        let doc = docs.into_iter().next().unwrap();
        if let YamlValue::Mapping(fields) = doc {
            let field = fields.into_iter().next().unwrap();
            let value = field.value();
            if let YamlValue::String(s) = value {
                assert_eq!(&*s.as_str().unwrap(), "line one line two");
            } else {
                panic!("expected string value");
            }
        } else {
            panic!("expected mapping");
        }
    } else {
        panic!("expected sequence");
    }
}

#[test]
fn test_multiline_single_quoted_with_escaped_quote() {
    // Single-quoted with '' escape and line folding
    let yaml = b"key: 'it''s\n  working'";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Sequence(docs) = root.value() {
        let doc = docs.into_iter().next().unwrap();
        if let YamlValue::Mapping(fields) = doc {
            let field = fields.into_iter().next().unwrap();
            let value = field.value();
            if let YamlValue::String(s) = value {
                assert_eq!(&*s.as_str().unwrap(), "it's working");
            } else {
                panic!("expected string value");
            }
        } else {
            panic!("expected mapping");
        }
    } else {
        panic!("expected sequence");
    }
}

#[test]
fn test_sequence_entry_content_on_next_line() {
    // Sequence entry with content on the next line parses without error
    // (structure verification is done by the official YAML test suite tests 229Q and M6YH)
    let yaml = b"-\n  name: Mark McGwire\n  hr: 65";
    let result = YamlIndex::build(yaml);
    assert!(result.is_ok(), "Failed to parse: {:?}", result.err());
}

#[test]
fn test_sequence_entry_nested_sequence_on_next_line() {
    // Nested sequence on next line parses without error
    let yaml = b"-\n - inner1\n - inner2";
    let result = YamlIndex::build(yaml);
    assert!(result.is_ok(), "Failed to parse: {:?}", result.err());
}

// =========================================================================
// Direct transcoding tests (to_json_document path)
// =========================================================================
// These tests verify that the direct YAML→JSON transcoding produces
// semantically identical output to the old as_str() + JSON encoding path.
//
// Both paths should produce valid JSON that decodes to the same string value,
// though they may use different escape formats (e.g., \u0085 vs raw character).

/// Helper: Get JSON output via to_json_document (uses new transcoding path)
fn get_json_via_transcode(yaml: &[u8]) -> String {
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    root.to_json_document()
}

/// Helper: Get JSON output via as_str() + manual encoding (old decode path)
fn get_json_via_decode(yaml: &[u8]) -> String {
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Extract first document's value
    match first_doc(root) {
        YamlValue::String(s) => {
            let decoded = s.as_str().unwrap();
            // Manually JSON-encode like the old path did
            let mut out = String::from("\"");
            for ch in decoded.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\x08' => out.push_str("\\b"),
                    '\x0c' => out.push_str("\\f"),
                    c if (c as u32) < 0x20 => {
                        out.push_str(&format!("\\u{:04x}", c as u32));
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        YamlValue::Mapping(fields) => {
            // For mappings, extract all string values and compare
            let mut pairs = Vec::new();
            for field in fields {
                if let YamlValue::String(k) = field.key() {
                    if let YamlValue::String(v) = field.value() {
                        let key_str = k.as_str().unwrap();
                        let val_str = v.as_str().unwrap();
                        pairs.push(format!("\"{key_str}\":\"{val_str}\""));
                    }
                }
            }
            format!("{{{}}}", pairs.join(","))
        }
        _ => panic!("expected string or mapping"),
    }
}

/// Parse a JSON string and return the decoded content (strips quotes, unescapes).
/// Used to compare semantic equivalence of different JSON escape formats.
fn json_string_to_rust_string(json: &str) -> String {
    assert!(
        json.starts_with('"') && json.ends_with('"'),
        "not a JSON string: {json}"
    );
    let inner = &json[1..json.len() - 1];
    let mut result = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => result.push('\n'),
                Some('r') => result.push('\r'),
                Some('t') => result.push('\t'),
                Some('b') => result.push('\x08'),
                Some('f') => result.push('\x0c'),
                Some('"') => result.push('"'),
                Some('\\') => result.push('\\'),
                Some('/') => result.push('/'),
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let codepoint = u32::from_str_radix(&hex, 16).unwrap();
                    // Handle surrogate pairs
                    if (0xD800..=0xDBFF).contains(&codepoint) {
                        if chars.next() == Some('\\') && chars.next() == Some('u') {
                            let low_hex: String = chars.by_ref().take(4).collect();
                            let low = u32::from_str_radix(&low_hex, 16).unwrap();
                            let full = 0x10000 + ((codepoint - 0xD800) << 10) + (low - 0xDC00);
                            result.push(char::from_u32(full).unwrap());
                        }
                    } else {
                        result.push(char::from_u32(codepoint).unwrap());
                    }
                }
                Some(c) => panic!("unknown escape: \\{c}"),
                None => panic!("trailing backslash"),
            }
        } else {
            result.push(c);
        }
    }
    result
}

/// Assert that two JSON strings decode to the same Rust string value.
/// This allows for different escape formats (e.g., \u0085 vs raw char).
fn assert_json_semantically_equal(transcoded: &str, decoded: &str, context: &str) {
    let transcoded_value = json_string_to_rust_string(transcoded);
    let decoded_value = json_string_to_rust_string(decoded);
    assert_eq!(
            transcoded_value, decoded_value,
            "{context}: JSON strings decode to different values.\n  transcoded JSON: {transcoded}\n  decoded JSON: {decoded}\n  transcoded value: {transcoded_value:?}\n  decoded value: {decoded_value:?}"
        );
}

#[test]
fn test_transcode_double_quoted_simple() {
    let yaml = b"\"hello world\"";
    let json = get_json_via_transcode(yaml);
    assert_eq!(json, "\"hello world\"");
}

#[test]
fn test_transcode_double_quoted_newline_escape() {
    let yaml = b"\"hello\\nworld\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded, "transcoded vs decoded mismatch");
    assert_eq!(transcoded, "\"hello\\nworld\"");
}

#[test]
fn test_transcode_double_quoted_tab_escape() {
    let yaml = b"\"hello\\tworld\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"hello\\tworld\"");
}

#[test]
fn test_transcode_double_quoted_backslash_escape() {
    let yaml = b"\"path\\\\to\\\\file\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"path\\\\to\\\\file\"");
}

#[test]
fn test_transcode_double_quoted_quote_escape() {
    let yaml = b"\"say \\\"hello\\\"\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"say \\\"hello\\\"\"");
}

#[test]
fn test_transcode_double_quoted_null_escape() {
    let yaml = b"\"null\\0char\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"null\\u0000char\"");
}

#[test]
fn test_transcode_double_quoted_bell_escape() {
    let yaml = b"\"bell\\achar\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"bell\\u0007char\"");
}

#[test]
fn test_transcode_double_quoted_backspace_escape() {
    let yaml = b"\"back\\bspace\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    // Both \b and \u0008 are valid JSON for backspace - verify semantic equivalence
    assert_json_semantically_equal(&transcoded, &decoded, "backspace escape");
}

#[test]
fn test_transcode_double_quoted_formfeed_escape() {
    let yaml = b"\"form\\ffeed\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    // Both \f and \u000c are valid JSON for form feed - verify semantic equivalence
    assert_json_semantically_equal(&transcoded, &decoded, "formfeed escape");
}

#[test]
fn test_transcode_double_quoted_vertical_tab_escape() {
    let yaml = b"\"vert\\vtab\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"vert\\u000btab\"");
}

#[test]
fn test_transcode_double_quoted_escape_escape() {
    let yaml = b"\"esc\\echar\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"esc\\u001bchar\"");
}

#[test]
fn test_transcode_double_quoted_next_line_escape() {
    let yaml = b"\"next\\Nline\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    // Both paths stream U+0085 as raw UTF-8, matching yq (#532).
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"next\u{0085}line\"");
}

#[test]
fn test_transcode_double_quoted_nbsp_escape() {
    let yaml = b"\"non\\_break\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    // Both paths stream U+00A0 as raw UTF-8, matching yq (#532).
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"non\u{00a0}break\"");
}

#[test]
fn test_transcode_double_quoted_line_separator_escape() {
    let yaml = b"\"line\\Lsep\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    // Transcoding uses \u2028, old path uses raw char - verify semantic equivalence
    assert_json_semantically_equal(&transcoded, &decoded, "line separator escape");
    assert_eq!(transcoded, "\"line\\u2028sep\"");
}

#[test]
fn test_transcode_double_quoted_paragraph_separator_escape() {
    let yaml = b"\"para\\Psep\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    // Transcoding uses \u2029, old path uses raw char - verify semantic equivalence
    assert_json_semantically_equal(&transcoded, &decoded, "paragraph separator escape");
    assert_eq!(transcoded, "\"para\\u2029sep\"");
}

#[test]
fn test_transcode_double_quoted_hex_escape() {
    let yaml = b"\"hex\\x41char\""; // \x41 = 'A'
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"hexAchar\"");
}

#[test]
fn test_transcode_double_quoted_hex_control_escape() {
    let yaml = b"\"ctrl\\x07char\""; // \x07 = bell
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"ctrl\\u0007char\"");
}

#[test]
fn test_transcode_double_quoted_unicode_4digit_escape() {
    let yaml = b"\"euro\\u20ACsign\""; // € = U+20AC
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    // Both paths stream € as raw UTF-8, matching yq (#532).
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"euro€sign\"");
}

#[test]
fn test_transcode_double_quoted_unicode_8digit_escape() {
    let yaml = b"\"emoji\\U0001F600face\""; // 😀 = U+1F600
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    // Both paths stream 😀 as raw UTF-8, matching yq (#532).
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"emoji😀face\"");
}

#[test]
fn test_transcode_double_quoted_multiple_escapes() {
    let yaml = b"\"line1\\nline2\\ttabbed\\\\slash\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"line1\\nline2\\ttabbed\\\\slash\"");
}

#[test]
fn test_transcode_double_quoted_multiline_folding() {
    // Line break in double-quoted string folds to space
    let yaml = b"\"hello\nworld\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"hello world\"");
}

#[test]
fn test_transcode_double_quoted_multiline_empty_lines() {
    // Empty lines become literal newlines (per YAML spec, no leading space)
    let yaml = b"\"hello\n\nworld\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"hello\\nworld\"");
}

/// Helper: get the JSON output for a JSON-sourced (`-p=json`) top-level
/// double-quoted scalar, via `to_json_document` (the same M2 path
/// `get_json_via_transcode` exercises for genuine YAML). `bytes` must
/// be a single, complete JSON string literal, e.g. `b"\"x\ry\""`.
fn get_json_via_transcode_json_sourced(bytes: &[u8]) -> String {
    let index = YamlIndex::build_json_sourced(bytes).unwrap();
    let root = index.root(bytes);
    root.to_json_document()
}

/// #3380: a raw (unescaped) CR/LF byte inside a JSON-sourced
/// double-quoted scalar is literal content, not a YAML line-fold
/// candidate -- confirmed live against yq v4.53.3, which preserves it
/// losslessly (`printf '"x\ry"' | yq -p=json -o=json` => `"x\ry"`).
/// Contrast with `test_transcode_double_quoted_multiline_folding` just
/// above: the identical byte in a genuine (non-JSON-sourced) YAML
/// double-quoted scalar still folds to a space.
#[test]
fn test_transcode_double_quoted_json_sourced_raw_cr_not_folded_3380() {
    let json = get_json_via_transcode_json_sourced(b"\"x\ry\"");
    assert_eq!(json, "\"x\\ry\"");
}

#[test]
fn test_transcode_double_quoted_json_sourced_raw_lf_not_folded_3380() {
    let json = get_json_via_transcode_json_sourced(b"\"x\ny\"");
    assert_eq!(json, "\"x\\ny\"");
}

#[test]
fn test_transcode_double_quoted_json_sourced_raw_crlf_not_folded_3380() {
    let json = get_json_via_transcode_json_sourced(b"\"x\r\ny\"");
    assert_eq!(json, "\"x\\r\\ny\"");
}

/// A JSON-sourced document's genuine escape sequences (`\r`/`\n`, the
/// two-character form) are untouched by #3380's fix -- only a *raw*
/// literal byte changes behavior.
#[test]
fn test_transcode_double_quoted_json_sourced_escaped_cr_unaffected_3380() {
    let json = get_json_via_transcode_json_sourced(b"\"x\\ry\"");
    assert_eq!(json, "\"x\\ry\"");
}

/// Streaming counterpart of the three `get_json_via_transcode_json_sourced`
/// tests above -- `stream_transcode_double_quoted_to_json`'s own
/// `json_sourced` arm had no *direct* test (only indirect coverage via
/// the CLI integration test in `tests/yq_cli_tests.rs`, which happens
/// to route through this same streaming path). Same pattern as
/// `test_stream_transcode_double_quoted_next_line_and_nbsp_escape`
/// above, but on a `build_json_sourced` index.
#[test]
fn test_stream_transcode_double_quoted_json_sourced_raw_cr_lf_not_folded_3380() {
    let yaml = b"{\"a\":\"x\ry\",\"b\":\"x\ny\",\"c\":\"x\r\ny\"}";
    let index = YamlIndex::build_json_sourced(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_json_document(&mut out, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(out, "{\"a\":\"x\\ry\",\"b\":\"x\\ny\",\"c\":\"x\\r\\ny\"}");
}

#[test]
fn test_transcode_single_quoted_simple() {
    let yaml = b"'hello world'";
    let json = get_json_via_transcode(yaml);
    assert_eq!(json, "\"hello world\"");
}

#[test]
fn test_transcode_single_quoted_escape() {
    // '' in single-quoted = literal '
    let yaml = b"'it''s working'";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"it's working\"");
}

#[test]
fn test_transcode_single_quoted_double_quote() {
    // " in single-quoted needs JSON escaping
    let yaml = b"'say \"hello\"'";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"say \\\"hello\\\"\"");
}

#[test]
fn test_transcode_single_quoted_backslash() {
    // \ in single-quoted needs JSON escaping (not a YAML escape!)
    let yaml = b"'path\\to\\file'";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"path\\\\to\\\\file\"");
}

#[test]
fn test_transcode_single_quoted_multiline_folding() {
    // Line break in single-quoted string folds to space
    let yaml = b"'hello\nworld'";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"hello world\"");
}

#[test]
fn test_transcode_single_quoted_multiline_empty_lines() {
    // Empty lines become literal newlines (per YAML spec, no leading space)
    let yaml = b"'hello\n\nworld'";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"hello\\nworld\"");
}

/// A literal tab mid-string (not immediately followed by a line break)
/// is content, not a candidate for the fold-away rule the multiline
/// tests above exercise -- `transcode_single_quoted_to_json`'s own `\t`
/// arm had no direct test until #3380's mechanical `scan_ws_run`
/// signature change (unrelated to this arm's behavior) flagged it as
/// an untested new line. A lone tab alone would take
/// `write_yaml_string_to_json_at`'s no-decoding-needed fast path
/// without ever reaching this function at all -- the `''` forces the
/// same "needs decoding" branch `test_transcode_single_quoted_escape`
/// above exercises, so the tab is actually handled by the code under
/// test here.
#[test]
fn test_transcode_single_quoted_tab_not_at_line_break() {
    let yaml = b"'it''s a\tb'";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"it's a\\tb\"");
}

/// Streaming counterpart of the test above --
/// `stream_transcode_single_quoted_to_json`'s own `\t` arm, same gap.
#[test]
fn test_stream_transcode_single_quoted_tab_not_at_line_break() {
    let yaml = b"s: 'it''s a\tb'\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_json_document(&mut out, IndentSpec::COMPACT, false)
        .unwrap();
    assert!(out.contains("\"s\":\"it's a\\tb\""), "got {out}");
}

#[test]
fn test_transcode_in_mapping_context() {
    // Test transcoding works correctly in mapping values
    let yaml = b"key: \"value\\nwith\\nnewlines\"";
    let transcoded = get_json_via_transcode(yaml);
    assert!(transcoded.contains("value\\nwith\\nnewlines"));
}

#[test]
fn test_transcode_slash_escape() {
    // \/ is valid YAML escape for /
    let yaml = b"\"path\\/to\\/file\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"path/to/file\"");
}

#[test]
fn test_transcode_space_escape() {
    // \  (backslash space) is valid YAML escape for space
    let yaml = b"\"spaced\\ word\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"spaced word\"");
}

#[test]
fn test_transcode_carriage_return_escape() {
    let yaml = b"\"line\\rbreak\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"line\\rbreak\"");
}

#[test]
fn test_transcode_crlf_multiline() {
    // CRLF line endings should fold to space
    let yaml = b"\"hello\r\nworld\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"hello world\"");
}

#[test]
fn test_transcode_escaped_newline_continuation() {
    // Backslash-newline is a line continuation (no space added)
    // This is the escaped literal newline, not \n escape sequence
    let yaml = b"\"line one\\\n  line two\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"line oneline two\"");
}

#[test]
fn test_transcode_escaped_crlf_continuation() {
    // Backslash-CRLF is also a line continuation
    let yaml = b"\"line one\\\r\n  line two\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"line oneline two\"");
}

#[test]
fn test_transcode_tab_escape_literal() {
    // \<tab> is valid YAML escape (same as \t)
    let yaml = b"\"tab\\\there\"";
    let transcoded = get_json_via_transcode(yaml);
    let decoded = get_json_via_decode(yaml);
    assert_eq!(transcoded, decoded);
    assert_eq!(transcoded, "\"tab\\there\"");
}

// =========================================================================
// Additional coverage tests: ensure old as_str tests have transcode equivalents
// =========================================================================

#[test]
fn test_transcode_matches_old_multiline_double_quoted_simple() {
    // Equivalent to test_multiline_double_quoted_simple but via transcode
    let yaml = b"key: \"line one\n  line two\"";
    let transcoded = get_json_via_transcode(yaml);
    // Should contain "line one line two" (folded)
    assert!(
        transcoded.contains("line one line two"),
        "got: {transcoded}"
    );
}

#[test]
fn test_transcode_matches_old_multiline_double_quoted_empty_line() {
    // Equivalent to test_multiline_double_quoted_empty_line but via transcode
    let yaml = b"key: \"line one\n\n  line two\"";
    let transcoded = get_json_via_transcode(yaml);
    // Should contain "line one\nline two" (empty line becomes newline)
    assert!(
        transcoded.contains("line one\\nline two"),
        "got: {transcoded}"
    );
}

#[test]
fn test_transcode_matches_old_multiline_single_quoted_simple() {
    // Equivalent to test_multiline_single_quoted_simple but via transcode
    let yaml = b"key: 'line one\n  line two'";
    let transcoded = get_json_via_transcode(yaml);
    // Should contain "line one line two" (folded)
    assert!(
        transcoded.contains("line one line two"),
        "got: {transcoded}"
    );
}

#[test]
fn test_transcode_matches_old_multiline_single_quoted_with_escaped_quote() {
    // Equivalent to test_multiline_single_quoted_with_escaped_quote but via transcode
    let yaml = b"key: 'it''s\n  working'";
    let transcoded = get_json_via_transcode(yaml);
    // Should contain "it's working"
    assert!(transcoded.contains("it's working"), "got: {transcoded}");
}

// =========================================================================
// YAML Metadata Tests
// =========================================================================

#[test]
fn test_anchor_metadata() {
    let yaml = b"default: &myanchor value\nref: *myanchor";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Navigate to the anchored value
    if let YamlValue::Mapping(fields) = first_doc(root) {
        // Find the "default" field which has the anchor
        for field in fields {
            if let YamlValue::String(k) = field.key() {
                let key = k.as_str().unwrap();
                if key.as_ref() == "default" {
                    // Get the cursor for the value
                    let cursor = field.value_cursor();
                    // Check the anchor name
                    assert_eq!(cursor.anchor(), Some("myanchor"));
                    return;
                }
            }
        }
    }
    panic!("Could not find anchored value");
}

#[test]
fn test_style_double_quoted() {
    let yaml = b"key: \"value\"";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.style(), "double");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_style_single_quoted() {
    let yaml = b"key: 'value'";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.style(), "single");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_style_literal_block() {
    let yaml = b"key: |\n  line1\n  line2";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.style(), "literal");
            return;
        }
    }
    panic!("Could not find value");
}

/// A `|+` whose content line never arrives: keep chomping still holds the
/// break that ended the indicator line, and the scan for further trailing
/// blank lines must stop at the next mapping key rather than swallowing it.
/// That stop is the one place the empty-block-scalar scan asks whether it
/// is still looking at a break, so it is measured, not assumed (#341).
///
/// `yq` reads all three spellings as `{"a": "\n", "b": "c"}`.
#[test]
fn keep_chomped_empty_block_scalar_stops_at_the_next_key() {
    for yaml in [
        b"a: |+\n\nb: c\n".as_slice(),
        b"a: |+\r\n\r\nb: c\r\n".as_slice(),
        b"a: |+\r\rb: c\r".as_slice(),
    ] {
        let input = String::from_utf8_lossy(yaml);
        assert_eq!(doc_json(yaml), r#"[{"a":"\n","b":"c"}]"#, "input {input:?}");
    }
}

#[test]
fn test_style_folded_block() {
    let yaml = b"key: >\n  line1\n  line2";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.style(), "folded");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_style_flow_sequence() {
    let yaml = b"key: [a, b, c]";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.style(), "flow");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_style_flow_mapping() {
    let yaml = b"key: {a: 1, b: 2}";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.style(), "flow");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_style_plain() {
    let yaml = b"key: plain_value";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            // Plain scalars have empty style
            assert_eq!(cursor.style(), "");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_style_value_with_anchor_and_tag_is_unaffected() {
    // A value cursor's `text_position()` already resolves past any
    // leading `&anchor`/`!tag` property, so `style()` reports the
    // underlying scalar's/container's own style regardless of what
    // precedes it (#224).
    for (name, yaml, expected) in [
        ("anchor only", &b"key: &a \"quoted\"\n"[..], "double"),
        ("tag only", &b"key: !!str \"quoted\"\n"[..], "double"),
        (
            "anchor then tag",
            &b"key: &a !!str \"quoted\"\n"[..],
            "double",
        ),
        ("anchor on flow mapping", &b"key: &a {a: 1}\n"[..], "flow"),
    ] {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.style(), expected, "{name}");
                continue;
            }
        }
        panic!("Could not find value for {name}");
    }
}

#[test]
fn test_style_tagged_flow_key_skips_the_property_prefix() {
    // Unlike value cursors, a *key* cursor's `text_position()` points
    // straight at a leading `!tag` rather than past it - `style()` must
    // call `skip_properties_and_whitespace` itself to find the key's
    // actual quoting style (#224).
    let yaml = b"{!!str \"k\": v}\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            assert_eq!(field.key_cursor().style(), "double");
            return;
        }
    }
    panic!("Could not find field");
}

#[test]
fn test_tag_string() {
    let yaml = b"key: hello";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.tag(), "!!str");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_tag_int() {
    let yaml = b"key: 42";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.tag(), "!!int");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_tag_bool() {
    let yaml = b"key: true";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.tag(), "!!bool");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_tag_null() {
    let yaml = b"key: null";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.tag(), "!!null");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_tag_float() {
    let yaml = b"key: 3.14";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.tag(), "!!float");
            return;
        }
    }
    panic!("Could not find value");
}

/// Returns the tag of the value in a single-entry mapping document.
#[track_caller]
fn value_tag(yaml: &[u8]) -> &'static str {
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            return field.value_cursor().tag();
        }
    }
    panic!("Could not find value in {:?}", core::str::from_utf8(yaml));
}

#[test]
fn test_tag_core_schema_resolution() {
    // Null spellings (issue #226): Null/NULL are null, mixed case is not
    assert_eq!(value_tag(b"key: Null"), "!!null");
    assert_eq!(value_tag(b"key: NULL"), "!!null");
    assert_eq!(value_tag(b"key: NuLl"), "!!str");
    // Hex/octal ints; YAML 1.1 legacy forms stay strings
    assert_eq!(value_tag(b"key: 0x2A"), "!!int");
    assert_eq!(value_tag(b"key: 0o52"), "!!int");
    assert_eq!(value_tag(b"key: 0b101"), "!!str");
    assert_eq!(value_tag(b"key: 1_000"), "!!str");
    // Bare nan/inf require the leading dot in 1.2 core
    assert_eq!(value_tag(b"key: nan"), "!!str");
    assert_eq!(value_tag(b"key: inf"), "!!str");
    assert_eq!(value_tag(b"key: Infinity"), "!!str");
    assert_eq!(value_tag(b"key: .inf"), "!!float");
    assert_eq!(value_tag(b"key: +.inf"), "!!float");
    assert_eq!(value_tag(b"key: .nan"), "!!float");
    // Float overflow to infinity is not a core-schema float
    assert_eq!(value_tag(b"key: 1e999"), "!!str");
    assert_eq!(value_tag(b"key: .5"), "!!float");
}

/// `test_tag_string`/`_int`/`_bool`/`_null`/`_float`/`_core_schema_resolution`
/// above all use untagged plain scalars, so none of them exercise the
/// `explicit_tag()` branch inside `tag()` - only its plain-scalar
/// fallback. An explicit core-schema tag forces that resolution
/// regardless of the content's own shape or quoting; a non-core-schema
/// tag does not, and falls through to the same plain-scalar inference
/// instead (#224).
#[test]
fn test_tag_explicit_core_schema_tag_forces_resolution() {
    assert_eq!(value_tag(b"key: !!str 1"), "!!str");
    assert_eq!(value_tag(b"key: !!int \"5\""), "!!int");
    // A custom tag doesn't change tag(); "v" is plain, so it still infers
    // !!str from resolve_plain.
    assert_eq!(value_tag(b"key: !custom v"), "!!str");
}

/// [`YamlCursor::explicit_tag`] and its `explicit_tag_at` core across
/// every shape that decides whether the alias branch is taken (#1448).
///
/// `explicit_tag_at` returns the tag at the node's own `bp_pos` unless
/// the value handed to it is an `Alias`, in which case it dereferences
/// to the anchor's tag (#903). The cases below pin both arms, plus the
/// two shapes where the answer is *not* derivable from `bp_pos` alone --
/// a sequence-item wrapper around an alias, and an alias to a tagged
/// anchor. A narrowing of that logic to a direct `index.aliases` lookup
/// keyed on `bp_pos` would answer `None` for the wrapper case, a silent
/// tag loss; the final assertion is what catches it.
#[test]
fn test_explicit_tag_alias_and_wrapper_paths_1448() {
    fn tag_of_first_value(yaml: &[u8]) -> Option<String> {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                return field.value_cursor().explicit_tag().map(String::from);
            }
        }
        panic!("no first field in {:?}", core::str::from_utf8(yaml));
    }
    fn tag_of_field(yaml: &[u8], want: &str) -> Option<String> {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            for field in fields {
                if matches!(field.key().as_str(), Some(k) if k == want) {
                    return field.value_cursor().explicit_tag().map(String::from);
                }
            }
        }
        panic!("no field {want:?} in {:?}", core::str::from_utf8(yaml));
    }

    // No alias anywhere: the tag comes straight from this node.
    assert_eq!(
        tag_of_first_value(b"a: !!str 1\n").as_deref(),
        Some("!!str")
    );
    assert_eq!(tag_of_first_value(b"a: 1\n"), None);

    // A container's `value()` returns Mapping/Sequence before it can reach
    // its `*` arm, so it is never an `Alias` -- even here, where an alias
    // does exist elsewhere in the document.
    let tagged_containers = b"a: &z 1\nm: !!map\n  k: *z\ns: !!seq\n  - *z\n";
    assert_eq!(
        tag_of_field(tagged_containers, "m").as_deref(),
        Some("!!map")
    );
    assert_eq!(
        tag_of_field(tagged_containers, "s").as_deref(),
        Some("!!seq")
    );

    // An alias node carries no tag of its own, so #903's transparency
    // must dereference to the anchor's tag.
    assert_eq!(
        tag_of_field(b"a: &x !!str 1\nb: *x\n", "b").as_deref(),
        Some("!!str")
    );
    // ... and an alias to an untagged anchor still has no tag.
    assert_eq!(tag_of_field(b"a: &x 1\nb: *x\n", "b"), None);

    // A sequence-item *wrapper* around an alias. The wrapper is not a
    // container and holds no tag at its own `bp_pos`, so the answer can
    // only come from letting `value()` recurse into the child and
    // dereference. This is the case the tempting narrowing to a direct
    // `index.aliases`/`get_tag` lookup keyed on `bp_pos` would silently
    // answer `None` for -- see this method's own doc comment.
    let wrapped = b"a: &x !!str 1\nitems:\n  - *x\n";
    let index = YamlIndex::build(wrapped).unwrap();
    let root = index.root(wrapped);
    let mut wrapper_tag = None;
    if let YamlValue::Mapping(fields) = first_doc(root) {
        for field in fields {
            if matches!(field.key().as_str(), Some(k) if k == "items") {
                let seq = field.value_cursor();
                let item = seq.first_child().expect("sequence has an item");
                wrapper_tag = item.explicit_tag().map(String::from);
            }
        }
    }
    assert_eq!(wrapper_tag.as_deref(), Some("!!str"));
}

/// `is_falsy` (the `DocumentCursor` trait method backing `select`,
/// `if/then/else`, and `//`) must honor an explicit tag's resolution, not
/// the scalar's own quoting - a quoted non-empty string is ordinarily
/// truthy, but `!!bool "false"` and `!!null "~"` are both falsy because
/// the tag forces that resolution (#224).
#[test]
fn test_is_falsy_uses_the_resolved_tagged_value() {
    for (name, yaml, expect_falsy) in [
        (
            "tagged bool false, quoted",
            &b"a: !!bool \"false\"\n"[..],
            true,
        ),
        ("tagged null, quoted", &b"a: !!null \"~\"\n"[..], true),
        (
            "tagged bool true, quoted",
            &b"a: !!bool \"true\"\n"[..],
            false,
        ),
        // Sanity check: the same quoted content, untagged, is truthy -
        // the behavior the tagged cases above must diverge from.
        ("untagged quoted false", &b"a: \"false\"\n"[..], false),
    ] {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.is_falsy(), expect_falsy, "{name}");
                continue;
            }
        }
        panic!("Could not find value for {name}");
    }
}

/// Returns `to_json` for a document (exercises the buffer transcoder).
/// The root wraps documents in an implicit sequence, hence `[...]`.
#[track_caller]
fn doc_json(yaml: &[u8]) -> String {
    let index = YamlIndex::build(yaml).unwrap();
    index.root(yaml).to_json()
}

#[test]
fn test_to_json_core_schema_resolution() {
    assert_eq!(doc_json(b"a: Null\n"), r#"[{"a":null}]"#);
    assert_eq!(doc_json(b"a: NULL\n"), r#"[{"a":null}]"#);
    assert_eq!(doc_json(b"a: NuLl\n"), r#"[{"a":"NuLl"}]"#);
    assert_eq!(doc_json(b"a: 0x2A\n"), r#"[{"a":42}]"#);
    assert_eq!(doc_json(b"a: 0o52\n"), r#"[{"a":42}]"#);
    assert_eq!(doc_json(b"a: nan\n"), r#"[{"a":"nan"}]"#);
    assert_eq!(doc_json(b"a: Infinity\n"), r#"[{"a":"Infinity"}]"#);
    // JSON cannot represent the .inf/.nan family
    assert_eq!(doc_json(b"a: .inf\n"), r#"[{"a":null}]"#);
    assert_eq!(doc_json(b"a: +.5\n"), r#"[{"a":0.5}]"#);
    assert_eq!(doc_json(b"a: 1_000\n"), r#"[{"a":"1_000"}]"#);
    assert_eq!(doc_json(b"a: 1e999\n"), r#"[{"a":"1e999"}]"#);
}

#[test]
fn test_to_json_block_scalars_stay_strings() {
    // Block scalars are always !!str; their content must never be
    // type-resolved (yq-verified behavior)
    assert_eq!(doc_json(b"a: |-\n  42\n"), r#"[{"a":"42"}]"#);
    assert_eq!(doc_json(b"a: |-\n  true\n"), r#"[{"a":"true"}]"#);
    assert_eq!(doc_json(b"a: |-\n  null\n"), r#"[{"a":"null"}]"#);
    assert_eq!(doc_json(b"a: >-\n  42\n"), r#"[{"a":"42"}]"#);
}

/// A tag that isn't one of the 5 core-schema tags (`!custom`) makes
/// `resolve_tagged` return `None`, so both JSON emitters must fall
/// through to ordinary scalar transcoding rather than resolving -
/// exercised on both the buffered (`to_json`/`write_json_to`) and
/// streaming (`stream_json`/`stream_json_value`) paths (#224).
#[test]
fn test_custom_tag_falls_through_to_plain_transcoding() {
    let yaml = b"a: !custom hello\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.to_json(), "\"hello\"");
            let mut streamed = String::new();
            cursor
                .stream_json(&mut streamed, IndentSpec::COMPACT, false)
                .expect("streams");
            assert_eq!(streamed, "\"hello\"");
            return;
        }
    }
    panic!("Could not find value");
}

/// #993: the buffered (`to_json`/`write_resolved_scalar_as_json`) and
/// streaming (`stream_json`/`stream_resolved_scalar_as_json`) JSON
/// emitters must agree on a float literal's trailing zero, same as the
/// custom-tag lockstep check above. An earlier version of this fix
/// updated only the streaming twin, leaving the buffered one -- reached
/// by the public `YamlCursor::to_json()`/`to_json_document()` API and
/// `tests/yaml_test_suite.rs`'s conformance harness, though not by the
/// `succinctly yq` CLI itself -- silently diverging on exactly this
/// input.
#[test]
fn test_float_trailing_zero_lockstep_between_emitters_993() {
    let yaml = b"a: 1.50\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    assert_eq!(root.to_json_document(), r#"{"a":1.50}"#);
    let mut streamed = String::new();
    root.stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
        .expect("streams");
    assert_eq!(streamed, r#"{"a":1.50}"#);
}

#[test]
fn test_tag_seq() {
    let yaml = b"key:\n  - a\n  - b";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Navigate: root -> doc item -> mapping -> value (which is a sequence)
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.tag(), "!!seq");
            return;
        }
    }
    panic!("Could not find sequence");
}

#[test]
fn test_tag_map() {
    let yaml = b"outer:\n  inner: value";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Navigate: root -> doc item -> outer mapping -> value (which is inner mapping)
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.tag(), "!!map");
            return;
        }
    }
    panic!("Could not find nested mapping");
}

#[test]
fn test_kind_scalar() {
    let yaml = b"key: value";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.kind(), "scalar");
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_kind_seq() {
    let yaml = b"key:\n  - a\n  - b";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Navigate: root -> doc item -> mapping -> value (which is a sequence)
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.kind(), "seq");
            return;
        }
    }
    panic!("Could not find sequence");
}

#[test]
fn test_kind_map() {
    let yaml = b"outer:\n  inner: value";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Navigate: root -> doc item -> outer mapping -> value (which is inner mapping)
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.kind(), "map");
            return;
        }
    }
    panic!("Could not find nested mapping");
}

#[test]
fn test_no_anchor() {
    let yaml = b"key: value";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            // No anchor, should return None
            assert_eq!(cursor.anchor(), None);
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_anchor_on_anchored_value() {
    let yaml = b"default: &myanchor value";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            // Anchored value should return the anchor name
            assert_eq!(cursor.anchor(), Some("myanchor"));
            // Not an alias
            assert!(!cursor.is_alias());
            assert_eq!(cursor.alias(), None);
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_alias_returns_anchor_name() {
    let yaml = b"default: &myanchor value\nref: *myanchor";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(mut fields) = first_doc(root) {
        // Skip first field (default), get second field (ref)
        fields.next();
        if let Some(field) = fields.next() {
            let cursor = field.value_cursor();
            // Alias should return the referenced anchor name
            assert!(cursor.is_alias());
            assert_eq!(cursor.alias(), Some("myanchor"));
            // Alias does not have its own anchor (no &name on the alias itself)
            assert_eq!(cursor.anchor(), None);
            return;
        }
    }
    panic!("Could not find alias");
}

#[test]
fn test_kind_alias() {
    let yaml = b"default: &myanchor value\nref: *myanchor";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(mut fields) = first_doc(root) {
        // Skip first field (default), get second field (ref)
        fields.next();
        if let Some(field) = fields.next() {
            let cursor = field.value_cursor();
            // yq returns "alias" for alias nodes
            assert_eq!(cursor.kind(), "alias");
            return;
        }
    }
    panic!("Could not find alias");
}

#[test]
fn test_alias_on_non_alias() {
    let yaml = b"key: value";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            // Not an alias
            assert!(!cursor.is_alias());
            assert_eq!(cursor.alias(), None);
            return;
        }
    }
    panic!("Could not find value");
}

#[test]
fn test_alias_to_sequence() {
    let yaml = b"items: &list\n  - a\n  - b\nref: *list";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(mut fields) = first_doc(root) {
        // First field: items (anchored sequence)
        if let Some(field) = fields.next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.anchor(), Some("list"));
            assert_eq!(cursor.kind(), "seq");
        }
        // Second field: ref (alias to sequence)
        if let Some(field) = fields.next() {
            let cursor = field.value_cursor();
            assert!(cursor.is_alias());
            assert_eq!(cursor.alias(), Some("list"));
            assert_eq!(cursor.kind(), "alias");
            return;
        }
    }
    panic!("Could not find alias");
}

#[test]
fn test_alias_to_mapping() {
    let yaml = b"defaults: &defaults\n  host: localhost\nproduction: *defaults";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(mut fields) = first_doc(root) {
        // First field: defaults (anchored mapping)
        if let Some(field) = fields.next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.anchor(), Some("defaults"));
            assert_eq!(cursor.kind(), "map");
        }
        // Second field: production (alias to mapping)
        if let Some(field) = fields.next() {
            let cursor = field.value_cursor();
            assert!(cursor.is_alias());
            assert_eq!(cursor.alias(), Some("defaults"));
            assert_eq!(cursor.kind(), "alias");
            return;
        }
    }
    panic!("Could not find alias");
}

// =========================================================================
// Line and Column Tests
// =========================================================================

#[test]
fn test_line_basic() {
    let yaml = b"name: Alice\nage: 30";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Root mapping is on line 1
    assert_eq!(root.line(), 1);
}

#[test]
fn test_line_multiline() {
    let yaml = b"first: one\nsecond: two\nthird: three";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(mut fields) = first_doc(root) {
        // First field value: line 1
        if let Some(field) = fields.next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.line(), 1);
        }
        // Second field value: line 2
        if let Some(field) = fields.next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.line(), 2);
        }
        // Third field value: line 3
        if let Some(field) = fields.next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.line(), 3);
        }
    }
}

#[test]
fn test_column_basic() {
    let yaml = b"name: Alice";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Root mapping starts at column 1
    assert_eq!(root.column(), 1);

    if let YamlValue::Mapping(mut fields) = first_doc(root) {
        if let Some(field) = fields.next() {
            // The value "Alice" starts at column 7 (after "name: ")
            let cursor = field.value_cursor();
            assert_eq!(cursor.column(), 7);
        }
    }
}

#[test]
fn test_column_sequence() {
    let yaml = b"- first\n- second";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(elements) = first_doc(root) {
        // The cursor for a sequence element points to the element start position
        // which is where the "-" indicator is, at column 1
        let mut cursor = elements.element_cursor.unwrap();
        assert_eq!(cursor.column(), 1);
        assert_eq!(cursor.line(), 1);

        // Second element is on line 2, also at column 1 (the "-" position)
        cursor = cursor.next_sibling().unwrap();
        assert_eq!(cursor.column(), 1);
        assert_eq!(cursor.line(), 2);
    }
}

#[test]
fn test_line_and_column_nested() {
    let yaml = b"outer:\n  inner: value";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(mut fields) = first_doc(root) {
        if let Some(outer_field) = fields.next() {
            // outer's value (a mapping) is on line 2, column 3
            let outer_cursor = outer_field.value_cursor();
            assert_eq!(outer_cursor.line(), 2);
            assert_eq!(outer_cursor.column(), 3);

            if let YamlValue::Mapping(mut inner_fields) = outer_field.value() {
                if let Some(inner_field) = inner_fields.next() {
                    // inner's value "value" is on line 2, column 10
                    let inner_cursor = inner_field.value_cursor();
                    assert_eq!(inner_cursor.line(), 2);
                    assert_eq!(inner_cursor.column(), 10);
                }
            }
        }
    }
}

#[test]
fn test_line_flow_collection() {
    let yaml = b"items: [a, b, c]";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(mut fields) = first_doc(root) {
        if let Some(field) = fields.next() {
            // Flow collection starts at column 8
            let cursor = field.value_cursor();
            assert_eq!(cursor.line(), 1);
            assert_eq!(cursor.column(), 8);
        }
    }
}

#[test]
fn test_line_block_scalar() {
    let yaml = b"text: |\n  line one\n  line two";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Mapping(mut fields) = first_doc(root) {
        if let Some(field) = fields.next() {
            // Block scalar indicator is at column 7
            let cursor = field.value_cursor();
            assert_eq!(cursor.line(), 1);
            assert_eq!(cursor.column(), 7);
        }
    }
}

// ========================================================================
// Private scanners that need a cursor (#324)
//
// `is_in_flow_context` is private, so these tests pin its CR-aware line
// walks directly. (`find_plain_scalar_end` and
// `compute_base_indent_and_root_flag` were tested here too until #5951,
// when `bp_to_text_end` having replaced them left them dead.)
//
// The line-break predicates it builds on moved to `super::line_break` in
// #341 and are tested there.
// ========================================================================

/// Build an index and hand back the root cursor, for the private scanners
/// below that need a `YamlCursor` but not a particular node.
fn cursor_over(yaml: &[u8]) -> (YamlIndex<Vec<u64>>, &[u8]) {
    (YamlIndex::build(yaml).expect("parses"), yaml)
}

#[test]
fn is_in_flow_context_rewinds_to_a_line_start_past_4kb() {
    // Past 4 KB into the document the scan no longer starts at byte 0: it
    // rewinds ~4 KB and then back to the enclosing line start, so it never
    // begins mid-line. That rewind is its own line-start walk, and a lone
    // CR hides the boundary from an LF-only one.
    //
    // The scan window is deliberately bounded, so the opener has to sit
    // *inside* the last 4 KB for the answer to be `true` — this pads before
    // the opener, not after it.
    for (nl, form) in [("\n", "LF"), ("\r\n", "CRLF"), ("\r", "CR")] {
        let mut yaml = String::new();
        for i in 0..400 {
            yaml.push_str(&alloc::format!("pad{i}: value{nl}"));
        }
        let opener = yaml.len();
        yaml.push_str(&alloc::format!("opener: [1,{nl}  last]{nl}"));
        let bytes = yaml.as_bytes();
        assert!(
            opener > 4096,
            "{form}: opener must sit past the 4 KB rewind"
        );

        let index = YamlIndex::build(bytes).expect("parses");
        let root = index.root(bytes);
        let inside = yaml.rfind("last").expect("holds `last`");
        assert!(
            root.is_in_flow_context(inside),
            "{form}: `last` is inside the flow sequence opened on the line before"
        );
        assert!(
            !root.is_in_flow_context(opener),
            "{form}: the opener line's own start is not yet inside the flow"
        );
    }
}

#[test]
fn is_in_flow_context_sees_an_opener_on_an_earlier_line() {
    // The scan walks back over line starts; with an LF-only walk a lone CR
    // hides the line boundary and the answer flips.
    for yaml in [
        b"a: [1,\n  2]\n".as_slice(),
        b"a: [1,\r\n  2]\r\n".as_slice(),
        b"a: [1,\r  2]\r",
    ] {
        let (index, text) = cursor_over(yaml);
        let root = index.root(text);
        let inside = text.iter().position(|&b| b == b'2').expect("holds `2`");
        assert!(
            root.is_in_flow_context(inside),
            "input {:?}",
            String::from_utf8_lossy(yaml)
        );
        assert!(!root.is_in_flow_context(0), "column 0 is outside any flow");
    }
}

// ========================================================================
// Sequence-entry indicator (`- `) classification — #332
// ========================================================================

/// Cursor at the first document. The root is always the implicit document
/// sequence, so this is the node a `yq` filter of `.` actually sees.
#[track_caller]
fn first_doc_cursor<'a, W: AsRef<[u64]>>(
    index: &'a YamlIndex<W>,
    yaml: &'a [u8],
) -> YamlCursor<'a, W> {
    let YamlValue::Sequence(docs) = index.root(yaml).value() else {
        panic!("root is always the document sequence");
    };
    let (cursor, _rest) = docs.uncons_cursor().expect("one document");
    cursor
}

/// JSON for the first document, asserting the buffered (`to_json`) and streaming
/// (`stream_json`, what `yq -o json -I0` takes) emitters agree.
#[track_caller]
fn first_doc_json(yaml: &[u8]) -> String {
    let index = YamlIndex::build(yaml).expect("builds");
    let cursor = first_doc_cursor(&index, yaml);

    let buffered = cursor.to_json();
    let mut streamed = String::new();
    cursor
        .stream_json(&mut streamed, IndentSpec::COMPACT, false)
        .expect("streams");
    let what = String::from_utf8_lossy(yaml);
    assert_eq!(
        buffered, streamed,
        "buffered and streaming JSON differ for {what}"
    );
    buffered
}

/// A plain scalar beginning `- ` is only reachable where no block sequence can
/// start: inside a flow collection, and as a same-line block mapping value. The
/// input is invalid YAML (the strict validator rejects it) but the loader is
/// lenient, and preserving the text beats silently dropping it (#332).
#[test]
fn test_dash_space_plain_scalar_content_is_preserved() {
    // Flow sequence — the shapes from the issue report
    assert_eq!(first_doc_json(b"[- x]\n"), r#"["- x"]"#);
    assert_eq!(first_doc_json(b"[- x, 1]\n"), r#"["- x",1]"#);
    assert_eq!(first_doc_json(b"[a, - b]\n"), r#"["a","- b"]"#);
    // Flow mapping value, and a flow sequence nested in a flow mapping
    assert_eq!(first_doc_json(b"{a: - x}\n"), r#"{"a":"- x"}"#);
    assert_eq!(first_doc_json(b"{a: [- x]}\n"), r#"{"a":["- x"]}"#);
    // Multi-line flow collection: the `-` is followed by a newline, so a
    // line-local text scan would misread this as a block sequence item
    assert_eq!(first_doc_json(b"[\n  - x\n]\n"), r#"["- x"]"#);
    // `- ` with nothing after it inside flow: trailing space is trimmed, so the
    // extent is the dash alone
    assert_eq!(first_doc_json(b"[- ]\n"), r#"["-"]"#);
    // Same-line block mapping value is NOT this rule's business any more: #325
    // made the library loader (`YamlIndex::build`) emit a real block sequence
    // there (yq mode refuses it since #6355). Pinned in
    // `test_inline_seq_as_mapping_value_*` below.
    assert_eq!(first_doc_json(b"key: - a\n"), r#"{"key":["a"]}"#);
}

/// A `- ` on a plain scalar's *continuation* line (as opposed to its first
/// line, covered above) is ordinary content at any indent greater than the
/// enclosing block's own indent, matching `yq`. The corpus's only case for
/// this shape, AB8U, uses continuation indent exactly 1 - the parser used to
/// treat that as the *only* valid indent and wrongly cut the scalar short
/// (reparsing the `- ` line as a nested sequence) at indent 2 and deeper,
/// which AB8U can never catch (#484, corpus-latent like #382 and #409).
#[test]
fn test_dash_continuation_at_any_indent_folds_into_plain_scalar() {
    // AB8U itself (continuation indent 1) must stay passing.
    assert_eq!(
        first_doc_json(b"- single multiline\n - sequence entry\n"),
        r#"["single multiline - sequence entry"]"#
    );
    // The bug's exact repro (indent 2), and deeper indents - none of these
    // should stop the fold.
    assert_eq!(first_doc_json(b"- x\n  - y\n"), r#"["x - y"]"#);
    assert_eq!(first_doc_json(b"- x\n   - y\n"), r#"["x - y"]"#);
    assert_eq!(first_doc_json(b"- x\n    - y\n"), r#"["x - y"]"#);
    assert_eq!(first_doc_json(b"- x\n     - y\n"), r#"["x - y"]"#);
    // Same shape as a mapping value.
    assert_eq!(
        first_doc_json(b"b:\n  - x\n    - y\n"),
        r#"{"b":["x - y"]}"#
    );
    // Regression guard: a genuinely nested sequence is unaffected, since it's
    // recognized immediately after an item's own `-`, not via continuation
    // folding.
    assert_eq!(first_doc_json(b"- - y\n"), r#"[["y"]]"#);
    assert_eq!(first_doc_json(b"- x\n- - y\n"), r#"["x",["y"]]"#);
}

/// A same-line block mapping value that is a bare sequence-entry indicator, with
/// no content after it. The parser records an extent covering the `-` alone
/// (trailing spaces are trimmed), so this decodes as the string `"-"` — where
/// before #332 it was `null`, the same silent loss as `a: - x`.
///
/// Pinned apart from the `- x` shapes because it is the one #325 flipped for
/// the library loader (`YamlIndex::build`): once the library loader emits a
/// real sequence for a same-line `- ` value, this becomes the empty item
/// `{"a":[null]}`. `yq` and `succinctly yq` (`yq_mode`, #6355) reject the
/// input (`block sequence entries are not allowed in this context`).
#[test]
fn test_bare_dash_as_same_line_mapping_value_is_an_empty_item() {
    // Renamed and re-pinned by #325. #332 made these read back as the string
    // "-" so the byte would not be lost; #325 makes the same-line mapping value
    // a real block sequence, so the `-` is an *indicator* with an empty item
    // after it, not content. Nothing is dropped either way — the dash was never
    // a scalar to begin with (YAML 1.2 `ns-plain-first`) — and this now agrees
    // with `a: - x` on the line above it instead of splitting on whether the
    // item happens to be empty.
    assert_eq!(first_doc_json(b"a: - \n"), r#"{"a":[null]}"#);
    assert_eq!(first_doc_json(b"a: -\n"), r#"{"a":[null]}"#);
    assert_eq!(first_doc_json(b"a: -  \n"), r#"{"a":[null]}"#);
    assert_eq!(first_doc_json(b"a: -\t\n"), r#"{"a":[null]}"#);
    // The same `- ` on the *next* line is a real block sequence whose one item is
    // empty: a childless wrapper, which stays null. That is the discriminator's
    // other side, and it is why the parser must never record an end for a wrapper.
    assert_eq!(first_doc_json(b"a:\n  - \n"), r#"{"a":[null]}"#);
}

/// A `-` *not* followed by whitespace is an ordinary plain scalar in flow
/// context and must keep decoding as one.
#[test]
fn test_dash_without_whitespace_stays_a_plain_scalar() {
    assert_eq!(first_doc_json(b"[-]\n"), r#"["-"]"#);
    assert_eq!(first_doc_json(b"{a: -}\n"), r#"{"a":"-"}"#);
    assert_eq!(first_doc_json(b"[-1, -2]\n"), "[-1,-2]");
    assert_eq!(first_doc_json(b"[-a]\n"), r#"["-a"]"#);
}

/// The other shape that reaches the childless `- ` branch: a genuine empty
/// block sequence item, for which the parser records no end position. These
/// must stay null — this is what the end-position discriminator protects.
#[test]
fn test_empty_block_sequence_items_are_null() {
    assert_eq!(first_doc_json(b"-\n"), "[null]");
    assert_eq!(first_doc_json(b"- \n"), "[null]");
    assert_eq!(first_doc_json(b"- # comment\n"), "[null]");
    assert_eq!(first_doc_json(b"a:\n  -\n  - y\n"), r#"{"a":[null,"y"]}"#);
    // An anchor before an inline `- ` used to leave the wrapper with neither a
    // child nor an end, so it reached this branch and read as null. #328 made
    // it a real nested sequence, so it now short-circuits at `is_container()`
    // long before the discriminator — kept as a pin that the two fixes compose.
    assert_eq!(first_doc_json(b"- &a - x\n"), r#"[["x"]]"#);
}

/// The empty-key arms of `parse_explicit_flow_mapping_entry`. #332 split what was
/// one shared `set_bp_text_end(key_end)` into a call per arm so the nested-container
/// arms could opt out; these two keep recording an end equal to the key's own start,
/// which decodes as the empty key `""`.
#[test]
fn test_explicit_flow_key_with_no_key_is_empty() {
    // `?` then the value indicator — the `Some(b':')` arm
    assert_eq!(first_doc_json(b"[? : v]\n"), r#"[{"":"v"}]"#);
    // `?` then a terminator — the `Some(b',' | b']' | b'}')` arm
    assert_eq!(first_doc_json(b"[? , a]\n"), r#"[{"":null},"a"]"#);
    assert_eq!(first_doc_json(b"[? ]\n"), r#"[{"":null}]"#);
}

/// Ordinary block sequence items still unwrap to their content — the hot path
/// the discriminator must not disturb.
#[test]
fn test_block_sequence_items_still_unwrap_to_their_content() {
    assert_eq!(first_doc_json(b"- x\n"), r#"["x"]"#);
    assert_eq!(first_doc_json(b"- x\n- y\n"), r#"["x","y"]"#);
    assert_eq!(first_doc_json(b"- - x\n"), r#"[["x"]]"#);
    assert_eq!(first_doc_json(b"- k: v\n"), r#"[{"k":"v"}]"#);
    assert_eq!(first_doc_json(b"-\n  a: b\n"), r#"[{"a":"b"}]"#);
    assert_eq!(first_doc_json(b"-\tx\n"), r#"["x"]"#);
}

/// `YamlElements` has three accessors and they used to open-code the `- ` test
/// three different ways, with three different acceptance sets. They now all
/// route through `value()`; this asserts they *agree*, so re-divergence fails a
/// test instead of shipping (#332, and the same class of bug as #106).
#[test]
fn test_sequence_element_accessors_agree() {
    let inputs: &[&[u8]] = &[
        b"[- x, 1, - y]\n",
        b"[-, -1, - ]\n",
        b"- x\n- y\n- - z\n",
        b"-\n- y\n",
        b"- # c\n- y\n",
        b"a:\n  -\n  - y\n  - k: v\n",
        b"[\n  - x,\n  y\n]\n",
        b"- &a x\n- *a\n",
        // A quoted string element: hits `write_yaml_value_as_json`'s
        // direct-transcode-succeeds fast path for a quoted *value*
        // (#224).
        b"- \"q\"\n- y\n",
        // A mapping element with a quoted key: same fast path, for a
        // quoted *key* this time.
        b"- \"k\": v\n",
        // A mapping element whose key is an alias (not a `YamlValue::String`):
        // the non-string-key fallback branch (resolves via `key_string()`).
        b"- &a x\n- *a: v\n",
        // A nested sequence with 2+ items as a top-level element: hits
        // the comma-insertion branch for the second+ item of a *nested*
        // sequence.
        b"- - a\n  - b\n- y\n",
    ];
    for yaml in inputs {
        let index = YamlIndex::build(yaml).expect("builds");
        let doc = first_doc_cursor(&index, yaml);
        // Only sequence documents have elements to compare.
        let YamlValue::Sequence(elements) = doc.value() else {
            continue;
        };

        let mut via_uncons = Vec::new();
        let mut rest = elements;
        while let Some((value, next)) = rest.uncons() {
            via_uncons.push(write_yaml_value_as_json_string(value));
            rest = next;
        }

        let mut via_uncons_cursor = Vec::new();
        let mut rest = elements;
        while let Some((cursor, next)) = rest.uncons_cursor() {
            via_uncons_cursor.push(cursor.to_json());
            rest = next;
        }

        let via_get: Vec<String> = (0..via_uncons.len())
            .map(|i| {
                write_yaml_value_as_json_string(elements.get(i).expect("element index in range"))
            })
            .collect();

        let what = String::from_utf8_lossy(yaml);
        assert_eq!(
            via_uncons, via_uncons_cursor,
            "uncons vs uncons_cursor: {what}"
        );
        assert_eq!(via_uncons, via_get, "uncons vs get: {what}");
        assert!(
            elements.get(via_uncons.len()).is_none(),
            "get past the end returned a value for {what}"
        );
    }
}

/// A plain scalar that begins `- ` cannot be re-emitted bare: written under a
/// `- ` item marker it would read back as a nested sequence. Before #332 no
/// unquoted scalar could start that way, so this is a new obligation. The
/// `Unquoted` branch's `starts_seq_entry` check is unconditional (not
/// gated on "currently a block sequence item"), so it still quotes here
/// even though these three sources are flow-style and — since #707 fixed
/// flow-style preservation — now correctly stay flow on output instead of
/// being forced to block. There is no block-style source spelling that
/// parses to this same `Unquoted` value: `- - x` parses as a nested
/// sequence, not a scalar, so the block-sequence-item collision this
/// guards against is presently only reachable via flow-style sources.
#[test]
fn test_dash_space_plain_scalar_is_quoted_in_yaml_output() {
    for (yaml, expected) in [
        (&b"[- x]\n"[..], "[\"- x\"]"),
        (&b"{a: - x}\n"[..], "{a: \"- x\"}"),
        (&b"[- x, 1]\n"[..], "[\"- x\", 1]"),
    ] {
        let index = YamlIndex::build(yaml).expect("builds");
        let root = index.root(yaml);
        let mut out = String::new();
        root.stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .expect("streams");
        let what = String::from_utf8_lossy(yaml);
        assert_eq!(out, expected, "for {what}");

        // And the emitted YAML must read back as the same value.
        let round_tripped = first_doc_json(out.as_bytes());
        assert_eq!(
            round_tripped,
            first_doc_json(yaml),
            "round-trip changed {what}"
        );
    }
}

/// Flow-style sibling of `tests/yq_cli_tests.rs`'s
/// `test_yaml_default_output_preserves_the_literal_tag`, which only
/// covers the block-style key case (`!!str key: value`). A flow
/// mapping's key has its own, separate
/// `field.key_cursor().explicit_tag()` check in `stream_yaml_value`'s
/// `indent_spaces == 0` arm - reached only by flow-style output, which
/// the CLI's default YAML output never produces (`-I0` is remapped to
/// `-I2` for YAML, matching real `yq`), so this calls `stream_yaml`
/// directly instead of going through the CLI (#224).
#[test]
fn test_stream_yaml_flow_mapping_preserves_tagged_key() {
    let yaml = b"a: {!!str k: v}\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            let mut out = String::new();
            cursor
                .stream_yaml(&mut out, IndentSpec::COMPACT, false)
                .expect("streams");
            assert_eq!(out, "{!!str k: v}");
            return;
        }
    }
    panic!("Could not find value");
}

/// #4950: a YAML key over 128 bytes streams as `? key` with the `:` on a line of its own, in
/// the spelling it was written in; the anchor of a container value stays on the `:` line and
/// the first entry starts below it. Streaming the mapping directly (not through the CLI)
/// keeps the writer's coverage in-process.
#[test]
fn test_stream_yaml_long_key_is_an_explicit_key_4950() {
    let long = "k".repeat(140);
    let cases = [
        (
            format!("m:\n  {long}: 1\n  b: 2\n"),
            format!("? {long}\n: 1\nb: 2"),
        ),
        (
            format!("m:\n  \"{long}\": 1\n"),
            format!("? \"{long}\"\n: 1"),
        ),
        (format!("m:\n  '{long}': 1\n"), format!("? '{long}'\n: 1")),
        (
            format!("m:\n  {long}:\n    a: 1\n"),
            format!("? {long}\n: a: 1"),
        ),
        (
            format!("m:\n  {long}: &x\n    a: 1\n"),
            format!("? {long}\n: &x\n  a: 1"),
        ),
        (
            format!("m:\n  {}: 1\n", "k".repeat(128)),
            format!("{}: 1", "k".repeat(128)),
        ),
    ];
    for (yaml, expected) in cases {
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("{yaml:?}: not a mapping");
        };
        let field = fields.into_iter().next().expect("one field");
        let mut out = String::new();
        field
            .value_cursor()
            .stream_yaml(
                &mut out,
                IndentSpec {
                    width: 2,
                    unit: ' ',
                },
                false,
            )
            .expect("streams");
        assert_eq!(out, expected, "{yaml:?}");
    }
}

/// #8797: under a tab indent unit (`--tab`), an explicit key's block collection value — and a
/// block collection key itself — starts on the next line at `child_indent` instead of writing
/// `:- x` / `:x: 1` glued to the colon (or `? - a` misaligned with `\t- b`).
#[test]
fn test_stream_yaml_explicit_key_block_collection_with_tab_indent_8797() {
    let long = "k".repeat(140);
    let cases = [
        (
            format!("m:\n  {long}:\n    - x\n    - y\n"),
            IndentSpec {
                width: 1,
                unit: '\t',
            },
            format!("? {long}\n:\n\t- x\n\t- y"),
        ),
        (
            format!("m:\n  {long}:\n    a: 1\n    b: 2\n"),
            IndentSpec {
                width: 1,
                unit: '\t',
            },
            format!("? {long}\n:\n\ta: 1\n\tb: 2"),
        ),
        (
            format!("m:\n  {long}:\n    - x\n    - y\n"),
            IndentSpec {
                width: 2,
                unit: '\t',
            },
            format!("? {long}\n:\n\t\t- x\n\t\t- y"),
        ),
        (
            "m:\n  ? - a\n    - b\n  : - 1\n    - 2\n".to_string(),
            IndentSpec {
                width: 1,
                unit: '\t',
            },
            "?\n\t- a\n\t- b\n:\n\t- 1\n\t- 2".to_string(),
        ),
        (
            "m:\n  ? - a\n    - b\n  : - 1\n    - 2\n".to_string(),
            IndentSpec {
                width: 2,
                unit: '\t',
            },
            "?\n\t\t- a\n\t\t- b\n:\n\t\t- 1\n\t\t- 2".to_string(),
        ),
    ];
    for (yaml, indent, expected) in cases {
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("{yaml:?}: not a mapping");
        };
        let field = fields.into_iter().next().expect("one field");
        let mut out = String::new();
        field
            .value_cursor()
            .stream_yaml(&mut out, indent, false)
            .expect("streams");
        assert_eq!(out, expected, "{yaml:?} {indent:?}");
    }
}

/// Direct coverage for `DocumentCursor::stream_yaml`'s `YamlCursor`
/// delegation. Its only production caller (`GenericResult::stream_yaml`'s
/// `OneCursor`/`ManyCursor` arms, `eval_generic.rs`) switched to
/// `stream_yaml_as_document` for #793a (a navigated container keeps its
/// own trailing comment, unlike a navigated scalar) - this pins the
/// bare, no-own-comment contract directly (trait-qualified, same
/// pattern as `test_stream_yaml_flow_mapping_preserves_tagged_key`
/// above for the inherent method), since nothing else reaches it
/// anymore.
#[test]
fn test_document_cursor_stream_yaml_trait_delegation_drops_own_comment() {
    let yaml = b"a: [1, 2, 3] # trailing\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            let mut out = String::new();
            DocumentCursor::stream_yaml(&cursor, &mut out, IndentSpec::COMPACT, false)
                .expect("streams");
            assert_eq!(out, "[1, 2, 3]");
            return;
        }
    }
    panic!("Could not find value");
}

/// #2640: YAML declares it has no delimiter checks, and that claim is
/// only sound while every one of them is the `true`-returning default --
/// so this checks both halves. First the defaults, at every node of a
/// document that mixes block and flow collections, at that node's real
/// position and at the extremes, for every `expected` byte. Then that the
/// helpers which feed a check no longer resolve a position for it, counted
/// directly (`TEXT_POSITION_CALLS`) rather than inferred from a cache; a
/// control asserts a real `text_position()` does move the counter, so
/// "unchanged" cannot be vacuous. Each of the three guards was removed in
/// turn to confirm this fails.
#[test]
fn yaml_has_no_delimiter_checks_2640() {
    fn has_checks<C: DocumentCursor>(_: &C) -> bool {
        C::HAS_DELIMITER_CHECKS
    }
    fn calls() -> usize {
        TEXT_POSITION_CALLS.with(core::cell::Cell::get)
    }
    // Every node: the root, children, siblings, recursively.
    fn visit<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>, seen: &mut usize) {
        *seen += 1;
        let at = cursor.text_position().unwrap_or(0);
        for pos in [0, at, usize::MAX] {
            for expected in [None, Some(b','), Some(b':'), Some(b'}'), Some(b'x')] {
                assert!(
                    cursor.preceding_delimiter_ok(pos, expected),
                    "{pos} {expected:?}"
                );
            }
            assert!(cursor.trailing_element_gap_ok(pos, b']'), "{pos}");
            assert!(cursor.trailing_element_gap_ok(pos, b'}'), "{pos}");
            assert!(cursor.following_colon_ok(pos), "{pos}");
        }
        assert!(cursor.container_gap_ok(b']'));
        assert!(cursor.container_gap_ok(b'}'));
        let mut child = cursor.first_child();
        while let Some(c) = child {
            visit(c, seen);
            child = c.next_sibling();
        }
    }
    let rich = b"a: 1\nb: [1, 2, {c: d}]\ne:\n  - x\n  - y: z\n  - [p, q]\nf: {g: h, i: [j]}\n";
    let index = YamlIndex::build(rich).unwrap();
    let root = index.root(rich);
    assert!(!has_checks(&root), "YAML declares no delimiter checks");
    let mut seen = 0;
    visit(root, &mut seen);
    assert!(seen > 20, "the sweep reached {seen} nodes");

    // The array side: park nothing, just count.
    let yaml = b"- 1\n- 2\n- 3\n";
    let index = YamlIndex::build(yaml).unwrap();
    let YamlValue::Sequence(elements) = first_doc(index.root(yaml)) else {
        panic!("expected a sequence"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the fixture above is a block sequence (#2640)"
    };
    let (first, rest) = elements.uncons_cursor().expect("first");
    let (second, _) = rest.uncons_cursor().expect("second");
    let before = calls();
    assert!(first.element_gap_ok(true));
    assert!(second.element_gap_ok(false));
    assert!(crate::jq::document::trailing_element_gap_ok(&second, b']'));
    assert_eq!(
        calls(),
        before,
        "a delimiter check resolved a position it never reads"
    );
    let _ = second.text_position();
    assert_eq!(
        calls(),
        before + 1,
        "control: a real text_position is counted"
    );

    // The object arm: a member's value feeds `value_delimiter_ok` through
    // `delimiters_ok`, which falls back to the value cursor's
    // `text_position()` when the value carries no text start (YAML's never
    // does).
    let yaml = b"a: 1\nb: 2\nc: 3\n";
    let index = YamlIndex::build(yaml).unwrap();
    let YamlValue::Mapping(fields) = first_doc(index.root(yaml)) else {
        panic!("expected a mapping"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the fixture above is a block mapping (#2640)"
    };
    let (a, rest) = DocumentFields::uncons(&fields).expect("a");
    let (b, _) = DocumentFields::uncons(&rest).expect("b");
    let before = calls();
    assert!(a.delimiters_ok::<YamlFields<'_, Vec<u64>>>(true));
    assert!(b.delimiters_ok::<YamlFields<'_, Vec<u64>>>(false));
    assert_eq!(
        calls(),
        before,
        "a member's delimiter check resolved a position it never reads"
    );
    let _ = b.value_cursor.text_position();
    assert_eq!(
        calls(),
        before + 1,
        "control: a real text_position is counted"
    );
}

/// Direct coverage for the stripped `line_comment` getter (issue #710)
/// and its `DocumentCursor` trait delegation. Both lost their only
/// caller when the `line_comment` jq builtin switched to
/// `line_comment_checked`, which distinguishes "absent" from "invalid
/// UTF-8" where this getter collapses both to `None` (issue #797) -
/// pinned directly here since nothing in the CLI reaches either form
/// anymore.
#[test]
fn test_line_comment_getter_and_trait_delegation_direct() {
    let yaml = b"a: 1 # keep this\nb: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    if let YamlValue::Mapping(fields) = first_doc(root) {
        if let Some(field) = fields.into_iter().next() {
            let cursor = field.value_cursor();
            assert_eq!(cursor.line_comment(), Some("keep this"));
            assert_eq!(
                DocumentCursor::line_comment(&cursor),
                Some("keep this".to_string())
            );
            return;
        }
    }
    panic!("Could not find value");
}

/// Write a YAML value as JSON from a bare `YamlValue` with no cursor of its
/// own — e.g. one already extracted via `YamlElements::uncons`/`get`.
///
/// No production call site reaches this (#224, #5951): every real path
/// recurses via a cursor instead (`YamlElements::uncons_cursor` +
/// `YamlCursor::write_json_to`), since a node's own tag lives on its
/// `bp_pos`, which a bare `YamlValue` has already lost. It is the
/// value-only half of `test_sequence_element_accessors_agree`, which asserts
/// `uncons`/`get`/`uncons_cursor` all produce identical JSON (#332).
fn write_yaml_value_as_json<W: AsRef<[u64]>>(output: &mut String, value: YamlValue<'_, W>) {
    match value {
        YamlValue::Null => output.push_str("null"),
        YamlValue::String(s) => {
            // Direct transcoding optimization (avoids intermediate allocation for quoted strings)
            match write_yaml_string_to_json(output, &s) {
                Ok(true) => {} // Written directly as JSON string
                Ok(false) => {
                    if let Ok(str_val) = s.as_str() {
                        if s.is_unquoted() {
                            // Plain scalar - resolve per the core schema.
                            // `false`: this function takes a bare `YamlValue`
                            // with no `YamlIndex` to read #996's
                            // `canonicalize_numbers` flag from, and per this
                            // function's own doc comment has no production
                            // call site to matter for anyway (test-only).
                            write_yaml_scalar_as_json(
                                output,
                                s.resolve_plain_scalar(&str_val),
                                &str_val,
                                false,
                            );
                        } else {
                            // Block scalars are always strings
                            write_json_string(output, &str_val);
                        }
                    } else {
                        output.push_str("null");
                    }
                }
                Err(_) => output.push_str("null"),
            }
        }
        YamlValue::Mapping(fields) => {
            // #4983: a mapping renders through yq's rendering expansion, not the iteration one.
            let fields = fields.rendered_for_json();
            output.push('{');
            let mut first = true;
            for field in fields {
                if !first {
                    output.push(',');
                }
                first = false;

                // Write key - try direct transcoding first
                if let YamlValue::String(s) = field.key() {
                    match write_yaml_string_to_json(output, &s) {
                        Ok(true) => {} // Written directly
                        Ok(false) | Err(_) => {
                            // Fall back to original path
                            if let Ok(key_str) = s.as_str() {
                                write_json_string(output, &key_str);
                            } else {
                                output.push_str("\"\"");
                            }
                        }
                    }
                } else {
                    // Alias/complex key (#222): resolve alias-to-scalar,
                    // else "" — the entry is kept, never dropped
                    write_json_string(output, &field.key().key_string());
                }

                output.push(':');
                field.value_cursor().write_json_to(output);
            }
            output.push('}');
        }
        YamlValue::Sequence(elements) => {
            output.push('[');
            let mut first = true;
            let mut rest = elements;
            // `uncons_resolved_cursor`, not `uncons_cursor` (#835): see the
            // matching comment in `stream_json_value`'s `Sequence` arm -
            // `write_json_to` (called below) has the same unresolved
            // `explicit_tag()` dependency in its own String arm.
            while let Some((cursor, next)) = rest.uncons_resolved_cursor() {
                if !first {
                    output.push(',');
                }
                first = false;
                rest = next;
                // A child element does have a cursor even though this
                // function's own top-level `value` doesn't - use it so a
                // nested element's tag isn't lost either.
                cursor.write_json_to(output);
            }
            output.push(']');
        }
        YamlValue::Alias { target, .. } => {
            if let Some(target_cursor) = target {
                target_cursor.write_json_to(output);
            } else {
                output.push_str("null");
            }
        }
        YamlValue::Error(_) => output.push_str("null"),
    }
}

/// Helper: render a `YamlValue` as JSON, matching `to_json`'s output.
fn write_yaml_value_as_json_string<W: AsRef<[u64]>>(value: YamlValue<'_, W>) -> String {
    let mut out = String::new();
    write_yaml_value_as_json(&mut out, value);
    out
}

/// #4987: the index decides whether a mapping's rendering lists a `<<` source spelled in place. By default it
/// does (the library view `succinctly jq` over YAML reads); after `render_merges_through_aliases_only` it
/// expands only an alias, as yq's `-o json` does, while a lookup and the iteration still see every source.
#[test]
fn test_render_merges_through_aliases_only_4987() {
    let yaml: &[u8] = b"a: &a {x: 1}\nitem:\n  <<: [*a, {q: 2}]\n  k: 0\n";
    let read = |aliases_only: bool| {
        let mut index = YamlIndex::build(yaml).expect("builds");
        if aliases_only {
            index.render_merges_through_aliases_only();
        }
        let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
            panic!("root document must be a mapping");
        };
        let rendered = write_yaml_value_as_json_string(root.find("item").expect("item"));
        let YamlValue::Mapping(item) = root.find("item").expect("item") else {
            panic!("item must be a mapping");
        };
        let has_q = item.find("q").is_some();
        let iterated: Vec<String> = item.map(|f| f.key().key_string().into_owned()).collect();
        (rendered, iterated, has_q)
    };
    let (rendered, iterated, has_q) = read(false);
    assert_eq!(rendered, r#"{"q":2,"x":1,"k":0}"#);
    assert_eq!(iterated, ["x", "q", "k"]);
    assert!(has_q);
    let (rendered, iterated, has_q) = read(true);
    assert_eq!(rendered, r#"{"x":1,"k":0}"#);
    assert_eq!(iterated, ["x", "q", "k"]);
    assert!(has_q);
}

// ========================================================================
// Merge keys (`<<: *anchor`) — issue #171
//
// Expected outputs below were captured directly from mikefarah/yq v4.53.3
// (the pinned golden oracle, `tests/data/yq-golden/YQ_VERSION`) run
// without `--yaml-fix-merge-anchor-to-spec`, since that's the default
// (unflagged) invocation `succinctly yq` is meant to match. That flag's
// absence is exactly why "own key wins" isn't a fixed rule below — see
// `resolve_merge_keys`'s doc comment for the actual rule.
// ========================================================================

#[test]
fn test_merge_key_basic_expansion() {
    let yaml = b"default: &default\n  a: 1\nitem:\n  <<: *default\n  b: 2\n";
    assert_eq!(
        first_doc_json(yaml),
        r#"{"default":{"a":1},"item":{"a":1,"b":2}}"#
    );
}

#[test]
fn test_merge_key_own_field_after_wins() {
    let yaml = b"default: &default\n  a: 1\n  b: original\nitem:\n  <<: *default\n  b: override\n";
    let index = YamlIndex::build(yaml).expect("builds");
    let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
        panic!("root document must be a mapping");
    };
    let Some(YamlValue::Mapping(item)) = root.find("item") else {
        panic!("item must be a mapping");
    };
    assert_eq!(
        item.find("b").and_then(|v| v.as_str().map(Cow::into_owned)),
        Some("override".to_string())
    );
}

#[test]
fn test_merge_key_own_field_before_loses_to_merge() {
    // Empirically surprising but matches yq's default (non-spec) behavior:
    // a merge key always overwrites in the order it's textually applied,
    // with no special priority for the mapping's own keys.
    let yaml = b"default: &default\n  a: 1\n  b: original\nitem:\n  b: own_first\n  <<: *default\n";
    assert_eq!(
        first_doc_json(yaml),
        r#"{"default":{"a":1,"b":"original"},"item":{"b":"original","a":1}}"#
    );
}

#[test]
fn test_merge_key_multiple_sources_earlier_wins_value() {
    // `<<: [*a1, *a2]`: a1 is listed first so it must win the "common"
    // conflict, but a2's unique key still claims the earlier position.
    let yaml = b"a1: &a1\n  common: from_a1\n  x: 1\na2: &a2\n  common: from_a2\n  y: 2\nitem:\n  <<: [*a1, *a2]\n  z: 3\n";
    assert_eq!(
        first_doc_json(yaml),
        r#"{"a1":{"common":"from_a1","x":1},"a2":{"common":"from_a2","y":2},"item":{"common":"from_a1","y":2,"x":1,"z":3}}"#
    );
}

#[test]
fn test_merge_key_duplicate_keys_last_wins() {
    // Two separate `<<:` entries (not a list): the later one wins on
    // conflict, same as ordinary duplicate mapping keys (#174).
    let yaml = b"a1: &a1\n  common: from_a1\n  x: 1\na2: &a2\n  common: from_a2\n  y: 2\nitem:\n  <<: *a1\n  <<: *a2\n  z: 3\n";
    assert_eq!(
        first_doc_json(yaml),
        r#"{"a1":{"common":"from_a1","x":1},"a2":{"common":"from_a2","y":2},"item":{"common":"from_a2","x":1,"y":2,"z":3}}"#
    );
}

#[test]
fn test_merge_key_quoted_still_merges() {
    // yq merges even a quoted "<<" key — not spec-compliant (only a
    // plain unquoted scalar resolves to the merge type) but that's the
    // pinned oracle's actual behavior.
    let yaml = b"default: &default\n  a: 1\nitem:\n  \"<<\": *default\n  b: 2\n";
    assert_eq!(
        first_doc_json(yaml),
        r#"{"default":{"a":1},"item":{"a":1,"b":2}}"#
    );
}

#[test]
fn test_merge_key_inline_mapping_value() {
    let yaml = b"item:\n  <<: {a: 1, b: 2}\n  c: 3\n";
    assert_eq!(first_doc_json(yaml), r#"{"item":{"a":1,"b":2,"c":3}}"#);
}

#[test]
fn test_merge_key_invalid_value_is_silently_ignored() {
    for yaml in [
        &b"item:\n  <<:\n  b: 2\n"[..],   // null merge value
        &b"item:\n  <<: 5\n  b: 2\n"[..], // scalar merge value
    ] {
        assert_eq!(
            first_doc_json(yaml),
            r#"{"item":{"b":2}}"#,
            "for {:?}",
            String::from_utf8_lossy(yaml)
        );
    }
}

#[test]
fn test_merge_key_source_own_merge_key_not_recursively_expanded() {
    // `mid` merges `base` but is itself merged verbatim into `item`: its
    // own literal (unexpanded) "<<" key is copied over, not recursively
    // resolved — matches `yq '.item'` queried directly (merge is one
    // level deep only).
    //
    // Known divergence: real yq's *whole-document* render (`yq -o json
    // '.'`) instead shows `item` fully resolved to `{"x":1,"y":2,"z":3}`
    // with no literal `<<` — an artifact of yq mutating the shared,
    // anchor-backed node in place the first time it visits `mid` during
    // top-to-bottom traversal, so a later alias copy inherits the
    // already-resolved form. That's traversal-order-dependent state
    // succinctly's semi-index deliberately doesn't replicate: every
    // lookup here is a pure, local read with no cross-node mutation, so
    // `.item` gives the same answer whether queried alone or as part of
    // `.`.
    let yaml = b"base: &base\n  x: 1\nmid: &mid\n  <<: *base\n  y: 2\nitem:\n  <<: *mid\n  z: 3\n";
    let index = YamlIndex::build(yaml).expect("builds");
    let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
        panic!("root document must be a mapping");
    };

    let Some(item_value) = root.find("item") else {
        panic!("item not found");
    };
    assert_eq!(
        write_yaml_value_as_json_string(item_value),
        r#"{"<<":{"x":1},"y":2,"z":3}"#
    );

    // `mid` resolves its *own* merge key fine when read directly.
    let Some(mid_value) = root.find("mid") else {
        panic!("mid not found");
    };
    assert_eq!(
        write_yaml_value_as_json_string(mid_value),
        r#"{"x":1,"y":2}"#
    );
}

#[test]
fn test_merge_key_inside_sequence_item() {
    let yaml = b"default: &default\n  a: 1\nitems:\n  - <<: *default\n    b: 2\n";
    assert_eq!(
        first_doc_json(yaml),
        r#"{"default":{"a":1},"items":[{"a":1,"b":2}]}"#
    );
}

#[test]
fn test_merge_key_keys_builtin_reflects_merge() {
    let yaml = b"default: &default\n  a: 1\nitem:\n  <<: *default\n  b: 2\n";
    let index = YamlIndex::build(yaml).expect("builds");
    let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
        panic!("root document must be a mapping");
    };
    let Some(YamlValue::Mapping(item)) = root.find("item") else {
        panic!("item must be a mapping");
    };
    assert_eq!(
        item.keys().expect("decodable keys"),
        vec!["a".to_string(), "b".to_string()]
    );
    assert_eq!(item.len(), 2);
    assert!(!item.is_empty());
}

// ========================================================================
// YAML output preserves merge keys, anchors, and aliases verbatim on an
// untouched mapping — issue #712. Expected strings captured directly
// from mikefarah/yq v4.53.3 (same oracle as the merge-key tests above),
// including the `!!merge` tag real yq emits that the issue text itself
// omitted.
// ========================================================================

#[test]
fn test_stream_yaml_merge_key_preserved_not_expanded_712() {
    let yaml = b"default: &d\n  a: 1\nitem:\n  <<: *d\n  b: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "default: &d\n  a: 1\nitem:\n  !!merge <<: *d\n  b: 2");
}

#[test]
fn test_stream_yaml_merge_key_preserved_flow_style_712() {
    // Forcing flow output (indent_spaces = 0) must still tag and preserve
    // the merge key, not just the default block-style path.
    let yaml = b"default: &d\n  a: 1\nitem:\n  <<: *d\n  b: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::COMPACT, false)
        .unwrap();
    assert_eq!(out, "{default: &d {a: 1}, item: {!!merge <<: *d, b: 2}}");
}

#[test]
fn test_stream_yaml_scalar_anchor_alias_round_trip_712() {
    let yaml = b"a: &x 1\nb: *x\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "a: &x 1\nb: *x");
}

#[test]
fn test_stream_yaml_anchored_sequence_item_round_trip_712() {
    let yaml = b"items:\n  - &x\n    a: 1\n  - *x\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "items:\n  - &x\n    a: 1\n  - *x");
}

#[test]
fn test_stream_yaml_quoted_merge_key_not_tagged_712() {
    // A quoted "<<" is an ordinary string key (not merge syntax) even
    // though `resolve_merge_keys`'s field-lookup path still merges it
    // (`test_merge_key_quoted_still_merges` above) — output tagging and
    // field-resolution are governed by different, deliberately
    // divergent rules (matches real yq's own inconsistency here).
    let yaml = b"item:\n  \"<<\": 5\n  b: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let mut out = String::new();
    index
        .root(yaml)
        .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
        .unwrap();
    assert_eq!(out, "item:\n  \"<<\": 5\n  b: 2");
}

/// #1615 review follow-up: a failure of the *writer* must surface as
/// [`StreamFailure::Fmt`], never as a decode failure.
///
/// Every `out.write_*` inside `stream_yaml_string_to_json` used to
/// `map_err(|_| YamlStringError::InvalidUtf8)`. That was harmless while
/// both ends collapsed into a message-less `fmt::Error` -- but once #1615
/// gave the error a user-visible message, the same mapping turned a broken
/// pipe into `Error: invalid UTF-8 in string`, blaming a perfectly valid
/// document for the reader hanging up.
///
/// Uses a writer that fails after a fixed prefix rather than a real pipe,
/// so the failure lands *inside* a quoted scalar deterministically.
#[test]
fn test_writer_failure_is_not_a_decode_failure_1615() {
    struct FailsAfter(usize);
    impl core::fmt::Write for FailsAfter {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            if s.len() > self.0 {
                return Err(core::fmt::Error);
            }
            self.0 -= s.len();
            Ok(())
        }
    }

    // Every scalar decodes fine, so any `Decode` here is fabricated.
    let yaml = b"a: \"a quoted value\"\nb: \"another \\t quoted value\"\n";
    let index = YamlIndex::build(yaml).unwrap();
    let cursor = index.root(yaml);

    // Sweep the cutoff so the failure lands at many different points,
    // including inside both the plain and the escape-bearing scalar.
    let mut saw_fmt = false;
    for budget in 0..40 {
        match cursor.stream_json(&mut FailsAfter(budget), IndentSpec::COMPACT, false) {
            Err(StreamFailure::Fmt) => saw_fmt = true,
            Err(StreamFailure::Decode(e)) => {
                panic!("writer failure at budget {budget} reported as a decode failure: {e:?}")
            }
            Ok(()) => {}
        }
    }
    assert!(saw_fmt, "the sweep must actually exercise a writer failure");
}

#[test]
fn test_stream_yaml_merge_key_field_access_unaffected_712() {
    // Output preservation must not change what `find` resolves through
    // a merge — only whole-mapping re-serialization changed.
    let yaml = b"default: &d\n  a: 1\nitem:\n  <<: *d\n  b: 2\n";
    let index = YamlIndex::build(yaml).unwrap();
    let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
        panic!("root document must be a mapping");
    };
    let Some(YamlValue::Mapping(item)) = root.find("item") else {
        panic!("item must be a mapping");
    };
    let Some(a_value) = item.find("a") else {
        panic!("field access through the merge must still resolve");
    };
    assert_eq!(write_yaml_value_as_json_string(a_value), "1");
}

#[test]
fn test_stream_yaml_sequence_preserves_anchor_alias_712() {
    // `stream_yaml_sequence` (--slurp path) must mirror `stream_yaml_value`'s
    // Sequence-arm anchor handling, per its own doc comment's parity claim.
    // Each slurped document is independently indexed/validated (an alias
    // can't cross documents), so each carries its own self-contained
    // anchor/alias pair.
    let bytes_a = b"a: &x 1\nc: *x\n".to_vec();
    let index_a = YamlIndex::build(&bytes_a).unwrap();
    let bytes_b = b"b: &y 2\nd: *y\n".to_vec();
    let index_b = YamlIndex::build(&bytes_b).unwrap();

    let cursor_a = index_a.root(&bytes_a).first_child().unwrap();
    let cursor_b = index_b.root(&bytes_b).first_child().unwrap();

    let mut out = String::new();
    stream_yaml_sequence([cursor_a, cursor_b], &mut out, 0, 2, ' ', false).unwrap();
    // Each mapping item renders in real yq's "compact" form (#785): `- `
    // shares its line with the mapping's own first field, rather than a
    // bare `-` deferring the whole mapping to an indented line - now
    // mirroring `stream_yaml_value`'s Sequence arm exactly, including its
    // `.style() != "flow"` gate (a pre-existing parity gap this also
    // closed). The anchor/alias preservation itself is what's under test
    // here.
    assert_eq!(out, "- a: &x 1\n  c: *x\n- b: &y 2\n  d: *y");
}

// =========================================================================
// Inline block sequence as a mapping value (#325, library loader only since #6355)
// =========================================================================
// `a: - x` is invalid YAML (test-suite case 5U3A: a block sequence may not
// begin on the same line as its parent mapping key); the opt-in strict
// validator rejects it, and `yq_mode` (`succinctly yq`) refuses it since
// #6355. The library loader (`YamlIndex::build`) does minimal validation by
// design and keeps #325's extension instead of silently discarding the
// content, which is what it used to do -- `a: - x` read back as `{"a":null}`.

// These reuse #332's `first_doc_json` above, which additionally asserts that the
// buffered and streaming JSON writers agree, rather than adding a second helper.

#[test]
fn test_inline_seq_as_mapping_value_keeps_content() {
    // The #325 repro: `x` used to be silently dropped.
    assert_eq!(first_doc_json(b"a: - x\n"), r#"{"a":["x"]}"#);
    // Extra spaces before the `-` must not change the result.
    assert_eq!(first_doc_json(b"a:   - x\n"), r#"{"a":["x"]}"#);
    // A sibling entry after it still parses.
    assert_eq!(first_doc_json(b"a: - x\nb: 1\n"), r#"{"a":["x"],"b":1}"#);
    // No trailing newline.
    assert_eq!(first_doc_json(b"a: - x"), r#"{"a":["x"]}"#);
}

#[test]
fn test_inline_seq_as_mapping_value_item_shapes() {
    // Nested inline sequence.
    assert_eq!(first_doc_json(b"a: - - x\n"), r#"{"a":[["x"]]}"#);
    // Compact mapping as the item.
    assert_eq!(first_doc_json(b"a: - k: v\n"), r#"{"a":[{"k":"v"}]}"#);
    // Bare `-` is an empty item, not the scalar "-": per YAML 1.2
    // `ns-plain-first` a `-` before whitespace or end-of-input is always the
    // sequence-entry indicator and never starts a plain scalar.
    assert_eq!(first_doc_json(b"a: -\n"), r#"{"a":[null]}"#);
    assert_eq!(first_doc_json(b"a: -"), r#"{"a":[null]}"#);
    assert_eq!(first_doc_json(b"a: -\r\n"), r#"{"a":[null]}"#);
}

#[test]
fn test_inline_seq_continuation_line_joins_same_sequence() {
    // 5U3A. The sequence is registered at the actual column of the `-`
    // (5 here), so the next line's `-` at the same column is a sibling item
    // rather than a new nested sequence. Registering it at `indent + 2`
    // would produce {"key":[["a"],["b"]]} or worse.
    assert_eq!(
        first_doc_json(b"key: - a\n     - b\n"),
        r#"{"key":["a","b"]}"#
    );
    assert_eq!(
        first_doc_json(b"key: - a\n     - b\n     - c\n"),
        r#"{"key":["a","b","c"]}"#
    );
}

#[test]
fn test_inline_seq_as_explicit_value() {
    // `parse_value`'s dash arm used to be a no-op, so the nested item's
    // content was dropped: `: - - x` read back as {"k":[null]}.
    assert_eq!(first_doc_json(b"? k\n: - - x\n"), r#"{"k":[["x"]]}"#);
    assert_eq!(first_doc_json(b"? k\n: - k2: v\n"), r#"{"k":[{"k2":"v"}]}"#);
    // Single-level explicit value was already correct; keep it that way.
    assert_eq!(first_doc_json(b"? k\n: - x\n"), r#"{"k":["x"]}"#);
}

#[test]
fn test_bare_dash_as_explicit_key_is_an_empty_item() {
    // The last shape #325's acceptance criteria name, and the only one that
    // exercises the *key* side. `? -` is a non-scalar key — a one-item
    // sequence whose item is empty — reached through `parse_explicit_key`,
    // which delegates to the same `parse_sequence_item` every arm this issue
    // touched now calls. So this is the regression guard on that shared
    // helper from the one direction the value-side tests above cannot reach.
    //
    // The key renders as `""` because neither succinctly nor `yq` has a JSON
    // spelling for a non-scalar key, so both collapse it (#172); the point
    // here is that the *entry survives at all*, which is what the sibling
    // `- ` shapes used to lose. Expectations are mikefarah/yq v4.53.3, which
    // agrees byte-for-byte on every case below.
    assert_eq!(first_doc_json(b"? -\n: v\n"), r#"{"":"v"}"#);
    // No trailing newline: the `-` is the last byte of the key's line, so
    // `is_seq_indicator_next`'s end-of-input arm is what keeps it an
    // indicator rather than a scalar.
    assert_eq!(first_doc_json(b"? -\n: v"), r#"{"":"v"}"#);
    // No value at all — the key still stands, with a null value.
    assert_eq!(first_doc_json(b"? -\n"), r#"{"":null}"#);
    // Bare dash on *both* sides: an empty item as the key, and the value is
    // the `{"a":[null]}` shape from `test_inline_seq_as_mapping_value_*`.
    assert_eq!(first_doc_json(b"? -\n: -\n"), r#"{"":[null]}"#);
    // All three YAML 1.2 §5.4 line breaks reach the same reading.
    assert_eq!(first_doc_json(b"? -\r\n: v\r\n"), r#"{"":"v"}"#);
}

#[test]
fn test_dash_in_mapping_value_non_sequence_cases_unchanged() {
    // A `-` NOT followed by whitespace starts a plain scalar as usual.
    assert_eq!(first_doc_json(b"a: -1\n"), r#"{"a":-1}"#);
    assert_eq!(first_doc_json(b"a: -x\n"), r#"{"a":"-x"}"#);
    // Quoting forces the scalar reading.
    assert_eq!(first_doc_json(b"a: \"- x\"\n"), r#"{"a":"- x"}"#);
    assert_eq!(first_doc_json(b"a: '- x'\n"), r#"{"a":"- x"}"#);
    // In flow context the byte after `-` is `}`, so it stays a scalar.
    assert_eq!(first_doc_json(b"{a: -}\n"), r#"{"a":"-"}"#);
}

#[test]
fn test_double_anchor_before_nested_dash_keeps_content() {
    // The one shape that actually reaches `parse_value`'s dash arm. Every other
    // caller either dispatches only on `{`/`[` or intercepts the `-` first; it
    // takes an anchor between the two dashes to slip past, and *two* anchors at
    // that, because `parse_value`'s prologue consumes one before dispatching.
    // With that arm still a no-op the item's content was silently dropped.
    assert_eq!(first_doc_json(b"- &a &b - x\n"), r#"[["x"]]"#);
    // One anchor is intercepted upstream and never reaches the arm; pinned so a
    // future change to the prologue cannot silently move which path handles it.
    assert_eq!(first_doc_json(b"- &a - x\n"), r#"[["x"]]"#);
}

#[test]
fn test_valid_block_sequence_spellings_still_correct() {
    // The two legal spellings must be unaffected by the lenient inline path.
    assert_eq!(first_doc_json(b"a:\n  - x\n"), r#"{"a":["x"]}"#);
    assert_eq!(first_doc_json(b"a:\n- x\n"), r#"{"a":["x"]}"#);
    assert_eq!(first_doc_json(b"a:\n  - x\n  - y\n"), r#"{"a":["x","y"]}"#);
    // Empty first item on its own line is still null.
    assert_eq!(first_doc_json(b"a:\n  -\n  - y\n"), r#"{"a":[null,"y"]}"#);
    // Top-level nested sequences.
    assert_eq!(first_doc_json(b"- - x\n- y\n"), r#"[["x"],"y"]"#);
}

#[test]
fn test_inline_seq_as_compact_mapping_value_keeps_content() {
    // `parse_compact_mapping_entry`'s own inline-value branch didn't get the
    // #325 dash-sequence dispatch that its siblings (`parse_mapping_entry`,
    // `parse_explicit_value`, `parse_value`) did, so in the library loader
    // (`YamlIndex::build`) a compact mapping's own same-line dash value fell
    // through to `parse_inline_value` and read back as the scalar `"- x"`
    // instead of the sequence `["x"]` — the same bug #325 fixed, one level
    // deeper. (`yq_mode` refuses it since #6355; library builds keep #325.)
    assert_eq!(first_doc_json(b"- a: - x\n"), r#"[{"a":["x"]}]"#);
    // Bare dash is an empty item, matching the top-level case.
    assert_eq!(first_doc_json(b"- a: -\n"), r#"[{"a":[null]}]"#);
    // Nested inline sequence and compact mapping as the item.
    assert_eq!(first_doc_json(b"- a: - - x\n"), r#"[{"a":[["x"]]}]"#);
    assert_eq!(first_doc_json(b"- a: - k: v\n"), r#"[{"a":[{"k":"v"}]}]"#);
    // A continuation line at the same column joins the same sequence.
    assert_eq!(
        first_doc_json(b"- a: - x\n     - y\n"),
        r#"[{"a":["x","y"]}]"#
    );
    // A sibling entry in the same compact mapping still parses.
    assert_eq!(
        first_doc_json(b"- a: - x\n  b: 2\n"),
        r#"[{"a":["x"],"b":2}]"#
    );
    // A `-` not followed by whitespace, and an alias, are unaffected.
    assert_eq!(first_doc_json(b"- a: -1\n"), r#"[{"a":-1}]"#);
    assert_eq!(first_doc_json(b"- a: -x\n"), r#"[{"a":"-x"}]"#);
    assert_eq!(
        first_doc_json(b"- b: &anc 1\n- a: *anc\n"),
        r#"[{"b":1},{"a":1}]"#
    );
}

/// [`format_float_yq_yaml`]'s YAML-output convention: shares
/// [`format_float_yq`]'s scientific-notation threshold exactly, but
/// drops the forced decimal point for everyday magnitudes -- issue
/// #949. Mirrors `test_format_float_yq_997` in `output.rs`, which pins
/// the JSON-output sibling's identical threshold with a forced point.
#[test]
fn test_format_float_yq_yaml_949() {
    assert_eq!(format_float_yq_yaml(0.0), "0");
    assert_eq!(format_float_yq_yaml(-0.0), "-0");
    // In-range: shortest decimal, no forced fractional part.
    assert_eq!(format_float_yq_yaml(150000.0), "150000");
    assert_eq!(format_float_yq_yaml(0.00015), "0.00015");
    assert_eq!(format_float_yq_yaml(1.5), "1.5");
    // Past the threshold: scientific, matching `format_float_yq` exactly
    // (this is the one place the two conventions agree).
    assert_eq!(format_float_yq_yaml(1_500_000.0), "1.5e+06");
    assert_eq!(format_float_yq_yaml(0.000015), "1.5e-05");
    assert_eq!(format_float_yq_yaml(-1_500_000.0), "-1.5e+06");
    assert_eq!(format_float_yq_yaml(1e100), "1e+100");
    assert_eq!(format_float_yq_yaml(1e-100), "1e-100");
}

/// #2542: yq's own float formatters share `jq_bare_float_display`'s
/// exact-tie correction (`crate::jq::correct_shortest_decimal_tiebreak`)
/// -- all three call sites (`format_float_with_fraction`'s and
/// `format_float_yq_yaml`'s ordinary-magnitude paths, and
/// `format_float_yq_with`'s shared scientific branch) are exercised
/// here. Every expectation is live-verified against Homebrew `yq`
/// v4.53.3.
#[test]
// The extra digit on `98.617071468694625` is deliberate, not accidental
// over-precision: it's exactly what places the parsed `f64` on the
// tie this test exercises (one ULP short of it would miss the tie
// entirely).
#[allow(clippy::excessive_precision)]
fn test_format_float_yq_tiebreak_matches_pinned_oracle_2542() {
    // Ordinary magnitude, below yq's `1e6` scientific threshold.
    let ordinary_tie = 1.0 * 98.617071468694625;
    assert_eq!(
        format_float_with_fraction(ordinary_tie),
        "98.61707146869462"
    );
    assert_eq!(format_float_yq_yaml(ordinary_tie), "98.61707146869462");

    // Past yq's threshold (`>= 1e6`) but still `e < 0` in
    // `is_exact_midpoint`'s own sense (yq's fixed threshold is far
    // below `2^52`, unlike jq's digit-count threshold -- see
    // `format_float_yq_with`'s own doc comment) -- a genuine tie yq's
    // *large*-magnitude scientific branch is not immune to.
    let large_scientific_tie = 1.0 * 1902377798806906.2;
    assert_eq!(
        format_float_yq(large_scientific_tie),
        "1.9023777988069062e+15"
    );
    assert_eq!(
        format_float_yq_yaml(large_scientific_tie),
        "1.9023777988069062e+15"
    );

    // Small-magnitude scientific tie (`2^-25`, one ULP off its own
    // exact `...3125e-8` midpoint).
    let small_scientific_tie = 1.0 * 2.9802322387695313e-8;
    assert_eq!(
        format_float_yq(small_scientific_tie),
        "2.9802322387695312e-08"
    );
    assert_eq!(
        format_float_yq_yaml(small_scientific_tie),
        "2.9802322387695312e-08"
    );
}

/// [`format_float_yq_yaml_nested`]'s tag rule (#1090), pinned against
/// real yq v4.53.3. Each expectation below was read off the oracle with
/// `printf 'a: 1.0\n' | yq '.a = (.a * X)'`, which puts the computed
/// float at a nested (object-field) position.
///
/// The rule is a pure function of the emitted *text*: tag exactly when
/// re-resolving that text would not yield `!!float`. Nothing here
/// depends on how the value was produced, which is why matching yq
/// needs no value-provenance tracking.
#[test]
fn test_format_float_yq_yaml_nested_1090() {
    // Integer-shaped spellings would reparse as `!!int` -- tagged.
    assert_eq!(format_float_yq_yaml_nested(1.0), "!!float 1");
    assert_eq!(format_float_yq_yaml_nested(2.0), "!!float 2");
    assert_eq!(format_float_yq_yaml_nested(0.0), "!!float 0");
    assert_eq!(format_float_yq_yaml_nested(-1.0), "!!float -1");
    assert_eq!(format_float_yq_yaml_nested(1000.0), "!!float 1000");
    assert_eq!(format_float_yq_yaml_nested(100_000.0), "!!float 100000");

    // A `.` or an exponent marker is already unambiguous -- untagged.
    assert_eq!(format_float_yq_yaml_nested(2.5), "2.5");
    assert_eq!(format_float_yq_yaml_nested(0.5), "0.5");
    assert_eq!(format_float_yq_yaml_nested(0.00015), "0.00015");
    assert_eq!(format_float_yq_yaml_nested(1_500_000.0), "1.5e+06");
    assert_eq!(format_float_yq_yaml_nested(0.000015), "1.5e-05");
    assert_eq!(format_float_yq_yaml_nested(1e10), "1e+10");
    assert_eq!(format_float_yq_yaml_nested(1e100), "1e+100");
    assert_eq!(format_float_yq_yaml_nested(1e-100), "1e-100");

    // A computed negative zero is left bare (`-0`), as real yq does:
    // go-yaml resolves `-0` as `!!float`, and since #3445 so does
    // `resolve_plain`, so no tag is needed to keep this crate's emitter
    // and reader in agreement. (It was `!!float -0` while `resolve_plain`
    // still read `-0` as an integer.)
    assert_eq!(format_float_yq_yaml_nested(-0.0), "-0");
}

/// Whatever `format_float_yq_yaml_nested` emits must read back at the
/// same type -- the round-trip invariant the tag exists to protect, and
/// the reason the predicate is defined in terms of `resolve_plain`
/// rather than an independent scan for `.`/`e`.
#[test]
fn test_nested_float_spelling_round_trips_as_float_1090() {
    for f in [
        1.0, 2.0, 0.0, -0.0, -1.0, 1000.0, 100_000.0, 2.5, 0.5, 1e10, 1e-5, 1e100, -1e100,
    ] {
        let emitted = format_float_yq_yaml_nested(f);
        let scalar = emitted.strip_prefix("!!float ").map_or_else(
            // Emitted into a YAML document, so read back as one (#3445).
            || super::super::scalar::resolve_plain_sourced(&emitted, false),
            |text| {
                super::super::scalar::resolve_tagged(text, "!!float")
                    .expect("!!float is a core-schema tag")
            },
        );
        assert!(
            matches!(scalar, super::super::scalar::ResolvedScalar::Float(_)),
            "{f} emitted as {emitted:?}, which reads back as {:?}",
            scalar.tag()
        );
    }
}

/// Every node of the subtree rooted at `root`, reached by BP navigation
/// alone (so the walk is independent of the `at_node_id` it is used to
/// test). Each node is visited exactly once; the order is a pre-order
/// with siblings deferred, which is all these tests need. `root`'s own
/// siblings are deliberately *not* followed -- in a `---` stream each
/// document is a sibling of the next, and a walk that ran on would blur
/// the document boundary these tests are checking. #2072.
fn all_cursors_2072(root: YamlCursor<'_>) -> Vec<YamlCursor<'_>> {
    let mut out = vec![root];
    let mut stack: Vec<YamlCursor<'_>> = root.first_child().into_iter().collect();
    while let Some(c) = stack.pop() {
        out.push(c);
        if let Some(next) = c.next_sibling() {
            stack.push(next);
        }
        if let Some(child) = c.first_child() {
            stack.push(child);
        }
    }
    out
}

/// A document holding every shape of sequence item and mapping member (#2784, #3846).
const ELEMENT_CHAIN_DOC_2784: &str = "\
seq:
  - a
  - b: 1
    c: 2
  -
  - - x
    - y
  - [p, q]
  - {r: 1, s: 2}
  # a comment
  - | 
    text
  - &anc z
  - *anc
  -   spaced
  -
    d1: deferred
    d2: mapping
  -
    - deferred
    - sequence
  -
    deferred scalar
  - last
map:
  k1: v1
  k2:
  k3: [1, 2]
  ? complex
  : value
  k4:
    - n1
    - n2
flow: [a, [b, c], {d: e}]
empty_seq: []
empty_map: {}
";

/// #2784: `next_element` walks the chain `uncons_cursor` hands out for a sequence (a
/// block item unwrapped from its `-` node, a bare `-` left as the node) and the key, value,
/// key, value, ... siblings of a direct mapping, from the first element to the last, for
/// every container of a document that holds each shape.
#[test]
fn next_element_walks_the_element_and_member_chains_2784() {
    use crate::jq::document::{DocumentElements, DocumentFields, DocumentValue};
    let yaml = ELEMENT_CHAIN_DOC_2784;
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());
    let (mut sequences, mut mappings) = (0, 0);
    for c in all_cursors_2072(root) {
        let value = c.value();
        if let Some(elements) = value.as_array() {
            let mut expected = Vec::new();
            let mut rest = elements;
            while let Some((element, next)) = DocumentElements::uncons_cursor(&rest) {
                expected.push(element.node_id());
                rest = next;
            }
            let mut walked = Vec::new();
            let mut at = DocumentElements::uncons_cursor(&elements).map(|(first, _)| first);
            while let Some(element) = at {
                walked.push(element.node_id());
                at = element.next_element();
            }
            assert_eq!(walked, expected, "sequence at bp {}", c.node_id());
            sequences += 1;
        } else if let Some(fields) = value.as_object() {
            let mut expected = Vec::new();
            let mut rest = fields.clone();
            while let Some((field, next)) = DocumentFields::uncons(&rest) {
                expected.push(field.key_cursor.node_id());
                expected.push(field.value_cursor.node_id());
                rest = next;
            }
            let mut walked = Vec::new();
            let mut at = DocumentFields::uncons(&fields).map(|(field, _)| field.key_cursor);
            while let Some(node) = at {
                walked.push(node.node_id());
                at = node.next_element();
            }
            assert_eq!(walked, expected, "mapping at bp {}", c.node_id());
            mappings += 1;
        }
    }
    assert!(
        sequences >= 6 && mappings >= 5,
        "{sequences} sequences, {mappings} mappings"
    );
}

/// #4101: YAML keeps the forward-only slot scan, so it neither claims `STEPS_BACK` nor steps
/// back from any node of a document that holds every sequence and mapping shape.
#[test]
fn prev_element_is_not_offered_for_yaml_4101() {
    use crate::jq::document::DocumentCursor;
    let yaml = ELEMENT_CHAIN_DOC_2784;
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());
    const { assert!(!<YamlCursor<'_, Vec<u64>> as DocumentCursor>::STEPS_BACK) };
    let mut probed = 0;
    for c in all_cursors_2072(root) {
        assert!(c.prev_element().is_none(), "bp {}", c.node_id());
        probed += 1;
    }
    assert!(probed > 10, "{probed} cursors");
}

/// #3846: `element_depth` is what the scan for an element's slot uses to recognise a direct
/// child of a parent it remembers, so it must be sound -- every node strictly inside a
/// container whose `element_depth` is the container's `tree_depth` plus one has that
/// container for its `document_parent`, whatever the `-` nodes around it -- and complete:
/// every element and member `next_element` walks passes the test.
#[test]
fn element_depth_recognises_exactly_the_direct_children_3846() {
    let (containers, block_items) = element_depth_checked_3846(ELEMENT_CHAIN_DOC_2784);
    assert!(
        containers >= 10 && block_items >= 8,
        "{containers} containers, {block_items} block items"
    );
    // Shapes whose `-` node is awkward to tell from a node that merely follows a `-`:
    // chains of `-`, explicit keys, block scalars and comments right after the indicator,
    // flow collections and anchors as items, an item that is a mapping with a sequence.
    let (containers, block_items) = element_depth_checked_3846(
        "\
- - - x
    - y
  - z
- ? a
  : b
  ? [c, d]
  : e
- |
  text
- # comment after the indicator
  k: v
- &anc [p, {q: r}]
- *anc
-
  # comment on its own line
  - nested
- {a: [1, 2], b: {c: d}}
- k: - not a sequence
- key:
  - item
  - - deep
    - deeper
- !!str tagged
- >-
  folded
  text
",
    );
    assert!(
        containers >= 8 && block_items >= 10,
        "{containers} containers, {block_items} block items"
    );
}

/// [`element_depth_recognises_exactly_the_direct_children_3846`]'s checks over one document:
/// returns how many containers and how many block items were checked.
fn element_depth_checked_3846(yaml: &str) -> (usize, usize) {
    use crate::jq::document::{DocumentElements, DocumentFields, DocumentValue};
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());
    let cursors = all_cursors_2072(root);
    let (mut containers, mut block_items) = (0, 0);
    for parent in &cursors {
        // Neither the stream root nor a `-` node is anyone's `document_parent`, so no scan
        // remembers one (a `-` node's `value()` is its item's, which is why it is skipped).
        if parent.node_id() == 0 || !parent.is_container() {
            continue;
        }
        let value = parent.value();
        let mut children = Vec::new();
        if let Some(elements) = value.as_array() {
            let mut rest = elements;
            while let Some((element, next)) = DocumentElements::uncons_cursor(&rest) {
                children.push(element);
                rest = next;
            }
        } else if let Some(fields) = value.as_object() {
            let mut rest = fields;
            while let Some((field, next)) = DocumentFields::uncons(&rest) {
                children.push(field.key_cursor);
                children.push(field.value_cursor);
                rest = next;
            }
        } else {
            continue;
        }
        let (Some(end), Some(depth)) = (parent.subtree_end(), parent.tree_depth()) else {
            continue;
        };
        containers += 1;
        for child in &children {
            assert_eq!(
                child.element_depth(),
                Some(depth + 1),
                "child at bp {} of the container at bp {}",
                child.node_id(),
                parent.node_id()
            );
            block_items += usize::from(child.element_depth() != child.tree_depth());
        }
        for c in &cursors {
            if c.node_id() > parent.node_id()
                && c.node_id() < end
                && c.element_depth() == Some(depth + 1)
            {
                assert_eq!(
                    c.document_parent().map(|p| p.node_id()),
                    Some(parent.node_id()),
                    "bp {} passes for a child of the container at bp {}",
                    c.node_id(),
                    parent.node_id()
                );
            }
        }
    }
    (containers, block_items)
}

/// #2072 step 1: the round trip lands back on `same_node` for every node
/// of a block document -- mappings nested inside sequence items, the
/// `-` item wrappers themselves, scalars, and the stream and document
/// roots -- and rebasing the same id from an unrelated cursor of the
/// document gives the same answer.
#[test]
fn node_id_round_trips_for_every_node_2072() {
    let yaml = "\
top:
  - name: a
    tags: [x, y]
  - name: b
    nested:
      deep: 1
      list:
        - 2
        - 3
empty: {}
plain: hello
";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());
    let cursors = all_cursors_2072(root);
    assert!(
        cursors.len() > 15,
        "the fixture must be big enough to be worth walking, got {}",
        cursors.len() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #2072 pin itself, only evaluated if the assert's own condition is false (#2072)"
    );

    for c in &cursors {
        let id = c.node_id();
        let back = c
            .at_node_id(id)
            .expect("a node's own id always names a node in its own document");
        assert!(
            back.same_node(c),
            "id {id} re-resolved to bp {}",
            back.node_id() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #2072 pin itself, only evaluated if the assert's own condition is false (#2072)"
        );
        let from_root = root
            .at_node_id(id)
            .expect("any cursor of the document rebases the same id");
        assert!(
            from_root.same_node(c),
            "rebasing id {id} from the stream root landed elsewhere"
        );
    }

    let mut ids: Vec<usize> = cursors.iter().map(DocumentCursor::node_id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), cursors.len(), "two distinct nodes shared an id");
}

/// #2072 step 1: a `---`-separated stream is one index over one BP
/// vector, so ids from document 0 and document 1 cannot collide and each
/// re-resolves inside its own document. This is the case a naive
/// per-document numbering would have needed to pack into the `usize`,
/// and the reason it does not.
#[test]
fn node_ids_do_not_collide_across_stream_documents_2072() {
    let yaml = "a: 1\nb: [2, 3]\n---\na: 1\nb: [2, 3]\n---\nc: 4\n";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());

    let mut docs = Vec::new();
    let mut doc = root.first_child();
    while let Some(c) = doc {
        docs.push(c);
        doc = c.next_sibling();
    }
    assert_eq!(docs.len(), 3, "three documents in the stream");
    // The first two documents are byte-identical, so nothing about the
    // *values* could tell their nodes apart -- only the position can.
    assert_eq!(docs[0].document_index(), Some(0));
    assert_eq!(docs[1].document_index(), Some(1));
    assert_eq!(docs[2].document_index(), Some(2));

    let mut seen: Vec<(usize, usize)> = Vec::new();
    for (expected_doc, d) in docs.iter().enumerate() {
        for c in all_cursors_2072(*d) {
            let id = c.node_id();
            let back = c.at_node_id(id).expect("round trip");
            assert!(back.same_node(&c));
            assert_eq!(
                back.document_index(),
                Some(expected_doc),
                "id {id} re-resolved into the wrong document"
            );
            seen.push((expected_doc, id));
        }
    }

    let mut ids: Vec<usize> = seen.iter().map(|&(_, id)| id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        ids.len(),
        seen.len(),
        "an id was reused across two documents of one stream"
    );
}

/// #2072 step 1: an alias has its own opening position, so an id
/// captured at `*x` re-resolves to `*x` -- still an alias, still
/// distinct from the `&x` node whose value it borrows. A handle that
/// silently resolved through to the anchor would lose exactly the
/// alias/anchor mark ADR-0017 preserves on output.
#[test]
fn alias_node_id_round_trips_to_the_alias_not_the_anchor_2072() {
    let yaml = "a: &x [1]\nb: *x\n";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let anchor = top_level_cursor(&index, yaml, "a");
    let alias = top_level_cursor(&index, yaml, "b");

    assert_eq!(anchor.anchor(), Some("x"), "`.a` carries the anchor");
    assert!(alias.is_alias(), "`.b` is the alias node itself");
    assert_ne!(
        anchor.node_id(),
        alias.node_id(),
        "the anchor and the alias are two nodes"
    );

    let back = alias.at_node_id(alias.node_id()).expect("round trip");
    assert!(back.same_node(&alias));
    assert!(
        back.is_alias(),
        "the round trip must not land on the anchor"
    );
    assert_eq!(back.alias(), Some("x"));

    let anchor_back = alias
        .at_node_id(anchor.node_id())
        .expect("the anchor is a node of the same document");
    assert!(anchor_back.same_node(&anchor));
    assert!(!anchor_back.is_alias());
}

/// #2072 step 1: closing positions and out-of-range ids resolve to
/// `None`, never to a neighbouring node -- the YAML half of the JSON
/// test of the same name.
#[test]
fn at_node_id_rejects_closing_and_out_of_range_ids_2072() {
    let yaml = "a: 1\nb:\n  - 2\n  - c: 3\n";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());
    let bp = index.bp();

    let mut opens = 0usize;
    let mut closes = 0usize;
    for id in 0..bp.len() {
        match root.at_node_id(id) {
            Some(c) => {
                assert!(bp.is_open(id), "position {id} is a close but resolved");
                assert_eq!(c.node_id(), id);
                opens += 1;
            }
            None => {
                assert!(
                    !bp.is_open(id),
                    "position {id} is an open but did not resolve"
                );
                closes += 1;
            }
        }
    }
    assert!(opens > 0 && closes > 0, "the fixture must contain both");

    assert!(root.at_node_id(bp.len()).is_none(), "one past the end");
    assert!(
        root.at_node_id(bp.len() + 1000).is_none(),
        "far past the end"
    );
    assert!(
        root.at_node_id(usize::MAX).is_none(),
        "no overflow, just None"
    );
}

/// #2072 step 1: one index spans the whole `---` stream, so every
/// document in one file shares a token; two live indices over identical
/// bytes -- what `--eval-all` and the reindex bridge both produce -- do
/// not.
#[test]
fn document_token_is_per_index_not_per_stream_document_2072() {
    let yaml = "a: 1\n---\na: 1\n";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let root = index.root(yaml.as_bytes());
    let token = root.document_token();
    for c in all_cursors_2072(root) {
        assert_eq!(
            c.document_token(),
            token,
            "bp {} disagreed about its own document",
            c.node_id() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #2072 pin itself, only evaluated if the assert's own condition is false (#2072)"
        );
    }

    let same_bytes = "a: 1\n---\na: 1\n";
    let other = YamlIndex::build(same_bytes.as_bytes()).unwrap();
    assert_ne!(
        token,
        other.root(same_bytes.as_bytes()).document_token(),
        "two live indices over equal bytes are still two documents"
    );
}

/// #2795: standalone (head/foot) comments and the verbatim header the
/// streaming emitter prints. Every expected string here was captured
/// from pinned yq v4.53.3 (`yq '.'` on the input), never typed from
/// memory; the shapes whose *attribution* the parser still gets wrong
/// (#2811) are deliberately absent -- those belong to that fix.
mod standalone_comments_2795 {
    use super::*;

    fn stream(yaml: &[u8]) -> String {
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        out
    }

    #[test]
    fn issue_example_round_trips() {
        // The issue's own document: head, mid, and a blank-detached
        // trailing block. yq drops the blank before the trailing foot.
        assert_eq!(
            stream(b"# lead\na: 1\n# mid\nb: 2\n\n# trail\n"),
            "# lead\na: 1\n# mid\nb: 2\n# trail"
        );
    }

    #[test]
    fn nested_head_and_foot_print_at_the_key_indent() {
        assert_eq!(
            stream(b"a:\n  # inner\n  b: 1\n  c: 2\nd: 3\n"),
            "a:\n  # inner\n  b: 1\n  c: 2\nd: 3"
        );
        // A head on a compact mapping's first key rides the `- ` line.
        assert_eq!(stream(b"-\n  # h\n  a: 1\n- 2\n"), "- # h\n  a: 1\n- 2");
    }

    #[test]
    fn foot_followed_by_a_sibling_gets_one_blank_line() {
        assert_eq!(stream(b"a: 1\n# mid\n\nb: 2\n"), "a: 1\n# mid\n\nb: 2");
        assert_eq!(stream(b"- 1\n# f\n\n- 2\n"), "- 1\n# f\n\n- 2");
        // ...but not when the foot ends its collection.
        assert_eq!(
            stream(b"- 1\n# mid\n- 2\n# foot\n"),
            "- 1\n# mid\n- 2\n# foot"
        );
        assert_eq!(stream(b"a: 1 # line\n# foot\n"), "a: 1 # line\n# foot");
    }

    #[test]
    fn foot_then_head_between_siblings() {
        // `f` is a's foot (blank after), `g` is b's head (blank before
        // and after); the head's trailing blank is not reproduced.
        assert_eq!(
            stream(b"a: 1\n# f\n\n# g\n\nb: 2\n"),
            "a: 1\n# f\n\n# g\nb: 2"
        );
    }

    #[test]
    fn head_precedes_anchor_style_and_trailing_comment() {
        assert_eq!(
            stream(b"# h\na: &x \"q\" # line\n"),
            "# h\na: &x \"q\" # line"
        );
        assert_eq!(stream(b"# h\na: &x\n  b: 1\n"), "# h\na: &x\n  b: 1");
    }

    #[test]
    fn foot_follows_a_block_scalar_or_flow_value() {
        assert_eq!(
            stream(b"a: |\n  text\n# f\nb: 1\n"),
            "a: |\n  text\n# f\nb: 1"
        );
        assert_eq!(stream(b"a: [1, 2]\n# f\nb: 1\n"), "a: [1, 2]\n# f\nb: 1");
    }

    #[test]
    fn document_foot_prints_after_a_collection_root_only() {
        // A blank-detached block at the end is the document's own foot.
        assert_eq!(stream(b"a: 1\nb: 2\n\n# trail\n"), "a: 1\nb: 2\n# trail");
        // Real yq prints a flow root's foot but silently drops a
        // scalar root's (`# lead\n42\n# foot` prints `# lead\n42`);
        // exercised end-to-end in `tests/yq_cli_tests.rs`, since the
        // parser's attribution for those roots is #2811's to settle.
    }

    #[test]
    fn header_is_verbatim_blank_lines_directives_and_markers_included() {
        // yq's default `--header-preprocess` re-emits everything before
        // the first content line as-is -- blank lines that no other
        // head comment keeps, and an explicit leading `---`.
        assert_eq!(stream(b"# lead\n\na: 1\n"), "# lead\n\na: 1");
        assert_eq!(
            stream(b"# lead\n# lead2\n\n# head\na: 1\n"),
            "# lead\n# lead2\n\n# head\na: 1"
        );
        assert_eq!(stream(b"\n\na: 1\n"), "\n\na: 1");
        assert_eq!(stream(b"---\na: 1\n"), "---\na: 1");
        assert_eq!(stream(b"%YAML 1.2\n---\na: 1\n"), "%YAML 1.2\n---\na: 1");
        assert_eq!(
            stream(b"# lead\n---\n# lead2\na: 1\n"),
            "# lead\n---\n# lead2\na: 1"
        );
        assert_eq!(stream(b"    # c\na: 1\n"), "    # c\na: 1");
        // A marker with content after it: the marker is header, the
        // content is the document's, and they part with a line break.
        assert_eq!(stream(b"# lead\n--- 42\n"), "# lead\n---\n42");
    }

    #[test]
    fn header_covers_a_later_documents_leading_block_exactly_once() {
        // The header runs past `---`, so a second document's own
        // leading block is already printed by it -- the fuzz caught
        // `# c2` printing twice here.
        let yaml = b"#c1\n---\n\n# c2\n\n- null\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        let mut out = String::new();
        let mut docs = match root.value() {
            YamlValue::Sequence(docs) => docs,
            other => panic!("{other:?}"),
        };
        while let Some((doc, rest)) = docs.uncons_cursor() {
            doc.stream_yaml_as_document(&mut out, IndentSpec::spaces(2), false)
                .unwrap();
            out.push('\n');
            docs = rest;
        }
        assert_eq!(out.matches("# c2").count(), 1, "{out:?}");
        assert!(out.starts_with("#c1\n---\n\n# c2\n\n"), "{out:?}");
    }

    #[test]
    fn header_doc_markers_can_be_suppressed() {
        let yaml = b"# lead\n---\na: 1\n";
        let mut index = YamlIndex::build(yaml).unwrap();
        index.suppress_header_doc_markers();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "# lead\na: 1");
    }

    /// #5357: the text of a BOM-prefixed file once the mark is dropped has no header, so its
    /// leading `---` is read, not re-emitted, and an empty first document prints as a document.
    #[test]
    fn after_a_bom_there_is_no_header_to_re_emit_5357() {
        fn printed(index: &YamlIndex<Vec<u64>>, yaml: &[u8]) -> String {
            let mut out = String::new();
            index
                .root(yaml)
                .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
                .unwrap();
            out
        }
        let yaml = b"---\na: 1\n";
        let header = YamlIndex::build_yq(yaml).unwrap();
        assert_eq!(printed(&header, yaml), "---\na: 1");
        let bom = YamlIndex::build_yq_after_bom(yaml).unwrap();
        assert!(bom.after_bom() && !header.after_bom());
        assert_eq!(bom.yq_header(|| unreachable!("measured")), (0, false));
        assert_eq!(printed(&bom, yaml), "a: 1");
        // A leading comment is the document's own head comment, not a header.
        let yaml = b"# c\n\na: 1\n";
        let bom = YamlIndex::build_yq_after_bom(yaml).unwrap();
        assert_eq!(printed(&bom, yaml), "# c\na: 1");
        // The first document has no content: no header to carry its line break, so it is not
        // "header only" there, where it is for a header-measuring index.
        let yaml = b"---\n---\na: 1\n";
        let bom = YamlIndex::build_yq_after_bom(yaml).unwrap();
        let first = bom.root(yaml).first_child().expect("a document");
        assert!(!first.is_header_only_document());
        let header = YamlIndex::build_yq(b"---\n").unwrap();
        let first = header.root(b"---\n").first_child().expect("a document");
        assert!(first.is_header_only_document());
    }

    /// #6762: the routes that gather a source before indexing it read a BOM-led text with no header
    /// too: the first document has no preamble to print back, `line` counts every line, and the
    /// blank lines after its head comment are not part of it.
    #[test]
    fn after_a_bom_the_first_document_has_no_preamble_and_every_line_counts_6762() {
        use crate::jq::document::DocumentCursor;
        let yaml = b"---\na: 1\n";
        let header = YamlIndex::build_yq(yaml).unwrap();
        let first = header.root(yaml).first_child().expect("a document");
        assert_eq!(first.document_preamble(), Some("---\n"));
        let bom = YamlIndex::build_yq_after_bom(yaml).unwrap();
        let first = bom.root(yaml).first_child().expect("a document");
        assert_eq!(first.document_preamble(), None);
        assert_eq!(bom.yq_preamble(|| unreachable!("measured")), (0, 0));

        // The head comment is the block alone: with a header the blank line stays in it.
        let yaml = b"# c\n\na: 1\n";
        let head = |index: &YamlIndex<Vec<u64>>| {
            let first = index.root(yaml).first_child().expect("a document");
            DocumentCursor::head_comment_raw(&first)
        };
        assert_eq!(head(&YamlIndex::build_yq(yaml).unwrap()), ["# c", ""]);
        assert_eq!(head(&YamlIndex::build_yq_after_bom(yaml).unwrap()), ["# c"]);

        // The block after the first `---` is that document's lead too; after a second marker it
        // is the next document's, whose blank line stays.
        for (yaml, kept) in [
            (&b"---\n# k\n\na: 1\n"[..], false),
            (b"# h\n---\n# k\n\na: 1\n", false),
            (b"---\n---\n# k\n\na: 1\n", true),
            (b"x: 0\n---\n# k\n\na: 1\n", true),
        ] {
            assert_eq!(
                lies_in_first_document_lead(yaml, yaml.len() - 5),
                !kept,
                "{yaml:?}"
            );
        }
    }

    #[test]
    fn navigated_children_print_no_head_or_foot() {
        // `yq '.a'` on a commented document prints the bare value.
        let yaml = b"# lead\na: 1\n# foot\n";
        let index = YamlIndex::build(yaml).unwrap();
        let doc = index.root(yaml).first_child().unwrap();
        let a = match doc.value() {
            YamlValue::Mapping(fields) => fields.uncons().unwrap().0.value_cursor(),
            other => panic!("{other:?}"),
        };
        let mut out = String::new();
        a.stream_yaml_as_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "1");
    }

    #[test]
    fn widen_folded_breaks_leaves_the_breaks_a_value_starts_with_alone_6446() {
        // A run of breaks at the start has no line before it to fold into.
        assert_eq!(widen_folded_breaks("\n\nx\n", false), "\n\nx\n");
        assert_eq!(widen_folded_breaks("\n\nx\n\ny\n", false), "\n\nx\n\n\ny\n");
        // Between two plain lines a break is widened, as before; beside a more-indented line it is not.
        assert_eq!(widen_folded_breaks("x\ny\n", false), "x\n\ny\n");
        assert_eq!(widen_folded_breaks("x\n  y\n", false), "x\n  y");
        // A value of nothing but breaks loses the separator's, with or without an explicit indent.
        assert_eq!(widen_folded_breaks("\n", false), "");
        assert_eq!(widen_folded_breaks("\n\n", false), "\n");
        assert_eq!(widen_folded_breaks("\n\n", true), "\n");
        // A kept run is written exactly (#8749); a clipped one keeps go-yaml's empty line.
        assert_eq!(widen_folded_breaks("x\n\n", false), "x\n");
        assert_eq!(widen_folded_breaks("x\n", false), "x\n");
        assert_eq!(widen_folded_breaks("x\n\n", true), "x\n");
        assert_eq!(widen_folded_breaks("", false), "");
    }

    #[test]
    fn a_header_keeps_the_blank_lines_the_comment_index_cannot_place_5008() {
        // Starts with a blank line, or holds a run of two: kept (the index records neither).
        assert!(header_keeps_empty_lines(b"\na: 1\n"));
        assert!(header_keeps_empty_lines(b"\n\n# c\n"));
        assert!(header_keeps_empty_lines(b"# h\n\n\n# g\n"));
        // One blank between comments, or none: the index places them. A final break is not a line, and a
        // `\r\n` is one break.
        assert!(!header_keeps_empty_lines(b"# c\n\n# d\n"));
        assert!(!header_keeps_empty_lines(b"# c\n\n"));
        assert!(!header_keeps_empty_lines(b"# c\r\n"));
        assert!(!header_keeps_empty_lines(b"# c\r\n# d\r\n"));
        assert!(header_keeps_empty_lines(b"\r\n# c\r\n"));
        assert!(header_keeps_empty_lines(b"# c\r\n\r\n\r\n# d\r\n"));
        assert!(!header_keeps_empty_lines(b"# c\n"));
        assert!(!header_keeps_empty_lines(b""));
        // A marker or directive line makes it the preamble's.
        assert!(!header_keeps_empty_lines(b"\n---\n"));
        assert!(!header_keeps_empty_lines(b"\n%YAML 1.2\n"));
        assert_eq!(
            header_head_lines(b"\n\n# c\n", false, false).unwrap(),
            ["", "", "# c"]
        );
        assert_eq!(
            header_head_lines(b"# h\n\n\n# g\n", false, false).unwrap(),
            ["# h", "", "", "# g"]
        );
        // The empty document the CLI makes up has a break that is not the input's.
        assert!(header_head_lines(b"\n", true, false).is_none());
    }

    #[test]
    fn a_line_of_blanks_is_header_and_prints_as_a_comment_6401() {
        // The header runs over it: `# ` plus the line is what yq prints, an empty line stays empty.
        assert_eq!(yq_header_len(b"\t\na: 1\n"), (2, false));
        assert_eq!(yq_header_len(b"# c\n \n\nb: 2\n"), (7, false));
        assert_eq!(yq_header_len(b"\n \n  # c\n---\na: 1\n"), (13, false));
        // An indented content line is still content, a blank-only line before it is not.
        assert_eq!(yq_header_len(b" \n  a: 1\n"), (2, false));
        assert_eq!(yq_header_len(b"  a: 1\n"), (0, false));
        assert!(is_blank_line(b"  "));
        assert!(is_blank_line(b"\t "));
        assert!(!is_blank_line(b""));
        assert!(!is_blank_line(b" #"));
        assert_eq!(
            header_head_lines(b"# c\r\n \r\n\r\n", false, false).unwrap(),
            ["# c\r", "#  \r", "# \r"]
        );
    }

    #[test]
    fn yq_header_len_stops_at_the_first_content_line() {
        assert_eq!(yq_header_len(b"a: 1\n"), (0, false));
        assert_eq!(yq_header_len(b"# c\n\na: 1\n"), (5, false));
        assert_eq!(yq_header_len(b"---\na: 1\n"), (4, false));
        assert_eq!(yq_header_len(b"--- 42\n"), (3, true));
        assert_eq!(yq_header_len(b"---x\n"), (0, false));
        assert_eq!(yq_header_len(b"%YAML 1.2\n---\n"), (14, false));
        assert_eq!(yq_header_len(b"  \na: 1\n"), (3, false));
        // Only a line that starts `%YAML` is slurped (#6412): `%YAM` and `%YA` reach go-yaml.
        assert_eq!(yq_header_len(b"%YAML 1.2\n"), (10, false));
        assert_eq!(yq_header_len(b"%YAMLL\n"), (7, false));
        assert_eq!(yq_header_len(b"%YAM\n"), (0, false));
        assert_eq!(yq_header_len(b"%YA\n"), (0, false));
        assert_eq!(yq_header_len(b"# only\n"), (7, false));
        assert_eq!(yq_header_len(b"# only"), (6, false));
        assert_eq!(yq_header_len(b"# c\r\na: 1\r\n"), (5, false));
    }

    #[test]
    fn yq_position_preamble_counts_the_lines_yq_slurps_4363() {
        assert_eq!(yq_position_preamble(b"k: 1\n", true), (0, 0));
        assert_eq!(yq_position_preamble(b"# c\nk: 1\n", true), (1, 0));
        assert_eq!(yq_position_preamble(b"\n\nk: 1\n", true), (2, 0));
        assert_eq!(yq_position_preamble(b"  \n\t\nk: 1\n", true), (2, 0));
        assert_eq!(yq_position_preamble(b"  # indented\nk: 1\n", true), (1, 0));
        assert_eq!(yq_position_preamble(b"---\nk: 1\n", true), (1, 0));
        assert_eq!(yq_position_preamble(b"--- \nk: 1\n", true), (1, 0));
        assert_eq!(
            yq_position_preamble(b"%YAML 1.2\n---\nk: 1\n", true),
            (2, 0)
        );
        // Only `%YAML..` is slurped; any other directive is content.
        assert_eq!(
            yq_position_preamble(b"%TAG ! tag:e.com,2000:\n---\nk: 1\n", true),
            (0, 0)
        );
        assert_eq!(yq_position_preamble(b"# c\n  \nk: 1\n", true), (2, 0));
        assert_eq!(
            yq_position_preamble(b"# c\r\n---\r\nk: 1\r\n", true),
            (2, 0)
        );
        // A blank line ending in a lone CR counts when content follows it (#4548).
        assert_eq!(yq_position_preamble(b"\rk: 1\n", true), (0, 0));
        assert_eq!(yq_position_preamble(b"# c\n\r\rk: 1\n", true), (1, 0));
        assert_eq!(yq_position_preamble(b"\r# c\nk: 1\n", true), (2, 0));
        assert_eq!(yq_position_preamble(b"\r--- 5\n", true), (1, 4));
        // Content on the marker line loses the marker and the blanks after it.
        assert_eq!(yq_position_preamble(b"--- 5\n", true), (0, 4));
        assert_eq!(yq_position_preamble(b"---  [1]\n", true), (0, 5));
        assert_eq!(yq_position_preamble(b"# c\n--- a: 1\n", true), (1, 4));
        // A run of bare markers is all preamble (#6349): yq answers line 1 for `k`.
        assert_eq!(yq_position_preamble(b"---\n---\nk: 1\n", true), (2, 0));
        assert_eq!(yq_position_preamble(b"---\n# c\n---\nk: 1\n", true), (3, 0));
        // A comment on the marker line leaves it a header line (#8615).
        assert_eq!(yq_position_preamble(b"--- # c\nk: 1\n", true), (1, 0));
        // Only where yq preprocessed the header (#8615).
        assert_eq!(yq_position_preamble(b"--- # c\nk: 1\n", false), (0, 0));
        assert_eq!(yq_position_preamble(b"---\t#c\n# d\nk: 1\n", true), (2, 0));
        assert_eq!(yq_position_preamble(b"---#c\n", true), (0, 0));
        // `---x` is a plain scalar, not a marker.
        assert_eq!(yq_position_preamble(b"---x\n", true), (0, 0));
        // Nothing but preamble: nothing to renumber.
        assert_eq!(yq_position_preamble(b"# only\n", true), (0, 0));
        assert_eq!(yq_position_preamble(b"\n--- # c\n---\n", true), (1, 0));
        assert_eq!(yq_position_preamble(b"", true), (0, 0));
    }

    #[test]
    fn yq_header_len_rejects_a_long_single_line_document_at_its_first_byte_2811_review() {
        // A document with no header and no line break at all used to
        // cost a full scan of the whole input (`position` looking for a
        // line break that doesn't exist) before concluding there's no
        // header; the rewrite rejects it at the very first byte instead
        // (#2811 review). This only pins the *result*, not the scan
        // bound itself, but any regression back to the old behavior
        // would still return the same `(0, false)` here.
        let long_line = "a".repeat(100_000);
        assert_eq!(yq_header_len(long_line.as_bytes()), (0, false));
        // Deeply indented non-header content also rejects promptly,
        // exercising the `indent_len` walk's non-zero, non-comment exit.
        let indented = format!("{}b: 1\n", " ".repeat(1000));
        assert_eq!(yq_header_len(indented.as_bytes()), (0, false));
    }

    #[test]
    fn header_line_breaks_are_reproduced_verbatim() {
        // Measured against pinned yq (#2795 review): a CRLF/CR source
        // header keeps its own break spelling, unlike every other line
        // break in the output, which is normalized to `\n` (#324). A
        // blank CRLF line in it is `# \r` (#5053, re-measured against
        // v4.53.3: the `\r` is comment text to go-yaml).
        assert_eq!(
            stream(b"# lead\r\n\r\n---\r\na: 1\r\n"),
            "# lead\r\n# \r\n---\r\na: 1"
        );
        assert_eq!(stream(b"# lead\r\ra: 1\r"), "# lead\r\ra: 1");
    }

    /// #7084: behind a byte-order mark the gap between two lines of one head is cut at a `---` marker
    /// line, so the blank lines after the marker are not counted and the ones before it are; text with
    /// no mark keeps them all.
    #[test]
    fn blank_line_between_head_lines_cuts_the_gap_at_a_marker_7084() {
        let text = b"# a\n---\n\n# b\n";
        let (from, to) = (3, 10);
        assert!(!blank_line_between_head_lines(text, from, to, true));
        assert!(blank_line_between_head_lines(text, from, to, false));
        let before = b"# a\n\n---\n# b\n";
        assert!(blank_line_between_head_lines(before, 3, 11, true));
        assert!(blank_line_between_head_lines(before, 3, 11, false));
        // `----`, `---x` and an indented marker are not markers.
        let near = b"# a\n----\n\n# b\n";
        assert!(blank_line_between_head_lines(near, 3, 11, true));
        assert!(is_marker_line(b"---"));
        assert!(is_marker_line(b"--- # c"));
        assert!(!is_marker_line(b"---x"));
        assert!(!is_marker_line(b" ---"));
    }

    /// #7089: behind a byte-order mark, a scalar or flow-collection root joins its own
    /// attached head block directly onto the detached document-head block(s) above it with no
    /// line break (`# c1` / blank / `# c2` / `5` or `{a: 1}` -> `# c1# c2`), while a blank
    /// line before the root, a leading `---`, or text without a mark keeps them separate.
    #[test]
    fn scalar_and_flow_root_glue_attached_head_after_bom_7089() {
        use crate::jq::document::DocumentCursor;

        fn printed(index: &YamlIndex<Vec<u64>>, yaml: &[u8]) -> String {
            let mut out = String::new();
            index
                .root(yaml)
                .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
                .unwrap();
            out
        }

        let cases: [&[u8]; 2] = [b"# c1\n\n# c2\n5\n", b"# c1\n\n# c2\n{a: 1}\n"];
        for yaml in cases {
            let bom = YamlIndex::build_yq_after_bom(yaml).unwrap();
            let first = bom.root(yaml).first_child().expect("a document");
            assert_eq!(DocumentCursor::head_comment_raw(&first), ["# c1# c2"]);
            assert_eq!(DocumentCursor::head_comment(&first), ["c1# c2"]);

            let plain = YamlIndex::build_yq(yaml).unwrap();
            let first_plain = plain.root(yaml).first_child().expect("a document");
            assert_eq!(DocumentCursor::head_comment(&first_plain), ["c1", "", "c2"]);
        }

        let flow_three = b"# c1\n\n# c2\n\n# c3\n{a: 1}\n";
        let bom = YamlIndex::build_yq_after_bom(flow_three).unwrap();
        let first = bom.root(flow_three).first_child().expect("a document");
        assert_eq!(DocumentCursor::head_comment(&first), ["c1", "", "c2# c3"]);
        assert_eq!(printed(&bom, flow_three), "# c1\n\n# c2# c3\n{a: 1}");

        // A blank line before the root detaches `# c2` too: no glue.
        let detached = b"# c1\n\n# c2\n\n{a: 1}\n";
        let bom = YamlIndex::build_yq_after_bom(detached).unwrap();
        let first = bom.root(detached).first_child().expect("a document");
        assert_eq!(DocumentCursor::head_comment(&first), ["c1", "", "c2"]);
        assert_eq!(printed(&bom, detached), "# c1\n\n# c2\n{a: 1}");

        // A leading `---` puts every block on the content node: no glue.
        let marked = b"---\n# c1\n\n# c2\n{a: 1}\n";
        let bom = YamlIndex::build_yq_after_bom(marked).unwrap();
        let first = bom.root(marked).first_child().expect("a document");
        assert_eq!(DocumentCursor::head_comment(&first), ["c1", "", "c2"]);
        assert_eq!(printed(&bom, marked), "# c1\n\n# c2\n{a: 1}");
    }

    #[test]
    fn blank_line_between_counts_crlf_once() {
        // After a standalone comment line a CRLF is a blank line to go-yaml (#5053); after any other
        // line it counts once.
        assert!(blank_line_between(b"# a\r\n# b\r\n", 3, 5));
        assert!(!blank_line_between(b"a: 1 # a\r\n# b\r\n", 8, 10));
        assert!(blank_line_between(b"# a\r\n\r\n# b\r\n", 3, 7));
        assert!(blank_line_between(b"# a\n\n# b\n", 3, 5));
        assert!(!blank_line_between(b"# a\n# b\n", 3, 4));
    }

    #[test]
    fn invalid_utf8_comment_lines_are_skipped_not_fatal() {
        let yaml = b"# \xff\na: 1\n# \xfe\nb: 2\n# \xfd\n\nc: 3\n";
        // The header covers the first line verbatim only when valid
        // UTF-8; here it is not, so nothing leads. `# \xfe` is b's
        // head and `# \xfd` is b's foot; both are skipped the way
        // `line_comment_raw` skips one, and a skipped foot leaves no
        // blank line behind either.
        assert_eq!(stream(yaml), "a: 1\nb: 2\nc: 3");
    }

    #[test]
    fn invalid_utf8_comment_line_sandwiched_by_real_ones_inserts_no_blank_2811_review() {
        // A skipped invalid-UTF-8 line's own line break must not be
        // double-counted: `# a` and `# b` sandwich `# \xff` with no
        // genuine blank line anywhere, so `c`'s head block prints both
        // real lines back to back, exactly as it would with the
        // invalid line simply absent (#2811 review).
        let yaml = b"a: 1\n# a\n# \xff\n# b\nc: 2\n";
        assert_eq!(stream(yaml), "a: 1\n# a\n# b\nc: 2");
    }

    #[test]
    fn a_multi_line_head_block_prints_every_line_at_the_key_indent() {
        // Two adjacent lines are one block; the indentation between
        // the first line's end and the second's start is not a blank
        // line (`blank_line_between` steps over it).
        assert_eq!(
            stream(b"a:\n  b: 1\n  # m1\n  # m2\n  c: 2\n"),
            "a:\n  b: 1\n  # m1\n  # m2\n  c: 2"
        );
        assert_eq!(
            stream(b"a: 1\n# m1\n# m2\nb: 2\n"),
            "a: 1\n# m1\n# m2\nb: 2"
        );
    }
}

/// #4939: the U+2028/U+2029 prefilter looks at the scalar's own bytes, not at the rest of the
/// document buffer it sits in (a scan to the end of the buffer made `sort_by` over N block
/// records O(N^2)).
#[test]
fn test_may_hold_unicode_line_separator_scans_only_the_scalar_span_4939() {
    let text = b"a: xy\nb: 'p'\nc: \xe2\x80\xa8\n";
    let plain = YamlString::Unquoted {
        text,
        start: 3,
        end: 5,
        base_indent: 0,
        json_sourced: false,
        yq_numbers: false,
    };
    let single = YamlString::SingleQuoted { text, start: 9 };
    assert!(!plain.may_hold_unicode_line_separator());
    assert!(!single.may_hold_unicode_line_separator());

    // The same scalars, with the separator inside their own span.
    let text = b"a: x\xe2\x80\xa8y\nb: '\xe2\x80\xa9'\n";
    let plain = YamlString::Unquoted {
        text,
        start: 3,
        end: 8,
        base_indent: 0,
        json_sourced: false,
        yq_numbers: false,
    };
    let single = YamlString::SingleQuoted { text, start: 12 };
    assert!(plain.may_hold_unicode_line_separator());
    assert!(single.may_hold_unicode_line_separator());
}
/// #8327: `uncons_cursors` walks the same members as `uncons`, key and value being the values
/// of the cursors it hands out, on a plain mapping, anchors and aliases, a complex key, a merge
/// key (the `Merged` fields) and an empty mapping.
#[test]
fn uncons_cursors_agrees_with_uncons_member_by_member_8327() {
    use crate::jq::document::{DocumentCursor, DocumentFields};
    let docs = [
        "a: 1\nb: [1, 2]\nc: {d: x}\n",
        "a: &x {k: 1}\nb: *x\nc: &y 2\nd: *y\n",
        "? [1, 2]\n: v\n? {k: 1}\n: w\nz: 0\n",
        "base: &b {a: 1, b: 2}\nm:\n  <<: *b\n  b: 3\n  c: 4\n",
        "\"a\\nb\": 1\n'q''r': 2\n? |\n  lit\n: 3\n",
        "{}\n",
    ];
    for doc in docs {
        let index = YamlIndex::build(doc.as_bytes()).unwrap();
        let root = index.root(doc.as_bytes());
        let mut checked = 0;
        // Every mapping of the document, the root included.
        let mut stack = vec![root];
        while let Some(c) = stack.pop() {
            let value = c.value();
            if let Some(mut f) = value.as_object() {
                let mut g = f.clone();
                loop {
                    let a = DocumentFields::uncons(&f);
                    let b = DocumentFields::uncons_cursors(&g);
                    let (Some((field, rest_a)), Some((key_cursor, value_cursor, rest_b))) = (a, b)
                    else {
                        assert!(
                            DocumentFields::uncons(&f).is_none()
                                && DocumentFields::uncons_cursors(&g).is_none(),
                            "one walk ended before the other: {doc:?}"
                        );
                        break;
                    };
                    assert!(field.key_cursor.same_node(&key_cursor), "{doc:?}");
                    assert!(field.value_cursor.same_node(&value_cursor), "{doc:?}");
                    // Not the `Debug` text whole: an alias's carries a cursor, and a cursor's
                    // carries the walker's cache. The key's string and the value's kind.
                    let kind = |v: &YamlValue<'_>| {
                        let d = format!("{v:?}");
                        d.split(['(', '{', ' ']).next().unwrap_or("").to_string()
                    };
                    assert_eq!(
                        field.key.key_string(),
                        key_cursor.value().key_string(),
                        "{doc:?}"
                    );
                    assert_eq!(kind(&field.key), kind(&key_cursor.value()), "{doc:?}");
                    assert_eq!(kind(&field.value), kind(&value_cursor.value()), "{doc:?}");
                    stack.push(value_cursor);
                    checked += 1;
                    f = rest_a;
                    g = rest_b;
                }
            } else if let Some(e) = value.as_array() {
                let mut rest = e;
                while let Some((child, next)) = rest.uncons_cursor() {
                    stack.push(child);
                    rest = next;
                }
            }
        }
        assert!(checked > 0 || doc.starts_with('{'), "{doc:?}");
    }
}

/// The mapping `name` holds in `mapping`.
fn field_8670<'a>(mapping: YamlCursor<'a, Vec<u64>>, name: &str) -> YamlCursor<'a, Vec<u64>> {
    for field in YamlFields::raw(mapping.first_child()) {
        if field.key().key_string() == name {
            return field.value_cursor();
        }
    }
    panic!("no field {name}")
}

/// A chain of `depth` nested mappings under `a`, each merging `m` and holding one complex key
/// that holds a mapping, ending in `last` (gen.py of #8670, one key a level).
fn merge_chain_8670(depth: usize, last: &str) -> String {
    let mut doc = String::from("m: &m {q: 1}\ns: &s 1\na:\n");
    for level in 1..=depth {
        let indent = "  ".repeat(level);
        doc.push_str(&alloc::format!(
            "{indent}<<: *m\n{indent}? {{x: [1, {{z: 3}}]}}\n{indent}: {level}\n{indent}n:\n"
        ));
    }
    doc.push_str(&"  ".repeat(depth + 1));
    doc.push_str(last);
    doc.push('\n');
    doc
}

/// The writer checks each merged mapping of the chain outermost first, as it reaches them,
/// with one `MergeWalk` for the result: what an outer walk cleared is not walked again, so the
/// walks cost the chain's size, not the square of its depth (#8670).
#[test]
fn merge_source_walks_of_a_nested_chain_are_linear_8670() {
    for (spec, depth) in [(true, 10), (true, 40), (false, 10), (false, 40)] {
        let yaml = merge_chain_8670(depth, "end: 1");
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let doc = index.root(yaml.as_bytes()).first_child().unwrap();
        let mut walked = MergeWalk::default();
        merge_walk_count::take();
        let mut mapping = field_8670(doc, "a");
        for _ in 0..depth {
            assert_eq!(first_refused_merge_source(mapping, spec, &mut walked), None);
            mapping = field_8670(mapping, "n");
        }
        // Each level's mapping, its key's mapping and the `{z: 3}` in it, the last level's
        // `{end: 1}`, and under the spec flag `m` once (the default reading walks a source's
        // members, not the source). Walking each level afresh would cost the square of `depth`.
        let sources = usize::from(spec);
        assert_eq!(
            merge_walk_count::take(),
            3 * depth + 1 + sources,
            "spec {spec} depth {depth}"
        );
        // Only the chain's levels merge, so only they are recorded.
        assert_eq!(walked.cleared.len(), depth, "spec {spec} depth {depth}");
    }
}

/// A refusal at the bottom of the chain is still named by the outermost walk, and by each inner
/// one after a walk that cleared nothing (#8670).
#[test]
fn a_refusal_deep_in_a_merged_chain_is_still_found_8670() {
    let yaml = merge_chain_8670(5, "<<: *s");
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let doc = index.root(yaml.as_bytes()).first_child().unwrap();
    let mut walked = MergeWalk::default();
    let mut mapping = field_8670(doc, "a");
    for _ in 0..5 {
        assert_eq!(
            first_refused_merge_source(mapping, true, &mut walked).as_deref(),
            Some("!!int")
        );
        mapping = field_8670(mapping, "n");
    }
}

/// Under the default reading a source's own `<<` is an ordinary member where the source is
/// merged, but a merge where the source is written in place: walking it as a source does not
/// clear it (#8670).
#[test]
fn a_walked_merge_source_is_not_a_cleared_mapping_8670() {
    let yaml = "s: &s 1\nm: &m {<<: *s, q: 1}\nx: {<<: *m}\n";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let doc = index.root(yaml.as_bytes()).first_child().unwrap();
    let mut walked = MergeWalk::default();
    assert_eq!(
        first_refused_merge_source(field_8670(doc, "x"), false, &mut walked),
        None
    );
    assert_eq!(
        first_refused_merge_source(field_8670(doc, "m"), false, &mut walked).as_deref(),
        Some("!!int")
    );
}

#[test]
fn collect_merged_members_and_empty_merge_slot_8482() {
    let yaml = "a: &a {k: 1}\nb: &b {k: 2, j: 5}\nm:\n  <<: []\n  <<: [*a, *b]\n  z: 3\n";
    let index = YamlIndex::build(yaml.as_bytes()).unwrap();
    let doc = index.root(yaml.as_bytes()).first_child().unwrap();
    let members = collect_merged_members(doc);
    assert_eq!(members.len(), 2);
    let (_, mappings) = collect_merge_info(doc);
    assert_eq!(mappings.len(), 1);
    assert!(matches!(
        mappings[0].slots.first(),
        Some(crate::jq::MergedSlot::Own(name)) if name == "<<"
    ));
}

#[test]
fn block_scalar_owner_indent_edge_cases_8822() {
    let own_parent = |doc: &str| {
        let bytes = doc.as_bytes();
        let pos = bytes.iter().position(|&b| b == b'|').unwrap();
        YamlString::own_line_header_parent_indent(bytes, pos)
    };
    let same_line = |doc: &str| {
        let bytes = doc.as_bytes();
        let pos = bytes.iter().position(|&b| b == b'|').unwrap();
        YamlString::compute_key_indent(bytes, pos)
    };

    // 1. Multi-word plain keys ending with `&...:` or `!...:`.
    assert_eq!(same_line("- a &b: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- hello !: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- a !tag: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- a &b !c: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- ? k\n  : a &b: |2-\n      x\n    c: 1\n"), 4);
    assert_eq!(own_parent("- a &b:\n    |2-\n     x\n  c: 1\n"), Some(2));
    assert_eq!(own_parent("- a !tag:\n    |2-\n     x\n  c: 1\n"), Some(2));

    // 2. Colon-ending tag properties vs anchored/tagged empty keys.
    assert_eq!(same_line("- !tag: |2-\n   x\n"), 0);
    assert_eq!(same_line("- !!str: |2-\n   x\n"), 0);
    assert_eq!(same_line("- &a !tag: |2-\n   x\n"), 0);
    assert_eq!(same_line("- !tag: &a |2-\n   x\n"), 0);
    assert_eq!(same_line("- &a: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- !tag : |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- ? !tag: |2-\n     x\n  : 1\n"), 2);
    assert_eq!(own_parent("- ? !tag:\n  |2-\n     x\n  : 1\n"), Some(2));
    assert_eq!(own_parent("- !tag:\n  |2-\n   x\n"), Some(0));
    assert_eq!(own_parent("k:\n  !tag:\n  |2-\n   x\n"), Some(0));
    assert_eq!(own_parent("k:\n  !tag: |2-\n   x\n"), Some(0));

    // 3. Flow-collection keys containing quoted `#`.
    assert_eq!(same_line("- [\"a # b\"]: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- {\"x # y\": 1}: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- ['it''s # ok']: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- [1,\"a # b\"]: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- {\"a\":\"b # c\"}: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- {:\"b # c\"}: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- { :\"b # c\"}: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- [a, {:\"b # c\"}]: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(same_line("- &k [\"a # b\"]: |2-\n    x\n  c: 1\n"), 2);
    assert_eq!(own_parent("- a [\"b # c\"]:\n  |2-\n   x\n"), Some(0));
    assert_eq!(
        own_parent("- [\"a # b\"]:\n    |2-\n     x\n  c: 1\n"),
        Some(2)
    );

    // 4. Own-line block scalar below `--- - a:` / `--- - ?` / `--- - -` (post-gluing form).
    assert_eq!(own_parent("--- - a:\n    |2-\n     x\n"), Some(2));
    assert_eq!(own_parent("--- - ?\n  |2-\n     x\n  : 1\n"), Some(2));
    assert_eq!(own_parent("--- - -\n    |2-\n     x\n"), Some(2));
    assert_eq!(own_parent("---  - a:\n    |2-\n     x\n"), Some(2));
    assert_eq!(own_parent("--- -  a:\n    |2-\n      x\n"), Some(3));
    assert_eq!(own_parent("--- a:\n  |2-\n   x\n"), Some(0));
    assert_eq!(own_parent("  ---\n  |2-\n   x\n"), Some(0));

    // 5. Properties-only line between explicit `?` and own-line block scalar.
    assert_eq!(own_parent("- ?\n    &a\n    |2-\n     x\n  : 1\n"), Some(2));
    assert_eq!(
        own_parent("- ?\n    !tag:\n    |2-\n     x\n  : 1\n"),
        Some(2)
    );

    // Anchored empty keys (`- &a: |2-`, `- !t &b: |2-`, `&a: |2-`) must not consume `:` as
    // part of the anchor name in `skip_properties_and_whitespace` (#8822).
    assert_eq!(
        first_doc_json(b"- &a: |2-\n    x\n  c: 1\n"),
        r#"[{"":"x","c":1}]"#
    );
    assert_eq!(
        first_doc_json(b"- !t &b: |2-\n    x\n  c: 1\n"),
        r#"[{"":"x","c":1}]"#
    );
    assert_eq!(first_doc_json(b"&a: |2-\n  x\n"), r#"{"":"x"}"#);
    assert_eq!(
        first_doc_json(b"- &k [\"a # b\"]: |2-\n    x\n  c: *k\n"),
        r#"[{"":"x","c":["a # b"]}]"#
    );
    assert_eq!(
        first_doc_json(b"- &k \"a # b\": |2-\n    x\n  c: 1\n"),
        r#"[{"a # b":"x","c":1}]"#
    );
}
