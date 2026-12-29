//! #9854: in a document with an alias, a write that selects by `line` after an earlier write read
//! every position as `0`, so `.zz = 5 | del(.[] | select(line == 0))` deleted every member.
//!
//! Every expected value is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
const ALIAS: &str = "x: &k\n  p: 1\n  q: 2\ny: *k\na:\n  - 1\n  - 2\ns: &v 7\nt: *v\n";
const COMPOSE: &str = "x-common: &common\n  restart: always\n  environment:\n    A: 1\n    B: 2\nservices:\n  web:\n    <<: *common\n    image: w\n    ports:\n      - 80\n      - 81\n  db:\n    <<: *common\n    image: d\n";
const MERGE: &str = "b: &b\n  p: 1\n  q: 2\nm:\n  <<: *b\n  r: 4\n";
const NESTED: &str = "x: &k {p: 1}\ny: &j {c: *k}\nz: *j\n";
const COMMENTS: &str = "k: &q 1 # k\na:\n  - *q # c1\n  - 2 # c2\n  # t\n  - 3 # c3\nb: 0\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((code, out.trim_end()), (0, *want), "{filter}: {err}");
    }
    Ok(())
}

/// No node that these targets step to is below an alias or an anchor, or merged.
#[test]
#[rustfmt::skip]
fn a_write_selects_by_line_apart_from_the_aliases_9854() -> Result<()> {
    check(JSON, ALIAS, &[
        (".zz = 5 | del(.[] | select(line == 0))", r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2],"s":7,"t":7}"#),
        (".a += [9] | del(.a[] | select(line == 0))", r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2],"s":7,"t":7}"#),
        (".a += [9] | (.a[] | select(line == 0)) |= 3", r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2,3],"s":7,"t":7}"#),
        (".a += [9] | (.a[] | select(line != 0)) += 3", r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[4,5,9],"s":7,"t":7}"#),
        (".a += [9] | with(.a[] | select(line == 0); . = 3)", r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2,3],"s":7,"t":7}"#),
        (".zz = 5 | (.[] | select(line == 4)) = 9", r#"{"x":{"p":1,"q":2},"y":9,"a":[1,2],"s":7,"t":7,"zz":5}"#),
        (".zz = 5 | (.[] | select(line == 9)) |= 9", r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2],"s":7,"t":9,"zz":5}"#),
        (r#".zz = 5 | del(.[] | select(line > 7 and key != "s"))"#, r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2],"s":7,"zz":5}"#),
    ])?;
    check(JSON, COMPOSE, &[
        (".zz = 5 | del(.[] | select(line == 0))", r#"{"x-common":{"restart":"always","environment":{"A":1,"B":2}},"services":{"web":{"restart":"always","environment":{"A":1,"B":2},"image":"w","ports":[80,81]},"db":{"restart":"always","environment":{"A":1,"B":2},"image":"d"}}}"#),
        (".services.web.ports += [82] | del(.services.web.ports[] | select(line == 0))", r#"{"x-common":{"restart":"always","environment":{"A":1,"B":2}},"services":{"web":{"restart":"always","environment":{"A":1,"B":2},"image":"w","ports":[80,81]},"db":{"restart":"always","environment":{"A":1,"B":2},"image":"d"}}}"#),
        (".services.web.ports += [82] | with(.services.web.ports[] | select(line == 0); . = 3)", r#"{"x-common":{"restart":"always","environment":{"A":1,"B":2}},"services":{"web":{"restart":"always","environment":{"A":1,"B":2},"image":"w","ports":[80,81,3]},"db":{"restart":"always","environment":{"A":1,"B":2},"image":"d"}}}"#),
        (r#".services.new.image = "n" | del(.services[] | select(line == 0))"#, r#"{"x-common":{"restart":"always","environment":{"A":1,"B":2}},"services":{"web":{"restart":"always","environment":{"A":1,"B":2},"image":"w","ports":[80,81]},"db":{"restart":"always","environment":{"A":1,"B":2},"image":"d"}}}"#),
        (".zz = 5 | (.services.web.ports[] | select(line == 12)) |= . + 1", r#"{"x-common":{"restart":"always","environment":{"A":1,"B":2}},"services":{"web":{"restart":"always","environment":{"A":1,"B":2},"image":"w","ports":[80,82]},"db":{"restart":"always","environment":{"A":1,"B":2},"image":"d"}},"zz":5}"#),
        (r#".zz = 5 | (.services[] | select(line == 14) | .image) = "z""#, r#"{"x-common":{"restart":"always","environment":{"A":1,"B":2}},"services":{"web":{"restart":"always","environment":{"A":1,"B":2},"image":"w","ports":[80,81]},"db":{"restart":"always","environment":{"A":1,"B":2},"image":"z"}},"zz":5}"#),
    ])?;
    check(&[], COMMENTS, &[
        (".b = 5 | (.a[] | select(line == 4)) = 9", "k: &q 1 # k\na:\n  - *q # c1\n  - 9 # c2\n  # t\n  - 3 # c3\nb: 5"),
        (".a += [9] | del(.a[] | select(line == 0))", "k: &q 1 # k\na:\n  - *q # c1\n  - 2 # c2\n  # t\n  - 3 # c3\nb: 0"),
        (".b = 5 | del(.a[] | select(line == 6))", "k: &q 1 # k\na:\n  - *q # c1\n  - 2 # c2\nb: 5"),
    ])
}

/// A copy of a node that an earlier write replaced can have the line of the old one: these run as
/// written, where each `line` is `0`, and take nothing, as in yq. So does arithmetic on an alias.
#[test]
#[rustfmt::skip]
fn a_write_by_line_among_shared_nodes_takes_no_stale_line_9854() -> Result<()> {
    check(JSON, ALIAS, &[
        (".zz = 5 | (.[] | select(line == 9)) += 1", r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2],"s":7,"t":7,"zz":5}"#),
        (".zz = 5 | (.[] | select(line == 9)) |= . + 1", r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2],"s":7,"t":7,"zz":5}"#),
        (".zz = 5 | with(.[] | select(line == 9); . += 1)", r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2],"s":7,"t":7,"zz":5}"#),
        (r#"with(.y; . = {"p": 1, "q": 2}) | del(.x[] | select(line == 4))"#, r#"{"x":{"p":1,"q":2},"y":{"p":1,"q":2},"a":[1,2],"s":7,"t":7}"#),
        (r#".x = {"p": 9} | del(.y[] | select(line > 0))"#, r#"{"x":{"p":9},"y":{"p":9},"a":[1,2],"s":7,"t":7}"#),
        (r#".x = {"p": 9} | del(.x | select(.p | line == 2))"#, r#"{"x":{"p":9},"y":{"p":9},"a":[1,2],"s":7,"t":7}"#),
    ])?;
    check(JSON, MERGE, &[
        (r#".b = {"p": 8, "q": 9} | del(.m[] | select(line == 2))"#, r#"{"b":{"p":8,"q":9},"m":{"p":8,"q":9,"r":4}}"#),
        (r#".b *= {"p": 5} | .b = {"p": 8, "q": 9} | del(.m[] | select(line == 2))"#, r#"{"b":{"p":8,"q":9},"m":{"p":8,"q":9,"r":4}}"#),
        (r#".b = {"p": 8, "q": 9} | (.m[] | select(line == 2)) = 5"#, r#"{"b":{"p":8,"q":9},"m":{"p":8,"q":9,"r":4}}"#),
        (r#".b = {"p": 8, "q": 9} | (.m[] | select(line == 2)) |= 5"#, r#"{"b":{"p":8,"q":9},"m":{"p":8,"q":9,"r":4}}"#),
        (r#".b += {"p": 8} | del(.m[] | select(line == 2))"#, r#"{"b":{"p":8,"q":2},"m":{"p":8,"q":2,"r":4}}"#),
        (r#".b |= {"p": 8, "q": 9} | del(.m[] | select(line == 2))"#, r#"{"b":{"p":8,"q":9},"m":{"p":8,"q":9,"r":4}}"#),
        (r#"with(.b; . = {"p": 8, "q": 9}) | del(.m[] | select(line == 2))"#, r#"{"b":{"p":8,"q":9},"m":{"p":8,"q":9,"r":4}}"#),
        (r#".b = {"p": 8, "q": 9} | del(.m[] | select(key | line == 2))"#, r#"{"b":{"p":8,"q":9},"m":{"p":8,"q":9,"r":4}}"#),
        (r#".m = {"p": 8, "q": 9} | del(.m[] | select(line == 2))"#, r#"{"b":{"p":1,"q":2},"m":{"p":8,"q":9}}"#),
    ])?;
    check(JSON, NESTED, &[
        (r#".x = {"p": 9} | del(.z | select(.c.p | line == 1))"#, r#"{"x":{"p":9},"y":{"c":{"p":9}},"z":{"c":{"p":9}}}"#),
    ])
}

/// yq deletes the `2`. Beside an alias the comments of the items after it would stay behind, so the
/// `del` runs as written, where each `line` is `0`.
#[test]
fn a_del_of_an_inner_item_by_line_beside_an_alias_takes_nothing_9854() -> Result<()> {
    let want = COMMENTS.trim_end().replace("b: 0", "b: 5");
    let row = (".b = 5 | del(.a[] | select(line == 4))", want.as_str());
    check(&[], COMMENTS, &[row])
}
