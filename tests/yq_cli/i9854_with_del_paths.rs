//! #9854: after an earlier write, `with(T; del(.))` where `T` selects by `line` and has a field after
//! the `select`, an index or a comma read each position as `0`: with `select(line == 0)` it deleted
//! from every item, with exit code 0. It is the `del(T)` that yq makes of it.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `items`' items are on lines 2, 4 and 6, and `m`'s members on 9 and 10.
const DOC: &str = "items:\n  - name: a\n    v: 1\n  - name: b\n    v: 2\n  - name: c\n    v: 3\nm:\n  k: one\n  l: two\nd: 5\ne: []\n";
const SEQUENCE: &str = "- n: 1\n  v: 2\n- n: 3\n  v: 4\n- n: 5\n";
const COMMENTS: &str = "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n    v: 2 # vb\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 5 # d\n";
const TWO_DOCUMENTS: &str =
    "d: 1\nitems:\n  - n: 1\n    v: 1\n---\nd: 2\nitems:\n  - v: 3\n  - n: 4\n    v: 4\n";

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
fn a_with_deletes_a_field_of_what_it_selects_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | with(.items[] | select(line == 0) | .v; del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[] | select(line == 4) | .v; del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b"},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[] | select(line > 2) | .name; del(.)) | .items", r#"[{"name":"a","v":1},{"v":2},{"v":3}]"#),
        (".zz = 1 | with(.items[] | select(line == 4) | .none; del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[] | .v | select(line == 5); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b"},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[] | .v | select(line == 0); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}]"#),
        (".zz = 1 | (.items[] | select(line == 0) | .v) |= del(.) | .items", r#"[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}]"#),
        (".items[0].v = 9 | with(.items[] | select(line == 4) | .v; del(.)) | .items", r#"[{"name":"a","v":9},{"name":"b"},{"name":"c","v":3}]"#),
        ("del(.items[0].v) | with(.items[] | select(line == 4) | .name; del(.)) | .items", r#"[{"name":"a"},{"v":2},{"name":"c","v":3}]"#),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_with_deletes_an_item_or_member_selected_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | with(.items[0] | select(line == 0); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[1] | select(line == 4); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[1] | select(line == 0) | .v; del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[1] | select(line == 4) | .v; del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b"},{"name":"c","v":3}]"#),
        (".zz = 1 | with(.items[2].v | select(line == 7); del(.)) | .items", r#"[{"name":"a","v":1},{"name":"b","v":2},{"name":"c"}]"#),
        (".zz = 1 | with(.m | select(line == 0) | .k; del(.)) | .m", r#"{"k":"one","l":"two"}"#),
        (".zz = 1 | with(.m | select(line == 9) | .k; del(.)) | .m", r#"{"l":"two"}"#),
        (".zz = 1 | with(.m.k | select(line == 0); del(.)) | .m", r#"{"k":"one","l":"two"}"#),
        (".items[1] = 9 | with(.items[0] | select(line == 0); del(.)) | .items", r#"[{"name":"a","v":1},9,{"name":"c","v":3}]"#),
        (".items[1].v = 9 | with(.items[0] | select(line == 2); del(.)) | .items", r#"[{"name":"b","v":9},{"name":"c","v":3}]"#),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_with_over_several_paths_selects_by_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | with((.items[], .m[]) | select(line == 0); del(.))", r#"{"items":[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}],"m":{"k":"one","l":"two"},"d":5,"e":[],"zz":1}"#),
        (".zz = 1 | with((.items[], .m[]) | select(line > 5); del(.))", r#"{"items":[{"name":"a","v":1},{"name":"b","v":2}],"m":{},"d":5,"e":[],"zz":1}"#),
        (".zz = 1 | with((.d, .m.k) | select(line == 9); del(.))", r#"{"items":[{"name":"a","v":1},{"name":"b","v":2},{"name":"c","v":3}],"m":{"l":"two"},"d":5,"e":[],"zz":1}"#),
        (".zz = 1 | with((.items[0], .items[2]) | select(line > 1); del(.))", r#"{"items":[{"name":"b","v":2}],"m":{"k":"one","l":"two"},"d":5,"e":[],"zz":1}"#),
        (".zz = 1 | with(((.items[] | select(line == 4) | .v), .d); del(.))", r#"{"items":[{"name":"a","v":1},{"name":"b"},{"name":"c","v":3}],"m":{"k":"one","l":"two"},"e":[],"zz":1}"#),
        (".zz = 1 | with((.items[].v, .items[].name) | select(line == 4); del(.))", r#"{"items":[{"name":"a","v":1},{"v":2},{"name":"c","v":3}],"m":{"k":"one","l":"two"},"d":5,"e":[],"zz":1}"#),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn such_a_with_deletes_from_a_top_level_sequence_9854() -> Result<()> {
    check(JSON, SEQUENCE, &[
        (".[0].v = 9 | with(.[] | select(line == 0) | .n; del(.))", r#"[{"n":1,"v":9},{"n":3,"v":4},{"n":5}]"#),
        (".[0].v = 9 | with(.[] | select(line == 3) | .n; del(.))", r#"[{"n":1,"v":9},{"v":4},{"n":5}]"#),
        (".[0].v = 9 | with(.[1] | select(line == 0); del(.))", r#"[{"n":1,"v":9},{"n":3,"v":4},{"n":5}]"#),
    ])
}

/// What a `del` would not create. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn such_a_with_still_creates_what_it_misses_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".zz = 1 | with(.items[] | .q | select(line == 99); del(.)) | .items", r#"[{"name":"a","v":1,"q":null},{"name":"b","v":2,"q":null},{"name":"c","v":3,"q":null}]"#),
    ])
}

/// The comments go and stay with their nodes. Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn such_a_with_over_a_field_keeps_the_comments_9854() -> Result<()> {
    check(&[], COMMENTS, &[
        (".d = 6 | with(.items[] | select(line == 0) | .v; del(.))", "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n    v: 2 # vb\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 6 # d"),
        (".d = 6 | with(.items[] | select(line == 6) | .v; del(.))", "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 6 # d"),
        (".d = 6 | with(.items[1] | select(line == 6); del(.))", "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 6 # d"),
        (".d = 6 | with(.items[1] | select(line == 0) | .name; del(.))", "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n    v: 2 # vb\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 6 # d"),
        (".d = 6 | with((.items[], .m[]) | select(line > 12); del(.))", "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: b # nb\n    v: 2 # vb\n  # three\n  - name: c # nc\n    v: 3\nm: {}\nd: 6 # d"),
        ("del(.items[0].v) | with(.items[] | select(line == 6) | .name; del(.))", "# h\nitems:\n  # one\n  - name: a # na\n  # two\n  - v: 2 # vb\n  # three\n  - name: c # nc\n    v: 3\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 5 # d"),
        (r#".items[1].name = "z" | with(.items[] | select(line > 6) | .v; del(.))"#, "# h\nitems:\n  # one\n  - name: a # na\n    v: 1 # va\n  # two\n  - name: z # nb\n    v: 2 # vb\n  # three\n  - name: c # nc\nm:\n  # mk\n  k: one # ck\n  # ml\n  l: two # cl\nd: 5 # d"),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn such_a_with_over_a_field_runs_on_each_document_9854() -> Result<()> {
    check(&[], TWO_DOCUMENTS, &[
        (".d = 6 | with(.items[] | select(line == 0) | .v; del(.))", "d: 6\nitems:\n  - n: 1\n    v: 1\n---\nd: 6\nitems:\n  - v: 3\n  - n: 4\n    v: 4"),
        (".d = 6 | with(.items[0] | select(line == 3) | .v; del(.))", "d: 6\nitems:\n  - n: 1\n---\nd: 6\nitems:\n  - v: 3\n  - n: 4\n    v: 4"),
    ])
}
