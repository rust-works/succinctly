//! #4712: node metadata through variables, computed and built right-hand sides of `+`, `+=` and `=`.
//! Every expectation was captured live from pinned yq v4.53.3; a refusal is where yq selects.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
/// No alias: a document with one keeps the older route (see `limitations.md`).
const DOC: &str = "# hdoc\nx: 1\na:\n  # hb\n  b: &ab 'bee' # lcb\n  c: &ac \"see\" # lcc\n  p: plain\n  num: &anum 42 # lcn\n  al: 7 # lcal\n  n: ~\n  em: {} # lcem\nd:\n  # hdb\n  b: &adb \"dbee\" # lcdb\n  # hde\n  'e': &ade 'eee' # lcde\n  nest:\n    k: &adk 'val' # lcdk\n  fseq: &af [1, 2] # lcf\nf:\n  g: &afg \"gee\" # lcfg\narr1:\n  # h0\n  - &a0 'zero' # lc0\n  # fc0\n\n  # h1\n  - &a1 \"one\" # lc1\n  # fc1\n\n  - plain1\narr2:\n  # h2\n  - &a2 \"two\" # lc2\n  - k: &ak 'v' # lck\narr3:\n  - &a3 'three' # lc3\n";

#[test]
#[rustfmt::skip]
fn computed_and_bound_rhs_metadata_4712() -> Result<()> {
    for &(f, exp) in &[
        (".d as $x | .a + $x | .e | [line,column,style,anchor,line_comment]", "[15,8,\"single\",\"ade\",\"lcde\"]\n"), (".d as $x | .a.new = $x | .a.new | [line,style,anchor,line_comment]", "[0,\"\",\"\",\"\"]\n"),
        (".arr2 as $x | .arr1 += $x | .arr1[3] | [line,style,anchor,line_comment,head_comment]", "[33,\"double\",\"a2\",\"lc2\",\"h2\"]\n"), (".d as $x | .a.p = $x.e | .a.p | [line,style,anchor,alias,line_comment]", "[6,\"single\",\"\",\"eee\",\"lcde\"]\n"),
        (".d as $x | del(.d) | .a + $x | .e | [line,style,anchor,line_comment]", "[15,\"single\",\"ade\",\"lcde\"]\n"), (".d as $x | .d.e = \"new\" | .a + $x | .e | [line,style,anchor,line_comment]", "[15,\"single\",\"ade\",\"lcde\"]\n"),
        (".d as $x | .f as $y | .a = $x + $y | .a | [(.e|line), (.g|line), (.b|line)]", "[15,20,13]\n"), (".d as $x | $x | .b = 5 | .b | [line,style,anchor,line_comment]", "[13,\"\",\"adb\",\"lcdb\"]\n"),
        ("(.a + .d) as $x | $x.e | [line,style,anchor,line_comment]", "[15,\"single\",\"ade\",\"lcde\"]\n"), ("(.a | del(.b)) as $x | $x | map(line)", "[5,6,7,8,9,10]\n"),
        ("(.arr1 | del(.[0]) | .[0]) as $x | $x | [line,style]", "[27,\"double\"]\n"), ("(.d | .new = 5) as $x | $x.new | [line,style,anchor,line_comment]", "[0,\"\",\"\",\"\"]\n"),
        (".a.p = .a.c | .a as $x | $x.p | [line,style,anchor,line_comment]", "[6,\"double\",\"\",\"lcc\"]\n"), (".a.p = .a.c + \"!\" | .a.p | [line,style,anchor,line_comment]", "[6,\"double\",\"\",\"lcc\"]\n"),
        (".a.b = (.a.num + 1) | .a.b | [line,style,anchor,alias,line_comment]", "[4,\"\",\"ab\",\"43\",\"lcn\"]\n"), (".a.b = (1 + .a.num) | .a.b | [line,style,anchor,alias,line_comment]", "[4,\"\",\"ab\",\"43\",\"lcb\"]\n"),
        (".a.p = (.a.p + .a.c) | .a.p | [line,style,anchor,alias,line_comment]", "[6,\"\",\"\",\"plainsee\",\"\"]\n"), (".a.b = (.arr1 | length) | .a.b | [line,style,anchor,alias,line_comment]", "[4,\"\",\"ab\",\"3\",\"lcb\"]\n"),
        (".a.p = (.zz // \"x\") | .a.p | [line,style,anchor,alias,line_comment]", "[6,\"\",\"\",\"x\",\"\"]\n"), (".a.p = (.a.n // .d.e) | .a.p | [line,style,anchor,line_comment]", "[6,\"single\",\"\",\"lcde\"]\n"),
        (".zz += .d | .zz.e | key | [line,style,head_comment]", "[15,\"single\",\"hde\"]\n"), (".a.n += .d.e | .a.n | [line,column,style,anchor,line_comment]", "[9,6,\"single\",\"ade\",\"lcde\"]\n"),
        (".zz + .d | [line,style,anchor,line_comment]", "[13,\"\",\"\",\"\"]\n"), (".a + (.d | del(.b)) | .e | [line,style,anchor,line_comment]", "[15,\"single\",\"ade\",\"lcde\"]\n"),
        (".a.p = (.d | .new = \"q\") | .a.p | [(.new|line), (.e|line)]", "[0,15]\n"), (".f + (.a | pick([\"c\"])) | .c | [line,style,anchor,line_comment]", "[5,\"double\",\"ac\",\"lcc\"]\n"),
        (".a + (.d | sort_keys(.)) | .e | [line,style,anchor,line_comment]", "[15,\"single\",\"ade\",\"lcde\"]\n"), (".a.p = (.d | select(.b)) | .a.p.e | [line,style,anchor,line_comment]", "[15,\"single\",\"ade\",\"lcde\"]\n"),
        (".a + {\"z\": .d.e} | .z | key | [line,style,anchor,line_comment,head_comment]", "[0,\"\",\"\",\"\",\"\"]\n"), (".a + {\"z\": {\"w\": .d.e}} | .z.w | [line,style,anchor,line_comment]", "[15,\"single\",\"ade\",\"lcde\"]\n"),
        (".d.fseq = .d.fseq + [.a.c] | .d.fseq | [line,style,anchor,line_comment,(.[2]|line),(.[0]|line)]", "[18,\"flow\",\"af\",\"lcf\",5,18]\n"), (".a.p = {\"z\": .d.e, \"y\": .d} | .a.p.y | [line,style,(.b|line),(.b|style),(.b|anchor),(.b|line_comment),(.fseq|line),(.fseq|style),(.fseq[0]|line),(.nest.k|line)]", "[0,\"\",0,\"double\",\"adb\",\"lcdb\",0,\"flow\",18,0]\n"),
        (".arr1 + .arr2[0] | .[3] | [line,style,anchor,line_comment]", "[33,\"single\",\"a2\",\"lc2\"]\n"), (".d.fseq + .a.c | .[2] | [line,style,anchor]", "[5,\"\",\"ac\"]\n"),
        (".arr1 += [.a.c, .d] | .arr1 | [(.[3]|line),(.[3]|style),(.[4]|line),(.[4].e|line)]", "[5,\"double\",13,15]\n"), (".d as $x | .a.b = $x | .a.b.e | [line,style,anchor,line_comment]", "[15,\"single\",\"ade\",\"lcde\"]\n"),
        (".d as $x | .d.e = \"new\" | .a = $x | .a.e | [line,style,anchor,line_comment]", "[15,\"single\",\"ade\",\"lcde\"]\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(f, DOC, JSON)?;
        assert_eq!((code, out.as_str()), (0, exp), "`{f}`: {err:?}");
    }
    // #9645: a write that selects by position among copied or computed nodes is refused, never guessed.
    let block = "x: &k 1\na:\n  b: 1\n  c: 2\nd: 5\ns:\n  - 1\n  - 2\n";
    for (doc, f) in [
        (DOC, ".d as $x | .a + $x | del(.[] | select(line > 14))"),
        (DOC, ".arr2 as $x | .arr1 = $x | del(.arr1[] | select(line == 0))"),
        (DOC, ".a.p = {\"u\": .d.e, \"w\": .d.b} | del(.a.p[] | select(line == 0))"),
        (block, ".s += [1 + .d] | (.s[] | select(line == 0)) |= 9"),
        (block, ".zz += (1 + .d) | (.[] | select(line == 0)) |= 9"),
        (block, ".zz += (1 + .d) | del(.[] | select(line == 0))"),
        (block, ".s += [.nope // 5] | del(.s[] | select(line == 0))"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(f, doc, JSON)?;
        assert_eq!((code, out.as_str()), (1, ""), "{f}: {err}");
        assert!(err.contains("cannot select what to write by line or column here"), "{f}: {err}");
    }
    // A write through an alias or a merged member reaches the anchor's node. yq has no `def`: that
    // row is its answer to the same write spelled out.
    let shared = "x: &x [1, 2]\ny: *x\nq: 'cue'\nm: &m {p: 1}\nl: [0, *m, {k: 3}]\nn:\n  0x1: *x\n";
    for (doc, f, exp) in [
        (shared, ".q as $x | .y[0] = $x | .x | [., style]", "[[\"cue\",2],\"flow\"]\n"),
        (shared, ".q as $x | .b = .y | .b[0] = $x | .x | [., style]", "[[\"cue\",2],\"flow\"]\n"),
        (shared, ".q as $x | del(.l[0]) | .l[0].p = $x | .m | [., style]", "[{\"p\":\"cue\"},\"flow\"]\n"),
        (shared, ".q as $x | .n[0x1][0] = $x | .x | [., style]", "[[\"cue\",2],\"flow\"]\n"),
        (shared, ".q as $x | def w: .y[0] = $x; w | .x | [., style]", "[[\"cue\",2],\"flow\"]\n"),
        ("x: &x [1, 2]\nl: [0, *x]\nq: 'cue'\n", ".q as $x | .l.\"+1\"[0] = $x | .x | [., style]", "[[\"cue\",2],\"flow\"]\n"),
        ("m: &m {p: 1}\nn:\n  <<: *m\nq: 'cue'\n", ".q as $x | .n.p = $x | .m | [.p, style]", "[\"cue\",\"flow\"]\n"),
    ] {
        let args = ["-o=json", "-I=0", "--jq-extensions"];
        let (out, err, code) = run_yq_stdin_with_stderr(f, doc, &args)?;
        assert_eq!((code, out.as_str()), (0, exp), "{f}: {err}");
    }
    let (out, code) = run_jq_stdin(".d as $x | .a + $x | .e | [line, style]", "{\"a\":{\"b\":1},\"d\":{\"e\":\"x\"}}", &["-c"])?;
    assert_eq!((code, out.as_str()), (0, "[0,\"\"]\n"));
    Ok(())
}
