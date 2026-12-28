//! #4712: node metadata through `reverse`, slices, case functions and scalar results on the right of
//! `=`, `+` and `+=`. Every row was captured live from yq v4.53.3; a refusal is where yq selects.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
const DOC: &str = "x: 1\na:\n  b: &ab 'bee' # lcb\n  c: &ac \"see\" # lcc\n  p: plain\n  num: &anum 42 # lcn\n  n: ~\nd:\n  e: &ade 'eee' # lcde\n  fseq: &af [1, 2] # lcf\narr1:\n  - &a0 'zero' # lc0\n  - &a1 \"one\" # lc1\n  - plain1\narr2:\n  - &a2 \"two\" # lc2\n  - k: &ak 'v' # lck\n";

#[test]
#[rustfmt::skip]
fn rebuilt_rhs_metadata_4712() -> Result<()> {
    for &(f, exp) in &[
        (".arr1 + (.arr2 | reverse) | .[4] | [line,column,style,anchor,line_comment]", "[16,5,\"double\",\"a2\",\"lc2\"]"),
        (".arr1 += (.arr2 | reverse) | .arr1[4] | [line,column,style,anchor,line_comment]", "[16,5,\"double\",\"a2\",\"lc2\"]"),
        (".a.p = (.d.fseq | reverse) | .a.p | [line,column,style,anchor,line_comment]", "[5,6,\"flow\",\"\",\"lcf\"]"),
        (".a.p = (.d.fseq | reverse) | .a.p[0] | [line,column,style,anchor,line_comment]", "[10,17,\"\",\"\",\"\"]"),
        (".d.fseq = (.d.fseq | reverse) | .d.fseq | [line,column,style,anchor,line_comment]", "[10,9,\"flow\",\"af\",\"lcf\"]"),
        (".arr1 as $x | .arr2 + ($x | reverse) | .[4] | [line,column,style,anchor,line_comment]", "[12,5,\"single\",\"a0\",\"lc0\"]"),
        (".arr1 as $x | .arr2 + $x[1:] | .[2] | [line,column,style,anchor,line_comment]", "[13,5,\"double\",\"a1\",\"lc1\"]"),
        (".arr1 as $x | .arr2 += $x[1:] | .arr2[2] | [line,column,style,anchor,line_comment]", "[13,5,\"double\",\"a1\",\"lc1\"]"),
        (".arr1 as $x | .a.p = $x[1:] | .a.p[0] | [line,column,style,anchor,line_comment]", "[13,5,\"double\",\"a1\",\"lc1\"]"),
        (".arr1 as $x | .arr1[0] = 7 | .arr2 + $x[0:1] | .[2] | [line,column,style,anchor,line_comment]", "[12,5,\"single\",\"a0\",\"lc0\"]"),
        (".arr2 + .arr1[-2:-1] | .[2] | [line,column,style,anchor,line_comment]", "[13,5,\"double\",\"a1\",\"lc1\"]"),
        (".arr2 + .arr1[-9:1] | .[2] | [line,column,style,anchor,line_comment]", "[12,5,\"single\",\"a0\",\"lc0\"]"),
        (".arr2 + .arr1[1:9] | .[3] | [line,column,style,anchor,line_comment]", "[14,5,\"\",\"\",\"\"]"),
        (".arr2 + (.arr1 | reverse | .[1:]) | .[2] | [line,column,style,anchor,line_comment]", "[13,5,\"double\",\"a1\",\"lc1\"]"),
        (".a.p = .d.fseq[1:] | .a.p | [line,column,style,anchor,line_comment]", "[5,6,\"\",\"\",\"\"]"),
        (".a.b = .arr1[1:] | .a.b | [line,column,style,anchor,line_comment]", "[3,6,\"\",\"ab\",\"lcb\"]"),
        (".a.new = (.a.c | upcase) | .a.new | [line,column,style,anchor,line_comment]", "[0,0,\"double\",\"\",\"\"]"),
        (".a.num = (.a.c | downcase) | .a.num | [line,column,style,anchor,line_comment]", "[6,8,\"double\",\"anum\",\"lcn\"]"),
        (".arr1 + (.a.c | upcase) | .[3] | [line,column,style,anchor,line_comment]", "[0,0,\"single\",\"\",\"\"]"),
        (".arr1 + [.a.c | trim] | .[3] | [line,column,style,anchor,line_comment]", "[0,0,\"double\",\"\",\"\"]"),
        (".arr1 + (.a.num == 42) | .[3] | [line,column,style,anchor,line_comment]", "[0,0,\"single\",\"\",\"\"]"),
        (".a + {\"z\": (.d.e | upcase)} | .z | [line,column,style,anchor,line_comment]", "[0,0,\"single\",\"\",\"\"]"),
        (".a.p = .a.c[1:] | .a.p | [line,column,style,anchor,line_comment]", "[5,6,\"double\",\"\",\"\"]"),
        (".a.p = (.a.c | upcase) | .a.p | [line,style,anchor,alias,line_comment]", "[5,\"double\",\"\",\"SEE\",\"\"]"),
        (".a.b = (.a.c | upcase) | .a.b | [line,style,anchor,alias,line_comment]", "[3,\"single\",\"ab\",\"SEE\",\"lcb\"]"),
        (".a.p = ((.a.c | upcase) + \"!\") | .a.p | [line,style,anchor,alias,line_comment]", "[5,\"double\",\"\",\"SEE!\",\"\"]"),
        (".a.c as $x | .a.p = ($x | trim) | .a.p | [line,style,anchor,alias,line_comment]", "[5,\"double\",\"\",\"see\",\"\"]"),
        (".a.b = (.a.c | sub(\"e\"; \"x\")) | .a.b | [line,style,anchor,alias,line_comment]", "[3,\"single\",\"ab\",\"sxx\",\"lcb\"]"),
        (".a.b = (.arr1 | join(\"-\")) | .a.b | [line,style,anchor,alias,line_comment]", "[3,\"single\",\"ab\",\"zero-one-plain1\",\"lcb\"]"),
        (".a.b = (.a.num == 42) | .a.b | [line,style,anchor,alias,line_comment]", "[3,\"\",\"ab\",\"true\",\"lcb\"]"),
        (".a.b = (.a.num > 3 and true) | .a.b | [line,style,anchor,alias,line_comment]", "[3,\"\",\"ab\",\"true\",\"lcb\"]"),
        (".a.b = (.a.num == 1 or false) | .a.b | [line,style,anchor,alias,line_comment]", "[3,\"\",\"ab\",\"false\",\"lcb\"]"),
        (".a.b = (.a.c | not) | .a.b | [line,style,anchor,alias,line_comment]", "[3,\"\",\"ab\",\"false\",\"lcb\"]"),
        (".a.b = (.d | has(\"e\")) | .a.b | [line,style,anchor,alias,line_comment]", "[3,\"\",\"ab\",\"true\",\"lcb\"]"),
        (".a.b = (.a.c | contains(\"e\")) | .a.b | [line,style,anchor,alias,line_comment]", "[3,\"\",\"ab\",\"true\",\"lcb\"]"),
        (".a.num = (.a.c | test(\"e\")) | .a.num | [line,style,anchor,alias,line_comment]", "[6,\"\",\"anum\",\"true\",\"lcn\"]"),
        (".arr2 as $x | .a.p = $x[1:] | .a.p[0].k | [line,style,anchor]", "[17,\"single\",\"ak\"]"),
        (".a.b = (.a.c | upcase) | del(.a[] | select(line == 3)) | .a | keys", "[\"c\",\"p\",\"num\",\"n\"]"),
        (".a.n += (.a.c | upcase) | del(.a[] | select(line == 3)) | .a | keys", "[\"c\",\"p\",\"num\",\"n\"]"),
        (".a.n += (.a.num == 42) | del(.a[] | select(line == 3)) | .a | keys", "[\"c\",\"p\",\"num\",\"n\"]"),
        (".a.n += (.a.c | sub(\"e\"; \"x\")) | (.a[] | select(line == 7)) = 1 | .a.n", "1"),
        (".a.n += (.arr1 | join(\"-\")) | (.a[] | select(line == 5)) = 1 | .a.p", "1"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(f, DOC, JSON)?;
        assert_eq!((code, out.trim_end()), (0, exp), "`{f}`: {err}");
    }
    Ok(())
}

/// #9645: a write that selects by position among nodes these built is still refused, never guessed.
#[test]
fn a_write_among_rebuilt_rhs_nodes_is_refused_4712() -> Result<()> {
    let block = "x: &k 1\na:\n  b: 1\n  c: 2\nd: 5\ns:\n  - 1\n  - 2\ne: []\nq: \"Str\"\n";
    for (doc, f) in [
        (DOC, ".a.n += .d | (.a[] | select(line < 3)) |= 9"),
        (
            DOC,
            ".a.n += (.arr1 | reverse) | del(.a.n[] | select(line == 0))",
        ),
        (
            DOC,
            ".a.p = .arr1[1:] | .a.p[5] = 1 | del(.a.p[5] | select(line == 0))",
        ),
        (block, ".s += (.q | upcase) | del(.s[] | select(line == 0))"),
        (
            block,
            ".a.p = (.s | reverse) | del(.a.p[] | select(line == 0))",
        ),
        (block, ".a.p = .s[1:] | del(.a.p[] | select(line == 0))"),
        (block, ".zz += (.q | trim) | del(.[] | select(line == 0))"),
        (
            block,
            r#".a + {"z": (.q | upcase)} | del(.[] | select(line == 0))"#,
        ),
        (
            block,
            r#".a.p = {"k": (.q | downcase)} | del(.a.p[] | select(line == 0))"#,
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(f, doc, JSON)?;
        assert_eq!((code, out.as_str()), (1, ""), "{f}: {err}");
        assert!(
            err.contains("cannot select what to write by line or column here"),
            "{f}: {err}"
        );
    }
    Ok(())
}
