//! #9210: comments over a repeated mapping key in `-o=props` and `-o=xml`.
//!
//! yq sets the comments of every node on its property path, mappings and sequences too, so where a
//! container and a scalar share a path the later one's comments (or lack of them) win. Every expected
//! value is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Each row is `(input, output of `.`)`. A write (`.q = 1`) takes the other comment walker and
/// appends `q = 1` to the same text.
const ROWS: &[(&str, &str)] = &[
    // The container's comment lands on the scalar that shares its path.
    ("a: 1\n# h3\na: [1]\n", "# h3\na = 1\na.0 = 1\n"),
    ("a: 1 # x\na: {p: 2} # z\n", "# z\na = 1\na.p = 2\n"),
    ("a: 1 # x\n# h\na: # k\n  p: 2\n", "# h k\na = 1\na.p = 2\n"),
    ("a: 1 # x\n# h3\na: {}\n", "# h3\na = 1\n"),
    // A container with no comment removes the scalar's.
    ("a: 1 # x\na: [1]\n", "a = 1\na.0 = 1\n"),
    ("a: 1 # x\na:\n  # hb\n  p: 2\n", "a = 1\n\n# hb\na.p = 2\n"),
    // The same for a path two different keys spell, and for a sequence item.
    (
        "a.b: 1 # x\na:\n  # hb\n  b: [1]\n",
        "# hb\na.b = 1\na.b.0 = 1\n",
    ),
    (
        "x: 0\na.0: 1 # x\na:\n# hi\n- {p: 1} # z\n",
        "x = 0\n\n# hi z\na.0 = 1\na.0.p = 1\n",
    ),
];

#[test]
fn a_container_entry_sets_the_comment_of_its_path_9210() -> Result<()> {
    for &(input, expected) in ROWS {
        for (filter, appended) in [(".", ""), (".q = 1", "q = 1\n")] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=props"])?;
            assert_eq!(
                (stdout, stderr.as_str(), code),
                (format!("{expected}{appended}"), "", 0),
                "{filter} over {input:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn xml_keeps_each_entrys_comment_after_a_write_9210() -> Result<()> {
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".a |= .", "a: 1 # l1\na: 2 # l2\n", &["-o=xml"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("<a>1<!-- l1 --></a>\n<a>2<!-- l2 --></a>\n", "", 0)
    );
    Ok(())
}
