//! #9467: yq variable-copied list elements have unplaced index keys (verified vs yq v4.53.3).

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "s: [4, 6]\ni: 1\nm: {a: 1, b: {c: 2}}\nl: [[1, 2], [3]]\nms: {a: [4, 6]}\nsm: [{a: 1, b: 2}]\nq: {r: &x [4, 6], t: *x}\n";
const COMMENTED: &str = "# top\ns:\n  - 4 # c4\n  - 6 # c6\nm:\n  # hda\n  \"a\": 1 # ca\n";
const TAGGED: &str = "m: {a: !!custom \"1\", b: &z 2, c: *z}\ns: [4, 6]\n";
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (".s as $x | $x | map(key + 1 | path)", "[[],[]]\n"),
    (".l as $x | $x | map(map(key + 1 | path))", "[[[],[]],[[]]]\n"),
    ("[(.s as $x | $x[1] | key + 1 | path), (. as $x | $x.s[1] | key + 1 | path), (.i as $i | .s[$i] | key + 1 | path), (.s[1] | key + 1 | path)]", "[[],[],[\"s\",\"2\"],[\"s\",\"2\"]]\n"),
    (".s as $x | $x[1] | [[path, key, (key | key), (key + 1 | key), (key | tostring | [path, key]), (key | path | .[0] | path)], (key | [., path, is_key, parent, (parent | path), (parent | key), (. + 1 | [., path, parent])])]", "[[[\"s\",1],1,[[]],[0]],[1,[],false,[4,6],[\"s\"],\"s\",[2,[],[4,6]]]]\n"),
    (".s as $x | $x[1] | [(key + 1 | [., path, is_key, parent, (parent | path), (length | [path, key])]), [key - 1 | path, key * 2 | path, 1 + key | path, (key == 1) | [path, key, (parent | path)], (key and 1) | [path, key]]]", "[[2,[],false,[4,6],[\"s\"],[[]]],[[],[],[],[[],[\"s\"]],[[]]]]\n"),
    (".s as $x | $x[] | key + 1 | path", "[]\n[]\n"),
    (".s as $x | $x | [map(key | [path, is_key]), map(key + 1 | parent | path), map_values(key + 1 | path), with_entries(.value = (key + 1 | path)), (select(true) | map(key + 1 | path))]", "[[[[],false],[[],false]],[[\"s\"],[\"s\"]],[[],[]],{\"0\":[],\"1\":[]},[[],[]]]\n"),
    (".s as $x | [($x | [group_by(key + 1 | path), unique_by(key + 1 | path), sort_by(key + 1 | path)]), (($x | .[1]) | [key | path, key | is_key, key + 1 | path]), ($x[-1] | key + 1 | path), ($x[5] | key + 1 | path), ($x | del(.[0]) | .[0] | key + 1 | path), ($x[1] | parent | [.[1] | key | path, (parent | .s[1] | key | path)])]", "[[[[4,6]],[4],[4,6]],[[],false,[]],[],[],[],[[],[\"s\",\"1\"]]]\n"),
    (".m as $x | [$x | map(key + \"!\" | path), $x.a | [key, (key | path), (key + \"!\" | path), (key + \"!\" | key), ((key == \"a\") | [path, key])], ($x.a as $y | $y | key + \"!\" | path)]", "[[[\"m\",\"a!\"],[\"m\",\"b!\"]],[\"a\",[\"m\",\"a\"],[\"m\",\"a!\"],[[\"m\",\"a\"],\"a\"]],[\"m\",\"a!\"]]\n"),
    ("[(.s as $x | $x | key + \"!\" | path), (.ms as $x | [$x.a[1] | key + 1 | path, $x.a | key + \"!\" | path]), (.sm as $x | [$x[0].a | key + \"!\" | path, $x[0] | key + 1 | path])]", "[[\"s!\"],[[],[\"ms\",\"a!\"]],[[\"sm\",0,\"a!\"],[]]]\n"),
    ("[(. as $x | $x.s as $y | $y[1] | key + 1 | path), (.s as $x | $x as $y | $y[1] | key + 1 | path), (.l as $x | $x[0] as $y | $y[1] | key + 1 | path), (.l as $x | $x[0] as $y | $y as $z | $z | key + 1 | path)]", "[[],[],[],[]]\n"),
    ("[(.m as $y | .s as $x | $x[1] as $y | $y | [path, (key | path), (key + 1 | path)]), (.i as $i | .s as $x | [$x[$i] | key + 1 | path, ($x[$i] as $y | $y | key + 1 | path)])]", "[[[\"s\",1],[],[]],[[],[]]]\n"),
    (".s as $x | $x[1] as $y | $y | parent | (.[0], .[1]) | key + 1 | path", "[]\n[]\n"),
    ("[(.s[1] as $x | $x | [path, key, (key | path), (key + 1 | path)]), (.s[1] as $x | $x as $y | $y | key + 1 | path), (.s[] as $v ireduce ([]; . + [$v | key + 1 | path]))]", "[[[\"s\",1],1,[\"s\",\"1\"],[\"s\",\"2\"]],[\"s\",\"2\"],[[\"s\",\"1\"],[\"s\",\"2\"]]]\n"),
    ("[(.q.t as $x | [$x[1] | [key | path, key + 1 | path], $x | map(key + 1 | path), ($x[1] as $y | $y | key + 1 | path)]), (.q as $x | [$x.t[1] | key + 1 | path, $x.r[1] | key + 1 | path])]", "[[[[\"q\",\"r\",\"1\"],[\"q\",\"r\",\"2\"]],[[\"q\",\"r\",\"1\"],[\"q\",\"r\",\"2\"]],[\"q\",\"r\",\"2\"]],[[\"q\",\"r\",\"2\"],[]]]\n"),
    ("[(.s as $x | .q = ($x[1] | key + 1 | path) | .q), (.s as $x | .q |= ($x[1] | key + 1 | path) | .q), (.s as $x | ($x[1] | key + 1 | path) + [1]), (with(.s; . as $x | . = ($x[1] | key + 1 | path)) | .s)]", "[[],[],[1],[]]\n"),
    (".s as $x | $x | (.[0], .[1]) | key + 1 | path", "[]\n[]\n"),
    (".s as $x | $x | (.[0], .[1]) | key | . + 1 | path", "[]\n[]\n"),
    (".s as $x | $x | (., map(key + 1 | path))", "[4,6]\n[[],[]]\n"),
    (".s as $x | $x[1] | (key + 1 | path, path)", "[]\n[\"s\",1]\n"),
];
#[rustfmt::skip]
const EXTRA: &[(&str, &[&str], &str, &str)] = &[
    (TAGGED, &["-o=json", "-I=0"], ".m as $x | $x | (.a | tag, path)", "\"!!custom\"\n[\"m\"]\n"),
    (TAGGED, &["-o=json", "-I=0"], ".m as $x | $x | (.c | kind, path)", "\"alias\"\n[\"m\"]\n"),
    (TAGGED, &["-o=json", "-I=0"], ".m as $x | $x | (.a | select(path | length == 2), .c) | [tag, kind]", "[\"!!custom\",\"scalar\"]\n[\"\",\"alias\"]\n"),
    (TAGGED, &["-o=json", "-I=0"], ".s as $x | $x | (., path)", "[4,6]\n[\"s\"]\n"),
    (COMMENTED, &["-o=json", "-I=0"], "[(.s as $x | [$x[1] | [., path, line, column, line_comment], $x[1] | key + 1 | [., path, line]]), (.m as $x | $x.a | key + \"!\" | [., path, line, style, head_comment])]", "[[[6,[\"s\",1],3,5,\"c6\"],[2,[],0]],[\"a!\",[\"m\",\"a!\"],6,\"double\",\"hda\"]]\n"),
    ("[4, 6]\n", &["-o=json", "-I=0"], ". as $x | [$x[1] | key + 1 | path, $x[1] | path, (.[1] | key + 1 | path)]", "[[],[1],[\"2\"]]\n"),
    ("{\"s\":[4,6],\"m\":{\"a\":1}}\n", &["-p=json", "-o=json", "-I=0"], ". as $x | [$x.s[1] | key + 1 | path, $x.s[1] | path, $x.m.a | key + \"!\" | path]", "[[],[\"s\",1],[\"m\",\"a!\"]]\n"),
];
#[rustfmt::skip]
const EVAL_ALL: &[(&str, &str)] = &[
    ("select(fi == 1) as $x | $x.s[1] | [path, (key | [., path, file_index]), (key + 1 | [., path, file_index])]", "[[\"s\",1],[1,[],1],[2,[],1]]\n"),
    ("select(fi == 1) as $x | $x.s | map(key + 1 | path)", "[[],[]]\n"),
];

#[test]
fn list_key_through_variable_is_unplaced_9467() -> Result<()> {
    for (doc, args, filter, expected) in ROWS
        .iter()
        .map(|&(f, e)| (DOC, &["-o=json", "-I=0"][..], f, e))
        .chain(EXTRA.iter().copied())
    {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}: {err}");
    }
    let (f1, f2) = (NamedTempFile::new()?, NamedTempFile::new()?);
    std::fs::write(f1.path(), "s: [4, 6]\n")?;
    std::fs::write(f2.path(), "s: [7, 8]\n")?;
    let paths = [f1.path(), f2.path()];
    for (filter, expected) in EVAL_ALL {
        let (out, err, code) = run_yq_files(filter, &paths, &["--eval-all", "-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (*expected, 0), "{filter}: {err}");
    }
    Ok(())
}
