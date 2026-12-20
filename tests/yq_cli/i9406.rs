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
