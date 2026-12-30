//! #4223: the `select` of a `..` write, or of any other write or `del` target, asks `has` of a
//! mapping that merges another with `<<`. yq's `has` sees the mapping's own keys and the `<<`, not
//! what the merge brings in. Every expected value was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const COMPOSE: &str = "\
x-base: &b
  image: a
  tag: 1
services:
  web:
    <<: *b
    port: 80
  db:
    <<: *b
    image: pg
  api:
    image: api
    port: 81
    tag: 5
";

const COMPOSE_ROWS: &[(&str, &str)] = &[
    (
        r#"(.. | select(has("tag")).tag) |= . + 1"#,
        r#"{"x-base":{"image":"a","tag":2},"services":{"web":{"image":"a","tag":2,"port":80},"db":{"tag":2,"image":"pg"},"api":{"image":"api","port":81,"tag":6}}}"#,
    ),
    (
        r#"(.. | select(has("tag")) | .tag) += 1"#,
        r#"{"x-base":{"image":"a","tag":2},"services":{"web":{"image":"a","tag":2,"port":80},"db":{"tag":2,"image":"pg"},"api":{"image":"api","port":81,"tag":6}}}"#,
    ),
    (
        r#"(.services[] | select(has("tag"))).tag += 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":6}}}"#,
    ),
    (
        r#"(.services[] | select(has("image")) | .image) = "n""#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"n"},"api":{"image":"n","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services[] | select(has("image"))).new = "n""#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg","new":"n"},"api":{"image":"api","port":81,"tag":5,"new":"n"}}}"#,
    ),
    (
        r#"with(.services[] | select(has("tag")); .tag += 1)"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":6}}}"#,
    ),
    (
        r#"del(.services[] | select(has("image")))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80}}}"#,
    ),
    (
        r#"del(.services[] | select(has("tag")) | .port)"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg"},"api":{"image":"api","tag":5}}}"#,
    ),
    (
        r#"del(.services[] | select(has("tag") | not))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services[] | select(has("tag") | not)).new = 9"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80,"new":9},"db":{"tag":1,"image":"pg","new":9},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services[] | select(has("tag") | not) | .tag) = 9"#,
        r#"{"x-base":{"image":"a","tag":9},"services":{"web":{"image":"a","tag":9,"port":80},"db":{"tag":9,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"del(.services[] | select(has("<<")))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services[] | select(has("<<")) | .port) = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":1},"db":{"tag":1,"image":"pg","port":1},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services.web | select(has("tag"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#".k = 1 | del(.services[] | select(has("tag")))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg"}},"k":1}"#,
    ),
    (
        r#"del(.services.web.port) | del(.services[] | select(has("tag")))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1},"db":{"tag":1,"image":"pg"}}}"#,
    ),
    (
        r#"del(.x-base.image) | del(.services[] | select(has("image")))"#,
        r#"{"x-base":{"tag":1},"services":{"web":{"tag":1,"port":80}}}"#,
    ),
    (
        r#".x-base.tag = 7 | (.services[] | select(has("tag"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":7},"services":{"web":{"image":"a","tag":7,"port":80},"db":{"tag":7,"image":"pg"},"api":{"image":"api","port":81,"tag":5,"new":1}}}"#,
    ),
    (
        r#".services.web.tag = 7 | (.services[] | select(has("tag"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":7},"services":{"web":{"image":"a","tag":7,"port":80},"db":{"tag":7,"image":"pg"},"api":{"image":"api","port":81,"tag":5,"new":1}}}"#,
    ),
    (
        r#".services.web.k = 7 | (.services[] | select(has("k"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80,"k":7,"new":1},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#".services.web = {"tag": 1} | (.services[] | select(has("tag"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"tag":1,"new":1},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5,"new":1}}}"#,
    ),
    (
        r#"explode(.) | (.services[] | select(has("tag"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80,"new":1},"db":{"tag":1,"image":"pg","new":1},"api":{"image":"api","port":81,"tag":5,"new":1}}}"#,
    ),
    (
        r#"del(.services.web["<<"]) | del(.services[] | select(has("<<")))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"port":80},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services[] | select(.port == 80 and has("tag"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services[] | select(has("port") and has("tag"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5,"new":1}}}"#,
    ),
    (
        r#".services | del(.[] | select(has("tag"))) | keys"#,
        r#"["web","db"]"#,
    ),
    (
        r#".services | (.[] | select(has("tag"))).new = 1 | .[] | select(has("new")) | key"#,
        r#""api""#,
    ),
    (
        r#"del(.services[] | select((select(.port == 99) | has("tag") | not) and ([1] | length) == 1))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"del(.services[] | select((select(.port == 80) | has("tag") | not) and ([1] | length) == 1))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services[] | select(select(.port == 99) | has("<<"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services[] | select(select(.port == 80) | has("<<"))).new = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80,"new":1},"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#"(.services[] | select(has("tag") == false)).new = 1"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"web":{"image":"a","tag":1,"port":80,"new":1},"db":{"tag":1,"image":"pg","new":1},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#".services.web += {"tag": 1} | del(.services[] | select(has("tag")))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"db":{"tag":1,"image":"pg"}}}"#,
    ),
    (
        r#".services.web *= {"tag": 1} | del(.services.web | select(has("tag")))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#". * {"services": {"web": {"tag": 1}}} | del(.services.web | select(has("tag")))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
    (
        r#". *= {"services": {"web": {"tag": 1}}} | del(.services.web | select(has("tag")))"#,
        r#"{"x-base":{"image":"a","tag":1},"services":{"db":{"tag":1,"image":"pg"},"api":{"image":"api","port":81,"tag":5}}}"#,
    ),
];

const ITEMS: &str = "\
base: &b {p: 1}
s:
  - <<: *b
  - p: 8
  - *b
m:
  k: {<<: *b, q: 2}
";

const ITEMS_ROWS: &[(&str, &str)] = &[
    (
        r#"del(.s[] | select(has("p")))"#,
        r#"{"base":{"p":1},"s":[{"p":1},{"p":1}],"m":{"k":{"p":1,"q":2}}}"#,
    ),
    (
        r#"(.s[] | select(has("p"))).n = 0"#,
        r#"{"base":{"p":1},"s":[{"p":1},{"p":8,"n":0},{"p":1}],"m":{"k":{"p":1,"q":2}}}"#,
    ),
    (
        r#"(.m | select(.k | has("p"))).n = 0"#,
        r#"{"base":{"p":1},"s":[{"p":1},{"p":8},{"p":1}],"m":{"k":{"p":1,"q":2}}}"#,
    ),
    (
        r#"(.m | select(.k | has("q"))).n = 0"#,
        r#"{"base":{"p":1},"s":[{"p":1},{"p":8},{"p":1}],"m":{"k":{"p":1,"q":2},"n":0}}"#,
    ),
    (
        r#"del(.m[] | select(has("p") or has("q")))"#,
        r#"{"base":{"p":1},"s":[{"p":1},{"p":8},{"p":1}],"m":{}}"#,
    ),
    (
        r#"del(.m[] | select(has("p") and has("q")))"#,
        r#"{"base":{"p":1},"s":[{"p":1},{"p":8},{"p":1}],"m":{"k":{"p":1,"q":2}}}"#,
    ),
    (
        r#"del(.s[] | select((select(.p == 99) | has("p") | not) and ([1] | length) == 1))"#,
        r#"{"base":{"p":1},"s":[{"p":1},{"p":8},{"p":1}],"m":{"k":{"p":1,"q":2}}}"#,
    ),
    (
        r#"del(.s[2] | select((select(.p == 1) | has("p") | not) and ([1] | length) == 1))"#,
        r#"{"base":{"p":1},"s":[{"p":1},{"p":8}],"m":{"k":{"p":1,"q":2}}}"#,
    ),
];

#[test]
fn has_in_a_target_reads_the_own_keys_of_a_merging_mapping_4223() -> Result<()> {
    for (doc, rows) in [(COMPOSE, COMPOSE_ROWS), (ITEMS, ITEMS_ROWS)] {
        for (filter, expected) in rows {
            let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
            assert_eq!((stdout.trim_end(), code), (*expected, 0), "{filter}");
        }
    }
    Ok(())
}

/// The services that only inherit the key keep their `<<` and their comments as well as their place.
#[test]
fn a_delete_by_has_keeps_the_merge_of_what_it_keeps_4223() -> Result<()> {
    let doc = COMPOSE
        .replace("  web:", "  # w\n  web:")
        .replace("port: 80", "port: 80 # p");
    let rows = [
        (
            r#"del(.services[] | select(has("image")))"#,
            "\
x-base: &b
  image: a
  tag: 1
services:
  # w
  web:
    !!merge <<: *b
    port: 80 # p
",
        ),
        (
            r#"del(.services[] | select(has("tag")))"#,
            "\
x-base: &b
  image: a
  tag: 1
services:
  # w
  web:
    !!merge <<: *b
    port: 80 # p
  db:
    !!merge <<: *b
    image: pg
",
        ),
        (
            r#".k = 1 | del(.services[] | select(has("tag")))"#,
            "\
x-base: &b
  image: a
  tag: 1
services:
  # w
  web:
    !!merge <<: *b
    port: 80 # p
  db:
    !!merge <<: *b
    image: pg
k: 1
",
        ),
    ];
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, &doc, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
