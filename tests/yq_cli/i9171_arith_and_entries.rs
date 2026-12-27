//! #9171 (part 8): built-collection/slice arithmetic stages, slice `to_entries`/`with_entries`
//! comment order, context-shifted `as` bindings, comma-branch arithmetic, and bare computed-key
//! comment deferral (live yq v4.53.3 captures + `-o=json` read-back + anchor soundness).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o", "json", "-I0"];
const DOC: &str = "# head\na: &x !!str hi # ca\nb:\n  # bh\n  p: 1 # cp\n  q: 'two' # cq\nc:\n  - 1 # c0\n  - \"two\" # c1\n  - 3 # c2\nz: ~ # cz\nn: 5 # cn\nbn: !!binary aGk= # bn\nmg: !!merge foo # mg\n";
const SHIFT: &str = "n: 5 # nc\ns: \"hi\" # sc\nb:\n  n: 99 # bnc\n  k: \"foo\" # bk\n  inner:\n    x: 7 # ix\narr:\n  - n: 10 # a0n\n    s: 'ten' # a0s\n";
const CK: &str = "s: \"q\" # s\nn: 5 # n\np: 5\nm: {x: 1} # cm\nem: {}\nbl: |-\n  x\na: &anc \"val\" # ca\nal: *anc # cal\n";

fn check_cases(input: &str, cases: &str) -> Result<()> {
    for line in cases.lines().filter(|l| !l.is_empty()) {
        let (flt, want) = line.split_once(" => ").expect("case separator");
        let want = format!("{}\n", want.replace("\\n", "\n"));
        let (got, code) = run_yq_stdin(flt, input, &[])?;
        assert_eq!((got.as_str(), code), (want.as_str(), 0), "`{flt}`");
        assert_eq!(run_yq_stdin(".", &want, JSON)?.1, 0, "`{flt}` read-back");
    }
    Ok(())
}

#[test]
fn test_built_slice_arith_entries_shifted_as_and_computed_key_9171() -> Result<()> {
    check_cases(
        DOC,
        r#"
[.c[]] | [.[0] + .[2]] => - 4 # c0
[.c[]] | [.[0] + 1] | [.[0] + 10] => - 12 # c0
[.c[]] | {"k": (.[0] + 1)} => k: 2 # c0
{"p": .b.p, "q": .b.q} | [.p + 1, .q + "!"] => - 2 # cp\n- 'two!' # cq
{"p": .b.p, "q": .b.q} | {"x": (.p + 1), "y": (.q + "!")} => x: 2 # cp\ny: 'two!' # cq
[.c[]] | map(select(. != "two") | . + 1) => - 2 # c0\n- 4 # c2
{"p": .b.p, "q": .b.q} | map_values(. + 1) => p: 2 # cp\nq: 'two1' # cq
[.c[]] | . + [.[0] + 1] => - 1 # c0\n- "two" # c1\n- 3 # c2\n- 2 # c0
.c[1:] | [.[0] + "!"] => - "two!" # c1
.c[1:] | map(. + "!") => - "two!" # c1\n- 3! # c2
.c[1:] | with_entries(.value += "!") => 0: "two!" # c1\n1: 3! # c2
[.bn] | [.[0] + "x"] => - !!str aGk=x # bn
[.mg] | [.[0] + ""] => - !!str foo # mg
[.z, .n] | [.[0] + .[1]] => - 5 # cn
[.z, .n] | [.[0] - .[1]] => - 5 # cn
{"z": .z} | [.z + .absent] => - ~ # cz
{"z": .z} | [.z + null] => - null
[.a] | [.[0] + "!", .[0] + "?"] => - &x !!str hi! # ca\n- &x !!str hi? # ca
"#,
    )?;
    let ew = "- key: 0\\n  value: 2 # c2\\n- key: 1\\n  value: 3 # c3\\n  # foot\\n\\n  # h3";
    check_cases(
        "a:\n  - 1 # c1\n  - 2 # c2\n  # h3\n  - 3 # c3\n  # foot\n",
        &format!(".a[1:] | to_entries => {ew}\n.a[1:] | to_entries | from_entries => 0: 2 # c2\\n1: 3 # c3\\n# foot\\n\\n# h3\n.a[1:] | with_entries(.value += 10) => 0: 12 # c2\\n1: 13 # c3\\n# foot\\n\\n# h3"),
    )?;
    check_cases(
        "# doc head\n- 1 # c1\n- 2 # c2\n# h3\n- 3 # c3\n# foot\n",
        &format!(".[1:] | to_entries => {ew}"),
    )?;
    check_cases(
        SHIFT,
        r#"
.n as $v | .b | [.n + $v] => - 104 # bnc
.n as $v | .b | {"k": ($v + .n)} => k: 104 # nc
.n as $v | .arr[0] | [$v + .n, .s + "!"] => - 15 # nc\n- 'ten!' # a0s
.n as $v | .b | .k as $k | {($k): ($v + .n)} => "foo": 104 # nc
.b | .n as $v | .inner | [$v + .x] => - 106 # bnc
.b as $b | .n as $v | [$b.n + $v] => - 104 # bnc
.s as $k | .n as $v | {($k): $v} => "hi": 5 # nc
[(.n, .s) + 0] => - 5 # nc\n- "hi0" # sc
[0 + (.n, .s)] => - 5\n- 0hi
.n as $v | .b | [(.n, .inner.x) + $v] => - 104 # bnc\n- 12 # ix
.n as $v | .missing | [$v + .n] => - 5 # nc
"#,
    )?;
    check_cases("z: ~ # cz\n", ".z as $v | .missing | [$v + .] => - null\n")?;
    check_cases(
        CK,
        r#"
{(.s): .n, "z": .p} => "q": 5 # n\nz: 5 # s
{(.s): .m, "z": .p} => "q": {x: 1} # cm\nz: 5 # s
{(.s): .em, "z": .p} => "q": {}\nz: 5 # s
{(.s): .bl, "z": .p} => "q": |- # s\n  x\nz: 5
{(.a): .al, "z": .p} => &anc "val": *anc # cal\nz: 5 # ca
{(.s): .nope, "z": .p} => "q": null # s\nz: 5
{(.s): (.n + 1), "z": .p} => "q": 6 # n\nz: 5 # s
"#,
    )?;
    let al = "a: &x 1 # ca\nb: *x # cb\n";
    let sl = "a:\n  - &x \"one\" # a0\n  - *x\n  - &y !!str three # a2\n  - *y\n";
    let sj = "[{\"key\":0,\"value\":\"one\"},{\"key\":1,\"value\":\"three\"},{\"key\":2,\"value\":\"three\"}]\n";
    for (inp, flt, json) in [
        (al, "[.a, .b] | [.[1] + 1]", "[2]\n"),
        (al, "[.a, .b] | [.[0] + 1, .[1]]", "[2,1]\n"),
        (sl, ".a[1:] | to_entries", sj),
    ] {
        let (yaml, code) = run_yq_stdin(flt, inp, &[])?;
        assert_eq!((code, yaml.contains("*x")), (0, false), "`{flt}`: {yaml:?}");
        assert_eq!(run_yq_stdin(".", &yaml, JSON)?, (json.into(), 0));
    }
    let m = "s: \"a\" # s1\nn: 1 # n1\np: 2\n---\ns: 'b' # s2\nn: 3 # n2\np: 4\n";
    let wm = "\"a\": 1 # n1\nz: 2 # s1\n---\n'b': 3 # n2\nz: 4 # s2\n";
    for (flt, inp, args, want) in [
        (r#"{(.s): .n, "z": .p}"#, m, &[][..], wm),
        (
            ".a[1:] | to_entries",
            "x: &s [1, 2, 3]\na: *s\n",
            &[],
            "[]\n",
        ),
        (".missing as $k | {($k): 1}", CK, &[], ""),
        ("[.c[]] | [.[0] + 1]", DOC, JSON, "[2]\n"),
        (".n as $v | .b | [$v + .n]", SHIFT, JSON, "[104]\n"),
    ] {
        assert_eq!(run_yq_stdin(flt, inp, args)?, (want.into(), 0), "`{flt}`");
    }
    Ok(())
}
