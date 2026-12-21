//! #8181: yq's `-e` reads the node it prints: a node is a match unless its tag is `!!null` or it is a
//! `!!bool` whose text is `false` (yq v4.53.3 `printNode`). So `False`, `FALSE`, `!!bool no`, a
//! custom-tagged `false` or `~`, and an alias node are matches, which succinctly read as no match,
//! and an empty XML element or a `~` handed to `-o=props` are no match, which it read as one. The
//! rule applies to a program that only navigates; elsewhere a node can only lose a match. Every
//! expected exit status, stdout and file was captured from yq v4.53.3 unless a test says otherwise.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const NO_MATCH: &str = "Error: no matches found\n";

/// A command line after `yq`.
type Args = &'static [&'static str];
/// Files by name, with their text.
type Files = &'static [(&'static str, &'static str)];

struct Run {
    dir: TempDir,
    stdout: String,
    stderr: String,
    code: Option<i32>,
}

impl Run {
    fn read(&self, name: &str) -> Result<String> {
        Ok(std::fs::read_to_string(self.dir.path().join(name))?)
    }
}

/// Writes `files` into a directory of their own and runs `succinctly yq ARGS` there.
fn run(args: &[&str], files: &[(&str, &str)]) -> Result<Run> {
    let dir = TempDir::new()?;
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .current_dir(dir.path())
        .output()?;
    Ok(Run {
        dir,
        stdout: String::from_utf8(output.stdout)?,
        stderr: String::from_utf8(output.stderr)?,
        code: output.status.code(),
    })
}

fn expected_stderr(code: i32) -> &'static str {
    if code == 0 {
        ""
    } else {
        NO_MATCH
    }
}

/// `-e` over every spelling of a null or a false, a tag, an alias, `.[]`, a document, an `-o` encoder and
/// `-p xml`: exit status, stdout and stderr as yq's.
#[test]
fn match_rule_reads_the_printed_node_8181() -> Result<()> {
    let rows: &[(Args, Files, i32, &str)] = &[
        // Off the node's route the value says it, with its own text (#2802).
        (
            &["-e", ".a, false", "f.yaml"],
            &[("f.yaml", "a: False\n")],
            0,
            "False\nfalse\n",
        ),
        (
            &["-e", "[.a] | .[0]", "f.yaml"],
            &[("f.yaml", "a: False\n")],
            0,
            "False\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: False\n")],
            0,
            "False\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: FALSE\n")],
            0,
            "FALSE\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !!bool no\n")],
            0,
            "no\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !!bool False\n")],
            0,
            "False\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !!bool false\n")],
            1,
            "false\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !!bool \"false\"\n")],
            1,
            "false\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !foo false\n")],
            0,
            "false\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !foo ~\n")],
            0,
            "~\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !foo null\n")],
            0,
            "null\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !!bool\n")],
            0,
            "\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !!null\n")],
            1,
            "\n",
        ),
        (&["-e", ".a", "f.yaml"], &[("f.yaml", "a: \n")], 1, "\n"),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !!null foo\n")],
            1,
            "foo\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !<tag:yaml.org,2002:bool> false\n")],
            1,
            "false\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !<tag:yaml.org,2002:null> x\n")],
            1,
            "x\n",
        ),
        (&["-e", ".a", "f.yaml"], &[("f.yaml", "a: ~\n")], 1, "~\n"),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: Null\n")],
            1,
            "Null\n",
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: false\n")],
            1,
            "false\n",
        ),
        (&["-e", ".a", "f.yaml"], &[("f.yaml", "a: x\n")], 0, "x\n"),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "a: !!str false\n")],
            0,
            "false\n",
        ),
        (
            &["-e", "-o", "json", ".a", "f.yaml"],
            &[("f.yaml", "x: &f false\na: *f\n")],
            1,
            "false\n",
        ),
        (
            &["-e", "-o", "props", ".a", "f.yaml"],
            &[("f.yaml", "x: &f false\na: *f\n")],
            1,
            "false\n",
        ),
        (
            &["-e", "-o", "json", ".a", "f.yaml"],
            &[("f.yaml", "x: &f null\na: *f\n")],
            1,
            "null\n",
        ),
        (
            &["-e", "-o", "props", ".a", "f.yaml"],
            &[("f.yaml", "x: &f null\na: *f\n")],
            1,
            "null\n",
        ),
        (
            &["-e", "-o", "json", ".a", "f.yaml"],
            &[("f.yaml", "x: &f False\na: *f\n")],
            0,
            "false\n",
        ),
        (
            &["-e", "-o", "props", ".a", "f.yaml"],
            &[("f.yaml", "x: &f False\na: *f\n")],
            0,
            "False\n",
        ),
        (
            &["-e", ".[]", "f.yaml"],
            &[("f.yaml", "[False, false]\n")],
            0,
            "False\nfalse\n",
        ),
        (
            &["-e", "-o", "json", ".[]", "f.yaml"],
            &[("f.yaml", "[False, false]\n")],
            0,
            "false\nfalse\n",
        ),
        (
            &["-e", ".[]", "f.yaml"],
            &[("f.yaml", "[false, ~]\n")],
            1,
            "false\n~\n",
        ),
        (
            &["-e", "-o", "json", ".[]", "f.yaml"],
            &[("f.yaml", "[false, ~]\n")],
            1,
            "false\nnull\n",
        ),
        (
            &["-e", ".[]", "f.yaml"],
            &[("f.yaml", "[!foo ~]\n")],
            0,
            "~\n",
        ),
        (
            &["-e", "-o", "json", ".[]", "f.yaml"],
            &[("f.yaml", "[!foo ~]\n")],
            0,
            "null\n",
        ),
        (
            &["-e", ".", "f.yaml"],
            &[("f.yaml", "--- False\n")],
            0,
            "---\nFalse\n",
        ),
        (
            &["-e", "-o", "json", ".", "f.yaml"],
            &[("f.yaml", "--- False\n")],
            0,
            "false\n",
        ),
        (
            &["-e", ".", "f.yaml"],
            &[("f.yaml", "--- !foo ~\n")],
            0,
            "---\n~\n",
        ),
        (
            &["-e", "-o", "json", ".", "f.yaml"],
            &[("f.yaml", "--- !foo ~\n")],
            0,
            "null\n",
        ),
        (
            &["-e", ".", "f.yaml"],
            &[("f.yaml", "--- false\n")],
            1,
            "---\nfalse\n",
        ),
        (
            &["-e", "-o", "json", ".", "f.yaml"],
            &[("f.yaml", "--- false\n")],
            1,
            "false\n",
        ),
        (
            &["-e", ".", "f.yaml"],
            &[("f.yaml", "False\n---\nfalse\n")],
            0,
            "False\n---\nfalse\n",
        ),
        (
            &["-e", "-o", "json", ".", "f.yaml"],
            &[("f.yaml", "False\n---\nfalse\n")],
            0,
            "false\nfalse\n",
        ),
        (
            &["ea", "-e", ".", "f.yaml"],
            &[("f.yaml", "False\n---\nfalse\n")],
            0,
            "False\n---\nfalse\n",
        ),
        (
            &["-e", "-o", "json", ".a", "f.yaml"],
            &[("f.yaml", "a: False\n")],
            0,
            "false\n",
        ),
        (
            &["-e", "-o", "props", ".a", "f.yaml"],
            &[("f.yaml", "a: ~\n")],
            1,
            "~\n",
        ),
        (
            &["-e", "-o", "props", ".a", "f.yaml"],
            &[("f.yaml", "a: False\n")],
            0,
            "False\n",
        ),
        (
            &["-e", "-o", "shell", ".a", "f.yaml"],
            &[("f.yaml", "a: Null\n")],
            1,
            "value=Null\n",
        ),
        (
            &["-e", "-o", "props", ".[] | select(. == null)", "f.yaml"],
            &[("f.yaml", "a: ~\n")],
            1,
            "~\n",
        ),
        (
            &["-e", "-o", "shell", ".a, false", "f.yaml"],
            &[("f.yaml", "a: NULL\n")],
            1,
            "value=NULL\nvalue=false\n",
        ),
        (
            &["-e", "-o", "props", ".a, false", "f.yaml"],
            &[("f.yaml", "a: False\n")],
            0,
            "False\nfalse\n",
        ),
        (
            &["-e", "-o", "props", "\"x\"", "f.yaml"],
            &[("f.yaml", "a: 1\n")],
            0,
            "x\n",
        ),
        (
            &["-e", "-p", "xml", "-o", "xml", ".a", "f.xml"],
            &[("f.xml", "<a/>\n")],
            1,
            "",
        ),
        (
            &["-e", "-o", "xml", ".r.a", "f.xml"],
            &[("f.xml", "<r><a></a></r>\n")],
            1,
            "",
        ),
        (
            &["-e", "select(.a == 1) | .a", "f.yaml"],
            &[("f.yaml", "a: 1\n")],
            0,
            "1\n",
        ),
    ];
    for (args, files, code, stdout) in rows {
        let run = run(args, files)?;
        assert_eq!(run.code, Some(*code), "{args:?} {files:?}: {}", run.stderr);
        assert_eq!(run.stdout, *stdout, "{args:?} {files:?}");
        assert_eq!(run.stderr, expected_stderr(*code), "{args:?} {files:?}");
    }
    Ok(())
}

/// #8181 routes the rows above do not take: one that prints a value with its presentation tree
/// (`-P`, `--unwrapScalar=false`, `ea`), with no tag, a custom tag and an unknown `!!` tag, and an
/// encoder over a node with an unknown `!!` tag. As yq.
#[test]
fn match_rule_on_the_tree_routes_8181() -> Result<()> {
    let rows: &[(Args, Files, i32, &str)] = &[
        (
            &["-e", "-P", ".a", "f.yaml"],
            &[("f.yaml", "a: 1\n")],
            0,
            "1\n",
        ),
        (
            &["ea", "-e", ".a", "f.yaml"],
            &[("f.yaml", "a: 1\n")],
            0,
            "1\n",
        ),
        (
            &["-e", "--unwrapScalar=false", ".a", "f.yaml"],
            &[("f.yaml", "a: !foo false\n")],
            0,
            "!foo false\n",
        ),
        (
            &["-e", "--unwrapScalar=false", ".a", "f.yaml"],
            &[("f.yaml", "a: !!foo false\n")],
            0,
            "!!foo false\n",
        ),
        (
            &["-e", "-o", "props", ".a", "f.yaml"],
            &[("f.yaml", "a: !!foo false\n")],
            0,
            "false\n",
        ),
    ];
    for (args, files, code, stdout) in rows {
        let run = run(args, files)?;
        assert_eq!(run.code, Some(*code), "{args:?} {files:?}: {}", run.stderr);
        assert_eq!(run.stdout, *stdout, "{args:?} {files:?}");
        assert_eq!(run.stderr, expected_stderr(*code), "{args:?} {files:?}");
    }
    // A `!!null` node is no match on the tree route too; yq prints its text (`x`), this `null`.
    let null_run = run(
        &["-e", "--unwrapScalar=false", ".a", "f.yaml"],
        &[("f.yaml", "a: !!null x\n")],
    )?;
    assert_eq!(
        (null_run.code, null_run.stderr.as_str()),
        (Some(1), NO_MATCH)
    );
    // A quoted scalar with an invalid escape handed to an encoder: an error and exit 1, as yq (whose
    // wording differs: it refuses the file as it reads it), and never a match.
    let escape_run = run(
        &["-e", "-o", "props", ".a", "f.yaml"],
        &[("f.yaml", "a: \"x\\qy\"\n")],
    )?;
    assert_eq!(escape_run.code, Some(1), "{}", escape_run.stderr);
    assert_eq!(escape_run.stdout, "");
    assert!(
        !escape_run.stderr.is_empty() && escape_run.stderr != NO_MATCH,
        "{}",
        escape_run.stderr
    );
    Ok(())
}

/// The exit status yq gives where the text printed differs for another reason: an alias prints as its
/// target here and as `*name` in yq, and `--eval-all` drops a document's `---`.
#[test]
fn match_rule_exit_status_where_the_text_differs_8181() -> Result<()> {
    let rows: &[(Args, Files, i32)] = &[
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "x: &f false\na: *f\n")],
            0,
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "x: &f null\na: *f\n")],
            0,
        ),
        (
            &["-e", ".a", "f.yaml"],
            &[("f.yaml", "x: &f False\na: *f\n")],
            0,
        ),
        (
            &["ea", "-e", ".", "f.yaml"],
            &[("f.yaml", "--- False\n")],
            0,
        ),
        (
            &["ea", "-e", ".", "f.yaml"],
            &[("f.yaml", "--- false\n")],
            1,
        ),
    ];
    for (args, files, code) in rows {
        let run = run(args, files)?;
        assert_eq!(run.code, Some(*code), "{args:?} {files:?}: {}", run.stderr);
        assert_eq!(run.stderr, expected_stderr(*code), "{args:?} {files:?}");
    }
    Ok(())
}

/// `-i -e` writes the file when the node it would print is a match and leaves it when not, as yq does.
#[test]
fn in_place_writes_by_the_printed_node_8181() -> Result<()> {
    let rows: &[(Args, Files, i32, Files)] = &[
        (
            &["-e", "-i", ".a", "f.yaml"],
            &[("f.yaml", "a: False\nb: 1\n")],
            0,
            &[("f.yaml", "False\n")],
        ),
        (
            &["-e", "-i", ".a", "f.yaml"],
            &[("f.yaml", "a: !foo ~\nb: 1\n")],
            0,
            &[("f.yaml", "~\n")],
        ),
        (
            &["-e", "-i", ".a", "f.yaml"],
            &[("f.yaml", "a: !!bool no\nb: 1\n")],
            0,
            &[("f.yaml", "no\n")],
        ),
        (
            &["-e", "-i", ".a", "f.yaml"],
            &[("f.yaml", "a: ~\nb: 1\n")],
            1,
            &[("f.yaml", "a: ~\nb: 1\n")],
        ),
        (
            &["-e", "-i", ".a", "f.yaml"],
            &[("f.yaml", "a: false\nb: 1\n")],
            1,
            &[("f.yaml", "a: false\nb: 1\n")],
        ),
        // Over several files the value says it, with its own text (#2802).
        (
            &["ea", "-e", "-i", ".a", "f.yaml", "g.yaml"],
            &[("f.yaml", "a: FALSE\n"), ("g.yaml", "a: false\n")],
            0,
            &[("f.yaml", "FALSE\n---\nfalse\n"), ("g.yaml", "a: false\n")],
        ),
        (
            &["-e", "-i", "-o", "props", ".a", "f.yaml"],
            &[("f.yaml", "a: ~\n")],
            1,
            &[("f.yaml", "a: ~\n")],
        ),
        (
            &["-e", "-i", "-p", "xml", "-o", "xml", ".a", "f.xml"],
            &[("f.xml", "<a/>\n")],
            1,
            &[("f.xml", "<a/>\n")],
        ),
    ];
    for (args, files, code, after) in rows {
        let run = run(args, files)?;
        assert_eq!(run.code, Some(*code), "{args:?} {files:?}: {}", run.stderr);
        assert_eq!(run.stdout, "", "{args:?} {files:?}");
        assert_eq!(run.stderr, expected_stderr(*code), "{args:?} {files:?}");
        for (name, text) in *after {
            assert_eq!(run.read(name)?, *text, "{args:?} {files:?} {name}");
        }
    }
    Ok(())
}

/// Not yq's answer (recorded in `docs/compliance/yq/limitations.md`): these keep the value's
/// truthiness, so they report no match where yq finds one and leave every file yq writes. A program
/// that does more than navigate; `-i` with an output other than YAML or on an alias; and
/// `--eval-all` over a custom-tagged document. yq exits 0 for each.
#[test]
fn rule_stays_off_where_it_could_write_text_yq_does_not_8181() -> Result<()> {
    let rows: &[(Args, Files, &str)] = &[
        (
            &["ea", "-e", ".", "f.yaml"],
            &[("f.yaml", "--- !foo ~\n")],
            "~\n",
        ),
        (
            &["-e", "-i", "-o", "json", ".a", "f.yaml"],
            &[("f.yaml", "a: False\n")],
            "",
        ),
        (
            &["-e", "-i", ".a", "f.yaml"],
            &[("f.yaml", "x: &f False\na: *f\n")],
            "",
        ),
        (
            &["-e", "-i", ".a", "f.yaml"],
            &[("f.yaml", "x: &f false\na: *f\n")],
            "",
        ),
    ];
    for (args, files, stdout) in rows {
        let run = run(args, files)?;
        assert_eq!(run.code, Some(1), "{args:?} {files:?}: {}", run.stderr);
        assert_eq!(run.stdout, *stdout, "{args:?} {files:?}");
        assert_eq!(run.stderr, NO_MATCH, "{args:?} {files:?}");
        for (name, text) in *files {
            assert_eq!(run.read(name)?, *text, "{args:?} {files:?} {name}");
        }
    }
    Ok(())
}

/// `succinctly jq -e` shares the streamers this changed and keeps jq's rule: the last result decides,
/// by its value.
#[test]
fn jq_exit_status_is_unchanged_8181() -> Result<()> {
    for (input, filter, code) in [
        (r#"{"a": false}"#, ".a", 1),
        (r#"{"a": null}"#, ".a", 1),
        (r#"{"a": "False"}"#, ".a", 0),
        ("[false, 1]", ".[]", 0),
        ("[1, false]", ".[]", 1),
    ] {
        let dir = TempDir::new()?;
        std::fs::write(dir.path().join("in.json"), input)?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["jq", "-e", filter, "in.json"])
            .current_dir(dir.path())
            .output()?;
        assert_eq!(output.status.code(), Some(code), "{input} {filter}");
    }
    Ok(())
}

/// Behaviour changes against main recorded in docs/compliance/yq/limitations.md, not yq's answer.
/// `-o lua` over a custom-tagged `~`: yq refuses with `lua encoder NYI -- !foo` and exits 1; this
/// prints `return nil;` and, since the node is a match, exits 0 (main exited 1 with no match).
#[test]
fn lua_over_a_custom_tag_is_a_match_here_where_yq_refuses_8181() -> Result<()> {
    let run = run(
        &["-e", "-o", "lua", ".a", "f.yaml"],
        &[("f.yaml", "a: !foo ~\n")],
    )?;
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_eq!(run.stdout, "return nil;\n");
    assert_eq!(run.stderr, "");
    Ok(())
}

/// `parent` after a document's head comment answers a null node here, so `-i -e -o xml '.a | parent'`
/// reports no match and leaves the file, where yq reads the document, exits 0 and writes it (main
/// counted the null as a match through the encoder).
#[test]
fn parent_after_a_document_comment_is_no_match_here_8181() -> Result<()> {
    const DOC: &str = "--- # c\na: !!null ''\n";
    let run = run(
        &["-e", "-i", "-o", "xml", ".a | parent", "f.yaml"],
        &[("f.yaml", DOC)],
    )?;
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_eq!(run.stderr, NO_MATCH);
    assert_eq!(run.read("f.yaml")?, DOC);
    Ok(())
}
