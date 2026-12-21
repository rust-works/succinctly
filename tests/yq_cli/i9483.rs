//! #9483: chained node reads of an `ireduce` loop variable (`$z | parent | key`,
//! `[$z | parent | path]`, `$z | .y | parent | key`, `$z | key | path`) answer from the node even
//! when nothing after the fold reads its result's position, and a sequence element's `key | path`
//! spells its final component as a string (`["l","1"]`).
//! Every expected output was captured live from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "l: [1, 2]\nm: {a: 3, b: 4}\nn: {x: {y: 5}, z: {y: 6}}\ns: hi\ne: []\n";
const DOC_META: &str =
    "# doc head\nl: [1, 2] # l line\nm:\n  # a head\n  a: &anc 3 # a line\n  b: *anc\n";

#[rustfmt::skip]
const CHAINED_READS: &[(&str, &str)] = &[
    // Issue #9483 repros
    (".l | (.[] as $z ireduce (0; $z | parent | key))", "\"l\"\n"),
    ("(.m[] as $z ireduce (0; $z | parent | key))", "\"m\"\n"),
    (".l | (.[] as $z ireduce (0; [$z | parent | path]))", "[[\"l\"]]\n"),
    (".l | (.[] as $z ireduce (0; $z | key)) | [., path]", "[1,[\"l\",\"1\"]]\n"),

    // Parent chains and navigation before/after parent
    (".l | (.[] as $z ireduce (0; $z | parent | path))", "[\"l\"]\n"),
    (".l | (.[] as $z ireduce (0; $z | parent | parent | key))", ""),
    (".l | (.[] as $z ireduce (0; $z | parent | parent | path))", "[]\n"),
    (".l | (.[] as $z ireduce (0; $z | parent(1) | key))", "\"l\"\n"),
    (".n.x | (.[] as $z ireduce (0; $z | parent(2) | key))", "\"n\"\n"),
    (".n.x | (.[] as $z ireduce (0; $z | parent | parent | key))", "\"n\"\n"),
    (".n.x | (.[] as $z ireduce (0; $z | parent | parent | path))", "[\"n\"]\n"),
    (".n | (.[] as $z ireduce (0; $z | .y | key))", "\"y\"\n"),
    (".n | (.[] as $z ireduce (0; $z | .y | path))", "[\"n\",\"z\",\"y\"]\n"),
    (".n | (.[] as $z ireduce (0; $z | .y | parent | key))", "\"z\"\n"),
    (".n | (.[] as $z ireduce (0; $z | .y | parent | path))", "[\"n\",\"z\"]\n"),
    (".n | (.[] as $z ireduce (0; $z | .y | parent | parent | key))", "\"n\"\n"),
    (".n | (.[] as $z ireduce (0; $z.y | parent | key))", "\"z\"\n"),
    (".n | (.[] as $z ireduce (0; $z.y | path))", "[\"n\",\"z\",\"y\"]\n"),
    (".n | (.[] as $z ireduce (0; $z | parent | .x | .y | path))", "[\"n\",\"x\",\"y\"]\n"),
    (".n | (.[] as $z ireduce (0; $z | parent | .x.y | path))", "[\"n\",\"x\",\"y\"]\n"),
    (".l | (.[] as $z ireduce (0; $z | parent | .[0] | path))", "[\"l\",0]\n"),
    (".l | (.[] as $z ireduce (0; $z | parent | .[0] | key))", "0\n"),

    // Parenthesized chains and multiple reads in one pipe
    (".l | (.[] as $z ireduce (0; ($z | parent) | key))", "\"l\"\n"),
    (".l | (.[] as $z ireduce (0; ($z | parent) | path))", "[\"l\"]\n"),
    (".l | (.[] as $z ireduce (0; (($z) | parent) | key))", "\"l\"\n"),
    (".l | (.[] as $z ireduce (0; ($z | parent) | ($z | key)))", "1\n"),
    (".l | (.[] as $z ireduce (0; $z | parent | [key, path]))", "[\"l\",[\"l\"]]\n"),
    (".l | (.[] as $z ireduce (0; $z | parent | {\"k\": key, \"p\": path}))", "{\"k\":\"l\",\"p\":[\"l\"]}\n"),
    (".l | (.[] as $z ireduce (0; $z | [parent | key]))", "[\"l\"]\n"),

    // Key chained reads and sequence key path formatting
    (".l | (.[] as $z ireduce (0; $z | key | path))", "[\"l\",\"1\"]\n"),
    (".l | (.[] as $z ireduce (0; $z | key | key))", ""),
    (".l | (.[] as $z ireduce (0; $z | key | parent))", "[1,2]\n"),
    (".l | (.[] as $z ireduce (0; $z | key | is_key))", "true\n"),
    (".m | (.[] as $z ireduce (0; $z | key | path))", "[\"m\",\"b\"]\n"),
    (".m | (.[] as $z ireduce (0; $z | key | is_key))", "true\n"),
    (".m | (.[] as $z ireduce (0; $z | key)) | [., path, is_key]", "[\"b\",[\"m\",\"b\"],true]\n"),
    (".l | (.[] as $z ireduce (0; $z | key)) | [., path, is_key]", "[1,[\"l\",\"1\"],true]\n"),
    (".l | (.[] as $z ireduce (0; ($z | key))) | [., path]", "[1,[\"l\",\"1\"]]\n"),
    (".l[1] | key | [., path, is_key]", "[1,[\"l\",\"1\"],true]\n"),
    (".l[1] | key | tostring | [., path, is_key]", "[\"1\",[\"l\",1],false]\n"),

    // Accumulator updates, containers, operands, and filters
    (".m | (.[] as $z ireduce ([]; . + [($z | parent | key), ($z | key), $z]))", "[\"m\",\"a\",3,\"m\",\"b\",4]\n"),
    (".n | (.[] as $z ireduce ({}; .[$z | key] = ($z | .y | path)))", "{\"x\":[\"n\",\"x\",\"y\"],\"z\":[\"n\",\"z\",\"y\"]}\n"),
    (".n | (.[] as $z ireduce ({}; .[$z | key] = ($z | parent | key)))", "{\"x\":\"n\",\"z\":\"n\"}\n"),
    (".l | (.[] as $z ireduce (0; . + ($z | parent | line)))", "2\n"),
    ("(.l[] as $z ireduce ({}; .p = ($z | parent | key)))", "{\"p\":\"l\"}\n"),
    ("[.l[] as $z ireduce (0; $z | parent | key)]", "[\"l\"]\n"),
    ("{\"k\": (.l[] as $z ireduce (0; $z | parent | key))}", "{\"k\":\"l\"}\n"),
    ("(.l[] as $z ireduce (0; $z | parent | key)) + \"!\"", "\"l!\"\n"),
    ("(.l[] as $z ireduce (0; $z | parent | key)), (.m[] as $z ireduce (0; $z | parent | key))", "\"l\"\n\"m\"\n"),
    (".m | (.[] as $z ireduce (0; ($z | parent | key) + \":\" + ($z | key)))", "\"m:b\"\n"),
    (".m | (.[] as $z ireduce (0; $z | select(key == \"a\") | parent | key))", ""),
    (".m | (.[] as $z ireduce ([]; . + [($z | select(key == \"a\") | parent | key)]))", "[\"m\"]\n"),
    (".l | (.[] as $z ireduce (0; ($z | select(key == 1) | parent | key) // .))", "\"l\"\n"),
    (".l | (.[] as $z ireduce (0; . as $acc | $z | parent | key))", "\"l\"\n"),
    (".l | (.[] as $z ireduce (0; $z | tostring | parent | key))", "\"l\"\n"),
    (".l | (.[] as $z ireduce (0; $z | . + 0 | parent | key))", "\"l\"\n"),

    // Fold with trailing position read and unplaced INIT (`fold_placed` anchor propagation)
    (".l | (.[] as $z ireduce (0; [$z | parent | path])) | [., path]", "[[[\"l\"]],[]]\n"),
    ("(.l[] as $z ireduce ({}; .n = ($z | key))) | [path, .n]", "[[],1]\n"),
    ("(.l[] as $z ireduce ({}; .n = ($z | parent | key))) | [path, .n]", "[[],\"l\"]\n"),
    (".l | (.[] as $z ireduce (0; $z | parent | key)) | [., path, is_key]", "[\"l\",[\"l\"],true]\n"),
    (".l | (.[] as $z ireduce (0; ($z | parent) | key)) | [., path]", "[\"l\",[\"l\"]]\n"),

    // Nested ireduce: outer fold preserves an already-rewritten inner ireduce's read tuple
    (".n | (.[] as $a ireduce (0; $a[] as $b ireduce ([]; . + [$b, ($b | key)])))", "[6,\"y\"]\n"),
    (".n | (.[] as $a ireduce (0; $a[] as $b ireduce (0; $b | key)))", "\"y\"\n"),
    (".n | (.[] as $a ireduce (0; $a[] as $b ireduce (0; $a | parent | key)))", "\"n\"\n"),

    // Dead `; V` ireduce block does not hoist writes into SRC
    (".l | (.[] as $z ireduce (0; ($z | parent | .a = 9 | key); 1))", ""),

    // Empty and absent sources
    (".zz[] as $z ireduce (0; $z | parent | key)", "0\n"),
    (".l | (select(false) as $z ireduce (0; $z | parent | key))", "0\n"),
    ("(.l as $z ireduce (0; [$z | parent | key]))", "[]\n"),
    ("(.m.zz as $z ireduce (0; $z | parent | key))", "\"m\"\n"),
    ("(.m.zz as $z ireduce (0; $z | parent | path))", "[\"m\"]\n"),
];

#[rustfmt::skip]
const META_READS: &[(&str, &str)] = &[
    (".l | (.[] as $z ireduce (0; $z | parent | line))", "1\n"),
    (".l | (.[] as $z ireduce (0; $z | parent | line_comment))", "\"l line\"\n"),
    (".m | (.[] as $z ireduce (0; $z | parent | .a | anchor))", "\"anc\"\n"),
    (".m | (.[] as $z ireduce (0; $z | parent | .a | line_comment))", "\"a line\"\n"),
];

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn ireduce_chained_node_reads_match_yq_9483() -> Result<()> {
    check(DOC, CHAINED_READS)
}

#[test]
fn ireduce_chained_metadata_reads_match_yq_9483() -> Result<()> {
    check(DOC_META, META_READS)
}

#[test]
fn ireduce_write_in_update_does_not_outrank_init_error_9483() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".l | (.[] as $z ireduce (error(\"init_boom\"); $z | parent | .a = 9 | key))",
        DOC,
        &["-o=json", "-I=0"],
    )?;
    assert_ne!(code, 0);
    assert_eq!(stdout, "");
    assert!(stderr.contains("init_boom"), "{stderr}");
    Ok(())
}

#[test]
fn ireduce_chained_node_reads_under_eval_all_9483() -> Result<()> {
    let mut f1 = NamedTempFile::new()?;
    let mut f2 = NamedTempFile::new()?;
    writeln!(f1, "l: [1, 2]")?;
    writeln!(f2, "m: [3, 4]")?;
    let paths = [f1.path(), f2.path()];
    for (filter, expected) in [
        (
            ".[][] as $z ireduce ([]; . + [$z | parent | key, $z | file_index])",
            "[\"l\",0,\"l\",0,\"m\",1,\"m\",1]\n",
        ),
        (
            ". as $z ireduce ([]; . + [$z | .[] | key])",
            "[\"l\",\"m\"]\n",
        ),
        (
            ". as $z ireduce ([]; . + [$z | .[] | parent | file_index])",
            "[0,1]\n",
        ),
        (
            ".[][] as $z ireduce ([]; . + [$z | parent | key]) | [., path]",
            "[[\"l\",\"l\",\"m\",\"m\"],[]]\n",
        ),
        (
            ".[][] as $z ireduce ({}; .k = ($z | parent | key)) | [., path]",
            "[{\"k\":\"m\"},[]]\n",
        ),
    ] {
        let (stdout, stderr, code) =
            run_yq_files(filter, &paths, &["--eval-all", "-o", "json", "-I0"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(stdout, expected, "{filter}");
    }
    Ok(())
}
