//! #2802: a YAML integer written other than the way it prints (`0x1f`, `0o17`, `01`, `+5`, `007`)
//! keeps its spelling wherever yq echoes a scalar's text -- `tostring`, interpolation, `join`,
//! YAML output, the node a `sort`/`max`/`unique` returns, `==` -- while yq's JSON encoder writes
//! the number. Every row is a live capture from yq v4.53.3 (the YAML output and `-o=json -I0`
//! of the same filter), over one document.
//!
//! The second half of this file is the null spellings (`~`, `Null`, `NULL` and an empty value,
//! ADR-0028 P2), with its own documents and tables.
//!
//! Not here, still different from yq: arithmetic on a hex or octal integer keeps its base
//! (`.a + 1` is `0x20` there) lands with #3027 in `i3027.rs`; `tonumber` of a spelled string is #1356.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: 0x1f\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\n";

/// (filter, YAML output, JSON output) captured from yq v4.53.3.
const ROWS: &[(&str, &str, &str)] = &[
    (".a | tostring", "0x1f\n", "\"0x1f\"\n"),
    (
        "[.a,.b,.c,.d,.e] | map(tostring)",
        "- \"0x1f\"\n- \"0o17\"\n- \"01\"\n- \"+5\"\n- \"007\"\n",
        "[\"0x1f\",\"0o17\",\"01\",\"+5\",\"007\"]\n",
    ),
    (
        "\"\\(.a) \\(.c) \\(.d)\"",
        "0x1f 01 +5\n",
        "\"0x1f 01 +5\"\n",
    ),
    ("[.a] | .[0] | tostring", "0x1f\n", "\"0x1f\"\n"),
    ("[.a,.c] | join(\",\")", "0x1f,01\n", "\"0x1f,01\"\n"),
    ("[.a,.f] | sort", "- 0x1f\n- 31\n", "[31,31]\n"),
    ("[.a,.f] | max", "0x1f\n", "31\n"),
    (".a == 31", "false\n", "false\n"),
    (".a == .f", "false\n", "false\n"),
    (".a | @yaml", "0x1f\n\n", "\"0x1f\\n\"\n"),
    ("{\"x\": .a}", "x: 0x1f\n", "{\"x\":31}\n"),
    (
        ".z = .a",
        "a: 0x1f\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\nz: 0x1f\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31,\"z\":31}\n",
    ),
    (
        ".z = (.a | tostring)",
        "a: 0x1f\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\nz: \"0x1f\"\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31,\"z\":\"0x1f\"}\n",
    ),
    (
        "with_entries(.)",
        "a: 0x1f\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31}\n",
    ),
    (
        "to_entries | map(.value | tostring)",
        "- \"0x1f\"\n- \"0o17\"\n- \"01\"\n- \"+5\"\n- \"007\"\n- \"31\"\n",
        "[\"0x1f\",\"0o17\",\"01\",\"+5\",\"007\",\"31\"]\n",
    ),
    ("[.a, .c] | unique", "- 0x1f\n- 01\n", "[31,1]\n"),
    ("[.a] | .[0] | tag", "!!int\n", "\"!!int\"\n"),
    ("[.a] | .[0] | length", "4\n", "4\n"),
    (
        "[.a, .b] | map(. == 31)",
        "- false\n- false\n",
        "[false,false]\n",
    ),
    (
        ".[] |= tostring",
        "a: \"0x1f\"\nb: \"0o17\"\nc: \"01\"\nd: \"+5\"\ne: \"007\"\nf: \"31\"\n",
        "{\"a\":\"0x1f\",\"b\":\"0o17\",\"c\":\"01\",\"d\":\"+5\",\"e\":\"007\",\"f\":\"31\"}\n",
    ),
    (
        ".a tag = \"!!str\"",
        "a: \"0x1f\"\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\n",
        "{\"a\":\"0x1f\",\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31}\n",
    ),
    (
        ".a style = \"double\"",
        "a: \"0x1f\"\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31}\n",
    ),
    (
        ".a style = \"tagged\"",
        "a: !!int 0x1f\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31}\n",
    ),
    (
        "to_entries | from_entries",
        "a: 0x1f\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31}\n",
    ),
    (
        "[.a, .c] | reverse | map(tostring)",
        "- \"01\"\n- \"0x1f\"\n",
        "[\"01\",\"0x1f\"]\n",
    ),
    (
        ".e |= tostring",
        "a: 0x1f\nb: 0o17\nc: 01\nd: +5\ne: \"007\"\nf: 31\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":\"007\",\"f\":31}\n",
    ),
    (
        ".a = 31",
        "a: 31\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31}\n",
    ),
    (
        ".a = 5",
        "a: 5\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\n",
        "{\"a\":5,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31}\n",
    ),
    (
        ".c = 1",
        "a: 0x1f\nb: 0o17\nc: 1\nd: +5\ne: 007\nf: 31\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31}\n",
    ),
    (
        ".a = (.f + 0)",
        "a: 31\nb: 0o17\nc: 01\nd: +5\ne: 007\nf: 31\n",
        "{\"a\":31,\"b\":15,\"c\":1,\"d\":5,\"e\":7,\"f\":31}\n",
    ),
];

#[test]
fn test_spelled_integers_keep_their_text_where_yq_echoes_it_2802() -> Result<()> {
    for (filter, yaml, json) in ROWS {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), (*yaml, 0), "{filter}");
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!((out.as_str(), code), (*json, 0), "{filter} -o=json");
    }
    Ok(())
}

/// `-r` writes the scalar's own text, so a spelled integer prints as written even under
/// `-o=json`, where the encoder would print the number. Captured from yq v4.53.3:
/// `yq -o=json -r '.a'` is `0x1f`, and `.[] | select(tag == "!!int")` is every integer's text.
#[test]
fn test_raw_json_output_prints_the_spelling_2802() -> Result<()> {
    let (out, code) = run_yq_stdin(".a", DOC, &["-o=json", "-r"])?;
    assert_eq!((out.as_str(), code), ("0x1f\n", 0));
    let (out, code) = run_yq_stdin(r#".[] | select(tag == "!!int")"#, DOC, &["-o=json", "-r"])?;
    assert_eq!((out.as_str(), code), ("0x1f\n0o17\n01\n+5\n007\n31\n", 0));
    Ok(())
}

/// A message names the number a spelled integer is (`number (31)`), not a mangled text
/// (`x1f`, from reading its `0` as a leading zero); yq words most of these errors differently, so
/// only the value is pinned. (`.a - "x"` is yq's `!!int cannot be added to !!str` since #6904, with
/// no value in it, and is pinned in `i6904.rs`.)
#[test]
fn test_error_previews_name_the_number_2802() -> Result<()> {
    for (filter, number) in [(".a | keys", "31"), (".b | keys", "15")] {
        let (_, stderr, code) = crate::run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(code, 1, "{filter}");
        assert!(
            stderr.contains(&format!("number ({number})")),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

/// The DOM routes that write the reindex bridge in jq's number model (`--slurp`,
/// `--eval-all`) keep the spelling too: `+5` and `0x1f` both come back as written. Captured
/// from yq v4.53.3 (`yq ea '[.] | .[0] | ...'`).
#[test]
fn test_slurp_and_eval_all_keep_the_spelling_2802() -> Result<()> {
    let filter = "[.a,.b,.c,.d,.e] | map(tostring)";
    let expected = ("[\"0x1f\",\"0o17\",\"01\",\"+5\",\"007\"]\n", 0);
    let (out, code) = run_yq_stdin(&format!(".[0] | {filter}"), DOC, &["-s", "-o=json", "-I0"])?;
    assert_eq!((out.as_str(), code), expected);
    let (out, code) = run_yq_stdin(filter, DOC, &["--eval-all", "-o=json", "-I0"])?;
    assert_eq!((out.as_str(), code), expected);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Null spellings (ADR-0028 P2). The rows are the ones of a generated differential sweep (every
// builtin and operator over `~`, `Null`, `NULL` and an empty value, against yq v4.53.3) that
// read a null's text, plus the operator and write rows the change could have broken.

/// The sweep's document with `spelling` as the null under test.
fn null_doc(spelling: &str) -> String {
    let value = if spelling.is_empty() {
        String::new()
    } else {
        format!(" {spelling}")
    };
    let item = if spelling.is_empty() {
        "null"
    } else {
        spelling
    };
    format!("a:{value}\nb: 1\narr: [{item}, 1, x]\nm:\n  k:{value}\nl:\n  -{value}\n  - 2\n")
}

/// (filter, YAML output, JSON output) from yq v4.53.3, `{s}` standing for the spelling.
const NULL_ROWS: &[(&str, &str, &str)] = &[
    (".a | tostring", "{s}\n", "\"{s}\"\n"),
    (".a | to_string", "{s}\n", "\"{s}\"\n"),
    (".a | \"\\(.)\"", "{s}\n", "\"{s}\"\n"),
    (".a | . + \"s\"", "s\n", "\"s\"\n"),
    (".a | . + 1", "1\n", "1\n"),
    (".a | . < 1", "false\n", "false\n"),
    (".a | . <= null", "true\n", "true\n"),
    (".a | from_yaml", "{s}\n", "null\n"),
    (".a | from_json", "{s}\n", "null\n"),
    (".a | @props", "{s}\n\n", "\"{s}\\n\"\n"),
    (".a | @csv", "{s}\n", "\"{s}\"\n"),
    (".a | @tsv", "{s}\n", "\"{s}\"\n"),
    (".a | omit([0])", "{s}\n", "null\n"),
    (".a | [.] | .[0] | tostring", "{s}\n", "\"{s}\"\n"),
    (".a | {\"k\": .} | .k | tostring", "{s}\n", "\"{s}\"\n"),
    (".a | . as $x | $x | tostring", "{s}\n", "\"{s}\"\n"),
    (".a | [.] | unique", "- {s}\n", "[null]\n"),
    (".a | [., 1] | min", "{s}\n", "null\n"),
    (".a | [., null] | unique", "- {s}\n- null\n", "[null,null]\n"),
    (".a | [.] | group_by(.)", "- - {s}\n", "[[null]]\n"),
    (".a | [.] | to_entries", "- key: 0\n  value: {s}\n", "[{\"key\":0,\"value\":null}]\n"),
    (".a | [.] | @csv", "{s}\n", "\"{s}\"\n"),
    (".a | [.] | @tsv", "{s}\n", "\"{s}\"\n"),
    (".a | [.] | tostring", "- {s}\n", "\"- {s}\"\n"),
    (".a | [.] | to_yaml", "- {s}\n\n", "\"- {s}\\n\"\n"),
    (".a | [.] | map(tostring)", "- \"{s}\"\n", "[\"{s}\"]\n"),
    (".a | {(.): 1}", "{s}: 1\n", "{\"{s}\":1}\n"),
    (".a | . as $x | {$x: 1}", "{s}: 1\n", "{\"{s}\":1}\n"),
    (".a | .. | select(tag == \"!!null\") | tostring", "{s}\n", "\"{s}\"\n"),
    (".a | [1][] as $i ireduce (.; .)", "{s}\n", "null\n"),
    (".b = .m", "a: {s}\nb:\n  k: {s}\narr: [{s}, 1, x]\nm:\n  k: {s}\nl:\n  - {s}\n  - 2\n", "{\"a\":null,\"b\":{\"k\":null},\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    (".c = .a", "a: {s}\nb: 1\narr: [{s}, 1, x]\nm:\n  k: {s}\nl:\n  - {s}\n  - 2\nc: {s}\n", "{\"a\":null,\"b\":1,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2],\"c\":null}\n"),
    ("del(.b)", "a: {s}\narr: [{s}, 1, x]\nm:\n  k: {s}\nl:\n  - {s}\n  - 2\n", "{\"a\":null,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    ("sort_keys(.)", "a: {s}\narr: [{s}, 1, x]\nb: 1\nl:\n  - {s}\n  - 2\nm:\n  k: {s}\n", "{\"a\":null,\"arr\":[null,1,\"x\"],\"b\":1,\"l\":[null,2],\"m\":{\"k\":null}}\n"),
    (".[] | tostring", "{s}\n1\n[{s}, 1, x]\nk: {s}\n- {s}\n- 2\n", "\"{s}\"\n\"1\"\n\"[{s}, 1, x]\"\n\"k: {s}\"\n\"- {s}\\n- 2\"\n"),
    ("@props", "a = {s}\nb = 1\narr.0 = {s}\narr.1 = 1\narr.2 = x\nm.k = {s}\nl.0 = {s}\nl.1 = 2\n\n", "\"a = {s}\\nb = 1\\narr.0 = {s}\\narr.1 = 1\\narr.2 = x\\nm.k = {s}\\nl.0 = {s}\\nl.1 = 2\\n\"\n"),
    ("explode(.)", "a: {s}\nb: 1\narr: [{s}, 1, x]\nm:\n  k: {s}\nl:\n  - {s}\n  - 2\n", "{\"a\":null,\"b\":1,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    ("{(.a): 1}", "{s}: 1\n", "{\"{s}\":1}\n"),
    (".l | group_by(.)", "- - {s}\n- - 2\n", "[[null],[2]]\n"),
    (". as $d | $d.a | tostring", "{s}\n", "\"{s}\"\n"),
    (".a == .m.k", "true\n", "true\n"),
    (".a += 1", "a: 1\nb: 1\narr: [{s}, 1, x]\nm:\n  k: {s}\nl:\n  - {s}\n  - 2\n", "{\"a\":1,\"b\":1,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    (".a |= . + 1", "a: 1\nb: 1\narr: [{s}, 1, x]\nm:\n  k: {s}\nl:\n  - {s}\n  - 2\n", "{\"a\":1,\"b\":1,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    (".a // .b", "1\n", "1\n"),
    ("[.a, null] | unique | length", "2\n", "2\n"),
    (".a | omit([\"x\"])", "{s}\n", "null\n"),
    (".arr | min", "{s}\n", "null\n"),
    (".arr | max", "{s}\n", "null\n"),
    (".arr | group_by(.)", "- - {s}\n- - 1\n- - x\n", "[[null],[1],[\"x\"]]\n"),
    ("{\"k\": 1} * .m", "k: {s}\n", "{\"k\":null}\n"),
    ("{\"k\": null} * .m", "k: {s}\n", "{\"k\":null}\n"),
    (".m *n {\"k\": 1}", "k: 1\n", "{\"k\":1}\n"),
    (".a as $x | [$x] | tostring", "- {s}\n", "\"- {s}\"\n"),
];

/// The same for an empty value, which yq holds as the empty text.
const EMPTY_ROWS: &[(&str, &str, &str)] = &[
    (".a | tostring", "\n", "\"\"\n"),
    (".a | to_string", "\n", "\"\"\n"),
    (".a | \"\\(.)\"", "\n", "\"\"\n"),
    (".a | . + \"s\"", "s\n", "\"s\"\n"),
    (".a | . + 1", "1\n", "1\n"),
    (".a | . < 1", "false\n", "false\n"),
    (".a | . <= null", "true\n", "true\n"),
    (".a | @props", "\n\n", "\"\\n\"\n"),
    (".a | @csv", "\n", "\"\"\n"),
    (".a | @tsv", "\n", "\"\"\n"),
    (".a | [.] | .[0] | tostring", "\n", "\"\"\n"),
    (".a | {\"k\": .} | .k | tostring", "\n", "\"\"\n"),
    (".a | . as $x | $x | tostring", "\n", "\"\"\n"),
    (".a | [.] | unique", "-\n", "[null]\n"),
    (".a | [., 1] | min", "\n", "null\n"),
    (".a | [., null] | unique", "-\n- null\n", "[null,null]\n"),
    (".a | [.] | group_by(.)", "- -\n", "[[null]]\n"),
    (".a | [.] | to_entries", "- key: 0\n  value:\n", "[{\"key\":0,\"value\":null}]\n"),
    (".a | [.] | @csv", "\n", "\"\"\n"),
    (".a | [.] | @tsv", "\n", "\"\"\n"),
    (".a | [.] | tostring", "-\n", "\"-\"\n"),
    (".a | [.] | to_yaml", "-\n\n", "\"-\\n\"\n"),
    (".a | [.] | map(tostring)", "- \"\"\n", "[\"\"]\n"),
    (".a | {(.): 1}", "'': 1\n", "{\"\":1}\n"),
    (".a | . as $x | {$x: 1}", "'': 1\n", "{\"\":1}\n"),
    (".a | .. | select(tag == \"!!null\") | tostring", "\n", "\"\"\n"),
    (".a | [1][] as $i ireduce (.; .)", "\n", "null\n"),
    (".b = .m", "a:\nb:\n  k:\narr: [null, 1, x]\nm:\n  k:\nl:\n  -\n  - 2\n", "{\"a\":null,\"b\":{\"k\":null},\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    (".c = .a", "a:\nb: 1\narr: [null, 1, x]\nm:\n  k:\nl:\n  -\n  - 2\nc:\n", "{\"a\":null,\"b\":1,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2],\"c\":null}\n"),
    ("del(.b)", "a:\narr: [null, 1, x]\nm:\n  k:\nl:\n  -\n  - 2\n", "{\"a\":null,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    ("sort_keys(.)", "a:\narr: [null, 1, x]\nb: 1\nl:\n  -\n  - 2\nm:\n  k:\n", "{\"a\":null,\"arr\":[null,1,\"x\"],\"b\":1,\"l\":[null,2],\"m\":{\"k\":null}}\n"),
    (".[] | tostring", "\n1\n[null, 1, x]\nk:\n-\n- 2\n", "\"\"\n\"1\"\n\"[null, 1, x]\"\n\"k:\"\n\"-\\n- 2\"\n"),
    ("@props", "a = \nb = 1\narr.0 = null\narr.1 = 1\narr.2 = x\nm.k = \nl.0 = \nl.1 = 2\n\n", "\"a = \\nb = 1\\narr.0 = null\\narr.1 = 1\\narr.2 = x\\nm.k = \\nl.0 = \\nl.1 = 2\\n\"\n"),
    ("explode(.)", "a:\nb: 1\narr: [null, 1, x]\nm:\n  k:\nl:\n  -\n  - 2\n", "{\"a\":null,\"b\":1,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    ("{(.a): 1}", "'': 1\n", "{\"\":1}\n"),
    (".l | group_by(.)", "- -\n- - 2\n", "[[null],[2]]\n"),
    (". as $d | $d.a | tostring", "\n", "\"\"\n"),
    (".a == .m.k", "true\n", "true\n"),
    (".a += 1", "a: 1\nb: 1\narr: [null, 1, x]\nm:\n  k:\nl:\n  -\n  - 2\n", "{\"a\":1,\"b\":1,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    (".a |= . + 1", "a: 1\nb: 1\narr: [null, 1, x]\nm:\n  k:\nl:\n  -\n  - 2\n", "{\"a\":1,\"b\":1,\"arr\":[null,1,\"x\"],\"m\":{\"k\":null},\"l\":[null,2]}\n"),
    (".a // .b", "1\n", "1\n"),
    ("[.a, null] | unique | length", "2\n", "2\n"),
    (".arr | min", "null\n", "null\n"),
    (".arr | max", "null\n", "null\n"),
    (".arr | group_by(.)", "- - null\n- - 1\n- - x\n", "[[null],[1],[\"x\"]]\n"),
    ("{\"k\": 1} * .m", "k:\n", "{\"k\":null}\n"),
    ("{\"k\": null} * .m", "k:\n", "{\"k\":null}\n"),
    (".m *n {\"k\": 1}", "k: 1\n", "{\"k\":1}\n"),
    (".a as $x | [$x] | tostring", "-\n", "\"-\"\n"),
];

/// Each row as written and with `.l[0]`, a sequence item, in place of `.a`.
fn assert_null_rows(rows: &[(&str, &str, &str)], spelling: &str) -> Result<()> {
    let doc = null_doc(spelling);
    for (filter, yaml, json) in rows {
        let mut filters = vec![(*filter).to_string()];
        if let Some(rest) = filter.strip_prefix(".a | ") {
            filters.push(format!(".l[0] | {rest}"));
        }
        let yaml = yaml.replace("{s}", spelling);
        let json = json.replace("{s}", spelling);
        for filter in &filters {
            let (out, code) = run_yq_stdin(filter, &doc, &[])?;
            assert_eq!(
                (out.as_str(), code),
                (yaml.as_str(), 0),
                "{filter} over {spelling:?}"
            );
            let (out, code) = run_yq_stdin(filter, &doc, &["-o=json", "-I0"])?;
            assert_eq!(
                (out.as_str(), code),
                (json.as_str(), 0),
                "{filter} -o=json over {spelling:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn test_null_spellings_keep_their_text_where_yq_reads_it_2802() -> Result<()> {
    for spelling in ["~", "Null", "NULL"] {
        assert_null_rows(NULL_ROWS, spelling)?;
    }
    Ok(())
}

#[test]
fn test_an_empty_null_is_the_empty_text_2802() -> Result<()> {
    assert_null_rows(EMPTY_ROWS, "")
}

/// The jq-only builtins yq has none of (`--jq-extensions`) read a spelled null as a null.
#[test]
fn test_jq_extension_builtins_read_a_spelled_null_as_null_2802() -> Result<()> {
    for filter in [
        ".a | [.] | transpose",
        ".a as $x | null | .[$x]",
        ".a | .[.]",
        ".a as $x | {} | .[$x]",
        ".a | [.] | .[0] | fromjson?",
    ] {
        let (spelled, spelled_code) = run_yq_stdin(filter, "a: ~\n", &["--jq-extensions"])?;
        let (canonical, code) = run_yq_stdin(filter, "a: null\n", &["--jq-extensions"])?;
        assert_eq!((spelled, spelled_code), (canonical, code), "{filter}");
        assert_eq!(code, 0, "{filter}");
    }
    Ok(())
}

/// Rows code review and a wider differential found broken before this shipped: two collections
/// as operands, `-e`, an encoder, a field read on a placed null, anchors and aliases, and a
/// deleted empty value. Captured from yq v4.53.3.
const REVIEW_ROWS: &[(&str, &[&str], &str, &str, i32)] = &[
    ("l:\n  - ~\n  - 2\n", &[], ".l - [null]", "- 2\n", 0),
    ("l: [~, 2]\n", &[], ".l - .l", "[]\n", 0),
    ("a: ~\n", &[], "[.a] - [null]", "[]\n", 0),
    ("a: ~\n", &[], "(.a | select(false)) == .a", "true\n", 0),
    ("a: ~\n", &["-e"], ".a | [.] | .[0]", "~\n", 1),
    ("a: ~\n", &[], ".a | @urid", "~\n", 0),
    ("a: ~\n", &[], ".a | @base64d", "", 1),
    (
        "a: ~\nl: [Null]\n",
        &["-o=lua"],
        ".",
        "return {\n\t[\"a\"] = nil;\n\t[\"l\"] = {\n\t\tnil,\n\t};\n};\n",
        0,
    ),
    (
        "a: ~\nl: [Null]\n",
        &["-o=kyaml"],
        ".",
        "{\n  a: null,\n  l: [\n    null,\n  ],\n}\n",
        0,
    ),
    (
        "a: ~\nl: [Null, 1]\n",
        &["-o=toml"],
        ".",
        "l = [\"\", 1]\n",
        0,
    ),
    ("a: ~\n", &[], "{\"k\": .a} | .k | .x", "null\n", 0),
    ("a: ~\n", &[], "{\"k\": .a} | .k | .[0]", "null\n", 0),
    ("k: &anc\nb: *anc\n", &["-P"], ".", "k: &anc\nb: *anc\n", 0),
    ("- &anc ~\n- *anc\n", &["-P"], ".", "- &anc ~\n- *anc\n", 0),
    ("a: 1\nb:\n# h\n", &[], "del(.b)", "a: 1\n# h\n", 0),
    ("a:\n  q:\n  # h\n", &[], "del(.a.q)", "a: {}\n# h\n", 0),
    ("&k : 1\n", &[], "keys", "- &k\n", 0),
    ("~: a\nk: ~\n", &[], "with_entries(.)", "~: a\nk: ~\n", 0),
    ("~: a\nk: ~\n", &[], "to_entries | .[] | .key", "~\nk\n", 0),
];

#[test]
fn test_rows_review_found_read_a_spelled_null_as_yq_2802() -> Result<()> {
    for &(document, flags, filter, stdout, code) in REVIEW_ROWS {
        let (out, got) = run_yq_stdin(filter, document, flags)?;
        assert_eq!(
            (out.as_str(), got),
            (stdout, code),
            "{flags:?} {filter} on {document:?}"
        );
    }
    Ok(())
}

/// A write keyed by a null spells the key as the document did, and an empty value in a block
/// mapping that an encoder writes is `k:` alone. Captured from yq v4.53.3.
#[test]
fn test_a_null_key_write_and_an_encoded_empty_value_2802() -> Result<()> {
    for (spelling, key) in [("~", "~"), ("Null", "Null"), ("NULL", "NULL"), ("", "''")] {
        let document = format!("a: {spelling}\n");
        let head = if spelling.is_empty() {
            "a:\n".to_string()
        } else {
            document.clone()
        };
        for (filter, stdout) in [
            (".a as $k | .x | .[$k] = 1", format!("{key}: 1\n")),
            (".a as $k | .x.[$k] = 1", format!("{head}x:\n  {key}: 1\n")),
            (".a as $k | .x[$k] |= 1", format!("{head}x:\n  {key}: 1\n")),
            (
                ".a as $k | .x[$k].y = 1",
                format!("{head}x:\n  {key}:\n    y: 1\n"),
            ),
            (".a as $k | .x[$k]", "null\n".to_string()),
        ] {
            let (out, code) = run_yq_stdin(filter, &document, &[])?;
            assert_eq!((out, code), (stdout, 0), "{filter} on {document:?}");
        }
    }
    for (filter, stdout) in [
        ("{\"k\": .a} | to_yaml", "k:\n\n"),
        ("{\"k\": .a, \"j\": 1} | to_yaml", "k:\nj: 1\n\n"),
        ("[{\"k\": .a}] | @yaml", "- k:\n\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, "a:\n", &[])?;
        assert_eq!((out.as_str(), code), (stdout, 0), "{filter}");
    }
    Ok(())
}

/// yq sorts two nulls by their text, byte-wise (`""`, `NULL`, `Null`, `null`, `~`), where `min`,
/// `max`, `unique` and `==` still treat every spelling as the same null. (filter, document, YAML
/// output, JSON output), captured from yq v4.53.3. An update that sorts in place (`.l |= sort`)
/// still keeps input order, recorded in `docs/compliance/yq/limitations.md`.
const SORT_ROWS: &[(&str, &str, &str, &str)] = &[
    (
        "sort",
        "- ~\n- null\n- Null\n-\n- NULL\n",
        "-\n- NULL\n- Null\n- null\n- ~\n",
        "[null,null,null,null,null]\n",
    ),
    (
        "sort_by(.)",
        "- ~\n- null\n- Null\n-\n- NULL\n",
        "-\n- NULL\n- Null\n- null\n- ~\n",
        "[null,null,null,null,null]\n",
    ),
    (
        "[.[]] | sort",
        "- ~\n- null\n- Null\n-\n- NULL\n",
        "-\n- NULL\n- Null\n- null\n- ~\n",
        "[null,null,null,null,null]\n",
    ),
    (
        "sort | map(tostring)",
        "- ~\n- null\n- Null\n-\n- NULL\n",
        "- \"\"\n- \"NULL\"\n- \"Null\"\n- \"null\"\n- \"~\"\n",
        "[\"\",\"NULL\",\"Null\",\"null\",\"~\"]\n",
    ),
    (
        "[.[], 1, false, \"a\"] | sort",
        "- ~\n- null\n",
        "- null\n- ~\n- false\n- 1\n- a\n",
        "[null,null,false,1,\"a\"]\n",
    ),
    (
        "sort_by(.k)",
        "- k: ~\n- k: null\n- k: Null\n- k:\n- k: NULL\n",
        "- k:\n- k: NULL\n- k: Null\n- k: null\n- k: ~\n",
        "[{\"k\":null},{\"k\":null},{\"k\":null},{\"k\":null},{\"k\":null}]\n",
    ),
    ("min", "- ~\n- null\n- Null\n", "~\n", "null\n"),
    ("max", "- ~\n- null\n- Null\n", "~\n", "null\n"),
    (
        "unique",
        "- ~\n- null\n- Null\n",
        "- ~\n- null\n- Null\n",
        "[null,null,null]\n",
    ),
    (
        "sort | .[0] == .[2]",
        "- ~\n- null\n- Null\n",
        "true\n",
        "true\n",
    ),
];

#[test]
fn test_two_nulls_sort_by_their_text_2802() -> Result<()> {
    for (filter, doc, yaml, json) in SORT_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (*yaml, 0), "{filter} over {doc:?}");
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I0"])?;
        assert_eq!(
            (out.as_str(), code),
            (*json, 0),
            "{filter} -o=json over {doc:?}"
        );
    }
    Ok(())
}
