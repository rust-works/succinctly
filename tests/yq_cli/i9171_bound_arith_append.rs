//! #9171 (part 7): presentation across variable-bound sequence appends, bound scalar/collection
//! arithmetic, slice-element arithmetic, and mixed node/computed stage streams (live yq v4.53.3
//! captures + `-o=json` read-back + anchor soundness).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o", "json", "-I0"];
const DOC: &str = concat!(
    "a: [\"x\"]\na2: &aa [\"x\", # c1\n] # ca\ne: [] # ce\n",
    "n: 5 # nc\ns: \"hi\" # sc\nsq: 'lo' # sqc\nts: !Tag \"hi\" # tsc\n",
    "an: &an 5 # anc\nal: *an # alc\nm: {a: \"1\", # ac\n} # mc\nb: {n: 99, # bnc\n}\n",
    "arr:\n  - 1 # one\n  - \"two\" # two\n  - 'three' # three\n",
    "barr:\n  - 1 # one\n  - \"two\" # two\n  - &b3 3 # three\n  - *b3 # four\n",
);

fn check_cases(input: &str, prefix: &str, cases: &str) -> Result<()> {
    for line in cases.lines().filter(|l| !l.is_empty()) {
        let (flt, want) = line.split_once(" => ").expect("case separator");
        let want = format!("{prefix}{}\n", want.replace("\\n", "\n"));
        let (got, code) = run_yq_stdin(flt, input, &[])?;
        assert_eq!((got.as_str(), code), (want.as_str(), 0), "`{flt}`");
        assert_eq!(run_yq_stdin(".", &want, JSON)?.1, 0, "`{flt}` read-back");
    }
    Ok(())
}

#[test]
fn test_bound_arith_append_and_mixed_streams_9171() -> Result<()> {
    check_cases(
        DOC,
        "",
        r#"
.a as $x | $x + "z" => ["x", "z"]
.a2 as $x | $x + "z" => &aa ["x", # c1\n  "z"] # ca
.a2 as $x | $x + .sq => &aa ["x", # c1\n  "lo", # sqc\n] # ca
.a2 as $x | [$x + [.ts]] => - &aa ["x", # c1\n  !Tag "hi", # tsc\n] # ca
.e as $x | $x + "z" => - z
.arr[1:] as $s | $s + "z" => - "two" # two\n- 'three' # three\n- "z"
.arr[1:3] as $s | $s[1:] => - 'three' # three
.arr[1:] as $s | $s[1:] as $t | $t + "z" => - 'three' # three\n- 'z'
. as $d | $d.arr[1:] => - "two" # two\n- 'three' # three
.an as $v | [$v + 1] => - &an 6 # anc
.n as $v | {"k": ($v + 1)} => k: 6 # nc
.n as $v | .s as $v | [$v + "!"] => - "hi!" # sc
.n as $v | ($v + 1) as $w | [$w + 2] => - 8 # nc
.n as $v | [$v + 1, $v + 2] => - 6 # nc\n- 7 # nc
.missing as $v | [$v + .n] => - 5 # nc
.arr[1:] as $s | [$s[0] + .arr[0]] => - "two1" # two
.arr[1:] as $s | [$s[-1] + "!"] => - 'three!' # three
.arr[1:2] as $s | [$s[1] + "!"] => - '!'
[(.n, 1) | select(true)] => - 5 # nc\n- 1
.n as $v | .s as $w | [($v, $w) + 0] => - 5 # nc\n- "hi0" # sc
.n as $v | .b | [$v + .n] => - 104 # nc
.s as $k | {($k): 1} => "hi": 1 # sc
.n as $v | [$v // 0] => - 5 # nc
"#,
    )?;
    let sm = "a: [\"x\"]\na2: &aa [\"x\", # c1\n] # ca\ns: 'y' # cs\nn: 5 # nc\nm: {a: \"1\", # ac\n} # mc\n";
    check_cases(
        sm,
        sm,
        r#"
.a as $x | .c = $x + "z" => c: ["x", "z"]
.a as $x | .c = $x + ["z"] => c: ["x", z]
.a2 as $x | .c = $x + .s => c: ["x", # c1\n  "y", # cs\n] # ca
.a as $x | .b = 1 | .c = $x + "z" => b: 1\nc: ["x", "z"]
.n as $v | .c = ($v + 1) + 2 => c: 8 # nc
.m as $v | .n as $y | .c = $v + {"k": $y} => c: {a: "1", # ac\n  k: 5, # nc\n} # mc
.missing as $x | .c = $x + "z" => c: z
"#,
    )?;
    check_cases(
        "a: [\"x\"]\nm: {a: 1}\ns: k\n",
        "",
        r#"
.a as $x | .a = $x + "z" => a: ["x", "z"]\nm: {a: 1}\ns: k
.s as $x | .s = $x + "z" => a: ["x"]\nm: {a: 1}\ns: kz
.a as $x | .c = $x + [$x] => a: ["x"]\nm: {a: 1}\ns: k\nc:\n  - x\n  - - x
.m as $v | .s as $k | .c = $v + {($k): 2} => a: ["x"]\nm: {a: 1}\ns: k\nc:\n  a: 1\n  k: 2
"#,
    )?;
    for (inp, case) in [
        (
            "arr:\n  - 1 # one\n  - \"two\" # two\n",
            r#".arr as $x | .arr[0] = 9 | .c = $x + "z" => arr:\n  - 9 # one\n  - "two" # two\nc:\n  - 1\n  - two\n  - z"#,
        ),
        (
            "n: 5 # nc\nb: 0\n",
            ".n as $x | (.n, .b) = $x + 1 => n: 6 # nc\\nb: 6",
        ),
        (
            "n: 5 # nc\n",
            "[(.n, (keys[])) | select(true)] => - 5 # nc\\n- n",
        ),
        ("p: 1\n", ".p as $v | [$v] as $y | [$y] => - - 1"),
    ] {
        check_cases(inp, "", case)?;
    }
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
    Ok(())
}
