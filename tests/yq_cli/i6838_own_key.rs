//! #6838: an update body that reads or deletes a mapping's own key, where a `<<` before it merges the
//! same key, changed only the mapping's copy and lost the merged member that the delete uncovers.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// `web` overrides the merged `image`.
const WEB: &str = "base: &base {image: a, ports: 80, env: {p: 1}, t: [5, 6]}\nweb: {<<: *base, image: b, n: 0}\napi: {<<: *base, n: 1}\n";
const LIST: &str = "base: &base {image: a, ports: 80}\nlist: [{<<: *base, image: b}, {<<: *base, image: c}, {<<: *base, n: 1}]\n";

/// `v` has its own `x` before the `<<`, which yq keeps when `base` loses `x`.
const SIBLING: &str =
    "base: &base {x: 9, image: a}\nweb: {<<: *base, image: b}\nv: {x: 1, <<: *base}\n";
/// The same for `image`.
const SIBLING_IMAGE: &str =
    "base: &base {x: 9, image: a}\nweb: {<<: *base, image: b}\nv: {image: c, <<: *base}\n";
/// The mapping itself has such an `x`.
const FIRST: &str = "base: &base {x: 9, image: a}\nweb: {x: 1, <<: *base, image: b}\n";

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
    (SIBLING, ".web |= del(.image)", r#"{"base":{"x":9,"image":"a"},"web":{"x":9,"image":"a"},"v":{"x":9,"image":"a"}}"#),
    (SIBLING, ".web |= (del(.image) | .x = 3)", r#"{"base":{"x":3,"image":"a"},"web":{"x":3,"image":"a"},"v":{"x":3,"image":"a"}}"#),
    (FIRST, ".web |= (.n = 1 | del(.image))", r#"{"base":{"x":9,"image":"a"},"web":{"x":9,"image":"a","n":1}}"#),
    (FIRST, ".web |= (del(.image) | .x = 3)", r#"{"base":{"x":3,"image":"a"},"web":{"x":3,"image":"a"}}"#),
];

/// (document, filter, yq's stdout, ours): of two deleted keys, one stands before a `<<` somewhere. The
/// mapping there loses its own `x` with that of `base`, as after `del(.base.x)`, and a body that would
/// newly run on the source for naming `image` stays with the run over the mapping's copy.
#[rustfmt::skip]
const STILL_DIVERGENT: &[(&str, &str, &str, &str)] = &[
    (SIBLING, ".web |= (del(.image) | del(.x))", r#"{"base":{"image":"a"},"web":{"image":"a"},"v":{"x":1,"image":"a"}}"#, r#"{"base":{"image":"a"},"web":{"image":"a"},"v":{"image":"a"}}"#),
    (SIBLING, ".web |= del(.image, .x)", r#"{"base":{"image":"a"},"web":{"image":"a"},"v":{"x":1,"image":"a"}}"#, r#"{"base":{"image":"a"},"web":{},"v":{"image":"a"}}"#),
    (SIBLING, ".web |= (del(.x) | .n = .image)", r#"{"base":{"image":"a"},"web":{"image":"b","n":"b"},"v":{"x":1,"image":"a"}}"#, r#"{"base":{"x":9,"image":"a"},"web":{"image":"b","n":"b"},"v":{"x":9,"image":"a"}}"#),
    (SIBLING_IMAGE, ".web |= (del(.image) | del(.image))", r#"{"base":{"x":9},"web":{"x":9},"v":{"image":"c","x":9}}"#, r#"{"base":{"x":9,"image":"a"},"web":{"x":9},"v":{"image":"a","x":9}}"#),
    (FIRST, ".web |= (del(.image) | del(.x))", r#"{"base":{"image":"a"},"web":{"x":1,"image":"a"}}"#, r#"{"base":{"image":"a"},"web":{"image":"a"}}"#),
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

#[test]
fn test_a_second_delete_of_a_key_before_a_merge_6838() -> Result<()> {
    for (document, filter, yq, ours) in STILL_DIVERGENT {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*ours, 0), "{filter}");
        assert_ne!(ours, yq, "{filter} now matches yq: move the row to ROWS");
    }
    Ok(())
}

/// The merge keys stay, and nothing of the deleted key does, where the member of the source is a plain
/// scalar with no comment. Another one is written out (`limitations.md`).
#[test]
fn test_the_yaml_of_an_uncovered_member_6838() -> Result<()> {
    for (document, filter, want) in YAML_ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}
