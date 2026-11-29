//! #8107: in yq a bracket key `~` names the key whose text is `~`, as `"~"` does, and `null` the
//! key whose text is `null`. The parser read `~` as `null`, so `.m[~]` reached a `null:` or
//! `"null":` key that yq never touches, and a write through it overwrote that key's value. Every
//! yq row is a live yq v4.53.3 capture, run over a file and over stdin.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

/// The issue's document: a quoted `"null"` key with a comment, and no `~` key.
const QUOTED_NULL: &str = "m:\n  \"null\": c # c3\n  x: 1\n";
/// A plain `~` key.
const TILDE: &str = "m:\n  ~: v # c\n  x: 1\n";
/// A quoted `"~"` key.
const QUOTED_TILDE: &str = "m:\n  \"~\": v # c\n  x: 1\n";
/// A `~` key beside a `null` key: two keys, by their text.
const BOTH: &str = "m:\n  ~: a\n  null: b\n  x: 1\n";
/// Flow style, a `~` key beside a quoted `"null"` one.
const FLOW: &str = "m: {~: a, \"null\": c, x: 1}\n";

const JSON: &[&str] = &["-o", "json", "-I0"];

/// Every row over a file and over stdin.
fn check(rows: &[(&str, &str, &[&str], &str)]) -> Result<()> {
    for (filter, input, args, want) in rows {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (out, code) = run_yq_file(filter, path, args)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{filter} {args:?} over {input:?}"
        );
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{filter} {args:?} over stdin {input:?}"
        );
    }
    Ok(())
}

/// The issue's table: `.m[~]` does not reach a `"null"` key, and a write through it adds `~:`.
#[test]
fn test_tilde_bracket_leaves_a_null_key_alone_8107() -> Result<()> {
    check(&[
        (".m[~]", QUOTED_NULL, &[], "null\n"),
        (
            ".m[~] = 5",
            QUOTED_NULL,
            &[],
            "m:\n  \"null\": c # c3\n  x: 1\n  ~: 5\n",
        ),
        (
            "(.m[~] | key) = \"q\"",
            QUOTED_NULL,
            &[],
            "m:\n  \"null\": c # c3\n  x: 1\n  q: null\n",
        ),
        ("del(.m[~])", QUOTED_NULL, &[], QUOTED_NULL),
        // A comment inside the bracket is still the key `~`.
        (
            ".m[~ # hi\n] = 5",
            QUOTED_NULL,
            &[],
            "m:\n  \"null\": c # c3\n  x: 1\n  ~: 5\n",
        ),
        (
            ".m[ # hi\n~] = 5",
            QUOTED_NULL,
            &[],
            "m:\n  \"null\": c # c3\n  x: 1\n  ~: 5\n",
        ),
        (
            ".m[~] = 5",
            QUOTED_NULL,
            JSON,
            "{\"m\":{\"null\":\"c\",\"x\":1,\"~\":5}}\n",
        ),
        (
            ".m[~] = 5",
            QUOTED_NULL,
            &["--eval-all"],
            "m:\n  \"null\": c # c3\n  x: 1\n  ~: 5\n",
        ),
        // The controls: `null` and `"null"` still name the `"null"` key.
        (".m[null]", QUOTED_NULL, &[], "c\n"),
        (".m[\"null\"]", QUOTED_NULL, &[], "c\n"),
        (
            ".m[null] = 5",
            QUOTED_NULL,
            &[],
            "m:\n  \"null\": 5 # c3\n  x: 1\n",
        ),
        (
            "(.m[null] | key) = \"q\"",
            TILDE,
            &[],
            "m:\n  ~: v # c\n  x: 1\n  q: null\n",
        ),
    ])
}

/// `.m[~]` reaches a `~:` or `"~":` key for a read, a write, `del`, `key`, `path` and a rename.
#[test]
fn test_tilde_bracket_names_the_tilde_key_8107() -> Result<()> {
    check(&[
        (".m[~]", TILDE, &[], "v\n"),
        (".m[(~)]", TILDE, &[], "v\n"),
        (".m[ ~ ]", TILDE, &[], "v\n"),
        (".m[~ # a comment\n]", TILDE, &[], "v\n"),
        (".m[~]", QUOTED_TILDE, &[], "v\n"),
        (".m[~] = 5", TILDE, &[], "m:\n  ~: 5 # c\n  x: 1\n"),
        (
            ".m[~] |= \"w\"",
            QUOTED_TILDE,
            &[],
            "m:\n  \"~\": w # c\n  x: 1\n",
        ),
        ("del(.m[~])", TILDE, &[], "m:\n  x: 1\n"),
        ("del(.m[~])", TILDE, &["--eval-all"], "m:\n  x: 1\n"),
        (".m[~] | path", TILDE, &[], "- m\n- \"~\"\n"),
        (".m[~] | path", TILDE, JSON, "[\"m\",\"~\"]\n"),
        (".m[~] | key", TILDE, &[], "~\n"),
        (
            "(.m[~] | key) = \"q\"",
            TILDE,
            &[],
            "m:\n  q: v # c\n  x: 1\n",
        ),
        (".m[~]", BOTH, &[], "a\n"),
        (".m[null]", BOTH, &[], "b\n"),
        ("del(.m[~])", BOTH, &[], "m:\n  null: b\n  x: 1\n"),
        ("del(.m[null])", BOTH, &[], "m:\n  ~: a\n  x: 1\n"),
        (".m[~] = 5", FLOW, &[], "m: {~: 5, \"null\": c, x: 1}\n"),
        ("del(.m[~])", FLOW, &[], "m: {\"null\": c, x: 1}\n"),
        (
            ".m[~][~] = 1",
            "m:\n  x: 1\n",
            &[],
            "m:\n  x: 1\n  ~:\n    ~: 1\n",
        ),
        (".m[~] = 5", "m: null\n", &[], "m:\n  ~: 5\n"),
    ])
}

/// A recorded divergence: on a mapping that lacks the key, `key` is the string `"~"` here, where
/// yq answers the bracket's null node (`!!null`, `null` under `-o json`). YAML output agrees.
#[test]
fn test_tilde_bracket_key_on_a_miss_is_a_string_8107() -> Result<()> {
    check(&[
        (".m[~] | key", QUOTED_NULL, &[], "~\n"),
        (".m[~] | key", QUOTED_NULL, JSON, "\"~\"\n"),
        (".m[~] | key | tag", QUOTED_NULL, &[], "!!str\n"),
    ])
}

/// A sequence refuses the key, as yq does (`cannot index array with '~'`).
#[test]
fn test_tilde_bracket_on_a_sequence_errors_8107() -> Result<()> {
    for filter in [".s[~]", ".s[~] = 5", "del(.s[~])"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "s:\n  - a\n", &[])?;
        assert_eq!((out.as_str(), code != 0), ("", true), "{filter}");
        assert!(err.contains("Cannot index array"), "{filter}: {err}");
    }
    Ok(())
}

/// `succinctly jq` has no `~`, and `.m[null]` still errors as jq 1.7.1 does.
#[test]
fn test_jq_null_bracket_unchanged_8107() -> Result<()> {
    let input = "{\"m\":{\"null\":1,\"~\":2}}";
    for filter in [".m[null]", ".m[null] = 5", "del(.m[null])"] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, input, &["-c"])?;
        assert_eq!((out.as_str(), code), ("", 5), "{filter}");
        assert!(
            err.contains("Cannot index object with null"),
            "{filter}: {err}"
        );
    }
    let (out, _, code) = run_jq_stdin_with_stderr(".m[~]", input, &["-c"])?;
    assert_eq!((out.as_str(), code), ("", 3), ".m[~] is a jq compile error");
    Ok(())
}
