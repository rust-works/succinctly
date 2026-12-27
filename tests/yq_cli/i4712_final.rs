//! #4712: sourced RHS metadata for `+`/`+=` and `=` (style, comments, alias, copied children).
//! Every yq expectation below was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
const DOC: &str = "# hdoc\nx: 1\na:\n  # hb\n  b: &ab 'bee' # lcb\n  c: &ac \"see\" # lcc\n  p: plain\n  num: &anum 42 # lcn\n  al: *ab # lcal\n  n: ~\n  em: {} # lcem\nd:\n  # hdb\n  b: &adb \"dbee\" # lcdb\n  # hde\n  'e': &ade 'eee' # lcde\n  nest:\n    k: &adk 'val' # lcdk\n  fseq: &af [1, 2] # lcf\nf:\n  g: &afg \"gee\" # lcfg\narr1:\n  # h0\n  - &a0 'zero' # lc0\n  # fc0\n\n  # h1\n  - &a1 \"one\" # lc1\n  # fc1\n\n  - plain1\narr2:\n  # h2\n  - &a2 \"two\" # lc2\n  - k: &ak 'v' # lck\narr3:\n  - &a3 'three' # lc3\n";

#[test]
#[rustfmt::skip]
fn sourced_rhs_add_and_assign_metadata_4712() -> Result<()> {
    for &(f, exp) in &[
        (".a + .d | [(.e | [line, column, style, anchor, alias, line_comment, head_comment, foot_comment]), (.e | key | [line, column, style, head_comment]), (.b | [line, column, style, anchor, alias, line_comment]), (.b | key | [line, column, style, head_comment]), (.c | [line, style, anchor, line_comment]), (.nest.k | [line, style, anchor, line_comment])]", "[[15,8,\"single\",\"ade\",\"eee\",\"lcde\",\"\",\"\"],[15,3,\"single\",\"hde\"],[13,6,\"double\",\"adb\",\"dbee\",\"lcdb\"],[4,3,\"\",\"hb\"],[5,\"double\",\"ac\",\"lcc\"],[17,\"single\",\"adk\",\"lcdk\"]]\n"),
        (".a + .d + .f | [(.c | line), (.b | line), (.e | line), (.g | [line, style, anchor, line_comment])]", "[5,13,15,[20,\"double\",\"afg\",\"lcfg\"]]\n"),
        ("del(.x) | .a + .d + .f | [(.b | [line, style]), (.e | [line, style]), (.g | [line, style])]", "[[13,\"double\"],[15,\"single\"],[20,\"double\"]]\n"),
        (".arr1 + .arr2 | [.[0] | [line, style], .[3] | [line, column, style, anchor, line_comment, head_comment], .[4].k | [line, style, anchor, line_comment]]", "[[23,\"single\"],[33,5,\"double\",\"a2\",\"lc2\",\"h2\"],[34,\"single\",\"ak\",\"lck\"]]\n"),
        (".arr1 + .arr2 + .arr3 | [.[3] | line, .[5] | [line, style, anchor, line_comment]]", "[33,[36,\"single\",\"a3\",\"lc3\"]]\n"),
        ("del(.x) | .arr1 + .arr2 + .arr3 | [.[3] | line, .[5] | [line, style, anchor]]", "[33,[36,\"single\",\"a3\"]]\n"),
        (".a += .d | [(.a.e | [line, style, anchor, line_comment]), (.a.e | key | [line, style, head_comment]), (.a.b | [line, style, line_comment]), (.a.b | key | [line, head_comment])]", "[[15,\"single\",\"ade\",\"lcde\"],[15,\"single\",\"hde\"],[13,\"double\",\"lcdb\"],[4,\"hb\"]]\n"),
        (".arr1 += .arr2 | [(.arr1[3] | [line, style, anchor, line_comment, head_comment]), (.arr1[4].k | [line, style, anchor])]", "[[33,\"double\",\"a2\",\"lc2\",\"h2\"],[34,\"single\",\"ak\"]]\n"),
        (".a + .d | [map([line, style]), map(key | [line, style, head_comment])]", "[[[13,\"double\"],[5,\"double\"],[6,\"\"],[7,\"\"],[8,\"\"],[9,\"\"],[10,\"flow\"],[15,\"single\"],[17,\"\"],[18,\"flow\"]],[[4,\"\",\"hb\"],[5,\"\",\"\"],[6,\"\",\"\"],[7,\"\",\"\"],[8,\"\",\"\"],[9,\"\",\"\"],[10,\"\",\"\"],[15,\"single\",\"hde\"],[16,\"\",\"\"],[18,\"\",\"\"]]]\n"),
        (".a.b = .a.c | .a.b | [line, column, anchor, style, alias, line_comment, head_comment, foot_comment, tag]", "[4,6,\"ab\",\"single\",\"see\",\"lcc\",\"\",\"\",\"!!str\"]\n"),
        (".a.p = .a.c | .a.p | [line, column, anchor, style, alias, line_comment]", "[6,6,\"\",\"double\",\"see\",\"lcc\"]\n"),
        (".a.c = .a.p | .a.c | [line, column, anchor, style, alias, line_comment]", "[5,6,\"ac\",\"double\",\"plain\",\"lcc\"]\n"),
        (".a.b = .a.num | .a.b | [line, anchor, style, alias, line_comment]", "[4,\"ab\",\"\",\"42\",\"lcn\"]\n"),
        (".a.num = .a.c | .a.num | [line, anchor, style, alias, line_comment]", "[7,\"anum\",\"double\",\"see\",\"lcc\"]\n"),
        (".a.b = .a.al | .a.b | [line, anchor, style, alias, line_comment]", "[4,\"ab\",\"single\",\"ab\",\"lcal\"]\n"),
        (".a.b = .a.n | .a.b | [line, anchor, style, alias, line_comment]", "[4,\"ab\",\"\",\"~\",\"lcb\"]\n"),
        (".arr1[0] = .arr1[1] | .arr1[0] | [line, anchor, style, head_comment, line_comment, foot_comment]", "[23,\"a0\",\"single\",\"h1\",\"lc1\",\"fc1\"]\n"),
        (".arr1[2] = .arr1[1] | .arr1[2] | [line, anchor, style, head_comment, line_comment, foot_comment]", "[30,\"\",\"double\",\"h1\",\"lc1\",\"fc1\"]\n"),
        (".arr1[1] = .arr1[2] | .arr1[1] | [line, anchor, style, head_comment, line_comment, foot_comment]", "[27,\"a1\",\"double\",\"h1\",\"lc1\",\"fc1\"]\n"),
        (".a.b = .d | [(.a.b | [line, anchor, style, line_comment]), (.a.b.e | [line, style, anchor, line_comment]), (.a.b.e | key | [line, style, head_comment]), (.a.b.nest.k | [line, style, anchor, line_comment])]", "[[4,\"ab\",\"\",\"lcb\"],[15,\"single\",\"ade\",\"lcde\"],[15,\"single\",\"hde\"],[17,\"single\",\"adk\",\"lcdk\"]]\n"),
        (".a.b = .d.fseq | [(.a.b | [line, anchor, style, line_comment]), (.a.b | map(.) | style), (.a.b[0] | line)]", "[[4,\"ab\",\"flow\",\"lcf\"],\"flow\",18]\n"),
        (".a.em = .d | .a.em | [line, anchor, style, line_comment]", "[10,\"\",\"\",\"lcem\"]\n"),
        (".a.new = .a.c | .a.new | [line, column, anchor, style, line_comment]", "[0,0,\"\",\"double\",\"lcc\"]\n"),
        (".a.new = .d | [(.a.new | [line, style, anchor]), (.a.new.e | [line, style, anchor, line_comment])]", "[[0,\"\",\"\"],[15,\"single\",\"ade\",\"lcde\"]]\n"),
        (".a.new.sub = .a.c | .a.new.sub | [line, style, line_comment]", "[0,\"double\",\"lcc\"]\n"),
        (".a.p = .a.c | .a.p = \"lit\" | .a.p | [line, style, alias, line_comment]", "[6,\"double\",\"lit\",\"lcc\"]\n"),
        (".a.p = .a.c | .a.p = 9 | .a.p | [line, style, alias, line_comment]", "[6,\"\",\"9\",\"lcc\"]\n"),
        (".a.p = .a.c | .a.p += \"!\" | .a.p | [line, style, alias, line_comment]", "[6,\"double\",\"see!\",\"lcc\"]\n"),
        (".a.b = .a.c | .a.p = .a.b | .a.p | [line, style, alias, line_comment]", "[6,\"single\",\"see\",\"lcc\"]\n"),
        (".a.b = .a.em | .a.b.z = 1 | .a.b | [line, style, line_comment]", "[4,\"\",\"lcem\"]\n"),
        (".a.p = (.a | .c) | .a.p | [line, style, line_comment]", "[6,\"double\",\"lcc\"]\n"),
        (".a + {\"z\": 1} | .b = .z | .b | [line, style, anchor, alias, line_comment]", "[4,\"\",\"ab\",\"1\",\"lcb\"]\n"),
        (".a | .b = . | .b.c | [line, style, line_comment]", "[5,\"double\",\"lcc\"]\n"),
        (". = .a.c | [line, column, anchor, style, line_comment, head_comment]", "[1,1,\"\",\"double\",\"lcc\",\"hdoc\"]\n"),
        (". = .d.fseq | map(.) | style", "\"flow\"\n"),
        (".a |= (.b = .c) | .a.b | [line, anchor, style, line_comment]", "[4,\"ab\",\"single\",\"lcc\"]\n"),
        (".a + .d | .e = \"lit\" | .e | [line, style, anchor, alias, line_comment]", "[15,\"single\",\"ade\",\"lit\",\"lcde\"]\n"),
        (".a.new[0] = .a.c | .a.new[0] | line", "0\n"),
        (".a.b = (.a.c + \"!\") | .a.b | [line, anchor]", "[4,\"ab\"]\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(f, DOC, JSON)?;
        assert_eq!((code, out.as_str()), (0, exp), "`{f}`: {err:?}");
    }
    for f in [".a.b = .d | del(.a.b[] | select(line < 16))", ".a + .d | del(.[] | select(line < 14))", ".a + .d | .e = \"lit\" | del(.e | select(line == 0))"] {
        let (out, err, code) = run_yq_stdin_with_stderr(f, DOC, JSON)?;
        assert_eq!((code, out.as_str()), (1, ""), "{f}: {err}");
        assert!(err.contains("cannot select what to write by line or column here"), "{f}: {err}");
    }
    let (out, code) = run_jq_stdin(".a + .d | .e | [line, style, line_comment]", "{\"a\":{\"b\":1},\"d\":{\"e\":\"x\"}}", &["-c"])?;
    assert_eq!((code, out.as_str()), (0, "[0,\"\",\"\"]\n"));
    Ok(())
}
