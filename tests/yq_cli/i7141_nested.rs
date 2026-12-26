//! #7141 Part 6: container-wrapping objects (`{"m": .k}`), computed string-key objects
//! (`{(.name): .a}`), and nested/rebuilt constructed containers (`[[.a]]`, `[{"k": .a}]`,
//! `{"m": [.a]}`, `map([.a])`, `map({"k": .a})`, `[.a] | [.]`, `+`/`*`, `reverse`, `flatten`,
//! slice, `to_entries`, `as $x`) holding `[2^63, 2^64)` integers, invalid `!!int` tags, or plain
//! underscore-run `!!float` scalars. Every expected result is verified against yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

#[test]
#[rustfmt::skip]
fn nested_and_container_constructed_bad_int_and_float_7141() -> Result<()> {
    let dec = "a: 9223372036854775808\nb: 0x8000000000000000\nk:\n  x: 9223372036854775808\nok:\n  x: 1\narr: [9223372036854775808, 1]\nname: x\n";
    let (hex, oct) = ("a: 0x8000000000000000\nk:\n  x: 0x8000000000000000\n", "a: 0o1000000000000000000000\n");
    let bin = "a: 0b1000000000000000000000000000000000000000000000000000000000000000\n";
    let (abc, uf) = ("a: !!int abc\nk:\n  x: !!int abc\n", "a: 9223372036854775808__0\nk:\n  x: 9223372036854775808__0\n");
    let ali = "a: &a 9223372036854775808\nb: *a\nk: &k\n  x: 9223372036854775808\nm: *k\n";
    let seq = "- a: 9223372036854775808\n  k:\n    x: 9223372036854775808\n";
    let jf: &[&str] = &["-o", "json", "-I=0"];
    let w = "json: error calling MarshalJSON for type *yqlib.CandidateNode: ";
    let mj = |n: usize, tail: &str| format!("Error: {}{tail}", w.repeat(n));
    let pi_d = "strconv.ParseInt: parsing \"9223372036854775808\": value out of range";
    let pi_h = "strconv.ParseInt: parsing \"8000000000000000\": value out of range";
    let pi_o = "strconv.ParseInt: parsing \"1000000000000000000000\": value out of range";
    let pi_b = "strconv.ParseInt: parsing \"0b1000000000000000000000000000000000000000000000000000000000000000\": invalid syntax";
    let pi_a = "strconv.ParseInt: parsing \"abc\": invalid syntax";
    let pf_u = "strconv.ParseFloat: parsing \"9223372036854775808__0\": invalid syntax";

    let errs: &[(&str, &str, &[&str], String)] = &[
        (dec, "{\"m\": .k}", jf, mj(3, pi_d)), (dec, "{\"m\": .k} | to_json", &[], mj(3, pi_d)), (dec, "{\"m\": .k} | tojson", &[], mj(3, pi_d)),
        (dec, "{\"m\": .k} | @json", &[], mj(3, pi_d)), (dec, "{\"m\": .arr}", jf, mj(3, pi_d)), (dec, "{\"m\": .arr} | to_json", &[], mj(3, pi_d)),
        (dec, "{\"m\": .k}.m | to_json", &[], mj(2, pi_d)), (dec, "{\"m\": .k}.m.x + 1", &[], format!("Error: {pi_d}")), (dec, "{\"m\": 1, \"m\": .k}", jf, mj(3, pi_d)),
        (dec, "[[.a]]", jf, mj(3, pi_d)), (dec, "[[.a]] | to_json", &[], mj(3, pi_d)), (dec, "[[.a]] | (to_json)", &[], mj(3, pi_d)),
        (dec, "[[.a]] | to_json(0)", &[], mj(3, pi_d)), (dec, "[[.a]] | tojson", &[], mj(3, pi_d)), (dec, "[[.a]] | @json", &[], mj(3, pi_d)),
        (dec, "[[[.a]]]", jf, mj(4, pi_d)), (dec, "[[[.a]]] | to_json", &[], mj(4, pi_d)), (dec, "[{\"k\": .a}]", jf, mj(3, pi_d)),
        (dec, "[{\"k\": .a}] | to_json", &[], mj(3, pi_d)), (dec, "[{\"k\": 1, \"k\": .a}]", jf, mj(3, pi_d)), (dec, "[{\"k\": 1, \"k\": .a}] | to_json", &[], mj(3, pi_d)),
        (dec, "{\"m\": [.a]}", jf, mj(3, pi_d)), (dec, "{\"m\": [.a]} | to_json", &[], mj(3, pi_d)), (dec, "{\"m\": {\"k\": .a}}", jf, mj(3, pi_d)),
        (dec, "{\"m\": {\"k\": .a}} | to_json", &[], mj(3, pi_d)), (dec, "[{\"m\": .k}]", jf, mj(4, pi_d)), (dec, "[{\"m\": .k}] | to_json", &[], mj(4, pi_d)),
        (dec, "[{\"m\": .arr}]", jf, mj(4, pi_d)), (dec, "[1, [.a]]", jf, mj(3, pi_d)), (dec, "[1, [.a]] | to_json", &[], mj(3, pi_d)),
        (dec, "[.ok, [.a]]", jf, mj(3, pi_d)), (dec, "[.ok, [.a]] | to_json", &[], mj(3, pi_d)), (dec, "{\"m\": [.a], \"n\": 1}", jf, mj(3, pi_d)),
        (dec, "{\"a\": .a, \"b\": [.b]}", jf, mj(2, pi_d)), (dec, "{\"a\": [.b], \"b\": [.a]}", jf, mj(3, pi_h)), (dec, "[[.a], [.b]]", jf, mj(3, pi_d)),
        (dec, "(.a, .ok) | [[.]]", jf, mj(3, pi_d)), (dec, "{(.name): .a}", jf, mj(2, pi_d)), (dec, "{(.name): .a} | to_json", &[], mj(2, pi_d)),
        (dec, "{(\"x\"): .a}", jf, mj(2, pi_d)), (dec, "{(.name): .k}", jf, mj(3, pi_d)), (dec, "{(.name): .k} | to_json", &[], mj(3, pi_d)),
        (dec, "{(.name): .a}.x + 1", &[], format!("Error: {pi_d}")), (dec, "{(.name): 1, (.name): .a}", jf, mj(2, pi_d)), (dec, "{(.name): 1, (.name): .a} | to_json", &[], mj(2, pi_d)),
        (dec, "{(1): .a}", jf, mj(2, pi_d)), (dec, "[.a] | [.]", jf, mj(3, pi_d)), (dec, "[.a] | [.] | to_json", &[], mj(3, pi_d)),
        (dec, "[.a] | {\"k\": .}", jf, mj(3, pi_d)), (dec, "{\"k\": .a} | [.]", jf, mj(3, pi_d)), (dec, "{\"k\": .a} | {\"m\": .}", jf, mj(3, pi_d)),
        (dec, "[[.a]][0] | to_json", &[], mj(2, pi_d)), (dec, "[{\"k\": .a}][0] | to_json", &[], mj(2, pi_d)), (dec, "{\"m\": [.a]}.m | to_json", &[], mj(2, pi_d)),
        (dec, "[{\"m\": .k}][0].m | to_json", &[], mj(2, pi_d)), (dec, "[[.a], [1]] | flatten", jf, mj(2, pi_d)), (dec, "[[.a], [1]] | flatten | to_json", &[], mj(2, pi_d)),
        (dec, "[.a, 1] | reverse", jf, mj(2, pi_d)), (dec, "[.a, 1] | reverse | to_json", &[], mj(2, pi_d)), (dec, "[1, .a] | .[1:]", jf, mj(2, pi_d)),
        (dec, "[1, .a] | .[1:] | to_json", &[], mj(2, pi_d)), (dec, "[.a] + [1]", jf, mj(2, pi_d)), (dec, "[1] + [.a]", jf, mj(2, pi_d)),
        (dec, "{\"k\": .a} + {\"m\": 1}", jf, mj(2, pi_d)), (dec, "{\"m\": 1} + {\"k\": .a} | to_json", &[], mj(2, pi_d)), (dec, "{\"k\": 1} + {\"k\": .a}", jf, mj(2, pi_d)),
        (dec, "{\"k\": .a} * {\"m\": 1}", jf, mj(2, pi_d)), (dec, "{\"k\": 1} * {\"k\": .a}", jf, mj(2, pi_d)), (dec, "{\"k\": .a} | to_entries", jf, mj(3, pi_d)),
        (dec, ".a as $x | [[$x]]", jf, mj(3, pi_d)), (dec, ".k as $x | {\"m\": $x}", jf, mj(3, pi_d)), (seq, "map([.a])", jf, mj(3, pi_d)),
        (seq, "map([.a]) | to_json", &[], mj(3, pi_d)), (seq, "map({\"k\": .a})", jf, mj(3, pi_d)), (seq, "map({\"k\": .a}) | to_json", &[], mj(3, pi_d)),
        (seq, "map({\"m\": .k})", jf, mj(4, pi_d)), (seq, "map({\"m\": .k}) | to_json", &[], mj(4, pi_d)), (seq, ".[] | [{\"k\": .a}]", jf, mj(3, pi_d)),
        (seq, ".[] | [1, [.a]]", jf, mj(3, pi_d)), (seq, ".[] | {\"k\": .a}", jf, mj(2, pi_d)), (hex, "{\"m\": .k}", jf, mj(3, pi_h)), (hex, "[[.a]]", jf, mj(3, pi_h)),
        (oct, "[[.a]]", jf, mj(3, pi_o)), (bin, "[[.a]]", jf, mj(3, pi_b)), (abc, "{\"m\": .k}", jf, mj(3, pi_a)),
        (abc, "[{\"k\": .a}] | to_json", &[], mj(3, pi_a)), (uf, "{\"m\": .k}", jf, mj(3, pf_u)), (uf, "[[.a]] | to_json", &[], mj(3, pf_u)),
        (ali, "{\"m\": .m}", jf, mj(3, pi_d)), (ali, "[[.b]]", jf, mj(3, pi_d)), (ali, "[{\"k\": .b}] | to_json", &[], mj(3, pi_d)),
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
        (dec, "{\"m\": .k}.m.x | tag", &[], "!!int\n"), (dec, "{(.name): .a}.x | tag", &[], "!!int\n"), (dec, "{\"m\": .ok}", jf, "{\"m\":{\"x\":1}}\n"),
        (dec, "{\"m\": .k, \"m\": 1}", jf, "{\"m\":1}\n"), (dec, "[{\"k\": .a, \"k\": 1}]", jf, "[{\"k\":1}]\n"), (dec, "{(.name): .a, (.name): 1}", jf, "{\"x\":1}\n"),
        (dec, "{(.a): 1}", jf, "{\"9223372036854775808\":1}\n"), (dec, "{\"k\": .a} + {\"k\": 1}", jf, "{\"k\":1}\n"), (dec, "{\"k\": .a} * {\"k\": 1}", jf, "{\"k\":1}\n"),
        (dec, "[[.a | tostring]]", jf, "[[\"9223372036854775808\"]]\n"), (dec, "[[1]]", jf, "[[1]]\n"), (dec, "{\"m\": .k}", &[], "m:\n  x: 9223372036854775808\n"),
        (dec, "{\"m\": .k}", &["-o", "props"], "m.x = 9223372036854775808\n"),
        ("a: 9223372036854775808\nk:\n  x: 9223372036854775808 # c2\n", "{\"m\": .k} | to_yaml", &[], "m:\n  x: 9223372036854775808 # c2\n\n"),
        ("a: \"9223372036854775808\"\nk:\n  x: \"9223372036854775808\"\n", "[[.a]]", jf, "[[\"9223372036854775808\"]]\n"),
        ("a: \"9223372036854775808\"\nk:\n  x: \"9223372036854775808\"\n", "{\"m\": .k}", jf, "{\"m\":{\"x\":\"9223372036854775808\"}}\n"),
        ("a: !!float 9223372036854775808\nk:\n  x: !!float 9223372036854775808\n", "[[.a]]", jf, "[[9223372036854776000.0]]\n"),
        ("a: !!float 9223372036854775808\nk:\n  x: !!float 9223372036854775808\n", "{\"m\": .k}", jf, "{\"m\":{\"x\":9223372036854776000.0}}\n"),
        ("a: &a\n  x: 9223372036854775808\nb:\n  <<: *a\n  x: 1\n", "{\"m\": .b}", jf, "{\"m\":{\"x\":1}}\n"),
        ("{\"a\":9223372036854775808,\"k\":{\"x\":9223372036854775808}}\n", "[[.a]]", &["-p", "json", "-o", "json", "-I=0"], "[[9223372036854775807]]\n"),
        ("{\"a\":9223372036854775808,\"k\":{\"x\":9223372036854775808}}\n", "{\"m\": .k}", &["-p", "json", "-o", "json", "-I=0"], "{\"m\":{\"x\":9223372036854775807}}\n"),
        (dec, "{(1): 1}", jf, "{\"1\":1}\n"), (uf, ".a + \"\"", jf, "\"9223372036854775808__0\"\n"), (uf, "[[.a + \"\"]]", jf, "[[\"9223372036854775808__0\"]]\n"),
        ("a: 9223372036854775808__0 # c\n", ".a + \"\" | tag", &[], "!!str\n"), (hex, "[[.a + \"\"]]", jf, "[[\"0x8000000000000000\"]]\n"),
    ];
    for &(doc, filter, flags, want) in oks {
        let (out, _, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((out.as_str(), code), (want, 0), "{doc:?} {filter}");
    }
    // `!!null`-tagged containers do not raise a false `ParseInt` error (#3563 tracks reading them as `null`).
    for (doc, filter) in [
        ("b: !!null [9223372036854775808]\n", "{\"m\": .b}"),
        ("b: !!null {x: 9223372036854775808}\n", "[{\"m\": .b}]"),
    ] {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, doc, jf)?;
        assert_eq!((err.as_str(), code), ("", 0), "{doc:?} {filter}");
    }
    Ok(())
}
