//! #10119: `(... | select(. == "a")) = "q"` writes to the mapping keys that are `a` as well as to the
//! values, which renames them; `succinctly yq` wrote the values and dropped the keys. Every row of
//! the first test is a live yq v4.53.3 capture, run over stdin and with `-i`.

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

const ISSUE: &str = "m:\n  a: 1\n  b: x\n";

/// Comments, quoted keys and values, flow and block collections.
const DOC: &str = concat!(
    "# head\n",
    "m:\n",
    "  # above a\n",
    "  a: 1 # one\n",
    "  \"b\": a # bee\n",
    "  c: 'a'\n",
    "  \"a2\": {a: x, d: \"a\"} # flow\n",
    "# mid\n",
    "l:\n",
    "  - a # item\n",
    "  - {a: 2}\n",
    "  - 'a': 3\n",
);

/// Scalars, keys and comments written in the less usual ways.
const ODD: &str = concat!(
    "# head\n",
    "\n",
    "m:\n",
    "  a: 0x10 # one\n",
    "  f: 1.50 # f\n",
    "  e: 1e3\n",
    "  n: ~ # nil\n",
    "  t: 2001-01-02T00:00:00Z # ts\n",
    "  big: 123456789012345678901234567890 # big\n",
    "  c: !t a # tagged\n",
    "  i: .inf\n",
    "  s: |\n",
    "    a\n",
    "    b\n",
    "  g: >-\n",
    "    fold\n",
    "    ed\n",
    "  # before z\n",
    "  z: &anc {k: 'a', \"a\": !!str 5} # anc\n",
    "  # foot z\n",
    "\n",
    "  1: a # int key\n",
    "  true: {a: 1}\n",
    "  ~: a\n",
    "  empty: {}\n",
    "  el: []\n",
    "l:\n",
    "- a # item\n",
    "-\n",
    "  a: 2 # two\n",
    "# tail\n",
);

/// The keys are renamed in place, with their quoting, comments, anchors and tags, under a path and
/// from the root, in several documents and in JSON; `is_key` leaves the values alone.
#[test]
fn test_a_write_through_triple_dot_renames_the_keys_it_selects_10119() -> Result<()> {
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (
            ISSUE,
            r#"(... | select(. == "a")) = "q""#,
            &[],
            "m:\n  q: 1\n  b: x\n",
        ),
        (
            ISSUE,
            r#"(... | select(. == "a")) = "q""#,
            &["-o", "json", "-I0"],
            "{\"m\":{\"q\":1,\"b\":\"x\"}}\n",
        ),
        (
            DOC,
            r#"(... | select(. == "a")) = "q""#,
            &[],
            "# head\nm:\n  # above a\n  q: 1 # one\n  \"b\": q # bee\n  c: 'q'\n  \"a2\": {q: x, d: \"q\"} # flow\n# mid\nl:\n  - q # item\n  - {q: 2}\n  - 'q': 3\n",
        ),
        (
            ISSUE,
            r#"(... | select(. == "a")) |= "q""#,
            &[],
            "m:\n  q: 1\n  b: x\n",
        ),
        (
            DOC,
            r#"(... | select(. == "a")) = "123""#,
            &[],
            "# head\nm:\n  # above a\n  \"123\": 1 # one\n  \"b\": \"123\" # bee\n  c: '123'\n  \"a2\": {\"123\": x, d: \"123\"} # flow\n# mid\nl:\n  - \"123\" # item\n  - {\"123\": 2}\n  - '123': 3\n",
        ),
        (
            DOC,
            r#"(... | select(. == "m")) = "q""#,
            &[],
            "# head\nq:\n  # above a\n  a: 1 # one\n  \"b\": a # bee\n  c: 'a'\n  \"a2\": {a: x, d: \"a\"} # flow\n# mid\nl:\n  - a # item\n  - {a: 2}\n  - 'a': 3\n",
        ),
        (
            DOC,
            r#"(.m | ... | select(. == "a")) = "q""#,
            &[],
            "# head\nm:\n  # above a\n  q: 1 # one\n  \"b\": q # bee\n  c: 'q'\n  \"a2\": {q: x, d: \"q\"} # flow\n# mid\nl:\n  - a # item\n  - {a: 2}\n  - 'a': 3\n",
        ),
        (
            DOC,
            r#"(.m.a2 | ... | select(. == "a")) = "q""#,
            &[],
            "# head\nm:\n  # above a\n  a: 1 # one\n  \"b\": a # bee\n  c: 'a'\n  \"a2\": {q: x, d: \"q\"} # flow\n# mid\nl:\n  - a # item\n  - {a: 2}\n  - 'a': 3\n",
        ),
        (
            DOC,
            r#"(... | select(is_key and . == "a")) = "q""#,
            &[],
            "# head\nm:\n  # above a\n  q: 1 # one\n  \"b\": a # bee\n  c: 'a'\n  \"a2\": {q: x, d: \"a\"} # flow\n# mid\nl:\n  - a # item\n  - {q: 2}\n  - 'q': 3\n",
        ),
        (
            DOC,
            r#"(.m | ... | select(. == "a" and is_key)) |= "q""#,
            &[],
            "# head\nm:\n  # above a\n  q: 1 # one\n  \"b\": a # bee\n  c: 'a'\n  \"a2\": {q: x, d: \"a\"} # flow\n# mid\nl:\n  - a # item\n  - {a: 2}\n  - 'a': 3\n",
        ),
        (
            ODD,
            r#"(... | select(. == "a")) = "q""#,
            &[],
            "# head\n\nm:\n  q: 0x10 # one\n  f: 1.50 # f\n  e: 1e3\n  n: ~ # nil\n  t: 2001-01-02T00:00:00Z # ts\n  big: 123456789012345678901234567890 # big\n  c: !t q # tagged\n  i: .inf\n  s: |\n    a\n    b\n  g: >-\n    fold ed\n  # before z\n  z: &anc {k: 'q', \"q\": !!str 5} # anc\n  # foot z\n\n  1: q # int key\n  true: {q: 1}\n  ~: q\n  empty: {}\n  el: []\nl:\n  - q # item\n  - q: 2 # two\n# tail\n",
        ),
        (
            "a: {a: {a: 1}}\n",
            r#"(... | select(. == "a")) = "q""#,
            &[],
            "q: {q: {q: 1}}\n",
        ),
        (
            "- a: 1\n- a\n- [{a: a}]\n",
            r#"(... | select(. == "a")) = "q""#,
            &[],
            "- q: 1\n- q\n- [{q: q}]\n",
        ),
        (
            "a: 1\n---\nb: 2\n---\n# c\na: a # d\n",
            r#"(... | select(. == "a")) = "q""#,
            &[],
            "q: 1\n---\nb: 2\n---\n# c\nq: q # d\n",
        ),
        (
            "{\"a\": {\"b\": \"a\", \"a\": [1]}}\n",
            r#"(... | select(. == "a")) = "q""#,
            &["-p", "json", "-o", "json", "-I0"],
            "{\"q\":{\"b\":\"q\",\"q\":[1]}}\n",
        ),
    ];
    for (input, filter, args, want) in rows {
        assert_eq!(
            run_yq_stdin(filter, input, args)?,
            ((*want).to_string(), 0),
            "{filter} {args:?} over {input:?}"
        );
        if args.is_empty() {
            let file = NamedTempFile::new()?;
            std::fs::write(file.path(), input)?;
            let path = file.path().to_str().expect("utf-8 temp path");
            assert_eq!(run_yq_file(filter, path, &["-i"])?, (String::new(), 0));
            assert_eq!(
                std::fs::read_to_string(file.path())?,
                *want,
                "-i {filter} over {input:?}"
            );
        }
    }
    Ok(())
}

/// What is not read this way keeps the answer it had, the values written and the keys left: a
/// document with an alias, a mapping that has the new name already or repeats a key, one with a
/// `.nan`, an update that computes the name, and a key that is not a plain name. yq renames the key
/// in each but the last row, where `...` does not visit the key of the node it starts at.
#[test]
fn test_keys_are_left_where_the_rename_is_not_exact_10119() -> Result<()> {
    for (input, filter, want) in [
        (
            "x: &x {a: 1}\nr: *x\nc: a\n",
            r#"(... | select(. == "a")) = "q""#,
            "x: &x {a: 1}\nr: *x\nc: q\n",
        ),
        (
            "a: 1\nq: 2\nc: a\n",
            r#"(... | select(. == "a")) = "q""#,
            "a: 1\nq: 2\nc: q\n",
        ),
        (
            "a: 1\na: 2\nc: a\n",
            r#"(... | select(. == "a")) = "q""#,
            "a: 1\na: 2\nc: q\n",
        ),
        (
            "a: .nan # c\nb: a # d\n",
            r#"(... | select(. == "a")) = "q""#,
            "a: .nan # c\nb: q # d\n",
        ),
        (
            "a: 1 # c\nb: a # d\n",
            r#"(... | select(. == "a")) |= upcase"#,
            "a: 1 # c\nb: A # d\n",
        ),
        (
            "a: 1 # c\nb: a # d\n",
            r#"(... | select(. == "a")) += "z""#,
            "a: 1 # c\nb: az # d\n",
        ),
        (
            "1: x\nb: 1\n",
            r#"(... | select(. == 1)) = "q""#,
            "1: x\nb: q\n",
        ),
        (
            "m:\n  a: 1\n",
            r#"(.m | ... | select(. == "m")) = "q""#,
            "m:\n  a: 1\n",
        ),
    ] {
        assert_eq!(
            run_yq_stdin(filter, input, &[])?,
            (want.to_string(), 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}
