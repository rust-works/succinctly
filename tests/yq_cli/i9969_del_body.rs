//! #9969: a `del` in an update body that takes items out of a list moves the anchors and aliases after
//! them, also where its path is a `.[]` before a `select`, a computed key or a comma, or where it
//! stands next to another write. The alias table kept the old index, so a later write through an
//! alias or a copy of one changed the item next to the anchor. Every row is captured from yq v4.53.3
//! as `yq -o=json -I0 FILTER` over the document it names.

use crate::run_yq_stdin;
use anyhow::Result;

/// The document a row names.
fn doc(name: &str) -> &'static str {
    match name {
        "steps" => {
            "steps:\n  main:\n    - {name: a}\n    - &s {name: b, run: x}\n    - {name: c, run: y}\nother: *s\n"
        }
        "jobs" => {
            "jobs:\n  - steps: [{n: a}, &x {n: b}, {n: c}]\n  - steps: [{n: a}, &y {n: d}, {n: c}]\nox: *x\noy: *y\n"
        }
        "merge" => {
            "base: &b {k: 1}\nm:\n  l:\n    - {n: a}\n    - {<<: *b, z: 1}\n    - &u {n: c}\nou: *u\n"
        }
        "pair" => "m:\n  l: [&x {n: 1}, *x, {n: 2}]\no: *x\n",
        other => panic!("no document {other}"),
    }
}

/// `rows` holds one `document: filter -> output` a line. The YAML output has to read back as the
/// same value.
fn check(rows: &str) -> Result<()> {
    for row in rows.trim().lines() {
        let (name, rest) = row.split_once(": ").expect("a document name");
        let (filter, want) = rest.rsplit_once(" -> ").expect("an output");
        let json = ["-o=json", "-I0"];
        let (out, code) = run_yq_stdin(filter, doc(name), &json)?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter} over {name}");
        let (yaml, code) = run_yq_stdin(filter, doc(name), &[])?;
        assert_eq!(code, 0, "{filter} over {name}, as YAML");
        let (back, code) = run_yq_stdin(".", &yaml, &json)?;
        assert_eq!((back.trim_end(), code), (want, 0), "{filter}: {yaml}");
    }
    Ok(())
}

#[test]
fn a_del_in_an_update_body_moves_the_anchor_with_its_item_9969() -> Result<()> {
    check(
        r#"
steps: .other as $v | .steps |= del(.main[] | select(.name == "a")) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .steps |= del(.main[] | select(.name == "a")) | .other.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z"}}
steps: .other as $v | .steps |= del(.main[(0, 2)]) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .other as $v | .steps |= del(.main[0], .main[2]) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .other as $v | .steps |= del(.main[.main | length - 3]) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .other as $v | .steps |= del(.main[] | select(key == 0)) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .other as $v | .steps |= del(.main["0"]) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .other as $v | with(.steps; del(.main[] | select(.name == "a"))) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .other as $v | .steps |= (.main |= del(.[] | select(.name == "a"))) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .steps |= (del(.main[0]) | .main[0].k = 1) | .other.run = "z" -> {"steps":{"main":[{"name":"b","run":"z","k":1},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z","k":1}}
steps: .other as $v | .steps |= (select(.main) | del(.main[0]) | del(.main[1])) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .other as $v | . |= del(.steps.main[0]) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .other as $v | .steps |= del(.main[0]) | .copy = $v | .copy.run = "z" -> {"steps":{"main":[{"name":"b","run":"z"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"z"},"copy":{"name":"b","run":"z"}}
steps: .steps |= del(.main[] | select(.name == "b")) | .steps.main[1].run = "z" -> {"steps":{"main":[{"name":"a"},{"name":"c","run":"z"}]},"other":{"name":"b","run":"x"}}
"#,
    )
}

/// One body over several targets, each with a list of its own.
#[test]
fn a_del_in_a_body_of_several_targets_moves_every_anchor_9969() -> Result<()> {
    check(
        r#"
jobs: .jobs[] |= del(.steps[] | select(.n == "a")) | .ox.k = 1 | .oy.k = 2 -> {"jobs":[{"steps":[{"n":"b","k":1},{"n":"c"}]},{"steps":[{"n":"d","k":2},{"n":"c"}]}],"ox":{"n":"b","k":1},"oy":{"n":"d","k":2}}
jobs: (.jobs[1], .jobs[0]) |= del(.steps[(0, 2)]) | .ox.k = 1 | .oy.k = 2 -> {"jobs":[{"steps":[{"n":"b","k":1}]},{"steps":[{"n":"d","k":2}]}],"ox":{"n":"b","k":1},"oy":{"n":"d","k":2}}
jobs: .jobs[] |= (select(.steps | length == 3) | del(.steps[] | select(.n == "a"))) | .ox.k = 1 | .oy.k = 2 -> {"jobs":[{"steps":[{"n":"b","k":1},{"n":"c"}]},{"steps":[{"n":"d","k":2},{"n":"c"}]}],"ox":{"n":"b","k":1},"oy":{"n":"d","k":2}}
jobs: (.jobs[0], .jobs[0]) |= del(.steps[] | select(.n == "a")) | .ox.k = 1 -> {"jobs":[{"steps":[{"n":"b","k":1},{"n":"c"}]},{"steps":[{"n":"a"},{"n":"d"},{"n":"c"}]}],"ox":{"n":"b","k":1},"oy":{"n":"d"}}
jobs: .jobs |= del(.[] | select(.steps[0].n == "a" and .steps[1].n == "b")) | .oy.k = 2 -> {"jobs":[{"steps":[{"n":"a"},{"n":"d","k":2},{"n":"c"}]}],"ox":{"n":"b"},"oy":{"n":"d","k":2}}
"#,
    )
}

/// A moved item that merges another mapping is not one the body edited, and the first alias takes
/// over from an anchor that is deleted.
#[test]
fn a_del_in_an_update_body_keeps_merges_and_other_aliases_9969() -> Result<()> {
    check(
        r#"
merge: .m |= del(.l[] | select(.n == "a")) | .ou.n = "z" | explode(.) -> {"base":{"k":1},"m":{"l":[{"k":1,"z":1},{"n":"z"}]},"ou":{"n":"z"}}
merge: .m |= del(.l[0]) | .ou.n = "z" | explode(.) -> {"base":{"k":1},"m":{"l":[{"k":1,"z":1},{"n":"z"}]},"ou":{"n":"z"}}
pair: .m |= del(.l[] | select(key == 0)) | .o.n = 9 -> {"m":{"l":[{"n":9},{"n":2}]},"o":{"n":9}}
"#,
    )
}

/// More targets than may each write the document: a lone `del` takes the items of all at once.
#[test]
fn a_del_in_a_body_of_many_targets_moves_the_anchor_9969() -> Result<()> {
    let lists = "  - steps: [{n: a}, {n: d}]\n".repeat(19);
    let doc = format!("jobs:\n  - steps: [{{n: a}}, &x {{n: b}}, {{n: c}}]\n{lists}ox: *x\n");
    let filter = r#".jobs[] |= del(.steps[] | select(.n == "a")) | .ox.k = 1 | [.jobs[0].steps, .jobs[19].steps, .ox]"#;
    let (out, code) = run_yq_stdin(filter, &doc, &["-o=json", "-I0"])?;
    let want = r#"[[{"n":"b","k":1},{"n":"c"}],[{"n":"d"}],{"n":"b","k":1}]"#;
    assert_eq!((out.trim_end(), code), (want, 0));
    Ok(())
}
