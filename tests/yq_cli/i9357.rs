//! #9357: after an `explode`, a write still reached the anchor and its other aliases. yq gives each
//! exploded alias a node of its own; the others go on sharing theirs.
//!
//! Every answer is yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const OUTSIDE: &str =
    "common: &c {X: 1, l: [1, 2], o: {r: 5}}\nsvcs: {a: {env: *c}, b: {env: *c}, n: 3}\nz: *c\n";
const INSIDE: &str =
    "svcs: {a: {env: &c {X: 1, l: [1, 2], o: {r: 5}}}, b: {env: *c}, n: 3}\nz: *c\n";
const NESTED: &str =
    "i: &i {X: 1, l: [1]}\ncommon: &c {o: *i, X: 2}\nsvcs: {a: {env: *c}, b: {env: *c}}\nz: *i\n";

#[test]
fn a_write_after_an_explode_reaches_what_still_shares_the_node_9357() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (OUTSIDE, "explode(.) | .svcs.a.env.X = 9", r#"{"common":{"X":1,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":1,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, ". | explode(.svcs.b) | .svcs.a.env.X = 9", r#"{"common":{"X":9,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":9,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.svcs.a) | .svcs.a.env.X = 9", r#"{"common":{"X":1,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":1,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.svcs.a) | .svcs.b.env.X = 9", r#"{"common":{"X":9,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":9,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.svcs.a) | .common.X = 9", r#"{"common":{"X":9,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":9,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.svcs.a.env) | .svcs[].env.X += 1", r#"{"common":{"X":2,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":2,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":2,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":2,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.common) | .svcs.a.env.X = 9", r#"{"common":{"X":9,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":9,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.z) | .z.X += 1", r#"{"common":{"X":1,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":2,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.svcs[]) | .z.X += 1", r#"{"common":{"X":2,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":2,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.svcs.a, .z) | .z.l += [3]", r#"{"common":{"X":1,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":1,"l":[1,2,3],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.svcs.a) | del(.svcs.a.env.X)", r#"{"common":{"X":1,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":1,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, ".svcs.a |= explode(.) | .svcs.a.env.X = 9", r#"{"common":{"X":1,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":1,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, ".svcs |= explode(.a) | .svcs[].env.X += 1", r#"{"common":{"X":2,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":2,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":2,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":2,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "with(.svcs.a; explode(.)) | .svcs.b.env.X = 9", r#"{"common":{"X":9,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":9,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, ".svcs.a.env.X = 7 | explode(.svcs.a) | .svcs.a.env.X = 9", r#"{"common":{"X":7,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":7,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":7,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.svcs.a) | .svcs.a |= (.env | .X = 5)", r#"{"common":{"X":1,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"X":5,"l":[1,2],"o":{"r":5}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":1,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.svcs.a.env.o) | .svcs.a.env.o.X = 4", r#"{"common":{"X":1,"l":[1,2],"o":{"r":5,"X":4}},"svcs":{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5,"X":4}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5,"X":4}}},"n":3},"z":{"X":1,"l":[1,2],"o":{"r":5,"X":4}}}"#),
        (OUTSIDE, "del(.common) | explode(.svcs.a) | .svcs.b.env.X = 9", r#"{"svcs":{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":9,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, "explode(.absent) | .svcs.a.env.X = 9", r#"{"common":{"X":9,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":9,"l":[1,2],"o":{"r":5}},"absent":null}"#),
        (OUTSIDE, "explode(.svcs.a) | .svcs.a.env = .svcs.b.env | .svcs.a.env.X = 8", r#"{"common":{"X":8,"l":[1,2],"o":{"r":5}},"svcs":{"a":{"env":{"X":8,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":8,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":8,"l":[1,2],"o":{"r":5}}}"#),
        (OUTSIDE, ".svcs | explode(.a) | .b.env.X = 9", r#"{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"n":3}"#),
        (OUTSIDE, ".svcs | .a.env.X = 7 | explode(.a) | .b.env.X = 9", r#"{"a":{"env":{"X":7,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"n":3}"#),
        (OUTSIDE, ".svcs | . |= explode(.a) | .a.env.X = 9", r#"{"a":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3}"#),
        (OUTSIDE, ".svcs | explode(.a) | .[].env?.X += 1", r#"{"a":{"env":{"X":2,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":2,"l":[1,2],"o":{"r":5}}},"n":3}"#),
        (INSIDE, "explode(.svcs.a) | .svcs.a.env.X = 9", r#"{"svcs":{"a":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":9,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":9,"l":[1,2],"o":{"r":5}}}"#),
        (INSIDE, "explode(.) | .z.X += 1", r#"{"svcs":{"a":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"b":{"env":{"X":1,"l":[1,2],"o":{"r":5}}},"n":3},"z":{"X":2,"l":[1,2],"o":{"r":5}}}"#),
        (NESTED, "explode(.svcs.a) | .svcs.a.env.o.X = 4", r#"{"i":{"X":4,"l":[1]},"common":{"o":{"X":4,"l":[1]},"X":2},"svcs":{"a":{"env":{"o":{"X":4,"l":[1]},"X":2}},"b":{"env":{"o":{"X":4,"l":[1]},"X":2}}},"z":{"X":4,"l":[1]}}"#),
        (NESTED, "explode(.common) | .z.X += 1", r#"{"i":{"X":2,"l":[1]},"common":{"o":{"X":1,"l":[1]},"X":2},"svcs":{"a":{"env":{"o":{"X":1,"l":[1]},"X":2}},"b":{"env":{"o":{"X":1,"l":[1]},"X":2}}},"z":{"X":2,"l":[1]}}"#),
        (NESTED, "explode(.svcs.a.env.o) | .z.X += 1", r#"{"i":{"X":2,"l":[1]},"common":{"o":{"X":1,"l":[1]},"X":2},"svcs":{"a":{"env":{"o":{"X":1,"l":[1]},"X":2}},"b":{"env":{"o":{"X":1,"l":[1]},"X":2}}},"z":{"X":2,"l":[1]}}"#),
        (NESTED, "del(.common) | explode(.svcs.a) | .svcs.a.env.o.X = 4", r#"{"i":{"X":4,"l":[1]},"svcs":{"a":{"env":{"o":{"X":4,"l":[1]},"X":2}},"b":{"env":{"o":{"X":4,"l":[1]},"X":2}}},"z":{"X":4,"l":[1]}}"#),
        (NESTED, "del(.common) | explode(.svcs.a) | .svcs.b.env.o.X = 4", r#"{"i":{"X":4,"l":[1]},"svcs":{"a":{"env":{"o":{"X":4,"l":[1]},"X":2}},"b":{"env":{"o":{"X":4,"l":[1]},"X":2}}},"z":{"X":4,"l":[1]}}"#),
    ];
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// An `explode` inside another expression changes the document too, so a body that then writes through
/// the alias and answers a value changes only its copy.
#[test]
fn an_explode_inside_an_expression_still_separates_the_alias_9357() -> Result<()> {
    const DOC: &str =
        "x: &x {p: 1, l: [1, 2], o: {r: 5}}\nm: {e: *x, n: 3}\nrefs: [*x, 0]\nz: *x\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("select(explode(.)) | .refs[0] |= (.p = 5 | .o)", r#"{"x":{"p":1,"l":[1,2],"o":{"r":5}},"m":{"e":{"p":1,"l":[1,2],"o":{"r":5}},"n":3},"refs":[{"r":5},0],"z":{"p":1,"l":[1,2],"o":{"r":5}}}"#),
        (r#".k2 = (explode(.m.e) | .m.n) | .m |= (.e.p = 5 | {"e": .e})"#, r#"{"x":{"p":1,"l":[1,2],"o":{"r":5}},"m":{"e":{"p":5,"l":[1,2],"o":{"r":5}}},"refs":[{"p":1,"l":[1,2],"o":{"r":5}},0],"z":{"p":1,"l":[1,2],"o":{"r":5}},"k2":3}"#),
        ("(.m | explode(.)) |= . | .m |= (.e.p = 5 | .n)", r#"{"x":{"p":1,"l":[1,2],"o":{"r":5}},"m":3,"refs":[{"p":1,"l":[1,2],"o":{"r":5}},0],"z":{"p":1,"l":[1,2],"o":{"r":5}}}"#),
        ("(explode(.m.e) | select(.m.n == 9)) // . | .m? |= (.e.p = 5 | .n)", r#"{"x":{"p":1,"l":[1,2],"o":{"r":5}},"m":3,"refs":[{"p":1,"l":[1,2],"o":{"r":5}},0],"z":{"p":1,"l":[1,2],"o":{"r":5}}}"#),
        (".k2 = (explode(.m.e) | explode(.z) | .m.n) | .m |= (.e.p = 5 | .n)", r#"{"x":{"p":1,"l":[1,2],"o":{"r":5}},"m":3,"refs":[{"p":1,"l":[1,2],"o":{"r":5}},0],"z":{"p":1,"l":[1,2],"o":{"r":5}},"k2":3}"#),
    ];
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
