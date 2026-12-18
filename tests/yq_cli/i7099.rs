//! #7099: the first document's leading content -- what yq's header preprocessing sets aside before the document and
//! prints back in front of it -- on a write and on `-P`, which build the output from the document's comment tree.
//! A `%YAML` directive was dropped (the preamble gave up on any `%` line) or, after `---`, held as the first node's
//! head and carried into the document with it; a header with no `---` lost the indent of an indented comment or
//! `%YAML` line; a comment after `---` over an empty root was lost (it is no node's head); a line of only blanks after
//! `---` printed twice; a tag or anchor on the root's line (`!!str 5`) gave up on the header; and a head written to a
//! scalar root left the header in place. Each row of the tables is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::run_yq_stdin;

/// (document, extra arguments, filter, yq's output).
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const DIRECTIVE: &[Row] = &[
    (
        "%YAML 1.2\n---\na: 1\nb: 2\n",
        &[],
        ".a = 3",
        "%YAML 1.2\n---\na: 3\nb: 2\n",
    ),
    (
        "%YAML 1.2\n---\na: 1\nb: 2\n",
        &[],
        "del(.zz)",
        "%YAML 1.2\n---\na: 1\nb: 2\n",
    ),
    (
        "%YAML 1.2\n---\na: 1\nb: 2\n",
        &[],
        "to_entries",
        "%YAML 1.2\n---\n- key: a\n  value: 1\n- key: b\n  value: 2\n",
    ),
    (
        "%YAML 1.2\n---\na: 1\nb: 2\n",
        &["-P"],
        ".",
        "%YAML 1.2\n---\na: 1\nb: 2\n",
    ),
    (
        "%YAML 1.2\n---\na: 1\nb: 2\n",
        &["-N"],
        ".a = 3",
        "%YAML 1.2\na: 3\nb: 2\n",
    ),
    ("%YAML 1.2\n---\n5\n", &[], ". = 6", "%YAML 1.2\n---\n6\n"),
    (
        "%YAML 1.1\n---\n# h\nk: v\n",
        &[],
        "sort_keys(.)",
        "%YAML 1.1\n---\n# h\nk: v\n",
    ),
    (
        "# a\n%YAML 1.2\n---\nk: v\n",
        &[],
        ".k = 1",
        "# a\n%YAML 1.2\n---\nk: 1\n",
    ),
    ("%YAML 1.2\nk: v\n", &[], ".k = 1", "%YAML 1.2\nk: 1\n"),
    (
        "%YAML 1.2\n# c\nk: v\n",
        &[],
        ".k = 1",
        "%YAML 1.2\n# c\nk: 1\n",
    ),
    (
        "  %YAML 1.2\n---\nk: v\n",
        &[],
        ".k = 1",
        "#   %YAML 1.2\n---\nk: 1\n",
    ),
    (
        "  %YAML 1.2\nk: v\n",
        &[],
        ".k = 1",
        "#   %YAML 1.2\nk: 1\n",
    ),
    (
        "---\n%YAML 1.1\nk: v\n",
        &[],
        ".k = 1",
        "---\n%YAML 1.1\nk: 1\n",
    ),
    (
        "%YAML 1.2\r\n---\r\nk: v\r\n",
        &[],
        ".k = 1",
        "%YAML 1.2\r\n---\r\nk: 1\n",
    ),
    (
        "---\n%YAML 1.2\n- a: 1\n- b: 2\n",
        &[],
        "[.[1], .[0]]",
        "- b: 2\n- a: 1\n",
    ),
    (
        "---\n%YAML 1.2\n- a: 1\n- b: 2\n",
        &[],
        ".[0] | .b = 1",
        "a: 1\nb: 1\n",
    ),
    (
        "---\n%YAML 1.2\n\n\n# c\na: 1\n",
        &[],
        ".a = 3",
        "---\n%YAML 1.2\n\n\n# c\na: 3\n",
    ),
    (
        "---\n# c\n%YAML 1.2\n\n\n# d\na: 1\n",
        &[],
        ".a = 3",
        "---\n# c\n%YAML 1.2\n\n\n# d\na: 3\n",
    ),
    (
        "---\n  %YAML 1.2\nk: v\n",
        &[],
        ".k = 1",
        "---\n#   %YAML 1.2\nk: 1\n",
    ),
];

const INDENTED: &[Row] = &[
    (
        "\t# tab\n# a\nk: v\n",
        &[],
        ".k = 1",
        "\t# tab\n# a\nk: 1\n",
    ),
    (
        "\t# tab\n# a\nk: v\n",
        &[],
        "to_entries",
        "\t# tab\n# a\n- key: k\n  value: v\n",
    ),
    (
        "\t# tab\n# a\nk: v\n",
        &[],
        "sort_keys(.)",
        "\t# tab\n# a\nk: v\n",
    ),
    ("\t# tab\n# a\nk: v\n", &["-P"], ".", "\t# tab\n# a\nk: v\n"),
    (
        "  # two\n- 1\n- 2\n",
        &[],
        ".[0] = 9",
        "  # two\n- 9\n- 2\n",
    ),
    (
        "---\n\t\n# h\nk: v\n",
        &[],
        ".zz = 1",
        "---\n# \t\n# h\nk: v\nzz: 1\n",
    ),
    (
        "# p\n---\n\t\n# h\nk: v\n",
        &[],
        ".zz = 1",
        "# p\n---\n# \t\n# h\nk: v\nzz: 1\n",
    ),
    (
        "---\n\t\n\nk: v\n",
        &[],
        ".zz = 1",
        "---\n# \t\n\nk: v\nzz: 1\n",
    ),
    (
        "\t\n%YAML 1.1\nk: v # lc\n",
        &["-P"],
        ".",
        "# \t\n%YAML 1.1\nk: v # lc\n",
    ),
    (
        "---\n%YAML 1.1\n \n# c\nk: v\n",
        &[],
        ".k = 1",
        "---\n%YAML 1.1\n#  \n# c\nk: 1\n",
    ),
    (
        "# p\r\n---\r\n%YAML 1.1\r\n# c\r\nk: v\r\n",
        &[],
        ".k = 1",
        "# p\r\n---\r\n%YAML 1.1\r\n# c\r\nk: 1\n",
    ),
];

const EMPTY_ROOT: &[Row] = &[
    ("---\n# a\n[]\n", &[], ".[0] = 9", "---\n# a\n- 9\n"),
    ("---\n# a\n[]\n", &[], "sort_keys(.)", "---\n# a\n[]\n"),
    ("---\n# a\n[]\n", &["-P"], ".", "---\n# a\n[]\n"),
    ("---\n# a\n{}\n", &[], ".a = 1", "---\n# a\na: 1\n"),
    ("---\n# a\n{}\n", &[], "del(.zz)", "---\n# a\n{}\n"),
    ("---\n# a\n\n[]\n", &[], ".[0] = 1", "---\n# a\n\n- 1\n"),
    (
        "# p\n---\n# a\n{}\n",
        &[],
        "with_entries(.)",
        "# p\n---\n# a\n{}\n",
    ),
];

const PROPERTIES: &[Row] = &[
    (
        "%YAML 1.2\n---\n!!str 5\n",
        &[],
        ". = 6",
        "%YAML 1.2\n---\n6\n",
    ),
    ("---\n!!str 5\n", &[], ". = 6", "---\n6\n"),
    (
        "%YAML 1.2\n# a\n&x {}\n",
        &[],
        ".x = 9",
        "%YAML 1.2\n# a\n&x\nx: 9\n",
    ),
    (
        "# p\n---\n&a !t\nk: v\n",
        &[],
        ".k = 1",
        "# p\n---\n&a !t\nk: 1\n",
    ),
    (
        "%YAML 1.2\n%TAG ! tag:e.com,2000:\n---\na: 1\n",
        &[],
        ".a = 2",
        "%YAML 1.2\na: 2\n",
    ),
];

const SCALAR_HEAD_WRITE: &[Row] = &[
    ("---\n# a\n5\n", &[], r#". head_comment = "x""#, "5\n"),
    ("---\n# a\n5\n", &[], r#". head_comment |= "x""#, "5\n"),
    ("---\n# a\n5\n", &[], r#". comments = "x""#, "5\n"),
    (
        "---\n# a\n5\n",
        &[],
        r#". foot_comment = "x""#,
        "---\n# a\n5\n",
    ),
    ("# p\n---\n5\n", &[], r#". head_comment = "x""#, "5\n"),
    ("# a\n5\n", &[], r#". head_comment = "x""#, "5\n"),
    ("%YAML 1.2\n---\n5\n", &[], r#". head_comment = "x""#, "5\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    for (doc, args, filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{doc:?} {args:?} {filter}"
        );
    }
    Ok(())
}

#[test]
fn test_a_yaml_directive_is_kept_in_front_of_a_written_document_7099() -> Result<()> {
    check(DIRECTIVE)
}

#[test]
fn test_an_indented_or_blank_header_line_is_printed_as_yq_prints_it_7099() -> Result<()> {
    check(INDENTED)
}

#[test]
fn test_the_comment_after_the_marker_stays_over_an_empty_root_7099() -> Result<()> {
    check(EMPTY_ROOT)
}

#[test]
fn test_a_tag_or_anchor_on_the_root_keeps_the_header_7099() -> Result<()> {
    check(PROPERTIES)
}

#[test]
fn test_a_head_written_to_a_scalar_root_replaces_the_header_7099() -> Result<()> {
    check(SCALAR_HEAD_WRITE)
}

/// (document, filter): filters that move the first node away from the top of the document. Where the comment `# c`
/// lands still differs from yq (it stays in yq's header; #7099's remaining rows), but the `%YAML` line after `---` is
/// the header's, and carried into the document it is a line neither tool can read back.
const MOVED: &[(&str, &str)] = &[
    ("---\n%YAML 1.2\n# c\na: 1\n", "to_entries"),
    ("---\n%YAML 1.2\n# c\na: 1\n", r#"{"x": .}"#),
    ("---\n%YAML 1.2\n# c\n- a: 1\n- b: 2\n", "[.[1], .[0]]"),
    ("---\n  %YAML 1.2\n# c\na: 1\n", "to_entries"),
];

#[test]
fn test_a_yaml_directive_after_the_marker_never_moves_into_the_document_7099() -> Result<()> {
    for (doc, filter) in MOVED {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{doc:?} {filter}");
        let mut body = stdout
            .lines()
            .skip_while(|line| *line == "---" || line.starts_with("%YAML"));
        assert!(
            body.all(|line| !line.trim_start().starts_with('%')),
            "{doc:?} {filter}: {stdout:?}"
        );
        let (_, reread) = run_yq_stdin(".", &stdout, &[])?;
        assert_eq!(reread, 0, "{doc:?} {filter}: {stdout:?} reads back");
    }
    Ok(())
}

/// (document, filter, output): a header cut at a marker with a comment after it (`--- # m`), where yq glues the comment
/// onto the content's line and cannot read its own output back (`yq_header_len`). The preamble stops at the line
/// before, as on `main`, and the marker never glues onto the content (`---a: 3` is a key named `---a`).
const CUT_MARKER: &[(&str, &str, &str)] = &[
    ("--- # m\na: 1\n", ".a = 3", "a: 3\n"),
    ("# a\n--- # m\na: 1\n", ".a = 3", "# a\n\na: 3\n"),
    ("%YAML 1.2\n--- # m\n5\n", ". = 6", "%YAML 1.2\n6\n"),
    ("---\t# m\n[]\n", ".[0] = 1", "- 1\n"),
];

#[test]
fn test_a_marker_with_a_comment_after_it_never_glues_onto_the_content_7099() -> Result<()> {
    for (doc, filter, expected) in CUT_MARKER {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (*expected, 0), "{doc:?} {filter}");
        let (_, reread) = run_yq_stdin(".", &stdout, &[])?;
        assert_eq!(reread, 0, "{doc:?} {filter}: {stdout:?} reads back");
    }
    Ok(())
}

// `map(f)`, `map_values(f)` and `omit(keys)` over a scalar or null document answer with the document's
// leading content, as yq does: the comments above it, an explicit `---` and its head comment come with the
// result (a scalar kept as it is, or the `[]` a null becomes), and a line comment on the scalar does not. A
// step into the document first (`.a | map(.)`) has none, and a mapping or a sequence is the replay's.
// Every row is captured from yq v4.53.3 (stdout, status 0).

/// `(input, filter, extra args, stdout)`.
const SCALAR_ROWS: &[(&str, &str, &[&str], &str)] = &[
    ("# c\n---\n5\n", "map_values(.)", &[], "# c\n---\n5\n"),
    ("# c\n---\n5\n", "map(. + 1)", &[], "# c\n---\n5\n"),
    ("# c\n---\n5\n", "omit([\"a\"])", &[], "# c\n---\n5\n"),
    ("# c\n---\n5\n", "omit([0])", &[], "# c\n---\n5\n"),
    ("# c\n---\n5\n", ". | map_values(.)", &[], "# c\n---\n5\n"),
    ("# c\n---\nx\n", "map_values(.)", &[], "# c\n---\nx\n"),
    ("# c\n---\nx\n", "map(. + 1)", &[], "# c\n---\nx\n"),
    ("# c\n---\nx\n", "omit([\"a\"])", &[], "# c\n---\nx\n"),
    ("# c\n---\nx\n", "omit([0])", &[], "# c\n---\nx\n"),
    ("# c\n---\nx\n", ". | map_values(.)", &[], "# c\n---\nx\n"),
    ("# c\n---\nnull\n", "map_values(.)", &[], "# c\n---\n[]\n"),
    ("# c\n---\nnull\n", "map(. + 1)", &[], "# c\n---\n[]\n"),
    ("# c\n---\nnull\n", "omit([\"a\"])", &[], "# c\n---\nnull\n"),
    ("# c\n---\nnull\n", "omit([0])", &[], "# c\n---\nnull\n"),
    (
        "# c\n---\nnull\n",
        ". | map_values(.)",
        &[],
        "# c\n---\n[]\n",
    ),
    ("# c\n---\ntrue\n", "map_values(.)", &[], "# c\n---\ntrue\n"),
    ("# c\n---\ntrue\n", "map(. + 1)", &[], "# c\n---\ntrue\n"),
    ("# c\n---\ntrue\n", "omit([\"a\"])", &[], "# c\n---\ntrue\n"),
    ("# c\n---\ntrue\n", "omit([0])", &[], "# c\n---\ntrue\n"),
    (
        "# c\n---\ntrue\n",
        ". | map_values(.)",
        &[],
        "# c\n---\ntrue\n",
    ),
    (
        "---\n# h\n5 # line\n",
        "map_values(.)",
        &[],
        "---\n# h\n5\n",
    ),
    ("---\n# h\n5 # line\n", "map(. + 1)", &[], "---\n# h\n5\n"),
    (
        "---\n# h\n5 # line\n",
        "omit([\"a\"])",
        &[],
        "---\n# h\n5\n",
    ),
    ("---\n# h\n5 # line\n", "omit([0])", &[], "---\n# h\n5\n"),
    (
        "---\n# h\n5 # line\n",
        ". | map_values(.)",
        &[],
        "---\n# h\n5\n",
    ),
    ("# c\n---\n\"q\"\n", "map_values(.)", &[], "# c\n---\nq\n"),
    ("# c\n---\n\"q\"\n", "map(. + 1)", &[], "# c\n---\nq\n"),
    ("# c\n---\n\"q\"\n", "omit([\"a\"])", &[], "# c\n---\nq\n"),
    ("# c\n---\n\"q\"\n", "omit([0])", &[], "# c\n---\nq\n"),
    (
        "# c\n---\n\"q\"\n",
        ". | map_values(.)",
        &[],
        "# c\n---\nq\n",
    ),
    (
        "# c\n\n# d\n---\n7\n",
        "map_values(.)",
        &[],
        "# c\n\n# d\n---\n7\n",
    ),
    (
        "# c\n\n# d\n---\n7\n",
        "map(. + 1)",
        &[],
        "# c\n\n# d\n---\n7\n",
    ),
    (
        "# c\n\n# d\n---\n7\n",
        "omit([\"a\"])",
        &[],
        "# c\n\n# d\n---\n7\n",
    ),
    (
        "# c\n\n# d\n---\n7\n",
        "omit([0])",
        &[],
        "# c\n\n# d\n---\n7\n",
    ),
    (
        "# c\n\n# d\n---\n7\n",
        ". | map_values(.)",
        &[],
        "# c\n\n# d\n---\n7\n",
    ),
    (
        "# c\n---\n5\n---\n# d\n6\n",
        "map_values(.)",
        &["-N"],
        "# c\n5\n6\n",
    ),
    ("# c\n---\na: 5\n", ".a | map(.)", &[], "5\n"),
    ("# c\n---\na: 5\n", ".a | omit([\"x\"])", &[], "5\n"),
    ("# c\n---\na: 5\n", "map_values(.)", &[], "# c\n---\na: 5\n"),
    ("# c\n---\n- 5\n", "map(.)", &[], "- 5\n"),
    ("# c\n---\n5\n", "[map(.)]", &[], "- 5\n"),
    ("# c\n---\n5\n", "map(.)", &["-o=json"], "5\n"),
    ("# c\n---\nnull\n", "map(.)", &["-o=json"], "[]\n"),
    ("# c\n---\n5\n", "map(.)", &[], "# c\n---\n5\n"),
    ("# c\n---\n5\n", "map(.a)", &[], "# c\n---\n5\n"),
    ("# c\n---\n5\n", "map(select(.))", &[], "# c\n---\n5\n"),
    ("# c\n---\n5\n", "(map(.))", &[], "# c\n---\n5\n"),
    ("# c\n---\n5\n", "map(.) | .", &[], "# c\n---\n5\n"),
    ("# c\n---\n5\n", ". | map(.)", &[], "# c\n---\n5\n"),
    ("# c\n---\nx\n", "map(.)", &[], "# c\n---\nx\n"),
    ("# c\n---\nx\n", "map(.a)", &[], "# c\n---\nx\n"),
    ("# c\n---\nx\n", "map(select(.))", &[], "# c\n---\nx\n"),
    ("# c\n---\nx\n", "(map(.))", &[], "# c\n---\nx\n"),
    ("# c\n---\nx\n", "map(.) | .", &[], "# c\n---\nx\n"),
    ("# c\n---\nx\n", ". | map(.)", &[], "# c\n---\nx\n"),
    ("# c\n---\nnull\n", "map(.)", &[], "# c\n---\n[]\n"),
    ("# c\n---\nnull\n", "map(.a)", &[], "# c\n---\n[]\n"),
    ("# c\n---\nnull\n", "map(select(.))", &[], "# c\n---\n[]\n"),
    ("# c\n---\nnull\n", "(map(.))", &[], "# c\n---\n[]\n"),
    ("# c\n---\nnull\n", "map(.) | .", &[], "# c\n---\n[]\n"),
    ("# c\n---\nnull\n", ". | map(.)", &[], "# c\n---\n[]\n"),
    ("---\n# h\n5 # line\n", "map(.)", &[], "---\n# h\n5\n"),
    ("---\n# h\n5 # line\n", "map(.a)", &[], "---\n# h\n5\n"),
    (
        "---\n# h\n5 # line\n",
        "map(select(.))",
        &[],
        "---\n# h\n5\n",
    ),
    ("---\n# h\n5 # line\n", "(map(.))", &[], "---\n# h\n5\n"),
    ("---\n# h\n5 # line\n", "map(.) | .", &[], "---\n# h\n5\n"),
    ("---\n# h\n5 # line\n", ". | map(.)", &[], "---\n# h\n5\n"),
    (
        "# c\n---\n5\n---\n# d\n6\n",
        "map(.)",
        &[],
        "# c\n---\n5\n---\n6\n",
    ),
    ("# c\n---\n5\n", "map(.)", &["-o=json"], "5\n"),
    ("# c\n---\na: 1\n", "map(.)", &[], "- 1\n"),
    ("# c\n---\n- 1\n", "map(.)", &[], "- 1\n"),
    ("# c\n---\na: 5\n", ".a | map(.)", &[], "5\n"),
    (
        "# c\n---\n5\n",
        "map(.)",
        &["-C"],
        "\x1b[90m# c\n\x1b[0m---\n5\n",
    ),
    (
        "---\n# h\n5\n",
        "map(.)",
        &["-C"],
        "---\n\x1b[90m# h\n\x1b[0m5\n",
    ),
    (
        "# c\n---\nnull\n",
        "map(.)",
        &["-C"],
        "\x1b[90m# c\n\x1b[0m---\n[]\n",
    ),
    (
        "# c\n---\n5\n",
        "map(. + 1)",
        &["-C"],
        "\x1b[90m# c\n\x1b[0m---\n5\n",
    ),
    (
        "---\n# h\n5\n",
        "map(. + 1)",
        &["-C"],
        "---\n\x1b[90m# h\n\x1b[0m5\n",
    ),
    (
        "# c\n---\nnull\n",
        "map(. + 1)",
        &["-C"],
        "\x1b[90m# c\n\x1b[0m---\n[]\n",
    ),
    (
        "# c\n---\n5\n",
        "map_values(.)",
        &["-C"],
        "\x1b[90m# c\n\x1b[0m---\n5\n",
    ),
    (
        "---\n# h\n5\n",
        "map_values(.)",
        &["-C"],
        "---\n\x1b[90m# h\n\x1b[0m5\n",
    ),
    (
        "# c\n---\nnull\n",
        "map_values(.)",
        &["-C"],
        "\x1b[90m# c\n\x1b[0m---\n[]\n",
    ),
    ("", "map(.)", &[], "[]\n"),
    ("a: 1\n", "map(.)", &["-n"], "[]\n"),
    ("", "map(. + 1)", &[], "[]\n"),
    ("a: 1\n", "map(. + 1)", &["-n"], "[]\n"),
    ("", "map(.a)", &[], "[]\n"),
    ("a: 1\n", "map(.a)", &["-n"], "[]\n"),
    ("", "map_values(.)", &[], "[]\n"),
    ("a: 1\n", "map_values(.)", &["-n"], "[]\n"),
    (
        "---\n---\nbody\n",
        "map(.)",
        &["--front-matter=process"],
        "---\n[]\n---\nbody\n",
    ),
    (
        "---\n---\nbody\n",
        "map(. + 1)",
        &["--front-matter=process"],
        "---\n[]\n---\nbody\n",
    ),
];

#[test]
fn scalar_document_keeps_its_leading_content_7099() -> Result<()> {
    let mut wrong = Vec::new();
    for &(input, filter, args, expected) in SCALAR_ROWS {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        if (stdout.as_str(), code) != (expected, 0) {
            wrong.push(format!(
                "yq {args:?} {filter:?} over {input:?}: {stdout:?} (status {code}), want {expected:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
