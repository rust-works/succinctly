//! #2505: a copy of a mapping that merges an anchor (`.new = .web` on `web: {<<: *base}`) is written
//! with the merge, as yq writes it, and so is one that later stages go on to write into. Expected
//! values are captured from yq v4.53.3 unless a row says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const WEB: &str = "base: &b\n  env: prod\n  n: 1\nweb:\n  <<: *b\n  port: 80 # p\n  tag: \"x\"\n";
const LIST: &str = "b: &b {i: 1}\nc: &c {j: 2}\nweb:\n  <<: [*b, *c]\n  port: 80\n";
const SERVICES: &str = "base: &b\n  env: prod\nservices:\n  web:\n    <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n";
/// The target comes before the anchor.
const BEFORE: &str =
    "new: 1\nbase: &b\n  env: prod\n  n: 1\nweb:\n  <<: *b\n  port: 80 # p\n  tag: \"x\"\n";
const JSON: [&str; 2] = ["-o=json", "-I=0"];

/// Each filter's YAML output is as given, and reads back as its JSON output.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, yaml) in rows {
        let got = run_yq_stdin(filter, input, &[])?;
        assert_eq!(got, (yaml.to_string(), 0), "{filter} on {input:?}");
        let json = run_yq_stdin(filter, input, &JSON)?;
        assert_eq!(
            run_yq_stdin(".", yaml, &JSON)?,
            json,
            "{filter} on {input:?}"
        );
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn test_copy_of_a_merging_mapping_keeps_the_merge_2505() -> Result<()> {
    check(&[
        (WEB, ".new = .web", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\n"),
        (WEB, ".new.x.y = .web", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  x:\n    y:\n      !!merge <<: *b\n      port: 80 # p\n      tag: \"x\"\n"),
        (WEB, "(.new, .o) = .web", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\no:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\n"),
        (WEB, ".new = .web | del(.web)", "base: &b\n  env: prod\n  n: 1\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\n"),
        (WEB, ".new = .web | .base.n = 2", "base: &b\n  env: prod\n  n: 2\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\n"),
        (WEB, ".new = .web | .new.n = 7", "base: &b\n  env: prod\n  n: 7\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\n"),
        (WEB, ".new = .web + {\"z\": 1}", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\n  z: 1\n"),
        (WEB, ".new = (.web * {\"port\": 9})", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 9 # p\n  tag: \"x\"\n"),
        (LIST, ".new = .web", "b: &b {i: 1}\nc: &c {j: 2}\nweb:\n  !!merge <<: [*b, *c]\n  port: 80\nnew:\n  !!merge <<: [*b, *c]\n  port: 80\n"),
        (SERVICES, ".services.api = .services.web", "base: &b\n  env: prod\nservices:\n  web:\n    !!merge <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n  api:\n    !!merge <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n"),
    ])
}

/// What a later stage writes in the copy keeps the source's comments and quoting, as yq's node does.
#[test]
#[rustfmt::skip]
fn test_copy_of_a_merging_mapping_written_later_2505() -> Result<()> {
    check(&[
        (WEB, ".new = .web | .new.port = 9", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 9 # p\n  tag: \"x\"\n"),
        (WEB, ".new = .web | .new.port = [1] | .new.tag = 5", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port:\n    - 1\n  tag: 5 # p\n"),
        (WEB, ".new = .web | .new.tag = \"y\"", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"y\"\n"),
        (WEB, ".new = .web | .new.tag |= . + \"y\"", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"xy\"\n"),
        (WEB, ".new = .web | .new.k = [1]", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\n  k:\n    - 1\n"),
        (WEB, ".new = .web | del(.new.port)", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  tag: \"x\"\n"),
        (WEB, "(.new, .o) = .web | .o.port = 9", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\no:\n  !!merge <<: *b\n  port: 9 # p\n  tag: \"x\"\n"),
        (WEB, ".new = .web | del(.new.tag) | .new.tag = \"z\"", "base: &b\n  env: prod\n  n: 1\nweb:\n  !!merge <<: *b\n  port: 80 # p\n  tag: \"x\"\nnew:\n  !!merge <<: *b\n  port: 80 # p\n  tag: z\n"),
        (LIST, ".new = .web | .new.port = 9", "b: &b {i: 1}\nc: &c {j: 2}\nweb:\n  !!merge <<: [*b, *c]\n  port: 80\nnew:\n  !!merge <<: [*b, *c]\n  port: 9\n"),
        (SERVICES, ".services.api = .services.web | .services.api.ports[0] = 90", "base: &b\n  env: prod\nservices:\n  web:\n    !!merge <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n  api:\n    !!merge <<: *b\n    env: dev # own\n    ports: [90, 81]\n    labels:\n      a: 1 # one\n"),
        (SERVICES, ".services.api = .services.web | .services.api.ports = [82]", "base: &b\n  env: prod\nservices:\n  web:\n    !!merge <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n  api:\n    !!merge <<: *b\n    env: dev # own\n    ports: [82]\n    labels:\n      a: 1 # one\n"),
        (SERVICES, ".services.api = .services.web | .services.api.env = \"qa\"", "base: &b\n  env: prod\nservices:\n  web:\n    !!merge <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n  api:\n    !!merge <<: *b\n    env: qa # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n"),
        (SERVICES, ".services.api = .services.web | .services.api.labels.b = 2", "base: &b\n  env: prod\nservices:\n  web:\n    !!merge <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n  api:\n    !!merge <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n      b: 2\n"),
        (SERVICES, ".services.api = .services.web | .services.api.labels = {\"b\": 2}", "base: &b\n  env: prod\nservices:\n  web:\n    !!merge <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      a: 1 # one\n  api:\n    !!merge <<: *b\n    env: dev # own\n    ports: [80, 81]\n    labels:\n      b: 2\n"),
    ])
}

/// The keys are written out where the copy is replaced or exploded, and where the anchor would come
/// after the alias (yq writes `<<: *b` there, which it cannot read back).
#[test]
#[rustfmt::skip]
fn test_copy_of_a_merging_mapping_written_out_2505() -> Result<()> {
    for (input, filter, merges) in [
        (BEFORE, ".new = .web", 1),
        (WEB, "explode(.web) | .new = .web", 0),
        (WEB, ".new = .web | explode(.new)", 1),
        (WEB, r#".new = .web | .new = {"env": "prod", "n": 1, "port": 80, "tag": "x"}"#, 1),
    ] {
        let (yaml, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((yaml.matches("<<").count(), code), (merges, 0), "{filter}: {yaml}");
        let json = run_yq_stdin(filter, input, &JSON)?;
        assert_eq!(run_yq_stdin(".", &yaml, &JSON)?, json, "{filter}: {yaml}");
    }
    Ok(())
}
