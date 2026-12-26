//! #7141 Part 5: alias nodes read directly and single-level constructed arrays/objects (`[.a]`,
//! `map(.a)`, `{"k": .a}`) holding `[2^63, 2^64)` integers, invalid explicit `!!int` scalars, or
//! plain underscore-run `!!float` scalars. Every expected result is verified against yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

#[test]
#[rustfmt::skip]
fn alias_and_constructed_bad_int_and_float_cursors_7141() -> Result<()> {
    let (ad, ah, aa) = ("a: &a 9223372036854775808\nb: *a\n", "a: &a 0x8000000000000000\nb: *a\n", "a: &a !!int abc\nb: *a\n");
    let (ae, au) = ("a: &a !!int\nb: *a\n", "a: &a 9223372036854775808__0\nb: *a\n");
    let (dec, hex, abc, uf) = ("a: 9223372036854775808\n", "a: 0x8000000000000000\n", "a: !!int abc\n", "a: 9223372036854775808__0\n");
    let jf: &[&str] = &["-o", "json", "-I=0"];
    let w = "json: error calling MarshalJSON for type *yqlib.CandidateNode: ";
    let mj = |n: usize, tail: &str| format!("Error: {}{tail}", w.repeat(n));
    let pi_d = "strconv.ParseInt: parsing \"9223372036854775808\": value out of range";
    let pi_h = "strconv.ParseInt: parsing \"8000000000000000\": value out of range";
    let pi_a = "strconv.ParseInt: parsing \"abc\": invalid syntax";
    let pf_u = "strconv.ParseFloat: parsing \"9223372036854775808__0\": invalid syntax";
    let uri = |t: &str| format!("Error: cannot encode {t} as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string");
    let b64 = |t: &str| format!("Error: cannot encode {t} as base64, can only operate on strings");

    let errs: &[(&str, &str, &[&str], String)] = &[
        (ad, ".b | to_json", &[], mj(1, pi_d)), (ad, ".b | to_json(0)", &[], mj(1, pi_d)),
        (ad, ".b | tojson", &[], mj(1, pi_d)), (ad, ".b | @json", &[], mj(1, pi_d)),
        (ad, ".b", jf, mj(1, pi_d)), (ad, ".b", &["--eval-all", "-o", "json", "-I=0"], mj(1, pi_d)),
        (ah, ".b | to_json", &[], mj(1, pi_h)), (ah, ".b", jf, mj(1, pi_h)),
        (aa, ".b | to_json", &[], mj(1, pi_a)), (ae, ".b | to_json", &[], mj(1, "strconv.ParseInt: parsing \"\": invalid syntax")),
        (au, ".b | to_json", &[], mj(1, pf_u)), (au, ".b | @json", &[], mj(1, pf_u)), (au, ".b", jf, mj(1, pf_u)),
        ("a: &a 9223372036854775808\nb: [*a]\n", ".b | to_json", &[], mj(2, pi_d)),
        ("a: &a 9223372036854775808\nb: {k: *a}\n", ".b | to_json", &[], mj(2, pi_d)),
        ("a: &a\n  x: 9223372036854775808\nb: *a\n", ".b | to_json", &[], mj(2, pi_d)),
        ("a: &a [9223372036854775808]\nb: [*a]\n", ".b | to_json", &[], mj(3, pi_d)),
        ("a: &a\n  x: 9223372036854775808\nb:\n  <<: *a\n", ".b | to_json", &[], mj(2, pi_d)),
        (ad, ".b | @base64", &[], b64("!!int")), (ah, ".b | @base64", &[], b64("!!int")),
        (aa, ".b | @base64", &[], b64("!!int")), (ae, ".b | @base64", &[], b64("!!int")),
        (au, ".b | @base64", &[], b64("!!float")), (ad, ".b | @uri", &[], uri("!!int")),
        (ad, ".b | @sh", &[], uri("!!int")), (au, ".b | @uri", &[], uri("!!float")),
        ("a: &a !foo 5\nb: *a\n", ".b | @base64", &[], b64("!foo")),
        (ad, ".a + .b", &[], "Error:  () cannot be added to a !!int ()".into()),
        (ah, ".a - .b", &[], "Error:  () cannot be subtracted from !!int".into()),
        (au, ".a + .b", &[], "Error:  () cannot be added to a !!float ()".into()),
        (dec, "[.a]", jf, mj(2, pi_d)), (dec, "[.a]", &["-o", "json", "-I=0", "--split-exp", "tag"], mj(2, pi_d)),
        (dec, "[.a] | to_json", &[], mj(2, pi_d)), (dec, "[1, .a] | to_json", &[], mj(2, pi_d)),
        (dec, "[.a] | tojson", &[], mj(2, pi_d)), (dec, "[.a] | @json", &[], mj(2, pi_d)),
        (dec, "{\"k\": .a}", jf, mj(2, pi_d)), (dec, "{\"m\": 1, \"k\": .a}", jf, mj(2, pi_d)),
        (dec, "{\"m\": 1, \"k\": .a} | to_json", &[], mj(2, pi_d)), (dec, "{\"k\": 1, \"k\": .a}", jf, mj(2, pi_d)),
        (dec, "{\"k\": 1, \"k\": .a} | to_json", &[], mj(2, pi_d)), (dec, "{\"k\": .a} | to_json", &[], mj(2, pi_d)),
        (dec, "{\"k\": .a} | tojson", &[], mj(2, pi_d)), (dec, "{\"k\": .a} | @json", &[], mj(2, pi_d)),
        (dec, "{\"k\": .a}.k | to_json", &[], mj(1, pi_d)), (dec, "{\"k\": .a}.k + 1", &[], format!("Error: {pi_d}")),
        (dec, "{\"k\": .a}.k < 1", &[], format!("Error: {pi_d}")), (dec, "{\"k\": .a}.k | @base64", &[], b64("!!int")),
        (dec, "[.a][0] + 1", &[], format!("Error: {pi_d}")), (dec, "[.a, 1] | sort", &[], format!("Error: {pi_d}")),
        (dec, "[.a, 1] | min", &[], format!("Error: {pi_d}")), (dec, "[.a, 1] | max", &[], format!("Error: {pi_d}")),
        (hex, "[.a]", jf, mj(2, pi_h)), (hex, "{\"k\": .a}", jf, mj(2, pi_h)),
        (hex, "[.a, 1.0] | sort", &[], "Error: strconv.ParseFloat: parsing \"0x8000000000000000\": invalid syntax".into()),
        (abc, "[.a]", jf, mj(2, pi_a)), (abc, "{\"k\": .a}", jf, mj(2, pi_a)),
        (abc, "{\"k\": .a}.k + 1", &[], format!("Error: {pi_a}")), (abc, "[.a, 1] | sort", &[], format!("Error: {pi_a}")),
        (uf, "[.a]", jf, mj(2, pf_u)), (uf, "{\"k\": .a}", jf, mj(2, pf_u)),
        (uf, "{\"k\": .a} | to_json", &[], mj(2, pf_u)), (uf, "{\"k\": .a}.k + 1", &[], format!("Error: {pf_u}")),
        (uf, "[.a, 1] | sort", &[], format!("Error: {pf_u}")), (uf, "[.a, 1] | min", &[], format!("Error: {pf_u}")),
        (ad, "[.b]", jf, mj(2, pi_d)), (ad, "[.b] | to_json", &[], mj(2, pi_d)),
        (ad, "{\"k\": .b}", jf, mj(2, pi_d)), (ad, "{\"k\": .b} | to_json", &[], mj(2, pi_d)),
        ("- a: 9223372036854775808\n", "map(.a)", jf, mj(2, pi_d)), ("- a: 9223372036854775808\n", "map(.a) | to_json", &[], mj(2, pi_d)),
    ];
    for (doc, filter, flags, want) in errs {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!(
            (err.lines().next().unwrap_or(""), code),
            (want.as_str(), 1),
            "{doc:?} {filter}"
        );
    }
    let oks: &[(&str, &str, &[&str], &str)] = &[
        (ad, ".b | tag", &[], "\n"), (ad, ".b | type", &[], "\n"), (ad, ".b | tostring", &[], "*a\n"),
        (au, ".b | tag", &[], "\n"), (au, ".b | tostring", &[], "*a\n"),
        ("a: &a !foo x\nb: *a\n", ".b | @base64", &[], "eA==\n"), ("a: &a !!str 1\nb: *a\n", ".b | @base64", &[], "MQ==\n"),
        ("a: &a\n  x: 9223372036854775808\nb:\n  <<: *a\n  x: 1\n", ".b | to_json(0)", &[], "{\"x\":1}\n"),
        (dec, "[.a][0] | tag", &[], "!!int\n"), (dec, "{\"k\": .a}.k | tag", &[], "!!int\n"),
        (dec, "{\"k\": .a}.k | tostring", &[], "9223372036854775808\n"), (dec, "{\"k\": .a}.k == \"9223372036854775808\"", &[], "true\n"),
        (dec, "{\"ka\": .a, \"kb\": 1}.k*", &[], "9223372036854775808\n1\n"), (dec, "{\"k\": .a, \"k\": 1} | to_json(0)", &[], "{\"k\":1}\n"),
        (dec, "{\"k\": .a, \"k\": 1}", jf, "{\"k\":1}\n"), (dec, "{\"k\": .a}", &["-o", "props"], "k = 9223372036854775808\n"),
        (dec, "{\"k\": .a, \"m\": 1}", &[], "k: 9223372036854775808\nm: 1\n"),
        ("a: 9223372036854775808 # c1\nb: \"hi\" # c2\n", "{\"k\": .a, \"m\": .b} | to_yaml", &[], "k: 9223372036854775808 # c1\nm: \"hi\" # c2\n\n"),
        ("- a: 9223372036854775808\n  b: \"hi\" # c2\n", "map({\"k\": .a, \"m\": .b})", &[], "- k: 9223372036854775808\n  m: \"hi\" # c2\n"),
        (abc, "{\"k\": .a}", &[], "k: !!int abc\n"), (abc, "{\"k\": .a} | to_yaml", &[], "k: !!int abc\n\n"),
        (abc, "{\"k\": .a}.k | tag", &[], "!!int\n"), (uf, "{\"k\": .a}.k | tag", &[], "!!float\n"),
        ("[2, 1]\n", "map(.) | sort", &[], "[1, 2]\n"), ("[{a: 9223372036854775808}, {a: 1.5}]\n", "map(.a) | sort", &[], "[1.5, 9223372036854775808]\n"),
        (dec, "[.a, 1.0] | sort", &[], "- 1.0\n- 9223372036854775808\n"), (uf, "[.a, \"x\"] | sort", &[], "- 9223372036854775808__0\n- x\n"),
        ("a: !!float 9223372036854775808\n", "{\"k\": .a}", jf, "{\"k\":9223372036854776000.0}\n"),
        ("{\"a\":9223372036854775808}\n", "[.a]", &["-p", "json", "-o", "json", "-I=0"], "[9223372036854775807]\n"),
        ("{\"a\":9223372036854775808}\n", "{\"k\": .a}", &["-p", "json", "-o", "json", "-I=0"], "{\"k\":9223372036854775807}\n"),
    ];
    for &(doc, filter, flags, want) in oks {
        let (out, _, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((out.as_str(), code), (want, 0), "{doc:?} {filter}");
    }
    Ok(())
}
