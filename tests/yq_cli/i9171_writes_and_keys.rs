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

fn sound(input: &str, filter: &str, bad: &str, want_json: &str) -> Result<()> {
    let (yaml, code) = run_yq_stdin(filter, input, &[])?;
    assert_eq!(code, 0, "`{filter}`");
    assert!(!yaml.contains(bad), "dangling `{bad}`: {yaml:?}");
    assert_eq!(run_yq_stdin(".", &yaml, JSON)?, (want_json.into(), 0));
    Ok(())
}

#[test]
fn test_built_collection_writes_non_literal_rhs_and_with_9171() -> Result<()> {
    let w_copy = "a: &x !!str \"hi\" #a\nb: 'sq' #b\nc: !!str \"hi\" #a\n";
    let w_over = "a: &x !!str \"hi\" #a\nb: 'hi' #a\n";
    let w_ref = "d: !Ref B #d\nb: 'sq' #b\nc: !Ref B #d\n";
    let w_oref = "d: !Ref B #d\nb: !Ref 'B' #d\n";
    let w_alias = "a: &x !!str \"hi\" #a\nb: *x #e\nc: *x #e\n";
    let w_add1 = "a: 5 #c\nb: 'sq' #b\nc: 6 #c\n";
    let w_upd1 = "a: 6 #c\nb: 'sq' #b\n";
    let w_refb = "d: !Ref B! #d\nb: 'sq' #b\n";
    let w_str = "a: 'sqhi' #b\nb: &x !!str \"hi\" #a\n";
    let w_flt = "f: 1.50 #f\nb: 'sq' #b\nx: 1.50 #f\n";
    let w_fp = "f: 1.50 #f\nb: 1.50 #f\n";
    let w_flow = "a: {x: 1} #m\nb: 'sq' #b\nx: {x: 1} #m\n";
    let w_null = "a: 5 #c\nb: 'sq' #b\nc: null\n";
    let w_add = "a: &x !!str \"hi\" #a\nb: 'sq' #b\nc: &x !!str \"hi\" #a\n";
    let w_app = "a:\n  - 1 #0\n  - \"two\" #1\nb: \"two\" #1\n";
    let w_s1 = "- \"two\" #1\n- \"two\" #1\n";
    let w_s2 = "- 1 #0\n- \"two\" #1\n- 1 #0\n";
    let w_s6 = "- 6 #0\n- \"two\" #1\n";
    let w_sc = "- &x !!str \"hi\" #a\n- 'sq' #b\n- !!str \"hi\" #a\n";
    let w_sa = "- &x !!str \"hi\" #a\n- 'sq' #b\n- &x !!str \"hi\" #a\n";
    let w_ex = "a: &x !!str \"x\" #a\nb: 'x' #b\n";
    let w_az = "a: 'sqz' #b\nb: &x !!str \"hiz\" #a\n";
    let w_w9 = "a: 9 #c\nb: 'sq' #b\n";
    let w_bm = "a:\n  x: 9 #x\n  y: 8 #y\nb: 'sq' #b\n";
    let w_d0 = "a:\n  - \"two\" #1\n";
    let w_sbm = "- x: 9 #x\n  y: 2 #y\n- 'sq' #b\n";
    for (flt, want) in [
        (r#"{"a": .a, "b": .b} | .c = .a"#, w_copy),
        (r#"{"a": .a, "b": .b} | .b = .a"#, w_over),
        (r#"{"d": .d, "b": .b} | .c = .d"#, w_ref),
        (r#"{"d": .d, "b": .b} | .b = .d"#, w_oref),
        (r#"{"a": .a, "b": .e} | .c = .b"#, w_alias),
        (r#"{"a": .c, "b": .b} | .c = (.a + 1)"#, w_add1),
        (r#"{"a": .c, "b": .b} | .a |= . + 1"#, w_upd1),
        (r#"{"d": .d, "b": .b} | .d |= . + "!""#, w_refb),
        (r#"{"a": .c, "b": .c} | .a += .b"#, "a: 10 #c\nb: 5 #c\n"),
        (r#"{"a": .b, "b": .a} | .a += .b"#, w_str),
        (r#"{"f": .f, "b": .b} | .x = .f"#, w_flt),
        (r#"{"f": .f, "b": .b} | .b = .f"#, w_fp),
        (r#"{"a": .m, "b": .b} | .x = .a"#, w_flow),
        (r#"{"a": .c, "b": .b} | .c = .missing"#, w_null),
        (r#"{"a": .a, "b": .b} | . += {"c": .a}"#, w_add),
        (r#"{"a": [.arr[0]], "b": .arr[1]} | .a += [.b]"#, w_app),
        ("[.arr[0], .arr[1]] | .[0] = .[1]", w_s1),
        ("[.arr[0], .arr[1]] | .[2] = .[0]", w_s2),
        ("[.arr[0], .arr[1]] | . += [.[0]]", w_s2),
        ("[.arr[0], .arr[1]] | .[0] = (.[0] + 5)", w_s6),
        ("[.c, .c] | .[0] += .[1]", "- 10 #c\n- 5 #c\n"),
        ("[.a, .b] | .[2] = .[0]", w_sc),
        ("[.a, .b] | . += [.[0]]", w_sa),
        (r#"{"a": .c, "b": .b} | (.a, .b) = 9"#, "a: 9 #c\nb: 9 #b\n"),
        (r#"{"a": .a, "b": .b} | .[] = "x""#, w_ex),
        (r#"{"a": .b, "b": .a} | (.a, .b) += "z""#, w_az),
        (r#"[.a, .b] | .[] = "x""#, "- &x !!str \"x\" #a\n- 'x' #b\n"),
        (r#"{"a": .c, "b": .b} | with(.a; . = 9)"#, w_w9),
        (r#"{"a": .bm, "b": .b} | with(.a; .x = 9 | .y = 8)"#, w_bm),
        (r#"{"a": .c, "b": .b} | with(.a; del(.))"#, "b: 'sq' #b\n"),
        (r#"{"a": [.arr[0], .arr[1]]} | with(.a; del(.[0]))"#, w_d0),
        ("[.bm, .b] | with(.[0]; .x = 9)", w_sbm),
    ] {
        ok(DOC, flt, want)?;
    }
    Ok(())
}

#[test]
fn test_computed_key_staged_pipelines_9171() -> Result<()> {
    let k_fz = "\"foo\": 5 #c\nz: 'sq' #b\n";
    let k_af = "a: 'sq' #b\n\"foo\": 5 #c\n";
    let k_ab = "a: 'sq' #b\n&k !!str \"baz\": 5 #k\n";
    let k_z9 = "\"foo\": 5 #c\nz: 9 #b\n";
    let k_f9 = "\"foo\": 9 #c\nz: 'sq' #b\n";
    let k_p9 = "\"foo\": 9 #s\nz: 'sq' #b\n";
    let k_b9 = "&k !!str \"baz\": 9 #k\nz: 'sq' #b\n";
    let k_r3 = "\"foo\": 5 #c\nz: 'sq' #b\nr: 3 #s\n";
    let k_rf = "\"foo\": 5 #c\nz: 'sq' #b\nr: 5 #c\n";
    let k_rp = "\"foo\": 5 #s\nz: 'sq' #b\nr: 5\n";
    let k_f6 = "\"foo\": 6 #c\nz: 'sq' #b\n";
    let k_wf = "\"foo\": #s\n  x: 9 #x\n  y: 2 #y\nb: 'sq' #b\n";
    let k_ss = "- a: 'sq' #b\n  \"foo\": 5 #c\n";
    let k_s9 = "- \"foo\": 5 #c\n  a: 9 #b\n";
    let k_ent = "- key: \"foo\" #s\n  value: 5 #c\n- key: z\n  value: 'sq' #b\n";
    let k_mul = "\"a\": 5 #s\nz: 5\n---\n'b': 6 #s2\nz: 6\n";
    for (flt, want) in [
        ("{(.s): .c} | .", "\"foo\": 5 #c\n"),
        ("{(.s): .p} | .", "\"foo\": 5 #s\n"),
        ("{(.k): .p} | .", "&k !!str \"baz\": 5 #k\n"),
        ("{(.q): .bm} | .", "'bar': #q\n  x: 1 #x\n  y: 2 #y\n"),
        ("{(.q): .ba} | .", "'bar': #q\n  - 1 #0\n"),
        ("{(.q): .em} | .", "'bar': {}\n"),
        ("{(.q): .bl} | .", "'bar': |- #q\n  x\n"),
        ("{(.s): 1} | .", "\"foo\": 1 #s\n"),
        (r#"{(.s): .c, "z": .b} | sort_keys(.)"#, k_fz),
        (r#"{(.s): .c, "a": .b} | sort_keys(.)"#, k_af),
        (r#"{(.k): .p, "a": .b} | sort_keys(.)"#, k_ab),
        (r#"{(.s): .c, "z": .b} | del(.z)"#, "\"foo\": 5 #c\n"),
        (r#"{(.s): .c, "z": .b} | del(.foo)"#, "z: 'sq' #b\n"),
        (r#"{(.s): .c, "z": .b} | .z = 9"#, k_z9),
        (r#"{(.s): .c, "z": .b} | .foo = 9"#, k_f9),
        (r#"{(.s): .p, "z": .b} | .foo = 9"#, k_p9),
        (r#"{(.k): .p, "z": .b} | .baz = 9"#, k_b9),
        (r#"{(.s): .c, "z": .b} | .r = 3"#, k_r3),
        (r#"{(.s): .c, "z": .b} | .r = .foo"#, k_rf),
        (r#"{(.s): .p, "z": .b} | .r = .foo"#, k_rp),
        (r#"{(.s): .c, "z": .b} | .foo += 1"#, k_f6),
        (r#"{(.s): .bm, "b": .b} | with(.foo; .x = 9)"#, k_wf),
        (r#"[{(.s): .c, "a": .b}] | sort_keys(..)"#, k_ss),
        (r#"[{(.s): .c, "a": .b}] | .[0].a = 9"#, k_s9),
        (r#"{(.s): .c, "z": .b} | to_entries"#, k_ent),
        (r#"{(.s): .c, "z": .b} | keys"#, "- \"foo\" #s\n- z\n"),
        ("{(.s): .p} | to_entries | from_entries", "\"foo\": 5 #s\n"),
        ("{(.s): .c} | with_entries(.value += 1)", "\"foo\": 6 #c\n"),
    ] {
        ok(DOC, flt, want)?;
    }
    ok("s: !!str 1 #s\nn: 5\n", "{(.s): .n} | .", "!!str 1: 5 #s\n")?;
    ok(
        "s: 2020-01-01 #s\nn: 5\n",
        "{(.s): .n} | .",
        "2020-01-01: 5 #s\n",
    )?;
    let multi = "s: \"a\" #s\nn: 5\n---\ns: 'b' #s2\nn: 6\n";
    ok(multi, r#"{(.s): .n, "z": .n} | sort_keys(.)"#, k_mul)
}

#[test]
fn test_built_writes_and_computed_key_soundness_9171() -> Result<()> {
    let key_anc = "s: &k \"foo\" #s\nb: *k\nn: 5\n";
    let dup_arr = "x:\n  - 1 # first\n  - 1 # second\n";
    let m_anc = "m: &am\n  x: 1 #x\n  y: 2 #y\nb: 'sq' #b\n";
    let m_al = "m: &am\n  x: 1 #x\n  y: 2 #y\nal: *am\n";
    let m_in = "m: &am\n  inner:\n    - 1 #0\n    - 2 #1\nal: *am\n";
    let del_a = r#"{"a": .a, "b": .e} | .c = .b | del(.a)"#;
    let mut_a = r#"{"a": .a, "b": .e} | .c = .b | .a = "z""#;
    let fwd = "[.arr[0], .arr[2], .arr[3]] | .[0] = .[2]";
    let del_dup = r#"{"a": [.x[0], .x[1]]} | with(.a; del(.[0]))"#;
    let with_root = r#"{"a": .c, "b": .b} | with(.; .a = 9)"#;
    let mixed = r#"{"a": .m, "b": .b} | .a |= (.x = 9 | .y)"#;
    let al_leaf = r#"{"a": .m, "b": .al} | with(.b; .x = 9)"#;
    let al_anc = r#"{"a": .m, "b": .al} | with(.b.inner; del(.[0]))"#;
    let j_al = "{\"a\":{\"x\":1,\"y\":2},\"b\":{\"x\":9,\"y\":2}}\n";
    let j_in = "{\"a\":{\"inner\":[1,2]},\"b\":{\"inner\":[2]}}\n";
    let j_mut = "{\"a\":\"z\",\"b\":\"hi\",\"c\":\"hi\"}\n";
    sound(DOC, del_a, "*x", "{\"b\":\"hi\",\"c\":\"hi\"}\n")?;
    sound(DOC, mut_a, "*x", j_mut)?;
    sound(DOC, fwd, "*el", "[3,3,3]\n")?;
    sound(
        key_anc,
        r#"{(.s): .n, "z": .b} | del(.foo)"#,
        "*k",
        "{\"z\":\"foo\"}\n",
    )?;
    sound(m_al, al_leaf, "*am", j_al)?;
    sound(m_in, al_anc, "*am", j_in)?;
    sound(DOC, "{(.c): .b} | .", "#c", "{\"5\":\"sq\"}\n")?;
    sound(DOC, "{(.e): .b} | .", "*x", "{\"hi\":\"sq\"}\n")?;
    sound(DOC, "{(.bl): .b} | .", "|-", "{\"x\":\"sq\"}\n")?;
    sound(DOC, r#"{(.s): .p, "foo": .c} | ."#, "#s", "{\"foo\":5}\n")?;
    ok(DOC, with_root, "a: 9 #c\nb: 'sq' #b\n")?;
    // Mixed pipe replaces `.a` with `.y`; conservative reconcile keeps `&am` on `.a`.
    ok(m_anc, mixed, "a: &am 2\nb: 'sq' #b\n")?;
    ok(dup_arr, del_dup, "a:\n  - 1 # second\n")?;
    ok(
        DOC,
        r#"{"f": .f, "b": .b} | .f += 1"#,
        "f: 2.5 #f\nb: 'sq' #b\n",
    )?;
    // Conservative decline for head-commented computed keys (`docs/compliance/yq/limitations.md`).
    ok("- a\n# hh\n- k\n- 2\n", "{(.[1]): .[2]} | .", "k: 2\n")?;
    let jw = run_yq_stdin(r#"{"a": .a, "b": .b} | .c = .a"#, DOC, JSON)?;
    assert_eq!(jw, ("{\"a\":\"hi\",\"b\":\"sq\",\"c\":\"hi\"}\n".into(), 0));
    let jk = run_yq_stdin(r#"{(.s): .c, "z": .b} | sort_keys(.)"#, DOC, JSON)?;
    assert_eq!(jk, ("{\"foo\":5,\"z\":\"sq\"}\n".into(), 0));
    Ok(())
}
