//! #9171 (part 7): presentation across variable-bound sequence appends, bound scalar/collection
//! arithmetic, slice-element arithmetic, and mixed node/computed stage streams (live yq v4.53.3
//! captures + `-o=json` read-back + anchor soundness).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o", "json", "-I0"];
const DOC: &str = concat!(
    "a: [\"x\"]\na2: &aa [\"x\", # c1\n] # ca\ne: [] # ce\n",
    "n: 5 # nc\np: +5 # pc\nf: 1.50 # fc\nf2: 2.0 # f2c\n",
    "s: \"hi\" # sc\nsq: 'lo' # sqc\nts: !Tag \"hi\" # tsc\n",
    "bn: !!binary aGk= # bn\nmg: !!merge \"<<\" # mg\n",
    "an: &an 5 # anc\nal: *an # alc\nz: null # zc\nzt: ~ # ztc\n",
    "m: {a: \"1\", # ac\n} # mc\nbm:\n  a: \"1\" # ac\n  b: 2 # bc\n",
    "b: {n: 99, # bnc\n}\n",
    "arr:\n  - 1 # one\n  - \"two\" # two\n  - 'three' # three\n",
    "barr:\n  - 1 # one\n  - \"two\" # two\n  - &b3 3 # three\n  - *b3 # four\n",
);

fn ok(input: &str, filter: &str, want: &str) -> Result<()> {
    let (got, code) = run_yq_stdin(filter, input, &[])?;
    assert_eq!((got.as_str(), code), (want, 0), "`{filter}`");
    assert_eq!(run_yq_stdin(".", want, JSON)?.1, 0, "`{filter}` read-back");
    Ok(())
}

fn check_cases(input: &str, cases: &str) -> Result<()> {
    for line in cases.lines().filter(|l| !l.is_empty()) {
        let (flt, want) = line.split_once(" => ").expect("case separator");
        ok(input, flt, &format!("{}\n", want.replace("\\n", "\n")))?;
    }
    Ok(())
}

#[test]
fn test_bound_sequence_append_and_assign_9171() -> Result<()> {
    check_cases(
        DOC,
        r#"
.a as $x | $x + "z" => ["x", "z"]
.a as $x | [$x + "z"] => - ["x", "z"]
.a as $x | $x + ["z"] => ["x", z]
.a as $x | [$x + ["z"]] => - ["x", z]
.a2 as $x | $x + "z" => &aa ["x", # c1\n  "z"] # ca
.a2 as $x | [$x + "z"] => - &aa ["x", # c1\n  "z"] # ca
.a2 as $x | $x + .sq => &aa ["x", # c1\n  "lo", # sqc\n] # ca
.a2 as $x | [$x + [.ts]] => - &aa ["x", # c1\n  !Tag "hi", # tsc\n] # ca
.e as $x | $x + "z" => - z
.arr[1:] as $s | $s + "z" => - "two" # two\n- 'three' # three\n- "z"
.arr[1:3] as $s | $s[1:] => - 'three' # three
.arr[1:] as $s | $s[1:] as $t | $t + "z" => - 'three' # three\n- 'z'
"#,
    )?;
    let sm = "a: [\"x\"]\na2: &aa [\"x\", # c1\n] # ca\ns: 'y' # cs\nn: 5 # nc\nm: {a: \"1\", # ac\n} # mc\n";
    for line in r#"
.a as $x | .c = $x + "z" => c: ["x", "z"]
.a as $x | .c = ($x + "z") => c: ["x", "z"]
.a as $x | .c = $x + ["z"] => c: ["x", z]
.a2 as $x | .c = $x + "z" => c: ["x", # c1\n  "z"] # ca
.a2 as $x | .c = $x + .s => c: ["x", # c1\n  "y", # cs\n] # ca
.a as $x | .b = 1 | .c = $x + "z" => b: 1\nc: ["x", "z"]
.n as $v | .c = $v + 1 => c: 6 # nc
.n as $v | .c = ($v + 1) + 2 => c: 8 # nc
.m as $v | .n as $y | .c = $v + {"k": $y} => c: {a: "1", # ac\n  k: 5, # nc\n} # mc
.missing as $x | .c = $x + "z" => c: z
"#
    .lines()
    .filter(|l| !l.is_empty())
    {
        let (flt, tail) = line.split_once(" => ").expect("case separator");
        ok(sm, flt, &format!("{sm}{}\n", tail.replace("\\n", "\n")))?;
    }
    check_cases(
        "a: [\"x\"]\nm: {a: 1}\ns: k\n",
        r#"
.a as $x | .a = $x + "z" => a: ["x", "z"]\nm: {a: 1}\ns: k
.a as $x | .c = $x + [$x] => a: ["x"]\nm: {a: 1}\ns: k\nc:\n  - x\n  - - x
.m as $v | .s as $k | .c = $v + {($k): 2} => a: ["x"]\nm: {a: 1}\ns: k\nc:\n  a: 1\n  k: 2
"#,
    )?;
    let arr = "arr:\n  - 1 # one\n  - \"two\" # two\n";
    let w = "arr:\n  - 9 # one\n  - \"two\" # two\nc:\n  - 1\n  - two\n  - z\n";
    ok(arr, r#".arr as $x | .arr[0] = 9 | .c = $x + "z""#, w)?;
    let mt = "n: 5 # nc\nb: 0\n";
    ok(mt, ".n as $x | (.n, .b) = $x + 1", "n: 6 # nc\nb: 6\n")
}

#[test]
fn test_bound_arith_slice_and_mixed_streams_9171() -> Result<()> {
    check_cases(
        DOC,
        r#"
.n as $v | [$v + 1] => - 6 # nc
.n as $v | [$v / 2] => - 2.5 # nc
.n as $v | [$v + 0] => - 5 # nc
.p as $v | [$v + 0] => - 5 # pc
.f as $v | [$v + 0] => - 1.5 # fc
.f2 as $v | [$v + 0] => - !!float 2 # f2c
.s as $v | [$v + "!"] => - "hi!" # sc
.sq as $v | [$v + "!"] => - 'lo!' # sqc
.ts as $v | [$v + "!"] => - !Tag "hi!" # tsc
.bn as $v | [$v + ""] => - !!str aGk= # bn
.mg as $v | [$v + ""] => - !!str "<<" # mg
.an as $v | [$v + 1] => - &an 6 # anc
.n as $v | {"k": ($v + 1)} => k: 6 # nc
.n as $v | .s as $w | [$v + $w] => - 5hi # nc
.s as $v | .n as $w | [$v + $w] => - "hi5" # sc
.n as $v | .s as $v | [$v + "!"] => - "hi!" # sc
.n as $v | ($v + 1) as $w | [$w + 2] => - 8 # nc
.n as $v | [$v + 1, $v + 2] => - 6 # nc\n- 7 # nc
. as $d | [$d.n + 1] => - 6 # nc
.m as $v | [$v + {}] => - {a: "1", # ac\n} # mc
.bm as $v | [$v + {}] => - a: "1" # ac\n  b: 2 # bc
.m as $v | $v + {} => {a: "1", # ac\n} # mc
.m as $v | [$v + {"c": 3}] => - {a: "1", # ac\n  c: 3} # mc
.z as $v | [$v + 1] => - 1
.z as $v | [$v + .n] => - 5 # nc
.z as $v | [$v - .n] => - 5 # nc
.zt as $v | [$v + .n] => - 5 # nc
.missing as $v | [$v + .n] => - 5 # nc
.arr[1:] as $s | [$s[0] + .arr[0]] => - "two1" # two
.arr[1:] as $s | [$s[-1] + "!"] => - 'three!' # three
.arr[1:2] as $s | [$s[1] + "!"] => - '!'
.arr[1:] as $s | $s[1:] as $t | [$t[0] + "!"] => - 'three!' # three
[(.n, 1) | select(true)] => - 5 # nc\n- 1
[(1, .n) | select(true)] => - 1\n- 5 # nc
[(.n, 1, .s) | select(. != 1)] => - 5 # nc\n- "hi" # sc
[(.n, .missing, 1) | select(true)] => - 5 # nc\n- null\n- 1
[(.n, 1) | .] => - 5 # nc\n- 1
[(.n, 1) | select(true)] | [.[]] => - 5 # nc\n- 1
{"k": [(.n, 1) | select(true)]} => k:\n  - 5 # nc\n  - 1
.n as $v | [($v, 1) | select(true)] => - 5 # nc\n- 1
.n as $v | .s as $w | [($v, $w) + 0] => - 5 # nc\n- hi0
.n as $v | .b | [$v + .n] => - 104
.s as $k | {($k): 1} => hi: 1
.n as $v | [$v // 0] => - 5 # nc
"#,
    )?;
    let (k, kw) = ("[(.n, (keys[])) | select(true)]", "- 5 # nc\n- n\n");
    ok("n: 5 # nc\n", k, kw)?;
    ok("p: 1\n", ".p as $v | [$v] as $y | [$y]", "- - 1\n")?;
    for (flt, bad, want_json) in [
        (".al as $v | [$v + 1]", "*an", "[6]\n"),
        (".an as $u | .al as $v | [$u, $v + 1]", "*an", "[5,6]\n"),
        (r#".barr[3:] as $x | $x + "w""#, "*b3", "[3,\"w\"]\n"),
    ] {
        let (yaml, code) = run_yq_stdin(flt, DOC, &[])?;
        assert_eq!(code, 0, "`{flt}`");
        assert!(!yaml.contains(bad), "dangling `{bad}`: {yaml:?}");
        assert_eq!(run_yq_stdin(".", &yaml, JSON)?, (want_json.into(), 0));
    }
    for (flt, want) in [
        (r#".a as $x | [$x + "z"]"#, "[[\"x\",\"z\"]]\n"),
        ("[(.n, 1) | select(true)]", "[5,1]\n"),
    ] {
        assert_eq!(run_yq_stdin(flt, DOC, JSON)?, (want.into(), 0));
    }
    Ok(())
}
