//! #4569: yq slices only a string as text. An unquoted timestamp, a `!!binary`, an explicit core
//! tag other than `!!str` and an alias are not strings to it, so a slice of one is an empty
//! sequence, where `succinctly yq` cut the scalar's text. The text alone cannot say which (a
//! quoted `"2024-01-01"` is a string), so the answer comes from the cursor's style and tag.
//! Each row is a live yq v4.53.3 capture over the document below, `-o=json -I0`.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "ts: 2024-01-01\n\
dt: 2024-01-01T10:00:00Z\n\
bin: !!binary aGVsbG8=\n\
vbin: !<tag:yaml.org,2002:binary> aGVsbG8=\n\
qts: \"2024-01-01\"\n\
str: !!str 2024-01-01\n\
n: !!int \"5\"\n\
cu: !mytag hello\n\
al: &x hello\n\
al2: *x\n";

/// (filter, expected output): a literal bound and a computed one (`1+0:`, which is not folded) for
/// every key, so both slice routes answer alike.
const ROWS: &[(&str, &str)] = &[
    (".ts[0:2]", "[]"),
    (".ts[1+0:]", "[]"),
    (".dt[0:2]", "[]"),
    (".dt[1+0:]", "[]"),
    (".bin[0:2]", "[]"),
    (".bin[1+0:]", "[]"),
    (".vbin[0:2]", "[]"),
    (".vbin[1+0:]", "[]"),
    (".qts[0:2]", "\"20\""),
    (".qts[1+0:]", "\"024-01-01\""),
    (".str[0:2]", "\"20\""),
    (".str[1+0:]", "\"024-01-01\""),
    (".n[0:2]", "[]"),
    (".n[1+0:]", "[]"),
    (".cu[0:2]", "\"he\""),
    (".cu[1+0:]", "\"ello\""),
    (".al[0:2]", "\"he\""),
    (".al[1+0:]", "\"ello\""),
    (".al2[0:2]", "[]"),
    (".al2[1+0:]", "[]"),
    ("[.ts[0:2], .qts[0:2]]", "[[],\"20\"]"),
    (".ts[0:2] | length", "0"),
    (".ts[1+0:] | length", "0"),
    (".bin[:-1] | length", "0"),
    (".ts[0:2][0]", "null"),
    (".ts[0:2] + .qts[0:2]", "[\"20\"]"),
];

#[test]
fn test_slice_of_a_scalar_yq_does_not_read_as_a_string_is_empty_4569() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!(
            (stdout.trim_end(), code),
            (*expected, 0),
            "{filter} over {DOC:?}"
        );
    }
    Ok(())
}

/// A field after the slice is then an index into an empty sequence, which yq refuses; the same
/// path over a quoted date is a string and answers nothing.
#[test]
fn test_field_after_the_slice_of_a_timestamp_fails_like_yq_4569() -> Result<()> {
    let (stdout, code) = run_yq_stdin(".ts[0:2].x", DOC, &["-o=json", "-I0"])?;
    assert_ne!(code, 0, "a field after an empty sequence is an error");
    assert_eq!(stdout, "");
    let (stdout, code) = run_yq_stdin(".qts[0:2].x", DOC, &["-o=json", "-I0"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    Ok(())
}

/// JSON has no timestamp, binary or alias: every string is one, so a slice cuts its text.
#[test]
fn test_json_string_still_slices_as_text_4569() -> Result<()> {
    let (stdout, code) = run_yq_stdin(
        "[.a[0:2], .a[1+0:]]",
        "{\"a\": \"2024-01-01\"}",
        &["-p=json", "-o=json", "-I0"],
    )?;
    assert_eq!((stdout.trim_end(), code), ("[\"20\",\"024-01-01\"]", 0));
    Ok(())
}

const DEL_DOC: &str = "a: 2024-01-01\n\
b: !!binary aGVsbG8=\n\
n: !!null ''\n\
q: \"2024-01-01\"\n\
l: [2024-01-01, x]\n\
m: {n: 2024-01-01}\n\
base: &base {k: 2024-01-01}\n\
mg: {<<: *base}\n\
al: &x hello\n\
al2: *x\n";

/// `del()` through such a slice and then a field indexes an empty sequence, which yq refuses
/// (live yq v4.53.3 captures). `del()` runs over the owned value, which has the
/// text and no scalar kind, so the cursor is asked before it.
#[test]
fn test_del_through_a_slice_of_a_non_string_scalar_fails_like_yq_4569() -> Result<()> {
    // yq says `cannot index array with 'x'`; this build keeps jq's wording (limitations.md).
    let field = r#"Cannot index array with string "x""#;
    let index = "index [-1] out of range, array size is 0";
    let rows = [
        ("del(.a[0:2].x)", field),
        ("del(.b[0:2].x)", field),
        ("del(.n[0:2].x)", field),
        ("del(.a[0:2][1:].x)", field),
        ("del(.a[1:][0:1].x)", field),
        ("del(.a[0:2].x[0:1])", field),
        ("del(.a | .[0:2] | .x)", field),
        ("del(.l[0][0:2].x)", field),
        ("del(.l[][0:2].x)", field),
        ("del(.m.n[0:2].x)", field),
        ("del(.m[][0:2].x)", field),
        ("del(.mg.k[0:2].x)", field),
        ("del(.al2[0:2].x)", field),
        (".a | del(.[0:2].x)", field),
        (".l[] | del(.[0:2].x)", field),
        (".m | del(.n[0:2].x)", field),
        ("del(.a[0:2].x) | .q", field),
        ("del(.a[0:2][-1])", index),
        ("del(.a[0:2][5][-1])", index),
    ];
    for (filter, message) in rows {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, DEL_DOC, &["-o=json", "-I0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains(message), "{filter}: {stderr}");
    }
    Ok(())
}

/// The same paths where yq deletes nothing: a string (quoted, or an anchored plain word), a
/// missing key, and a tail that cannot fail on an empty sequence.
#[test]
fn test_del_through_a_slice_that_cannot_fail_is_a_no_op_4569() -> Result<()> {
    let doc = "a: 2024-01-01\nq: \"2024-01-01\"\nl: [2024-01-01, x]\nal: &x hello\n";
    let unchanged = r#"{"a":"2024-01-01","q":"2024-01-01","l":["2024-01-01","x"],"al":"hello"}"#;
    for filter in [
        "del(.q[0:2].x)",
        "del(.al[0:2].x)",
        "del(.l[1][0:2].x)",
        "del(.zz[0:2].x)",
        "del(.a[0:2][0])",
        "del(.a[0:2].x?)",
        "del(.a[0:2][].x)",
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I0"])?;
        assert_eq!((stdout.trim_end(), code), (unchanged, 0), "{filter}");
    }
    Ok(())
}

/// A string is left alone when the filter assigned it, whatever it spells, when it is JSON
/// input, and when `--eval-all` reads a quoted date.
#[test]
fn test_del_through_a_slice_of_another_string_is_a_no_op_4569() -> Result<()> {
    let quoted = "a: \"2024-01-01\"\n";
    let runs: [(&str, &str, &[&str]); 3] = [
        (
            ".a = \"2024-01-01\" | del(.a[0:2].x)",
            "a: 2024-01-01\n",
            &["-o=json", "-I0"],
        ),
        (
            "del(.a[0:2].x)",
            "{\"a\": \"2024-01-01\"}",
            &["-p=json", "-o=json", "-I0"],
        ),
        ("del(.a[0:2].x)", quoted, &["ea", "-o=json", "-I0"]),
    ];
    for (filter, doc, args) in runs {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (stdout.trim_end(), code),
            ("{\"a\":\"2024-01-01\"}", 0),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

/// `--eval-all` reads each document back from a JSON copy, which has lost the quotes, so a
/// quoted date there is not taken for a timestamp (live yq v4.53.3 captures).
#[test]
fn test_del_through_a_slice_of_a_quoted_date_under_eval_all_is_a_no_op_4569() -> Result<()> {
    let doc = "a: \"2024-01-01\"\nl: [\"2024-01-01\"]\nm: {n: \"2024-01-01\"}\n";
    let rows = [
        (".a | del(.[0:2].x)", "\"2024-01-01\""),
        (".l | map(del(.[0:2].x))", "[\"2024-01-01\"]"),
        (".l[] | del(.[0:2].x)", "\"2024-01-01\""),
        (
            "select(true) | .m | del(.n[0:2].x)",
            "{\"n\":\"2024-01-01\"}",
        ),
    ];
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["ea", "-o=json", "-I0"])?;
        assert_eq!((stdout.trim_end(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
