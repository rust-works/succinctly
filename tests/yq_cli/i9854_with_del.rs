//! #9854: after an earlier write, `with(T; del(.))` where `T` selects by `line` or `column` read each
//! position as `0`: `select(line == 0)` deleted every item and any other condition none, with exit
//! code 0. It is the `del(T)` that yq makes of it.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `items`' items are on lines 2, 4 and 6, and `m`'s members on 9 and 10.
const DOC: &str = "items:\n  - name: a\n    v: 1\n  - name: b\n    v: 2\n  - name: c\n    v: 3\nm:\n  k: one\n  l: two\nd: 5\ne: []\n";
const COMMENTS: &str = "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n    v: 2 # vb\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 5 # d\n";
const TWO_DOCUMENTS: &str = "d: 1\nitems:\n  - 1\n  - 2\n---\nd: 2\nitems:\n  - 3\n  - 4\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((code, out.trim_end()), (0, *want), "{filter}: {err}");
    }
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_with_that_deletes_its_node_selects_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | with(.items[] | select(line == 4); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[] | select(line == 0); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[] | select(line > 2); del(.)) | .items", r#"[{"name":"a","v":1}]"#),
        (".zz = 1 | with(.items[] | select(line > 0); del(.)) | .items", "[]"),
        (r#".zz = 1 | with(.items[] | select(.name == "c" and line > 4); del(.)) | .items"#, r#"[{"name":"a","v":1},{"name":"b","v":2}]"#),
        (".zz = 1 | with(.items[] | select(line > 2) | select(.v == 2); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"c","v":3}]"#),
        (".zz = 1 | (.items[] | select(line == 4)) |= del(.) | .items", r#"[{"name":"a","v":1},{"name":"c","v":3}]"#),
        (r#".items += [{"name": "z"}] | with(.items[] | select(line == 0); del(.)) | .items"#, r#"[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}]"#),
        (".items[0].v = 9 | with(.items[] | select(line != 4); del(.)) | .items", r#"[{"name":"b","v":2}]"#),
        (".items[1].v += 1 | with(.items[] | select(line < 4); del(.)) | .items", r#"[{"name":"b","v":3},{"name":"c","v":3}]"#),
        (".zz = 1 | .d = 6 | with(.items[] | select(line == 4); del(.)) | .items[1]", r#"{"name":"c","v":3}"#),
        ("del(.d) | with(.items[] | select(line == 4); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.m[] | select(line == 10); del(.)) | .m", r#"{"k":"one"}"#),
        (r#".zz = 1 | with(.m[] | select(line == 9 and key == "k"); del(.)) | .m"#, r#"{"l":"two"}"#),
        (".zz = 1 | with(.[] | select(line == 0); del(.))", r#"{"items":[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}],"m":{"k":"one","l":"two"},"d":5,"e":[]}"#),
        (".zz = 1 | with(.[] | select(line > 8); del(.))", r#"{"items":[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}],"zz":1}"#),
    ])
}

/// What a `del` would not create. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_with_still_creates_what_its_target_misses_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | with(.nope[] | select(line == 3); del(.)) | .nope", "[]"),
        (".zz = 1 | with(.m.k2[] | select(line == 3); del(.)) | .m", r#"{"k":"one","l":"two","k2":[]}"#),
        ("del(.items) | with(.items[] | select(line == 0); del(.)) | .items", "[]"),
        (".zz = 1 | with(.e[] | select(line == 0); del(.)) | .e", "[]"),
        ("with(.items[] | select(line == 4); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"c","v":3}]"#),
    ])
}

/// The comments go and stay with their nodes. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn such_a_with_keeps_the_comments_9854() -> Result<()> {
    check(&[], COMMENTS, &[
        (".d = 6 | with(.items[] | select(line == 0); del(.))", "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n    v: 2 # vb\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 6 # d"),
        (".d = 6 | with(.items[] | select(line > 7); del(.))", "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n    v: 2 # vb\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 6 # d"),
        (".d = 6 | with(.items[] | select(line == 6); del(.))", "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 6 # d"),
        (".d = 6 | with(.m[] | select(line > 13); del(.))", "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n    v: 2 # vb\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\nd: 6 # d"),
        (r#".items += [{"name": "z"}] | with(.items[] | select(line == 0); del(.))"#, "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n    v: 2 # vb\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 5 # d"),
        (r#".items[] |= . | with(.items[] | select(.name == "b" and line > -1); del(.))"#, "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 5 # d"),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn such_a_with_runs_on_each_document_9854() -> Result<()> {
    check(&[], TWO_DOCUMENTS, &[
        (".d = 6 | with(.items[] | select(line == 4); del(.))", "d: 6\nitems:\n  - 1\n---\nd: 6\nitems:\n  - 3\n  - 4"),
        (".d = 6 | with(.items[] | select(line == 0); del(.))", "d: 6\nitems:\n  - 1\n  - 2\n---\nd: 6\nitems:\n  - 3\n  - 4"),
    ])
}

/// JSON has no lines in yq. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn such_a_with_over_json_has_no_lines_9854() -> Result<()> {
    check(&["-p=json", "-o=json", "-I=0"], r#"{"d": 1, "items": [1, 2]}"#, &[
        (".d = 6 | with(.items[] | select(line == 0); del(.))", r#"{"d":6,"items":[]}"#),
        (".d = 6 | with(.items[] | select(line == 1); del(.))", r#"{"d":6,"items":[1,2]}"#),
    ])
}
