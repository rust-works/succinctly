//! #10262: a write after `parent` or `root` climbed back to the document (`.b | parent | .n = 3`)
//! dropped its tags, comments, quotes and flow style, and a metadata write there was refused.
//! Every row of `KEPT` is captured from yq v4.53.3.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const TOP: &str =
    "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 1\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n";
const BLOCK: &str = "---\n# h\nb:\n  # in\n  c: \"x\" # c\n# above n\nn: 0x1F\ns: !!str 12\nl:\n  - 1 # one\n  # two\n  - a: 'z'\n";
const DOCS: &str = "# a\nb: {c: 1} # q\nn: !t 1\ns: 'q'\n---\n# b\nb: {c: 2}\nn: \"1\" # z\ns: w\n";
const TAGGED: &str = "b: {c: !x 1, d: 'q'}\nl: [!x 2] # l\n";

/// `(input, filter, stdout)`: yq exits 0 with this output.
const KEPT: &[(&str, &str, &str)] = &[
    (TOP, ".b | parent | .n = 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 3\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | root | .n = 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 3\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b.c | parent(2) | .n = 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 3\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b.c | parent | parent | .n = 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 3\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".l[0] | parent(2) | .n = 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 3\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".[] | select(. == \"q\") | parent | .n = 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 3\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | select(.n == 1) | .n = 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 3\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | del(.n)", "# top\n\nb: {c: {d: !foo x}} # q\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | .n = 3 | .s = 4", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 3\ns: 4\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | .b.c.d = \"k\"", "# top\n\nb: {c: {d: !foo k}} # q\nn: !bar 1\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | .n += 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 4\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | .n |= . + 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 4\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | .z = (.b | length)", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 1\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n\nz: 1\n"),
    (TOP, ".b | parent | with(.b; .c = 3)", "# top\n\nb: {c: 3} # q\nn: !bar 1\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | .new.x = 3", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 1\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n\nnew:\n  x: 3\n"),
    (TOP, ".b | parent | sort_keys(.)", "# top\n\nb: {c: {d: !foo x}} # q\nl: [1, {a: \"z\"}] # l\n# foot\n\nn: !bar 1\ns: 'q'\n"),
    (TOP, ".b | parent | .s line_comment = \"hi\"", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 1\ns: 'q' # hi\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | root | .s style = \"double\"", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 1\ns: \"q\"\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | .b.c.d tag = \"!!str\"", "# top\n\nb: {c: {d: !!str x}} # q\nn: !bar 1\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (BLOCK, ".b | parent | .n = 3", "---\n# h\nb:\n  # in\n  c: \"x\" # c\n# above n\nn: 3\ns: !!str 12\nl:\n  - 1 # one\n  # two\n  - a: 'z'\n"),
    (BLOCK, ".b.c | root | .l[0] = 7", "---\n# h\nb:\n  # in\n  c: \"x\" # c\n# above n\nn: 0x1F\ns: !!str 12\nl:\n  - 7 # one\n  # two\n  - a: 'z'\n"),
    (BLOCK, ".b | parent | del(.l[0])", "---\n# h\nb:\n  # in\n  c: \"x\" # c\n# above n\nn: 0x1F\ns: !!str 12\nl:\n  # two\n  - a: 'z'\n"),
    (BLOCK, ".b | parent | .n line_comment = \"hi\"", "---\n# h\nb:\n  # in\n  c: \"x\" # c\n# above n\nn: 0x1F # hi\ns: !!str 12\nl:\n  - 1 # one\n  # two\n  - a: 'z'\n"),
    (DOCS, ".b | parent | .n = 3", "# a\nb: {c: 1} # q\nn: !t 3\ns: 'q'\n---\n# b\nb: {c: 2}\nn: 3 # z\ns: w\n"),
    (DOCS, ".b.c | root | del(.s)", "# a\nb: {c: 1} # q\nn: !t 1\n---\n# b\nb: {c: 2}\nn: \"1\" # z\n"),
    (DOCS, ".b | parent | .s line_comment = \"hi\"", "# a\nb: {c: 1} # q\nn: !t 1\ns: 'q' # hi\n---\n# b\nb: {c: 2}\nn: \"1\" # z\ns: w # hi\n"),
    (TOP, ".b | parent | with(.n; . = 3)", "# top\n\nb: {c: {d: !foo x}} # q\nn: !bar 3\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | with(.b.c; .d = 3 | .e = 4)", "# top\n\nb: {c: {d: !foo 3, e: 4}} # q\nn: !bar 1\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | .b |= (.c = 3)", "# top\n\nb: {c: 3} # q\nn: !bar 1\ns: 'q'\nl: [1, {a: \"z\"}] # l\n# foot\n"),
    (TOP, ".b | parent | . = \"x\"", "# top\n\nx\n"),
    (TOP, ".b | root | . = {\"a\": 1}", "# top\n\na: 1\n"),
    (TAGGED, ".b | parent | .l += [\"5\"]", "b: {c: !x 1, d: 'q'}\nl: [!x 2, \"5\"] # l\n"),
    (TAGGED, ".b | parent | .l = [\"5\"]", "b: {c: !x 1, d: 'q'}\nl: [\"5\"] # l\n"),
    (TAGGED, ".b | parent | .b |= {\"c\": \"5\"}", "b: {c: \"5\"}\nl: [!x 2] # l\n"),
    (TAGGED, ".b | parent | del(.b.c)", "b: {d: 'q'}\nl: [!x 2] # l\n"),
];

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (input, filter, want) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_write_after_climbing_to_the_root_keeps_the_document_10262() -> Result<()> {
    check(KEPT)
}

#[test]
fn in_place_every_document_keeps_its_presentation_10262() -> Result<()> {
    let dir = TempDir::new()?;
    let path = dir.path().join("d.yaml");
    for (input, filter, want) in KEPT.iter().filter(|(input, ..)| *input == DOCS) {
        std::fs::write(&path, input)?;
        let (_, stderr, code) = run_yq_files(filter, &[&path], &["-i"])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        assert_eq!(std::fs::read_to_string(&path)?, *want, "{filter}");
    }
    Ok(())
}

/// The values of these were right before, and stay so: two answers that are the document, a document
/// with an alias, a `=` that copies another field (its plain date would be written in the quotes it
/// replaces) and a read after the write. yq keeps the presentation too.
#[test]
fn the_writes_left_on_the_old_route_10262() -> Result<()> {
    check(&[
        (
            "n: !t 1\nl: [1, 2] # l\n",
            ".l[] | parent(2) | .n = 3",
            "n: 3\nl:\n  - 1\n  - 2\nn: 3\nl:\n  - 1\n  - 2\n",
        ),
        (
            "b: {c: &x 1} # q\nn: !t 1\nm: *x\n",
            ".b | parent | .n = 3",
            "b:\n  c: 1\nn: 3\nm: 1\n",
        ),
        (
            "b: {c: !x 1}\nn: 2025-01-01\ns: 'q'\n",
            ".b | parent | .s = .n",
            "b:\n  c: 1\nn: 2025-01-01\ns: 2025-01-01\n",
        ),
        (
            "b: {c: !x 1}\nn: 1\n",
            ".b | parent | .n = 3 | .b",
            "c: 1\n",
        ),
    ])
}

/// Written on the document, each of these would leave `!x` on the new `"5"`, which then reads as the
/// number 5. The value is the one yq writes, without the presentation, as before.
#[test]
fn a_write_that_may_keep_a_stale_tag_stays_on_the_old_route_10262() -> Result<()> {
    check(&[
        (
            TAGGED,
            ".b | parent | .l *= [\"5\"]",
            "b:\n  c: 1\n  d: q\nl:\n  - \"5\"\n",
        ),
        (
            TAGGED,
            ".b | parent | .l |= . * [\"5\"]",
            "b:\n  c: 1\n  d: q\nl:\n  - \"5\"\n",
        ),
        (
            TAGGED,
            ".b | parent | with(.l; . *= [\"5\"])",
            "b:\n  c: 1\n  d: q\nl:\n  - \"5\"\n",
        ),
        (
            TAGGED,
            ".b | parent | with(.l; . |= [\"5\"])",
            "b:\n  c: 1\n  d: q\nl:\n  - \"5\"\n",
        ),
        (
            TAGGED,
            ".b | parent | .b += {\"c\": \"5\"}",
            "b:\n  c: \"5\"\n  d: q\nl:\n  - 2\n",
        ),
        (
            TAGGED,
            ".b | parent | .b |= . + {\"c\": \"5\"}",
            "b:\n  c: \"5\"\n  d: q\nl:\n  - 2\n",
        ),
        (
            TAGGED,
            ".b | parent | with(.b; . += {\"c\": \"5\"})",
            "b:\n  c: \"5\"\n  d: q\nl:\n  - 2\n",
        ),
        (
            TAGGED,
            ".b | parent | .l -= [2] | .l = [\"5\"]",
            "b:\n  c: 1\n  d: q\nl:\n  - \"5\"\n",
        ),
        (
            TAGGED,
            ".b | parent | with(.b; del(.c)) | .b.c = \"5\"",
            "b:\n  d: q\n  c: \"5\"\nl:\n  - 2\n",
        ),
        (
            TAGGED,
            ".b | parent | .l = null | .l[0] = \"5\"",
            "b:\n  c: 1\n  d: q\nl:\n  - \"5\"\n",
        ),
    ])
}

/// A failing write prints what it printed before.
#[test]
fn a_failing_write_reports_its_error_once_10262() -> Result<()> {
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".b | parent | .n = error(\"boom\")", TOP, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert_eq!(stderr.matches("boom").count(), 1, "{stderr}");
    Ok(())
}
