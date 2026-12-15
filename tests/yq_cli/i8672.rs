//! #8672: yq unions reading path/position context (or following path-emitting/computed stages)
//! behind fan-out navigations, absent heads, and slices evaluate branch-major over the full
//! context list, matching `yq v4.53.3` (`-o=json -I=0`), while `jq` mode stays element-major.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "a: [1, 2, 3]\nb: {x: 1, y: 2}\nc: [10, 20, 30]\n";
const DOC_ML: &str = "\
a:
  - 1
  - 2
  - 3
b:
  x: 1
  y: 2
c:
  - 10
  - 20
  - 30
";
const DOC_NESTED: &str = "\
d:
  p:
    x: 1
    y: 2
  q:
    z: 3
rows:
  - x: 1
    y: 2
  - x: 3
    y: 4
";
const DOC_ALIAS: &str = "\
base: &anc
  x: \"hi\"
  y: 'lo'
items:
  - *anc
  - x: 2
";
const DOC_EA_1: &str = "\
a:
  - 1
  - 2
  - 3
b:
  x: 1
  y: 2
";
const DOC_EA_2: &str = "\
a:
  - 4
  - 5
  - 6
b:
  x: 3
  y: 4
";
const DOC_EA_STREAM: &str = "\
a:
  - 1
  - 2
  - 3
b:
  x: 1
  y: 2
---
a:
  - 4
  - 5
  - 6
b:
  x: 3
  y: 4
";
const DOC_AB_STREAM: &str = "\
a:
  - 1
  - 2
b:
  - 10
  - 20
---
a:
  - 3
  - 4
b:
  - 30
  - 40
";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

fn check_ea_stdin(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, doc, &["--eval-all", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "ea stdin {filter}"
        );
    }
    Ok(())
}

fn check_ea_files(docs: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let mut files = Vec::with_capacity(docs.len());
    for doc in docs {
        let mut f = NamedTempFile::new()?;
        write!(f, "{doc}")?;
        files.push(f);
    }
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    let args = &["--eval-all", "-o=json", "-I=0"];
    for (filter, want) in rows {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "ea files {filter}"
        );
    }
    Ok(())
}

#[test]
fn path_reading_union_behind_fanout_nav_is_branch_major_8672() -> Result<()> {
    check(
        DOC,
        &[
            // Issue #8672 repros.
            (".b | [.[] | (key, .)]", "[\"x\",\"y\",1,2]\n"),
            (
                ".c | [.[] | (path, key)]",
                "[[\"c\",0],[\"c\",1],[\"c\",2],0,1,2]\n",
            ),
            ("[.b | (.x, .y) | (key, .)]", "[\"x\",\"y\",1,2]\n"),
            (".a | [.[1:][] | (key, .)]", "[0,1,2,3]\n"),
            // Controls.
            ("[.b[] | (key, .)]", "[\"x\",\"y\",1,2]\n"),
            (".b | map(key, .)", "[\"x\",\"y\",1,2]\n"),
            (".b | [.[] | (key, 1)]", "[\"x\",\"y\",1,1]\n"),
            // Top-level stream equivalents.
            (".b | .[] | (key, .)", "\"x\"\n\"y\"\n1\n2\n"),
            (
                ".c | .[] | (path, key)",
                "[\"c\",0]\n[\"c\",1]\n[\"c\",2]\n0\n1\n2\n",
            ),
            (".b | (.x, .y) | (key, .)", "\"x\"\n\"y\"\n1\n2\n"),
            (".a | .[1:][] | (key, .)", "0\n1\n2\n3\n"),
            // parent, parent(n), is_key, slices, absent heads, recursive descent.
            (
                ".b | [.[] | (key, parent)]",
                "[\"x\",\"y\",{\"x\":1,\"y\":2},{\"x\":1,\"y\":2}]\n",
            ),
            (
                ".b | [.[] | (parent, key)]",
                "[{\"x\":1,\"y\":2},{\"x\":1,\"y\":2},\"x\",\"y\"]\n",
            ),
            (".b | [.[] | (parent | key, .)]", "[\"b\",\"b\",1,2]\n"),
            (
                ".b | [.[] | (key, parent(1) | key)]",
                "[\"x\",\"y\",\"b\",\"b\"]\n",
            ),
            (".b | [.[] | (key, is_key)]", "[\"x\",\"y\",false,false]\n"),
            (".a | [.[1:3][] | (key, .)]", "[0,1,2,3]\n"),
            (
                ".a | [.[1:3][] | (path, key)]",
                "[[\"a\",0],[\"a\",1],0,1]\n",
            ),
            (".a | [.[1:3][] | (key, parent)]", "[0,1,[2,3],[2,3]]\n"),
            (
                "[.b | (.x, .missing) | (key, .)]",
                "[\"x\",\"missing\",1,null]\n",
            ),
            (
                "[.b | (.x, .missing) | (path, key)]",
                "[[\"b\",\"x\"],[\"b\",\"missing\"],\"x\",\"missing\"]\n",
            ),
            (
                ".b | [(.x, .missing) | (key, .)]",
                "[\"x\",\"missing\",1,null]\n",
            ),
            (
                ".b | [(.x, .missing) | (path, key)]",
                "[[\"b\",\"x\"],[\"b\",\"missing\"],\"x\",\"missing\"]\n",
            ),
            (
                ".missing | [(.x, .y) | (key, .)]",
                "[\"x\",\"y\",null,null]\n",
            ),
            (
                ".missing | [(.x, .y) | (path, key)]",
                "[[\"missing\",\"x\"],[\"missing\",\"y\"],\"x\",\"y\"]\n",
            ),
            (".missing | [.[] | (key, .)]", "[]\n"),
            (
                ".b | [.. | (key, .)]",
                "[\"b\",\"x\",\"y\",{\"x\":1,\"y\":2},1,2]\n",
            ),
            (
                ".b | [.. | (path, key)]",
                "[[\"b\"],[\"b\",\"x\"],[\"b\",\"y\"],\"b\",\"x\",\"y\"]\n",
            ),
            // Chained unions, nested commas, bare identity rule 2, select, optional.
            (
                ".b | [.[] | (key, .) | (., 0)]",
                "[\"x\",\"y\",1,2,0,0,0,0]\n",
            ),
            (
                ".b | [.[] | (., parent) | (key, .)]",
                "[\"x\",\"y\",\"b\",\"b\",1,2,{\"x\":1,\"y\":2},{\"x\":1,\"y\":2}]\n",
            ),
            (
                ".b | [.[] | ((key, .), path)]",
                "[\"x\",\"y\",1,2,[\"b\",\"x\"],[\"b\",\"y\"]]\n",
            ),
            (
                ".b | [.[] | (key, (., path))]",
                "[\"x\",\"y\",1,2,[\"b\",\"x\"],[\"b\",\"y\"]]\n",
            ),
            (".b | [.[] | (., ., key)]", "[1,2,1,2,\"x\",\"y\"]\n"),
            (".b | [.[] | (key, ., .)]", "[\"x\",\"y\",1,2]\n"),
            (".b | [.[] | (., .) | key]", "[\"x\",\"y\"]\n"),
            (".b | [.[] | select(. > 1) | (key, .)]", "[\"y\",2]\n"),
            (
                ".b | [.[] | select(key == \"x\") | (key, .)]",
                "[\"x\",1]\n",
            ),
            (".b | [.[] | (select(. > 1) | key, .)]", "[\"y\",1,2]\n"),
            (
                ".b | [.[] | (select(key == \"x\"), select(key == \"y\")) | (key, .)]",
                "[\"x\",\"y\",1,2]\n",
            ),
            (".b | [.[]? | (key, .)]", "[\"x\",\"y\",1,2]\n"),
            (
                ".b | [.[] | (parent, .) | path]",
                "[[\"b\"],[\"b\"],[\"b\",\"x\"],[\"b\",\"y\"]]\n",
            ),
            (
                ".b | [.[] | (parent, .) | key]",
                "[\"b\",\"b\",\"x\",\"y\"]\n",
            ),
            (".b | [.[] | (key, parent) | key]", "[\"b\",\"b\"]\n"),
            (
                "(.b, .c) | [.[] | (key, .)]",
                "[\"x\",\"y\",1,2]\n[0,1,2,10,20,30]\n",
            ),
            (
                ".[] | [.[] | (key, .)]",
                "[0,1,2,1,2,3]\n[\"x\",\"y\",1,2]\n[0,1,2,10,20,30]\n",
            ),
            // Write prefix before array construction.
            (
                ".z = 1 | .b | [.[] | (path, key)]",
                "[[\"b\",\"x\"],[\"b\",\"y\"],\"x\",\"y\"]\n",
            ),
            (
                ".z = 1 | .c | [.[] | (path, key)]",
                "[[\"c\",0],[\"c\",1],[\"c\",2],0,1,2]\n",
            ),
            (
                ".z = 1 | .b | [.[] | (key, parent | key)]",
                "[\"x\",\"y\",\"b\",\"b\"]\n",
            ),
            (
                ".z = 1 | .a | [.[1:][] | (path, key)]",
                "[[\"a\",0],[\"a\",1],0,1]\n",
            ),
            (
                ".z = 1 | .a[1:] | [.[] | (path, key)]",
                "[[\"a\",0],[\"a\",1],0,1]\n",
            ),
        ],
    )
}

#[test]
fn union_after_path_emitting_or_computed_stage_is_branch_major_8672() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".b | .[] | key | (., \"z\")",
                "\"x\"\n\"y\"\n\"z\"\n\"z\"\n",
            ),
            (
                ".c | .[] | path | (., 0)",
                "[\"c\",0]\n[\"c\",1]\n[\"c\",2]\n0\n0\n0\n",
            ),
            (".c | .[] | key | (. + 1, . + 10)", "1\n2\n3\n10\n11\n12\n"),
            (
                ".b | .[] | key | (., . + \"!\")",
                "\"x\"\n\"y\"\n\"x!\"\n\"y!\"\n",
            ),
            (".a[1:] | .[] | key | (., 9)", "0\n1\n9\n9\n"),
            (
                ".b | [.[] | key | (., \"z\")]",
                "[\"x\",\"y\",\"z\",\"z\"]\n",
            ),
            (
                ".c | [.[] | path | (., 0)]",
                "[[\"c\",0],[\"c\",1],[\"c\",2],0,0,0]\n",
            ),
            (
                ".b | .[] | [key, .] | (., 0)",
                "[\"x\",1]\n[\"y\",2]\n0\n0\n",
            ),
            (
                ".b | .[] | [key, path] | (., 0)",
                "[\"x\",[\"b\",\"x\"]]\n[\"y\",[\"b\",\"y\"]]\n0\n0\n",
            ),
            (".b | .[] | is_key | (., 0)", "false\nfalse\n0\n0\n"),
            (".b | .[] | key | {}", "{}\n"),
            (".b | .[] | [key, .] | {}", "{}\n"),
            (
                ".a[1:][] | [parent, key] | (., 0)",
                "[[2,3],0]\n[[2,3],1]\n0\n0\n",
            ),
            (
                ".. | key | (., \"z\")",
                "\"a\"\n0\n1\n2\n\"b\"\n\"x\"\n\"y\"\n\"c\"\n0\n1\n2\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n",
            ),
            (
                ".b | (.x, .missing) | key | (., \"z\")",
                "\"x\"\n\"missing\"\n\"z\"\n\"z\"\n",
            ),
            (
                ".b | (.x, .missing) | path | (., 0)",
                "[\"b\",\"x\"]\n[\"b\",\"missing\"]\n0\n0\n",
            ),
            (".b | .[] | . + 1 | (key, .)", "\"x\"\n\"y\"\n2\n3\n"),
            (
                ".b | .[] | tostring | (key, .)",
                "\"x\"\n\"y\"\n\"1\"\n\"2\"\n",
            ),
            (
                ".c | .[] | . + 1 | (path, .)",
                "[\"c\",0]\n[\"c\",1]\n[\"c\",2]\n11\n21\n31\n",
            ),
            (
                ".b | .[] | key | (path, .)",
                "[\"b\",\"x\"]\n[\"b\",\"y\"]\n\"x\"\n\"y\"\n",
            ),
            (
                ".b | .[] | path | (key, .)",
                "\"x\"\n\"y\"\n[\"b\",\"x\"]\n[\"b\",\"y\"]\n",
            ),
            (
                ".b | .[] | select(. > 0) | . + 1 | (key, .)",
                "\"x\"\n\"y\"\n2\n3\n",
            ),
            (".a[1:] | .[] | . + 1 | (key, .)", "0\n1\n3\n4\n"),
            (
                ".a[1:] | .[] | . + 1 | (path, .)",
                "[\"a\",0]\n[\"a\",1]\n3\n4\n",
            ),
            (".b | (.x, .y) | . + 1 | (key, .)", "\"x\"\n\"y\"\n2\n3\n"),
            (
                ".b | (.x, .missing) | . + 1 | (key, .)",
                "\"x\"\n\"missing\"\n2\n1\n",
            ),
            (".b | [.[] | . + 1 | (key, .)]", "[\"x\",\"y\",2,3]\n"),
            (
                ".c | [.[] | . + 1 | (path, .)]",
                "[[\"c\",0],[\"c\",1],[\"c\",2],11,21,31]\n",
            ),
            (
                ".b | [.[] | key | (path, .)]",
                "[[\"b\",\"x\"],[\"b\",\"y\"],\"x\",\"y\"]\n",
            ),
            (
                ".b | [.[] | path | (key, .)]",
                "[\"x\",\"y\",[\"b\",\"x\"],[\"b\",\"y\"]]\n",
            ),
            (".a[1:] | [.[] | . + 1 | (key, .)]", "[0,1,3,4]\n"),
            (
                ".a[1:] | [.[] | . + 1 | (path, .)]",
                "[[\"a\",0],[\"a\",1],3,4]\n",
            ),
            (
                ".b | .[] | . + 1 | (key, .) | (., 0)",
                "\"x\"\n\"y\"\n2\n3\n0\n0\n0\n0\n",
            ),
            (".missing | .[] | . + 1 | (key, 9)", "9\n"),
            (".missing | .[] | . + 1 | (key, .)", ""),
            (".b | .[] | select(false) | . + 1 | (key, 9)", "9\n"),
            (".b | .[] | . + 1 | select(false) | (key, 9)", "9\n"),
            ("(.a, .b) | .[] | select(false) | . + 1 | (key, 9)", "9\n"),
            // Downstream filter dropping all outputs over a non-empty list must not trigger
            // `at == 0` empty-input re-emission.
            (".b | .[] | [.] | (key, .) | select(. == [])", ""),
            ("(.a, .b) | [.] | (key, .) | select(. == [])", ""),
            (
                ".b | .[] | [5, 6][99] | (., key) | select(. != null and . != 99)",
                "",
            ),
            (".b | .[] | [.] | (key, .) | select(false)", ""),
            ("(.a, .b) | [.] | (key, .) | select(false)", ""),
            (
                ".b | .[] | . + 1 | (select(key == \"zz\") | 1, key)",
                "1\n\"x\"\n\"y\"\n",
            ),
            (
                "(.a, .c) | .[] | . + 1 | (path, .)",
                "[\"a\",0]\n[\"a\",1]\n[\"a\",2]\n[\"c\",0]\n[\"c\",1]\n[\"c\",2]\n2\n3\n4\n11\n21\n31\n",
            ),
            (
                "(.a, .c) | .[] | key | (., \"z\")",
                "0\n1\n2\n0\n1\n2\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n",
            ),
        ],
    )
}

#[test]
fn metadata_nested_and_slice_array_unions_8672() -> Result<()> {
    check(
        DOC_ML,
        &[
            (".b | [.[] | (line, key)]", "[6,7,\"x\",\"y\"]\n"),
            (".b | [.[] | (key, line)]", "[\"x\",\"y\",6,7]\n"),
            (".b | [.[] | (column, key)]", "[6,6,\"x\",\"y\"]\n"),
            (
                ".b | [.[] | (tag, key)]",
                "[\"!!int\",\"!!int\",\"x\",\"y\"]\n",
            ),
            (".b | [.[] | (style, key)]", "[\"\",\"\",\"x\",\"y\"]\n"),
            (".a | [.[1:][] | (line, key)]", "[3,4,0,1]\n"),
            (".a | [.[1:][] | (key, line)]", "[0,1,3,4]\n"),
            (".a | [.[1:3][] | (key, line)]", "[0,1,3,4]\n"),
            (".a[1:] | [.[] | (line, key)]", "[3,4,0,1]\n"),
            (".a[1:] | [.[] | (key, line)]", "[0,1,3,4]\n"),
            (
                ".a[1:] | [.[] | (path, line)]",
                "[[\"a\",0],[\"a\",1],3,4]\n",
            ),
            (
                ".a[1:] | [.[] | (path, . + 1)]",
                "[[\"a\",0],[\"a\",1],3,4]\n",
            ),
            (".a[1:] | [.[] | (key, . + 1)]", "[0,1,3,4]\n"),
            (
                ".a[1:] | [.[] | (path, parent | length)]",
                "[[\"a\",0],[\"a\",1],2,2]\n",
            ),
            (
                ".a[1:] | [.[] | (path, tag)]",
                "[[\"a\",0],[\"a\",1],\"!!int\",\"!!int\"]\n",
            ),
            (".a[1:] | [.[] | [key, line]]", "[[0,3],[1,4]]\n"),
            (".a[1:] | [.[] | (key, line)] | length", "4\n"),
            // Slice array preserves container path/key/parent AND inner live `line` metadata.
            (
                ".a[1:] | [.[] | (key, .)] | (path, key, parent)",
                "[\"a\"]\n\"a\"\n{\"a\":[1,2,3],\"b\":{\"x\":1,\"y\":2},\"c\":[10,20,30]}\n",
            ),
            (
                ".a[1:] | [.[] | (key, line)] | (path, key, parent)",
                "[\"a\"]\n\"a\"\n{\"a\":[1,2,3],\"b\":{\"x\":1,\"y\":2},\"c\":[10,20,30]}\n",
            ),
            (
                ".a[1:] | [.[] | (line, key)] | (path, .)",
                "[\"a\"]\n[3,4,0,1]\n",
            ),
            (
                ".a[1:] | [.[] | (line, key)] | (., length)",
                "[3,4,0,1]\n4\n",
            ),
            (".a[1:] | [.[] | (line, key)] | path", "[\"a\"]\n"),
            (".a[1:] | [.[] | (line, key)] | key", "\"a\"\n"),
            (
                ".a[1:] | [.[] | (line, key)] | parent",
                "{\"a\":[1,2,3],\"b\":{\"x\":1,\"y\":2},\"c\":[10,20,30]}\n",
            ),
            (
                ".a[1:] | [.[] | (line, key)] | (key, .)",
                "\"a\"\n[3,4,0,1]\n",
            ),
            (
                ".b | [(.x, .missing) | (key, line)]",
                "[\"x\",\"missing\",6,0]\n",
            ),
            (".b | [.. | (key, line)]", "[\"b\",\"x\",\"y\",6,6,7]\n"),
            (".b | .[] | key | (line, .)", "6\n7\n\"x\"\n\"y\"\n"),
            (".b | [.[] | key | (line, .)]", "[6,7,\"x\",\"y\"]\n"),
            (".b | .[] | key | (column, .)", "3\n3\n\"x\"\n\"y\"\n"),
            // Metadata after path-context + cursor-leaving prefix stays live and branch-major.
            (
                ".b | .[] | key | . + \"!\" | (line, .)",
                "6\n7\n\"x!\"\n\"y!\"\n",
            ),
            (
                ".b | .[] | key | . + \"!\" | (column, .)",
                "3\n3\n\"x!\"\n\"y!\"\n",
            ),
            (
                ".b | (.x, .missing) | key | . + \"!\" | (line, .)",
                "6\n0\n\"x!\"\n\"missing!\"\n",
            ),
            (".a | .[] | . + 1 | select(key == 1) | (line, .)", "3\n3\n"),
            (
                ".b | .[] | . + 1 | select(key == \"y\") | (line, .)",
                "7\n3\n",
            ),
            (
                ".b | .[] | . + 1 | select(key == \"x\") | (column, .)",
                "6\n2\n",
            ),
            (
                ".b | (.x, .missing) | key | (line, .)",
                "6\n0\n\"x\"\n\"missing\"\n",
            ),
            (".b | .[] | . + 1 | (line, key)", "6\n7\n\"x\"\n\"y\"\n"),
            (
                ".b | .[] | key | (line, path)",
                "6\n7\n[\"b\",\"x\"]\n[\"b\",\"y\"]\n",
            ),
            (
                ".b | (.x, .missing) | . + 1 | (line, key)",
                "6\n0\n\"x\"\n\"missing\"\n",
            ),
        ],
    )?;
    check(
        DOC_NESTED,
        &[
            (".d | [.[] | .[] | (key, .)]", "[\"x\",\"y\",\"z\",1,2,3]\n"),
            (
                ".d | [.[] | .[] | (path, key)]",
                "[[\"d\",\"p\",\"x\"],[\"d\",\"p\",\"y\"],[\"d\",\"q\",\"z\"],\"x\",\"y\",\"z\"]\n",
            ),
            (
                ".d.p | [.[] | (key, parent(2) | key)]",
                "[\"x\",\"y\",\"d\",\"d\"]\n",
            ),
            (
                ".rows | [.[] | (.x, .y) | (key, .)]",
                "[\"x\",\"x\",\"y\",\"y\",1,3,2,4]\n",
            ),
            (
                ".rows | [.[] | (.x, .missing) | (key, .)]",
                "[\"x\",\"x\",\"missing\",\"missing\",1,3,null,null]\n",
            ),
            (
                ".rows | [(.[] | (.x, .y)) | (key, .)]",
                "[\"x\",\"x\",\"y\",\"y\",1,3,2,4]\n",
            ),
            (
                ".rows | [.[] | (.x, .y) | (path, line)]",
                "[[\"rows\",0,\"x\"],[\"rows\",1,\"x\"],[\"rows\",0,\"y\"],[\"rows\",1,\"y\"],8,10,9,11]\n",
            ),
            (
                ".rows[1:] | [.[] | (.x, .y) | (path, line)]",
                "[[\"rows\",0,\"x\"],[\"rows\",0,\"y\"],10,11]\n",
            ),
            (
                ".rows[1:] | [.[] | (.x, .y) | (key, line)]",
                "[\"x\",\"y\",10,11]\n",
            ),
            (
                ".rows[1:] | [.[] | (.x, .y) | (key, .)]",
                "[\"x\",\"y\",3,4]\n",
            ),
            (
                ".rows | .[] | .x | key | (., \"z\")",
                "\"x\"\n\"x\"\n\"z\"\n\"z\"\n",
            ),
            (
                ".rows | .[] | .missing | key | (., \"z\")",
                "\"missing\"\n\"missing\"\n\"z\"\n\"z\"\n",
            ),
            (
                ".rows | .[] | (.x, .y) | . + 1 | (key, .)",
                "\"x\"\n\"x\"\n\"y\"\n\"y\"\n2\n4\n3\n5\n",
            ),
            (
                ".rows | .[] | (.x, .y) | . + 1 | (path, .)",
                "[\"rows\",0,\"x\"]\n[\"rows\",1,\"x\"]\n[\"rows\",0,\"y\"]\n[\"rows\",1,\"y\"]\n2\n4\n3\n5\n",
            ),
            (
                ".rows | .[] | (.x, .missing) | . + 1 | (path, .)",
                "[\"rows\",0,\"x\"]\n[\"rows\",1,\"x\"]\n[\"rows\",0,\"missing\"]\n[\"rows\",1,\"missing\"]\n2\n4\n1\n1\n",
            ),
        ],
    )?;
    check(
        DOC_ALIAS,
        &[
            (
                ".base | [.[] | (style, key)]",
                "[\"double\",\"single\",\"x\",\"y\"]\n",
            ),
            (".items | [.[] | (alias, key)]", "[\"anc\",\"\",0,1]\n"),
            (".items | [.[] | (key, alias)]", "[0,1,\"anc\",\"\"]\n"),
        ],
    )
}

#[test]
fn eval_all_path_reading_and_slice_unions_8672() -> Result<()> {
    check_ea_stdin(
        DOC_EA_STREAM,
        &[
            (
                ".b | [.[] | (fi, di, key, .)]",
                "[0,0,0,0,\"x\",\"y\",1,2]\n[0,0,1,1,\"x\",\"y\",3,4]\n",
            ),
            (
                ".b | [.[] | (line, key, path)]",
                "[6,7,\"x\",\"y\",[\"b\",\"x\"],[\"b\",\"y\"]]\n[14,15,\"x\",\"y\",[\"b\",\"x\"],[\"b\",\"y\"]]\n",
            ),
            (
                ".a | [.[1:][] | (di, key, .)]",
                "[0,0,0,1,2,3]\n[1,1,0,1,5,6]\n",
            ),
            (
                ".a[1:] | [.[] | (key, line)]",
                "[0,1,3,4]\n[0,1,11,12]\n",
            ),
            (".a[1:] | [.[] | (key, line)] | di", "0\n1\n"),
            (
                ".a[1:] | [.[] | (di, key, line)]",
                "[0,0,0,1,3,4]\n[1,1,0,1,11,12]\n",
            ),
            (
                "[.b | (.x, .y) | (di, key, .)]",
                "[0,0,\"x\",\"y\",1,2,1,1,\"x\",\"y\",3,4]\n",
            ),
            (
                ".b | .[] | (fi, di, key, .)",
                "0\n0\n0\n0\n0\n0\n1\n1\n\"x\"\n\"y\"\n\"x\"\n\"y\"\n1\n2\n3\n4\n",
            ),
            (
                ".a | .[] | key | (., \"z\")",
                "0\n1\n2\n0\n1\n2\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n\"z\"\n",
            ),
            (
                ".a | .[] | key | (di, .)",
                "0\n0\n0\n1\n1\n1\n0\n1\n2\n0\n1\n2\n",
            ),
        ],
    )?;
    check_ea_stdin(
        DOC_AB_STREAM,
        &[
            (
                "(.a, .b) | .[] | . + 1 | (di, path, .)",
                "0\n0\n1\n1\n0\n0\n1\n1\n[\"a\",0]\n[\"a\",1]\n[\"a\",0]\n[\"a\",1]\n[\"b\",0]\n[\"b\",1]\n[\"b\",0]\n[\"b\",1]\n2\n3\n4\n5\n11\n21\n31\n41\n",
            ),
            (
                "(.a, .b) | .[] | key | (di, .)",
                "0\n0\n1\n1\n0\n0\n1\n1\n0\n1\n0\n1\n0\n1\n0\n1\n",
            ),
            (
                "((.a, .b) | .[] | . + 1 | (key, .)) | (di, .)",
                "0\n0\n1\n1\n0\n0\n1\n1\n0\n0\n1\n1\n0\n0\n1\n1\n0\n1\n0\n1\n0\n1\n0\n1\n2\n3\n4\n5\n11\n21\n31\n41\n",
            ),
            (
                "((.a, .b) | .[] | . + 1 | (path, .)) | (di, .)",
                "0\n0\n1\n1\n0\n0\n1\n1\n0\n0\n1\n1\n0\n0\n1\n1\n[\"a\",0]\n[\"a\",1]\n[\"a\",0]\n[\"a\",1]\n[\"b\",0]\n[\"b\",1]\n[\"b\",0]\n[\"b\",1]\n2\n3\n4\n5\n11\n21\n31\n41\n",
            ),
            (
                "(.a, .b) | .[] | . + 1 | (key, .) | (di, .)",
                "0\n0\n1\n1\n0\n0\n1\n1\n0\n0\n1\n1\n0\n0\n1\n1\n0\n1\n0\n1\n0\n1\n0\n1\n2\n3\n4\n5\n11\n21\n31\n41\n",
            ),
        ],
    )?;
    check_ea_files(
        &[DOC_EA_1, DOC_EA_2],
        &[
            (
                ".b | [.[] | (fi, key, .)]",
                "[0,0,\"x\",\"y\",1,2]\n[1,1,\"x\",\"y\",3,4]\n",
            ),
            (
                ".a[1:] | [.[] | (fi, key, line)]",
                "[0,0,0,1,3,4]\n[1,1,0,1,3,4]\n",
            ),
            (
                ".b | .[] | key | (fi, .)",
                "0\n0\n1\n1\n\"x\"\n\"y\"\n\"x\"\n\"y\"\n",
            ),
            (
                ".b | .[] | . + 1 | (fi, key, .)",
                "0\n0\n1\n1\n\"x\"\n\"y\"\n\"x\"\n\"y\"\n2\n3\n4\n5\n",
            ),
        ],
    )
}

/// `succinctly jq` keeps jq 1.7.1's element-major order for unions behind fan-out navigations.
#[test]
fn jq_mode_stays_element_major_8672() -> Result<()> {
    let json = r#"{"a":[1,2,3],"b":{"x":1,"y":2},"c":[10,20,30]}"#;
    for (filter, want) in [
        (".b | [.[] | (., . + 10)]", "[1,11,2,12]\n"),
        (".c | [.[] | (., . + 10)]", "[10,20,20,30,30,40]\n"),
        ("[.b | (.x, .y) | (., . + 10)]", "[1,11,2,12]\n"),
        (".a | [.[1:][] | (., . + 10)]", "[2,12,3,13]\n"),
        (".b | .[] | . + 1 | (., . + 10)", "2\n12\n3\n13\n"),
        (".b | [.[] | (key, .)]", "[\"x\",1,\"y\",2]\n"),
        (
            ".c | [.[] | (path, key)]",
            "[[\"c\",0],0,[\"c\",1],1,[\"c\",2],2]\n",
        ),
        (
            ".b | .[] | key | (., \"z\")",
            "\"x\"\n\"z\"\n\"y\"\n\"z\"\n",
        ),
        ("[.b | (.x, .y) | (key, .)]", "[\"x\",1,\"y\",2]\n"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, json, &["-c"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "jq {filter}");
    }
    Ok(())
}
