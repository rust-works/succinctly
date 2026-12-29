//! #9171 (part 10): arithmetic over the nodes an iteration names, collected into a sequence
//! (`[.a[] + "z"]`, `[.a[] | .x + 1]`, `[.a[] | {"k": .x + 1}]`), keeps the node yq v4.53.3 computes
//! each result on (live captures).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o", "json", "-I0"];
const DOC: &str = r#"b:
  # h1
  - "p" # cp
  # h2
  - 'q' # cq
  # f2

  # h3
  - 3
  - &x 4 # x
  - *x
  - ~
  - !!str 5 # t
m:
  # hk
  k: "v" # mk
  # hj
  j: 0x10 # mj
u:
  # hu
  - # dash
    name: "al" # al
    # hage
    age: 3 # age
    t: [1, 'b'] # tl
  # hu2
  - name: 'bo' # bo
s: 'str' # s
"#;

#[test]
fn test_iterated_arithmetic_keeps_nodes_9171() -> Result<()> {
    let cases = r#"
[.b[] + 1] => # h1\n- "p1" # cp\n# h2\n- 'q1' # cq\n# f2\n\n# h3\n- 4\n- &x 5 # x\n- *x\n- 1\n- !!str 51 # t
[.b[] | . + 1] => # h1\n- "p1" # cp\n# h2\n- 'q1' # cq\n# f2\n\n# h3\n- 4\n- &x 5 # x\n- *x\n- 1\n- !!str 51 # t
[(.b[] + "a") + "b"] => # h1\n- "pab" # cp\n# h2\n- 'qab' # cq\n# f2\n\n# h3\n- 3ab\n- &x 4ab # x\n- *x\n- ab\n- !!str 5ab # t
[.b[] + .s] => # h1\n- "pstr" # cp\n# h2\n- 'qstr' # cq\n# f2\n\n# h3\n- 3str\n- &x 4str # x\n- *x\n- 'str' # s\n- !!str 5str # t
[.b[] | [. + 1]] => - # h1\n  - "p1" # cp\n- # h2\n  - 'q1' # cq\n  # f2\n- # h3\n  - 4\n- - &x 5 # x\n- - *x\n- - 1\n- - !!str 51 # t
[.m[] + "z"] => - "vz" # mk\n- 0x10z # mj
[.m[] | {"v": . + "z"}] => - v: "vz" # mk\n- v: 0x10z # mj
[.u[].name + "z"] => - "alz" # al\n- 'boz' # bo
[.u[] | .name + "z"] => - "alz" # al\n- 'boz' # bo
[.u[] | (.name + "z")] => - "alz" # al\n- 'boz' # bo
[.u[] | .name | . + "z"] => - "alz" # al\n- 'boz' # bo
[.u[]["name"] + "z"] => - "alz" # al\n- 'boz' # bo
[(.u[] | .name) + "z"] => - "alz" # al\n- 'boz' # bo
[(.u[] | .name + "a") + "b"] => - "alab" # al\n- 'boab' # bo
[.u[].name + "a" + "b"] => - "alab" # al\n- 'boab' # bo
[.u[].name | . + "a" | . + "b"] => - "alab" # al\n- 'boab' # bo
[.u[].name + .u[0].name] => - "alal" # al\n- 'boal' # bo
[.u[].name + .zz] => - "al" # al\n- 'bo' # bo
[.u[].age + 1] => - 4 # age
[.u[] | .age + 1] => - 4 # age\n- 1
[.u[].age - 1] => - 2 # age
[.u[].age * 2, .s] => - 6 # age\n- 'str' # s
[.u[].t[] + "z"] => - 1z\n- 'bz'
[.u[0][] + "z"] => - "alz" # al\n- 3z # age\n- [1, 'b', z] # tl
[.u[] | .t + ["z"]] => - [1, 'b', z] # tl\n- - z
[.u[].t + ["z"]] => - [1, 'b', z] # tl
[.u[] | . + {"z": 1}] => # hu\n- # dash\n  name: "al" # al\n  # hage\n  age: 3 # age\n  t: [1, 'b'] # tl\n  z: 1\n# hu2\n- name: 'bo' # bo\n  z: 1
[.u[] * {"name": 1}] => # hu\n- # dash\n  name: 1 # al\n  # hage\n  age: 3 # age\n  t: [1, 'b'] # tl\n# hu2\n- name: 1 # bo
[.u[] | {"n": .name, "a": .age + 1}] => - n: "al" # al\n  a: 4 # age\n- n: 'bo' # bo\n  a: 1
[.u[] | {"n": .name + "z", "t": .t}] => - n: "alz" # al\n  t: [1, 'b'] # tl\n- n: 'boz' # bo\n  t: null
[.u[] | [.name + "z", .t]] => - - "alz" # al\n  - [1, 'b'] # tl\n- - 'boz' # bo\n  - null
.u | [.[] | .name + "z"] => - "alz" # al\n- 'boz' # bo
.u | [.[].name + "z"] => - "alz" # al\n- 'boz' # bo
{"k": [.u[].name + "a"], "j": .s} => k:\n  - "ala" # al\n  - 'boa' # bo\nj: 'str' # s
.s as $v | [.u[].name + $v] => - "alstr" # al\n- 'bostr' # bo
[.s] + [.u[].name + "z"] => - 'str' # s\n- "alz" # al\n- 'boz' # bo
.b[1] | [. + 1] => # h2\n- 'q1' # cq\n# f2
"#;
    for line in cases.lines().filter(|l| !l.is_empty()) {
        let (flt, want) = line.split_once(" => ").expect("case separator");
        let want = format!("{}\n", want.replace("\\n", "\n"));
        assert_eq!(run_yq_stdin(flt, DOC, &[])?, (want.clone(), 0), "`{flt}`");
        let values = run_yq_stdin(flt, DOC, JSON)?;
        assert_eq!(run_yq_stdin(".", &want, JSON)?, values, "`{flt}` read-back");
    }
    Ok(())
}

/// Shapes the replay declines print the values yq prints: a document with nothing to keep, a
/// repeated key (yq gives its last value only), nodes that hold no member, and stages it does not
/// read.
#[test]
fn test_iterated_arithmetic_outside_the_replay_9171() -> Result<()> {
    let plain = "b:\n  - 1\n  - x y\nu:\n  - age: 3\n  - age: 4\n";
    let doc = "d:\n  a: \"1\" # one\n  a: \"2\" # two\nn: 5 # n\nb:\n  - 1 # c\n  - 2\nz: ~\n";
    for (input, flt, want) in [
        (plain, "[.b[] + 1]", "[2,\"x y1\"]\n"),
        (plain, "[.u[].age * 2]", "[6,8]\n"),
        (doc, "[.d[] + \"z\"]", "[\"2z\"]\n"),
        (doc, "[.b[] + (1, 2)]", "[2,3,3,4]\n"),
        (doc, "[.b[] + 1 | . * 2]", "[4,6]\n"),
        (doc, "[.zz[] + 1]", "[1]\n"),
        (doc, "[.z[] + 1]", "[1]\n"),
        (doc, "[.n[] + 1]", "[1]\n"),
        (doc, "[.b[].q + 1]", "[1]\n"),
        (doc, "[.b[] | .q | . + 1]", "[]\n"),
        (doc, "[.b[] | select(. > 1) | . + 1]", "[3]\n"),
        (doc, "[1 + .b[]]", "[2,3]\n"),
    ] {
        assert_eq!(run_yq_stdin(flt, input, JSON)?, (want.into(), 0), "`{flt}`");
        let (yaml, code) = run_yq_stdin(flt, input, &[])?;
        assert_eq!(code, 0, "`{flt}`");
        let back = run_yq_stdin(".", &yaml, JSON)?;
        assert_eq!(back, (want.into(), 0), "`{flt}`: {yaml:?}");
    }
    Ok(())
}

/// A nested construction the replay declines is asked about once per level: asking twice made this
/// depth 2^40 checks.
#[test]
fn test_nested_arithmetic_construction_is_checked_once_per_level_9171() -> Result<()> {
    let doc = "n: 5 # n\nb:\n  - [1] # b\n";
    for open in ["[[0] + ", "[.b[] + "] {
        let flt = format!("{}[.n | tag]{}", open.repeat(40), "]".repeat(40));
        let (yaml, code) = run_yq_stdin(&flt, doc, &[])?;
        assert_eq!(code, 0, "`{flt}`");
        let values = run_yq_stdin(&flt, doc, JSON)?;
        assert_eq!(values.0.matches("!!int").count(), 1, "`{flt}`");
        assert_eq!(run_yq_stdin(".", &yaml, JSON)?, values, "`{flt}`");
    }
    Ok(())
}
