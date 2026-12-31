use super::super::m2_gate::can_use_m2_streaming;
use super::*;

/// Where an input is cut, and whether two tokens scan in the text after a marker (#8907).
#[test]
fn document_cuts_and_the_two_token_lookahead_8907() {
    assert_eq!(document_cuts(b"a\n---\nb\n"), [2]);
    assert_eq!(document_cuts(b"a\n...\n# c\n--- b\n"), [2]);
    assert_eq!(document_cuts(b"---\na\n---\n---\n"), [6, 10]);
    assert_eq!(document_cuts(b"--- a\n---x\n--- b\n"), [11]);
    assert_eq!(document_cuts(b"%YAML 1.2\n# c\n---\nb\n"), [] as [usize; 0]);
    for text in [
        "'a' 'b' ",
        "&a !t ",
        "[&a,",
        "}]",
        "- ",
        "? ",
        "k: ",
        "|\n  t\n- ",
        "%YAML 1.2\n---\n",
        "---\n&q ",
        "[a, ",
    ] {
        assert!(two_tokens_scan(format!("\n{text}").as_bytes()), "{text:?}");
    }
    for text in [
        "",
        "# c\n\n",
        "\"x\\\"y\" ",
        "\"x\\",
        "'it''s' ",
        "&a ",
        "&a",
        "[",
        "|\n  t\n",
        ">",
        "%TAG",
        "foo\nbar",
        "a # c\n",
    ] {
        assert!(!two_tokens_scan(format!("\n{text}").as_bytes()), "{text:?}");
    }
}

/// #7028: yq's test for "the name already has an extension" is `\.[a-zA-Z0-9]+$`, not
/// `Path::extension`; the rows are the shapes that tell the two apart, captured from yq v4.53.3.
#[test]
fn test_split_exp_name_extension_is_a_dot_then_ascii_letters_or_digits_at_the_end_7028() {
    for kept in [
        "x.txt", "x.yml", "x.YML", "x.1", "x.A1b2", "x.tar.gz", "x..yml", "a/b.c", ".h1",
    ] {
        assert!(split_exp_name_has_extension(kept), "{kept}");
    }
    for appended in [
        "", ".", "x", "x1", "0", "x.", "x.txt.", "x.a-b", "x.a_b", "x.a b", "x.\u{e9}", "x.$",
        "x/.a-b", "\u{e9}",
    ] {
        assert!(!split_exp_name_has_extension(appended), "{appended:?}");
    }
}

/// #7029: the directory a `--split-exp` file is made in is Go's `filepath.Dir` of the name: its last
/// element dropped and the rest cleaned lexically (`.` and `x/..` folded, `..` above the root
/// dropped, a leading `..` kept), `.` when nothing is left.
#[cfg(unix)]
#[test]
fn test_split_exp_directory_is_the_lexically_cleaned_parent_7029() {
    for (name, want) in [
        ("x.yml", "."),
        ("./x.yml", "."),
        ("d/x.yml", "d"),
        ("a//b/x.yml", "a/b"),
        ("a/./b/x.yml", "a/b"),
        ("a/b/../c/x.yml", "a/c"),
        ("a/../x.yml", "."),
        ("d/../x.yml", "."),
        ("../x.yml", ".."),
        ("../../out/x.yml", "../../out"),
        ("a/../../x.yml", ".."),
        ("/x.yml", "/"),
        ("/a/x.yml", "/a"),
        ("/../x.yml", "/"),
        ("/a/../../x.yml", "/"),
        ("d/.yml", "d"),
        ("d/x/.yml", "d/x"),
    ] {
        assert_eq!(
            split_exp_directory(name),
            std::path::PathBuf::from(want),
            "{name}"
        );
    }
}

/// #7028: the extension follows the resolved output format, `json` and `properties` for those two
/// encoders and `yml` for every other.
#[test]
fn test_split_exp_file_name_appends_the_formats_extension_7028() {
    use OutputFormat::*;
    for (format, want) in [
        (Yaml, "x1.yml"),
        (Json, "x1.json"),
        (Props, "x1.properties"),
        (Auto, "x1.yml"),
        (Shell, "x1.yml"),
        (Csv, "x1.yml"),
        (Tsv, "x1.yml"),
        (Lua, "x1.yml"),
        (Xml, "x1.yml"),
        (Kyaml, "x1.yml"),
        (Toml, "x1.yml"),
        (Ini, "x1.yml"),
        (Hcl, "x1.yml"),
        (Base64, "x1.yml"),
        (Uri, "x1.yml"),
    ] {
        assert_eq!(split_exp_file_name("x1", format), want, "{format:?}");
    }
    assert_eq!(split_exp_file_name("x1.txt", Json), "x1.txt");
    assert_eq!(split_exp_file_name("x1.", Json), "x1..json");
    assert_eq!(split_exp_file_name("", Yaml), ".yml");
}

/// #6335: the writer numbers a repeated key's earlier entries by position among that key's
/// shadows (also under a sort, which is stable), numbers nothing when the tree kept no
/// spelling, and refuses to number a key whose kept leaves are a different count from the
/// shadows the mapping holds, since position would then attach another entry's spelling.
#[test]
fn test_object_entries_number_a_keys_shadows_by_position_6335() {
    let mut obj = ObjectMap::default();
    for (key, value) in [
        ("a", OwnedValue::Null),
        ("b", OwnedValue::Int(1)),
        ("a", OwnedValue::Null),
        ("a", OwnedValue::Int(2)),
    ] {
        obj.push_occurrence(key.to_string(), value);
    }
    let leaves = |count: usize| {
        let spelled = CommentTree::leaf(NodeMeta::empty().with_spelling(Some(String::new())));
        IndexMap::from([("a".to_string(), vec![spelled; count])])
    };
    let tree_with = |count: usize| {
        let mut keys = IndexMap::new();
        succinctly::jq::eval_generic::KeyMeta::record_shadows(&mut keys, leaves(count));
        CommentTree::object(NodeMeta::empty(), IndexMap::new(), keys)
    };
    let numbered = |tree: &CommentTree, sort_keys: bool| -> Vec<(String, bool, usize)> {
        ObjectEntries::of(&obj, tree, sort_keys)
            .map(|(k, _, live, ordinal, _)| (k.to_owned(), live, ordinal))
            .collect()
    };
    let entry = |k: &str, live: bool, ordinal: usize| (k.to_string(), live, ordinal);

    // Two shadows of `a`, two leaves kept: the n-th shadow is the n-th leaf.
    assert_eq!(
        numbered(&tree_with(2), false),
        [
            entry("a", false, 0),
            entry("b", true, 0),
            entry("a", false, 1),
            entry("a", true, 0),
        ]
    );
    assert_eq!(
        numbered(&tree_with(2), true),
        [
            entry("a", false, 0),
            entry("a", false, 1),
            entry("a", true, 0),
            entry("b", true, 0),
        ]
    );
    // One leaf kept for two shadows: not aligned, so neither is numbered.
    assert_eq!(
        numbered(&tree_with(1), false)
            .iter()
            .map(|(_, _, ordinal)| *ordinal)
            .collect::<Vec<_>>(),
        [usize::MAX, 0, usize::MAX, 0]
    );
    // A tree that kept no spelling has nothing to find, so nothing is numbered.
    assert!(numbered(&CommentTree::empty(), false)
        .iter()
        .all(|(_, _, ordinal)| *ordinal == 0));
    // A misaligned or absent leaf is the empty tree, never another entry's.
    assert!(tree_with(1)
        .shadow_field("a", usize::MAX)
        .meta()
        .spelling()
        .is_none());
}

/// #2004: `stream_maybe_colored` writes the colorized results before the first NUL and
/// stops, which is only sound if that is the same text as the corresponding leading slice
/// of the whole colored render. The colorizer resets its lexer state at every result
/// boundary, so it is -- including for results that open a span another result closes.
#[test]
fn test_colorize_yaml_prefix_at_a_boundary_is_a_prefix_of_the_whole_2004() {
    // Each case is the results, in order; the buffer is their concatenation (no terminator
    // byte between them) and a boundary is recorded where each one ends.
    for results in [
        vec!["hello", "\"world\"", "x"],
        vec!["a: 1\n", "b: 2\n", "- foo\n", "bar: 1\n"],
        vec!["- foo\n", "bar: 1"],
        vec!["\"quoted \\\" escape\": v\n", "k: 'it''s'\n"],
    ] {
        let buf = results.concat();
        let boundaries: Vec<usize> = results
            .iter()
            .scan(0, |end, r| {
                *end += r.len();
                Some(*end)
            })
            .collect();
        for terminator in [Terminator::Nul, Terminator::Newline, Terminator::None] {
            let whole = colorize_yaml_in_pieces(&buf, terminator, &boundaries, &[]);
            for k in 1..=boundaries.len() {
                let prefix = colorize_yaml_in_pieces(
                    &buf[..boundaries[k - 1]],
                    terminator,
                    &boundaries[..k],
                    &[],
                );
                assert!(
                    whole.starts_with(&prefix),
                    "{results:?} {terminator:?} k={k}\nprefix: {prefix:?}\nwhole:  {whole:?}"
                );
            }
        }
    }
}

/// #5357: a text holds no content when it is blank lines, `#` comment lines and at most one
/// `---` line; anything else (content, a second marker, a directive, a `...`, a tab, a `\r`) keeps
/// the route it had.
#[test]
fn test_holds_no_content_5357() {
    for yes in [
        "\n",
        "\n\n",
        "  \n",
        "---",
        "---\n",
        "--- \n",
        "\n---\n\n",
        "# c",
        "# c\n",
        "  # c\n",
        "# c\n\n---\n# d\n",
    ] {
        assert!(holds_no_content(yes.as_bytes()), "{yes:?}");
    }
    for no in [
        "a: 1\n",
        "---\n---\n",
        "--- 5\n",
        "---\na: 1\n",
        "...\n",
        "%YAML 1.2\n---\n",
        "\t\n",
        "\r\n",
        "# c\n\r\n",
        "  ---\n",
        "----\n",
        "- x\n",
    ] {
        assert!(!holds_no_content(no.as_bytes()), "{no:?}");
    }
    // #8817: Unicode line breaks end comment lines here too, so `# c<BRK>k: 1` has content
    // while `# c<BRK>\n` and `---<BRK># c\n` remain header-only / content-free.
    for brk in ["\u{0085}", "\u{2028}", "\u{2029}"] {
        assert!(holds_no_content(format!("# c{brk}\n").as_bytes()));
        assert!(holds_no_content(format!("---{brk}# c\n").as_bytes()));
        assert!(!holds_no_content(format!("# c{brk}k: 1\n").as_bytes()));
        assert!(!holds_no_content(format!("---\n# c{brk}k: 1\n").as_bytes()));
        assert!(!holds_no_content(format!("---{brk}---\n").as_bytes()));
        assert!(is_header_only(format!("# c{brk}\n").as_bytes()));
        assert!(!is_header_only(format!("# c{brk}k: 1\n").as_bytes()));
        assert!(!is_header_only(format!("  # c{brk}k: 1\n").as_bytes()));
    }
}

/// #5357: only a BOM-prefixed source with no content is rewritten, to the line break the header
/// route prints as a blank line, and then it is no longer read as a mark-led source.
#[test]
fn test_settle_bom_source_5357() {
    assert_eq!(
        settle_bom_source(b"---\n".to_vec(), true),
        (b"\n".to_vec(), false)
    );
    assert_eq!(
        settle_bom_source(b"# c\n".to_vec(), true),
        (b"\n".to_vec(), false)
    );
    // Content keeps its bytes and its mark.
    assert_eq!(
        settle_bom_source(b"a: 1\n".to_vec(), true),
        (b"a: 1\n".to_vec(), true)
    );
    // No mark: nothing changes, whatever the text.
    assert_eq!(
        settle_bom_source(b"---\n".to_vec(), false),
        (b"---\n".to_vec(), false)
    );
    // Nothing at all is not rewritten (the synthesized empty document is the reader's).
    assert_eq!(settle_bom_source(Vec::new(), true), (Vec::new(), true));
    // #8804: disallowed control characters keep their bytes and mark so `build_yq_after_bom`
    // rejects them rather than collapsing the file to `\n`.
    assert_eq!(
        settle_bom_source(b"# \x01\n".to_vec(), true),
        (b"# \x01\n".to_vec(), true)
    );
    assert_eq!(
        settle_bom_source("---\n# \u{fffe}\n".as_bytes().to_vec(), true),
        ("---\n# \u{fffe}\n".as_bytes().to_vec(), true)
    );
}

/// #8127: the texts yq's YAML decoder reads no document from when no header is set aside, and
/// the ones it reads one from or fails on (captured from yq v4.53.3 as a later `ea` file).
#[test]
fn test_yaml_reads_no_document_8127() {
    for none in [
        "",
        "\n\n",
        "   ",
        "\r\n\r\n",
        "#",
        "# c",
        "  # c\n\n# d\n",
        "#a\r#b\r",
        "# c\t\n",
        "# c\n\t# d\n",
        "# c\n \t\n# d",
        "\u{85}",
        "# c\u{2028}  \n# d",
        "# \u{7f}\u{90}\u{feff}\u{1f600}\n",
    ] {
        assert!(yaml_reads_no_document(none.as_bytes()), "{none:?}");
    }
    for other in [
        "---\n",
        "# c\n---\n",
        "~\n",
        "null",
        "...\n",
        "%YAML 1.1\n",
        "a: 1\n",
        "\u{a0}# c\n",
        "# c\u{2028}b: 1\n",
        "\t\n",
        "\t# c\n",
        "\n\t# c\n",
        "# c\n\t\n",
        "# c\n\t\n \n",
        "# c\u{2029}\t# d",
        "# \u{1}\n",
        "# c\n\u{c}\n",
        "# \u{ffff}\n",
    ] {
        assert!(!yaml_reads_no_document(other.as_bytes()), "{other:?}");
    }
    assert!(!yaml_reads_no_document(b"# \xff\n"));
    // A second byte-order mark, the reader having dropped the first.
    for none in ["\u{feff}", "\u{feff}# c\n", "\u{feff}  # c", "\u{feff}\n\n"] {
        assert!(yaml_reads_no_document(none.as_bytes()), "{none:?}");
    }
    for other in [
        "\u{feff}\n# c\n",
        "\u{feff}# c\u{2028}",
        "\u{feff}\u{feff}",
        "\u{feff}a: 1\n",
    ] {
        assert!(!yaml_reads_no_document(other.as_bytes()), "{other:?}");
    }
}

/// #8154: the later `ea` files yq v4.53.3 prints as the empty line of a document with no
/// content, and texts that keep the header route.
#[test]
fn test_holds_one_bare_marker_document_8154() {
    for one in [
        "---",
        "---\n",
        "--- \t",
        "---\r\n",
        "--- # c\n",
        "---\t#c",
        "\n  \n---\n\n",
        "# c\n---\n  # d\n",
        "# c\r\n--- # d\r\n",
        "--- #c\r",
        "---\r\n# c\t\r\n",
        "--- # \u{7f}\u{90}\u{a0}\u{1f600}\n",
    ] {
        assert!(holds_one_bare_marker_document(one.as_bytes()), "{one:?}");
    }
    for other in [
        "",
        "\n",
        "# c\n",
        "---\n---\n",
        "---\na: 1\n",
        "--- a\n",
        "--- &a\n",
        "--- !!str\n",
        "--- ~\n",
        "--- |\n",
        "---#c\n",
        "----\n",
        " ---\n",
        "\t---\n",
        "---\n\t\n",
        "---\n...\n",
        "...\n",
        "%YAML 1.2\n---\n",
        "---\r---\r",
        "---\r\r\n",
        "--- #c\r---\ra: 1\n",
        "---\n# c\r---\n",
        "---\n# c\ra: 1\n",
        "--- # c\ra: 1",
        "# c\ra: 1\n---\n",
        "---\r# c\n",
        "---\n# c\u{85}a: 1\n",
        "---\n# c\u{2028}b: 2\n",
        "--- # c\u{2029}b: 2\n",
        "# c\u{2028}a: 1\n---\n",
        "---\n# c\u{2028}\n",
        "---\n# \0\n",
        "---\n# \u{1}\n",
        "# \u{7}\n---\n",
        "--- #\u{c}\n",
        "---\n# \u{fffe}\n",
        "---\n# \u{ffff}\n",
    ] {
        assert!(
            !holds_one_bare_marker_document(other.as_bytes()),
            "{other:?}"
        );
    }
    // Not UTF-8.
    assert!(!holds_one_bare_marker_document(b"---\n# \xff\n"));
    assert!(!holds_one_bare_marker_document(b"--- # \xc3\n"));
}

/// #8178: the later `ea` files read with no header, and the ones that keep their route.
#[test]
fn test_reads_alike_with_no_header_8178() {
    for alike in [
        "b: 2\n",
        "# c\nb: 2\n",
        "--- # c\nb: 2\n",
        "# c\n---\nb: 2\n",
        "%YAML 1.1\n---\nb: 2\n",
        "--- c\n",
        "---\t|\n  t\n",
        "  # c\r\nb: 2\r\n",
        "b: 2\n---\n---\nc: 3\n",
        "---\n",
        "# c\n--- # d\n",
    ] {
        assert!(
            reads_alike_with_no_header(alike.as_bytes(), true),
            "{alike:?}"
        );
    }
    // #8201: a blank line ahead of the content, under `--unwrapScalar=false` too.
    for blank in ["\nb: 2\n", "# c\n\nb: 2\n", "---\n  \nb: 2\n", "\n--- c\n"] {
        for unwrapped in [true, false] {
            assert!(
                reads_alike_with_no_header(blank.as_bytes(), unwrapped),
                "{blank:?}"
            );
        }
    }
    // #8201: more than one marker ahead of the content.
    for markers in [
        "---\n---\nb: 2\n",
        "---\n\n---\nb: 2\n",
        "--- # c\n--- d\n",
        "# x\n---\n# y\n---\nb: 2\n",
    ] {
        assert!(
            reads_alike_with_no_header(markers.as_bytes(), true),
            "{markers:?}"
        );
    }
    assert!(reads_alike_with_no_header(b"---\n\n---\nb: 2\n", false));
    assert!(!reads_alike_with_no_header(b"# x\n---\n---\nb: 2\n", false));
    assert!(!reads_alike_with_no_header(b"--- # c\n--- d\n", false));
    assert!(!reads_alike_with_no_header(
        b"---\n# y\n\n---\nb: 2\n",
        true
    ));
    assert!(!reads_alike_with_no_header(
        b"---\n%YAML 1.1\n---\nb: 2\n",
        true
    ));
    // One marker keeps its directive.
    assert!(reads_alike_with_no_header(b"%YAML 1.1\n---\nb: 2\n", true));
    for other in [
        "",
        "# c\n",
        "%YAML 1.1\n---\n",
        "# c\n...\n---\nb: 2\n",
        "  ---\nb: 2\n",
        "\tb: 2\n",
        "# c\n\t# d\nb: 2\n",
        "# c\rb: 2\n",
        "\u{feff}b: 2\n",
        "# c\u{2028}b: 2\n",
        "# \u{1}\nb: 2\n",
    ] {
        assert!(
            !reads_alike_with_no_header(other.as_bytes(), true),
            "{other:?}"
        );
    }
    assert!(!reads_alike_with_no_header(b"# \xff\nb: 2\n", true));
}

/// #8178: shapes the no-header reading mangles, which keep the header route.
#[test]
fn test_later_file_shapes_kept_on_the_header_route_8178() {
    assert!(!reads_alike_with_no_header(b"# h\n- # c\n  1\n", true));
    assert!(!reads_alike_with_no_header(b"-\t#c\n", true));
    assert!(reads_alike_with_no_header(b"# h\n- 1 # c\n", true));
    assert!(reads_alike_with_no_header(b"# h\n-# c\n", true));
    for repeat in [
        "b: 2\nb: 3\n",
        "b: |\n&a b: 2\n",
        "!!str b: 1\n\"b\": 2\n",
        "'b':\nb:\t1\n",
        "b: 1\n---\nc: 1\nc: 2\n",
    ] {
        assert!(may_repeat_a_root_key(repeat.as_bytes()), "{repeat:?}");
    }
    for once in [
        "b: 2\nc: 3\n",
        "b: 2\n---\nb: 3\n",
        "b:\n  c: 1\n  c: 2\n",
        "# b: 1\nb: 2\n- b: 1\n%b: 1\n",
        "b\nb\n",
        "",
    ] {
        assert!(!may_repeat_a_root_key(once.as_bytes()), "{once:?}");
    }
    assert!(may_repeat_a_root_key(b"b: \xff\n"));
}

/// #5357: the reader reports a dropped mark for YAML that still holds a document, and only then.
#[test]
fn test_the_reader_reports_a_dropped_bom_5357() {
    let read = |bytes: &[u8], format: InputFormat, front_matter: bool| {
        empty_input_reads_as(bytes.to_vec(), format, &[], 0, front_matter, true)
            .map(|(bytes, _format, synthesized, had_bom)| (bytes, synthesized, had_bom))
    };
    let bom = "\u{feff}---\na: 1\n".as_bytes();
    assert_eq!(
        read(bom, InputFormat::Yaml, false),
        Some((b"---\na: 1\n".to_vec(), false, true))
    );
    // No mark, no flag.
    assert_eq!(
        read(b"---\na: 1\n", InputFormat::Yaml, false),
        Some((b"---\na: 1\n".to_vec(), false, false))
    );
    // JSON keeps its mark (yq refuses it), and `--front-matter` keeps the header model.
    assert_eq!(
        read(bom, InputFormat::Json, false).map(|r| r.2),
        Some(false)
    );
    assert_eq!(read(bom, InputFormat::Yaml, true).map(|r| r.2), Some(false));
    // A file of only the mark is the synthesized empty document, which has no mark to report.
    assert_eq!(
        read("\u{feff}".as_bytes(), InputFormat::Yaml, false),
        Some((b"\n".to_vec(), true, false))
    );
}

/// Colors `yaml` through [`YamlColorizer`] in pieces: a piece ends at every one of `cuts`
/// and every one of `boundaries`, and a result ends at each of the latter.
fn colorize_yaml_in_pieces(
    yaml: &str,
    terminator: Terminator,
    boundaries: &[usize],
    cuts: &[usize],
) -> String {
    let mut events: Vec<(usize, bool)> = boundaries.iter().map(|&b| (b, true)).collect();
    events.extend(cuts.iter().map(|&c| (c, false)));
    events.sort_unstable();
    let mut colorizer = YamlColorizer::default();
    let mut result = String::new();
    let mut start = 0;
    for (pos, ends_result) in events {
        colorizer.push_str(&yaml[start..pos], &mut result);
        start = pos;
        if ends_result {
            colorizer.boundary(terminator, &mut result);
        }
    }
    colorizer.push_str(&yaml[start..], &mut result);
    colorizer.finish(&mut result);
    result
}

/// #808: a streamed render reaches the colorizer in whatever pieces the streamers write, so
/// coloring it piecewise must give the bytes coloring it whole does. The cases a piece can
/// end inside: a list marker's lookahead (held until its line or result answers it), a
/// nested marker, a quoted scalar and an escape.
#[test]
fn test_yaml_colorizer_output_is_independent_of_chunking_808() {
    for (yaml, boundaries) in [
        ("- a: 1\n  b: 2\n- - x: 'it''s'\n  - 3\n", &[][..]),
        ("- foobar: 1", &[5][..]),
        ("- foo\nbar: 1\n", &[6, 13][..]),
        ("key: \"a\\\"b\"\n- \"q: x\"\n- k\\: v\n- ", &[][..]),
        ("\"k\": v\n-", &[7][..]),
        ("é: ü\n- ö", &[][..]),
    ] {
        for terminator in [Terminator::Nul, Terminator::Newline, Terminator::None] {
            let whole = colorize_yaml_in_pieces(yaml, terminator, boundaries, &[]);
            let char_ends: Vec<usize> = yaml.char_indices().map(|(i, _)| i).skip(1).collect();
            assert_eq!(
                colorize_yaml_in_pieces(yaml, terminator, boundaries, &char_ends),
                whole,
                "{yaml:?} one character at a time"
            );
            for &cut in &char_ends {
                assert_eq!(
                    colorize_yaml_in_pieces(yaml, terminator, boundaries, &[cut]),
                    whole,
                    "{yaml:?} cut at {cut}"
                );
            }
        }
    }
}

/// #808, #5416: a streamed `-C` holds a line and the line after it, not the output: the
/// first line of a long render has reached `out` long before the render ends.
#[test]
fn test_yaml_colorizer_holds_lines_not_the_output_808() {
    let mut colorizer = YamlColorizer::default();
    let mut out = String::new();
    let line = "key: value\n";
    for _ in 0..50 {
        colorizer.push_str(line, &mut out);
    }
    let colored_so_far = out.len();
    assert!(
        colored_so_far > 40 * line.len(),
        "only {colored_so_far} bytes written after 50 lines"
    );
    for _ in 0..50 {
        colorizer.push_str(line, &mut out);
    }
    assert!(out.len() > colored_so_far);
}

/// #5416: a quoted scalar is not started until its closing quote has arrived, wherever the
/// pieces fall, and one that never closes still prints once the result ends.
#[test]
fn test_yaml_colorizer_waits_for_a_quoted_scalars_close_5416() {
    let whole = "a: \"x\ny\"\nb: 'it''s'\n";
    let expected = colorize_yaml(whole);
    for cut in 1..whole.len() {
        let mut colorizer = YamlColorizer::default();
        let mut out = String::new();
        colorizer.push_str(&whole[..cut], &mut out);
        colorizer.push_str(&whole[cut..], &mut out);
        colorizer.finish(&mut out);
        assert_eq!(out, expected, "cut at {cut}");
    }
    let colored = colorize_yaml("a: \"never closed\n");
    assert!(colored.contains("never closed"), "{colored:?}");
}

/// A `Write` that shares what it was handed, so a test can read it while the writer is
/// still borrowed by a render.
struct SharedWriter(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// #808: `--colors` writes a render as it is colored, a buffer's worth at a time, not after
/// the render returns -- what gives `-C` constant memory and lets `| head` stop it early --
/// and the bytes are the whole-output colorizer's.
#[test]
fn test_colored_render_reaches_the_writer_before_it_returns_808() {
    use core::fmt::Write as _;
    let yaml = "a: 1\n".repeat(COLOR_BLOCK_BYTES);
    let json = format!("[{}", "1,".repeat(COLOR_BLOCK_BYTES));
    for (syntax, first, rest, expected) in [
        (
            ColorSyntax::Yaml,
            yaml.as_str(),
            "b: x\n",
            colorize_yaml(&format!("{yaml}b: x\n")),
        ),
        (
            ColorSyntax::Json,
            json.as_str(),
            "2]",
            output::colorize_json_per_token(&format!("{json}2]"), &ColorScheme::default()),
        ),
    ] {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut writer = SharedWriter(seen.clone());
        let rendered = stream_maybe_colored(
            &mut writer,
            true,
            Terminator::Newline,
            None,
            syntax,
            |out| {
                // A token at a time, as the streamers write (ASCII, so every cut is a
                // character boundary).
                for piece in first.as_bytes().chunks(3) {
                    out.write_str(core::str::from_utf8(piece).unwrap())?;
                }
                let written_mid_render = seen.borrow().len();
                out.write_str(rest)?;
                Ok(written_mid_render)
            },
        )
        .unwrap()
        .unwrap();
        assert!(
            rendered > 0,
            "{syntax:?}: nothing written before the render returned"
        );
        writer.flush().unwrap();
        assert_eq!(String::from_utf8(seen.take()).unwrap(), expected);
    }
}

/// A `Write` whose every write fails, for the paths that report a dead output.
struct FailingWriter;

impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("closed"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// #808: a write larger than a block is cut into blocks without splitting a character, a
/// result's end drains a block's worth of color, and a finish with nothing left writes
/// nothing.
#[test]
fn test_colorizer_block_edges_808() {
    // The block boundary (byte 8192) falls inside the two-byte `é`.
    let json = format!(
        "[\"{}é{}\"]",
        "a".repeat(COLOR_BLOCK_BYTES - 3),
        "b".repeat(10)
    );
    assert!(!json.is_char_boundary(COLOR_BLOCK_BYTES));
    let mut colorizer = Colorizer::new(ColorSyntax::Json);
    let mut out = Vec::new();
    colorizer.write(&mut out, &json).unwrap();
    colorizer.finish(&mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        output::colorize_json_per_token(&json, &ColorScheme::default())
    );

    // Under a block of text, over one once colored: the result's end writes it.
    let yaml = "a: 1\n".repeat(COLOR_BLOCK_BYTES / 5 - 10);
    assert!(yaml.len() < COLOR_BLOCK_BYTES);
    let mut colorizer = Colorizer::new(ColorSyntax::Yaml);
    let mut out = Vec::new();
    colorizer.write(&mut out, &yaml).unwrap();
    assert_eq!(out, Vec::<u8>::new());
    colorizer.end_result(&mut out, Terminator::Newline).unwrap();
    assert!(!out.is_empty(), "the colored block was not written");
    colorizer.finish(&mut out).unwrap();
    let mut expected = String::new();
    let mut lexer = YamlColorizer::default();
    lexer.push_str(&yaml, &mut expected);
    lexer.boundary(Terminator::Newline, &mut expected);
    lexer.finish(&mut expected);
    assert_eq!(String::from_utf8(out).unwrap(), expected);

    let mut out = Vec::new();
    Colorizer::new(ColorSyntax::Json).finish(&mut out).unwrap();
    assert_eq!(out, Vec::<u8>::new());
}

/// #808: a dead output is reported as a write error, whether the render fills a block
/// (the write fails mid-render) or ends short of one (the write fails closing the last span).
#[test]
fn test_colored_render_to_a_failing_writer_808() {
    use core::fmt::Write as _;
    for terminator in [Terminator::Newline, Terminator::Nul] {
        for body in [
            "[1]".to_string(),
            format!("[{}1]", "1,".repeat(COLOR_BLOCK_BYTES)),
        ] {
            let err = stream_maybe_colored(
                &mut FailingWriter,
                true,
                terminator,
                None,
                ColorSyntax::Json,
                |out| out.write_str(&body).map_err(StreamFailure::from),
            )
            .unwrap_err();
            assert_eq!(err.to_string(), "Write error", "{terminator:?}");
        }
    }
    // `-0` with a document separator checks each result before coloring it, so the
    // short render's colored text is only written when the render finishes.
    let mut doc_streamed = false;
    let err = stream_maybe_colored(
        &mut FailingWriter,
        true,
        Terminator::Nul,
        Some(DocSeparatorArgs {
            doc_streamed: &mut doc_streamed,
            no_doc: true,
            own_marker: false,
        }),
        ColorSyntax::Yaml,
        |out| out.write_str("a: 1\n").map_err(StreamFailure::from),
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "Write error");
}

/// #8522: `stream_maybe_colored`'s pending `---` separator stays silent when a render writes
/// nothing (or only empty slices), settles once before the first real byte or result
/// terminator across `Direct`, `Colored`, and `NulChecked`, and reports a writer failure
/// when emitting the separator itself fails.
#[test]
fn test_pending_separator_settles_on_first_output_only_8522() {
    use core::fmt::Write as _;
    for (use_color, terminator, expected_sep) in [
        (false, Terminator::Newline, "---\n"),
        (true, Terminator::Newline, "---\n"),
        (false, Terminator::Nul, "---\n"),
        (true, Terminator::Nul, "---\n"),
    ] {
        // A render that writes nothing (or only empty strings) emits no separator and leaves
        // `doc_streamed` unchanged whether it started `true` or `false`.
        for initial_streamed in [false, true] {
            let mut out = Vec::new();
            let mut doc_streamed = initial_streamed;
            stream_maybe_colored(
                &mut out,
                use_color,
                terminator,
                Some(DocSeparatorArgs {
                    doc_streamed: &mut doc_streamed,
                    no_doc: false,
                    own_marker: false,
                }),
                ColorSyntax::Yaml,
                |sink| {
                    sink.write_str("").map_err(StreamFailure::from)?;
                    Ok(())
                },
            )
            .unwrap()
            .unwrap();
            assert!(
                out.is_empty(),
                "no-output render wrote separator ({use_color}, {terminator:?}, {initial_streamed}): {out:?}"
            );
            assert_eq!(
                doc_streamed, initial_streamed,
                "no-output render mutated doc_streamed ({use_color}, {terminator:?})"
            );
        }

        // A render that emits an empty first document settles `doc_streamed` to `true`
        // without writing a leading separator.
        let mut out = Vec::new();
        let mut doc_streamed = false;
        stream_maybe_colored(
            &mut out,
            use_color,
            terminator,
            Some(DocSeparatorArgs {
                doc_streamed: &mut doc_streamed,
                no_doc: false,
                own_marker: false,
            }),
            ColorSyntax::Yaml,
            |sink| {
                sink.write_str("").map_err(StreamFailure::from)?;
                sink.write_result_terminator(terminator)
                    .map_err(StreamFailure::from)
            },
        )
        .unwrap()
        .unwrap();
        assert!(
            doc_streamed,
            "first empty result did not set doc_streamed ({use_color}, {terminator:?})"
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            terminator.as_str(),
            "({use_color}, {terminator:?})"
        );

        // A render that emits an empty result settles the separator on its terminator.
        let mut out = Vec::new();
        let mut doc_streamed = true;
        stream_maybe_colored(
            &mut out,
            use_color,
            terminator,
            Some(DocSeparatorArgs {
                doc_streamed: &mut doc_streamed,
                no_doc: false,
                own_marker: false,
            }),
            ColorSyntax::Yaml,
            |sink| {
                sink.write_str("").map_err(StreamFailure::from)?;
                sink.write_result_terminator(terminator)
                    .map_err(StreamFailure::from)
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{expected_sep}{}", terminator.as_str()),
            "({use_color}, {terminator:?})"
        );

        // A failing writer while settling `---` reports a write error.
        let mut doc_streamed = true;
        let err = stream_maybe_colored(
            &mut FailingWriter,
            use_color,
            terminator,
            Some(DocSeparatorArgs {
                doc_streamed: &mut doc_streamed,
                no_doc: false,
                own_marker: false,
            }),
            ColorSyntax::Yaml,
            |sink| {
                sink.write_str("1").map_err(StreamFailure::from)?;
                sink.write_result_terminator(terminator)
                    .map_err(StreamFailure::from)
            },
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Write error",
            "({use_color}, {terminator:?})"
        );
    }
}

/// #2706: a write followed by a *static* navigation is split into the write and the steps
/// the tail walks; every other shape keeps the route it had.
#[test]
fn test_split_trailing_static_nav_2706() {
    let split = |filter: &str| {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        split_trailing_static_nav(&expr).map(|(prefix, _nav, steps)| {
            let steps: Vec<String> = steps
                .iter()
                .map(|s| match s {
                    TreeStep::Key(k) => (*k).to_string(),
                    TreeStep::Index(i) => format!("[{i}]"),
                })
                .collect();
            (is_alias_sensitive_assign(&prefix), steps.join("/"))
        })
    };
    for (filter, steps) in [
        (".a.b = \"y\" | .a", "a"),
        (".a.b = \"y\" | .a.e", "a/e"),
        (".a.b |= \"y\" | .a.e[1]", "a/e/[1]"),
        ("del(.a.b) | .a?", "a"),
        (".a = 1 | .b = 2 | .a.c", "a/c"),
        ("(.a.b = \"y\" | .a)", "a"),
    ] {
        assert_eq!(split(filter), Some((true, steps.to_string())), "{filter}");
    }
    for filter in [
        // No navigation tail, so nothing to split off.
        ".a.b = \"y\"",
        ".a.b = \"y\" | .",
        // No write in front of the tail: a plain read, already answered by the cursor.
        ".a.b",
        ".a | .b",
        // A tail the static walk cannot follow.
        ".a.b = \"y\" | .a[]",
        ".a.b = \"y\" | .a[-1]",
        ".a.b = \"y\" | .[(.i)]",
        // Navigation in the middle of the pipe stays on today's route.
        ".a.b = \"y\" | .a | .f = 2",
        // A prefix that is not a presentation-preserving write.
        ".a.b = \"y\" | map(.) | .a",
        "[.a.b = \"y\"] | .[0]",
    ] {
        assert_eq!(split(filter), None, "{filter}");
    }
}

/// #2806: a key's comment can hold two lines (a floated comment, then its own); the first
/// goes after the key and the rest on lines of their own at the key's indent, with go-yaml's
/// blank line before them at the top level only.
#[test]
fn test_comment_suffix_text_continues_on_the_keys_indent_2806() {
    assert_eq!(comment_suffix_text("# one", "  "), " # one");
    assert_eq!(comment_suffix_text("# one\n# two", "  "), " # one\n  # two");
    assert_eq!(comment_suffix_text("# one\n# two", ""), " # one\n\n# two");
    assert_eq!(
        comment_suffix_text("# one\n\n# three", "    "),
        " # one\n\n    # three"
    );
}

/// `Builtin::FirstStream`/`LastStream` (the "Phase 13" builtin-table
/// spelling of `first(expr)`/`last(expr)`, distinct from the
/// `Expr::FirstExpr`/`LastExpr` the parser actually produces --
/// `parse_first_expr`/`parse_last_expr` are checked earlier in the
/// primary-expression dispatch, so `try_parse_builtin`'s construction of
/// these variants is unreachable from CLI input today) still needs the
/// same #997 recursion as its `Expr::FirstExpr`/`LastExpr` sibling, since
/// both arms share the exact risk this PR closes -- exercised directly
/// here since no filter string can reach it through the parser.
#[test]
fn test_can_use_m2_streaming_recurses_into_builtin_first_last_stream_997() {
    let navigation = Expr::Builtin(Builtin::FirstStream(Box::new(Expr::Iterate)));
    assert!(can_use_m2_streaming(&navigation));

    let arithmetic = Expr::Builtin(Builtin::LastStream(Box::new(Expr::Arithmetic {
        op: succinctly::jq::ArithOp::Add,
        left: Box::new(Expr::Identity),
        right: Box::new(Expr::Literal(succinctly::jq::Literal::Float(1e100))),
        settle: succinctly::jq::ArithSettleMemo::default(),
    })));
    assert!(!can_use_m2_streaming(&arithmetic));
}

/// #757: `map(f)` recurses into `f` for the same reason
/// `FirstExpr`/`LastExpr` do above -- a navigational body streams every
/// element from its own cursor, while a computing one materializes an
/// `OwnedValue::Float` that only the DOM path formats correctly (#997,
/// #949, #1090). Pinned here so a later "just return `true`" simplification
/// has to argue with a test rather than silently route arithmetic at the
/// M2 streamers.
#[test]
fn test_can_use_m2_streaming_recurses_into_map_body_757() {
    for navigational in [
        Expr::Identity,
        Expr::Field("name".to_string()),
        Expr::Builtin(Builtin::Select(Box::new(Expr::Identity))),
    ] {
        let map = Expr::Builtin(Builtin::Map(Box::new(navigational)));
        assert!(can_use_m2_streaming(&map), "{map:?} should stream");
    }

    let computing = Expr::Builtin(Builtin::Map(Box::new(Expr::Arithmetic {
        op: succinctly::jq::ArithOp::Add,
        left: Box::new(Expr::Identity),
        right: Box::new(Expr::Literal(succinctly::jq::Literal::Float(1e100))),
        settle: succinctly::jq::ArithSettleMemo::default(),
    })));
    assert!(!can_use_m2_streaming(&computing));

    // The `Pipe` arm already requires every stage to qualify, so a
    // rejected `map` body disqualifies the whole chain it sits in.
    let piped = Expr::Pipe(vec![Expr::Field("r".to_string()), computing].into());
    assert!(!can_use_m2_streaming(&piped));
}

#[test]
fn test_yaml_to_owned_value_string() {
    let yaml = b"name: Alice";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    // Root is a document array, get first doc
    if let YamlValue::Sequence(docs) = root.value() {
        if let Some((doc, _)) = docs.uncons_cursor() {
            let value = yaml_to_owned_value(doc).unwrap();
            if let OwnedValue::Object(map) = value {
                assert_eq!(
                    map.get("name"),
                    Some(&OwnedValue::String("Alice".to_string().into()))
                );
            } else {
                panic!("expected object");
            }
        }
    }
}

#[test]
fn test_yaml_to_owned_value_number() {
    let yaml = b"age: 30";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(docs) = root.value() {
        if let Some((doc, _)) = docs.uncons_cursor() {
            let value = yaml_to_owned_value(doc).unwrap();
            if let OwnedValue::Object(map) = value {
                assert_eq!(map.get("age"), Some(&OwnedValue::Int(30)));
            } else {
                panic!("expected object");
            }
        }
    }
}

#[test]
fn test_emit_yaml_value_number_literal_nan_and_infinite() {
    // A `NumberLiteral` that parses to a non-finite float (NaN or +/-
    // infinity -- reachable from a document number that overflows f64,
    // e.g. `1e400`) must render the same YAML sentinels as a plain
    // non-finite Float, not fall through to `number_str`.
    let config = OutputConfig {
        output_format: OutputFormat::Yaml,
        compact: true,
        raw_output: false,
        nul_output: false,
        join_output: false,
        ascii_output: false,
        sort_keys: false,
        no_doc: false,
        no_doc_flag: false,
        indent_str: String::new(),
        compact_seq_indent: false,
        use_color: false,
        json_sourced_floats: false,
        results_are_copies: false,
    };

    let nan = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into());
    assert_eq!(
        emit_yaml_value(&nan, &CommentTree::empty(), &config, "", false),
        ".nan"
    );

    let pos_inf = OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "1e400".into());
    assert_eq!(
        emit_yaml_value(&pos_inf, &CommentTree::empty(), &config, "", false),
        ".inf"
    );

    let neg_inf = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-1e400".into());
    assert_eq!(
        emit_yaml_value(&neg_inf, &CommentTree::empty(), &config, "", false),
        "-.inf"
    );

    // #1064/#1071: the plain `Float` arm, a *computed* non-finite: Go's spelling at the root.
    assert_eq!(
        emit_yaml_value(
            &OwnedValue::Float(f64::NAN),
            &CommentTree::empty(),
            &config,
            "",
            false
        ),
        "NaN"
    );
    assert_eq!(
        emit_yaml_value(
            &OwnedValue::Float(f64::INFINITY),
            &CommentTree::empty(),
            &config,
            "",
            false
        ),
        "+Inf"
    );
    assert_eq!(
        emit_yaml_value(
            &OwnedValue::Float(f64::NEG_INFINITY),
            &CommentTree::empty(),
            &config,
            "",
            false
        ),
        "-Inf"
    );

    // #1071: nested, a computed non-finite carries the `!!float` tag it needs to read back.
    assert_eq!(
        emit_yaml_value_at_depth(
            &OwnedValue::Float(f64::INFINITY),
            &CommentTree::empty(),
            &config,
            "",
            false,
            1,
            "",
        ),
        "!!float +Inf"
    );

    // #1071: the `style` writes spell a computed non-finite the way yq prints it.
    assert_eq!(
        plain_scalar_text(&OwnedValue::Float(f64::NEG_INFINITY)).as_deref(),
        Some("-Inf")
    );
    assert_eq!(
        plain_scalar_text(&OwnedValue::NumberLiteral(
            NumberRepr::Float(f64::INFINITY),
            "+.inf".into()
        ))
        .as_deref(),
        Some("+.inf")
    );

    // #1071: a document `.INF`/`.NaN` echoes its own bytes.
    for literal in ["-.INF", "+.inf", ".NaN"] {
        let value = OwnedValue::from_number_literal_plain(literal);
        assert!(
            matches!(value, OwnedValue::Null),
            "plain parse cannot read {literal}"
        );
    }
    let nan = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".NaN".into());
    assert_eq!(
        emit_yaml_value(&nan, &CommentTree::empty(), &config, "", false),
        ".NaN"
    );
}

/// Pins the flow-style Array/Object arms' comment threading (#710):
/// `comments.at_index`/`comments.field` must recurse correctly. Since #2708
/// a flow collection places an element's line comment the way go-yaml
/// does -- after a comma for a scalar, after the closing bracket for a
/// collection -- instead of dropping it; the expectation below is what
/// yq v4.53.3 prints for the same write (`[{k: 1}]` with `.[0].k` and
/// `.[0]` commented).
#[test]
fn test_emit_yaml_value_flow_style_places_element_comments() {
    let config = OutputConfig {
        output_format: OutputFormat::Yaml,
        compact: true,
        raw_output: false,
        nul_output: false,
        join_output: false,
        ascii_output: false,
        sort_keys: false,
        no_doc: false,
        no_doc_flag: false,
        indent_str: "  ".to_string(),
        compact_seq_indent: false,
        use_color: false,
        json_sourced_floats: false,
        results_are_copies: false,
    };

    let mut obj = IndexMap::new();
    obj.insert("k".to_string(), OwnedValue::Int(1));
    let value = OwnedValue::array_from(vec![OwnedValue::Object(obj.into())]);

    let mut obj_comments = IndexMap::new();
    obj_comments.insert(
        "k".to_string(),
        CommentTree::leaf(NodeMeta::from_comment_and_style(
            Some("# k trailing".to_string()),
            "",
        )),
    );
    let comments = CommentTree::array(
        NodeMeta::empty(),
        vec![CommentTree::object(
            NodeMeta::from_comment_and_style(Some("# obj trailing".to_string()), ""),
            obj_comments,
            IndexMap::new(),
        )],
    );

    assert_eq!(
        emit_yaml_value(&value, &comments, &config, "", true),
        "[{k: 1, # k trailing\n} # obj trailing\n]"
    );
}

#[test]
fn test_yaml_to_owned_value_bool() {
    let yaml = b"active: true";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(docs) = root.value() {
        if let Some((doc, _)) = docs.uncons_cursor() {
            let value = yaml_to_owned_value(doc).unwrap();
            if let OwnedValue::Object(map) = value {
                assert_eq!(map.get("active"), Some(&OwnedValue::Bool(true)));
            } else {
                panic!("expected object");
            }
        }
    }
}

#[test]
fn test_yaml_to_owned_value_null() {
    let yaml = b"value: null";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(docs) = root.value() {
        if let Some((doc, _)) = docs.uncons_cursor() {
            let value = yaml_to_owned_value(doc).unwrap();
            if let OwnedValue::Object(map) = value {
                assert_eq!(map.get("value"), Some(&OwnedValue::Null));
            } else {
                panic!("expected object");
            }
        }
    }
}

#[test]
fn test_yaml_to_owned_value_flow_sequence() {
    // Flow-style sequence
    let yaml = b"items: [one, two, three]";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(docs) = root.value() {
        if let Some((doc, _)) = docs.uncons_cursor() {
            let value = yaml_to_owned_value(doc).unwrap();
            if let OwnedValue::Object(map) = value {
                if let Some(OwnedValue::Array(arr)) = map.get("items") {
                    assert_eq!(arr.len(), 3);
                    assert_eq!(arr[0], OwnedValue::String("one".to_string().into()));
                    assert_eq!(arr[1], OwnedValue::String("two".to_string().into()));
                    assert_eq!(arr[2], OwnedValue::String("three".to_string().into()));
                } else {
                    panic!("expected array for items, got {:?}", map.get("items"));
                }
            } else {
                panic!("expected object");
            }
        }
    }
}

#[test]
fn test_yaml_to_owned_value_flow_nested() {
    // Flow-style nested mapping
    let yaml = b"person: {name: Alice, age: 30}";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(docs) = root.value() {
        if let Some((doc, _)) = docs.uncons_cursor() {
            let value = yaml_to_owned_value(doc).unwrap();
            if let OwnedValue::Object(map) = value {
                if let Some(OwnedValue::Object(person)) = map.get("person") {
                    assert_eq!(
                        person.get("name"),
                        Some(&OwnedValue::String("Alice".to_string().into()))
                    );
                    assert_eq!(person.get("age"), Some(&OwnedValue::Int(30)));
                } else {
                    panic!("expected object for person");
                }
            } else {
                panic!("expected object");
            }
        }
    }
}

#[test]
fn test_yaml_to_owned_value_block_sequence() {
    // Block-style nested sequence (value on next line)
    let yaml = b"items:\n  - one\n  - two\n  - three";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(docs) = root.value() {
        if let Some((doc, _)) = docs.uncons_cursor() {
            let value = yaml_to_owned_value(doc).unwrap();
            if let OwnedValue::Object(map) = value {
                if let Some(OwnedValue::Array(arr)) = map.get("items") {
                    assert_eq!(arr.len(), 3);
                    assert_eq!(arr[0], OwnedValue::String("one".to_string().into()));
                    assert_eq!(arr[1], OwnedValue::String("two".to_string().into()));
                    assert_eq!(arr[2], OwnedValue::String("three".to_string().into()));
                } else {
                    panic!("expected array for items, got {:?}", map.get("items"));
                }
            } else {
                panic!("expected object");
            }
        }
    }
}

#[test]
fn test_yaml_to_owned_value_block_nested_mapping() {
    // Block-style nested mapping (value on next line)
    let yaml = b"person:\n  name: Alice\n  age: 30";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(docs) = root.value() {
        if let Some((doc, _)) = docs.uncons_cursor() {
            let value = yaml_to_owned_value(doc).unwrap();
            if let OwnedValue::Object(map) = value {
                if let Some(OwnedValue::Object(person)) = map.get("person") {
                    assert_eq!(
                        person.get("name"),
                        Some(&OwnedValue::String("Alice".to_string().into()))
                    );
                    assert_eq!(person.get("age"), Some(&OwnedValue::Int(30)));
                } else {
                    panic!("expected object for person, got {:?}", map.get("person"));
                }
            } else {
                panic!("expected object");
            }
        }
    }
}

#[test]
fn test_yaml_to_owned_value_deeply_nested() {
    // Deeply nested block-style structure
    let yaml = b"root:\n  level1:\n    level2:\n      value: deep";
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);

    if let YamlValue::Sequence(docs) = root.value() {
        if let Some((doc, _)) = docs.uncons_cursor() {
            let value = yaml_to_owned_value(doc).unwrap();
            if let OwnedValue::Object(map) = value {
                if let Some(OwnedValue::Object(level1)) = map.get("root") {
                    if let Some(OwnedValue::Object(level2)) = level1.get("level1") {
                        if let Some(OwnedValue::Object(level3)) = level2.get("level2") {
                            assert_eq!(
                                level3.get("value"),
                                Some(&OwnedValue::String("deep".to_string().into()))
                            );
                        } else {
                            panic!("expected object for level2");
                        }
                    } else {
                        panic!("expected object for level1");
                    }
                } else {
                    panic!("expected object for root");
                }
            } else {
                panic!("expected object");
            }
        }
    }
}

// Tests for the generic evaluator integration

/// Evaluate YAML through the production path and flatten per-document groups.
fn eval_yaml(bytes: &[u8], expr: &Expr) -> Vec<OwnedValue> {
    eval_yaml_with_comments(bytes, expr)
        .into_iter()
        .map(|(v, _)| v)
        .collect()
}

/// Like [`eval_yaml`], but keeps each result's parallel `CommentTree`
/// (issue #710) instead of discarding it.
fn eval_yaml_with_comments(bytes: &[u8], expr: &Expr) -> Vec<ResultWithComments> {
    let (groups, _) = evaluate_yaml_direct_filtered(
        bytes,
        expr,
        None,
        &mut ErrorSink::default(),
        DirectEvalOptions {
            need_comments: true,
            strip_style: false,
            sort_keys: false,
            mark_json_sourced: false,
            stop_at_error: false,
            after_bom: false,
            controls_no_head: false,
            print_to_bad_document: false,
        },
    )
    .unwrap();
    groups.into_iter().flatten().collect()
}

#[test]
fn reshape_presentation_reports_a_failed_replay_only_once() {
    let expr = jq::parse_with_mode("with_entries(.) | . + \"x\"", jq::ParserMode::Yq).unwrap();
    let mut sink = ErrorSink::default();
    let (groups, _) = evaluate_yaml_direct_filtered(
        b"\"a\": 'x'\n",
        &expr,
        None,
        &mut sink,
        DirectEvalOptions {
            need_comments: true,
            strip_style: false,
            sort_keys: false,
            mark_json_sourced: false,
            stop_at_error: false,
            after_bom: false,
            controls_no_head: false,
            print_to_bad_document: false,
        },
    )
    .unwrap();
    assert!(groups.into_iter().flatten().next().is_none());
    assert_eq!(sink.report_count(), 1);
}

#[test]
fn test_evaluate_yaml_identity() {
    let yaml = b"name: Alice\nage: 30";
    let expr = Expr::Identity;
    let results = eval_yaml(yaml, &expr);

    assert_eq!(results.len(), 1);
    if let OwnedValue::Object(map) = &results[0] {
        assert_eq!(
            map.get("name"),
            Some(&OwnedValue::String("Alice".to_string().into()))
        );
        assert_eq!(map.get("age"), Some(&OwnedValue::Int(30)));
    } else {
        panic!("expected object, got {:?}", results[0]);
    }
}

#[test]
fn test_evaluate_yaml_field() {
    let yaml = b"name: Alice\nage: 30";
    let expr = Expr::Field("name".to_string());
    let results = eval_yaml(yaml, &expr);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0], OwnedValue::String("Alice".to_string().into()));
}

#[test]
fn test_evaluate_yaml_line_builtin() {
    use succinctly::jq::Builtin;

    let yaml = b"name: Alice\nage: 30";
    let expr = Expr::Builtin(Builtin::Line);
    let results = eval_yaml(yaml, &expr);

    assert_eq!(results.len(), 1);
    // The mapping starts at line 1
    assert_eq!(results[0], OwnedValue::Int(1));
}

#[test]
fn test_evaluate_yaml_pipe() {
    let yaml = b"users:\n  - name: Alice\n  - name: Bob";
    // .users | .[0] | .name
    let expr = Expr::Pipe(
        vec![
            Expr::Field("users".to_string()),
            Expr::index(0),
            Expr::Field("name".to_string()),
        ]
        .into(),
    );
    let results = eval_yaml(yaml, &expr);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0], OwnedValue::String("Alice".to_string().into()));
}

#[test]
fn test_slurp_multi_doc_yaml() {
    // Test slurp behavior by parsing multi-doc YAML manually
    let yaml = b"---\nname: Alice\n---\nname: Bob\n---\nname: Charlie";
    let inputs = parse_input(yaml, InputFormat::Yaml, false).unwrap();

    // Multi-doc YAML should parse into 3 documents
    assert_eq!(inputs.len(), 3);

    // When slurped, they become an array
    let slurped = OwnedValue::array_from(inputs);
    if let OwnedValue::Array(arr) = slurped {
        assert_eq!(arr.len(), 3);

        // Verify each document
        if let OwnedValue::Object(map) = &arr[0] {
            assert_eq!(
                map.get("name"),
                Some(&OwnedValue::String("Alice".to_string().into()))
            );
        } else {
            panic!("expected object");
        }
        if let OwnedValue::Object(map) = &arr[1] {
            assert_eq!(
                map.get("name"),
                Some(&OwnedValue::String("Bob".to_string().into()))
            );
        } else {
            panic!("expected object");
        }
        if let OwnedValue::Object(map) = &arr[2] {
            assert_eq!(
                map.get("name"),
                Some(&OwnedValue::String("Charlie".to_string().into()))
            );
        } else {
            panic!("expected object");
        }
    } else {
        panic!("expected array");
    }
}

#[test]
fn test_slurp_with_length() {
    // Test that slurped docs can have length computed
    let yaml = b"---\nname: Alice\n---\nname: Bob\n---\nname: Charlie";
    let inputs = parse_input(yaml, InputFormat::Yaml, false).unwrap();
    let slurped = OwnedValue::array_from(inputs);

    let expr = succinctly::jq::parse("length").unwrap();
    let results = evaluate_input(&slurped, &expr, &mut ErrorSink::default()).unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0], OwnedValue::Int(3));
}

#[test]
fn test_explicit_empty_key() {
    // Test explicit key syntax with empty key
    // YAML: ?\n: value
    let yaml = b"?\n: value\n";
    let inputs = parse_input(yaml, InputFormat::Yaml, false).unwrap();

    assert_eq!(inputs.len(), 1);
    if let OwnedValue::Object(map) = &inputs[0] {
        println!("map len: {}", map.len());
        for (k, v) in map {
            println!("  key={k:?}, value={v:?}");
        }
        assert_eq!(map.len(), 1);
        // Empty key (null key in YAML becomes empty string in our representation)
        // The key should be preserved - could be "" or "null" depending on conversion
        // Let's check what we have
        assert!(map.contains_key("") || map.contains_key("null"));
    } else {
        panic!("expected object, got {:?}", inputs[0]);
    }
}

#[test]
fn test_explicit_empty_key_direct_eval() {
    // Test explicit key syntax with direct YAML evaluation
    let yaml = b"?\n: value\n";
    let expr = Expr::Identity;
    let results = eval_yaml(yaml, &expr);

    assert_eq!(results.len(), 1);
    if let OwnedValue::Object(map) = &results[0] {
        println!("direct eval map len: {}", map.len());
        for (k, v) in map {
            println!("  key={k:?}, value={v:?}");
        }
        assert_eq!(map.len(), 1, "expected 1 key but got {} keys", map.len());
    } else {
        panic!("expected object, got {:?}", results[0]);
    }
}

/// The forms the snapshot of a document takes.
#[derive(Clone, Copy)]
enum Snapshot {
    /// A node for each node of the document.
    Full,
    /// The empty tree for each subtree that says nothing, as when nothing reads the tree by
    /// position or by shape (#6880).
    Pruned,
    /// The same, with no entry for a silent scalar field (#6955).
    Sparse,
}

/// The pristine tree and value of a one-document YAML text, as `evaluate_yaml_cursor_core`
/// snapshots them before a write, in the form `snapshot` names.
fn snapshot_of(yaml: &[u8], snapshot: Snapshot) -> (OwnedValue, CommentTree) {
    let index = YamlIndex::build(yaml).unwrap();
    let root = index.root(yaml);
    let YamlValue::Sequence(docs) = root.value() else {
        panic!("expected a document sequence");
    };
    let (doc, _) = docs.uncons_cursor().expect("one document");
    let built = match snapshot {
        Snapshot::Full => to_owned_with_comments::<_, YqSemantics>(&doc.value(), Some(&doc)),
        Snapshot::Pruned => {
            to_owned_with_comments_pruned::<_, YqSemantics>(&doc.value(), Some(&doc))
        }
        Snapshot::Sparse => {
            to_owned_with_comments_sparse::<_, YqSemantics>(&doc.value(), Some(&doc))
        }
    };
    built.unwrap()
}

fn pristine_of(yaml: &[u8]) -> (OwnedValue, CommentTree) {
    snapshot_of(yaml, Snapshot::Full)
}

fn pristine_pruned_of(yaml: &[u8]) -> (OwnedValue, CommentTree) {
    snapshot_of(yaml, Snapshot::Pruned)
}

fn pristine_sparse_of(yaml: &[u8]) -> (OwnedValue, CommentTree) {
    snapshot_of(yaml, Snapshot::Sparse)
}

/// A block-style YAML `OutputConfig` for the tests that emit a value.
fn block_yaml_config() -> OutputConfig {
    OutputConfig {
        output_format: OutputFormat::Yaml,
        compact: false,
        raw_output: false,
        nul_output: false,
        join_output: false,
        ascii_output: false,
        sort_keys: false,
        no_doc: false,
        no_doc_flag: false,
        indent_str: "  ".to_string(),
        compact_seq_indent: false,
        use_color: false,
        json_sourced_floats: false,
        results_are_copies: false,
    }
}

/// #6880: the pruned snapshot is the dense one with each silent subtree held as the empty
/// tree, and `reconcile_presentation` over it answers what it answers over the dense one,
/// for a write that keeps every container's kind (the shortcut) and for one that changes a
/// kind (which takes its own arm).
#[test]
fn reconcile_over_a_pruned_pristine_tree_matches_the_dense_one_6880() {
    let text = b"# head\na:\n  b:\n    - 1\n    - 2\n  c: x # kept\nd:\n  - e: 1\n  - e: 2\nf: 3\n";
    let (value, dense) = pristine_of(text);
    let (pruned_value, pruned) = pristine_pruned_of(text);
    assert_eq!(value, pruned_value);
    assert!(
        matches!(dense.field("d"), CommentTree::Array(..)),
        "the dense tree holds a node for each node of the document"
    );
    assert!(
        matches!(pruned.field("d"), CommentTree::Silent(SilentKind::Array)),
        "a silent subtree is one word"
    );
    assert_eq!(pruned.field("a").field("c").own(), Some("# kept"));
    assert_eq!(pruned.own(), dense.own());
    // Writes that keep every container's kind: the same value, a key added and a key
    // removed, an array grown and shrunk.
    let config = block_yaml_config();
    for (written, silent_d) in [
        (
            b"a:\n  b:\n    - 1\n    - 2\n  c: x\nd:\n  - e: 1\n  - e: 2\nf: 3\n".as_slice(),
            true,
        ),
        (
            b"a:\n  b:\n    - 1\n    - 2\n    - 3\n  z: 9\nd:\n  - e: 1\nf: 3\ng:\n  h: 1\n"
                .as_slice(),
            true,
        ),
    ] {
        let (result, _) = pristine_of(written);
        let dense_out = reconcile_presentation(&value, &dense, &result, &[]);
        let pruned_out = reconcile_presentation(&value, &pruned, &result, &[]);
        // The silent part of the result is one word where the dense walk built its nodes.
        if silent_d {
            assert!(matches!(dense_out.field("d"), CommentTree::Array(..)));
            assert!(matches!(pruned_out.field("d"), CommentTree::Silent(_)));
        }
        // Emitted the same: every node reads the same through the tree's accessors.
        let dense_text = emit_yaml_value(&result, &dense_out, &config, "", false);
        let pruned_text = emit_yaml_value(&result, &pruned_out, &config, "", false);
        assert_eq!(dense_text, pruned_text);
    }
    // A scalar written over a container (the kind changes) goes through the kind-change arm
    // either way, and answers the same.
    let scalar = OwnedValue::Int(1);
    let dense_out = reconcile_presentation(&value, &dense, &scalar, &[]);
    let pruned_out = reconcile_presentation(&value, &pruned, &scalar, &[]);
    assert_eq!(format!("{dense_out:?}"), format!("{pruned_out:?}"));
}

/// #6880: the snapshot collapses only for a write that reads the tree by neither position nor
/// shape: a literal or computed `=`, `|=`, `+=` and `del` do; a plain `=` from a read, or `|=` of a
/// bare variable, copies a source subtree's presentation and does not.
#[test]
fn assign_reads_tree_by_shape_names_the_plain_copies_only_6880() {
    let reads = |filter: &str| {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        assign_reads_tree_by_shape(&expr)
    };
    for filter in [".zzz = 1", ".a = {\"b\": [1]}", ".a.b = \"x\" | .c = 2"] {
        assert!(!reads(filter), "{filter} copies no source");
    }
    for filter in [
        ".c = .a",
        ".c = .a.x",
        ".c = (.b // 0)",
        ".a = 1 | .c = .a",
        ".c = .a + 1",
        ".s as $v | .t |= $v",
        ".s as $v | .t |= ($v)",
    ] {
        assert!(reads(filter), "{filter} may copy a source");
    }
    for filter in [".a |= . + 1", ".a += 1", "del(.a)", ".a.b |= \"x\"", "."] {
        assert!(!reads(filter), "{filter} is not a plain assignment");
    }
}

/// #10073: an update around its items is read as an assignment, for which the core takes a whole
/// snapshot, only where the target holds a comment or tag that an assignment keeps.
#[test]
fn a_wrapping_update_is_lifted_only_over_a_comment_or_tag_10073() {
    let lifts = |filter: &str, yaml: &[u8]| {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        let (value, tree) = pristine_pruned_of(yaml);
        lift_leading_wrap(&expr, &value, &tree).is_some()
    };
    for filter in [".s |= to_entries", ".s |= map([.])", ".s |= {\"v\": .}"] {
        for yaml in [
            "s:\n  - a # c\n  - b\n",
            "s:\n  - !t a\n",
            "s:\n  # c\n  - a\n",
        ] {
            assert!(lifts(filter, yaml.as_bytes()), "{filter} over {yaml:?}");
        }
        for yaml in [
            "s:\n  - a\n  - 'b'\nz: 1 # c\n",
            "{\"s\": [\"a\", {\"k\": 1}]}\n",
            "s:\n  - &x a # c\n",
            "s: [] # c\n",
        ] {
            assert!(!lifts(filter, yaml.as_bytes()), "{filter} over {yaml:?}");
        }
    }
    let yaml = b"s:\n  - a # c\nz: 1\n";
    assert!(lifts(".s |= [.] | .z = 2", yaml));
    for filter in [".s |= [.] | .s[0] = 2", ".s[] |= [.]", ".s |= map(.b)"] {
        assert!(!lifts(filter, yaml), "{filter}");
    }
}

/// #6880: a comment above an array element's dash lands on the first member of the mapping
/// the element holds, which the tree has to line up with its value for, so a `- # note`
/// element is never collapsed before it is attached.
#[test]
fn a_dash_comment_keeps_its_element_in_the_pruned_tree_6880() {
    let (_, pruned) = pristine_pruned_of(b"- # note\n  a: 1\n  b: 2\n- c: 3\n");
    assert!(
        matches!(pruned.at_index(0), CommentTree::Object(..)),
        "the commented element keeps its nodes"
    );
    assert!(
        matches!(pruned.at_index(1), CommentTree::Silent(SilentKind::Object)),
        "the silent element beside it is one word"
    );
}

/// #6955: the sparse snapshot holds an entry for a field that says something, one whose key does,
/// and a collection, and for no other.
#[test]
fn a_sparse_snapshot_holds_only_the_fields_that_say_something_6955() {
    let held = |yaml: &[u8]| {
        let (_, tree) = pristine_sparse_of(yaml);
        let CommentTree::Object(_, fields, _) = tree else {
            panic!("the mapping says something");
        };
        fields.keys().cloned().collect::<Vec<_>>()
    };
    assert_eq!(held(b"a: 1\nb: \"q\"\nc: x\nd: [1]\ne: 2\n"), ["b", "d"]);
    assert_eq!(held(b"a: 1\nb: 2 # c\n"), ["b"]);
    assert_eq!(held(b"a: 1\n\"k\": 2\n&x l: 3\n"), ["k", "l"]);
    assert_eq!(held(b"a: 1\nb: 'q'\nc:\n  - 1\n"), ["b", "c"]);
    assert_eq!(held(b"a: 'q'\nb: \"r\"\n"), ["a", "b"]);
    assert_eq!(held(b"{a: 1, b: 2}\n"), Vec::<String>::new());
    let (_, silent) = pristine_sparse_of(b"a: 1\nb: 2\n");
    assert!(matches!(silent, CommentTree::Silent(SilentKind::Object)));
}

/// #6955: a comment above an element's dash goes to the element's first member, so such an
/// element has an entry for each of its fields.
#[test]
fn a_dash_comment_keeps_the_fields_of_its_element_in_the_sparse_tree_6955() {
    let text = b"- # note\n  a: 1\n  b: \"q\"\n- a: 1\n  b: \"q\"\n";
    let (_, pruned) = pristine_pruned_of(text);
    let (_, sparse) = pristine_sparse_of(text);
    assert_eq!(
        sparse.at_index(0).field("a").meta().head_comment(),
        ["# note"]
    );
    assert_eq!(
        format!("{:?}", sparse.at_index(0)),
        format!("{:?}", pruned.at_index(0))
    );
    assert!(
        matches!(sparse.at_index(1), CommentTree::Object(_, fields, _) if fields.len() == 1),
        "the element beside it has none for its silent field"
    );
}

/// #6955: a reconcile over the sparse snapshot builds the very tree it builds over the pruned
/// one, so no pass over the result of a write can tell which it was.
#[test]
fn reconcile_over_a_sparse_pristine_tree_builds_the_same_tree_6955() {
    let results: [&[u8]; 6] = [
        b"a: 1\nb: q\nc: x\nzzz: 1\n",
        b"a: 2\nb: q\nc:\n  d: 1\n",
        b"c: x\na: [1, 2]\nb: r\n",
        b"- a: 1\n  b: q\n- a: 1\n",
        b"m:\n  a: 1\n  b: q\n  n: 3\n",
        b"5\n",
    ];
    for text in [
        b"a: 1\nb: \"q\"\nc: x\n".as_slice(),
        b"# head\na: 1\n\n# above b\nb: q # line\nc: x\n# foot\n",
        b"a: 1\n\"b\": q\nc: ~\n",
        b"a: 'one'\na: 1\nb: q\n",
        b"{a: 1, b: q, c: x}\n",
        b"- # note\n  a: 1\n  b: q\n- a: 1\n  b: \"q\"\n",
        b"m:\n  <<: {a: 1, b: \"q\"}\n  n: 2\n",
        b"m: # key\n  a: 1\n  b: !!str q\n",
    ] {
        let (value, pruned) = pristine_pruned_of(text);
        let (sparse_value, sparse) = pristine_sparse_of(text);
        assert_eq!(value, sparse_value);
        for written in results
            .iter()
            .map(|result| pristine_of(result).0)
            .chain([value.clone()])
        {
            assert_eq!(
                format!(
                    "{:?}",
                    reconcile_presentation(&value, &sparse, &written, &[])
                ),
                format!(
                    "{:?}",
                    reconcile_presentation(&value, &pruned, &written, &[])
                ),
                "{}",
                String::from_utf8_lossy(text)
            );
        }
    }
}

/// #6955: `reconcile_presentation_sparse` omits silent scalar fields, keeps keys with metadata,
/// collapses collections whose reconciled children are all silent, and leaves the dense path
/// (`reconcile_presentation`) unchanged.
#[test]
fn reconcile_presentation_sparse_omits_silent_fields_and_collapses_6955() {
    let (value, sparse) = pristine_sparse_of(b"a: 1\nb: \"q\"\nc: x\nd:\n  - 1\n  - 2\n");
    let out = reconcile_presentation_sparse(&value, &sparse, &value, &[]);
    let CommentTree::Object(_, fields, _) = &out else {
        panic!("root still holds quoted field b");
    };
    assert_eq!(fields.keys().cloned().collect::<Vec<_>>(), ["b"]);
    // Dense reconcile keeps an entry for every field.
    let dense_out = reconcile_presentation(&value, &sparse, &value, &[]);
    let CommentTree::Object(_, dense_fields, _) = &dense_out else {
        panic!("root still holds quoted field b");
    };
    assert_eq!(dense_fields.len(), 4);

    // Overwriting the sole speaking field to a plain scalar collapses the entire object to Silent.
    let (plain_result, _) = pristine_of(b"a: 1\nb: 2\nc: x\nd:\n  - 1\n  - 2\n");
    let collapsed = reconcile_presentation_sparse(&value, &sparse, &plain_result, &[]);
    assert!(matches!(collapsed, CommentTree::Silent(SilentKind::Object)));

    // Key metadata invariant: a silent value under a quoted key keeps its entry in `fields`.
    let (kv, ks) = pristine_sparse_of(b"a: 1\n\"k\": 2\n");
    let kout = reconcile_presentation_sparse(&kv, &ks, &kv, &[]);
    let CommentTree::Object(_, kfields, kkeys) = &kout else {
        panic!("quoted key keeps mapping");
    };
    assert!(kkeys.get("k").is_some() && kfields.contains_key("k"));
    assert!(!kfields.contains_key("a"));

    // An array whose reconciled items are all silent collapses to Silent(Array); one speaking item
    // keeps the array tree.
    let (av, asp) = pristine_sparse_of(b"- a: \"q\"\n  b: 1\n- c: 2\n");
    let (silent_av, _) = pristine_of(b"- a: 1\n  b: 1\n- c: 2\n");
    let acollapsed = reconcile_presentation_sparse(&av, &asp, &silent_av, &[]);
    assert!(matches!(acollapsed, CommentTree::Silent(SilentKind::Array)));
    let akept = reconcile_presentation_sparse(&av, &asp, &av, &[]);
    assert!(matches!(akept, CommentTree::Array(..)));
    assert!(matches!(
        akept.at_index(1),
        CommentTree::Silent(SilentKind::Object)
    ));
}

/// #6955: `uses_sparse_presentation` admits plain-path literal writes, `del`, `+=`/`-=` of a
/// literal, `|=` of `. OP literal` for `+ - / %` or of a string transform, writes of `strenv(..)`,
/// and pipes of scalar writes and key `del`s apart, and rejects copies, `*` merges, writes with a comma, other
/// chains, and arithmetic literals.
#[test]
fn uses_sparse_presentation_names_the_sparse_writes_6955() {
    let sparse = |filter: &str| {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        uses_sparse_presentation(&expr)
    };
    for filter in [
        ".zzz = 1",
        ".[0].zzz = 1",
        ".[].zzz = 1",
        "(.[] | select(.id == 0)).zzz = 1",
        "(.a.b |= \"x\")",
        ".a = {\"b\": [1]}",
        "del(.a)",
        "del(.[0].metadata.created_at)",
        ".a += 1",
        ".a -= 2",
        ".a |= . + 1",
        ".a |= . - 1",
        ".a |= . / 2",
        ".a |= . % 3",
        ".[].name |= upcase",
        ".a |= sub(\"x\"; \"y\")",
        ".a |= (. + \"x\" | trim)",
        ".a = 1 | .b = 2",
        ".[].a = 1 | .[].b |= \"x\"",
        "(.a = 1) | (.b.c = 2 | .b.d = 3)",
        "del(.a, .b)",
        "del(.[] | (.a, .b))",
        ".a = strenv(X)",
        "(.[] | select(.id == 0)).a = (strenv(X))",
        ".a |= strenv(X)",
        ".a = strenv(X) | .b.c = 1 | .b.d = strenv(Y)",
        ".a = [1, 2]",
        ".a = {\"b\": [1, [\"x\", \"y\"]]}",
        ".a += [\"x\", \"y\"]",
        ".a |= . + [1, 2]",
        ".a = 1 | del(.b)",
        "del(.[0].a, .[0].b) | .[0].c = 1 | del(.[1].b)",
        "del(.a) | del(.b)",
    ] {
        assert!(sparse(filter), "{filter}");
    }
    for filter in [
        ".a *= 2",
        ".a |= . * 2",
        ".a = 1 + 2",
        ".a = (1, 2)",
        ".a = {\"b\": (1, 2)}",
        ".a = {\"b\": [1, 2], \"c\": (1, 2)}",
        ".a = [1, 2 + 3]",
        ".a = .b",
        ".a |= map(upcase)",
        ".a = 1 | .a = 2",
        ".a = 1 | .a.b = 2",
        ".a.b = 1 | . = 2",
        ".[].a = 1 | .[0].a = 2",
        ".a[0] = 1 | .b[-1] = 2",
        ".a = 1 | .b[0x1] = 2",
        ".a = 1 | .b = [2]",
        ".a = 1 | .b = .c",
        ".a = 1 | .b += 2",
        ".a = 1 | del(.a)",
        ".a.b = 1 | del(.a)",
        ".a = 1 | del(.b[0])",
        ".a = 1 | del(.b[\"0\"])",
        ".a = 1 | del(.[].b)",
        ".a = 1 | del(.b | select(. == 2))",
        ".a = 1 | .b = [1, 2]",
        ".a = 1 | .b",
        "(.a, .b) = 1",
        "(.a, .b) = strenv(X)",
        ".a = env(X)",
        ".a += strenv(X)",
        ".a = \"v\" + strenv(X)",
        ".a = strenv(X) | .a = 2",
        ".a = strenv(X) | .b = .a",
        "del(.a, .b) | .a = 1",
        "(.a, .b) |= . + 1",
        ".a |= . + .b",
        ".",
    ] {
        assert!(!sparse(filter), "{filter}");
    }
}

/// #6955: no pipe of writes and `del`s, no `del` of several paths and no write of a list that takes the sparse snapshot is
/// replayed a stage at a time, which edits a copy of the snapshot in place and would read an absent
/// entry as a new node.
#[test]
fn a_sparse_pipe_of_writes_is_not_replayed_by_stage_6955() {
    let (value, _) = pristine_sparse_of(b"- a: 1\n  b: \"q\"\n  c: [1, 2]\n- a: 2\n  b: r\n");
    let stages = |filter: &str| {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        let targets = collect_write_targets(&expr, Some(&value)).unwrap_or_default();
        let replayed = chained_write_stages(&expr, &targets).is_some();
        (uses_sparse_presentation(&expr), replayed)
    };
    for filter in [
        ".[0].a = 1 | .[1].a = 2",
        ".[].a = 1 | .[].d = \"x\"",
        ".[0].c[0] = 5 | .[0].c[1] |= 6 | .[1].b = null",
        ".[0].a = strenv(X) | .[1].a |= strenv(X) | .[1].b = 1",
        "del(.[0].a, .[1].b)",
        "del(.[0].c[0], .[0].c[1])",
        "del(.[0], .[1].b)",
        ".[0].d = 1 | del(.[1].b)",
        "del(.[0].a, .[1].b) | .[0].b = 2",
        ".[0].c = [3, 4]",
        ".[0].c += [3, 4]",
    ] {
        assert_eq!(stages(filter), (true, false), "{filter}");
    }
    for filter in [
        ".[0].a = 1 | .[0].a = 2",
        ".[].a = 1 | .[1].a = 2",
        ".[0].c = 1 | .[0].c.d = 2",
        "del(.[0].a) | .[0].a = 2",
    ] {
        assert_eq!(stages(filter), (false, true), "{filter}");
    }
}

/// `depth` levels of single-element array nesting: `[[[...[Null]...]]]`.
fn linear_array_nest(depth: usize) -> OwnedValue {
    let mut v = OwnedValue::Null;
    for _ in 0..depth {
        v = OwnedValue::array_from(vec![v]);
    }
    v
}

/// #1005: `result_value` is a filter's evaluated output (e.g. a
/// `reduce` accumulator growing one level per iteration), which has no
/// adversarial *document* behind it — `reconcile_presentation` must
/// independently refuse to recurse past the same limit rather than
/// overflow the stack. `pristine_tree` is `CommentTree::empty()` here
/// since only `pristine_value`'s/`result_value`'s own nesting drives
/// the recursion depth (`CommentTree::at_index` on a non-`Array` variant
/// falls back to the empty tree at every level, which is exactly what a
/// computed value with no live cursor of its own already looks like).
#[test]
fn reconcile_presentation_panics_past_nesting_depth_limit_1005() {
    use succinctly::jq::MAX_VALUE_TREE_DEPTH;

    let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
    let under_tree = styled_comment_tree_nest(MAX_VALUE_TREE_DEPTH - 1);
    let _ = reconcile_presentation(&under, &under_tree, &under, &[]);

    let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    let over_tree = styled_comment_tree_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        reconcile_presentation(&over, &over_tree, &over, &[])
    }));
    assert!(
        result.is_err(),
        "reconcile_presentation should panic at MAX_VALUE_TREE_DEPTH"
    );
}

/// #1017: `emit_yaml_value` (the YAML-target default output emitter —
/// see its own doc comment) had no guard, reachable on a value
/// constructed via `reduce`/`foreach`/etc. with no adversarial document
/// involved.
#[test]
fn emit_yaml_value_panics_past_nesting_depth_limit_1017() {
    // 8 MiB, four times a test thread's default: about 21 KiB for each of the 383 levels,
    // still a pin on a runaway frame. The default 2 MiB left about 5 KiB a level, a margin that
    // coverage instrumentation and the code around it moved enough to overflow on Linux ARM64
    // in a change that touched no emitter code (#5531).
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(emit_yaml_value_panics_past_nesting_depth_limit_1017_body)
        .expect("spawn")
        .join()
        .expect("the body asserts the panic itself");
}

fn emit_yaml_value_panics_past_nesting_depth_limit_1017_body() {
    use succinctly::jq::MAX_VALUE_TREE_DEPTH;

    let config = OutputConfig {
        output_format: OutputFormat::Yaml,
        compact: false,
        raw_output: false,
        nul_output: false,
        join_output: false,
        ascii_output: false,
        sort_keys: false,
        no_doc: false,
        no_doc_flag: false,
        indent_str: String::new(),
        compact_seq_indent: false,
        use_color: false,
        json_sourced_floats: false,
        results_are_copies: false,
    };

    let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
    let _ = emit_yaml_value(&under, &CommentTree::empty(), &config, "", false);

    let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        emit_yaml_value(&over, &CommentTree::empty(), &config, "", false)
    }));
    assert!(
        result.is_err(),
        "emit_yaml_value should panic at MAX_VALUE_TREE_DEPTH"
    );
}

/// Run `body` on a thread with a real 64 MiB stack, registered as the native-stack floor's
/// budget and armed the way `run_yq` arms it (#5876). Returns what `body` returns.
fn on_the_floor<R: Send + 'static>(body: impl FnOnce() -> R + Send + 'static) -> R {
    const STACK: usize = 64 * 1024 * 1024;
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            succinctly::jq::with_stack_budget(STACK, || {
                succinctly::jq::with_value_depth_on_stack_floor(body)
            })
        })
        .expect("spawn")
        .join()
        .expect("the body catches the walk's own panic")
}

/// The message of the depth-guard panic `walk` raises, or `None` if it returns.
fn depth_guard_message_of(walk: impl FnOnce()) -> Option<String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(walk))
        .err()
        .map(|payload| {
            depth_guard_panic_message(&*payload).expect("only a depth guard may panic here")
        })
}

/// #5876: with the floor armed, the presentation and emission walks pass the 384-level
/// constant and refuse only where their own frames have spent half the stack, with the
/// floor's message -- the panic `run_yq` reports as a clean error -- not a stack overflow.
#[test]
fn yq_walks_over_a_built_value_are_bounded_by_the_floor_5876() {
    let config = OutputConfig {
        output_format: OutputFormat::Yaml,
        compact: false,
        raw_output: false,
        nul_output: false,
        join_output: false,
        ascii_output: false,
        sort_keys: false,
        no_doc: false,
        no_doc_flag: false,
        indent_str: String::new(),
        compact_seq_indent: false,
        use_color: false,
        json_sourced_floats: false,
        results_are_copies: false,
    };
    let refusal = succinctly::jq::STACK_FLOOR_NESTING_MESSAGE;
    let (reconcile, emit) = on_the_floor(move || {
        use succinctly::jq::MAX_VALUE_TREE_DEPTH;
        // Past the constant, well inside the floor: both walks answer.
        let past = linear_array_nest(MAX_VALUE_TREE_DEPTH + 600);
        let past_tree = styled_comment_tree_nest(MAX_VALUE_TREE_DEPTH + 600);
        let answered = depth_guard_message_of(|| {
            let _ = reconcile_presentation(&past, &past_tree, &past, &[]);
            let _ =
                reconcile_presentation(&past, &CommentTree::Silent(SilentKind::Array), &past, &[]);
            let _ = emit_yaml_value(&past, &CommentTree::empty(), &config, "", false);
        });
        assert_eq!(answered, None, "the walks stop at the constant");
        // Far past what 32 MiB (half the stack) can hold at any frame size. The dense arms
        // spend a few KiB a level, so a tree that says something at every level of 100,000
        // reaches the floor; over a silent tree the shortcut's own walk has to, at 2,000,000.
        let deep = linear_array_nest(100_000);
        let deep_tree = styled_comment_tree_nest(100_000);
        let dense = depth_guard_message_of(|| {
            let _ = reconcile_presentation(&deep, &deep_tree, &deep, &[]);
        });
        assert_eq!(
            dense.as_deref(),
            Some(succinctly::jq::STACK_FLOOR_NESTING_MESSAGE)
        );
        let far = linear_array_nest(2_000_000);
        let reconcile = depth_guard_message_of(|| {
            let _ =
                reconcile_presentation(&far, &CommentTree::Silent(SilentKind::Array), &far, &[]);
        });
        let emit = depth_guard_message_of(|| {
            let _ = emit_yaml_value(&far, &CommentTree::empty(), &config, "", false);
        });
        (reconcile, emit)
    });
    assert_eq!(reconcile.as_deref(), Some(refusal));
    assert_eq!(emit.as_deref(), Some(refusal));
}

/// #3278, #5876: `run_yq` arms the native-stack floor, but a thread that registered no floor
/// (every library embedder, and this unit test) keeps the 384-level bound exactly. A value
/// built past it and then written reaches the emission pipeline's depth assert, a panic with
/// no `Result` to thread it through, and `run_yq` reports exactly that panic as yq's own error
/// status instead of an uncaught exit 101. The CLI's registered floor moves where this fires
/// (see `yq_walks_over_a_built_value_are_bounded_by_the_floor_5876`), not whether it is caught.
#[test]
fn run_yq_reports_a_deep_built_value_without_a_floor_as_a_clean_error_3278() {
    // A large stack with no floor registered on it: a debug build's evaluator frames for a
    // recursive `def` run to hundreds of KiB a level, so 400 levels overflow the default
    // 2 MiB test thread (and 64 MiB) long before the depth assert is reached. The CLI gives a
    // debug build 2 GiB for the same reason; this is address space until a page is touched.
    std::thread::Builder::new()
        .stack_size(1024 * 1024 * 1024)
        .spawn(|| {
            use clap::Parser;
            let dir = tempfile::tempdir().expect("tempdir");
            let input = dir.path().join("in.yaml");
            std::fs::write(&input, "a: 1\n").expect("write input");
            let deep = "def deep(m): if m == 0 then . else [deep(m - 1)] end; deep(400)";
            let command = crate::cli::YqCommand::parse_from([
                "yq",
                "--jq-extensions",
                "-o",
                "json",
                "-I0",
                deep,
                input.to_str().expect("utf-8 path"),
            ]);
            let code = run_yq(command).expect("a clean exit status, not an error or a panic");
            assert_eq!(code, exit_codes::YQ_FAILURE);
        })
        .expect("spawn")
        .join()
        .expect("run_yq returns instead of unwinding");
}

/// `{"k":{"k":...{}...}}`, `depth` levels of `"k"` nesting, terminating
/// in `{}` -- mirrors `eval_generic.rs`'s own `linear_nest`.
fn linear_json_nest(depth: usize) -> String {
    format!("{}{{}}{}", "{\"k\":".repeat(depth), "}".repeat(depth))
}

/// #999: `to_owned_canonicalizing_numbers` is a genuinely separate
/// recursion from `to_owned` (kept local to this file rather than
/// added to the shared library, #999 review), so its own
/// `check_nesting_depth` call needed its own pinning test. 255/256,
/// not `MAX_VALUE_TREE_DEPTH`'s 384: this walks a `DocumentCursor`
/// directly, the same recursion shape `to_owned_at_depth` guards with
/// the tighter `MAX_NESTING_DEPTH`, not the looser guard the old
/// two-pass code's *second* pass (over an already-materialized
/// `OwnedValue` tree) used.
///
/// Updated for #2282: this guard now returns a catchable `EvalError`
/// rather than panicking (`check_nesting_depth`, not
/// `assert_nesting_depth`) -- see that call site's own doc comment for
/// why. `catch_unwind` is no longer needed or correct here.
#[test]
fn to_owned_canonicalizing_numbers_raises_past_nesting_depth_limit_999() {
    let json = linear_json_nest(255);
    let index = JsonIndex::build(json.as_bytes());
    let cursor = index.root(json.as_bytes());
    let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
    assert!(matches!(owned, OwnedValue::Object(_)));

    let json = linear_json_nest(256);
    let index = JsonIndex::build(json.as_bytes());
    let cursor = index.root(json.as_bytes());
    let result = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0);
    assert!(
        result.is_err(),
        "to_owned_canonicalizing_numbers should raise a catchable error at depth 256"
    );
}

/// #999: `to_owned_canonicalizing_numbers` collapses every number
/// straight to `Int`/`Float`, unlike `to_owned`'s `NumberLiteral` --
/// pins the exact behavior the fused single-pass replaces `to_owned` +
/// `canonicalize_json_numbers`'s two-pass sequence with
/// (`yq_cli_tests.rs`'s golden/CLI tests cover the end-to-end CLI
/// behavior; this pins the function's own contract directly).
#[test]
fn to_owned_canonicalizing_numbers_collapses_number_literals() {
    let json = br#"{"int": 1, "float": 1.50, "exp": 1e2, "neg": -3, "arr": [1.0, 2], "s": "x", "b": true, "n": null}"#;
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
    let OwnedValue::Object(map) = owned else {
        panic!("expected an object")
    };
    assert_eq!(map.get("int"), Some(&OwnedValue::Int(1)));
    assert_eq!(map.get("float"), Some(&OwnedValue::Float(1.5)));
    assert_eq!(map.get("exp"), Some(&OwnedValue::Float(100.0)));
    assert_eq!(map.get("neg"), Some(&OwnedValue::Int(-3)));
    assert_eq!(
        map.get("arr"),
        Some(&OwnedValue::Array(
            vec![OwnedValue::Float(1.0), OwnedValue::Int(2)].into()
        ))
    );
    assert_eq!(
        map.get("s"),
        Some(&OwnedValue::String("x".to_string().into()))
    );
    assert_eq!(map.get("b"), Some(&OwnedValue::Bool(true)));
    assert_eq!(map.get("n"), Some(&OwnedValue::Null));

    // No `NumberLiteral` anywhere in the result -- every number
    // collapsed, unlike `to_owned`'s own output for the same input.
    for v in map.values() {
        assert!(
            !matches!(v, OwnedValue::NumberLiteral(..)),
            "found a NumberLiteral in canonicalized output: {v:?}"
        );
    }
}

/// #999 review: `to_owned_canonicalizing_numbers_at_depth`'s `as_i64`/
/// `as_f64` fallback arms (reached when `number_literal()` returns
/// `None`) looked unreachable via JSON at first glance -- but the
/// semi-index scanner accepts a *wider* set of number spans than
/// `is_valid_number`'s strict RFC 8259 check (#966's own doc comment on
/// `number_literal()`), and `as_i64`/`as_f64` parse that same raw span
/// with Rust's own, more lenient `str::parse`. A trailing- or
/// leading-dot span (`5.`, `.5`) is exactly that: RFC 8259 requires a
/// digit on both sides of the decimal point, so `is_valid_number`
/// rejects it and `number_literal()` returns `None` -- but Rust's
/// `f64::from_str` accepts both forms outright, so `as_f64` succeeds
/// where the strict path declined. Confirmed live (`succinctly yq
/// --input-format json 'to_entries'`) before writing this as a unit
/// test: real yq's JSON reader rejects the leading-dot span as a parse
/// error, unlike this crate's lenient semi-indexer, so `.5` pins *this*
/// crate's own accepted behavior. The trailing-dot one is oracle-matched
/// since #6063: `{"n":5.}` is `{"n":5}` in yq's `-p json` reader, so the
/// whole-valued span is the integer and the fractional one stays a float.
#[test]
fn to_owned_canonicalizing_numbers_falls_back_to_as_f64_for_lenient_spans() {
    for (json, whole) in [
        (br#"{"n": 5.}"#.as_slice(), true),
        (br#"{"n": -0.}"#.as_slice(), true),
        (br#"{"n": .5}"#.as_slice(), false),
    ] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
        let OwnedValue::Object(map) = owned else {
            panic!("expected an object for {json:?}")
        };
        assert!(
            if whole {
                matches!(map.get("n"), Some(OwnedValue::Int(_)))
            } else {
                matches!(map.get("n"), Some(OwnedValue::Float(_)))
            },
            "unexpected number for {json:?}, got {:?}",
            map.get("n")
        );
    }
}

/// #999 review, flipped by #3222: a span that is no number at all
/// (multiple decimal points, a bare minus, a trailing exponent marker
/// with no digits, ...) used to fall through every arm to `Null`. The
/// index now reads it as an error value, so this materializer raises a
/// decode failure -- real yq's JSON reader rejects the document too
/// (`strconv.ParseFloat: parsing "1.2.3": invalid syntax`), and so does
/// `to_owned`.
#[test]
fn to_owned_canonicalizing_numbers_raises_on_unparseable_spans_3222() {
    for json in [
        br#"{"n": 1.2.3}"#.as_slice(),
        br#"{"n": 1-2}"#.as_slice(),
        br#"{"n": 1e}"#.as_slice(),
    ] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let err = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
            .expect_err("a malformed number must not materialize");
        assert!(err.is_decode_failure(), "{json:?}: {err:?}");
    }
}

/// #1975: `to_owned_canonicalizing_numbers` (the `parse_input` bridge
/// behind `--input-format json` under `--slurp`/`--eval-all`) had
/// neither the #1677 malformed-`,`/`:` delimiter check nor the #1194
/// unpaired-tail check at all -- unlike its `eval_generic::to_owned_at_depth`
/// sibling this function's own doc comment claims to mirror. Confirmed
/// live before this fix: `yq --input-format json --slurp -o=json '.[0] |
/// keys_unsorted'` on `{"a" 1, "b": 2}` silently returned `["a","b"]`
/// with exit 0, where every other route into the evaluator (`jq`,
/// `jq --slurp`, `yq --input-format json` without `--slurp`) correctly
/// raised.
#[test]
fn to_owned_canonicalizing_numbers_raises_on_malformed_delimiter_1975() {
    for json in [
        &br#"{"a" 1, "b": 2}"#[..], // missing ':'
        &br#"{"a": 1 "b": 2}"#[..], // missing ','
        &br#"{"a"}"#[..],           // unpaired tail
    ] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
            .expect_err(&format!("{json:?} is not well-formed JSON"));
    }

    // Well-formed data is unaffected.
    let json = br#"{"a": 1, "b": 2}"#;
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
    assert_eq!(
        owned,
        OwnedValue::Object(
            IndexMap::from([
                ("a".to_string(), OwnedValue::Int(1)),
                ("b".to_string(), OwnedValue::Int(2)),
            ])
            .into()
        )
    );

    // The array arm has the identical gap for a missing ','.
    let json = br"[1 2, 3]";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
        .expect_err("a missing ',' between array elements is not well-formed JSON");
}

/// #1975 review round 1: two more gaps in the same function, found by
/// comparing against `eval_generic::to_owned_at_depth` field-by-field
/// rather than trusting this function's own "mirrors exactly" doc
/// comment. Both used to silently drop or null out a structurally
/// invalid document instead of raising, the same #1194 class the
/// delimiter-fault fix above addresses.
#[test]
fn to_owned_canonicalizing_numbers_raises_on_structural_faults_1975() {
    // A key JSON's grammar never allowed at all (not a decode failure --
    // a bare, non-string key) used to be silently dropped along with its
    // value, the exact `if let Some(key) = ... {}`-no-`else` pattern
    // #1679 already fixed at five other call sites.
    let json = br#"{"a": 1, 123: 2, "b": 3}"#;
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
        .expect_err("a non-string key is not well-formed JSON");

    // A structurally malformed value token (not a decode failure -- a
    // span the semi-index could not classify as any JSON token) used to
    // materialize as `null` instead of raising.
    let json = br"[xyz123]";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
        .expect_err("an unclassifiable value token is not well-formed JSON");
}

/// #2262: `to_owned_canonicalizing_numbers` gained #1975's #1677/#1194
/// checks, but never #2211's `container_gap_ok` or #2243's
/// `trailing_element_gap_ok` -- unlike its `eval_generic::
/// to_owned_cursor_at_depth` counterpart, which has both. This is the
/// live, CLI-reachable half of #2262: confirmed before this fix,
/// `echo '[1,]' | succinctly yq --slurp --input-format json -o json
/// '.[0]'` printed `1` at exit 0, where real yq (v4.53.3, `yq eval-all
/// -p json -o json '.[0]' -`) rejects the document outright.
#[test]
fn to_owned_canonicalizing_numbers_raises_on_trailing_comma_2262() {
    for json in [&br"[1,]"[..], &br#"{"a":1,}"#[..]] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).expect_err(&format!(
            "{json:?}: a trailing comma after a real last child is not JSON"
        ));
    }

    // Well-formed data is unaffected.
    let json = br#"{"a":1,"b":2}"#;
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap();
    assert_eq!(
        owned,
        OwnedValue::Object(
            IndexMap::from([
                ("a".to_string(), OwnedValue::Int(1)),
                ("b".to_string(), OwnedValue::Int(2)),
            ])
            .into()
        )
    );
    let json = br"[1,2,3]";
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    assert_eq!(
        to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap(),
        OwnedValue::Array(vec![OwnedValue::Int(1), OwnedValue::Int(2), OwnedValue::Int(3),].into())
    );
}

/// #2781: a stray `,` with *zero* real children (`[,]`, `{,}`) at the
/// *true top level* now raises, closing the one case #2403 left --
/// `parse_input`'s JSON arm always holds the root cursor, it just was
/// not being passed through to this function, so `tail_gap_ok` fell back
/// to the cursor-less `child_tail_gap_ok`, which can only see a last
/// child and so missed an empty container's own stray comma. With the
/// root cursor threaded down, `container_tail_gap_ok` closes it exactly
/// as it already did for every nested container (#2403). The `{,}` row
/// is a deliberate behavior change beyond `[,]`, not a side effect:
/// real yq accepts top-level `{,}` (`{}`), but this function's nested
/// arm already rejected `{"a":{,}}` before this fix (`{,}` remains
/// accepted only at the top level) -- passing the root cursor makes the
/// top level consistent with every level below it rather than carving
/// out an exception to preserve an accidental agreement with the
/// reference. That mapping-grammar divergence is recorded under #2777,
/// not reintroduced here as a special case.
#[test]
fn to_owned_canonicalizing_numbers_raises_on_top_level_stray_comma_in_empty_container_2781() {
    for json in [&br"[,]"[..], &br"{,}"[..]] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let err = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
            .expect_err("a stray comma in a top-level empty container is not JSON");
        assert!(
            err.message.contains("Invalid JSON text"),
            "{json:?}: message: {}",
            err.message
        );
    }
}

/// #2781 regression guard: a well-formed top-level empty container
/// (`[]`, `{}`) -- including with inner whitespace, the shape most
/// likely to false-positive against the check above -- is unaffected.
#[test]
fn to_owned_canonicalizing_numbers_wellformed_top_level_empty_container_unaffected_2781() {
    for json in [&br"[]"[..], &br"[ ]"[..], &br"{}"[..], &br"{ }"[..]] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let owned = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
            .unwrap_or_else(|e| panic!("{json:?}: expected Ok, got {e:?}"));
        assert!(
            matches!(&owned, OwnedValue::Array(v) if v.is_empty())
                || matches!(&owned, OwnedValue::Object(m) if m.is_empty()),
            "{json:?}: expected an empty container, got {owned:?}"
        );
    }
}

/// #2403: unlike the true top level (pinned above as a permanent,
/// documented gap), a *nested* stray `,` in an empty container now
/// raises -- every recursive call below the top level has a real cursor
/// to the child it just resolved, which #2403 threads through as this
/// function's own `cursor` parameter (the same fix #2358 already
/// applied to `eval_generic::to_owned_at_depth`) specifically so
/// `container_tail_gap_ok` (not `child_tail_gap_ok`'s weaker,
/// cursor-less fallback) can close #2211's `{,}`/`[,]` check one level
/// down. Confirmed live and CLI-reachable: `echo '{"a": [,]}' |
/// succinctly yq --slurp --input-format json -o json '.[0]'` used to
/// silently accept the document; real yq v4.53.3 rejects it.
#[test]
fn to_owned_canonicalizing_numbers_raises_on_nested_stray_comma_in_empty_container_2403() {
    for json in [&br#"{"a": {,}}"#[..], &br#"{"a": [,]}"#[..]] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let err = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
            .expect_err("a stray comma in a nested empty container is not JSON");
        assert!(
            err.message.contains("Invalid JSON text"),
            "{json:?}: message: {}",
            err.message
        );
    }
}

/// #2403 regression guard: the pre-existing nested trailing-comma check
/// (`{"a":1,}` / `[1,]`, #2262 -- already reachable at nested depth
/// before #2403, via the same `last_field`/`last_elem` cursor
/// `child_tail_gap_ok` always used) is unaffected by #2403 routing that
/// check through `container_tail_gap_ok` instead, one level down.
#[test]
fn to_owned_canonicalizing_numbers_raises_on_nested_trailing_comma_2403() {
    for json in [&br#"{"a": {"b":1,}}"#[..], &br#"{"a": [1,]}"#[..]] {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let err = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
            .expect_err("a stray trailing comma after a real nested child is not JSON");
        assert!(
            err.message.contains("Invalid JSON text"),
            "{json:?}: message: {}",
            err.message
        );
    }
}

/// #2403: ordinary well-formed nested containers -- including a nested
/// empty container, the exact shape the new check above targets --
/// round-trip unaffected.
#[test]
fn to_owned_canonicalizing_numbers_wellformed_nested_containers_unaffected_2403() {
    let json = br#"{"a": [1,2,{"b":3}], "c": {}, "d": []}"#;
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let expected = OwnedValue::Object(
        IndexMap::from([
            (
                "a".to_string(),
                OwnedValue::Array(
                    vec![
                        OwnedValue::Int(1),
                        OwnedValue::Int(2),
                        OwnedValue::Object(
                            IndexMap::from([("b".to_string(), OwnedValue::Int(3))]).into(),
                        ),
                    ]
                    .into(),
                ),
            ),
            ("c".to_string(), OwnedValue::Object(IndexMap::new().into())),
            ("d".to_string(), OwnedValue::array()),
        ])
        .into(),
    );
    assert_eq!(
        to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0).unwrap(),
        expected
    );
}

/// [`linear_comment_tree_nest`] where every level says something (a flow style), so
/// `reconcile_presentation` takes its dense arms down the whole nest and not the shortcut over
/// a silent tree (#6880): the walk whose recursive frame the depth guards bound.
fn styled_comment_tree_nest(depth: usize) -> CommentTree {
    let mut t = CommentTree::empty();
    for _ in 0..depth {
        t = CommentTree::array(NodeMeta::from_comment_and_style(None, "flow"), vec![t]);
    }
    t
}

/// `depth` levels of single-child `CommentTree::Array` nesting, mirroring
/// [`linear_array_nest`]'s `OwnedValue` shape.
fn linear_comment_tree_nest(depth: usize) -> CommentTree {
    let mut t = CommentTree::empty();
    for _ in 0..depth {
        t = CommentTree::array(NodeMeta::empty(), vec![t]);
    }
    t
}

/// #3614: `-P` keeps the quoting of a string yq's encoder keeps quoted -- a YAML 1.1 bool
/// spelling, in any case -- and remembers every other quoted string as a string, so one that
/// reads as a timestamp or a number once plain is quoted. Plain scalars and non-strings
/// carry no style.
#[test]
fn strip_presentation_style_keeps_bool_word_quotes_and_remembers_strings_3614() {
    for word in [
        "y", "Y", "yes", "Yes", "YES", "n", "No", "on", "ON", "off", "oFf", "yEs",
    ] {
        assert!(is_yaml_11_bool_word(word), "{word}");
    }
    for word in ["t", "f", "true", "null", "yesno", "", "ye", "of", "1"] {
        assert!(!is_yaml_11_bool_word(word), "{word}");
    }

    let leaf =
        |style: &'static str| CommentTree::leaf(NodeMeta::from_comment_and_style(None, style));
    let string = |s: &str| OwnedValue::String(s.to_string().into());
    let style_of = |value: &OwnedValue, style: &'static str| {
        strip_presentation_style(value, &leaf(style)).style()
    };
    assert_eq!(style_of(&string("yes"), "double"), "double");
    assert_eq!(style_of(&string("On"), "single"), "single");
    assert_eq!(
        style_of(&string("2001-12-14"), "double"),
        VALUE_STYLE_STRING
    );
    assert_eq!(style_of(&string("a"), "single"), VALUE_STYLE_STRING);
    // Plain, and not a string: nothing to remember.
    assert_eq!(style_of(&string("yes"), ""), "");
    assert_eq!(style_of(&OwnedValue::Int(1), "double"), "");
    // A value that does not match the tree's shape is read as `null`.
    let mismatched = CommentTree::array(
        NodeMeta::from_comment_and_style(None, "flow"),
        vec![leaf("double")],
    );
    let stripped = strip_presentation_style(&string("x"), &mismatched);
    assert_eq!(stripped.style(), "");
    assert_eq!(stripped.at_index(0).style(), "");

    // Keys: a quoted bool spelling keeps its style, any other quoted key is a string.
    let mut fields = IndexMap::new();
    fields.insert("on".to_string(), leaf(""));
    fields.insert("a".to_string(), leaf(""));
    fields.insert("n".to_string(), leaf(""));
    let mut keys = IndexMap::new();
    keys.insert(
        "on".to_string(),
        succinctly::jq::eval_generic::KeyMeta::new(None, false, "single").unwrap(),
    );
    keys.insert(
        "a".to_string(),
        succinctly::jq::eval_generic::KeyMeta::new(None, false, "double").unwrap(),
    );
    let tree = CommentTree::object(NodeMeta::empty(), fields, keys);
    let value = OwnedValue::Object(
        IndexMap::from([
            ("on".to_string(), OwnedValue::Int(1)),
            ("a".to_string(), OwnedValue::Int(2)),
            ("n".to_string(), OwnedValue::Int(3)),
        ])
        .into(),
    );
    let stripped = strip_presentation_style(&value, &tree);
    assert_eq!(stripped.key_style("on"), "single");
    assert_eq!(stripped.key_style("a"), KEY_STYLE_STRING);
    assert_eq!(stripped.key_style("n"), "");
}

/// #1017: `strip_presentation_style` had no guard, reachable on a
/// `CommentTree` built up alongside a computed value with no live
/// document cursor behind it.
#[test]
fn strip_presentation_style_panics_past_nesting_depth_limit_1017() {
    use succinctly::jq::MAX_VALUE_TREE_DEPTH;

    let under = linear_comment_tree_nest(MAX_VALUE_TREE_DEPTH - 1);
    let _ = strip_presentation_style(&OwnedValue::Null, &under);

    let over = linear_comment_tree_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        strip_presentation_style(&OwnedValue::Null, &over)
    }));
    assert!(
        result.is_err(),
        "strip_presentation_style should panic at MAX_VALUE_TREE_DEPTH"
    );
}

// -- #870: write-path resolution -------------------------------------
//
// `collect_write_targets` is only ever *called* behind
// `is_alias_sensitive_assign`, so several of its arms cannot be reached
// from a CLI filter string even though every one of them is load-bearing
// if that gate ever widens. Exercised directly here, in the same spirit
// as the `emit_yaml_value` flow-style test above.

fn assign(path: Expr) -> Expr {
    Expr::Assign {
        path: Box::new(path),
        value: Box::new(Expr::Identity),
    }
}

fn targets_of(expr: &Expr) -> Option<Vec<(Vec<PathStep>, WriteKind)>> {
    collect_write_targets(expr, None).map(|ts| ts.into_iter().map(|t| (t.path, t.kind)).collect())
}

/// A leading `.` contributes no step: `.` is the node you are already
/// at, so `. = x` targets the root and `.a` is one step, not two.
#[test]
fn collect_write_targets_identity_path_is_the_root_870() {
    assert_eq!(
        targets_of(&assign(Expr::Identity)),
        Some(vec![(vec![], WriteKind::Set)])
    );
    assert_eq!(
        targets_of(&assign(Expr::Pipe(
            vec![Expr::Identity, Expr::Field("a".into()),].into()
        ))),
        Some(vec![(vec![PathStep::Key("a".into())], WriteKind::Set)])
    );
}

/// `Paren`/`Optional` are transparent on both sides: around the whole
/// write (`(.a = 1)?`) and around the path itself (`(.a)? = 1`).
#[test]
fn collect_write_targets_unwraps_paren_and_optional_870() {
    let a = || PathStep::Key("a".into());
    for path in [
        Expr::Paren(Box::new(Expr::Field("a".into()))),
        Expr::Optional(Box::new(Expr::Field("a".into()))),
    ] {
        assert_eq!(
            targets_of(&assign(path)),
            Some(vec![(vec![a()], WriteKind::Set)])
        );
    }
    for wrap in [
        Expr::Paren(Box::new(assign(Expr::Field("a".into())))),
        Expr::Optional(Box::new(assign(Expr::Field("a".into())))),
    ] {
        assert_eq!(targets_of(&wrap), Some(vec![(vec![a()], WriteKind::Set)]));
    }
    // ...including a parenthesised `del` path, which reaches `push`'s
    // own `Paren` arm rather than `static_path_steps`'.
    assert_eq!(
        targets_of(&Expr::Builtin(Builtin::Del(Box::new(Expr::Paren(
            Box::new(Expr::Field("a".into()))
        ))))),
        Some(vec![(vec![a()], WriteKind::Del)])
    );
}

/// The pass-through stages `is_alias_sensitive_assign` allows alongside
/// a write contribute no target of their own, and must not make the
/// whole pipe unresolvable.
#[test]
fn collect_write_targets_pass_through_stages_contribute_nothing_870() {
    for stage in [
        Expr::Identity,
        Expr::Builtin(Builtin::Empty),
        Expr::Builtin(Builtin::Debug),
        Expr::Builtin(Builtin::Select(Box::new(Expr::Identity))),
    ] {
        assert_eq!(
            targets_of(&Expr::Pipe(
                vec![assign(Expr::Field("a".into())), stage].into()
            )),
            Some(vec![(vec![PathStep::Key("a".into())], WriteKind::Set)])
        );
    }
}

/// A generator is accepted on a `del`'s left, where it means "remove
/// each of these", and rejected on an assignment's, where it is not
/// valid syntax to begin with — accepting it there would invent a write
/// the evaluator never performs.
#[test]
fn collect_write_targets_comma_is_del_only_870() {
    let branches = vec![
        Expr::Index { idx: 0, key: None },
        Expr::Index { idx: 2, key: None },
    ];
    assert_eq!(
        targets_of(&Expr::Builtin(Builtin::Del(Box::new(Expr::Comma(
            branches.clone()
        ))))),
        Some(vec![
            (vec![PathStep::Index(0)], WriteKind::Del),
            (vec![PathStep::Index(2)], WriteKind::Del),
        ])
    );
    assert_eq!(targets_of(&assign(Expr::Comma(branches))), None);
}

/// Anything whose resolved path depends on the document — a computed
/// key, an iterate, a slice — makes the whole expression unresolvable,
/// so reconciliation falls back to the positional walk rather than
/// acting on a path it only guessed at.
#[test]
fn collect_write_targets_rejects_non_static_paths_870() {
    for path in [
        Expr::IndexExpr {
            target: Box::new(Expr::Field("arr".into())),
            key: Box::new(Expr::Field("i".into())),
        },
        Expr::Iterate,
        Expr::Slice {
            start: None,
            end: None,
            start_key: None,
            end_key: None,
        },
    ] {
        assert_eq!(targets_of(&assign(path)), None);
    }
    // A stage that is neither a write nor a pass-through is rejected
    // whole, even though `is_alias_sensitive_assign` would not let one
    // reach here today.
    assert_eq!(targets_of(&Expr::Field("a".into())), None);
}

/// #8461: a `del` ending in slices targets the node the slices were taken from; the other
/// shapes stay unresolved.
#[test]
fn collect_write_targets_reads_a_del_of_a_slice_as_a_del_of_the_sliced_node_8461() {
    let paths = |program: &str| -> Option<Vec<Vec<PathStep>>> {
        let expr = jq::parse_with_mode(program, jq::ParserMode::Yq).unwrap();
        collect_write_targets(&expr, None).map(|ts| ts.into_iter().map(|t| t.path).collect())
    };
    let s0 = vec![PathStep::Key("s".into()), PathStep::Index(0)];
    for program in [
        "del(.s[0][0:])",
        "del(.s[0][0:][1:2])",
        "del(.s[0] | .[0:])",
        "del(.s[0][(length - 1):])",
    ] {
        assert_eq!(paths(program), Some(vec![s0.clone()]), "{program}");
    }
    assert_eq!(
        paths("del(.a.b[0:])"),
        Some(vec![vec![
            PathStep::Key("a".into()),
            PathStep::Key("b".into())
        ]])
    );
    for program in [
        // Nothing in front of the slice: yq deletes nothing.
        "del(.[0:])",
        // A computed bound under a mapping key may delete nothing.
        "del(.a.b[(length - 1):])",
        // The run is not the end of the path, or its prefix is not static.
        "del(.s[0:][0])",
        "del(.s[0:][0][1:])",
        "del(.s[][0:])",
        // Only `del` reads a slice this way.
        ".s[0][0:] = [1]",
    ] {
        assert_eq!(paths(program), None, "{program}");
    }
}

/// #7236: `.[]` is a path step only for a write of a closed literal, which builds the node each
/// member is replaced by. A write that reads the node (`.[] |= .`, a compound assign) has no such
/// step, nor has a `del`; a `del` of an index beside one is kept (the step names no slot to
/// renumber).
#[test]
fn collect_write_targets_reads_each_only_for_a_literal_write_7236() {
    let one = || Expr::Literal(succinctly::jq::Literal::Int(1));
    let literal = || Expr::Array(Box::new(one()));
    let each_of = |path: Vec<Expr>| Expr::Pipe(path.into());
    let update = |path: Expr, filter: Expr| Expr::Update {
        path: Box::new(path),
        filter: Box::new(filter),
    };
    let set = vec![(vec![PathStep::Each], WriteKind::Set)];

    assert_eq!(targets_of(&update(Expr::Iterate, literal())), Some(set));
    assert_eq!(
        targets_of(&Expr::Assign {
            path: Box::new(each_of(vec![Expr::Field("a".into()), Expr::Iterate])),
            value: Box::new(literal()),
        }),
        Some(vec![(
            vec![PathStep::Key("a".into()), PathStep::Each],
            WriteKind::Set
        )])
    );
    // The body reads the node, the operator reads it, or the write is a `del`.
    assert_eq!(targets_of(&update(Expr::Iterate, Expr::Identity)), None);
    assert_eq!(
        targets_of(&Expr::CompoundAssign {
            path: Box::new(Expr::Iterate),
            op: AssignOp::Add,
            value: Box::new(literal()),
        }),
        None
    );
    assert_eq!(
        targets_of(&Expr::Builtin(Builtin::Del(Box::new(Expr::Iterate)))),
        None
    );
    // Another write beside it is kept, a `del` too.
    let other = update(Expr::Field("b".into()), literal());
    assert_eq!(
        targets_of(&Expr::Pipe(
            vec![other, update(Expr::Iterate, literal())].into()
        )),
        Some(vec![
            (vec![PathStep::Key("b".into())], WriteKind::Set),
            (vec![PathStep::Each], WriteKind::Set),
        ])
    );
    let del = Expr::Builtin(Builtin::Del(Box::new(Expr::Index { idx: 0, key: None })));
    assert_eq!(
        targets_of(&Expr::Pipe(
            vec![del, update(Expr::Iterate, literal())].into()
        )),
        Some(vec![
            (vec![PathStep::Index(0)], WriteKind::Del),
            (vec![PathStep::Each], WriteKind::Set),
        ])
    );
}

/// #7236: a literal piped through stages that only pass it on is closed (`[1] | .`, `[1] | debug`),
/// and one piped through anything else, or no stage at all, is not; `set_owned_at` updates
/// containers through `PathStep::Each` and rejects scalars and `PathStep::Spelled`; and
/// `chain_stages_of` declines comma LHS paths past its 32-branch cap.
#[test]
fn a_literal_through_identity_stages_is_closed_7236() {
    let lit = || Expr::Array(Box::new(Expr::Literal(succinctly::jq::Literal::Int(1))));
    let pipe = |stages: Vec<Expr>| Expr::Pipe(stages.into());
    assert!(is_closed_literal(&pipe(vec![lit(), Expr::Identity])));
    assert!(is_closed_literal(&pipe(vec![
        lit(),
        Expr::Paren(Box::new(Expr::Identity)),
        Expr::Builtin(Builtin::Debug)
    ])));
    assert!(!is_closed_literal(&pipe(vec![
        lit(),
        Expr::Builtin(Builtin::Length)
    ])));
    assert!(!is_closed_literal(&pipe(vec![Expr::Identity, lit()])));
    assert!(!is_closed_literal(&pipe(vec![])));

    let mut arr = OwnedValue::Array(vec![OwnedValue::Int(1)].into());
    assert_eq!(
        set_owned_at(&mut arr, &[PathStep::Each], OwnedValue::Int(2)),
        Some(())
    );
    assert_eq!(arr, OwnedValue::Array(vec![OwnedValue::Int(2)].into()));
    let mut obj =
        OwnedValue::Object(IndexMap::from_iter([("a".to_string(), OwnedValue::Int(1))]).into());
    assert_eq!(
        set_owned_at(&mut obj, &[PathStep::Each], OwnedValue::Int(2)),
        Some(())
    );
    assert_eq!(
        obj,
        OwnedValue::Object(IndexMap::from_iter([("a".to_string(), OwnedValue::Int(2))]).into())
    );
    let mut scalar = OwnedValue::Int(1);
    assert_eq!(
        set_owned_at(&mut scalar, &[PathStep::Each], OwnedValue::Int(2)),
        None
    );
    assert_eq!(
        set_owned_at(
            &mut arr,
            &[PathStep::Spelled(0, "0".into())],
            OwnedValue::Int(3)
        ),
        None
    );
    let wide_lhs = Expr::Comma((0..33).map(|i| Expr::Index { idx: i, key: None }).collect());
    assert!(chain_stages_of(&Expr::Update {
        path: Box::new(wide_lhs),
        filter: Box::new(lit()),
    })
    .is_none());
}

fn setpath(path: Expr, value: Expr) -> Expr {
    Expr::Builtin(Builtin::SetPath(Box::new(path), Box::new(value)))
}

fn delpaths(paths: Expr) -> Expr {
    Expr::Builtin(Builtin::DelPaths(Box::new(paths)))
}

fn array_of(items: Vec<Expr>) -> Expr {
    match <[Expr; 1]>::try_from(items) {
        Ok([single]) => Expr::Array(Box::new(single)),
        Err(items) => Expr::Array(Box::new(Expr::Comma(items))),
    }
}

fn str_lit(s: &str) -> Expr {
    Expr::Literal(Literal::String(s.into()))
}

/// `setpath`/`delpaths` name their path as an array literal of string
/// and integer keys (`literal_path_steps`); anything else -- a path
/// that isn't an array literal at all, a `delpaths` list that doesn't
/// hold exactly one path, or a path array containing something other
/// than a string/integer key -- makes the whole write unresolvable,
/// same as a computed bracket key does for `static_path_steps`.
#[test]
fn literal_path_steps_rejects_non_array_and_odd_items_870() {
    // Not an array literal at all.
    assert_eq!(targets_of(&setpath(Expr::Identity, Expr::Identity)), None);
    assert_eq!(targets_of(&delpaths(Expr::Identity)), None);
    // `delpaths`' own list holds a path that isn't an array literal.
    assert_eq!(targets_of(&delpaths(array_of(vec![Expr::Identity]))), None);
    // `delpaths` accepts multiple sequential paths (#8762) and empty `[]`, but rejects an
    // empty path entry `[[]]` (root delete).
    assert_eq!(
        targets_of(&delpaths(array_of(vec![
            array_of(vec![str_lit("a")]),
            array_of(vec![str_lit("b")]),
        ]))),
        Some(vec![
            (vec![PathStep::Key("a".into())], WriteKind::Del),
            (vec![PathStep::Key("b".into())], WriteKind::Del),
        ])
    );
    assert_eq!(targets_of(&delpaths(array_of(vec![]))), Some(vec![]));
    assert_eq!(
        targets_of(&delpaths(array_of(vec![array_of(vec![])]))),
        None
    );
    // A path item that is neither a string nor an integer key.
    assert_eq!(
        targets_of(&setpath(
            array_of(vec![str_lit("a"), Expr::Literal(Literal::Bool(true))]),
            Expr::Identity,
        )),
        None
    );
}

/// #8762: comma-index `del(.s[0, 2])` and stage-ordered alias redirection across `del`s.
#[test]
fn del_comma_index_and_rebased_alias_targets_8762() {
    let parsed = jq::parse("del(.s[0, 2])").unwrap();
    assert_eq!(
        targets_of(&parsed),
        Some(vec![
            (
                vec![PathStep::Key("s".into()), PathStep::Index(0)],
                WriteKind::Del
            ),
            (
                vec![PathStep::Key("s".into()), PathStep::Index(2)],
                WriteKind::Del
            ),
        ])
    );
    let non_static = jq::parse("del(.s[0, .i])").unwrap();
    assert_eq!(targets_of(&non_static), None);
    let nested_comma = jq::parse("del(.s[(0, 1), 2])").unwrap();
    assert_eq!(
        targets_of(&nested_comma),
        Some(vec![
            (
                vec![PathStep::Key("s".into()), PathStep::Index(0)],
                WriteKind::Del
            ),
            (
                vec![PathStep::Key("s".into()), PathStep::Index(1)],
                WriteKind::Del
            ),
            (
                vec![PathStep::Key("s".into()), PathStep::Index(2)],
                WriteKind::Del
            ),
        ])
    );
    let str_comma = jq::parse(r#"del(.m["a", "b"])"#).unwrap();
    assert_eq!(
        targets_of(&str_comma),
        Some(vec![
            (
                vec![PathStep::Key("m".into()), PathStep::Key("a".into())],
                WriteKind::Del
            ),
            (
                vec![PathStep::Key("m".into()), PathStep::Key("b".into())],
                WriteKind::Del
            ),
        ])
    );
    let spelled_comma = Expr::Builtin(Builtin::Del(Box::new(Expr::IndexExpr {
        target: Box::new(Expr::Field("s".into())),
        key: Box::new(Expr::Comma(vec![
            Expr::Literal(Literal::NumberLiteral(NumberRepr::Int(1), "0x1".into())),
            Expr::Literal(Literal::Int(-1)),
        ])),
    })));
    assert!(targets_of(&spelled_comma).is_some());

    // Stage-ordered alias redirection: `del(.s[0]) | .s[2][0] = 9` over `s: [5, &a [1, 2], 3, *a]`
    // rebases `&a` (`s[1]` -> `s[0]`) and `*a` (`s[3]` -> `s[2]`) before redirecting stage 1's
    // `.s[2][0]` onto `.s[0][0]`.
    let expr = jq::parse("del(.s[0]) | .s[2][0] = 9").unwrap();
    let groups = vec![(
        vec![OwnedValue::String("s".into()), OwnedValue::Int(1)],
        vec![vec![OwnedValue::String("s".into()), OwnedValue::Int(3)]],
    )];
    let targets = collect_write_targets_with_aliases(&expr, None, &groups).unwrap();
    let summary: Vec<(Vec<PathStep>, WriteKind)> =
        targets.into_iter().map(|t| (t.path, t.kind)).collect();
    assert_eq!(
        summary,
        vec![
            (
                vec![PathStep::Key("s".into()), PathStep::Index(0)],
                WriteKind::Del
            ),
            (
                vec![
                    PathStep::Key("s".into()),
                    PathStep::Index(0),
                    PathStep::Index(0),
                ],
                WriteKind::Set
            ),
        ]
    );

    // Multiple deletions in one stage (`del(.s[0], .s[2]) | .s[1][0] = 9`), object-key
    // deletion (`del(.a) | .b.p = 9`), root deletion (`del(.) | .b.p = 9`), and an unresolved
    // negative `del` that invalidates the array for later redirects.
    let multi = jq::parse("del(.s[0], .s[2]) | .s[1][0] = 9").unwrap();
    let multi_targets = collect_write_targets_with_aliases(&multi, None, &groups).unwrap();
    assert_eq!(
        multi_targets.last().unwrap().path,
        vec![
            PathStep::Key("s".into()),
            PathStep::Index(0),
            PathStep::Index(0),
        ]
    );
    let obj_groups = vec![(
        vec![OwnedValue::String("a".into())],
        vec![vec![OwnedValue::String("b".into())]],
    )];
    let del_obj = jq::parse("del(.a) | .b.p = 9").unwrap();
    let del_obj_targets = collect_write_targets_with_aliases(&del_obj, None, &obj_groups).unwrap();
    assert_eq!(
        del_obj_targets.last().unwrap().path,
        vec![PathStep::Key("b".into()), PathStep::Key("p".into())]
    );
    let del_root = jq::parse("del(.) | .b.p = 9").unwrap();
    let del_root_targets =
        collect_write_targets_with_aliases(&del_root, None, &obj_groups).unwrap();
    assert_eq!(
        del_root_targets.last().unwrap().path,
        vec![PathStep::Key("b".into()), PathStep::Key("p".into())]
    );
    let neg_expr = jq::parse("del(.s[-1]) | .s[3][0] = 9").unwrap();
    assert!(collect_write_targets_with_aliases(&neg_expr, None, &groups).is_none());
}

/// #8834: multi-stage negative indices resolve stage by stage against tracked array lengths
/// (including nested arrays and alias-linked inner deletions), and decline cleanly when an
/// earlier stage invalidates or pads the sequence.
#[test]
fn resolve_negative_steps_tracks_later_stage_lengths_8834() {
    let mut fields = IndexMap::new();
    fields.insert(
        "s".to_string(),
        OwnedValue::array_from(vec![
            OwnedValue::Int(5),
            OwnedValue::Int(1),
            OwnedValue::Int(2),
            OwnedValue::Int(1),
            OwnedValue::Int(1),
        ]),
    );
    let scalar_doc = OwnedValue::Object(fields.into());
    let scalar_groups = vec![(
        vec![OwnedValue::String("s".into()), OwnedValue::Int(1)],
        vec![
            vec![OwnedValue::String("s".into()), OwnedValue::Int(3)],
            vec![OwnedValue::String("s".into()), OwnedValue::Int(4)],
        ],
    )];

    // `del(.s[0]) | del(.s[-1])` and `delpaths([["s",0],["s",-1]])` resolve stage 1's `-1`
    // against length 4 -> slot 3 -> pristine slot 4.
    for program in [
        "del(.s[0]) | del(.s[-1])",
        r#"delpaths([["s",0],["s",-1]])"#,
    ] {
        let expr = jq::parse_with_mode(program, jq::ParserMode::Yq).unwrap();
        let targets =
            collect_write_targets_with_aliases(&expr, Some(&scalar_doc), &scalar_groups).unwrap();
        let summary: Vec<(Vec<PathStep>, WriteKind)> =
            targets.into_iter().map(|t| (t.path, t.kind)).collect();
        assert_eq!(
            summary,
            vec![
                (
                    vec![PathStep::Key("s".into()), PathStep::Index(0)],
                    WriteKind::Del
                ),
                (
                    vec![PathStep::Key("s".into()), PathStep::Index(4)],
                    WriteKind::Del
                ),
            ],
            "{program}"
        );
    }

    // `del(.s[-4]) | .s[-1].k = 9` over `s: [5, &a {k: 1}, 2, *a]` resolves stage 0 to slot 0,
    // stage 1 to slot 2, then redirects `*a` (`s[2]`) onto `&a` (`s[0]`).
    let mut k_map = IndexMap::new();
    k_map.insert("k".to_string(), OwnedValue::Int(1));
    let obj = OwnedValue::Object(k_map.into());
    let mut obj_fields = IndexMap::new();
    obj_fields.insert(
        "s".to_string(),
        OwnedValue::array_from(vec![
            OwnedValue::Int(5),
            obj.clone(),
            OwnedValue::Int(2),
            obj,
        ]),
    );
    let obj_doc = OwnedValue::Object(obj_fields.into());
    let obj_groups = vec![(
        vec![OwnedValue::String("s".into()), OwnedValue::Int(1)],
        vec![vec![OwnedValue::String("s".into()), OwnedValue::Int(3)]],
    )];
    let expr = jq::parse_with_mode("del(.s[-4]) | .s[-1].k = 9", jq::ParserMode::Yq).unwrap();
    let targets = collect_write_targets_with_aliases(&expr, Some(&obj_doc), &obj_groups).unwrap();
    let summary: Vec<(Vec<PathStep>, WriteKind)> =
        targets.into_iter().map(|t| (t.path, t.kind)).collect();
    assert_eq!(
        summary,
        vec![
            (
                vec![PathStep::Key("s".into()), PathStep::Index(0)],
                WriteKind::Del
            ),
            (
                vec![
                    PathStep::Key("s".into()),
                    PathStep::Index(0),
                    PathStep::Key("k".into()),
                ],
                WriteKind::Set
            ),
        ]
    );

    // Unmodelled array growth before a negative `del` declines cleanly instead of resolving
    // against the stale pristine length.
    for growing in [
        ".s += [9] | del(.s[0]) | del(.s[-1])",
        ".s[10] = 9 | del(.s[0]) | del(.s[-1])",
        "del(.s[0]) | .s = [1, 2] | del(.s[-1])",
        "del(.s[0]) | del(.s[-99])",
    ] {
        let expr = jq::parse_with_mode(growing, jq::ParserMode::Yq).unwrap();
        assert!(
            collect_write_targets_with_aliases(&expr, Some(&scalar_doc), &scalar_groups).is_none(),
            "{growing} should decline"
        );
    }
}

/// #8834: `propagate_assign_alias_marks` rebases pre-`del` assignment coordinates past later
/// `del`/`delpaths` stages so surviving `*a` marks shifted into the pre-delete slot are never
/// stripped.
#[test]
fn propagate_assign_alias_marks_rebases_past_dels_8834() {
    let mut p_fields = IndexMap::new();
    p_fields.insert(
        "s".to_string(),
        OwnedValue::array_from(vec![
            OwnedValue::Int(5),
            OwnedValue::Int(1),
            OwnedValue::Int(2),
            OwnedValue::Int(1),
            OwnedValue::Int(1),
        ]),
    );
    let pristine_val = OwnedValue::Object(p_fields.into());

    let mut p_tree_fields = IndexMap::new();
    p_tree_fields.insert(
        "s".to_string(),
        CommentTree::array(
            NodeMeta::empty(),
            vec![
                CommentTree::empty(),
                CommentTree::leaf(NodeMeta::empty_with_anchor(Some(AnchorMark::Declares(
                    "a".into(),
                )))),
                CommentTree::empty(),
                CommentTree::leaf(NodeMeta::empty_with_anchor(Some(AnchorMark::Aliases(
                    "a".into(),
                )))),
                CommentTree::leaf(NodeMeta::empty_with_anchor(Some(AnchorMark::Aliases(
                    "a".into(),
                )))),
            ],
        ),
    );
    let pristine_tree = CommentTree::object(NodeMeta::empty(), p_tree_fields, IndexMap::new());

    let mut r_fields = IndexMap::new();
    r_fields.insert(
        "s".to_string(),
        OwnedValue::array_from(vec![
            OwnedValue::Int(1),
            OwnedValue::Int(2),
            OwnedValue::Int(99),
            OwnedValue::Int(1),
        ]),
    );
    let result_val = OwnedValue::Object(r_fields.into());

    // Post-reconcile tree before `propagate_assign_alias_marks`: `s[0]` is `&a`, `s[2]` still
    // carries pristine `s[3]`'s stale `*a`, and `s[3]` is the surviving `*a` from `s[4]`.
    let make_post_tree = || {
        let mut r_tree_fields = IndexMap::new();
        r_tree_fields.insert(
            "s".to_string(),
            CommentTree::array(
                NodeMeta::empty(),
                vec![
                    CommentTree::leaf(NodeMeta::empty_with_anchor(Some(AnchorMark::Declares(
                        "a".into(),
                    )))),
                    CommentTree::empty(),
                    CommentTree::leaf(NodeMeta::empty_with_anchor(Some(AnchorMark::Aliases(
                        "a".into(),
                    )))),
                    CommentTree::leaf(NodeMeta::empty_with_anchor(Some(AnchorMark::Aliases(
                        "a".into(),
                    )))),
                ],
            ),
        );
        CommentTree::object(NodeMeta::empty(), r_tree_fields, IndexMap::new())
    };

    let groups = vec![(
        vec![OwnedValue::String("s".into()), OwnedValue::Int(1)],
        vec![
            vec![OwnedValue::String("s".into()), OwnedValue::Int(3)],
            vec![OwnedValue::String("s".into()), OwnedValue::Int(4)],
        ],
    )];

    for program in [
        ".s[3] = 99 | del(.s[0])",
        ".s[-2] = 99 | del(.s[0])",
        ".s[3] = 99 | del(.s[0]) | .s[0] = 88",
        r#".s[3] = 99 | delpaths([["s",0]])"#,
    ] {
        let expr = jq::parse_with_mode(program, jq::ParserMode::Yq).unwrap();
        let mut tree = make_post_tree();
        propagate_assign_alias_marks(
            &expr,
            &result_val,
            Some((&pristine_val, &pristine_tree)),
            &groups,
            &mut tree,
        );
        let s = tree.field("s");
        assert_eq!(
            s.at_index(0).anchor_mark(),
            Some(&AnchorMark::Declares("a".into())),
            "{program}: s[0] keeps &a"
        );
        assert_eq!(
            s.at_index(2).anchor_mark(),
            None,
            "{program}: s[2] (rebased from s[3]) loses stale *a"
        );
        assert_eq!(
            s.at_index(3).anchor_mark(),
            Some(&AnchorMark::Aliases("a".into())),
            "{program}: s[3] (surviving *a from s[4]) keeps *a"
        );
    }

    // Deleting the very element assigned (`.s[3] = 99 | del(.s[3])`) must not clear the
    // surviving `*a` that shifted from `s[4]` into `s[3]`.
    let expr = jq::parse_with_mode(".s[3] = 99 | del(.s[3])", jq::ParserMode::Yq).unwrap();
    let mut del_self_fields = IndexMap::new();
    del_self_fields.insert(
        "s".to_string(),
        CommentTree::array(
            NodeMeta::empty(),
            vec![
                CommentTree::empty(),
                CommentTree::leaf(NodeMeta::empty_with_anchor(Some(AnchorMark::Declares(
                    "a".into(),
                )))),
                CommentTree::empty(),
                CommentTree::leaf(NodeMeta::empty_with_anchor(Some(AnchorMark::Aliases(
                    "a".into(),
                )))),
            ],
        ),
    );
    let mut del_self_tree =
        CommentTree::object(NodeMeta::empty(), del_self_fields, IndexMap::new());
    propagate_assign_alias_marks(
        &expr,
        &result_val,
        Some((&pristine_val, &pristine_tree)),
        &groups,
        &mut del_self_tree,
    );
    assert_eq!(
        del_self_tree.field("s").at_index(3).anchor_mark(),
        Some(&AnchorMark::Aliases("a".into())),
        "deleting assigned s[3] must preserve shifted *a at s[3]"
    );

    // Review finding 1: 2nd+ assignment reading a slot deleted by a later `del` (including
    // chained reads through a later-deleted slot) must preserve `*a`.
    let chain_expr = jq::parse_with_mode(
        ".s[0] = .s[3] | .s[2] = .s[0] | del(.s[0])",
        jq::ParserMode::Yq,
    )
    .unwrap();
    let mut chain_tree = make_post_tree();
    propagate_assign_alias_marks(
        &chain_expr,
        &result_val,
        Some((&pristine_val, &pristine_tree)),
        &groups,
        &mut chain_tree,
    );
    assert_eq!(
        chain_tree.field("s").at_index(1).anchor_mark(),
        Some(&AnchorMark::Aliases("a".into())),
        "chained read through later-deleted s[0] must preserve *a on shifted s[1]"
    );

    // Review finding 3: overwriting a container holding `*a` must not jump out of invalidated
    // `.s` onto `&a` when resolving a later negative index.
    let mut f3_fields = IndexMap::new();
    let three = OwnedValue::array_from(vec![
        OwnedValue::Int(10),
        OwnedValue::Int(20),
        OwnedValue::Int(30),
    ]);
    f3_fields.insert("a".to_string(), three.clone());
    f3_fields.insert(
        "s".to_string(),
        OwnedValue::array_from(vec![OwnedValue::Int(5), three.clone()]),
    );
    let f3_doc = OwnedValue::Object(f3_fields.into());
    let f3_groups = vec![(
        vec![OwnedValue::String("a".into())],
        vec![vec![OwnedValue::String("s".into()), OwnedValue::Int(1)]],
    )];
    let f3_expr =
        jq::parse_with_mode(".s = [[99], [88]] | del(.s[1][-1])", jq::ParserMode::Yq).unwrap();
    let f3_targets =
        collect_write_targets_with_aliases(&f3_expr, Some(&f3_doc), &f3_groups).unwrap();
    assert_eq!(
        f3_targets.last().unwrap().path,
        vec![
            PathStep::Key("s".into()),
            PathStep::Index(1),
            PathStep::Index(-1),
        ],
        "overwritten .s must keep del(.s[1][-1]) on .s without jumping onto &a"
    );

    // Review finding 4: deleting a shortened anchor while an alias survives must transfer
    // its tracked `removed_count` so a later negative index resolves against the shortened
    // length (2 -> slot 1), not stale pristine length 3 (slot 2), while an anchor whose
    // length was invalidated by a replacement still declines (-1).
    let mut f4_fields = IndexMap::new();
    f4_fields.insert("a".to_string(), three.clone());
    f4_fields.insert("b".to_string(), three);
    let f4_doc = OwnedValue::Object(f4_fields.into());
    let f4_groups = vec![(
        vec![OwnedValue::String("a".into())],
        vec![vec![OwnedValue::String("b".into())]],
    )];
    let f4_expr =
        jq::parse_with_mode("del(.a[0]) | del(.a) | del(.b[-1])", jq::ParserMode::Yq).unwrap();
    let f4_targets =
        collect_write_targets_with_aliases(&f4_expr, Some(&f4_doc), &f4_groups).unwrap();
    assert_eq!(
        f4_targets.last().unwrap().path,
        vec![PathStep::Key("b".into()), PathStep::Index(1)],
        "surviving alias b must resolve -1 against shortened length 2 after del(.a[0]) | del(.a)"
    );
    let f4_inv_expr = jq::parse_with_mode(
        ".a = [10, 20, 30, 40] | del(.a) | del(.b[-1])",
        jq::ParserMode::Yq,
    )
    .unwrap();
    let f4_inv_targets =
        collect_write_targets_with_aliases(&f4_inv_expr, Some(&f4_doc), &f4_groups).unwrap();
    assert_eq!(
        f4_inv_targets.last().unwrap().path,
        vec![PathStep::Key("b".into()), PathStep::Index(-1)],
        "surviving alias b must decline after .a was replaced and deleted"
    );
}

/// A plain `Literal::Int` path item -- reachable from a leading-zero
/// negative integer like `-01`, which fails JSON's number grammar and
/// so bypasses `NumberLiteral` (see `parse_number_literal`) -- names an
/// index exactly like the ordinary `NumberLiteral` spelling does.
#[test]
fn literal_path_steps_accepts_bare_int_literal_870() {
    assert_eq!(
        targets_of(&setpath(
            array_of(vec![str_lit("a"), Expr::Literal(Literal::Int(-1))]),
            Expr::Identity,
        )),
        Some(vec![(
            vec![PathStep::Key("a".into()), PathStep::Index(-1)],
            WriteKind::Set
        )])
    );
}

/// A `NumberLiteral` path item names an index only when its spelling
/// parses as a plain integer; a fractional spelling (`["a", 1.5]`, the
/// form a `setpath` path array can hold even though it never denotes a
/// real array slot) makes the whole path non-static instead of
/// truncating or otherwise guessing at an index.
#[test]
fn literal_path_steps_number_literal_int_ok_and_float_err_870() {
    assert_eq!(
        targets_of(&setpath(
            array_of(vec![
                str_lit("a"),
                Expr::Literal(Literal::NumberLiteral(NumberRepr::Int(5), "5".into())),
            ]),
            Expr::Identity,
        )),
        Some(vec![(
            vec![PathStep::Key("a".into()), PathStep::Index(5)],
            WriteKind::Set
        )])
    );
    assert_eq!(
        targets_of(&setpath(
            array_of(vec![
                str_lit("a"),
                Expr::Literal(Literal::NumberLiteral(NumberRepr::Float(1.5), "1.5".into())),
            ]),
            Expr::Identity,
        )),
        None
    );
}

/// A negative index resolves from the end, and an out-of-range one
/// resolves to nothing rather than wrapping or clamping.
#[test]
fn resolve_index_handles_negatives_and_bounds_870() {
    assert_eq!(resolve_index(0, 3), Some(0));
    assert_eq!(resolve_index(2, 3), Some(2));
    assert_eq!(resolve_index(3, 3), None);
    assert_eq!(resolve_index(-1, 3), Some(2));
    assert_eq!(resolve_index(-3, 3), Some(0));
    assert_eq!(resolve_index(-4, 3), None);
    assert_eq!(resolve_index(0, 0), None);
}

/// The `del` remap only applies when the array that actually came out is
/// the shape it predicts. Here it is not — one element was removed but
/// two arrived — so `array_sources` falls back to positional rather than
/// remapping against a model already shown wrong.
#[test]
fn array_sources_del_remap_falls_back_on_unexpected_length_870() {
    let pristine = [OwnedValue::Int(1), OwnedValue::Int(2), OwnedValue::Int(3)];
    let result = [OwnedValue::Int(2), OwnedValue::Int(3), OwnedValue::Int(9)];
    let steps = [PathStep::Index(0)];
    let targets = [(
        &steps[..],
        WriteKind::Del,
        false,
        false,
        &ArrayWriteShape::None,
        0,
    )];
    assert_eq!(
        array_sources(&pristine, &result, &targets),
        vec![Some(0), Some(1), Some(2)]
    );
}

/// The alignment hash has to agree with `OwnedValue`'s own *jq value*
/// equality, not with structural equality: any pair that compares equal
/// must land in the same bucket, or [`align_by_value`] silently fails
/// to match them. These are the three ways that can go wrong.
#[test]
fn owned_value_align_hash_agrees_with_value_equality_870() {
    let equal_pairs = [
        // Numbers compare across all three variants by f64 value.
        (OwnedValue::Int(1), OwnedValue::Float(1.0)),
        (
            OwnedValue::Int(1),
            OwnedValue::NumberLiteral(NumberRepr::Int(1), "1".into()),
        ),
        (
            OwnedValue::Float(1.0),
            OwnedValue::NumberLiteral(NumberRepr::Float(1.0), "1.0".into()),
        ),
        // `-0.0 == 0.0`, with different bit patterns.
        (OwnedValue::Float(-0.0), OwnedValue::Float(0.0)),
        (OwnedValue::Int(0), OwnedValue::Float(-0.0)),
        // Null and Bool, whose only requirement is that they hash as
        // themselves.
        (OwnedValue::Null, OwnedValue::Null),
        (OwnedValue::Bool(true), OwnedValue::Bool(true)),
        // Object equality is order-independent.
        (
            OwnedValue::Object(
                IndexMap::from_iter([
                    ("a".to_string(), OwnedValue::Int(1)),
                    ("b".to_string(), OwnedValue::Int(2)),
                ])
                .into(),
            ),
            OwnedValue::Object(
                IndexMap::from_iter([
                    ("b".to_string(), OwnedValue::Int(2)),
                    ("a".to_string(), OwnedValue::Int(1)),
                ])
                .into(),
            ),
        ),
        // ...including nested, and mixing the number rule in.
        (
            OwnedValue::Array(
                vec![OwnedValue::Object(
                    IndexMap::from_iter([("n".to_string(), OwnedValue::Int(2))]).into(),
                )]
                .into(),
            ),
            OwnedValue::Array(
                vec![OwnedValue::Object(
                    IndexMap::from_iter([("n".to_string(), OwnedValue::Float(2.0))]).into(),
                )]
                .into(),
            ),
        ),
    ];
    for (a, b) in equal_pairs {
        assert_eq!(a, b, "test premise: {a:?} should equal {b:?}");
        assert_eq!(
            owned_value_align_hash(&a),
            owned_value_align_hash(&b),
            "equal values must hash equal: {a:?} vs {b:?}"
        );
    }
}

/// Values that differ only by *position* inside a container must not
/// collide, or the alignment stops distinguishing arrays it should.
/// (Unequal values are allowed to collide — `align_by_value` confirms
/// every candidate with `==` — this just checks the hash is not
/// uselessly coarse.)
#[test]
fn owned_value_align_hash_distinguishes_array_order_870() {
    let a = OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
    let b = OwnedValue::array_from(vec![OwnedValue::Int(2), OwnedValue::Int(1)]);
    assert_ne!(a, b);
    assert_ne!(owned_value_align_hash(&a), owned_value_align_hash(&b));

    // `null`, `false` and `0` are three different values, and a hash
    // that ran them together would make the alignment pair them up.
    let distinct = [
        OwnedValue::Null,
        OwnedValue::Bool(false),
        OwnedValue::Bool(true),
        OwnedValue::Int(0),
        OwnedValue::String(String::new().into()),
    ];
    let hashes: Vec<u64> = distinct.iter().map(owned_value_align_hash).collect();
    for i in 0..hashes.len() {
        for j in (i + 1)..hashes.len() {
            assert_ne!(
                hashes[i], hashes[j],
                "{:?} and {:?} must not share a bucket",
                distinct[i], distinct[j]
            );
        }
    }
}

/// NaN aligns with NaN so `.nan` elements keep their comments across reorders (#5431).
#[test]
fn align_by_value_matches_nan_5431() {
    let nan = OwnedValue::Float(f64::NAN);
    let nest = OwnedValue::Array(vec![nan.clone(), OwnedValue::Int(1)].into());
    assert_eq!(
        align_by_value(std::slice::from_ref(&nan), &[nan.clone(), nan.clone()]),
        vec![Some(0), None]
    );
    let (p, r) = (
        [nest.clone(), OwnedValue::Int(2)],
        [OwnedValue::Int(2), nest],
    );
    assert_eq!(align_by_value(&p, &r), vec![Some(1), Some(0)]);
}

/// Each pristine element is claimed at most once, so a result with more
/// copies of a value than the document had leaves the extras unmatched.
#[test]
fn align_by_value_claims_each_element_once_870() {
    let pristine = [OwnedValue::Int(7), OwnedValue::Int(8)];
    let result = [
        OwnedValue::Int(8),
        OwnedValue::Int(7),
        OwnedValue::Int(7),
        OwnedValue::Int(9),
    ];
    assert_eq!(
        align_by_value(&pristine, &result),
        vec![Some(1), Some(0), None, None]
    );
}

/// Only `=` and `|=` with a closed-literal right side can carry a provably constructed
/// value. The compound assigns always read the node already there.
#[test]
fn collect_write_targets_marks_closed_literal_writes_fresh_870() {
    let lit = || Expr::Literal(succinctly::jq::Literal::Int(1));
    let fresh_of = |e: &Expr| collect_write_targets(e, None).map(|ts| ts[0].fresh);

    assert_eq!(
        fresh_of(&Expr::Assign {
            path: Box::new(Expr::Field("a".into())),
            value: Box::new(Expr::Array(Box::new(lit()))),
        }),
        Some(true)
    );
    // References the document, so nothing about it is provably fresh.
    assert_eq!(
        fresh_of(&Expr::Assign {
            path: Box::new(Expr::Field("a".into())),
            value: Box::new(Expr::Field("b".into())),
        }),
        Some(false)
    );
    // `|=` is the same write as `=` when its filter is a closed literal (#4113), and reads
    // the node already there otherwise.
    assert_eq!(
        fresh_of(&Expr::Update {
            path: Box::new(Expr::Field("a".into())),
            filter: Box::new(Expr::Array(Box::new(lit()))),
        }),
        Some(true)
    );
    assert_eq!(
        fresh_of(&Expr::Update {
            path: Box::new(Expr::Field("a".into())),
            filter: Box::new(Expr::Field("b".into())),
        }),
        Some(false)
    );

    // A computed object key is closed only when the key expression is:
    // `{(1): 2}` builds everything itself, `{(.k): 2}` does not.
    let object_with_key = |key: Expr| Expr::Assign {
        path: Box::new(Expr::Field("a".into())),
        value: Box::new(Expr::Object(vec![succinctly::jq::ObjectEntry {
            key: ObjectKey::Expr(Box::new(key)),
            value: lit(),
        }])),
    };
    assert_eq!(fresh_of(&object_with_key(lit())), Some(true));
    assert_eq!(
        fresh_of(&object_with_key(Expr::Field("k".into()))),
        Some(false)
    );
}

/// A `del` at an array index renumbers slots for every other write that
/// reaches into the same array (#2512), so each target is put in the
/// coordinates the reconcile reads it in: a `del`'s own index in the
/// pristine array, every other step in the result.
#[test]
fn collect_write_targets_orders_a_del_that_renumbers_another_write_2512() {
    let del = |e: Expr| Expr::Builtin(Builtin::Del(Box::new(e)));
    let arr_idx = |i: i64| {
        Expr::Pipe(vec![Expr::Field("arr".into()), Expr::Index { idx: i, key: None }].into())
    };
    let arr_idx_key = |i: i64| {
        Expr::Pipe(
            vec![
                Expr::Field("arr".into()),
                Expr::Index { idx: i, key: None },
                Expr::Field("k".into()),
            ]
            .into(),
        )
    };
    let set = |p: Expr| Expr::Assign {
        path: Box::new(p),
        value: Box::new(Expr::Literal(succinctly::jq::Literal::Int(1))),
    };
    let pipe = |stages: Vec<Expr>| Expr::Pipe(stages.into());
    let arr = || PathStep::Key("arr".into());
    let at = |i: i64| vec![arr(), PathStep::Index(i)];
    let at_k = |i: i64| vec![arr(), PathStep::Index(i), PathStep::Key("k".into())];

    // A write before the del reads its index before the renumbering: the
    // node `.arr[1]` named is `.arr[0]` in the result.
    assert_eq!(
        targets_of(&pipe(vec![set(arr_idx(1)), del(arr_idx(0))])),
        Some(vec![(at(0), WriteKind::Set), (at(0), WriteKind::Del)])
    );
    // A write after the del already reads the renumbered array; the del's
    // own index is the pristine one either way.
    assert_eq!(
        targets_of(&pipe(vec![del(arr_idx(0)), set(arr_idx(1))])),
        Some(vec![(at(0), WriteKind::Del), (at(1), WriteKind::Set)])
    );
    // The same, one level further in.
    assert_eq!(
        targets_of(&pipe(vec![set(arr_idx_key(2)), del(arr_idx(0))])),
        Some(vec![(at_k(1), WriteKind::Set), (at(0), WriteKind::Del)])
    );
    // Two `del`s in sequence: the second reads the array the first left.
    assert_eq!(
        targets_of(&pipe(vec![del(arr_idx(0)), del(arr_idx(0))])),
        Some(vec![(at(0), WriteKind::Del), (at(1), WriteKind::Del)])
    );
    assert_eq!(
        targets_of(&pipe(vec![del(arr_idx(2)), del(arr_idx(0))])),
        Some(vec![(at(2), WriteKind::Del), (at(0), WriteKind::Del)])
    );
    // A write to a node a later `del` removes leaves nothing to reconcile.
    assert_eq!(
        targets_of(&pipe(vec![set(arr_idx(1)), del(arr_idx(1))])),
        Some(vec![(at(1), WriteKind::Del)])
    );
    assert_eq!(
        targets_of(&pipe(vec![del(arr_idx_key(0)), del(arr_idx(0))])),
        Some(vec![(at(0), WriteKind::Del)])
    );
    // Two deletions of one array in one stage still act together.
    assert_eq!(
        targets_of(&del(Expr::Comma(vec![arr_idx(0), arr_idx(2)]))),
        Some(vec![(at(0), WriteKind::Del), (at(2), WriteKind::Del)])
    );
    // A write elsewhere is unaffected by the renumbering.
    assert_eq!(
        targets_of(&pipe(vec![del(arr_idx(0)), set(Expr::Field("n".into()))])),
        Some(vec![
            (at(0), WriteKind::Del),
            (vec![PathStep::Key("n".into())], WriteKind::Set)
        ])
    );
}

/// What a negative index names depends on a length, which the walk does not
/// know without a document: it stays declined (#2512).
#[test]
fn collect_write_targets_declines_what_it_cannot_order_2512() {
    let del = |e: Expr| Expr::Builtin(Builtin::Del(Box::new(e)));
    let arr_idx = |i: i64| {
        Expr::Pipe(vec![Expr::Field("arr".into()), Expr::Index { idx: i, key: None }].into())
    };
    let set = |p: Expr| Expr::Assign {
        path: Box::new(p),
        value: Box::new(Expr::Literal(succinctly::jq::Literal::Int(1))),
    };
    let pipe = |stages: Vec<Expr>| Expr::Pipe(stages.into());

    // A negative `del` index, and a negative index a later `del` renumbers.
    assert!(targets_of(&pipe(vec![set(arr_idx(1)), del(arr_idx(-1))])).is_none());
    assert!(targets_of(&pipe(vec![set(arr_idx(-1)), del(arr_idx(0))])).is_none());
    // A negative index after the last `del` is read against the result, as it is written.
    assert_eq!(
        targets_of(&pipe(vec![del(arr_idx(0)), set(arr_idx(-1))])),
        Some(vec![
            (
                vec![PathStep::Key("arr".into()), PathStep::Index(0)],
                WriteKind::Del
            ),
            (
                vec![PathStep::Key("arr".into()), PathStep::Index(-1)],
                WriteKind::Set
            )
        ])
    );
    // ...but a negative `del` of an array nothing else enters is moot, and the rest is resolved.
    let other = |i: i64| {
        Expr::Pipe(vec![Expr::Field("b".into()), Expr::Index { idx: i, key: None }].into())
    };
    assert!(targets_of(&pipe(vec![del(arr_idx(-1)), del(other(0)), set(other(1))])).is_some());
}

/// #8481: one `del`'s paths all name the document as it was, so a path that goes through an
/// array another of them removes a slot of is carried to where its node ends up, and one
/// through a removed node is dropped. A negative index is the slot the document gives it.
#[test]
fn collect_write_targets_orders_the_paths_of_one_del_8481() {
    let mut fields = IndexMap::new();
    let one = |n: i64| OwnedValue::array_from(vec![OwnedValue::Int(n)]);
    fields.insert(
        "arr".to_string(),
        OwnedValue::array_from(vec![one(1), one(2), one(3), one(4)]),
    );
    let doc = OwnedValue::Object(fields.into());
    let paths = |program: &str, doc: Option<&OwnedValue>| -> Option<Vec<Vec<i64>>> {
        let expr = jq::parse_with_mode(program, jq::ParserMode::Yq).unwrap();
        collect_write_targets(&expr, doc).map(|targets| {
            targets
                .into_iter()
                .map(|t| {
                    t.path
                        .into_iter()
                        .filter_map(|step| match step {
                            PathStep::Index(n) => Some(n),
                            _ => None,
                        })
                        .collect()
                })
                .collect()
        })
    };
    for (program, expected) in [
        // The removed slot keeps its pristine index, the deeper path moves with its node.
        ("del(.arr[0], .arr[2][0])", vec![vec![0], vec![1, 0]]),
        ("del(.arr[2][0], .arr[0])", vec![vec![1, 0], vec![0]]),
        // Through a node the same `del` removes: nothing left to reconcile.
        ("del(.arr[1], .arr[1][0])", vec![vec![1]]),
        // A later stage reads the array the whole `del` left: its slot 0 was slot 1, and
        // the node edited by the first stage moves up again.
        (
            "del(.arr[0], .arr[2][0]) | del(.arr[0])",
            vec![vec![0], vec![0, 0], vec![1]],
        ),
    ] {
        assert_eq!(paths(program, None), Some(expected), "{program}");
    }
    // With no document to say how long the array is, a negative index stays one.
    assert_eq!(paths("del(.arr[0], .arr[-1][0])", None), None);
    assert_eq!(
        paths("del(.arr[0], .arr[-1][0])", Some(&doc)),
        Some(vec![vec![0], vec![2, 0]])
    );
    assert_eq!(
        paths("del(.arr[-4], .arr[2][-1])", Some(&doc)),
        Some(vec![vec![0], vec![1, 0]])
    );
    // A path past the end pads the array, and a negative index after it counts from there.
    assert_eq!(
        paths("del(.arr[9], .arr[-1], .arr[0][0])", Some(&doc)),
        None
    );
    // Past the front of the array, the index names no slot.
    assert_eq!(paths("del(.arr[-9], .arr[2][0])", Some(&doc)), None);
    // Only a first stage `del` reads `doc` as it is, and one negative index left over
    // leaves them all, so the same spelling keeps matching itself.
    assert_eq!(
        paths(".arr[9] = 1 | del(.arr[-1], .arr[0][0])", Some(&doc)),
        None
    );
    // Left negative, the second `del`'s slot 1 still matches and was slot 2.
    assert_eq!(
        paths("del(.arr[-1][0]) | del(.arr[-1][1])", Some(&doc)),
        Some(vec![vec![-1, 0], vec![-1, 2]])
    );
}

/// `collect_write_targets` must follow exactly the wrappers
/// `jq::is_alias_sensitive_assign` follows (#2091). When the gate
/// accepted a wrapped write while this walk declined it,
/// `write_targets` came back empty and `reconcile_presentation` silently
/// fell back to the positional lockstep -- attributing #870's comments to
/// the wrong nodes, which `-i` then wrote to disk.
///
/// The two live in different crates now (#1351 moved the gate into the
/// library), which is exactly why this agreement needs a test rather than
/// proximity.
#[test]
fn collect_write_targets_follows_the_same_wrappers_2091() {
    let del_arr0 = || {
        Expr::Builtin(Builtin::Del(Box::new(Expr::Pipe(
            vec![Expr::Field("arr".into()), Expr::Index { idx: 0, key: None }].into(),
        ))))
    };
    let expected = Some(vec![(
        vec![PathStep::Key("arr".into()), PathStep::Index(0)],
        WriteKind::Del,
    )]);
    let of = |e: &Expr| {
        collect_write_targets(e, None)
            .map(|ts| ts.into_iter().map(|t| (t.path, t.kind)).collect::<Vec<_>>())
    };
    let bound_call = |body: Expr, args: Vec<Expr>| Expr::DefCall {
        def: std::rc::Rc::new(succinctly::jq::FuncDefData::new(
            "f".into(),
            if args.is_empty() {
                Vec::new()
            } else {
                vec![succinctly::jq::Param::Bare("v".to_string())]
            },
            body,
        )),
        args,
        frames: 0,
        bound: succinctly::jq::BoundBody::default(),
    };

    for wrapped in [
        del_arr0(),
        Expr::shared(del_arr0()),
        Expr::As {
            expr: Box::new(Expr::Literal(succinctly::jq::Literal::Int(1))),
            var: "v".into(),
            body: Box::new(del_arr0()),
        },
        bound_call(del_arr0(), Vec::new()),
        Expr::FuncDef {
            name: "f".into(),
            params: Vec::new(),
            body: Box::new(del_arr0()),
            then: Box::new(Expr::FuncCall {
                name: "f".into(),
                args: Vec::new(),
                builtin_fallback: None,
            }),
            bound: succinctly::jq::FuncDefBound::default(),
        },
    ] {
        assert_eq!(of(&wrapped), expected, "{wrapped:?}");
        // ...and the gate must accept every one of them, or the two have
        // drifted in the other direction.
        assert!(
            succinctly::jq::is_alias_sensitive_assign(&wrapped),
            "gate declined what the target walk accepted: {wrapped:?}"
        );
    }

    // Both must also *refuse* the same expressions, not merely accept the
    // same ones.
    for refused in [
        bound_call(
            del_arr0(),
            vec![Expr::Literal(succinctly::jq::Literal::Int(1))],
        ),
        Expr::FuncDef {
            name: "f".into(),
            params: Vec::new(),
            body: Box::new(Expr::FuncCall {
                name: "f".into(),
                args: Vec::new(),
                builtin_fallback: None,
            }),
            then: Box::new(Expr::FuncCall {
                name: "f".into(),
                args: Vec::new(),
                builtin_fallback: None,
            }),
            bound: succinctly::jq::FuncDefBound::default(),
        },
    ] {
        assert_eq!(of(&refused), None, "{refused:?}");
        assert!(!succinctly::jq::is_alias_sensitive_assign(&refused));
    }
}

/// #3601: a key the source quoted is written as it was, a key whose quoting
/// `-P` stripped is still a string, and every other key takes the old path.
#[test]
fn yaml_quote_key_honors_the_source_style_3601() {
    // Quoted keys keep their quoting, including one that would otherwise read
    // back as another type.
    assert_eq!(yaml_quote_key("a", "double", false, false), "\"a\"");
    assert_eq!(yaml_quote_key("1", "double", false, false), "\"1\"");
    assert_eq!(yaml_quote_key("b c", "single", false, false), "'b c'");
    assert_eq!(yaml_quote_key("it's", "single", true, false), "'it''s'");
    // A single-quoted style cannot hold a control character, so it falls back.
    assert_eq!(
        yaml_quote_key("a\tb", "single", false, false),
        yaml_quote_key("a\tb", "", false, false)
    );
    // `-P`: plain where plain reads back as a string, quoted where it would not,
    // even for a YAML key (a plain `1` there is an integer).
    assert_eq!(yaml_quote_key("a", KEY_STYLE_STRING, false, false), "a");
    assert_eq!(yaml_quote_key("1", KEY_STYLE_STRING, false, false), "\"1\"");
    assert_eq!(
        yaml_quote_key("true", KEY_STYLE_STRING, true, false),
        "\"true\""
    );
    // The `-P` string key that the encoder declines (a line break) is double-quoted,
    // as an unstyled key is.
    assert_eq!(
        yaml_quote_key("a\nb", KEY_STYLE_STRING, false, false),
        yaml_quote_key("a\nb", "", false, false)
    );
    // #10056: every break and control character is escaped, whatever the style.
    for style in ["", "single", "double", KEY_STYLE_STRING] {
        for flow in [false, true] {
            assert_eq!(
                yaml_quote_key("\u{7}\n\u{85}\u{2028}\u{2029}", style, flow, false),
                r#""\a\n\N\L\P""#,
                "{style:?} {flow}"
            );
        }
    }
    // No style: a YAML key spelled like a number is a typed key and stays bare.
    assert_eq!(yaml_quote_key("1", "", false, false), "1");
    assert_eq!(yaml_quote_key("1", "", false, true), "\"1\"");
}

/// Run `filter` over `yaml` through the production metadata-write path and render the
/// single result with the DOM emitter, comments included.
fn render_with_comments(yaml: &str, filter: &str) -> String {
    let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
    let results = eval_yaml_with_comments(yaml.as_bytes(), &expr);
    assert_eq!(results.len(), 1, "{filter}");
    let config = OutputConfig {
        output_format: OutputFormat::Yaml,
        compact: false,
        raw_output: false,
        nul_output: false,
        join_output: false,
        ascii_output: false,
        sort_keys: false,
        no_doc: false,
        no_doc_flag: false,
        indent_str: "  ".to_string(),
        compact_seq_indent: false,
        use_color: false,
        json_sourced_floats: false,
        results_are_copies: false,
    };
    let (value, comments) = &results[0];
    // The whole-document writer: it is what prints the root's own head and foot lines.
    let mut out = Vec::new();
    output_value(&mut out, value, comments, &config, None).unwrap();
    String::from_utf8(out).unwrap()
}

/// #5058: the DOM route (a write) keeps go-yaml's `,` before the `}` of a non-empty flow mapping
/// that owns a foot comment, as the streaming route does; the output's root does not get one
/// (its foot is the document's), nor an empty mapping. Captured against yq v4.53.3.
#[test]
fn flow_mapping_that_owns_a_foot_keeps_a_trailing_comma_on_a_write_5058() {
    for (yaml, filter, want) in [
        (
            "k:\n  - { a: 1 }\n  # c\n",
            ".k[0].a = 2",
            "k:\n  - {a: 2,}\n  # c",
        ),
        (
            "k:\n  - { a: 1 }\n  # c\n",
            ".k += [3]",
            "k:\n  - {a: 1,}\n  # c\n\n  - 3",
        ),
        ("k:\n  - {}\n  # c\n", ".z = 1", "k:\n  - {}\n  # c\nz: 1"),
        (
            "k:\n  b: { x: 1 }\n  # c\n",
            ".z = 1",
            "k:\n  b: {x: 1}\n  # c\nz: 1",
        ),
        (
            "a:\n  - b: { x: 1 }\n    # c\n",
            ".z = 1",
            "a:\n  - b: {x: 1}\n    # c\nz: 1",
        ),
        ("{ a: 1 }\n# c\n", ".b = 2", "{a: 1, b: 2}\n# c"),
    ] {
        assert_eq!(
            render_with_comments(yaml, filter).trim_end(),
            want,
            "{yaml:?} {filter}"
        );
    }
    assert_eq!(
        with_foot_trailing_comma("{a: 1}".to_string(), true),
        "{a: 1,}"
    );
    assert_eq!(
        with_foot_trailing_comma("{a: 1}".to_string(), false),
        "{a: 1}"
    );
    assert_eq!(
        with_foot_trailing_comma("{a: 1, # c\n}".to_string(), true),
        "{a: 1, # c\n}"
    );
}

/// #2796: `...` visits the mapping keys too, so its clearing writes reach what yq keeps on
/// the key node (the lines above `b:`, the comment after a key whose value starts on the
/// next line) and the sequence items' own lines, in every spelling of the slot.
#[test]
fn dots_clearing_reaches_key_nodes_2796() {
    let yaml = "a: 1 # line\n# mid\nb:\n  # inner\n  c: 2 # lc\ne: # key line\n  - x\n";
    for (filter, want) in [
        ("... comments = \"\"", "a: 1\nb:\n  c: 2\ne:\n  - x"),
        (
            "... head_comment = \"\"",
            "a: 1 # line\nb:\n  c: 2 # lc\ne: # key line\n  - x",
        ),
        (
            "... line_comment = \"\"",
            "a: 1\n# mid\nb:\n  # inner\n  c: 2\ne:\n  - x",
        ),
        // `|=` binds `.` to the key's own text, which a clearing write ignores.
        ("... comments |= \"\"", "a: 1\nb:\n  c: 2\ne:\n  - x"),
    ] {
        assert_eq!(
            render_with_comments(yaml, filter).trim_end(),
            want,
            "{filter}"
        );
    }
}

/// #2796: a value node clears its line comment but keeps the lines above a mapping value,
/// which belong to its key; a sequence item and the root own theirs.
#[test]
fn value_clearing_keeps_a_mapping_values_key_lines_2796() {
    let map = "a: 1 # line\n# mid\nb: 2\n";
    assert_eq!(
        render_with_comments(map, ".a comments = \"\"").trim_end(),
        "a: 1\n# mid\nb: 2"
    );
    assert_eq!(
        render_with_comments(map, ".b head_comment = \"\"").trim_end(),
        "a: 1 # line\n# mid\nb: 2"
    );
    let seq = "# h\n- x # one\n# n\n- y\n";
    assert_eq!(
        render_with_comments(seq, ".. head_comment = \"\"").trim_end(),
        "- x # one\n- y"
    );
}

/// #2796: a metadata write is resolved once, against the first document, so a filter that
/// asks which document or file it is on is refused instead of silently writing nothing for
/// the others; one that does not is unaffected.
#[test]
fn metadata_write_depending_on_the_document_index_is_refused_2796() {
    let yaml = b"a: 1\n";
    for filter in [
        "select(di == 1) | .a comments = \"\"",
        ".a comments = (fi | tostring)",
        // #2705: a write under an `as` binding is held to the same rule, wherever the
        // question sits -- ahead of the binding, in its source, or in the write itself.
        "select(di == 1) | .b as $x | .a line_comment = $x",
        "(di | tostring) as $x | .a line_comment = $x",
        ".b as $x | .a line_comment = (di | tostring)",
        ".b as $x | select(fi == 0) | .a line_comment = $x",
    ] {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        let mut sink = ErrorSink::default();
        let root = OwnedValue::Null;
        assert!(
            resolve_meta_assign_writes(&expr, &root, || false, None, &mut sink).is_none(),
            "{filter}"
        );
        assert_eq!(sink.report_count(), 1, "{filter}");
    }
    // A `di` after the last write only shapes what is printed, under a binding too.
    for filter in [
        ".a comments = \"\"",
        ".b as $x | .a comments = \"\" | select(di == 0)",
    ] {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        assert!(
            resolve_meta_assign_writes(
                &expr,
                &OwnedValue::Null,
                || false,
                None,
                &mut ErrorSink::default()
            )
            .is_some(),
            "{filter}"
        );
    }
    let expr = jq::parse_with_mode(".a comments = \"\"", jq::ParserMode::Yq).unwrap();
    assert_eq!(eval_yaml(yaml, &expr).len(), 1);
}

/// #2796: `. head_comment = "x"`, `. foot_comment = "x"` and `. comments = "x"` replace the
/// document root's own lines (the last entry's foot stays where it was), `comments` also
/// sets the line comment a flow root prints, and a scalar root takes none of it.
#[test]
fn root_comment_set_replaces_the_roots_own_lines_2796() {
    let block = "# old\na: 1 # l\n# oldfoot\n";
    for (filter, want) in [
        (". head_comment = \"x\"", "# x\na: 1 # l\n# oldfoot"),
        (
            ". head_comment = \"a\\nb\"",
            "# a\n# b\na: 1 # l\n# oldfoot",
        ),
        // A trailing comment after a line-commented last entry is the root's own foot (yq's
        // parser attaches it there), so the write replaces it.
        (". foot_comment = \"x\"", "# old\na: 1 # l\n# x"),
        (". comments = \"x\"", "# x\na: 1 # l\n# x"),
        // `|=` binds `.` to the root's value and stringifies it.
        (". head_comment |= \"y\"", "# y\na: 1 # l\n# oldfoot"),
    ] {
        assert_eq!(
            render_with_comments(block, filter).trim_end(),
            want,
            "{filter}"
        );
    }
    // After a bare last entry it is that entry's, and stays.
    assert_eq!(
        render_with_comments("# old\na: 1\n# oldfoot\n", ". foot_comment = \"x\"").trim_end(),
        "# old\na: 1\n# oldfoot\n# x"
    );
    assert_eq!(
        render_with_comments("{a: 1}\n", ". comments = \"x\"").trim_end(),
        "# x\n{a: 1} # x\n# x"
    );
    assert_eq!(
        render_with_comments("- 1\n- 2\n", ". foot_comment = \"x\"").trim_end(),
        "- 1\n- 2\n# x"
    );
    // A scalar root is not written.
    assert_eq!(
        render_with_comments("42\n", ". comments = \"x\"").trim_end(),
        "42"
    );
}

/// #2796: a head, foot or `comments` write on a route that keeps no comment tree of its own
/// (several results, a constructed value) is refused instead of printing without it, and a
/// `di` after the last write does not trip the document-index guard.
#[test]
fn comment_writes_on_a_route_without_a_tree_are_refused_2796() {
    for filter in [
        ". head_comment = \"x\", .a",
        "{\"r\": .} | .r head_comment = \"z\"",
        "[. comments = \"\"]",
    ] {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        let mut sink = ErrorSink::default();
        let (groups, _) = evaluate_yaml_direct_filtered(
            b"a: 1\n",
            &expr,
            None,
            &mut sink,
            DirectEvalOptions {
                need_comments: true,
                strip_style: false,
                sort_keys: false,
                mark_json_sourced: false,
                stop_at_error: false,
                after_bom: false,
                controls_no_head: false,
                print_to_bad_document: false,
            },
        )
        .unwrap();
        assert!(groups.into_iter().flatten().next().is_none(), "{filter}");
        assert_eq!(sink.report_count(), 1, "{filter}");
    }
    // Not a comment-keeping route, so nothing to lose.
    let expr = jq::parse_with_mode(". head_comment = \"x\", .a", jq::ParserMode::Yq).unwrap();
    let mut sink = ErrorSink::default();
    let _ = evaluate_yaml_direct_filtered(
        b"a: 1\n",
        &expr,
        None,
        &mut sink,
        DirectEvalOptions {
            need_comments: false,
            strip_style: false,
            sort_keys: false,
            mark_json_sourced: false,
            stop_at_error: false,
            after_bom: false,
            controls_no_head: false,
            print_to_bad_document: false,
        },
    )
    .unwrap();
    assert_eq!(sink.report_count(), 0);
    // A `di` after the last write shapes only what is printed.
    let expr =
        jq::parse_with_mode(".a line_comment = \"x\" | .b = di", jq::ParserMode::Yq).unwrap();
    assert!(resolve_meta_assign_writes(
        &expr,
        &OwnedValue::Null,
        || false,
        None,
        &mut ErrorSink::default()
    )
    .is_some());
}

/// #2796: a text written to a scalar mapping value or sequence item lands where go-yaml's
/// emitter flushes it: a value's head waits for the next key (or trails the last entry), a
/// foot follows the entry with a blank line unless it is the last, `comments` is both plus
/// the line comment, and a sequence item's head is above it.
#[test]
fn scalar_entry_text_lands_where_the_emitter_flushes_it_2796() {
    let map = "a: 1\nb: 2\nc: 3\n";
    for (filter, want) in [
        (".a head_comment = \"x\"", "a: 1\n# x\nb: 2\nc: 3"),
        (".c head_comment = \"x\"", "a: 1\nb: 2\nc: 3\n# x"),
        (".a foot_comment = \"x\"", "a: 1\n# x\n\nb: 2\nc: 3"),
        (".c foot_comment = \"x\"", "a: 1\nb: 2\nc: 3\n# x"),
        (".a comments = \"x\"", "a: 1 # x\n# x\n\n# x\nb: 2\nc: 3"),
        (".c comments = \"x\"", "a: 1\nb: 2\nc: 3 # x\n# x\n\n# x"),
        (
            ".b foot_comment = \"m\\nn\"",
            "a: 1\nb: 2\n# m\n# n\n\nc: 3",
        ),
    ] {
        assert_eq!(
            render_with_comments(map, filter).trim_end(),
            want,
            "{filter}"
        );
    }
    let nested = "a:\n  b: 1\n  c: 2\ns:\n  - x\n  - y\n";
    for (filter, want) in [
        (
            ".a.c head_comment = \"x\"",
            "a:\n  b: 1\n  c: 2\n  # x\ns:\n  - x\n  - y",
        ),
        (
            ".s[0] head_comment = \"x\"",
            "a:\n  b: 1\n  c: 2\ns:\n  # x\n  - x\n  - y",
        ),
        (
            ".s[0] foot_comment = \"x\"",
            "a:\n  b: 1\n  c: 2\ns:\n  - x\n  # x\n\n  - y",
        ),
        (
            ".s[1] foot_comment = \"x\"",
            "a:\n  b: 1\n  c: 2\ns:\n  - x\n  - y\n  # x",
        ),
    ] {
        assert_eq!(
            render_with_comments(nested, filter).trim_end(),
            want,
            "{filter}"
        );
    }
}

/// #2796: what the comment tree cannot place exactly is refused, never merged or dropped:
/// a head where the next key has its own or a foot where the node has one, an entry of a flow
/// collection, and a newline-only text.
#[test]
fn scalar_entry_text_refuses_what_it_cannot_place_2796() {
    for (yaml, filter) in [
        ("a: 1\n# own\nb: 2\nc: 3\n", ".a head_comment = \"x\""),
        ("a: 1\nb: 2\n# own\n\nc: 3\n", ".b foot_comment = \"x\""),
        (
            "r:\n  a: 1\n  b: 2\n  # own\nz: 1\n",
            ".r.b head_comment = \"x\"",
        ),
        ("a: {b: 1, c: 2}\n", ".a.b head_comment = \"x\""),
        ("a: [1, 2]\n", ".a[0] foot_comment = \"x\""),
        ("a: 1\n", ".a head_comment = \"\\n\""),
    ] {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        let mut sink = ErrorSink::default();
        let (groups, _) = evaluate_yaml_direct_filtered(
            yaml.as_bytes(),
            &expr,
            None,
            &mut sink,
            DirectEvalOptions {
                need_comments: true,
                strip_style: false,
                sort_keys: false,
                mark_json_sourced: false,
                stop_at_error: false,
                after_bom: false,
                controls_no_head: false,
                print_to_bad_document: false,
            },
        )
        .unwrap();
        assert!(
            groups.into_iter().flatten().next().is_none(),
            "{filter} on {yaml:?}"
        );
        assert_eq!(sink.report_count(), 1, "{filter} on {yaml:?}");
    }
}

/// #2796: `(PATH | key)` addresses the mapping key's own comments: the head above the key
/// (replacing what was there), the foot below the entry, the line comment on its line.
#[test]
fn key_node_text_lands_on_the_keys_own_lines_2796() {
    let map = "a: 1\nb: 2\nc: 3\n";
    for (filter, want) in [
        ("(.b | key) head_comment = \"x\"", "a: 1\n# x\nb: 2\nc: 3"),
        ("(.a | key) foot_comment = \"x\"", "a: 1\n# x\n\nb: 2\nc: 3"),
        ("(.c | key) foot_comment = \"x\"", "a: 1\nb: 2\nc: 3\n# x"),
        ("(.a | key) line_comment = \"x\"", "a: 1 # x\nb: 2\nc: 3"),
        (
            "(.a | key) comments = \"x\"",
            "# x\na: 1 # x\n# x\n\nb: 2\nc: 3",
        ),
        (
            "(.b | key) head_comment = \"m\\nn\"",
            "a: 1\n# m\n# n\nb: 2\nc: 3",
        ),
    ] {
        assert_eq!(
            render_with_comments(map, filter).trim_end(),
            want,
            "{filter}"
        );
    }
    assert_eq!(
        render_with_comments("a: 1\n# mid\nb: 2\n", "(.b | key) head_comment = \"x\"").trim_end(),
        "a: 1\n# x\nb: 2"
    );
    // A key under a sequence item, and clearing through the same target.
    assert_eq!(
        render_with_comments("- a: 1\n  b: 2\n", "(.[0].b | key) head_comment = \"x\"").trim_end(),
        "- a: 1\n  # x\n  b: 2"
    );
    assert_eq!(
        render_with_comments(
            "# top\na: 1 # l\n# mid\nb: 2\n",
            "(.b | key) comments = \"\""
        )
        .trim_end(),
        "# top\na: 1 # l\nb: 2"
    );
}

/// #2796: what the key node cannot take exactly is refused: a foot or a line comment already
/// there, a line comment on an anchored container value, a flow collection, a style or anchor, a
/// newline-only text, and a key node among value targets (several key nodes are written, #6792).
#[test]
fn key_node_text_refuses_what_it_cannot_place_2796() {
    for (yaml, filter) in [
        ("a: 1\n# own\n\nb: 2\n", "(.a | key) foot_comment = \"x\""),
        ("a: 1 # l\nb: 2\n", "(.a | key) line_comment = \"x\""),
        ("a: &y\n  b: 1\n", "(.a | key) line_comment = \"x\""),
        ("a:\n  b: 1\n", "(.a | key) comments = \"x\""),
        ("a: {b: 1}\n", "(.a.b | key) head_comment = \"x\""),
        ("a: 1\n", "(.a | key) style = \"double\""),
        ("a: 1\n", "(.a | key) anchor = \"z\""),
        ("a: 1\n", "(.a | key) head_comment = \"\\n\""),
        ("a: 1\nb: 2\n", "((.a | key), .b) head_comment = \"x\""),
    ] {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        let mut sink = ErrorSink::default();
        let (groups, _) = evaluate_yaml_direct_filtered(
            yaml.as_bytes(),
            &expr,
            None,
            &mut sink,
            DirectEvalOptions {
                need_comments: true,
                strip_style: false,
                sort_keys: false,
                mark_json_sourced: false,
                stop_at_error: false,
                after_bom: false,
                controls_no_head: false,
                print_to_bad_document: false,
            },
        )
        .unwrap();
        assert!(
            groups.into_iter().flatten().next().is_none(),
            "{filter} on {yaml:?}"
        );
        assert_eq!(sink.report_count(), 1, "{filter} on {yaml:?}");
    }
}

/// #2796: a head written to a non-empty mapping or sequence value prints inside it, above
/// its first entry at that entry's indent, and above the dash for a sequence item; a head
/// the first entry owns wins and the write is refused.
#[test]
fn container_head_lands_above_its_first_entry_2796() {
    let nested = "a:\n  b: 1\n  c: 2\ns:\n  - x\n  - y\n";
    for (filter, want) in [
        (
            ".a head_comment = \"x\"",
            "a:\n  # x\n  b: 1\n  c: 2\ns:\n  - x\n  - y",
        ),
        (
            ".s head_comment = \"x\"",
            "a:\n  b: 1\n  c: 2\ns:\n  # x\n  - x\n  - y",
        ),
    ] {
        assert_eq!(
            render_with_comments(nested, filter).trim_end(),
            want,
            "{filter}"
        );
    }
    assert_eq!(
        render_with_comments("- a: 1\n- b: 2\n", ".[0] head_comment = \"x\"").trim_end(),
        "# x\n- a: 1\n- b: 2"
    );
    // The collection's own key head and the first entry's foot are not in the way: the head
    // goes above the first entry, and the foot stays where it was.
    for (yaml, want) in [
        (
            "s: 1\n# mid\na:\n  b: 1\nz: 2\n",
            "s: 1\n# mid\na:\n  # x\n  b: 1\nz: 2",
        ),
        (
            "a:\n  b: 1\n  # foot\n  c: 2\nz: 2\n",
            "a:\n  # x\n  b: 1\n  # foot\n  c: 2\nz: 2",
        ),
    ] {
        assert_eq!(
            render_with_comments(yaml, ".a head_comment = \"x\"").trim_end(),
            want,
            "{yaml:?}"
        );
    }
    // A head-only write to a sequence item never touches the next item, so a head it owns
    // is no reason to refuse.
    assert_eq!(
        render_with_comments(
            "a:\n  - b: 1\n  # own\n  - c: 2\n",
            ".a[0] head_comment = \"h\""
        )
        .trim_end(),
        "a:\n  # h\n  - b: 1\n  # own\n  - c: 2"
    );
    // A later stage can turn a scalar into a container: the head follows it.
    assert_eq!(
        render_with_comments("a: 1\nb: 2\n", ".a head_comment = \"y\" | .a = {\"x\": 1}")
            .trim_end(),
        "a:\n  # y\n  x: 1\nb: 2"
    );
    for (yaml, filter) in [
        ("a:\n  # own\n  b: 1\n", ".a head_comment = \"x\""),
        ("a:\n  b: 1\nc: [2]\n", ".a foot_comment = \"x\""),
        // The head lives on the first entry, which a clear of the container's own slot
        // would not reach.
        (
            "a:\n  b: 1\nc: 2\n",
            ".a head_comment = \"h\" | .a head_comment = \"\"",
        ),
        (
            "a:\n  b: 1\nc: 2\n",
            ".a head_comment = \"h\" | .a comments = \"\"",
        ),
        // An alias prints as `*x`: there is no first entry to put the head above.
        ("a: &x\n  b: 1\nc: *x\nd: 1\n", ".c head_comment = \"h\""),
    ] {
        let expr = jq::parse_with_mode(filter, jq::ParserMode::Yq).unwrap();
        let mut sink = ErrorSink::default();
        let (groups, _) = evaluate_yaml_direct_filtered(
            yaml.as_bytes(),
            &expr,
            None,
            &mut sink,
            DirectEvalOptions {
                need_comments: true,
                strip_style: false,
                sort_keys: false,
                mark_json_sourced: false,
                stop_at_error: false,
                after_bom: false,
                controls_no_head: false,
                print_to_bad_document: false,
            },
        )
        .unwrap();
        assert!(
            groups.into_iter().flatten().next().is_none(),
            "{filter} on {yaml:?}"
        );
        assert_eq!(sink.report_count(), 1, "{filter} on {yaml:?}");
    }
}

/// #8520: fast-path top-level string detection identifies YAML strings without flagging
/// containers, numbers, booleans, or nulls.
#[test]
fn test_inplace_top_level_string_detection_8520() {
    let yaml = b"a: 1\n---\n- 1\n---\n42\n---\ntrue\n---\nnull\n---\nhello\n---\n'*e0'\n";
    let index = YamlIndex::build_yq(yaml).unwrap();
    let root = index.root(yaml);
    let YamlValue::Sequence(mut docs) = root.value() else {
        panic!("expected virtual document sequence");
    };
    let mut cursors = Vec::new();
    while let Some((cursor, rest)) = docs.uncons_cursor() {
        cursors.push(cursor);
        docs = rest;
    }
    type R<'a> = GenericResult<YamlValue<'a, Vec<u64>>>;
    let expected = [false, false, false, false, false, true, true];
    assert_eq!(cursors.len(), expected.len());
    for (cursor, want) in cursors.iter().zip(expected) {
        assert_eq!(document_value_is_string(&cursor.value()), want);
        assert_eq!(
            generic_result_has_top_level_string(&R::One(cursor.value())),
            want
        );
        assert_eq!(
            generic_result_has_top_level_string(&R::OneCursor(*cursor)),
            want
        );
        assert_eq!(
            generic_result_has_top_level_string(&R::Many(vec![cursor.value()])),
            want
        );
        assert_eq!(
            generic_result_has_top_level_string(&R::ManyCursor(vec![*cursor])),
            want
        );
    }
    assert!(generic_result_has_top_level_string(&R::Owned(
        OwnedValue::String("x".into())
    )));
    assert!(!generic_result_has_top_level_string(&R::Owned(
        OwnedValue::Int(1)
    )));
    assert!(generic_result_has_top_level_string(&R::ManyOwned(vec![
        OwnedValue::Int(1),
        OwnedValue::String("x".into()),
    ])));
    assert!(!generic_result_has_top_level_string(&R::ManyOwned(vec![
        OwnedValue::Int(1),
    ])));
    assert!(!generic_result_has_top_level_string(&R::LazyIndexRange(3)));
    assert!(!generic_result_has_top_level_string(&R::None));
}

#[test]
fn values_render_identically_matches_canonical_int_literals_8742() {
    let lit_int = |n: i64, s: &str| OwnedValue::NumberLiteral(NumberRepr::Int(n), s.into());
    let lit_flt = |f: f64, s: &str| OwnedValue::NumberLiteral(NumberRepr::Float(f), s.into());
    assert!(values_render_identically(
        &OwnedValue::Int(1),
        &lit_int(1, "1")
    ));
    assert!(values_render_identically(
        &lit_int(-7, "-7"),
        &OwnedValue::Int(-7)
    ));
    assert!(!values_render_identically(
        &OwnedValue::Int(1),
        &lit_int(1, "0x1")
    ));
    assert!(!values_render_identically(
        &OwnedValue::Int(1),
        &lit_int(1, "01")
    ));
    assert!(!values_render_identically(
        &OwnedValue::Int(1),
        &lit_int(1, "+1")
    ));
    assert!(!values_render_identically(
        &OwnedValue::Int(1),
        &lit_flt(1.0, "1.0")
    ));
    assert!(!values_render_identically(
        &OwnedValue::Int(1),
        &OwnedValue::Float(1.0)
    ));
    assert!(values_render_identically(
        &OwnedValue::Float(f64::NAN),
        &OwnedValue::Float(f64::NAN)
    ));
    let arr_int = OwnedValue::Array(vec![OwnedValue::Int(1)].into());
    let arr_lit = OwnedValue::Array(vec![lit_int(1, "1")].into());
    assert!(values_render_identically(&arr_int, &arr_lit));
    assert!(!values_render_identically(&arr_int, &OwnedValue::Int(1)));
    let obj_int =
        OwnedValue::Object(IndexMap::from_iter([("a".to_string(), OwnedValue::Int(1))]).into());
    let obj_lit =
        OwnedValue::Object(IndexMap::from_iter([("a".to_string(), lit_int(1, "1"))]).into());
    assert!(values_render_identically(&obj_int, &obj_lit));
    let obj_ab = OwnedValue::Object(
        IndexMap::from_iter([
            ("a".to_string(), OwnedValue::Int(1)),
            ("b".to_string(), OwnedValue::Int(2)),
        ])
        .into(),
    );
    let obj_ba = OwnedValue::Object(
        IndexMap::from_iter([
            ("b".to_string(), OwnedValue::Int(2)),
            ("a".to_string(), OwnedValue::Int(1)),
        ])
        .into(),
    );
    assert!(!values_render_identically(&obj_ab, &obj_ba));
}

#[test]
fn file_origins_compact_encoding_size_and_roundtrip_8940() {
    let o = |document, file| jq::ResultOrigin {
        document,
        file,
        detached: false,
    };
    let fresh = FRESH_RESULT;
    let decode_all = |fo: &FileOrigins| -> Vec<Option<Vec<jq::ResultOrigin>>> {
        fo.iter()
            .map(|doc| {
                doc.map(|mut it| {
                    let expected_len = it.len();
                    let mut out = Vec::new();
                    while let Some(item) = it.next() {
                        out.push(item);
                        assert_eq!(it.len(), expected_len - out.len());
                    }
                    assert_eq!(it.len(), 0);
                    out
                })
            })
            .collect()
    };

    // Default / empty FileOrigins yields no documents and allocates nothing.
    let empty = FileOrigins::default();
    assert_eq!(empty.heap_bytes(), 0);
    assert_eq!(decode_all(&empty), Vec::new());

    // 600k uniform documents (`.name, "x"`): RLE keeps heap allocation at zero bytes.
    let mut uniform = FileOrigins::new(0);
    for doc in 0..600_000usize {
        uniform.push_document(doc, Some(&[o(doc, 0), fresh]));
    }
    assert_eq!(uniform.heap_bytes(), 0);
    let mut uniform_iter = uniform.iter();
    for doc in 0..5usize {
        let items: Vec<_> = uniform_iter.next().unwrap().unwrap().collect();
        assert_eq!(items, [o(doc, 0), fresh]);
    }
    assert_eq!(uniform_iter.count(), 600_000 - 5);

    // 600k alternating documents (`.opt // "d"`): <= 1 MiB (down from 24 MiB).
    let mut alternating = FileOrigins::new(0);
    for doc in 0..600_000usize {
        let origin = if doc % 2 == 0 { o(doc, 0) } else { fresh };
        alternating.push_document(doc, Some(&[origin]));
    }
    assert_eq!(alternating.bytes.len(), 600_000 - 1);
    assert!(
        alternating.heap_bytes() <= 1_048_576,
        "alternating 600k docs used {} bytes",
        alternating.heap_bytes()
    );
    let mut alt_iter = alternating.iter();
    for doc in 0..10usize {
        let expected = if doc % 2 == 0 { o(doc, 0) } else { fresh };
        let items: Vec<_> = alt_iter.next().unwrap().unwrap().collect();
        assert_eq!(items, [expected]);
    }
    assert_eq!(alt_iter.count(), 600_000 - 10);

    // Multi-file (file = 2) roundtrip covering inline 1..=6, skips (1, 64, 65), non-monotonic,
    // usize::MAX (no u32 truncation), absent, empty, AllZero, AllLocal, Bitmask, Extra, RLE.
    let file = 2usize;
    let mut fo = FileOrigins::new(file);
    let mut expected: Vec<Option<Vec<jq::ResultOrigin>>> = Vec::new();

    // Doc 0 of file 2: distinguishes (0, 2) from fresh.
    let d0 = vec![o(0, file), fresh];
    fo.push_document(0, Some(&d0));
    expected.push(Some(d0));

    // Run of 5 identical inline docs (flushes via ORIGIN_TAG_REPEAT).
    for doc in 1..=5usize {
        let row = vec![fresh, o(doc, file), o(doc, file)];
        fo.push_document(doc, Some(&row));
        expected.push(Some(row));
    }

    // Inline lengths 1..=6 with mixed patterns.
    let d6 = vec![fresh, o(6, file), fresh, o(6, file), o(6, file), fresh];
    fo.push_document(6, Some(&d6));
    expected.push(Some(d6));

    // Absent (None) and empty (Some(&[])).
    fo.push_document(7, None);
    expected.push(None);
    fo.push_document(8, Some(&[]));
    expected.push(Some(Vec::new()));

    // Short skip (skip = 1 -> doc 10) and max 1-byte skip (skip = 64 -> doc 75).
    let d10 = vec![o(10, file)];
    fo.push_document(10, Some(&d10));
    expected.push(Some(d10));
    let d75 = vec![o(75, file), fresh];
    fo.push_document(75, Some(&d75));
    expected.push(Some(d75));

    // Longer skip (skip = 65 -> doc 141, uses ORIGIN_TAG_SET_DOC).
    let d141 = vec![o(141, file); 10];
    fo.push_document(141, Some(&d141));
    expected.push(Some(d141));

    // AllZero > 6 (len 9) via push_all_zero, plus push_all_zero for len 0 and len 3.
    fo.push_all_zero(142, 9);
    expected.push(Some(vec![fresh; 9]));
    fo.push_all_zero(143, 0);
    expected.push(Some(Vec::new()));
    fo.push_all_zero(144, 3);
    expected.push(Some(vec![fresh; 3]));

    // AllLocal via push_all_local (len 9, len 0, len 3).
    fo.push_all_local(145, 9);
    expected.push(Some(vec![o(145, file); 9]));
    fo.push_all_local(146, 0);
    expected.push(Some(Vec::new()));
    fo.push_all_local(147, 3);
    expected.push(Some(vec![o(147, file); 3]));

    // Mixed bitmask spanning multiple bytes (len 17).
    let d148: Vec<_> = (0..17)
        .map(|i| if i % 3 == 0 { o(148, file) } else { fresh })
        .collect();
    fo.push_document(148, Some(&d148));
    expected.push(Some(d148));

    // Extra fallback: custom (document, file) pairs neither fresh nor (local_doc, file).
    let d149 = vec![
        o(99, 7),
        fresh,
        o(0, 0),
        o(149, file),
        o(usize::MAX, usize::MAX),
    ];
    fo.push_document(149, Some(&d149));
    expected.push(Some(d149));

    // Indices beyond u32::MAX (usize::MAX) and non-monotonic jump back to 5.
    let dmax = vec![o(usize::MAX, file), fresh];
    fo.push_document(usize::MAX, Some(&dmax));
    expected.push(Some(dmax));
    let d5 = vec![o(5, file)];
    fo.push_document(5, Some(&d5));
    expected.push(Some(d5));

    assert_eq!(decode_all(&fo), expected);

    // DomOriginsScope integration: first_document auto-fill, clear_last_dom_origins, mismatch.
    let taken = {
        let _scope = DomOriginsScope::enter(0);
        // Doc 0 of file 0 without set_last_dom_origins -> auto-fills fresh x 2.
        file_dom_origins(0, 2);
        // Doc 1 records origins then produces 0 results -> cleared so it doesn't leak to doc 2.
        set_last_dom_origins([o(1, 0)]);
        clear_last_dom_origins();
        // Doc 2 produces 1 result with no origins recorded -> unpaired (None).
        file_dom_origins(2, 1);
        // Doc 3 produces 2 results with matching origins.
        set_last_dom_origins([o(3, 0), fresh]);
        file_dom_origins(3, 2);
        // Doc 4 produces 2 results with mismatched count (1 origin) -> unpaired (None).
        set_last_dom_origins([o(4, 0)]);
        file_dom_origins(4, 2);
        DomOriginsScope::take_documents()
    };
    assert_eq!(
        decode_all(&taken),
        [
            Some(vec![fresh, fresh]),
            None,
            Some(vec![o(3, 0), fresh]),
            None,
        ]
    );

    // LocalOnly mode records each non-empty document's real index even when earlier ones skip.
    let local_taken = {
        let _scope = DomOriginsScope::enter_local(1);
        assert!(!dom_reads_origins(Some(0)));
        assert!(!dom_reads_origins(Some(1)));
        file_dom_origins(1, 2);
        file_dom_origins(3, 1);
        DomOriginsScope::take_documents()
    };
    assert_eq!(
        decode_all(&local_taken),
        [Some(vec![o(1, 1), o(1, 1)]), Some(vec![o(3, 1)])]
    );

    // AllDocuments mode distinguishes attached doc 0 of file 0 from detached fresh values,
    // and PauseDomOrigins suspends tracking across synthetic re-indexed sub-evaluations.
    let all_taken = {
        let _scope = DomOriginsScope::enter_all(0);
        assert!(dom_reads_origins(Some(0)));
        set_last_dom_origins([o(0, 0), fresh]);
        {
            let _pause = PauseDomOrigins::enter();
            assert!(!dom_reads_origins(Some(0)));
            assert!(!dom_missing_origins(Some(0), 1));
            set_last_dom_origins([o(9, 9)]);
        }
        assert!(dom_reads_origins(Some(0)));
        file_dom_origins(0, 2);
        DomOriginsScope::take_documents()
    };
    assert_eq!(decode_all(&all_taken), [Some(vec![o(0, 0), fresh])]);
}
