//! #9171 (part 6): presentation across built-collection writes with non-literal RHS, multi-target
//! literal writes, `with(...)` nested updates, and computed-key built mappings followed by further
//! stages (live yq v4.53.3 captures + `-o=json` read-back).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o", "json", "-I0"];
const DOC: &str = concat!(
    "a: &x !!str \"hi\" #a\nb: 'sq' #b\nc: 5 #c\nd: !Ref B #d\ne: *x #e\nf: 1.50 #f\n",
    "s: \"foo\" #s\nq: 'bar' #q\nk: &k !!str \"baz\" #k\np: 5\nm: {x: 1} #m\n",
    "bm:\n  x: 1 #x\n  y: 2 #y\nba:\n  - 1 #0\nem: {}\nbl: |-\n  x\n",
    "arr:\n  - 1 #0\n  - \"two\" #1\n  - &el 3 #2\n  - *el #3\n",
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

fn sound(input: &str, filter: &str, bad: &str, want_json: &str) -> Result<()> {
    let (yaml, code) = run_yq_stdin(filter, input, &[])?;
    assert_eq!(code, 0, "`{filter}`");
    assert!(!yaml.contains(bad), "dangling `{bad}`: {yaml:?}");
    assert_eq!(run_yq_stdin(".", &yaml, JSON)?, (want_json.into(), 0));
    Ok(())
}

#[test]
fn test_built_collection_writes_non_literal_rhs_and_with_9171() -> Result<()> {
    check_cases(
        DOC,
        r#"
{"a": .a, "b": .b} | .c = .a => a: &x !!str "hi" #a\nb: 'sq' #b\nc: !!str "hi" #a
{"a": .a, "b": .b} | .b = .a => a: &x !!str "hi" #a\nb: 'hi' #a
{"d": .d, "b": .b} | .c = .d => d: !Ref B #d\nb: 'sq' #b\nc: !Ref B #d
{"d": .d, "b": .b} | .b = .d => d: !Ref B #d\nb: !Ref 'B' #d
{"a": .a, "b": .e} | .c = .b => a: &x !!str "hi" #a\nb: *x #e\nc: *x #e
{"a": .c, "b": .b} | .c = (.a + 1) => a: 5 #c\nb: 'sq' #b\nc: 6 #c
{"a": .c, "b": .b} | .a |= . + 1 => a: 6 #c\nb: 'sq' #b
{"d": .d, "b": .b} | .d |= . + "!" => d: !Ref B! #d\nb: 'sq' #b
{"a": .c, "b": .c} | .a += .b => a: 10 #c\nb: 5 #c
{"a": .b, "b": .a} | .a += .b => a: 'sqhi' #b\nb: &x !!str "hi" #a
{"f": .f, "b": .b} | .x = .f => f: 1.50 #f\nb: 'sq' #b\nx: 1.50 #f
{"f": .f, "b": .b} | .b = .f => f: 1.50 #f\nb: 1.50 #f
{"a": .m, "b": .b} | .x = .a => a: {x: 1} #m\nb: 'sq' #b\nx: {x: 1} #m
{"a": .c, "b": .b} | .c = .missing => a: 5 #c\nb: 'sq' #b\nc: null
{"a": .a, "b": .b} | . += {"c": .a} => a: &x !!str "hi" #a\nb: 'sq' #b\nc: &x !!str "hi" #a
{"a": [.arr[0]], "b": .arr[1]} | .a += [.b] => a:\n  - 1 #0\n  - "two" #1\nb: "two" #1
[.arr[0], .arr[1]] | .[0] = .[1] => - "two" #1\n- "two" #1
[.arr[0], .arr[1]] | .[2] = .[0] => - 1 #0\n- "two" #1\n- 1 #0
[.arr[0], .arr[1]] | . += [.[0]] => - 1 #0\n- "two" #1\n- 1 #0
[.arr[0], .arr[1]] | .[0] = (.[0] + 5) => - 6 #0\n- "two" #1
[.c, .c] | .[0] += .[1] => - 10 #c\n- 5 #c
[.a, .b] | .[2] = .[0] => - &x !!str "hi" #a\n- 'sq' #b\n- !!str "hi" #a
[.a, .b] | . += [.[0]] => - &x !!str "hi" #a\n- 'sq' #b\n- &x !!str "hi" #a
{"a": .c, "b": .b} | (.a, .b) = 9 => a: 9 #c\nb: 9 #b
{"a": .a, "b": .b} | .[] = "x" => a: &x !!str "x" #a\nb: 'x' #b
{"a": .b, "b": .a} | (.a, .b) += "z" => a: 'sqz' #b\nb: &x !!str "hiz" #a
[.a, .b] | .[] = "x" => - &x !!str "x" #a\n- 'x' #b
{"a": .c, "b": .b} | with(.a; . = 9) => a: 9 #c\nb: 'sq' #b
{"a": .bm, "b": .b} | with(.a; .x = 9 | .y = 8) => a:\n  x: 9 #x\n  y: 8 #y\nb: 'sq' #b
{"a": .c, "b": .b} | with(.a; del(.)) => b: 'sq' #b
{"a": [.arr[0], .arr[1]]} | with(.a; del(.[0])) => a:\n  - "two" #1
[.bm, .b] | with(.[0]; .x = 9) => - x: 9 #x\n  y: 2 #y\n- 'sq' #b
"#,
    )
}

#[test]
fn test_computed_key_staged_pipelines_9171() -> Result<()> {
    check_cases(
        DOC,
        r#"
{(.s): .c} | . => "foo": 5 #c
{(.s): .p} | . => "foo": 5 #s
{(.k): .p} | . => &k !!str "baz": 5 #k
{(.q): .bm} | . => 'bar': #q\n  x: 1 #x\n  y: 2 #y
{(.q): .ba} | . => 'bar': #q\n  - 1 #0
{(.q): .em} | . => 'bar': {}
{(.q): .bl} | . => 'bar': |- #q\n  x
{(.s): 1} | . => "foo": 1 #s
{(.s): .c, "z": .b} | sort_keys(.) => "foo": 5 #c\nz: 'sq' #b
{(.s): .c, "a": .b} | sort_keys(.) => a: 'sq' #b\n"foo": 5 #c
{(.k): .p, "a": .b} | sort_keys(.) => a: 'sq' #b\n&k !!str "baz": 5 #k
{(.s): .c, "z": .b} | del(.z) => "foo": 5 #c
{(.s): .c, "z": .b} | del(.foo) => z: 'sq' #b
{(.s): .c, "z": .b} | .z = 9 => "foo": 5 #c\nz: 9 #b
{(.s): .c, "z": .b} | .foo = 9 => "foo": 9 #c\nz: 'sq' #b
{(.s): .p, "z": .b} | .foo = 9 => "foo": 9 #s\nz: 'sq' #b
{(.k): .p, "z": .b} | .baz = 9 => &k !!str "baz": 9 #k\nz: 'sq' #b
{(.s): .c, "z": .b} | .r = 3 => "foo": 5 #c\nz: 'sq' #b\nr: 3 #s
{(.s): .c, "z": .b} | .r = .foo => "foo": 5 #c\nz: 'sq' #b\nr: 5 #c
{(.s): .p, "z": .b} | .r = .foo => "foo": 5 #s\nz: 'sq' #b\nr: 5
{(.s): .c, "z": .b} | .foo += 1 => "foo": 6 #c\nz: 'sq' #b
{(.s): .bm, "b": .b} | with(.foo; .x = 9) => "foo": #s\n  x: 9 #x\n  y: 2 #y\nb: 'sq' #b
[{(.s): .c, "a": .b}] | sort_keys(..) => - a: 'sq' #b\n  "foo": 5 #c
[{(.s): .c, "a": .b}] | .[0].a = 9 => - "foo": 5 #c\n  a: 9 #b
{(.s): .c, "z": .b} | to_entries => - key: "foo" #s\n  value: 5 #c\n- key: z\n  value: 'sq' #b
{(.s): .c, "z": .b} | keys => - "foo" #s\n- z
{(.s): .p} | to_entries | from_entries => "foo": 5 #s
{(.s): .c} | with_entries(.value += 1) => "foo": 6 #c
"#,
    )?;
    ok("s: !!str 1 #s\nn: 5\n", "{(.s): .n} | .", "!!str 1: 5 #s\n")?;
    ok(
        "s: 2020-01-01 #s\nn: 5\n",
        "{(.s): .n} | .",
        "2020-01-01: 5 #s\n",
    )?;
    let multi = "s: \"a\" #s\nn: 5\n---\ns: 'b' #s2\nn: 6\n";
    let k_mul = "\"a\": 5 #s\nz: 5\n---\n'b': 6 #s2\nz: 6\n";
    ok(multi, r#"{(.s): .n, "z": .n} | sort_keys(.)"#, k_mul)
}

#[test]
fn test_built_writes_and_computed_key_soundness_9171() -> Result<()> {
    let key_anc = "s: &k \"foo\" #s\nb: *k\nn: 5\n";
    let dup_arr = "x:\n  - 1 # first\n  - 1 # second\n";
    let m_anc = "m: &am\n  x: 1 #x\n  y: 2 #y\nb: 'sq' #b\n";
    let m_al = "m: &am\n  x: 1 #x\n  y: 2 #y\nal: *am\n";
    let m_in = "m: &am\n  inner:\n    - 1 #0\n    - 2 #1\nal: *am\n";
    for line in r#"
{"a": .a, "b": .e} | .c = .b | del(.a) => *x => {"b":"hi","c":"hi"}
{"a": .a, "b": .e} | .c = .b | .a = "z" => *x => {"a":"z","b":"hi","c":"hi"}
[.arr[2], .arr[3]] | .[0] = 9 => *el => [9,3]
{(.c): .b} | sort_keys(.) => #c => {"5":"sq"}
{(.e): .b} | sort_keys(.) => *x => {"hi":"sq"}
{(.bl): .b} | sort_keys(.) => |- => {"x":"sq"}
{(.s): .p, "foo": .c} | sort_keys(.) => #s => {"foo":5}
"#
    .lines()
    .filter(|l| !l.is_empty())
    {
        let mut parts = line.split(" => ");
        let (flt, bad, json) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        sound(DOC, flt, bad, &format!("{json}\n"))?;
    }
    let k_del = r#"{(.s): .n, "z": .b} | del(.foo)"#;
    sound(key_anc, k_del, "*k", "{\"z\":\"foo\"}\n")?;
    let al_leaf = r#"{"a": .m, "b": .al} | with(.b; .x = 9)"#;
    let j_al = "{\"a\":{\"x\":1,\"y\":2},\"b\":{\"x\":9,\"y\":2}}\n";
    sound(m_al, al_leaf, "*am", j_al)?;
    let al_anc = r#"{"a": .m, "b": .al} | with(.b.inner; del(.[0]))"#;
    let j_in = "{\"a\":{\"inner\":[1,2]},\"b\":{\"inner\":[2]}}\n";
    sound(m_in, al_anc, "*am", j_in)?;
    // Forward `*el` at index 0 is stripped; valid `*el` after `&el` at index 2 stays.
    let fwd = "[.arr[0], .arr[2], .arr[3]] | .[0] = .[2]";
    ok(DOC, fwd, "- 3 #3\n- &el 3 #2\n- *el #3\n")?;
    let w_root = r#"{"a": .c, "b": .b} | with(.; .a = 9)"#;
    ok(DOC, w_root, "a: 9 #c\nb: 'sq' #b\n")?;
    // Mixed pipe replaces `.a` with `.y`; conservative reconcile keeps `&am` on `.a`.
    let mixed = r#"{"a": .m, "b": .b} | .a |= (.x = 9 | .y)"#;
    ok(m_anc, mixed, "a: &am 2\nb: 'sq' #b\n")?;
    let del_dup = r#"{"a": [.x[0], .x[1]]} | with(.a; del(.[0]))"#;
    ok(dup_arr, del_dup, "a:\n  - 1 # second\n")?;
    let add_f = r#"{"f": .f, "b": .b} | .f += 1"#;
    ok(DOC, add_f, "f: 2.5 #f\nb: 'sq' #b\n")?;
    // Conservative decline for head-commented computed keys (`docs/compliance/yq/limitations.md`).
    let hd = "{(.[1]): .[2]} | sort_keys(.)";
    ok("- a\n# hh\n- k\n- 2\n", hd, "k: 2\n")?;
    let jw = run_yq_stdin(r#"{"a": .a, "b": .b} | .c = .a"#, DOC, JSON)?;
    assert_eq!(jw, ("{\"a\":\"hi\",\"b\":\"sq\",\"c\":\"hi\"}\n".into(), 0));
    let jk = run_yq_stdin(r#"{(.s): .c, "z": .b} | sort_keys(.)"#, DOC, JSON)?;
    assert_eq!(jk, ("{\"foo\":5,\"z\":\"sq\"}\n".into(), 0));
    Ok(())
}
