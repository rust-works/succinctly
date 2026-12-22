//! #7062: mapping `to_entries` entries keep live source cursors for both `.key` and `.value`.
//! Every expected output (except the documented alias-mapping divergence) was captured live from
//! yq v4.53.3 (`yq -o=json -I0`).

use anyhow::Result;

use crate::run_yq_stdin;

fn doc_for(tag: &str) -> &'static str {
    match tag {
        "doc" => "x:\n  # c\n  a: 1 # la\n  # d\n  b: 2 # lb\n",
        "foot" => "v: {\n  # h\n  a: 1,\n  # m\n  b: 2,\n  # f\n  }\n",
        "mixed" => "x:\n  # c\n  \"a\": &ka 1 # la\n  # d\n  !!str b: 2 # lb\n  # e\n  null: 3 # ln\n  # f\n  true: 4 # lt\n  # g\n  5: 5 # li\n  # h\n  \"~\": 6 # lq\n  # i\n  &ak \"q\": 7\n  # j\n  *ak : 8\n",
        "noncanon" => "x:\n  # e\n  ~: 1\n  # f\n  True: 2\n",
        "complex" => "x:\n  # c1\n  [1, 2]: 10\n  # c2\n  {k: v}: 20\n",
        "dup" => "x:\n  # c1\n  a: 1 # l1\n  # c2\n  a: 2 # l2\n",
        "arr" => "a:\n  # c0\n  - 10 # l0\n  # c1\n  - 20 # l1\n",
        "root" => "# r\na: 1 # l1\n# h2\nb: 2 # l2\n",
        "nested" => "x:\n  # cm\n  m:\n    # ca\n    a: 1 # la\n",
        "edge" => "e: {}\nn: null\ns: 5\n",
        _ => unreachable!("unknown doc tag {tag}"),
    }
}

// TSV rows (`tag\tfilter\texpected`), verified live against yq v4.53.3 (`-o=json -I0`).
const ORACLE_CASES: &str = "\
doc\t[.x | to_entries[] | .key | head_comment]\t[\"c\",\"d\"]
doc\t[.x | to_entries[] | .key | line]\t[3,5]
doc\t[.x | to_entries[] | .key | [., head_comment, line_comment, foot_comment, line, column, style, tag, anchor, alias, kind, type, path, key, is_key]]\t[[\"a\",\"c\",\"\",\"\",3,3,\"\",\"!!str\",\"\",\"a\",\"scalar\",\"!!str\",[\"x\",0,\"key\"],\"key\",false],[\"b\",\"d\",\"\",\"\",5,3,\"\",\"!!str\",\"\",\"b\",\"scalar\",\"!!str\",[\"x\",1,\"key\"],\"key\",false]]
doc\t[.x | to_entries[] | .value | [., head_comment, line_comment, foot_comment, line, column, style, tag, anchor, alias, kind, type, path, key, is_key]]\t[[1,\"\",\"la\",\"\",3,6,\"\",\"!!int\",\"\",\"1\",\"scalar\",\"!!int\",[\"x\",0,\"value\"],\"value\",false],[2,\"\",\"lb\",\"\",5,6,\"\",\"!!int\",\"\",\"2\",\"scalar\",\"!!int\",[\"x\",1,\"value\"],\"value\",false]]
doc\t[.x | to_entries[] | .key | [key, (key | line), (key | head_comment), (key | is_key), (key | path)]]\t[[\"key\",0,\"\",true,[\"x\",0,\"key\"]],[\"key\",0,\"\",true,[\"x\",1,\"key\"]]]
doc\t[.x | to_entries[] | .value | [key, (key | line), (key | head_comment), (key | is_key), (key | path)]]\t[[\"value\",0,\"\",true,[\"x\",0,\"value\"]],[\"value\",0,\"\",true,[\"x\",1,\"value\"]]]
doc\t[.x | to_entries[] | .key | (key + \"z\") | [., line, path]]\t[[\"keyz\",0,[\"x\",0,\"keyz\"]],[\"keyz\",0,[\"x\",1,\"keyz\"]]]
doc\t[.x | to_entries[] | .key | parent | [tag, line, head_comment, key, path]]\t[[\"!!map\",0,\"\",0,[\"x\",0]],[\"!!map\",0,\"\",1,[\"x\",1]]]
doc\t[.x | to_entries[] | .other | [., line]]\t[[null,0],[null,0]]
foot\t[.v | to_entries[] | .key | [., head_comment, foot_comment, line]]\t[[\"a\",\"h\",\"\",3],[\"b\",\"m\",\"f\",5]]
mixed\t[.x | to_entries[] | .key | [., head_comment, line, column, style, tag, anchor, kind, type]]\t[[\"a\",\"c\",3,3,\"double\",\"!!str\",\"\",\"scalar\",\"!!str\"],[\"b\",\"d\",5,3,\"tagged\",\"!!str\",\"\",\"scalar\",\"!!str\"],[null,\"e\",7,3,\"\",\"!!null\",\"\",\"scalar\",\"!!null\"],[true,\"f\",9,3,\"\",\"!!bool\",\"\",\"scalar\",\"!!bool\"],[5,\"g\",11,3,\"\",\"!!int\",\"\",\"scalar\",\"!!int\"],[\"~\",\"h\",13,3,\"double\",\"!!str\",\"\",\"scalar\",\"!!str\"],[\"q\",\"i\",15,3,\"double\",\"!!str\",\"ak\",\"scalar\",\"!!str\"],[\"q\",\"j\",17,3,\"\",\"\",\"\",\"alias\",\"\"]]
mixed\t[.x | to_entries[7].key | [., head_comment, line, alias, kind, tag]]\t[[\"q\",\"j\",17,\"ak\",\"alias\",\"\"]]
mixed\t[.x | to_entries[] | .value | [., line_comment, line, anchor]]\t[[1,\"la\",3,\"ka\"],[2,\"lb\",5,\"\"],[3,\"ln\",7,\"\"],[4,\"lt\",9,\"\"],[5,\"li\",11,\"\"],[6,\"lq\",13,\"\"],[7,\"\",15,\"\"],[8,\"\",17,\"\"]]
noncanon\t[.x | to_entries[] | .key | [head_comment, line, column, tag, kind, type]]\t[[\"e\",3,3,\"!!null\",\"scalar\",\"!!null\"],[\"f\",5,3,\"!!bool\",\"scalar\",\"!!bool\"]]
complex\t[.x | to_entries[] | .key | [., head_comment, line, tag, kind]]\t[[[1,2],\"c1\",3,\"!!seq\",\"seq\"],[{\"k\":\"v\"},\"c2\",5,\"!!map\",\"map\"]]
dup\t[.x | to_entries[] | .key | [., head_comment, line]]\t[[\"a\",\"c1\",3],[\"a\",\"c2\",5]]
dup\t[.x | to_entries[] | .value | [., line_comment, line]]\t[[1,\"l1\",3],[2,\"l2\",5]]
root\t[to_entries[] | .key | [., head_comment, line, path, key, is_key]]\t[[\"a\",\"\",1,[0,\"key\"],\"key\",false],[\"b\",\"h2\",3,[1,\"key\"],\"key\",false]]
root\t[to_entries[] | .value | [., line_comment, line]]\t[[1,\"l1\",1],[2,\"l2\",3]]
root\tto_entries | .[0].key | [., head_comment, line]\t[\"a\",\"\",1]
root\tto_entries | map(.key | [head_comment, line])\t[[\"\",1],[\"h2\",3]]
doc\t.x | to_entries | .[0].key | [., head_comment, line]\t[\"a\",\"c\",3]
doc\t.x | to_entries | .[99].key | [., head_comment, line]\t[null,\"\",0]
doc\t[.x | to_entries[1:][] | .key | [., head_comment, line]]\t[[\"b\",\"d\",5]]
doc\t[.x | select(true) | to_entries[] | .key | [head_comment, line]]\t[[\"c\",3],[\"d\",5]]
doc\t[select(true) | .x | to_entries[] | .key | [head_comment, line]]\t[[\"c\",3],[\"d\",5]]
doc\t.x | to_entries | map(.key | [head_comment, line])\t[[\"c\",3],[\"d\",5]]
doc\t[.x | to_entries[] | .key = (.key | head_comment)]\t[{\"key\":\"c\",\"value\":1},{\"key\":\"d\",\"value\":2}]
doc\t[.x | to_entries[] | (.key | head_comment) + \":\" + (.value | line_comment)]\t[\"c:la\",\"d:lb\"]
doc\t.x | with_entries(.value = (.key | head_comment))\t{\"a\":\"c\",\"b\":\"d\"}
doc\t.x | with_entries(.key = (.key | head_comment))\t{\"c\":1,\"d\":2}
doc\t.x | with_entries(select((.key | line) == 3))\t{\"a\":1}
doc\t.x | to_entries as $e | [$e[].key | [., head_comment, line]]\t[[\"a\",\"c\",3],[\"b\",\"d\",5]]
doc\t.x | to_entries as $e | $e[0 | document_index].key | [., head_comment, line]\t[\"a\",\"c\",3]
doc\t.x | to_entries as $e | [$e[].other | [., line]]\t[[null,0],[null,0]]
doc\t.x | to_entries as $e | [$e[0][0] | [., line]]\t[[null,0]]
doc\t.x | to_entries as $e | [$e[][] | [., line]]\t[[\"a\",3],[1,3],[\"b\",5],[2,5]]
doc\t[.x | to_entries[] as $e | $e.key | [., head_comment, line]]\t[[\"a\",\"c\",3],[\"b\",\"d\",5]]
doc\t[.x | to_entries[] as $e | $e.value | [., line_comment, line]]\t[[1,\"la\",3],[2,\"lb\",5]]
doc\t[.x | to_entries[] | .key as $k | $k | [head_comment, line]]\t[[\"c\",3],[\"d\",5]]
doc\t.x | to_entries[0] as $e | $e[\"key\" | select(document_index == 0)] | [., head_comment, line]\t[\"a\",\"c\",3]
nested\t[.x | to_entries[] | .value | to_entries[] | .key | [., head_comment, line, path]]\t[[\"a\",\"ca\",5,[\"x\",0,\"value\",0,\"key\"]]]
nested\t[.x | to_entries[] | .value.a | [., line_comment, line, path, key]]\t[[1,\"la\",5,[\"x\",0,\"value\",\"a\"],\"a\"]]
arr\t[.a | to_entries[] | .key | [., head_comment, line, path, key, is_key]]\t[[0,\"\",0,[\"a\",0,\"key\"],\"key\",false],[1,\"\",0,[\"a\",1,\"key\"],\"key\",false]]
arr\t[.a | to_entries[] | .value | [., head_comment, line_comment, line]]\t[[10,\"c0\",\"l0\",3],[20,\"c1\",\"l1\",5]]
arr\t.a | to_entries | .[99].value | [., head_comment, line]\t[null,\"\",0]
arr\t[.a | to_entries[1:][] | .value | [., head_comment, line]]\t[[20,\"c1\",5]]
arr\t[.a[1:] | to_entries[] | .value | [., head_comment, line]]\t[[20,\"c1\",5]]
arr\t[.a[0:], .a[1:]] | to_entries | .[1].value[0] | [., head_comment, line]\t[20,\"c1\",5]
arr\t[.a[0:], .a[1:]] | to_entries as $e | $e[1].value[0] | [., head_comment, line]\t[20,\"c1\",5]
arr\t.a | to_entries as $e | [$e[].value | [., head_comment, line]]\t[[10,\"c0\",3],[20,\"c1\",5]]
arr\t.a | to_entries as $e | $e[0 | document_index].value | [., head_comment, line]\t[10,\"c0\",3]
edge\t[.e | to_entries[] | .key | line]\t[]
edge\t[.n | to_entries[] | .key | line]\t[]
";

#[test]
fn to_entries_key_and_value_metadata_match_yq_7062() -> Result<()> {
    for line in ORACLE_CASES.lines() {
        let mut parts = line.splitn(3, '\t');
        let (tag, filter, expected) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let (out, code) = run_yq_stdin(filter, doc_for(tag), &["-o=json", "-I0"])?;
        assert_eq!(code, 0, "{tag}: {filter}");
        assert_eq!(out.trim_end(), expected, "{tag}: {filter}");
    }
    Ok(())
}

#[test]
fn to_entries_key_metadata_error_and_alias_edges_7062() -> Result<()> {
    let (_, code) = run_yq_stdin(
        ".s | to_entries[] | .key | line",
        doc_for("edge"),
        &["-o=json", "-I0"],
    )?;
    assert_ne!(code, 0);
    let (_, code) = run_yq_stdin(
        ".x | to_entries[] | .key | error(head_comment)",
        doc_for("doc"),
        &["-o=json", "-I0"],
    )?;
    assert_ne!(code, 0);
    // Unexploded alias mapping (`yq_unexploded_alias` guard; succinctly lists alias entries).
    let (out, code) = run_yq_stdin(
        "[.y | to_entries[] | .key | line]",
        "m: &m\n  # c\n  a: 1\ny: *m\n",
        &["-o=json", "-I0"],
    )?;
    assert_eq!(code, 0);
    assert_eq!(out.trim_end(), "[0]");
    Ok(())
}
