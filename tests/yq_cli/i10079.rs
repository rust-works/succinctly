//! #10079: an update that filters or sorts a list through a `select(...)` target keeps each item's
//! tag, comment and quoting on that item (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const CFN: &str =
    "Kind: T\nOutputs:\n  - {Name: a, Value: !Ref Bucket}\n  - {Name: b, Value: plain}\n";
const LIST: &str = "# top\nKind: T\nOutputs:\n  # h0\n  - {Name: b, Value: !Ref Bucket} # c0\n  # h1\n  - Name: 'a' # c1\n    Value: plain\n  - {Name: \"c\", Value: !Sub 'x'} # c2\n  - Name: a\n    Value: plain # c3\nTail: 1 # t\n";
const ROOT: &str = "- !T c # c0\n- 'a' # c1\n# h2\n- \"b\"\n- 'a' # c3\n";
const DOCS: &str =
    "k: T\ns: [!A x, x, \"y\", !B z] # s\n---\nk: U\ns: [!A x, x, \"y\", !B z] # s\n";
const NEST: &str = "g:\n  - k: T\n    s:\n      - !A z # c1\n      - \"y\" # c2\n  - k: U\n";
const ALIAS: &str = "k: U\na: &x\n  - b # c0\n  - \"a\" # c1\ns: *x\n";

/// Runs each filter on its document and expects yq's output.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_select_ahead_of_the_path() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (CFN, r#"select(.Kind=="T").Outputs |= map(select(.Name=="b"))"#, "Kind: T\nOutputs:\n  - {Name: b, Value: plain}\n"),
        (LIST, r#"select(.Kind=="T").Outputs |= map(select(.Name!="b"))"#, "# top\nKind: T\nOutputs:\n  # h1\n  - Name: 'a' # c1\n    Value: plain\n  - {Name: \"c\", Value: !Sub 'x'} # c2\n  - Name: a\n    Value: plain # c3\nTail: 1 # t\n"),
        (LIST, r#"select(.Kind=="T").Outputs |= filter(.Value=="x")"#, "# top\nKind: T\nOutputs:\n  - {Name: \"c\", Value: !Sub 'x'} # c2\nTail: 1 # t\n"),
        (LIST, r#"select(.Kind=="T").Outputs |= [.[] | select(.Name!="b")]"#, "# top\nKind: T\nOutputs:\n  # h1\n  - Name: 'a' # c1\n    Value: plain\n  - {Name: \"c\", Value: !Sub 'x'} # c2\n  - Name: a\n    Value: plain # c3\nTail: 1 # t\n"),
        (LIST, r#"select(.Kind=="T").Outputs |= sort_by(.Name)"#, "# top\nKind: T\nOutputs:\n  # h1\n  - Name: 'a' # c1\n    Value: plain\n  - Name: a\n    Value: plain # c3\n  # h0\n  - {Name: b, Value: !Ref Bucket} # c0\n  - {Name: \"c\", Value: !Sub 'x'} # c2\nTail: 1 # t\n"),
        (LIST, r#"select(.Kind=="T").Outputs |= (map(select(.Name!="b")) | sort_by(.Value))"#, "# top\nKind: T\nOutputs:\n  # h1\n  - Name: 'a' # c1\n    Value: plain\n  - Name: a\n    Value: plain # c3\n  - {Name: \"c\", Value: !Sub 'x'} # c2\nTail: 1 # t\n"),
        (DOCS, r#"select(.k=="T").s |= unique"#, "k: T\ns: [!A x, \"y\", !B z] # s\n---\nk: U\ns: [!A x, x, \"y\", !B z] # s\n"),
    ];
    check(rows)
}

#[test]
fn other_spellings_of_the_target() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (LIST, r#"(select(.Kind=="T") | .Outputs) |= map(select(.Name!="b"))"#, "# top\nKind: T\nOutputs:\n  # h1\n  - Name: 'a' # c1\n    Value: plain\n  - {Name: \"c\", Value: !Sub 'x'} # c2\n  - Name: a\n    Value: plain # c3\nTail: 1 # t\n"),
        (LIST, "(.Outputs | select(length > 1)) |= sort_by(.Name)", "# top\nKind: T\nOutputs:\n  # h1\n  - Name: 'a' # c1\n    Value: plain\n  - Name: a\n    Value: plain # c3\n  # h0\n  - {Name: b, Value: !Ref Bucket} # c0\n  - {Name: \"c\", Value: !Sub 'x'} # c2\nTail: 1 # t\n"),
        (ROOT, "select(length > 1) |= sort", "- 'a' # c1\n- 'a' # c3\n# h2\n- \"b\"\n- !T c # c0\n"),
        (ROOT, r#"select(length > 1) |= map(select(. != "b"))"#, "- !T c # c0\n- 'a' # c1\n- 'a' # c3\n"),
        (NEST, r#"(.g[0] | select(.k=="T") | .s) |= sort"#, "g:\n  - k: T\n    s:\n      - \"y\" # c2\n      - !A z # c1\n  - k: U\n"),
    ];
    check(rows)
}

#[test]
fn a_document_the_select_leaves_out_is_unchanged() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (DOCS, r#"select(.k=="T").s |= map(select(. != "y"))"#, "k: T\ns: [!A x, x, !B z] # s\n---\nk: U\ns: [!A x, x, \"y\", !B z] # s\n"),
        (LIST, r#"select(.Kind=="U").Outputs |= sort_by(.Name)"#, "# top\nKind: T\nOutputs:\n  # h0\n  - {Name: b, Value: !Ref Bucket} # c0\n  # h1\n  - Name: 'a' # c1\n    Value: plain\n  - {Name: \"c\", Value: !Sub 'x'} # c2\n  - Name: a\n    Value: plain # c3\nTail: 1 # t\n"),
        (ALIAS, r#"select(.k=="T").s |= sort"#, "k: U\na: &x\n  - b # c0\n  - \"a\" # c1\ns: *x\n"),
    ];
    check(rows)
}
