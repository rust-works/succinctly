//! #10274: `-o=base64` and `-o=uri` encoded a plain date and a `!!binary` scalar, which yq refuses.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// (stdin, arguments, filter, the tag yq names).
const REFUSED: &[(&str, &[&str], &str, &str)] = &[
    ("a: 2020-01-01\n", &[], ".a", "!!timestamp"),
    ("2020-01-01\n", &[], ".", "!!timestamp"),
    ("a: !!binary aGk=\n", &[], ".a", "!!binary"),
    ("a: !!timestamp \"2020-01-01\"\n", &[], ".a", "!!timestamp"),
    ("a: &x 2020-01-01\nb: *x\n", &[], ".b", "!!timestamp"),
    ("a: !foo 5\n", &[], ".a", "!foo"),
    ("a: <<\n", &[], ".a", "!!merge"),
    ("a: [2020-01-01]\n", &[], ".a[]", "!!timestamp"),
    (
        "a: 2020-01-01\n",
        &[],
        ".a | select(. != null)",
        "!!timestamp",
    ),
    ("a: 2020-01-01\n", &[], ". as $x | .a", "!!timestamp"),
    ("a\n2020-01-01\n", &["-p=csv"], ".[0].a", "!!timestamp"),
];

/// (stdin, arguments, filter, yq's base64, yq's URI).
const ENCODED: &[(&str, &[&str], &str, &str, &str)] = &[
    (
        "a: \"2020-01-01\"\n",
        &[],
        ".a",
        "MjAyMC0wMS0wMQ==",
        "2020-01-01",
    ),
    (
        "a: '2020-01-01'\n",
        &["ea"],
        ".a",
        "MjAyMC0wMS0wMQ==",
        "2020-01-01",
    ),
    (
        "a: \"2020-01-01\"\n",
        &[],
        ".b = 1 | .a",
        "MjAyMC0wMS0wMQ==",
        "2020-01-01",
    ),
    (
        "a: !!str 2020-01-01\n",
        &[],
        ".a",
        "MjAyMC0wMS0wMQ==",
        "2020-01-01",
    ),
    ("a: !foo x\n", &[], ".a", "eA==", "x"),
    (
        "{\"a\":\"2020-01-01\"}\n",
        &["-p=json"],
        ".a",
        "MjAyMC0wMS0wMQ==",
        "2020-01-01",
    ),
    (
        "{\"a\":\"2020-01-01\"}\n",
        &["ea", "-p=json"],
        ".a",
        "MjAyMC0wMS0wMQ==",
        "2020-01-01",
    ),
    (
        "a = 2020-01-01\n",
        &["-p=props"],
        ".a",
        "MjAyMC0wMS0wMQ==",
        "2020-01-01",
    ),
    (
        "<a>2020-01-01</a>\n",
        &["-p=xml"],
        ".a",
        "MjAyMC0wMS0wMQ==",
        "2020-01-01",
    ),
];

#[test]
fn an_output_encoder_refuses_a_node_that_is_not_a_string_10274() -> Result<()> {
    for (stdin, args, filter, tag) in REFUSED {
        for (format, name) in [("-o=base64", "base64"), ("-o=uri", "URI")] {
            let args = [*args, &[format]].concat();
            let (out, err, code) = run_yq_stdin_with_stderr(filter, stdin, &args)?;
            assert_eq!((code, out.as_str()), (1, ""), "{args:?} {filter}: {err}");
            let want = format!("cannot encode {tag} as {name}, can only operate on strings");
            assert!(err.contains(&want), "{args:?} {filter} {stdin:?}: {err}");
        }
    }
    Ok(())
}

#[test]
fn an_output_encoder_still_encodes_a_string_10274() -> Result<()> {
    for (stdin, args, filter, base64, uri) in ENCODED {
        for (format, want) in [("-o=base64", base64), ("-o=uri", uri)] {
            let args = [*args, &[format]].concat();
            let (out, err, code) = run_yq_stdin_with_stderr(filter, stdin, &args)?;
            assert_eq!(
                (code, out.as_str()),
                (0, *want),
                "{args:?} {filter} {stdin:?}: {err}"
            );
        }
    }
    Ok(())
}
