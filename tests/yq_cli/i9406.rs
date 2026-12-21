//! #9406: yq's TOML decoder gives the comment at the top of a file to the root mapping and every other
//! comment to a value node, and its properties encoder prints the comments of scalars alone. So the top
//! comment is dropped and the others stand above their property.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    ("# top\na = 1\n", &["-p=toml", "-o=props"], ".", "a = 1\n"),
    ("# top\n\na = 1\n", &["-p=toml", "-o=props"], ".", "a = 1\n"),
    ("# top\n[s]\na = 1\n", &["-p=toml", "-o=props"], ".", "s.a = 1\n"),
    ("# top\n\n[s]\na = 1\n", &["-p=toml", "-o=props"], ".", "s.a = 1\n"),
    ("# t\n\n# u\na = 1\n", &["-p=toml", "-o=props"], ".", "a = 1\n"),
    ("# t1\n# t2\na = 1 # line\n# mid\nb = 2\n# foot\n", &["-p=toml", "-o=props"], ".", "# line\na = 1\n\n# mid\nb = 2\n"),
    ("a = 1\n# mid\n[s]\n# in\nb = 2\n", &["-p=toml", "-o=props"], ".", "a = 1\n\n# in\ns.b = 2\n"),
    ("# top\n[[p]]\na = 1\n# q\n[[p]]\n# r\na = 2 # z\n", &["-p=toml", "-o=props"], ".", "p.0.a = 1\n\n# r z\np.1.a = 2\n"),
    ("# top\na = [1, 2] # l\nb = 3\n", &["-p=toml", "-o=props"], ".", "a.0 = 1\na.1 = 2\nb = 3\n"),
    ("a = [\n  # one\n  1, # x\n  # two\n  2\n] # l\nb = 3 # m\n", &["-p=toml", "-o=props"], ".", "# one\na.0 = 1\n\n# x\na.1 = 2\n\n# m\nb = 3\n"),
    ("# top\na.b = 1\n# n\na.c = 2\n", &["-p=toml", "-o=props"], ".", "a.b = 1\n\n# n\na.c = 2\n"),
    ("# top\n[s]\n# in\na = 1\n[s.t]\n# deep\nb = \"x y\"\n", &["-p=toml", "-o=props"], ".", "# in\ns.a = 1\n\n# deep\ns.t.b = x y\n"),
    ("# top\na = {b = 1, c = [2]} # i\n# k\nd = true\n", &["-p=toml", "-o=props"], ".", "a.b = 1\na.c.0 = 2\n\n# k\nd = true\n"),
    ("# t\na = \"\"\"\nx\ny\n\"\"\"\n# after\n'q r' = 'v' # w\n", &["-p=toml", "-o=props"], ".", "a = x\\ny\\n\n\n# after w\nq\\ r = v\n"),
    ("a = 1\n[s]\nb = 2\n", &["-p=toml", "-o=props"], ".", "a = 1\ns.b = 2\n"),
    ("# top\na = 1\n", &["-p=toml", "-o=props"], ". | head_comment", "top\n"),
    ("# top\na = 1\n", &["-p=toml", "-o=props"], ".zz = 3", "a = 1\nzz = 3\n"),
    ("# top\na = 1\n", &["-p=toml", "-o=props"], ". * {\"c\": 1}", "a = 1\nc = 1\n"),
    ("# top\na = 1\n", &["-p=toml", "-o=props"], ".a = 5", "a = 5\n"),
    ("# top\na = 1\n", &["-p=toml", "-o=props"], "sort_keys(.)", "a = 1\n"),
    ("# top\na = 1\n", &["-p=toml", "-o=props"], "to_props", "a = 1\n\n"),
    ("# top\na = 1\n", &["-p=toml", "-o=props"], ".a | parent", "a = 1\n"),
    ("# top\na = 1\n", &["-p=toml", "-o=props"], "[.]", "0.a = 1\n"),
    ("# t1\n# t2\na = 1 # line\n# mid\nb = 2\n# foot\n", &["-p=toml", "-o=props"], ".zz = 3", "# line\na = 1\n\n# mid\nb = 2\nzz = 3\n"),
    ("# t1\n# t2\na = 1 # line\n# mid\nb = 2\n# foot\n", &["-p=toml", "-o=props"], ".a = 5", "# line\na = 5\n\n# mid\nb = 2\n"),
    ("# t1\n# t2\na = 1 # line\n# mid\nb = 2\n# foot\n", &["-p=toml", "-o=props"], ".. head_comment = \"\"", "# line\na = 1\nb = 2\n"),
    ("# top\na.b = 1\n# n\na.c = 2\n", &["-p=toml", "-o=props"], ".. head_comment = \"\"", "a.b = 1\na.c = 2\n"),
    ("# top\n[s]\na = 1\n", &["-p=toml", "-o=yaml"], "to_props", "s.a = 1\n\n"),
    ("# top\na = 1\n", &["ea", "-p=toml", "-o=props"], ".", "a = 1\n"),
];

#[test]
fn a_toml_files_comments_in_properties_are_yqs_9406() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, args, filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{args:?} {filter} over {doc:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

const A: &str = "# top\na = 1\n# mid\nb = 2\n";
const B: &str = "# t1\n# t2\na = 1 # line\n# mid\nb = 2\n# foot\n";
const C: &str = "[a]\n# h\n[a.b]\nc = 1\n";
const D: &str = "# t1\n# m1\n# m2\nb = 2\n";

/// `(document, filter, what yq prints)` under `-p=toml -o=props`: a filter that reads a comment
/// reads it where yq's decoder put it, not where properties print it.
#[rustfmt::skip]
const READS: &[(&str, &str, &str)] = &[
    (A, "head_comment", "top\n"),
    (A, ".a | key | head_comment", "\n"),
    (A, ".b | key | head_comment", "\n"),
    (A, ".a | line_comment", "\n"),
    (A, ".a.b | key | head_comment", ""),
    (B, "head_comment", "t1\nt2\n"),
    (B, ".a | key | head_comment", "\n"),
    (B, ".b | key | head_comment", "\n"),
    (B, ".a | line_comment", "line\n"),
    (B, ".a.b | key | head_comment", ""),
    (C, "head_comment", "\n"),
    (C, ".a | key | head_comment", "\n"),
    (C, ".b | key | head_comment", "\n"),
    (C, ".b | head_comment", "\n"),
    (C, ".a | line_comment", "\n"),
    (C, ".a.b | key | head_comment", "\n"),
    (D, "head_comment", "t1\nm1\nm2\n"),
    (D, ".a | key | head_comment", "\n"),
    (D, ".b | key | head_comment", "\n"),
    (D, ".b | head_comment", "\n"),
    (D, ".a | line_comment", "\n"),
    (D, ".a.b | key | head_comment", "\n"),
];

#[test]
fn a_comment_read_under_props_is_yqs_9406() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, expected) in READS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, doc, &["-p=toml", "-o=props"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter} over {doc:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A value's head comment read under `-p toml` is empty here, where yq's decoder gives it to the value
/// and answers `mid` (#9494); main answers the same.
#[test]
fn a_toml_values_head_comment_reads_empty_until_9494() -> Result<()> {
    for doc in [A, B] {
        let (stdout, _, code) =
            run_yq_stdin_with_stderr(".b | head_comment", doc, &["-p=toml", "-o=props"])?;
        assert_eq!((stdout.as_str(), code), ("\n", 0), "{doc:?}");
    }
    Ok(())
}
