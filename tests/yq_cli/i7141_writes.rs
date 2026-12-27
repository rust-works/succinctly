//! #7141 Part 7: scalar/container reads out of nested constructed containers (`[[.a]][0][0]`,
//! `[{"k": .a}][0].k`, `{"m": [.a]}.m[0]`, `{"a": {"b": .a}}.a.b`, `[{"m": .k}][0].m.x`) and
//! writes (`.c = 1`, `.b = .a`, `.b = .k`, `del(.ok)`, `.arr += [2]`, `.ok |= . + 1`,
//! `.b = .a | del(.a)`, `.b = [.a] | del(.a)`, plus overwrite/delete/retag/style negative cases)
//! over `[2^63, 2^64)` ints, invalid `!!int` tags, and underscore-run `!!float` scalars. Every row
//! is verified against yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

#[test]
#[rustfmt::skip]
fn nested_reads_and_writes_bad_int_and_float_7141() -> Result<()> {
    let dec = "a: 9223372036854775808\nk:\n  x: 9223372036854775808\nok: 1\narr: [9223372036854775808, 1]\n";
    let (hex, abc, uf) = ("a: 0x8000000000000000\nb: \"old\"\nok: 1\n", "a: !!int abc\nok: 1\n", "a: 9223372036854775808__0\nok: 1\n");
    let (d1, h1) = ("a: 9223372036854775808\nok: 1\n", "a: 0x8000000000000000\nok: 1\n");
    let (ali, ali_h, ali_a) = ("a: &a 9223372036854775808\nb: *a\nok: 1\n", "a: &a 0x8000000000000000\nb: *a\nok: 1\n", "a: &a !!int abc\nb: *a\nok: 1\n");
    let jf: &[&str] = &["-o", "json", "-I=0"];
    let w = "json: error calling MarshalJSON for type *yqlib.CandidateNode: ";
    let mj = |n: usize, tail: &str| format!("Error: {}{tail}", w.repeat(n));
    let pi_d = "strconv.ParseInt: parsing \"9223372036854775808\": value out of range";
    let pi_h = "strconv.ParseInt: parsing \"8000000000000000\": value out of range";
    let pi_a = "strconv.ParseInt: parsing \"abc\": invalid syntax";
    let pi_e = "strconv.ParseInt: parsing \"\": invalid syntax";
    let pf_u = "strconv.ParseFloat: parsing \"9223372036854775808__0\": invalid syntax";
    let b64 = "Error: cannot encode !!int as base64, can only operate on strings";

    let errs: &[(&str, &str, &[&str], String)] = &[
        (dec, "[[.a]][0][0]", jf, mj(1, pi_d)), (dec, "[[.a]][0][0] | to_json", &[], mj(1, pi_d)), (dec, "[[.a]][0][0] | @json", &[], mj(1, pi_d)),
        (dec, "[[.a]][0][0] + 1", &[], format!("Error: {pi_d}")), (dec, "[[.a]][0][0] < 1", &[], format!("Error: {pi_d}")), (dec, "[[.a]][0][0] | @base64", &[], b64.into()),
        (dec, "[[.a]][-1][-1] + 1", &[], format!("Error: {pi_d}")), (dec, "[[.a]] | (.[0][0] + 1)", &[], format!("Error: {pi_d}")), (dec, "[{\"k\": .a}][0].k + 1", &[], format!("Error: {pi_d}")),
        (dec, "[{\"k\": .a}][0].k | to_json", &[], mj(1, pi_d)), (dec, "{\"m\": [.a]}.m[0] + 1", &[], format!("Error: {pi_d}")), (dec, "{\"m\": [.a]}.m[0] | to_json", &[], mj(1, pi_d)),
        (dec, "{\"a\": {\"b\": .a}}.a.b + 1", &[], format!("Error: {pi_d}")), (dec, "{\"a\": {\"b\": .a}}.a.b | to_json", &[], mj(1, pi_d)), (dec, "[{\"m\": .k}][0].m.x + 1", &[], format!("Error: {pi_d}")),
        (dec, "[{\"m\": .k}][0].m | to_json", &[], mj(2, pi_d)), (hex, "[[.a]][0][0] + 1", &[], format!("Error: {pi_h}")), (hex, "[[.a]][0][0]", jf, mj(1, pi_h)),
        (abc, "[[.a]][0][0] + 1", &[], format!("Error: {pi_a}")), (uf, "[[.a]][0][0] + 1", &[], format!("Error: {pf_u}")), (uf, "[[.a]][0][0]", jf, mj(1, pf_u)),
        (ali, "[[.b]][0][0]", jf, mj(1, pi_d)), (dec, ".c = 1", jf, mj(2, pi_d)), (dec, ".c = 1 | to_json", &[], mj(2, pi_d)),
        (dec, ".c = 1 | @json", &[], mj(2, pi_d)), (dec, ".c = 1 | tojson", &[], mj(2, pi_d)), (dec, ".c = 1 | .a + 1", &[], format!("Error: {pi_d}")),
        (dec, ".b = .a", jf, mj(2, pi_d)), (dec, ".b = .a | to_json", &[], mj(2, pi_d)), (dec, ".b = .a | .b", jf, mj(1, pi_d)),
        (dec, ".b = .a | .b + 1", &[], format!("Error: {pi_d}")), (dec, ".b = .a | .b | @base64", &[], b64.into()), (dec, ".b = .k", jf, mj(2, pi_d)),
        (dec, "del(.ok)", jf, mj(2, pi_d)), (dec, ".arr += [2]", jf, mj(2, pi_d)), (dec, ".ok |= . + 1", jf, mj(2, pi_d)),
        ("a: 9223372036854775808\n", ".b = .a | del(.a)", jf, mj(2, pi_d)), ("a: 9223372036854775808\n", ".b = .a | del(.a) | .b + 1", &[], format!("Error: {pi_d}")),
        ("a: 9223372036854775808\n", ".b = [.a] | del(.a)", jf, mj(3, pi_d)), (hex, ".c = 1", jf, mj(2, pi_h)), (hex, ".b = .a | del(.a)", jf, mj(2, pi_h)),
        (abc, ".c = 1", jf, mj(2, pi_a)), (abc, ".b = .a | del(.a)", jf, mj(2, pi_a)), (uf, ".c = 1", jf, mj(2, pf_u)),
        (uf, ".b = .a | del(.a)", jf, mj(2, pf_u)), ("a: !!int \"\"\n", ".c = 1", jf, mj(2, pi_e)), ("a: !!int\n", ".c = 1", jf, mj(2, pi_e)),
        ("a: !!int \"9223372036854775808\"\n", ".c = 1", jf, mj(2, pi_d)), ("9223372036854775808\n", ". |= .", jf, mj(1, pi_d)), (ali, ".c = 1", jf, mj(2, pi_d)),
        (ali, "del(.a)", jf, mj(2, pi_d)), (ali_h, "del(.a)", jf, mj(2, pi_h)), (ali_a, "del(.a)", jf, mj(2, pi_a)),
        ("arr: [9223372036854775808, 1]\n", ".arr += [2]", jf, mj(3, pi_d)), ("a: 0x8000000000000000\n", ".a style = \"double\"", jf, mj(2, pi_h)),
        (dec, ".a |= .", jf, mj(2, pi_d)), ("silent:\n  x: 1\na: 9223372036854775808\n", ".c = 1", jf, mj(2, pi_d)),
    ];
    for (doc, filter, flags, want) in errs {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((err.lines().next().unwrap_or(""), code), (want.as_str(), 1), "{doc:?} {filter}");
    }
    let oks: &[(&str, &str, &[&str], &str)] = &[
        (dec, "[[.a]][0][0] | tag", &[], "!!int\n"), (dec, "[[.a]][0][0] | type", &[], "!!int\n"), (dec, "[[.a]][0][0] | tostring", &[], "9223372036854775808\n"),
        (dec, "[[.a]][0][0] == \"9223372036854775808\"", &[], "true\n"), (dec, "[[.a]] | (.[0][0] | tag)", &[], "!!int\n"), (dec, "[{\"k\": .a}][0].k | tag", &[], "!!int\n"),
        (dec, "{\"m\": [.a]}.m[0] | tag", &[], "!!int\n"), (dec, "{\"a\": {\"b\": .a}}.a.b | tag", &[], "!!int\n"), (dec, "[{\"m\": .k}][0].m.x | tag", &[], "!!int\n"),
        (dec, "[[.ok]][0][0] | tag", &[], "!!int\n"), (dec, "[[.a, 1]][0][1] | tag", &[], "!!int\n"), (dec, "[[.a]] | length", &[], "1\n"),
        (hex, "[[.a]][0][0] | tag", &[], "!!int\n"), (abc, "[[.a]][0][0] | tag", &[], "!!int\n"), (uf, "[[.a]][0][0] | tag", &[], "!!float\n"),
        (ali, "[[.b]][0][0] | tag", &[], "\n"), ("a: \"9223372036854775808\"\n", "[[.a]][0][0] | tag", &[], "!!str\n"), (dec, ".c = 1 | .a | tag", &[], "!!int\n"),
        (dec, ".b = .a | .b | tag", &[], "!!int\n"), (dec, ".b = .a | .b | tostring", &[], "9223372036854775808\n"), (dec, ".b = .k | .b.x | tag", &[], "!!int\n"),
        (dec, "del(.ok) | .a | tag", &[], "!!int\n"), ("a: 9223372036854775808\n", ".b = .a | del(.a) | .b | tag", &[], "!!int\n"),
        (hex, ".c = 1", &[], "a: 0x8000000000000000\nb: \"old\"\nok: 1\nc: 1\n"), (hex, ".b = .a", &[], "a: 0x8000000000000000\nb: 0x8000000000000000\nok: 1\n"),
        (uf, ".b = .a", &[], "a: 9223372036854775808__0\nok: 1\nb: 9223372036854775808__0\n"), (abc, ".b = .a", &[], "a: !!int abc\nok: 1\nb: !!int abc\n"),
        (d1, ".a = 1", jf, "{\"a\":1,\"ok\":1}\n"), (d1, "del(.a)", jf, "{\"ok\":1}\n"), (d1, ".a |= 1", jf, "{\"a\":1,\"ok\":1}\n"),
        (d1, ".a = 1 | to_json(0)", &[], "{\"a\":1,\"ok\":1}\n"), (d1, "del(.a) | to_json(0)", &[], "{\"ok\":1}\n"),
        ("k:\n  x: 9223372036854775808\n", ".k.x = 1", jf, "{\"k\":{\"x\":1}}\n"), ("k:\n  x: 9223372036854775808\n", "del(.k.x)", jf, "{\"k\":{}}\n"),
        ("arr: [9223372036854775808, 1]\n", ".arr[0] = 1", jf, "{\"arr\":[1,1]}\n"), (abc, ".a = \"abc\"", jf, "{\"a\":\"abc\",\"ok\":1}\n"), (abc, ".a = \"abc\"", &[], "a: abc\nok: 1\n"),
        ("a: 0x8000000000000000\n", ".a = \"0x8000000000000000\"", jf, "{\"a\":\"0x8000000000000000\"}\n"), ("a: 0x8000000000000000\n", ".a = \"0x8000000000000000\"", &[], "a: \"0x8000000000000000\"\n"),
        ("a: 9223372036854775808\n", ".a tag = \"!!str\"", jf, "{\"a\":\"9223372036854775808\"}\n"), (abc, ".a tag = \"!!str\"", jf, "{\"a\":\"abc\",\"ok\":1}\n"), (ali, ".a = 1", jf, "{\"a\":1,\"b\":1,\"ok\":1}\n"),
        ("a: !!int 5\nb: 9223372036854775808\n", ".b = 1", jf, "{\"a\":5,\"b\":1}\n"), ("a: ~\nb: 9223372036854775808\n", ".b = 1", jf, "{\"a\":null,\"b\":1}\n"),
        ("a: \"9223372036854775808\"\n", ".c = 1", jf, "{\"a\":\"9223372036854775808\",\"c\":1}\n"), ("a: !!float 9223372036854775808\n", ".c = 1", jf, "{\"a\":9223372036854776000.0,\"c\":1}\n"),
        ("{\"a\":9223372036854775808}\n", ".c = 1", &["-p", "json", "-o", "json", "-I=0"], "{\"a\":9223372036854775807,\"c\":1}\n"),
        ("a: 0x8000000000000000\n", ".a style = \"double\"", &[], "a: \"0x8000000000000000\"\n"),
        ("a: 0x8000000000000000\ns: \"0x8000000000000000\"\n", ".a = .s", jf, "{\"a\":\"0x8000000000000000\",\"s\":\"0x8000000000000000\"}\n"),
        ("a: 9223372036854775808__0\nb: !!int \"5\"\n", ".b = .a", &[], "a: 9223372036854775808__0\nb: 9223372036854775808__0\n"),
        ("a: 9223372036854775808__0\nb: !!float \"1.5\"\n", ".b = .a", &[], "a: 9223372036854775808__0\nb: !!float \"9223372036854775808__0\"\n"),
        (ali_h, ".a = \"0x8000000000000000\"", jf, "{\"a\":\"0x8000000000000000\",\"b\":\"0x8000000000000000\",\"ok\":1}\n"), (ali_h, ".a tag = \"!!str\"", jf, "{\"a\":\"0x8000000000000000\",\"b\":\"0x8000000000000000\",\"ok\":1}\n"),
        (ali_a, ".a = \"abc\"", jf, "{\"a\":\"abc\",\"b\":\"abc\",\"ok\":1}\n"), (ali_a, ".a tag = \"!!str\"", jf, "{\"a\":\"abc\",\"b\":\"abc\",\"ok\":1}\n"),
        (abc, ".a |= \"abc\"", jf, "{\"a\":\"abc\",\"ok\":1}\n"), (h1, ".a |= \"0x8000000000000000\"", jf, "{\"a\":\"0x8000000000000000\",\"ok\":1}\n"),
        (h1, ".a = (\"0x\" + \"8000000000000000\")", jf, "{\"a\":\"0x8000000000000000\",\"ok\":1}\n"), (h1, ".a |= (. + \"\")", jf, "{\"a\":\"0x8000000000000000\",\"ok\":1}\n"),
        (h1, ".a |= tostring", jf, "{\"a\":\"0x8000000000000000\",\"ok\":1}\n"), (d1, ".a = (9223372036854775808.0 + 0)", jf, "{\"a\":9.223372036854776e+18,\"ok\":1}\n"),
        (ali_h, ".c = 1 | .a", &[], "0x8000000000000000\n"),
    ];
    for &(doc, filter, flags, want) in oks {
        let (out, _, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((out.as_str(), code), (want, 0), "{doc:?} {filter}");
    }
    for doc in ["b: !!null [9223372036854775808]\n", "b: !!null {x: 9223372036854775808}\n"] {
        let (_, err, code) = run_yq_stdin_with_stderr(".c = 1", doc, jf)?;
        assert_eq!((err.as_str(), code), ("", 0), "{doc:?}");
    }
    Ok(())
}
