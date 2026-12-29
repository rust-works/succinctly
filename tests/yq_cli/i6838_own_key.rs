//! #6838: an update body that reads or deletes a mapping's own key, where a `<<` before it merges the
//! same key, changed only the mapping's copy and lost the merged member that the delete uncovers.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// `web` overrides the merged `image`.
const WEB: &str = "base: &base {image: a, ports: 80, env: {p: 1}, t: [5, 6]}\nweb: {<<: *base, image: b, n: 0}\napi: {<<: *base, n: 1}\n";
const LIST: &str = "base: &base {image: a, ports: 80}\nlist: [{<<: *base, image: b}, {<<: *base, image: c}, {<<: *base, n: 1}]\n";

/// (document, filter, stdout without its newline).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (WEB, ".web |= (.ports = 1 | del(.image))", r#"{"base":{"image":"a","ports":1,"env":{"p":1},"t":[5,6]},"web":{"image":"a","ports":1,"env":{"p":1},"t":[5,6],"n":0},"api":{"image":"a","ports":1,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (.n = .image | del(.ports))", r#"{"base":{"image":"a","env":{"p":1},"t":[5,6]},"web":{"env":{"p":1},"t":[5,6],"image":"b","n":"b"},"api":{"image":"a","env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (.n = .image | del(.image))", r#"{"base":{"image":"a","ports":80,"env":{"p":1},"t":[5,6]},"web":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":"b"},"api":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (.ports = .image | del(.image))", r#"{"base":{"image":"a","ports":"b","env":{"p":1},"t":[5,6]},"web":{"image":"a","ports":"b","env":{"p":1},"t":[5,6],"n":0},"api":{"image":"a","ports":"b","env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= del(.image)", r#"{"base":{"image":"a","ports":80,"env":{"p":1},"t":[5,6]},"web":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":0},"api":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, "with(.web; del(.image))", r#"{"base":{"image":"a","ports":80,"env":{"p":1},"t":[5,6]},"web":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":0},"api":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (del(.image) | .n = .image)", r#"{"base":{"image":"a","ports":80,"env":{"p":1},"t":[5,6]},"web":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":"a"},"api":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, r#".web |= (del(.image) | .image = "z")"#, r#"{"base":{"image":"z","ports":80,"env":{"p":1},"t":[5,6]},"web":{"image":"z","ports":80,"env":{"p":1},"t":[5,6],"n":0},"api":{"image":"z","ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (.n = 1 | del(.image) | del(.image))", r#"{"base":{"ports":80,"env":{"p":1},"t":[5,6]},"web":{"ports":80,"env":{"p":1},"t":[5,6],"n":1},"api":{"ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, r#".web |= (select(.image == "b") | .ports = 9)"#, r#"{"base":{"image":"a","ports":9,"env":{"p":1},"t":[5,6]},"web":{"ports":9,"env":{"p":1},"t":[5,6],"image":"b","n":0},"api":{"image":"a","ports":9,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, r#".web |= (select(.image == "a") | .ports = 9)"#, r#"{"base":{"image":"a","ports":80,"env":{"p":1},"t":[5,6]},"web":{"ports":80,"env":{"p":1},"t":[5,6],"image":"b","n":0},"api":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (del(.image, .env) | .ports = 1)", r#"{"base":{"image":"a","ports":1,"t":[5,6]},"web":{"image":"a","ports":1,"t":[5,6],"n":0},"api":{"image":"a","ports":1,"t":[5,6],"n":1}}"#),
    (WEB, ".api |= (.n = .image | del(.image))", r#"{"base":{"ports":80,"env":{"p":1},"t":[5,6]},"web":{"ports":80,"env":{"p":1},"t":[5,6],"image":"b","n":0},"api":{"ports":80,"env":{"p":1},"t":[5,6],"n":"a"}}"#),
    (WEB, "(.web, .api) |= (.n = .image | del(.image))", r#"{"base":{"ports":80,"env":{"p":1},"t":[5,6]},"web":{"ports":80,"env":{"p":1},"t":[5,6],"n":"b"},"api":{"ports":80,"env":{"p":1},"t":[5,6],"n":"a"}}"#),
    (LIST, ".list[] |= (.n = .image | del(.image))", r#"{"base":{"ports":80},"list":[{"ports":80,"n":"b"},{"ports":80,"n":"c"},{"ports":80,"n":"a"}]}"#),
    (LIST, r#".list[] |= (select(.image == "b") | .ports = 1)"#, r#"{"base":{"image":"a","ports":1},"list":[{"ports":1,"image":"b"},{"ports":1,"image":"c"},{"image":"a","ports":1,"n":1}]}"#),
    (LIST, ".list[1] |= del(.image)", r#"{"base":{"image":"a","ports":80},"list":[{"ports":80,"image":"b"},{"image":"a","ports":80},{"image":"a","ports":80,"n":1}]}"#),
    (LIST, ".list[] |= del(.image)", r#"{"base":{"ports":80},"list":[{"ports":80},{"ports":80},{"ports":80,"n":1}]}"#),
];

const BLOCK: &str = "base: &base {image: a, ports: 80} # b\nweb:\n  <<: *base\n  image: b # own\n  n: 0\napi:\n  <<: *base\n";
const ITEMS: &str = "base: &base {image: a, ports: 80}\nlist:\n  - <<: *base\n    image: b # one\n  - <<: *base\n    image: c # two\n";
const ALIASED: &str =
    "base: &base {image: a, ports: 80}\nweb: &web\n  <<: *base\n  image: b # own\nuse: *web\n";

/// (document, filter, stdout).
#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str, &str)] = &[
    (BLOCK, ".web |= del(.image)", "base: &base {image: a, ports: 80} # b\nweb:\n  !!merge <<: *base\n  n: 0\napi:\n  !!merge <<: *base\n"),
    (BLOCK, "with(.web; .ports = 1 | del(.image))", "base: &base {image: a, ports: 1} # b\nweb:\n  !!merge <<: *base\n  n: 0\napi:\n  !!merge <<: *base\n"),
    (BLOCK, r#".web |= (del(.image) | .image = "z")"#, "base: &base {image: z, ports: 80} # b\nweb:\n  !!merge <<: *base\n  n: 0\napi:\n  !!merge <<: *base\n"),
    (BLOCK, r#".web |= (del(.image) | del(.image) | .image = "z")"#, "base: &base {ports: 80} # b\nweb:\n  !!merge <<: *base\n  n: 0\n  image: z\napi:\n  !!merge <<: *base\n"),
    (ITEMS, ".list[] |= (.n = 1 | del(.image))", "base: &base {image: a, ports: 80}\nlist:\n  - !!merge <<: *base\n    n: 1\n  - !!merge <<: *base\n    n: 1\n"),
    (ITEMS, ".list[1] |= del(.image)", "base: &base {image: a, ports: 80}\nlist:\n  - !!merge <<: *base\n    image: b # one\n  - !!merge <<: *base\n"),
    (ALIASED, ".use |= del(.image)", "base: &base {image: a, ports: 80}\nweb: &web\n  !!merge <<: *base\nuse: *web\n"),
];

#[test]
fn test_a_body_that_names_the_own_key_runs_on_the_source_6838() -> Result<()> {
    for (document, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

/// The merge keys stay, and nothing of the deleted key does.
#[test]
fn test_the_yaml_of_an_uncovered_member_6838() -> Result<()> {
    for (document, filter, want) in YAML_ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}
