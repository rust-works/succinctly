//! #10015: an update body that rebuilds a list (`.main = [.main[] | ..]`, `.main |= map(..)`) and so
//! moves an anchor to another index. The alias table kept the old index, so a later write to the item
//! that stands there now changed the alias of the moved one too. Where the anchor's value stays at
//! its index, or the target holds an alias (`main: [{..}, *s]`), the body runs as it did before:
//! those rows guard the links that a rebuild keeps. Every row is captured from yq v4.53.3 as
//! `yq -o=json -I0 FILTER` over the document it names.

use crate::run_yq_stdin;
use anyhow::Result;

/// The document a row names.
fn doc(name: &str) -> &'static str {
    match name {
        "steps" => {
            "steps:\n  main:\n    - {name: a}\n    - &s {name: b, run: x}\n    - {name: c, run: y}\nother: *s\n"
        }
        "in" => {
            "steps:\n  main:\n    - {name: a}\n    - &s {name: b, run: x}\n    - *s\n    - {name: c, run: y}\n"
        }
        "al" => {
            "base: &s {name: b, run: x}\nsteps:\n  main:\n    - {name: a}\n    - *s\n    - {name: c, run: y}\n"
        }
        "am" => {
            "m: &m\n  l: [&x {n: 1}, {n: 2}]\no: *m\np: *x\n"
        }
        "jobs" => {
            "jobs:\n  - steps: [{n: a}, &x {n: b}, {n: c}]\n  - steps: [{n: a}, &y {n: d}, {n: c}]\nox: *x\noy: *y\n"
        }
        "jal" => {
            "base: &x {n: b}\njobs:\n  - steps: [{n: a}, *x, {n: c}]\n  - steps: [{n: a}, *x, {n: d}]\n"
        }
        "nest" => {
            "m:\n  l:\n    - {t: [&x {n: 1}, {n: 2}, {n: 3}]}\n    - {t: [{n: 4}]}\no: *x\n"
        }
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

/// The write after the update reaches the item it names alone.
#[test]
fn a_list_rebuilt_in_an_update_body_drops_a_moved_anchor_10015() -> Result<()> {
    check(
        r#"
steps: .steps |= (.main = [.main[] | select(.name != "a")]) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"q"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main = (.main | map(select(.name != "a")))) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"q"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main |= map(select(.name != "a"))) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"q"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main = .main[1:]) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"q"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main = .main[1:]) | .steps.main[0].run = "q" -> {"steps":{"main":[{"name":"b","run":"q"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main = .main[1:]) | .other.run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"q"}}
steps: .steps |= (.main = [{"name":"z"}] + .main) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"z"},{"name":"a","run":"q"},{"name":"b","run":"x"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main = [{"name":"z"}] + .main) | .steps.main[2].run = "q" -> {"steps":{"main":[{"name":"z"},{"name":"a"},{"name":"b","run":"q"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main = [.main[2], .main[0], .main[1]]) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"c","run":"y"},{"name":"a","run":"q"},{"name":"b","run":"x"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main = [{"name":"n"},{"name":"m"}]) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"n"},{"name":"m","run":"q"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main -= [{"name":"a"}]) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"q"}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (.main |= map(. * {"z": 1})) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"a","z":1},{"name":"b","run":"q","z":1},{"name":"c","run":"y","z":1}]},"other":{"name":"b","run":"x"}}
steps: .steps |= (select(.main | length == 3) | .main = .main[1:]) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"q"}]},"other":{"name":"b","run":"x"}}
steps: with(.steps; .main = .main[1:]) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"q"}]},"other":{"name":"b","run":"x"}}
steps: with(.steps; .main |= map(select(.name != "a"))) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"q"}]},"other":{"name":"b","run":"x"}}
steps: (.steps, .z) |= (.main = [{"n":1},{"n":2}]) | .steps.main[1].run = "q" -> {"steps":{"main":[{"n":1},{"n":2,"run":"q"}]},"other":{"name":"b","run":"x"},"z":{"main":[{"n":1},{"n":2}]}}
steps: (.. | select(has("main"))) |= (.main = .main[1:]) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"c","run":"q"}]},"other":{"name":"b","run":"x"}}
am: .m |= (.l = [.l[1], .l[0]]) | .m.l[0].n = 9 -> {"m":{"l":[{"n":9},{"n":1}]},"o":{"l":[{"n":9},{"n":1}]},"p":{"n":1}}
am: .m |= (.l |= reverse) | .p.n = 9 -> {"m":{"l":[{"n":2},{"n":1}]},"o":{"l":[{"n":2},{"n":1}]},"p":{"n":9}}
nest: .m |= (.l = [.l[1], .l[0]]) | .o.n = 9 -> {"m":{"l":[{"t":[{"n":4}]},{"t":[{"n":1},{"n":2},{"n":3}]}]},"o":{"n":9}}
nest: .m |= (.l = [.l[1], .l[0]]) | .m.l[0].t[0].n = 9 -> {"m":{"l":[{"t":[{"n":9}]},{"t":[{"n":1},{"n":2},{"n":3}]}]},"o":{"n":1}}
jobs: .jobs[] |= (.steps = [.steps[] | select(.n != "a")]) | .jobs[].steps[1].k = 1 -> {"jobs":[{"steps":[{"n":"b"},{"n":"c","k":1}]},{"steps":[{"n":"d"},{"n":"c","k":1}]}],"ox":{"n":"b"},"oy":{"n":"d"}}
jobs: .jobs[] |= (.steps |= map(select(.n != "a"))) | .jobs[].steps[1].k = 1 -> {"jobs":[{"steps":[{"n":"b"},{"n":"c","k":1}]},{"steps":[{"n":"d"},{"n":"c","k":1}]}],"ox":{"n":"b"},"oy":{"n":"d"}}
jobs: .jobs[] |= (.steps = .steps[1:]) | .ox.k = 1 | .oy.k = 2 -> {"jobs":[{"steps":[{"n":"b"},{"n":"c"}]},{"steps":[{"n":"d"},{"n":"c"}]}],"ox":{"n":"b","k":1},"oy":{"n":"d","k":2}}
jobs: .jobs[] |= (.steps = [{"n":"z"},{"n":"w"}]) | .jobs[0].steps[1].k = 1 -> {"jobs":[{"steps":[{"n":"z"},{"n":"w","k":1}]},{"steps":[{"n":"z"},{"n":"w"}]}],"ox":{"n":"b"},"oy":{"n":"d"}}
jobs: .jobs[] |= (.steps = [.steps[1], .steps[0]]) | .jobs[].steps[1].k = 1 -> {"jobs":[{"steps":[{"n":"b"},{"n":"a","k":1}]},{"steps":[{"n":"d"},{"n":"a","k":1}]}],"ox":{"n":"b"},"oy":{"n":"d"}}
jobs: .jobs[] |= (.steps = .steps[1:]) | .jobs[].steps[1].k = 1 -> {"jobs":[{"steps":[{"n":"b"},{"n":"c","k":1}]},{"steps":[{"n":"d"},{"n":"c","k":1}]}],"ox":{"n":"b"},"oy":{"n":"d"}}
jobs: (.jobs[1], .jobs[0]) |= (.steps = .steps[1:]) | .jobs[1].steps[1].k = 1 -> {"jobs":[{"steps":[{"n":"b"},{"n":"c"}]},{"steps":[{"n":"d"},{"n":"c","k":1}]}],"ox":{"n":"b"},"oy":{"n":"d"}}
jobs: .jobs[] |= (.steps |= map(select(.n != "b"))) | .ox.k = 1 | .jobs[0].steps[1].k = 2 -> {"jobs":[{"steps":[{"n":"a"},{"n":"c","k":2}]},{"steps":[{"n":"a"},{"n":"d"},{"n":"c"}]}],"ox":{"n":"b","k":1},"oy":{"n":"d"}}
"#,
    )
}

/// An alias node in the list keeps naming its anchor, whatever the body does to the list, and an
/// anchor that stays where it is keeps its aliases.
#[test]
fn a_rebuilt_list_keeps_its_alias_nodes_10015() -> Result<()> {
    check(
        r#"
al: .steps |= (.main = [.main[] | select(.name != "c")]) | .base.run = "q" -> {"base":{"name":"b","run":"q"},"steps":{"main":[{"name":"a"},{"name":"b","run":"q"}]}}
al: .steps |= (.main = [.main[] | select(.name != "c")]) | .steps.main[1].run = "q" -> {"base":{"name":"b","run":"q"},"steps":{"main":[{"name":"a"},{"name":"b","run":"q"}]}}
al: .steps |= (.main = [.main[0,1]]) | .base.run = "q" -> {"base":{"name":"b","run":"q"},"steps":{"main":[{"name":"a"},{"name":"b","run":"q"}]}}
al: .steps |= (.main = [.main[0,1]]) | .base = {"n":1} -> {"base":{"n":1},"steps":{"main":[{"name":"a"},{"n":1}]}}
al: .steps |= (.main = (.main | [.[]])) | .base.run = "q" -> {"base":{"name":"b","run":"q"},"steps":{"main":[{"name":"a"},{"name":"b","run":"q"},{"name":"c","run":"y"}]}}
al: .steps |= (.main |= [.[]]) | .steps.main[1].run = "q" -> {"base":{"name":"b","run":"q"},"steps":{"main":[{"name":"a"},{"name":"b","run":"q"},{"name":"c","run":"y"}]}}
al: .steps |= (.main = (.main | [.[:2][]])) | .base.run = "q" -> {"base":{"name":"b","run":"q"},"steps":{"main":[{"name":"a"},{"name":"b","run":"q"}]}}
al: with(.steps; .main = [.main[] | select(.name != "c")]) | .base.run = "q" -> {"base":{"name":"b","run":"q"},"steps":{"main":[{"name":"a"},{"name":"b","run":"q"}]}}
al: .steps |= (.main = (.main | reverse)) | .base.run = "q" -> {"base":{"name":"b","run":"q"},"steps":{"main":[{"name":"c","run":"y"},{"name":"b","run":"q"},{"name":"a"}]}}
al: .steps |= (.main = .main[:2]) | .base.run = "q" -> {"base":{"name":"b","run":"q"},"steps":{"main":[{"name":"a"},{"name":"b","run":"q"}]}}
jal: .jobs[] |= (.steps = [.steps[0,1]]) | .base.k = 1 -> {"base":{"n":"b","k":1},"jobs":[{"steps":[{"n":"a"},{"n":"b","k":1}]},{"steps":[{"n":"a"},{"n":"b","k":1}]}]}
jal: .jobs[] |= (.steps = [.steps[] | select(.n == "a" or .n == "b")]) | .base.k = 1 -> {"base":{"n":"b","k":1},"jobs":[{"steps":[{"n":"a"},{"n":"b","k":1}]},{"steps":[{"n":"a"},{"n":"b","k":1}]}]}
jal: (.jobs[0], .jobs[1]) |= (.steps |= [.[:2][]]) | .base.k = 1 -> {"base":{"n":"b","k":1},"jobs":[{"steps":[{"n":"a"},{"n":"b","k":1}]},{"steps":[{"n":"a"},{"n":"b","k":1}]}]}
jal: .jobs[] |= (.steps |= reverse) | .base.k = 1 -> {"base":{"n":"b","k":1},"jobs":[{"steps":[{"n":"c"},{"n":"b","k":1},{"n":"a"}]},{"steps":[{"n":"d"},{"n":"b","k":1},{"n":"a"}]}]}
in: .steps |= (.main |= map(select(.name != "a"))) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"b","run":"x"},{"name":"b","run":"q"},{"name":"c","run":"y"}]}}
steps: .steps |= (.main = .main) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"a"},{"name":"b","run":"q"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"q"}}
steps: .steps |= (.main[1] = {"name":"n"}) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"a"},{"name":"n","run":"q"},{"name":"c","run":"y"}]},"other":{"name":"n","run":"q"}}
steps: .steps |= (.main |= select(length == 3)) | .steps.main[1].run = "q" -> {"steps":{"main":[{"name":"a"},{"name":"b","run":"q"},{"name":"c","run":"y"}]},"other":{"name":"b","run":"q"}}
al: .steps |= (.main = [.main[] | select(.name != "c")]) -> {"base":{"name":"b","run":"x"},"steps":{"main":[{"name":"a"},{"name":"b","run":"x"}]}}
"#,
    )
}

/// The anchor that stays at its index is still written with its mark, as yq writes it.
#[test]
fn a_rebuilt_list_keeps_the_mark_of_an_anchor_in_place_10015() -> Result<()> {
    let filter = r#".steps |= (.main = [.main[] | select(.name != "c")])"#;
    let (out, code) = run_yq_stdin(filter, doc("steps"), &[])?;
    let want = "steps:\n  main:\n    - {name: a}\n    - &s {name: b, run: x}\nother: *s\n";
    assert_eq!((out.as_str(), code), (want, 0));
    Ok(())
}
