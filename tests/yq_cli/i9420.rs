//! #9420: yq encodes a node of the document as it was written, flow style and comments included, also
//! on the right side of an assignment and in an update body, where `tostring`, `to_yaml`, `@yaml` and
//! a string interpolation wrote it in block style here.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const FLOW: &str = "a: {n: 1}\nl: [3, 4]\n";
const NEST: &str = "b:\n  - 1 # c\n  - {x: [2]}\nd: {q: \"s\"}\nz: ~\n";
const REF: &str = "x: &x {p: 1, q: [2]}\ny: *x\nv:\n  - *x\n  - {h: 2}\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (FLOW, ".l = \"\\(.l)\"", "{\"a\":{\"n\":1},\"l\":\"[3, 4]\"}\n"),
    (FLOW, ".l |= tostring", "{\"a\":{\"n\":1},\"l\":\"[3, 4]\"}\n"),
    (FLOW, ".l |= to_yaml", "{\"a\":{\"n\":1},\"l\":\"[3, 4]\\n\"}\n"),
    (FLOW, ".l |= @yaml", "{\"a\":{\"n\":1},\"l\":\"[3, 4]\\n\"}\n"),
    (FLOW, ".x = (.l | tostring)", "{\"a\":{\"n\":1},\"l\":[3,4],\"x\":\"[3, 4]\"}\n"),
    (FLOW, ".x = \"\\(.a) and \\(.l)\"", "{\"a\":{\"n\":1},\"l\":[3,4],\"x\":\"{n: 1} and [3, 4]\"}\n"),
    (FLOW, ".[] |= tostring", "{\"a\":\"{n: 1}\",\"l\":\"[3, 4]\"}\n"),
    (FLOW, "with(.l; . = tostring)", "{\"a\":{\"n\":1},\"l\":\"[3, 4]\"}\n"),
    (FLOW, ".x += (.l | tostring)", "{\"a\":{\"n\":1},\"l\":[3,4],\"x\":\"[3, 4]\"}\n"),
    (FLOW, ".x = (.l | tostring | length)", "{\"a\":{\"n\":1},\"l\":[3,4],\"x\":6}\n"),
    (FLOW, ".x = {\"t\": [.l | tostring]}", "{\"a\":{\"n\":1},\"l\":[3,4],\"x\":{\"t\":[\"[3, 4]\"]}}\n"),
    (FLOW, ".l |= [tostring]", "{\"a\":{\"n\":1},\"l\":[\"[3, 4]\"]}\n"),
    (NEST, ".b = \"\\(.b)\"", "{\"b\":\"- 1 # c\\n- {x: [2]}\",\"d\":{\"q\":\"s\"},\"z\":null}\n"),
    (NEST, ".b[1] |= \"v=\\(.)\"", "{\"b\":[1,\"v={x: [2]}\"],\"d\":{\"q\":\"s\"},\"z\":null}\n"),
    (NEST, ".b[-1].x |= tostring", "{\"b\":[1,{\"x\":\"[2]\"}],\"d\":{\"q\":\"s\"},\"z\":null}\n"),
    (NEST, ".b |= map(tostring)", "{\"b\":[\"1\",\"{x: [2]}\"],\"d\":{\"q\":\"s\"},\"z\":null}\n"),
    (NEST, ".d |= \"\\(.q) \\(.)\"", "{\"b\":[1,{\"x\":[2]}],\"d\":\"s {q: \\\"s\\\"}\",\"z\":null}\n"),
    (NEST, ".n = (.b | to_yaml(4))", "{\"b\":[1,{\"x\":[2]}],\"d\":{\"q\":\"s\"},\"z\":null,\"n\":\"- 1 # c\\n- {x: [2]}\\n\"}\n"),
    (NEST, ".n = (.b[] | tostring)", "{\"b\":[1,{\"x\":[2]}],\"d\":{\"q\":\"s\"},\"z\":null,\"n\":\"{x: [2]}\"}\n"),
    (NEST, ".z = (.z | tostring)", "{\"b\":[1,{\"x\":[2]}],\"d\":{\"q\":\"s\"},\"z\":\"~\"}\n"),
    (REF, ".n = (.y | tostring)", "{\"x\":{\"p\":1,\"q\":[2]},\"y\":{\"p\":1,\"q\":[2]},\"v\":[{\"p\":1,\"q\":[2]},{\"h\":2}],\"n\":\"*x\"}\n"),
    (REF, ".n = (.v | tostring)", "{\"x\":{\"p\":1,\"q\":[2]},\"y\":{\"p\":1,\"q\":[2]},\"v\":[{\"p\":1,\"q\":[2]},{\"h\":2}],\"n\":\"- *x\\n- {h: 2}\"}\n"),
    (REF, ".v[] |= tostring", "{\"x\":{\"p\":1,\"q\":[2]},\"y\":{\"p\":1,\"q\":[2]},\"v\":[\"*x\",\"{h: 2}\"]}\n"),
    (FLOW, ".x = 1 | .y = (.l | tostring)", "{\"a\":{\"n\":1},\"l\":[3,4],\"x\":1,\"y\":\"[3, 4]\"}\n"),
    (FLOW, ".x = (.l | .[0] = 9 | .[0] | tostring)", "{\"a\":{\"n\":1},\"l\":[9,4],\"x\":\"9\"}\n"),
];

#[test]
fn a_write_encodes_a_node_as_it_was_written_9420() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter} over {doc:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
