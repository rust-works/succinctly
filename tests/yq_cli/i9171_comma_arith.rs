//! #9171 (part 9): arithmetic over comma streams collected into a sequence, both operands of a
//! two-sided product and the literal stages of `(a, b) | . + 1`, keeps the nodes yq v4.53.3 computes
//! each result on (live captures).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o", "json", "-I0"];
const DOC: &str = r#"n: 5 # nc
f: 1.50 # fc
s: 'hi' # sc
t: "yo" # tc
z: ~ # zc
g: &g !!int "7" # gc
c: !cu foo # cc
a: ["x", 'y'] # ac
b:
  - 1 # b1
  - "q" # bq
i:
  p: 'P' # pc
  q: 0x1F # qc
"#;

#[test]
fn test_comma_product_and_stage_arithmetic_keeps_nodes_9171() -> Result<()> {
    let cases = r#"
[(.n, .s) + (.f, .t)] => - 6.5 # nc\n- 5yo # nc\n- 'hi1.50' # sc\n- 'hiyo' # sc
[(.n, .f) * (1, 2)] => - 5 # nc\n- 10 # nc\n- 1.5 # fc\n- !!float 3 # fc
[(.n, .f) - (.n, 1)] => - 0 # nc\n- 4 # nc\n- -3.5 # fc\n- 0.5 # fc
[(.n, .f) / (.n, 2)] => - !!float 1 # nc\n- 2.5 # nc\n- 0.3 # fc\n- 0.75 # fc
[(1, .n) + (.f, 2)] => - 2.5\n- 3\n- 6.5 # nc\n- 7 # nc
[(.z, .n) - (.f, 1)] => - 1.50 # fc\n- 1\n- 3.5 # nc\n- 4 # nc
[(.g, .c) + ("a", .s)] => - &g !!str "7a" # gc\n- &g !!str "7hi" # gc\n- !cu fooa # cc\n- !cu foohi # cc
[(.a, .b) + (.b, ["k"])] => - ["x", 'y', 1, # b1\n  "q", # bq\n] # ac\n- ["x", 'y', k] # ac\n- - 1 # b1\n  - "q" # bq\n  - 1 # b1\n  - "q" # bq\n- - 1 # b1\n  - "q" # bq\n  - k
[((.n, .f), .g) + (1, 2)] => - 6 # nc\n- 7 # nc\n- 2.5 # fc\n- 3.5 # fc\n- &g !!int "8" # gc\n- &g !!int "9" # gc
[(.b[0], .b[1]) + ("a", "b")] => - 1a # b1\n- 1b # b1\n- "qa" # bq\n- "qb" # bq
[((.n, .f) + 1) * 2] => - 12 # nc\n- !!float 5 # fc
[(.s, .t) + "a" + "b"] => - 'hiab' # sc\n- "yoab" # tc
[(.n, .f) + (1, 2) + (3, 4)] => - 9 # nc\n- 10 # nc\n- 10 # nc\n- 11 # nc\n- 5.5 # fc\n- 6.5 # fc\n- 6.5 # fc\n- 7.5 # fc
[(.n, .f) + ((1, 2) * 2)] => - 7 # nc\n- 9 # nc\n- 3.5 # fc\n- 5.5 # fc
[.s, (.n, .f) + (1, 2), .t] => - 'hi' # sc\n- 6 # nc\n- 7 # nc\n- 2.5 # fc\n- 3.5 # fc\n- "yo" # tc
{"k": [(.n, .f) + (1, 2)], "j": .s} => k:\n  - 6 # nc\n  - 7 # nc\n  - 2.5 # fc\n  - 3.5 # fc\nj: 'hi' # sc
[.s] + [(.n, .f) + (1, 2)] => - 'hi' # sc\n- 6 # nc\n- 7 # nc\n- 2.5 # fc\n- 3.5 # fc
.i | [(.p, .q) + ("", .p)] => - 'P' # pc\n- 'PP' # pc\n- "0x1F" # qc\n- 0x1FP # qc
.n as $v | .f as $w | [($v, $w) + ($w, 1)] => - 6.5 # nc\n- 6 # nc\n- !!float 3 # fc\n- 2.5 # fc
[(.n, .f) | . + 1] => - 6 # nc\n- 2.5 # fc
[(.n, .f) | . + 1 | . * 2] => - 12 # nc\n- !!float 5 # fc
[(.n, .f) + 1 | . * 2] => - 12 # nc\n- !!float 5 # fc
[(.g, .n) | (. + 1)] => - &g !!int "8" # gc\n- 6 # nc
[(.s, .t) | . + "a"] => - 'hia' # sc\n- "yoa" # tc
[(.z, .n) | . + 1 | . + 2] => - 3\n- 8 # nc
[(.zz, .n) | . + 1] => - 1\n- 6 # nc
[(.n, 1, "x") | . + 0] => - 5 # nc\n- 1\n- x0
[(.n, .f) | . - 1, .s] => - 4 # nc\n- 0.5 # fc\n- 'hi' # sc
.i | [(.p, .q) | . + 1] => - 'P1' # pc\n- 0x20 # qc
{"k": [(.n, .f) | . + 1]} => k:\n  - 6 # nc\n  - 2.5 # fc
"#;
    for line in cases.lines().filter(|l| !l.is_empty()) {
        let (flt, want) = line.split_once(" => ").expect("case separator");
        let want = format!("{}\n", want.replace("\\n", "\n"));
        assert_eq!(run_yq_stdin(flt, DOC, &[])?, (want.clone(), 0), "`{flt}`");
        assert_eq!(run_yq_stdin(".", &want, JSON)?.1, 0, "`{flt}` read-back");
    }
    Ok(())
}

/// An alias whose computed value is not its anchor's, an operand yq drops (`.zz`), a stage that is
/// not `. OP literal` and a product past the replay's bound: the YAML reads back to the computed
/// values. yq writes `*x` for every alias copy, which reads back as another value than it computed.
#[test]
fn test_comma_arithmetic_outside_the_replay_keeps_values_9171() -> Result<()> {
    let doc = "a: &x 1 # ca\nb: *x # cb\nn: 5 # nc\nf: 2\n";
    for (flt, want) in [
        ("[(.a, .b) + (1, 2)]", "[2,3,2,3]\n"),
        ("[(.b, .a) | . + 1]", "[2,2]\n"),
        ("[(.n, .zz) + (.f, 1)]", "[7,6]\n"),
        ("[(.n, .f) | . + .]", "[10,4]\n"),
        ("[(.n, .f) | . + (1, 2)]", "[6,7,3,4]\n"),
    ] {
        assert_eq!(run_yq_stdin(flt, doc, JSON)?, (want.into(), 0), "`{flt}`");
        let (yaml, code) = run_yq_stdin(flt, doc, &[])?;
        assert_eq!(code, 0, "`{flt}`");
        let back = run_yq_stdin(".", &yaml, JSON)?;
        assert_eq!(back, (want.into(), 0), "`{flt}`: {yaml:?}");
    }
    let (left, right) = ([".n"; 17].join(", "), ["1"; 17].join(", "));
    let (yaml, code) = run_yq_stdin(&format!("[({left}) + ({right})] | length"), doc, &[])?;
    assert_eq!((yaml.as_str(), code), ("289\n", 0));
    let (yaml, code) = run_yq_stdin(&format!("[({left}) + ({right})]"), doc, &[])?;
    assert_eq!((yaml.lines().count(), code), (289, 0));
    Ok(())
}
