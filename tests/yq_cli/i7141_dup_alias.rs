//! #7141 Part 8: duplicate-key container merges (`{"m": .k, "m": .ok2}`, `{"m": .ok, "m": .k}`,
//! array/mixed overwrites, `.k * .ok2`, `.ok * .k`) and alias-left / non-additive alias binary
//! operations against `#7141` targets (`.b + .a`, `.b - .a`, `.a * .b`, `.b * .a`, `/`, `%`,
//! `==`, `!=`, `<`, `<=`, `>`, `>=`), verified against yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

#[test]
#[rustfmt::skip]
fn dup_key_container_merges_and_alias_binary_ops_7141() -> Result<()> {
    let doc = "k:\n  x: 9223372036854775808\nok:\n  x: 1\nok2:\n  x: 2\nok3:\n  y: 3\narr1: [9223372036854775808]\narr2: [2]\ndeep1:\n  s:\n    x: 9223372036854775808\ndeep2:\n  s:\n    x: 2\nname: m\n";
    let (hk, ak, fk) = ("k:\n  x: 0x8000000000000000\nok:\n  x: 1\nok2:\n  x: 2\n", "k:\n  x: !!int abc\nok:\n  x: 1\nok2:\n  x: 2\n", "k:\n  x: 9223372036854775808__0\nok:\n  x: 1\nok2:\n  x: 2\n");
    let mal = "k: &k\n  x: 9223372036854775808\nka: *k\nok:\n  x: 1\nok2:\n  x: 2\n";
    let (ad, ah, aa, au) = ("a: &a 9223372036854775808\nb: *a\narr1: [9223372036854775808]\n", "a: &a 0x8000000000000000\nb: *a\n", "a: &a !!int abc\nb: *a\n", "a: &a 9223372036854775808__0\nb: *a\n");
    let a2 = "a: &2 9223372036854775808\nb: *2\n";
    let (jf, w): (&[&str], &str) = (&["-o", "json", "-I=0"], "json: error calling MarshalJSON for type *yqlib.CandidateNode: ");
    let mj = |n: usize, tail: &str| format!("Error: {}{tail}", w.repeat(n));
    let (pi_d, pi_h) = ("strconv.ParseInt: parsing \"9223372036854775808\": value out of range", "strconv.ParseInt: parsing \"8000000000000000\": value out of range");
    let (pi_a, pi_an, pf_u) = ("strconv.ParseInt: parsing \"abc\": invalid syntax", "strconv.ParseInt: parsing \"a\": invalid syntax", "strconv.ParseFloat: parsing \"9223372036854775808__0\": invalid syntax");

    let errs: &[(&str, &str, &[&str], String)] = &[
        (doc, "{\"m\": .ok, \"m\": .k}", jf, mj(3, pi_d)), (doc, "{\"m\": .ok, \"m\": .k} | to_json", &[], mj(3, pi_d)), (doc, "{\"m\": .ok, \"m\": .k} | @json", &[], mj(3, pi_d)),
        (doc, "{\"m\": .k, \"m\": .ok3}", jf, mj(3, pi_d)), (doc, "{\"m\": .ok3, \"m\": .k}", jf, mj(3, pi_d)), (doc, "{\"m\": .arr2, \"m\": .arr1}", jf, mj(3, pi_d)),
        (doc, "{\"m\": .arr2, \"m\": .k}", jf, mj(3, pi_d)), (doc, "{\"m\": .deep2, \"m\": .deep1}", jf, mj(4, pi_d)), (doc, "{(.name): .ok, (.name): .k}", jf, mj(3, pi_d)),
        (doc, "[{\"m\": .ok, \"m\": .k}]", jf, mj(4, pi_d)), (doc, "{\"m\": .ok, \"m\": .k, \"i\": di}", jf, mj(3, pi_d)), (doc, "{\"m\": .ok, \"m\": (.ok2, .k)}", jf, mj(3, pi_d)),
        (doc, ".ok * .k", jf, mj(2, pi_d)), (doc, ".ok + .k", jf, mj(2, pi_d)), (doc, "{\"m\": .ok, \"m\": .k}.m | to_json", &[], mj(2, pi_d)),
        (doc, "{\"m\": .ok, \"m\": .k}.m.x + 1", &[], format!("Error: {pi_d}")), (doc, "{\"m\": .k, \"m\": .ok3}.m.x + 1", &[], format!("Error: {pi_d}")),
        (hk, "{\"m\": .ok, \"m\": .k}", jf, mj(3, pi_h)), (ak, "{\"m\": .ok, \"m\": .k}", jf, mj(3, pi_a)), (fk, "{\"m\": .ok, \"m\": .k}", jf, mj(3, pf_u)), (mal, "{\"m\": .ok, \"m\": .ka}", jf, mj(3, pi_d)),
        (ad, ".b + .a", jf, mj(1, pi_d)), (ad, ".b - .a", jf, mj(1, pi_d)), (ad, ".b + .a | to_json", &[], mj(1, pi_d)), (ad, "null + .b", jf, mj(1, pi_d)),
        (ad, "null - .b", jf, mj(1, pi_d)), (ad, ".b * null", jf, mj(1, pi_d)), (ad, "1 * .b", jf, mj(1, pi_d)), (ad, "[1] + .b", jf, mj(2, pi_d)), (ad, "[1] + .b | to_json", &[], mj(2, pi_d)),
        (ad, ".arr1 + .b", jf, mj(2, pi_d)), (ad, ".arr1 + .b | to_json", &[], mj(2, pi_d)),
        (ad, ".a + .b", &[], "Error:  () cannot be added to a !!int ()".into()), (ad, ".a - .b", &[], "Error:  () cannot be subtracted from !!int".into()), (ad, "{} - .b", &[], "Error: maps not yet supported for subtraction".into()),
        (ad, ".a * .b", &[], format!("Error: {pi_d}")), (ad, ".b * .a", &[], format!("Error: {pi_an}")), (ad, ".b * .b", &[], "Error: cannot multiply  with ".into()),
        (ad, ".b * 1.5", &[], "Error: cannot multiply  with !!float".into()), (ad, "1.5 * .b", &[], "Error: cannot multiply !!float with ".into()),
        (ad, ".a / .b", &[], "Error: !!int () cannot be divided by  ()".into()), (ad, ".b / .a", &[], "Error:  () cannot be divided by !!int ()".into()),
        (ad, ".a % .b", &[], "Error: !!int () cannot modulo by  ()".into()), (ad, ".b % .a", &[], "Error:  () cannot modulo by !!int ()".into()),
        (ad, ".a < .b", &[], "Error:  () cannot be subtracted from !!int".into()), (ad, ".b < .b", &[], "Error:  () cannot be subtracted from ".into()),
        (ad, "[] < .b", &[], "Error: arrays not yet supported for comparison".into()), (ad, "{} < .b", &[], "Error: maps not yet supported for comparison".into()),
        (ad, ".b < []", &[], "Error: !!seq () cannot be subtracted from ".into()), (ad, ".b < {}", &[], "Error: !!map () cannot be subtracted from ".into()),
        (ad, ".b < .a", &[], "Error:  not yet supported for comparison".into()), (ad, ".b < 1", &[], "Error:  not yet supported for comparison".into()),
        (ah, ".a * .b", &[], format!("Error: {pi_h}")), (ah, ".b * .a", &[], format!("Error: {pi_an}")), (ah, ".a / .b", &[], "Error: !!int () cannot be divided by  ()".into()),
        (aa, ".a * .b", &[], format!("Error: {pi_a}")), (aa, ".b * .a", &[], format!("Error: {pi_an}")), (a2, ".b * .a", &[], format!("Error: {pi_d}")), (a2, ".a * .b", &[], format!("Error: {pi_d}")),
        (au, ".a * .b", &[], "Error: cannot multiply !!float with ".into()), (au, ".b * .a", &[], "Error: cannot multiply  with !!float".into()),
        (au, ".a / .b", &[], "Error: !!float () cannot be divided by  ()".into()), (au, ".b / .a", &[], "Error:  () cannot be divided by !!float ()".into()),
        (au, ".a % .b", &[], "Error: !!float () cannot modulo by  ()".into()), (au, ".a < .b", &[], "Error:  () cannot be subtracted from !!float".into()), (au, ".b < .a", &[], "Error:  not yet supported for comparison".into()),
    ];
    for (d, filter, flags, want) in errs {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, d, flags)?;
        assert_eq!((err.lines().next().unwrap_or(""), code), (want.as_str(), 1), "{d:?} {filter}");
    }
    let oks: &[(&str, &str, &[&str], &str)] = &[
        (doc, "{\"m\": .k, \"m\": .ok2}", jf, "{\"m\":{\"x\":2}}\n"), (doc, "{\"m\": .k, \"m\": .ok2} | to_json(0)", &[], "{\"m\":{\"x\":2}}\n"), (doc, "{\"m\": .k, \"m\": .ok2} | @json", &[], "{\"m\":{\"x\":2}}\n"),
        (doc, "{\"m\": .arr1, \"m\": .arr2}", jf, "{\"m\":[2]}\n"), (doc, "{\"m\": .k, \"m\": .arr2}", jf, "{\"m\":[2]}\n"), (doc, "{\"m\": .deep1, \"m\": .deep2}", jf, "{\"m\":{\"s\":{\"x\":2}}}\n"),
        (doc, "{(.name): .k, (.name): .ok2}", jf, "{\"m\":{\"x\":2}}\n"), (doc, "[{\"m\": .k, \"m\": .ok2}]", jf, "[{\"m\":{\"x\":2}}]\n"), (doc, "{\"m\": .k, \"m\": {\"x\": 2}}", jf, "{\"m\":{\"x\":2}}\n"),
        (doc, "{\"m\": (.k, .ok), \"m\": .ok2}", jf, "{\"m\":{\"x\":2}}\n{\"m\":{\"x\":2}}\n"), (doc, ".k * .ok2", jf, "{\"x\":2}\n"), (doc, ".k + .ok2", jf, "{\"x\":2}\n"),
        (doc, "{\"m\": .ok, \"m\": .k}.m.x | tag", &[], "!!int\n"), (doc, "{\"m\": .ok, \"m\": .k}.m.x | tag", &["-o", "props"], "!!int\n"),
        (doc, "{\"m\": .k, \"m\": .ok3}.m.x | tag", &[], "!!int\n"), (doc, "{\"m\": .k, \"m\": .ok2}.m.x + 1", &[], "3\n"),
        (hk, "{\"m\": .k, \"m\": .ok2}", jf, "{\"m\":{\"x\":2}}\n"), (ak, "{\"m\": .k, \"m\": .ok2}", jf, "{\"m\":{\"x\":2}}\n"), (fk, "{\"m\": .k, \"m\": .ok2}", jf, "{\"m\":{\"x\":2}}\n"),
        (mal, "{\"m\": .ka, \"m\": .ok2}", jf, "{\"m\":{\"x\":2}}\n"), ("b: !!null {x: 9223372036854775808}\nok:\n  x: 1\n", "{\"m\": .b, \"m\": .ok}", jf, "{\"m\":{\"x\":1}}\n"),
        (ad, ".b + .a | kind", &[], "alias\n"), (ad, ".b + .a | tag", &[], "\n"), (ad, ".b + .a | tostring", &[], "*a\n"), (ad, ".b - .a | kind", &[], "alias\n"), (ad, ".b + 1 | kind", &[], "alias\n"),
        (ad, ".a == .b", &[], "false\n"), (ad, ".b == .a", &[], "false\n"), (ad, ".a != .b", &[], "true\n"), (ad, ".b != .a", &[], "true\n"),
        (ad, ".b == 1", &[], "false\n"), (ad, ".b == .b", &[], "false\n"), (ad, ".b < null", &[], "false\n"), (ad, ".b < \"z\"", &[], "true\n"),
        (ah, ".b == .a", &[], "false\n"), (ah, ".b != .a", &[], "true\n"), (aa, ".b == .a", &[], "false\n"), (au, ".b == .a", &[], "false\n"), (a2, ".b * 3", &[], "6\n"), (a2, "3 * .b", &[], "6\n"),
    ];
    for &(d, filter, flags, want) in oks {
        let (out, _, code) = run_yq_stdin_with_stderr(filter, d, flags)?;
        assert_eq!((out.as_str(), code), (want, 0), "{d:?} {filter}");
    }
    Ok(())
}
