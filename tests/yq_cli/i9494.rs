//! #9494: over `-p toml`, `head_comment`, `line_comment` and `foot_comment` read the comments
//! yq's TOML decoder attached to value nodes (never to keys, and never as foot comments) under
//! every output format. Every expected output was captured live from yq v4.53.3.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const A: &str = "# top\na = 1\n# mid\nb = 2\n";
const B: &str = "# t1\n# t2\na = 1 # line\n# mid\nb = 2\n# foot\n";
const C: &str = "# top\na = 1\n# mid\nb = 2\nc = 3\n";
const TBL: &str =
    "a = 1\n# before_t\n[t]\n# in_t\nb = 2 # lb\n# before_sub\n[t.sub]\n# in_sub\nc = 3\n";
const ARR_TBL: &str = "# top\n[[arr]]\n# in1\na = 1\n# before2\n[[arr]]\n# in2\na = 2\n";
const ARR: &str =
    "a = [\n  # e0\n  1, # after0\n  # e1\n  2\n] # arr_l\n# before_b\nb = [1, 2] # b_l\n# before_c\nc = 3\n";
const INL: &str =
    "# top\na = {x = 1, y = 2} # il\n# before_e\ne = {} # el\n# before_ea\nea = [] # eal\n# before_b\nb = \"hi\"\n";
const EMPTY_TBL: &str = "# top\n[t]\n# only\n[[p]]\n# only_p\n";
const SPECIAL: &str = "# top\n#\n#nospace\n#  two\n## dbl\n\"1\" = 10\n# before 2\n\"2\" = 20 #nospace_l\n# h_ml\n\"k\\nk\" = 30 # l_ml\n# h_empty\n\"\" = 40\n# m1\n\n# m2\nd = 50\n";
const REOPEN: &str = "x = 1\n# c1\n[a]\np = 1\n# c2\n[a]\nq = 2\n";

#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    // Issue #9494 repros across output formats.
    (A, &["-p=toml", "-o=props"], ".b | head_comment", "mid\n"),
    (A, &["-p=toml", "-o=yaml"], ".b | head_comment", "mid\n"),
    (A, &["-p=toml", "-o=toml"], ".b | head_comment", "mid\n"),
    (A, &["-p=toml", "-o=json"], ".b | head_comment", "\"mid\"\n"),
    (B, &["-p=toml", "-o=props"], ".b | head_comment", "mid\n"),
    (B, &["-p=toml", "-o=yaml"], ".b | head_comment", "mid\n"),
    (B, &["-p=toml", "-o=toml"], ".b | head_comment", "mid\n"),
    (B, &["-p=toml", "-o=json"], ".b | head_comment", "\"mid\"\n"),
    // Keys have no comments; foot_comment is empty; comments do not spill onto following keys.
    (A, &["-p=toml", "-o=props"], ".b | key | head_comment", "\n"),
    (A, &["-p=toml", "-o=toml"], ".b | key | head_comment", "\n"),
    (A, &["-p=toml", "-o=yaml"], ".a | key | head_comment", "\n"),
    (A, &["-p=toml", "-o=yaml"], ".b | key | parent | head_comment", "top\n"),
    (B, &["-p=toml", "-o=yaml"], ". | foot_comment", "\n"),
    (B, &["-p=toml", "-o=yaml"], ".b | foot_comment", "\n"),
    (B, &["-p=toml", "-o=toml"], ".a | line_comment", "line\n"),
    (C, &["-p=toml", "-o=yaml"], ".c | key | head_comment", "\n"),
    (C, &["-p=toml", "-o=yaml"], ".c | head_comment", "\n"),
    // Tables, arrays of tables, arrays, inline tables, empty collections, special keys, reopen.
    (TBL, &["-p=toml", "-o=json", "-I0"], "[.t | head_comment, .t | key | head_comment, .t.b | head_comment, .t.b | line_comment, .t.sub | head_comment, .t.sub.c | head_comment]", "[\"before_t\",\"\",\"in_t\",\"lb\",\"before_sub\",\"in_sub\"]\n"),
    (ARR_TBL, &["-p=toml", "-o=json", "-I0"], "[. | head_comment, .arr | head_comment, .arr[0] | head_comment, .arr[0].a | head_comment, .arr[1] | head_comment, .arr[1].a | head_comment]", "[\"top\",\"\",\"\",\"in1\",\"before2\",\"in2\"]\n"),
    (ARR, &["-p=toml", "-o=json", "-I0"], "[.a | line_comment, .a[0] | head_comment, .a[1] | head_comment, .b | head_comment, .b | line_comment, .b[0] | head_comment, .c | head_comment, .c | line_comment]", "[\"arr_l\",\"e0\",\"after0\",\"before_b\",\"b_l\",\"\",\"before_c\",\"\"]\n"),
    (INL, &["-p=toml", "-o=json", "-I0"], "[.a | line_comment, .e | head_comment, .e | line_comment, .ea | head_comment, .ea | line_comment, .b | head_comment, .b | line_comment]", "[\"il\",\"before_e\",\"el\",\"before_ea\",\"eal\",\"before_b\",\"\"]\n"),
    (EMPTY_TBL, &["-p=toml", "-o=json", "-I0"], "[. | head_comment, .t | head_comment, .t | key | head_comment, .p[0] | head_comment]", "[\"top\",\"only\",\"\",\"only_p\"]\n"),
    (SPECIAL, &["-p=toml", "-o=json", "-I0"], "[. | head_comment, .\"1\" | head_comment, .\"2\" | head_comment, .\"2\" | line_comment, .\"2\" | key | head_comment, .[\"k\\nk\"] | head_comment, .[\"k\\nk\"] | line_comment, .[\"\"] | head_comment, .d | head_comment]", "[\"top\\n#\\n#nospace\\n two\\n## dbl\",\"\",\"before 2\",\"#nospace_l\",\"\",\"h_ml\",\"l_ml\",\"h_empty\",\"m1\\nm2\"]\n"),
    (REOPEN, &["-p=toml", "-o=json", "-I0"], "[.a | head_comment, .a.p | head_comment, .a.q | head_comment]", "[\"c2\",\"\",\"\"]\n"),
    // Recursive/iterator reads, mutations, and comment reads combined with structured output.
    (C, &["-p=toml", "-o=json", "-I0"], "[.. | head_comment]", "[\"top\",\"\",\"mid\",\"\"]\n"),
    (C, &["-p=toml", "-o=json", "-I0"], "[.[] | head_comment]", "[\"\",\"mid\",\"\"]\n"),
    (C, &["-p=toml", "-o=json", "-I0"], "[.[] | key | head_comment]", "[\"\",\"\",\"\"]\n"),
    (B, &["-p=toml", "-o=props"], ".b = 3 | .b | head_comment", "mid\n"),
    (B, &["-p=toml", "-o=yaml"], "del(.a) | .b | head_comment", "mid\n"),
    (B, &["-p=toml", "-o=toml"], "sort_keys(.) | .b | head_comment", "mid\n"),
    (B, &["-p=toml", "-o=yaml"], ".a = 9 | .a | line_comment", "line\n"),
    (B, &["-p=toml", "-o=props"], "select(.b | head_comment == \"mid\")", "# line\na = 1\n\n# mid\nb = 2\n"),
    (B, &["-p=toml", "-o=props"], ".c = (.b | head_comment)", "# line\na = 1\n\n# mid\nb = 2\nc = mid\n"),
    (B, &["-p=toml", "-o=toml"], "select(.b | head_comment == \"mid\")", "# t1\n# t2\na = 1  # line\n# mid\nb = 2\n"),
    (B, &["-p=toml", "-o=toml"], ".c = (.b | head_comment)", "# t1\n# t2\na = 1  # line\n# mid\nb = 2\nc = \"mid\"\n"),
    (B, &["-p=toml", "-o=yaml"], "select(.b | head_comment == \"mid\")", "# t1\n# t2\na: 1 # line\nb: 2\n# mid\n"),
];

#[test]
fn toml_value_comment_reads_match_yq_9494() -> Result<()> {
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

#[test]
fn toml_multi_file_comment_reads_match_yq_9494() -> Result<()> {
    let dir = TempDir::new()?;
    let f1 = dir.path().join("f1.toml");
    let f2 = dir.path().join("f2.toml");
    let f3 = dir.path().join("f3.toml");
    let f4 = dir.path().join("f4.toml");
    std::fs::write(&f1, "# top1\na = 1\n# mid1\nb = 2\n")?;
    std::fs::write(&f2, "# top2\na = 10\n# mid2\nb = 20\n")?;
    // Identical transcoded YAML text under `-o=json`, different collection line comments.
    std::fs::write(&f3, "a = [1] # c1\n")?;
    std::fs::write(&f4, "a = [1]\n")?;
    #[rustfmt::skip]
    let cases = [
        (&["-p=toml", "-o=yaml"][..], ".b | head_comment", [f1.as_path(), f2.as_path()], "mid1\n---\nmid2\n"),
        (&["-p=toml", "-o=props"][..], ".b | head_comment", [f1.as_path(), f2.as_path()], "mid1\nmid2\n"),
        (&["-p=toml", "-o=toml"][..], ".b | head_comment", [f1.as_path(), f2.as_path()], "mid1\nmid2\n"),
        (&["ea", "-p=toml", "-o=yaml"][..], ".b | head_comment", [f1.as_path(), f2.as_path()], "mid1\n---\nmid2\n"),
        (&["-p=toml", "-o=json", "-I0"][..], ".a | line_comment", [f3.as_path(), f4.as_path()], "\"c1\"\n\"\"\n"),
        (&["ea", "-p=toml", "-o=json", "-I0"][..], ".a | line_comment", [f3.as_path(), f4.as_path()], "\"c1\"\n\"\"\n"),
    ];
    for (args, filter, files, expected) in cases {
        let (stdout, stderr, code) = run_yq_files(filter, &files, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{args:?} {filter}: stderr={stderr}"
        );
    }
    Ok(())
}
