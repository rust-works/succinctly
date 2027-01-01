//! #10198: `keys` quoted a plain date (or `~`, `0b11`) key, which made a `!!timestamp` a `!!str`.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// (input, filter, flags, yq's stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    (
        "2024-01-01: 6\n2001-12-14T01:02:03Z: 1\n2001-12-14 01:02:03: 1\n~: 2\nNULL: 2\n0b11: 3\n",
        "keys",
        &[],
        "- 2024-01-01\n- 2001-12-14T01:02:03Z\n- 2001-12-14 01:02:03\n- ~\n- NULL\n- 0b11\n",
    ),
    ("{2024-01-01: 6, 2001-12-14T01:02:03Z: 1}\n", "keys", &[], "- 2024-01-01\n- 2001-12-14T01:02:03Z\n"),
    ("a:\n  2024-01-01: 6\n", ".a | keys", &[], "- 2024-01-01\n"),
    ("2024-01-01: 6\n", "keys", &["-P"], "- 2024-01-01\n"),
    ("&k 2024-01-01: 6\n! 2024-01-02: 1\n!!str 2024-01-03: 2\n", "keys", &[], "- &k 2024-01-01\n- 2024-01-02\n- !!str 2024-01-03\n"),
    // A written quote style stays.
    ("\"2024-01-01\": 6\n'2024-01-02': 1\n\"~\": 2\n", "keys", &[], "- \"2024-01-01\"\n- '2024-01-02'\n- \"~\"\n"),
    // A JSON key is a string.
    ("{\"2024-01-01\": 6, \"~\": 1}", "keys", &["-p=json", "-o=yaml"], "- \"2024-01-01\"\n- \"~\"\n"),
];

#[test]
fn keys_writes_a_plain_date_key_plain_10198() -> Result<()> {
    for (input, filter, flags, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, input, flags)?;
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "{filter} {flags:?} over {input:?}"
        );
    }
    Ok(())
}
