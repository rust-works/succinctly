//! #9293: a metadata write to a comma of targets wrote nothing when one of them was a built value
//! (`(.n, {"a": 1}.a) style="double"`): `path` refuses a built value, which left the whole target
//! unresolved. yq writes the document's own nodes and drops the write to the built one. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const INPUT: &str = "n: a\nm: ~\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("(.n, {\"a\": 1}.a) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("({\"a\": 1}.a, .n) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("(.n, {\"a\": 1}.a) tag=\"!x\"", "n: !x a\nm: ~\n"),
    ("(.n, {\"a\": 1}.a) line_comment=\"c\"", "n: a # c\nm: ~\n"),
    ("(.n, {\"a\": 1}.a) head_comment=\"c\"", "n: a\n# c\nm: ~\n"),
    ("(.n, {\"a\": 1}.a) anchor=\"q\"", "n: &q a\nm: ~\n"),
    ("(.n, {\"a\": 1}.a) style |= \"double\"", "n: \"a\"\nm: ~\n"),
    ("(.n, [1][0]) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("(.n, {\"a\": [1]}.a[]) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("(.n, {\"a\": 1}.zz) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("(.n, {\"a\": .n}.a) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("(.n, \"x\") style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("(.n | key, {\"a\": 1}.a) line_comment=\"c\"", "n: a # c\nm: ~\n"),
    ("(.n, .m, {\"a\": 1}.a) style=\"double\"", "n: \"a\"\nm: \"~\"\n"),
    ("(.zz, {\"a\": 1}.a) style=\"double\"", "n: a\nm: ~\nzz: \"null\"\n"),
    ("(.n, to_entries[0].value) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("({\"a\": 1}.a, {\"b\": 2}.b) style=\"double\"", "n: a\nm: ~\n"),
    ("({\"a\": 1}.a) style=\"double\"", "n: a\nm: ~\n"),
];

/// (filter, the error both report).
#[rustfmt::skip]
const ERRORS: &[(&str, &str)] = &[
    ("(.n, {\"a\": 1}.a) style=\"bogus\"", "unknown style bogus"),
    ("({\"a\": 1}.a, {\"b\": 2}.b) style=\"bogus\"", "unknown style bogus"),
    ("({\"a\": 1}.a) style=5", "unknown style 5"),
    ("(.n, error(\"boom\")) style=\"double\"", "boom"),
];

#[test]
fn a_built_target_beside_a_node_leaves_the_node_written_9293() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    for (filter, message) in ERRORS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains(message), "{filter}: {stderr}");
    }
    Ok(())
}
