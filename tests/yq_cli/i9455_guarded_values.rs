//! #9455: a `map_values` body that asks a condition before it writes through an alias, and conditions
//! that ask a node for a text (`test`, `contains`). The write reaches the anchor's node.
//!
//! Every row is yq v4.53.3's answer, except where a test says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "x-env: &env {LOG: info, PORT: 80}\nservices:\n  web: {image: w1, env: *env}\n  api: {image: p1, env: *env}\n  db: {image: d1, env: {LOG: warn}}\njobs: [*env, {LOG: trace}, *env]\nall: {web: *env, own: {LOG: info}}\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_select_in_a_map_values_body_writes_to_the_shared_node_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".services |= map_values(select(.image == "w1") | .env.LOG = "debug")"#, r#"{"x-env":{"LOG":"debug","PORT":80},"services":{"web":{"image":"w1","env":{"LOG":"debug","PORT":80}},"api":{"image":"p1","env":{"LOG":"debug","PORT":80}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"debug","PORT":80},{"LOG":"trace"},{"LOG":"debug","PORT":80}],"all":{"web":{"LOG":"debug","PORT":80},"own":{"LOG":"info"}}}"#),
        (".services |= map_values(select(.env.PORT == 80) | .env.PORT += 1)", r#"{"x-env":{"LOG":"info","PORT":81},"services":{"web":{"image":"w1","env":{"LOG":"info","PORT":81}},"api":{"image":"p1","env":{"LOG":"info","PORT":81}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"info","PORT":81},{"LOG":"trace"},{"LOG":"info","PORT":81}],"all":{"web":{"LOG":"info","PORT":81},"own":{"LOG":"info"}}}"#),
        (r#".services |= map_values(select(.image == "p1") | .env.NAME = .image | .n = 1)"#, r#"{"x-env":{"LOG":"info","PORT":80,"NAME":"p1"},"services":{"web":{"image":"w1","env":{"LOG":"info","PORT":80,"NAME":"p1"}},"api":{"image":"p1","env":{"LOG":"info","PORT":80,"NAME":"p1"},"n":1},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"info","PORT":80,"NAME":"p1"},{"LOG":"trace"},{"LOG":"info","PORT":80,"NAME":"p1"}],"all":{"web":{"LOG":"info","PORT":80,"NAME":"p1"},"own":{"LOG":"info"}}}"#),
        (r#".services |= map_values(select(.image | test("^[wd]")) | .env.LOG = "debug")"#, r#"{"x-env":{"LOG":"debug","PORT":80},"services":{"web":{"image":"w1","env":{"LOG":"debug","PORT":80}},"api":{"image":"p1","env":{"LOG":"debug","PORT":80}},"db":{"image":"d1","env":{"LOG":"debug"}}},"jobs":[{"LOG":"debug","PORT":80},{"LOG":"trace"},{"LOG":"debug","PORT":80}],"all":{"web":{"LOG":"debug","PORT":80},"own":{"LOG":"info"}}}"#),
        (r#".services |= map_values(select(.image == "api") | .env.LOG = "debug")"#, r#"{"x-env":{"LOG":"info","PORT":80},"services":{"web":{"image":"w1","env":{"LOG":"info","PORT":80}},"api":{"image":"p1","env":{"LOG":"info","PORT":80}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"info","PORT":80},{"LOG":"trace"},{"LOG":"info","PORT":80}],"all":{"web":{"LOG":"info","PORT":80},"own":{"LOG":"info"}}}"#),
        (r#".all |= map_values(select(.LOG == "info") | .LOG = "debug")"#, r#"{"x-env":{"LOG":"debug","PORT":80},"services":{"web":{"image":"w1","env":{"LOG":"debug","PORT":80}},"api":{"image":"p1","env":{"LOG":"debug","PORT":80}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"debug","PORT":80},{"LOG":"trace"},{"LOG":"debug","PORT":80}],"all":{"web":{"LOG":"debug","PORT":80},"own":{"LOG":"debug"}}}"#),
        (r#".all |= map_values(select(.LOG == "info") | del(.LOG))"#, r#"{"x-env":{"PORT":80},"services":{"web":{"image":"w1","env":{"PORT":80}},"api":{"image":"p1","env":{"PORT":80}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"PORT":80},{"LOG":"trace"},{"PORT":80}],"all":{"web":{"PORT":80},"own":{}}}"#),
        (".jobs |= map_values(select(.PORT == 80) | .PORT += 1)", r#"{"x-env":{"LOG":"info","PORT":81},"services":{"web":{"image":"w1","env":{"LOG":"info","PORT":81}},"api":{"image":"p1","env":{"LOG":"info","PORT":81}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"info","PORT":81},{"LOG":"trace"},{"LOG":"info","PORT":81}],"all":{"web":{"LOG":"info","PORT":81},"own":{"LOG":"info"}}}"#),
        (r#".services |= map_values(select(.image == "w1") | .env.LOG = "debug") | .x-env.PORT = 1"#, r#"{"x-env":{"LOG":"debug","PORT":1},"services":{"web":{"image":"w1","env":{"LOG":"debug","PORT":1}},"api":{"image":"p1","env":{"LOG":"debug","PORT":1}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"debug","PORT":1},{"LOG":"trace"},{"LOG":"debug","PORT":1}],"all":{"web":{"LOG":"debug","PORT":1},"own":{"LOG":"info"}}}"#),
    ];
    check(rows)
}

/// The members are written from the last to the first, as those of `.m[] |= ..` are.
#[test]
fn the_members_of_a_map_values_body_run_from_the_last_9455() -> Result<()> {
    let doc = "x: &x {p: 1}\nm: {a: {n: 1, k: s, x: *x}, b: {n: 2, k: s, x: *x}}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".m |= map_values(select(.k == "s") | .x.p = .n | .x = {"p": 9})"#, r#"{"x":{"p":1},"m":{"a":{"n":1,"k":"s","x":{"p":9}},"b":{"n":2,"k":"s","x":{"p":9}}}}"#),
        (r#".m |= map_values(select(.k == "s") | .x.p = .n)"#, r#"{"x":{"p":1},"m":{"a":{"n":1,"k":"s","x":{"p":1}},"b":{"n":2,"k":"s","x":{"p":1}}}}"#),
        (".m |= map_values(select(.x.p == 1) | .x.p = 2 | .hit = 1)", r#"{"x":{"p":2},"m":{"a":{"n":1,"k":"s","x":{"p":2}},"b":{"n":2,"k":"s","x":{"p":2},"hit":1}}}"#),
        (".m |= map_values(.x.p = .n)", r#"{"x":{"p":1},"m":{"a":{"n":1,"k":"s","x":{"p":1}},"b":{"n":2,"k":"s","x":{"p":1}}}}"#),
    ];
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_select_that_asks_for_a_text_writes_to_the_shared_node_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".jobs |= map(select(.LOG | test("^i")) | .LOG = "debug")"#, r#"{"x-env":{"LOG":"debug","PORT":80},"services":{"web":{"image":"w1","env":{"LOG":"debug","PORT":80}},"api":{"image":"p1","env":{"LOG":"debug","PORT":80}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"debug","PORT":80},{"LOG":"debug","PORT":80}],"all":{"web":{"LOG":"debug","PORT":80},"own":{"LOG":"info"}}}"#),
        (r#".jobs |= map(select(.LOG | contains("tr") | not) | .PORT += 1)"#, r#"{"x-env":{"LOG":"info","PORT":82},"services":{"web":{"image":"w1","env":{"LOG":"info","PORT":82}},"api":{"image":"p1","env":{"LOG":"info","PORT":82}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"info","PORT":82},{"LOG":"info","PORT":82}],"all":{"web":{"LOG":"info","PORT":82},"own":{"LOG":"info"}}}"#),
        (r#".jobs |= map(select((.LOG | test("^i")) and .PORT == 80) | .LOG = "debug")"#, r#"{"x-env":{"LOG":"debug","PORT":80},"services":{"web":{"image":"w1","env":{"LOG":"debug","PORT":80}},"api":{"image":"p1","env":{"LOG":"debug","PORT":80}},"db":{"image":"d1","env":{"LOG":"warn"}}},"jobs":[{"LOG":"debug","PORT":80},{"LOG":"debug","PORT":80}],"all":{"web":{"LOG":"debug","PORT":80},"own":{"LOG":"info"}}}"#),
        (r#".services |= map(select(.image | test("^(w|d)")) | .env.LOG = "debug")"#, r#"{"x-env":{"LOG":"debug","PORT":80},"services":[{"image":"w1","env":{"LOG":"debug","PORT":80}},{"image":"d1","env":{"LOG":"debug"}}],"jobs":[{"LOG":"debug","PORT":80},{"LOG":"trace"},{"LOG":"debug","PORT":80}],"all":{"web":{"LOG":"debug","PORT":80},"own":{"LOG":"info"}}}"#),
        (r#".services |= with_entries(select(.key | test("^w")) | .value.env.LOG = "debug")"#, r#"{"x-env":{"LOG":"debug","PORT":80},"services":{"web":{"image":"w1","env":{"LOG":"debug","PORT":80}}},"jobs":[{"LOG":"debug","PORT":80},{"LOG":"trace"},{"LOG":"debug","PORT":80}],"all":{"web":{"LOG":"debug","PORT":80},"own":{"LOG":"info"}}}"#),
        (r#".services |= with_entries(select(.key | contains("a")) | .value.env.PORT += 1)"#, r#"{"x-env":{"LOG":"info","PORT":81},"services":{"api":{"image":"p1","env":{"LOG":"info","PORT":81}}},"jobs":[{"LOG":"info","PORT":81},{"LOG":"trace"},{"LOG":"info","PORT":81}],"all":{"web":{"LOG":"info","PORT":81},"own":{"LOG":"info"}}}"#),
    ];
    check(rows)
}

#[test]
fn the_aliases_stay_aliases_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".services |= map_values(select(.image == "w1") | .env.LOG = "debug")"#, "x-env: &env {LOG: debug, PORT: 80}\nservices:\n  web: {image: w1, env: *env}\n  api: {image: p1, env: *env}\n  db: {image: d1, env: {LOG: warn}}\njobs: [*env, {LOG: trace}, *env]\nall: {web: *env, own: {LOG: info}}\n"),
        (r#".jobs |= map(select(.LOG | test("^i")) | .LOG = "debug")"#, "x-env: &env {LOG: debug, PORT: 80}\nservices:\n  web: {image: w1, env: *env}\n  api: {image: p1, env: *env}\n  db: {image: d1, env: {LOG: warn}}\njobs: [*env, *env]\nall: {web: *env, own: {LOG: info}}\n"),
        (r#".services |= with_entries(select(.key | test("^w")) | .value.env.LOG = "debug")"#, "x-env: &env {LOG: debug, PORT: 80}\nservices:\n  web: {image: w1, env: *env}\njobs: [*env, {LOG: trace}, *env]\nall: {web: *env, own: {LOG: info}}\n"),
    ];
    for (filter, out) in rows {
        assert_eq!(
            run_yq_stdin(filter, DOC, &[])?,
            ((*out).to_string(), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Bodies left as they were before #9455: a condition that reads an alias itself, which yq asks as the
/// alias (it writes nothing for `.q == "a"`), and a document that merges mappings, where yq writes 9.
#[test]
fn a_map_values_body_that_cannot_be_split_does_not_reach_the_anchor_9455() -> Result<()> {
    let x = "n: &n a\nx: &x {p: 1}\n";
    for (doc, filter) in [
        (
            format!("{x}m: {{a: {{q: *n, x: *x}}}}\n"),
            r#".m |= map_values(select(.q == "a") | .x.p = 9) | .x.p"#,
        ),
        (
            format!("{x}m: {{a: {{<<: *x, q: a, x: *x}}}}\n"),
            r#".m |= map_values(select(.q == "a") | .x.p = 9) | .x.p"#,
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, &doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), ("1", 0), "{doc}");
    }
    Ok(())
}

/// Each member may copy the document, so past 16 of them the body keeps its run over the copy.
#[test]
fn a_map_values_body_over_many_members_is_not_split_9455() -> Result<()> {
    for (n, out) in [(16, "9"), (17, "1")] {
        let list = vec!["{k: 1, e: *x}"; n].join(", ");
        let doc = format!("x: &x {{p: 1}}\nr: [{list}]\n");
        let filter = ".r |= map_values(select(.k == 1) | .e.p = 9) | .x.p";
        let (stdout, code) = run_yq_stdin(filter, &doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (out, 0), "{n}");
    }
    Ok(())
}
