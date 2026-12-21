//! #9448: yq reads a computed index key from every node ahead of the index and uses the first
//! node's keys, so an error a later node's key raises is the traversal's. Only the first node's
//! was read here. Every expected result was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// The key `.k` fails on `z`, a list, and on no node ahead of it.
const DOC: &str = "t: {a: {k: p}}\nz: [{k: p}]\n";

/// Filters yq fails: the later node's error, whatever follows the index or writes through it.
const RAISES: &[&str] = &[
    ".[] | .[.k]",
    "(.t, .z) | .[.k]",
    "(.zz, .t, .z) | .[.k]",
    "[.[] | .[.k]]",
    ".[] | .[.k]?",
    ".[] | .[.k | tostring]",
    ".[] | .[.k // \"a\"]",
    ".[] | .x[.k]",
    ".[] | .x.y[.k]",
    "(.[] | .[.k]) = 9",
    ".[] | .[.k] |= 9",
    ".[] | .[.k] += 1",
    "del(.[] | .[.k])",
];

/// (input, filter, field the error names): yq reads the target from every node before it reads the
/// key, so a later node's target error comes ahead of the first node's key error.
#[rustfmt::skip]
const TARGET_FIRST: &[(&str, &str, &str)] = &[
    ("t: {k: [1], a: {p: 1}}\nz: [x]\n", "(.t, .z) | .a[.k.j]", "a"),
    ("t: {k: [1], a: {p: 1}}\nz: {a: [x]}\n", ".[] | .a.b[.k.j]", "b"),
];

const NESTED: &str = "l: [{a: [10, 20], x: [{p: 1, j: p}]}, {a: [30, 40], x: [{p: 0, j: p}]}]\n";
const NESTED_LIST: &str =
    "- l: [{a: [10, 20], x: [{p: 1, j: p}]}, {a: [30, 40], x: [{p: 0, j: p}]}]\n\
                           - l: [{a: [50, 60], x: [{p: 0, j: p}]}]\n";

/// (input, filter, stdout) where no node's key raises: the first node's keys are used, as before.
#[rustfmt::skip]
const ANSWERS: &[(&str, &str, &str)] = &[
    // A key holding a computed key after its own fan-out is read from the first node alone.
    (NESTED, ".l[] | .a[.x[] | .[.j]]", "20\n40\n"),
    (NESTED_LIST, ".[] | .l[] | .a[.x[] | .[.j]]", "20\n40\n60\n"),
    // `?` inside the key drops the later node's error.
    (DOC, ".[] | .[.k?]", "{\"k\":\"p\"}\n{\"k\":\"p\"}\n"),
    // `map` reads its key from each node, so no key reads over the list.
    (DOC, ".[] | map(.[.k])", "[null]\n[null]\n"),
    // A scalar's `.k` is nothing rather than an error.
    ("a: {k: p, p: 1}\nb: 5\nc: {k: q, q: 2}\n", ".[] | .[.k]", "1\nnull\n"),
];

#[test]
fn a_computed_key_raises_the_error_of_a_later_node_9448() -> Result<()> {
    for filter in RAISES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(
            stderr.contains("annot index array with"),
            "{filter}: {stderr}"
        );
    }
    for (input, filter, field) in TARGET_FIRST {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        let named = format!("with string \"{field}\"");
        assert!(stderr.contains(&named), "{filter}: {stderr}");
    }
    for (input, filter, expected) in ANSWERS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
