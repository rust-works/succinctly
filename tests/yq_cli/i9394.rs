//! #9394: a key that only a `<<` merge brings into a mapping is no key of it to yq's `*=`: `?`
//! does not create it, and every other merge writes it as a new key of the mapping's own, appended
//! last and merged with nothing of what was inherited. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const ONE: &str = "x: &x {p: 1}\nm: {n: 3, e: {<<: *x, q: 1}}\nz: *x\n";
const DEEP: &str = "x: &x {p: {a: 1}, s: [1, 2]}\nm: {n: 3, e: {<<: *x, q: 1}}\n";
const LIST: &str = "x: &x {p: 1}\ny: &y {p: 2, r: 3}\nm: {n: 3, e: {<<: [*x, *y], q: 1}}\n";
const NULL: &str = "x: &x {p: null}\nm: {n: 3, e: {<<: *x, q: 1}}\n";
const AFTER: &str = "x: &x {p: 1}\nm: {n: 3, e: {p: 2, <<: *x}}\nz: *x\n";

/// `(filter, input, yq's YAML output, yq's `-o=json -I=0` output)`.
const ROWS: &[(&str, &str, &str, &str)] = &[
    (".m.e *=n {\"p\": 5}", ONE, "x: &x {p: 1}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: 5}}\nz: *x\n", "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":1}}\n"),
    (".m.e *=n {\"p\": {\"b\": 2}}", DEEP, "x: &x {p: {a: 1}, s: [1, 2]}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: {b: 2}}}\n", "{\"x\":{\"p\":{\"a\":1},\"s\":[1,2]},\"m\":{\"n\":3,\"e\":{\"s\":[1,2],\"q\":1,\"p\":{\"b\":2}}}}\n"),
    (".m.e *=n {\"p\": 5}", LIST, "x: &x {p: 1}\ny: &y {p: 2, r: 3}\nm: {n: 3, e: {!!merge <<: [*x, *y], q: 1, p: 5}}\n", "{\"x\":{\"p\":1},\"y\":{\"p\":2,\"r\":3},\"m\":{\"n\":3,\"e\":{\"p\":5,\"r\":3,\"q\":1}}}\n"),
    (".m *=n {\"e\": {\"p\": 5}}", ONE, "x: &x {p: 1}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: 5}}\nz: *x\n", "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":1}}\n"),
    (". *=n {\"m\": {\"e\": {\"p\": 5}}}", ONE, "x: &x {p: 1}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: 5}}\nz: *x\n", "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":1}}\n"),
    (".m.e *= {\"p\": 5}", ONE, "x: &x {p: 1}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: 5}}\nz: *x\n", "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":1}}\n"),
    (".m.e *= {\"p\": {\"b\": 2}}", DEEP, "x: &x {p: {a: 1}, s: [1, 2]}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: {b: 2}}}\n", "{\"x\":{\"p\":{\"a\":1},\"s\":[1,2]},\"m\":{\"n\":3,\"e\":{\"s\":[1,2],\"q\":1,\"p\":{\"b\":2}}}}\n"),
    (".m.e *=d {\"s\": [7]}", DEEP, "x: &x {p: {a: 1}, s: [1, 2]}\nm: {n: 3, e: {!!merge <<: *x, q: 1, s: [7]}}\n", "{\"x\":{\"p\":{\"a\":1},\"s\":[1,2]},\"m\":{\"n\":3,\"e\":{\"p\":{\"a\":1},\"q\":1,\"s\":[7]}}}\n"),
    (".m.e *=+ {\"s\": [7]}", DEEP, "x: &x {p: {a: 1}, s: [1, 2]}\nm: {n: 3, e: {!!merge <<: *x, q: 1, s: [7]}}\n", "{\"x\":{\"p\":{\"a\":1},\"s\":[1,2]},\"m\":{\"n\":3,\"e\":{\"p\":{\"a\":1},\"q\":1,\"s\":[7]}}}\n"),
    (".m.e *= {\"p\": 5}", LIST, "x: &x {p: 1}\ny: &y {p: 2, r: 3}\nm: {n: 3, e: {!!merge <<: [*x, *y], q: 1, p: 5}}\n", "{\"x\":{\"p\":1},\"y\":{\"p\":2,\"r\":3},\"m\":{\"n\":3,\"e\":{\"p\":5,\"r\":3,\"q\":1}}}\n"),
    (".m.e *= {\"p\": 5} | .x.p = 7", ONE, "x: &x {p: 7}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: 5}}\nz: *x\n", "{\"x\":{\"p\":7},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":7}}\n"),
    (".m.e *=n {\"p\": 5} | .x.p = 7", ONE, "x: &x {p: 7}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: 5}}\nz: *x\n", "{\"x\":{\"p\":7},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":7}}\n"),
    (".m.e *= {\"p\": 5} | .x.k = 2", ONE, "x: &x {p: 1, k: 2}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: 5}}\nz: *x\n", "{\"x\":{\"p\":1,\"k\":2},\"m\":{\"n\":3,\"e\":{\"k\":2,\"q\":1,\"p\":5}},\"z\":{\"p\":1,\"k\":2}}\n"),
    (".m.e *= {\"p\": 5} | .m.e *=n {\"p\": 9}", ONE, "x: &x {p: 1}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: 5}}\nz: *x\n", "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":1}}\n"),
    (".m.n = 4 | .m.e *=? {\"p\": 5}", ONE, "x: &x {p: 1}\nm: {n: 4, e: {!!merge <<: *x, q: 1}}\nz: *x\n", "{\"x\":{\"p\":1},\"m\":{\"n\":4,\"e\":{\"p\":1,\"q\":1}},\"z\":{\"p\":1}}\n"),
    (".m.n = 4 | .m *=? {\"e\": {\"p\": 5, \"q\": 8}}", LIST, "x: &x {p: 1}\ny: &y {p: 2, r: 3}\nm: {n: 4, e: {!!merge <<: [*x, *y], q: 8}}\n", "{\"x\":{\"p\":1},\"y\":{\"p\":2,\"r\":3},\"m\":{\"n\":4,\"e\":{\"p\":1,\"r\":3,\"q\":8}}}\n"),
    (".m.e *=n {\"q\": 8, \"t\": 2}", ONE, "x: &x {p: 1}\nm: {n: 3, e: {!!merge <<: *x, q: 1, t: 2}}\nz: *x\n", "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"p\":1,\"q\":1,\"t\":2}},\"z\":{\"p\":1}}\n"),
    (".m.e *=? {\"q\": 8, \"t\": 2}", ONE, "x: &x {p: 1}\nm: {n: 3, e: {!!merge <<: *x, q: 8}}\nz: *x\n", "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"p\":1,\"q\":8}},\"z\":{\"p\":1}}\n"),
    (".m.e *= {\"p\": null} | .x.p = 7", NULL, "x: &x {p: 7}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: null}}\n", "{\"x\":{\"p\":7},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":null}}}\n"),
    (".m.e *= {\"p\": 1}", NULL, "x: &x {p: null}\nm: {n: 3, e: {!!merge <<: *x, q: 1, p: 1}}\n", "{\"x\":{\"p\":null},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":1}}}\n"),
];

/// `(filter, input, yq's `-o=json -I=0` output)` where the YAML output differs.
const READS: &[(&str, &str, &str)] = &[
    (".m.e *=? {\"p\": 5}", AFTER, "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"p\":1}},\"z\":{\"p\":1}}\n"),
    (".m.n = 4 | .m.e *=? {\"p\": 5}", AFTER, "{\"x\":{\"p\":1},\"m\":{\"n\":4,\"e\":{\"p\":1}},\"z\":{\"p\":1}}\n"),
    (".m.e *=n {\"p\": 5}", AFTER, "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"p\":1}},\"z\":{\"p\":1}}\n"),
    ("(.x, .m.e) *= {\"p\": 5}", ONE, "{\"x\":{\"p\":5},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":5}}\n"),
    ("(.x, .m.e) *=? {\"p\": 5}", LIST, "{\"x\":{\"p\":5},\"y\":{\"p\":2,\"r\":3},\"m\":{\"n\":3,\"e\":{\"p\":5,\"r\":3,\"q\":1}}}\n"),
];

#[test]
fn a_merged_key_is_no_key_of_the_mapping_to_a_merge_9394() -> Result<()> {
    for &(filter, input, yaml, json) in ROWS {
        for (args, expected) in [(&[][..], yaml), (&["-o=json", "-I=0"][..], json)] {
            let (stdout, code) = run_yq_stdin(filter, input, args)?;
            assert_eq!(
                (stdout.as_str(), code),
                (expected, 0),
                "{filter} over {input:?}"
            );
        }
    }
    for &(filter, input, expected) in READS {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}
