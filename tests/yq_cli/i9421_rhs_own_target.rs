//! #9421: a later branch of `=`'s right side that names the target itself is a no-op in yq,
//! whose right-side candidates are the document's nodes: `.a = (7, .a)` is `.a = 7`. Every row
//! was captured from yq v4.53.3.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin};

const DOC: &str = "a: 1\nb: 5\nm: {k: 1}\nl: [3, 4]\n";

#[test]
fn a_later_branch_naming_the_target_writes_nothing_9421() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".a = (7, .a)", r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (.b, .a)", r#"{"a":5,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (7, .a, 8)", r#"{"a":8,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (.a, 7, .a)", r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (.a, .a)", r#"{"a":1,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (7, .b, .a)", r#"{"a":5,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = ((7, (.a)))", r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (7, .[\"a\"])", r#"{"a":7,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a = (select(false), .a)", r#"{"a":1,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".m = ({\"z\": 1}, .m)", r#"{"a":1,"b":5,"m":{"z":1},"l":[3,4]}"#),
        (".m.k = (7, .m.k)", r#"{"a":1,"b":5,"m":{"k":7},"l":[3,4]}"#),
        (".l[0] = (7, .l[0])", r#"{"a":1,"b":5,"m":{"k":1},"l":[7,4]}"#),
        (".zz = (7, .zz)", r#"{"a":1,"b":5,"m":{"k":1},"l":[3,4],"zz":7}"#),
        (".a | . = (7, .)", "7"),
        (".b as $x | .a = ($x, .a)", r#"{"a":5,"b":5,"m":{"k":1},"l":[3,4]}"#),
        // Not the target's node: these keep their answers.
        (".a = (7, .a + 1)", r#"{"a":2,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a as $x | .a = (7, $x)", r#"{"a":1,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".a as $x | $x = (7, .a)", r#"{"a":1,"b":5,"m":{"k":1},"l":[3,4]}"#),
        (".l[] = (7, .l[])", r#"{"a":1,"b":5,"m":{"k":1},"l":[4,4]}"#),
        (".a += (7, .a)", r#"{"a":2,"b":5,"m":{"k":1},"l":[3,4]}"#),
    ];
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim(), code), (*want, 0), "`{filter}`");
    }
    Ok(())
}

/// The written node keeps what the assignment without the dropped branch keeps.
#[test]
fn a_dropped_branch_leaves_the_presentation_of_the_rest_9421() -> Result<()> {
    let doc = "a: &x \"1\" # c\nb: !!str 5 # d\ne: *x\n";
    for (filter, want) in [
        (".a = (7, .a)", "a: &x 7 # c\nb: !!str 5 # d\ne: *x\n"),
        (".a = (.b, .a)", "a: &x \"5\" # d\nb: !!str 5 # d\ne: *x\n"),
        (".a = (.a, .a)", "a: &x \"1\" # c\nb: !!str 5 # d\ne: *x\n"),
        (
            ".c = 1 | .a = (.b, .a)",
            "a: &x \"5\" # d\nb: !!str 5 # d\ne: *x\nc: 1\n",
        ),
        (
            ".a = (7, .a) | .b = (.a, .b)",
            "a: &x 7 # c\nb: 7 # c\ne: *x\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "`{filter}`");
    }
    Ok(())
}

/// A branch that is a variable holds the target's old value, not its node, so it is written. The
/// passes that place comments read `$x` as `.l`, which must not make it the target's own branch.
#[test]
fn a_variable_copy_of_the_target_is_still_written_9421() -> Result<()> {
    let doc = "a: \"1\" # c\nb: 5 # d\nl: # ll\n  - x # lx\n  - y # ly\nm: [p, q] # mm\n";
    let copied = format!("{doc}c: y # ly\n");
    for filter in [
        ".l as $x | .l = (.a, $x) | .c = .l[1]",
        ". as $d | .l = (.a, $d.l) | .c = .l[1]",
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (copied.as_str(), 0), "`{filter}`");
    }
    // Beside a variable, the branch that does name the target is still dropped.
    let (out, code) = run_yq_stdin(".m as $x | .l = (.a, .l, $x)", doc, &[])?;
    let want = "a: \"1\" # c\nb: 5 # d\nl: [p, q] # mm\nm: [p, q] # mm\n";
    assert_eq!((out.as_str(), code), (want, 0));
    Ok(())
}

/// A wildcard key names several nodes, so its branch stays: the last one's value is written.
#[test]
fn a_wildcard_key_is_not_the_target_9421() -> Result<()> {
    let (out, code) = run_yq_stdin(".a* = (7, .a*)", "ab: 1\nac: 2\nb: 3\n", &[])?;
    assert_eq!((out.as_str(), code), ("ab: 2\nac: 2\nb: 3\n", 0));
    Ok(())
}

/// Each document is its own target; `-n` and `-i` on YAML take the same route.
#[test]
fn every_document_by_document_run_drops_the_branch_9421() -> Result<()> {
    let (out, code) = run_yq_stdin(".a = (7, .a)", "a: 1\n---\na: 2\n", &[])?;
    assert_eq!((out.as_str(), code), ("a: 7\n---\na: 7\n", 0));
    let (out, code) = run_yq_stdin(".a = 1 | .a = (7, .a)", "", &["-n"])?;
    assert_eq!((out.as_str(), code), ("a: 7\n", 0));

    let dir = TempDir::new()?;
    let file = dir.path().join("one.yaml");
    std::fs::write(&file, "a: 1 # c\n")?;
    let (_, stderr, code) = run_yq_files(".a = (7, .a)", &[file.as_path()], &["-i"])?;
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(std::fs::read_to_string(&file)?, "a: 7 # c\n");
    Ok(())
}

/// Under `--eval-all` over two documents another document's `.a` is a different node, and the
/// list's last output is written, as in yq. Over one document yq writes 7: the program is not
/// rewritten on that route, so this row pins succinctly's own answer (`limitations.md`).
#[test]
fn eval_all_keeps_the_branch_9421() -> Result<()> {
    let dir = TempDir::new()?;
    let one = dir.path().join("one.yaml");
    let two = dir.path().join("two.yaml");
    std::fs::write(&one, "a: 1\n")?;
    std::fs::write(&two, "a: 2\n")?;
    for (files, want) in [
        (vec![one.as_path(), two.as_path()], "{\"a\":2}\n{\"a\":2}\n"),
        (vec![one.as_path()], "{\"a\":1}\n"),
    ] {
        let (out, stderr, code) = run_yq_files(".a = (7, .a)", &files, &["ea", "-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (want, 0), "stderr: {stderr}");
    }
    Ok(())
}
