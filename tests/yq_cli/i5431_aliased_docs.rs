//! #5431: an array written in several steps in a document that has aliases or `<<` merges elsewhere.
//! Each item keeps its own comment and quotes, as in a document with none. Every row was captured
//! live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const COMPOSE: &str = "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - \"80:80\" # http\n      - '443:443' # tls\n      - 22:22 # ssh\n    env:\n      <<: *log\n      A: 1 # a\n  db:\n    ports: [\"1:1\", \"2:2\"] # db\n";
const OWN: &str = "x-base: &base\n  image: \"i\" # i\nservices:\n  web:\n    <<: *base\n    ports:\n      - \"80:80\" # http\n      - '443:443' # tls\n      - 22:22 # ssh\n  db:\n    <<: [*base]\n    ports: [\"1:1\", '2:2'] # db\n";
const SEQ: &str = "x: &x 1 # x\ny: *x # y\narr:\n  - c # cc\n  # ha\n  - \"a\" # ca\n\n  - b # cb\n  # foot\nk: v # ck\n# end\n";
const SIMPLE: &str =
    "x: &x 1 # x\ny: *x # y\narr:\n  - c # cc\n  - \"a\" # ca\n  - b # cb\nk: v # ck\n";
const MAPS: &str =
    "x: &x {p: 1} # x\narr:\n  - k: b # c1\n    v: 1 # v1\n  - k: 'a' # c2\n    v: 2\nz: *x # z\n";
const TAIL: &str = "x: &x 1\ny: [*x, 2] # y\narr:\n  - c # cc\n  - 'a' # ca\n  - b # cb\n# end\n";
const MULTI: &str = "x: &x 1 # x\ny: *x # y\n---\narr:\n  - c # cc\n  - 'a' # ca\n  - b # cb\n";
const IN: &str = "x: &x a # x\narr:\n  - c # cc\n  - *x # cx\n  - 'b' # cb\nk: &k\n  l:\n    - 2 # c2\nz: *k\nm:\n  <<: *k\n  n:\n    - d # cd\n*x : [5, 4] # c5\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn an_array_beside_aliases_elsewhere_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (COMPOSE, r#"del(.services.web.ports[0]) | .services.web.ports += ["9:9"]"#, "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - '443:443' # tls\n      - 22:22 # ssh\n      - 9:9\n    env:\n      !!merge <<: *log\n      A: 1 # a\n  db:\n    ports: [\"1:1\", \"2:2\"] # db\n"),
        (COMPOSE, r#"del(.services.web.ports[] | select(. == "80:80")) | .services.web.ports += ["9:9"]"#, "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - '443:443' # tls\n      - 22:22 # ssh\n      - 9:9\n    env:\n      !!merge <<: *log\n      A: 1 # a\n  db:\n    ports: [\"1:1\", \"2:2\"] # db\n"),
        (COMPOSE, r#".services.web.ports -= ["80:80"] | .services.web.ports += ["9:9"]"#, "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - '443:443' # tls\n      - 22:22 # ssh\n      - 9:9\n    env:\n      !!merge <<: *log\n      A: 1 # a\n  db:\n    ports: [\"1:1\", \"2:2\"] # db\n"),
        (COMPOSE, r#".services.web.ports |= map(select(. != "80:80")) | .services.web.ports += ["9:9"]"#, "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - '443:443' # tls\n      - 22:22 # ssh\n      - 9:9\n    env:\n      !!merge <<: *log\n      A: 1 # a\n  db:\n    ports: [\"1:1\", \"2:2\"] # db\n"),
        (COMPOSE, r#".services.web.ports[0] = "8080:80" | .services.web.ports |= sort"#, "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - 22:22 # ssh\n      - '443:443' # tls\n      - \"8080:80\" # http\n    env:\n      !!merge <<: *log\n      A: 1 # a\n  db:\n    ports: [\"1:1\", \"2:2\"] # db\n"),
        (COMPOSE, r#".services.web.ports |= reverse | .services.web.ports[0] = "9:9""#, "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - 9:9 # ssh\n      - '443:443' # tls\n      - \"80:80\" # http\n    env:\n      !!merge <<: *log\n      A: 1 # a\n  db:\n    ports: [\"1:1\", \"2:2\"] # db\n"),
        (COMPOSE, r#".services.web.ports[0] = "8:8" | .services.web.ports = ["9:9"] + .services.web.ports"#, "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - 9:9\n      - \"8:8\" # http\n      - '443:443' # tls\n      - 22:22 # ssh\n    env:\n      !!merge <<: *log\n      A: 1 # a\n  db:\n    ports: [\"1:1\", \"2:2\"] # db\n"),
        (COMPOSE, r#"del(.services.web.ports[0]) | .services.web.ports = .services.web.ports + ["9:9"] | .services.db.ports[0] = "7:7""#, "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - '443:443' # tls\n      - 22:22 # ssh\n      - 9:9\n    env:\n      !!merge <<: *log\n      A: 1 # a\n  db:\n    ports: [\"7:7\", \"2:2\"] # db\n"),
        (COMPOSE, r#".services.db.ports |= reverse | .services.db.ports[0] = "7:7""#, "x-log: &log\n  driver: json # d\nservices:\n  web:\n    logging: *log # l\n    ports:\n      - \"80:80\" # http\n      - '443:443' # tls\n      - 22:22 # ssh\n    env:\n      !!merge <<: *log\n      A: 1 # a\n  db:\n    ports: [\"7:7\", \"1:1\"] # db\n"),
    ];
    assert_rows(rows)
}

#[test]
fn comments_around_the_array_and_other_documents_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SEQ, r#".arr[0] = "z" | .arr |= sort"#, "x: &x 1 # x\ny: *x # y\narr:\n  # ha\n  - \"a\" # ca\n  - b # cb\n  # foot\n\n  - z # cc\nk: v # ck\n# end\n"),
        (SEQ, r#"del(.arr[0]) | .arr += ["n"]"#, "x: &x 1 # x\ny: *x # y\narr:\n  # ha\n  - \"a\" # ca\n  - b # cb\n  # foot\n\n  - n\nk: v # ck\n# end\n"),
        (SEQ, r#"del(.arr[-1]) | .arr = ["n"] + .arr"#, "x: &x 1 # x\ny: *x # y\narr:\n  - n\n  - c # cc\n  # ha\n  - \"a\" # ca\nk: v # ck\n# end\n"),
        (SEQ, r#".arr["1"] = "z" | .arr |= reverse"#, "x: &x 1 # x\ny: *x # y\narr:\n  - b # cb\n  # foot\n\n  # ha\n  - \"z\" # ca\n  - c # cc\nk: v # ck\n# end\n"),
        (SEQ, r#".new = ["b", "a"] | .new[0] = "z" | .new |= sort"#, "x: &x 1 # x\ny: *x # y\narr:\n  - c # cc\n  # ha\n  - \"a\" # ca\n  - b # cb\n  # foot\nk: v # ck\n# end\n\nnew:\n  - a\n  - z\n"),
        (TAIL, r#"del(.arr[1]) | .arr += ["n"]"#, "x: &x 1\ny: [*x, 2] # y\narr:\n  - c # cc\n  - b # cb\n  - n\n# end\n"),
        (TAIL, r#".arr |= sort | .arr += ["n"]"#, "x: &x 1\ny: [*x, 2] # y\narr:\n  - 'a' # ca\n  - b # cb\n  - c # cc\n  - n\n# end\n"),
        (MULTI, r#"del(.arr[0]) | .arr += ["n"]"#, "x: &x 1 # x\ny: *x # y\narr:\n  - n\n---\narr:\n  - 'a' # ca\n  - b # cb\n  - n\n"),
    ];
    assert_rows(rows)
}

#[test]
fn moved_items_beside_aliases_elsewhere_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SIMPLE, r#".arr[] |= . + "q" | .arr |= reverse"#, "x: &x 1 # x\ny: *x # y\narr:\n  - bq # cb\n  - \"aq\" # ca\n  - cq # cc\nk: v # ck\n"),
        (SIMPLE, r#".arr |= .[1:] | .arr += ["n"] | .k = "w""#, "x: &x 1 # x\ny: *x # y\narr:\n  - \"a\" # ca\n  - b # cb\n  - n\nk: w # ck\n"),
        (SIMPLE, r".arr |= sort | del(.arr[0], .arr[1])", "x: &x 1 # x\ny: *x # y\narr:\n  - c # cc\nk: v # ck\n"),
        (SIMPLE, r#".arr |= reverse | .arr[2] = "z""#, "x: &x 1 # x\ny: *x # y\narr:\n  - b # cb\n  - \"a\" # ca\n  - z # cc\nk: v # ck\n"),
        (MAPS, r".arr |= sort_by(.k) | .arr[0].v = 9", "x: &x {p: 1} # x\narr:\n  - k: 'a' # c2\n    v: 9\n  - k: b # c1\n    v: 1 # v1\nz: *x # z\n"),
        (MAPS, r"del(.arr[0].v) | .arr |= reverse", "x: &x {p: 1} # x\narr:\n  - k: 'a' # c2\n    v: 2\n  - k: b # c1\nz: *x # z\n"),
        (MAPS, r".arr |= map(.v = 7) | .arr |= reverse", "x: &x {p: 1} # x\narr:\n  - k: 'a' # c2\n    v: 7\n  - k: b # c1\n    v: 7 # v1\nz: *x # z\n"),
        (MAPS, r".arr |= reverse | del(.arr[0].v)", "x: &x {p: 1} # x\narr:\n  - k: 'a' # c2\n  - k: b # c1\n    v: 1 # v1\nz: *x # z\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_key_of_its_own_beside_a_merge_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (OWN, r#"del(.services.web.ports[0]) | .services.web.ports += ["9:9"]"#, "x-base: &base\n  image: \"i\" # i\nservices:\n  web:\n    !!merge <<: *base\n    ports:\n      - '443:443' # tls\n      - 22:22 # ssh\n      - 9:9\n  db:\n    !!merge <<: [*base]\n    ports: [\"1:1\", '2:2'] # db\n"),
        (OWN, r#".services.web.ports[0] = "8080:80" | .services.web.ports |= sort"#, "x-base: &base\n  image: \"i\" # i\nservices:\n  web:\n    !!merge <<: *base\n    ports:\n      - 22:22 # ssh\n      - '443:443' # tls\n      - \"8080:80\" # http\n  db:\n    !!merge <<: [*base]\n    ports: [\"1:1\", '2:2'] # db\n"),
        (OWN, r#".services.web.ports |= reverse | .services.web.ports[0] = "9:9""#, "x-base: &base\n  image: \"i\" # i\nservices:\n  web:\n    !!merge <<: *base\n    ports:\n      - 9:9 # ssh\n      - '443:443' # tls\n      - \"80:80\" # http\n  db:\n    !!merge <<: [*base]\n    ports: [\"1:1\", '2:2'] # db\n"),
        (OWN, r#"del(.services.db.ports[0]) | .services.db.ports += ["7:7"]"#, "x-base: &base\n  image: \"i\" # i\nservices:\n  web:\n    !!merge <<: *base\n    ports:\n      - \"80:80\" # http\n      - '443:443' # tls\n      - 22:22 # ssh\n  db:\n    !!merge <<: [*base]\n    ports: ['2:2', '7:7'] # db\n"),
        (OWN, r#"del(.services.web.ports) | .services.web.ports = ["7:7"] | .services.db.ports[0] = "3:3""#, "x-base: &base\n  image: \"i\" # i\nservices:\n  web:\n    !!merge <<: *base\n    ports:\n      - 7:7\n  db:\n    !!merge <<: [*base]\n    ports: [\"3:3\", '2:2'] # db\n"),
    ];
    assert_rows(rows)
}

#[test]
fn writes_that_reach_an_alias_or_a_merge_are_matched_at_once_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (IN, r#".arr += ["n"] | .arr |= reverse"#, "x: &x a # x\narr:\n  - n\n  - 'b' # cb\n  - *x # cx\n  - c # cc\nk: &k\n  l:\n    - 2 # c2\nz: *k\nm:\n  !!merge <<: *k\n  n:\n    - d # cd\n*x : [5, 4] # c5\n"),
        (IN, r#".arr |= reverse | .arr += ["n"]"#, "x: &x a # x\narr:\n  - 'b' # cb\n  - *x # cx\n  - c # cc\n  - n\nk: &k\n  l:\n    - 2 # c2\nz: *k\nm:\n  !!merge <<: *k\n  n:\n    - d # cd\n*x : [5, 4] # c5\n"),
        (IN, r".k.l += [3] | .k.l[0] = 9", "x: &x a # x\narr:\n  - c # cc\n  - *x # cx\n  - 'b' # cb\nk: &k\n  l:\n    - 9 # c2\n    - 3\nz: *k\nm:\n  !!merge <<: *k\n  n:\n    - d # cd\n*x : [5, 4] # c5\n"),
        (IN, r#".m.l += [3] | .m.n += ["f"]"#, "x: &x a # x\narr:\n  - c # cc\n  - *x # cx\n  - 'b' # cb\nk: &k\n  l:\n    - 2 # c2\n    - 3\nz: *k\nm:\n  !!merge <<: *k\n  n:\n    - d # cd\n    - f\n*x : [5, 4] # c5\n"),
        (IN, r#".m.new += ["f"] | .m.new |= reverse"#, "x: &x a # x\narr:\n  - c # cc\n  - *x # cx\n  - 'b' # cb\nk: &k\n  l:\n    - 2 # c2\nz: *k\nm:\n  !!merge <<: *k\n  n:\n    - d # cd\n  new:\n    - f\n*x : [5, 4] # c5\n"),
        (IN, r".m.l[0] = 7 | .m.l += [8]", "x: &x a # x\narr:\n  - c # cc\n  - *x # cx\n  - 'b' # cb\nk: &k\n  l:\n    - 7 # c2\n    - 8\nz: *k\nm:\n  !!merge <<: *k\n  n:\n    - d # cd\n*x : [5, 4] # c5\n"),
    ];
    assert_rows(rows)
}
