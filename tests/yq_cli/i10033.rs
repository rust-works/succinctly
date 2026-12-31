//! #10033: an update body that slices a list, or takes items out of it, emptied the source of a `<<`
//! merge in one of the items. The merged members were compared at their old index, where another item
//! stood by then, and what that item lacked was deleted from the source. Every row is captured from
//! yq v4.53.3 as `yq -o=json -I0 FILTER` over the document it names.

use crate::run_yq_stdin;
use anyhow::Result;

/// The document a row names.
fn doc(name: &str) -> &'static str {
    match name {
        "steps" => {
            "base: &b {run: x, k: 1}\nsteps:\n  main:\n    - {name: a}\n    - <<: *b\n      name: m\n    - {name: c}\nz: 1\n"
        }
        "jobs" => {
            "base: &b {run: x, k: 1}\nother: &o {run: o, j: 2}\njobs:\n  - steps:\n      - {name: a}\n      - <<: *b\n        name: m\n      - {name: c, run: y}\n  - steps:\n      - {name: d}\n      - <<: [*o, *b]\n        name: n\n      - {name: e}\n"
        }
        "env" => {
            "base: &b {run: x, env: {A: 1}}\nsteps:\n  main:\n    - {name: a}\n    - <<: *b\n      name: m\n    - {name: c, run: y}\n"
        }
        "same" => {
            "base: &b {run: x, k: 1}\nsteps:\n  main: [{<<: *b}, {<<: *b}]\n"
        }
        "next" => {
            "base: &b {run: x, k: 1}\nsteps: {main: [{<<: *b}, {k: 1}]}\n"
        }
        "five" => {
            "base: &b {run: x, k: 1}\nsteps:\n  main:\n    - {name: a}\n    - {name: b}\n    - {<<: *b, name: m}\n    - {<<: *b, name: n}\n    - {name: c}\n"
        }
        "own" => {
            "steps:\n  main:\n    - {name: a}\n    - &b {run: x, k: 1}\n    - {<<: *b, name: m}\n"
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

/// A body that puts another list there, or another item, edits no merged member.
#[test]
fn a_list_sliced_in_an_update_body_keeps_the_merge_source_10033() -> Result<()> {
    check(
        r#"
steps: .steps |= (.main = .main[1:]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: .steps |= (.main = .main[-2:]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: .steps |= (.main |= .[1:]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: .steps |= (.main = .main[1:] + .main[:1]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"},{"name":"a"}]},"z":1}
steps: .steps |= (.main |= .[1:] + .[:1]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"},{"name":"a"}]},"z":1}
steps: .steps |= (.main = [.main[1:][]]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: .steps |= (.main = .main[1:] + [{"name": key}]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"},{"name":"steps"}]},"z":1}
steps: .steps |= (.main -= .main[:1]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: .steps |= (.main[1] = .main[2:][0]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"name":"a"},{"name":"c"},{"name":"c"}]},"z":1}
steps: .steps |= (.main[1] = .main[0:1][0] | .main[1].name = "w") -> {"base":{"run":"x","k":1},"steps":{"main":[{"name":"a"},{"name":"w"},{"name":"c"}]},"z":1}
steps: with(.steps; .main = .main[1:]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: with(.steps; .main |= .[1:]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: with(.steps; .main = .main[1:] | .x = 1) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}],"x":1},"z":1}
steps: .steps as $s | .steps |= (.main = $s.main[1:]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: .steps |= (.main[1:] = [] | .main = .main[1:]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
env: .steps |= (.main = .main[1:]) -> {"base":{"run":"x","env":{"A":1}},"steps":{"main":[{"run":"x","env":{"A":1},"name":"m"},{"name":"c","run":"y"}]}}
"#,
    )
}

/// Nor does an item that moved to where a merging one stood hand its own `run` to the source.
#[test]
fn a_list_sliced_in_each_of_several_targets_keeps_the_merge_sources_10033() -> Result<()> {
    check(
        r#"
jobs: .jobs[0] |= (.steps = .steps[1:]) -> {"base":{"run":"x","k":1},"other":{"run":"o","j":2},"jobs":[{"steps":[{"run":"x","k":1,"name":"m"},{"name":"c","run":"y"}]},{"steps":[{"name":"d"},{"run":"o","k":1,"j":2,"name":"n"},{"name":"e"}]}]}
jobs: .jobs[] |= (.steps = .steps[1:]) -> {"base":{"run":"x","k":1},"other":{"run":"o","j":2},"jobs":[{"steps":[{"run":"x","k":1,"name":"m"},{"name":"c","run":"y"}]},{"steps":[{"run":"o","k":1,"j":2,"name":"n"},{"name":"e"}]}]}
jobs: .jobs[] |= (.steps |= .[1:]) -> {"base":{"run":"x","k":1},"other":{"run":"o","j":2},"jobs":[{"steps":[{"run":"x","k":1,"name":"m"},{"name":"c","run":"y"}]},{"steps":[{"run":"o","k":1,"j":2,"name":"n"},{"name":"e"}]}]}
jobs: with(.jobs[]; .steps = .steps[1:]) -> {"base":{"run":"x","k":1},"other":{"run":"o","j":2},"jobs":[{"steps":[{"run":"x","k":1,"name":"m"},{"name":"c","run":"y"}]},{"steps":[{"run":"o","k":1,"j":2,"name":"n"},{"name":"e"}]}]}
jobs: .jobs |= (.[0].steps = .[0].steps[1:]) -> {"base":{"run":"x","k":1},"other":{"run":"o","j":2},"jobs":[{"steps":[{"run":"x","k":1,"name":"m"},{"name":"c","run":"y"}]},{"steps":[{"name":"d"},{"run":"o","k":1,"j":2,"name":"n"},{"name":"e"}]}]}
jobs: .jobs |= (.[].steps |= .[1:]) -> {"base":{"run":"x","k":1},"other":{"run":"o","j":2},"jobs":[{"steps":[{"run":"x","k":1,"name":"m"},{"name":"c","run":"y"}]},{"steps":[{"run":"o","k":1,"j":2,"name":"n"},{"name":"e"}]}]}
jobs: .jobs[0] |= (.steps = .steps[1:] + .steps[:1]) -> {"base":{"run":"x","k":1},"other":{"run":"o","j":2},"jobs":[{"steps":[{"run":"x","k":1,"name":"m"},{"name":"c","run":"y"},{"name":"a"}]},{"steps":[{"name":"d"},{"run":"o","k":1,"j":2,"name":"n"},{"name":"e"}]}]}
"#,
    )
}

/// A `del` of items, where the merge brings in a mapping or the `del` takes keys too: a merged key
/// that it names leaves the source, from the item's new place.
#[test]
fn a_del_in_an_update_body_keeps_the_merge_source_10033() -> Result<()> {
    check(
        r#"
env: .steps |= del(.main[0]) -> {"base":{"run":"x","env":{"A":1}},"steps":{"main":[{"run":"x","env":{"A":1},"name":"m"},{"name":"c","run":"y"}]}}
env: .steps |= del(.main[1]) -> {"base":{"run":"x","env":{"A":1}},"steps":{"main":[{"name":"a"},{"name":"c","run":"y"}]}}
env: with(.steps; del(.main[0])) -> {"base":{"run":"x","env":{"A":1}},"steps":{"main":[{"run":"x","env":{"A":1},"name":"m"},{"name":"c","run":"y"}]}}
steps: .steps |= del(.main[0], .main[2].name) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{}]},"z":1}
steps: .steps |= (.main |= del(.[0])) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"name":"c"}]},"z":1}
same: .steps |= del(.main[0]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1}]}}
same: .steps |= del(.main[0], .main[1].run) -> {"base":{"k":1},"steps":{"main":[{"k":1}]}}
same: .steps |= del(.main[1].run, .main[0]) -> {"base":{"k":1},"steps":{"main":[{"k":1}]}}
same: .steps |= (.main |= del(.[0], .[1].run)) -> {"base":{"k":1},"steps":{"main":[{"k":1}]}}
next: .steps |= (.main |= del(.[0].run, .[1])) -> {"base":{"k":1},"steps":{"main":[{"k":1}]}}
next: .steps |= (.main |= del(.[1])) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1}]}}
steps: .steps |= del(.main[0], .main[1].run) -> {"base":{"k":1},"steps":{"main":[{"k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: .steps |= (.main |= del(.[0], .[1].run)) -> {"base":{"k":1},"steps":{"main":[{"k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: (.steps, .steps) |= del(.main[0]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"name":"c"}]},"z":1}
env: .steps |= del(.main[0], .main[1].env) -> {"base":{"run":"x"},"steps":{"main":[{"run":"x","name":"m"},{"name":"c","run":"y"}]}}
env: .steps |= del(.main[0], .main[1].env.A) -> {"base":{"run":"x","env":{}},"steps":{"main":[{"run":"x","env":{},"name":"m"},{"name":"c","run":"y"}]}}
five: .steps |= del(.main[0], .main[1]) -> {"base":{"run":"x","k":1},"steps":{"main":[{"run":"x","k":1,"name":"m"},{"run":"x","k":1,"name":"n"},{"name":"c"}]}}
five: .steps |= del(.main[0], .main[1], .main[2].run) -> {"base":{"k":1},"steps":{"main":[{"k":1,"name":"m"},{"k":1,"name":"n"},{"name":"c"}]}}
five: .steps |= (.main |= del(.[0], .[1], .[2].run)) -> {"base":{"k":1},"steps":{"main":[{"k":1,"name":"m"},{"k":1,"name":"n"},{"name":"c"}]}}
own: .steps |= del(.main[0], .main[2].run) -> {"steps":{"main":[{"k":1},{"k":1,"name":"m"}]}}
own: .steps |= del(.main[0], .main[1].run) -> {"steps":{"main":[{"k":1},{"k":1,"name":"m"}]}}
"#,
    )
}

/// A write to a member through an item that stays, or in a body that also slices the list, is the source's.
#[test]
fn an_edit_of_a_merged_member_still_reaches_the_source_10033() -> Result<()> {
    check(
        r#"
steps: .steps |= (.main |= (.[:2] | .[1].run = "q")) -> {"base":{"run":"q","k":1},"steps":{"main":[{"name":"a"},{"run":"q","k":1,"name":"m"}]},"z":1}
steps: .steps |= (.main = .main[:2] | .main[1].run = "q") -> {"base":{"run":"q","k":1},"steps":{"main":[{"name":"a"},{"run":"q","k":1,"name":"m"}]},"z":1}
steps: .steps |= (.main[1].run = "q" | .main = .main[:2]) -> {"base":{"run":"q","k":1},"steps":{"main":[{"name":"a"},{"run":"q","k":1,"name":"m"}]},"z":1}
steps: .steps |= (.main = .main[:2]) | .steps.main[1].run = "q" -> {"base":{"run":"q","k":1},"steps":{"main":[{"name":"a"},{"run":"q","k":1,"name":"m"}]},"z":1}
steps: .steps |= (.main[1] |= map_values(. + (["a", "b"][1:][0]))) -> {"base":{"run":"xb","k":"1b"},"steps":{"main":[{"name":"a"},{"run":"xb","k":"1b","name":"mb"},{"name":"c"}]},"z":1}
same: .steps |= (.main |= (.[:1] | .[0].run = "q")) -> {"base":{"run":"q","k":1},"steps":{"main":[{"run":"q","k":1}]}}
same: .steps |= (.main = .main[1:] | .main[0].run = "q") -> {"base":{"run":"q","k":1},"steps":{"main":[{"run":"q","k":1}]}}
same: .steps |= (.main = .main[1:] | .main[-1].run = "q") -> {"base":{"run":"q","k":1},"steps":{"main":[{"run":"q","k":1}]}}
same: .steps |= (.main = .main[1:]) | .steps.main[0].run = "q" -> {"base":{"run":"q","k":1},"steps":{"main":[{"run":"q","k":1}]}}
next: .steps |= del(.main[0].run, .main[1]) -> {"base":{"k":1},"steps":{"main":[{"k":1}]}}
steps: .steps |= (.main[1].run = .main[1:][1].name) -> {"base":{"run":"c","k":1},"steps":{"main":[{"name":"a"},{"run":"c","k":1,"name":"m"},{"name":"c"}]},"z":1}
steps: .steps |= del(.main[1].run) -> {"base":{"k":1},"steps":{"main":[{"name":"a"},{"k":1,"name":"m"},{"name":"c"}]},"z":1}
env: .steps |= del(.main[2], .main[1].run) -> {"base":{"env":{"A":1}},"steps":{"main":[{"name":"a"},{"env":{"A":1},"name":"m"}]}}
env: .steps |= del(.main[1].env) -> {"base":{"run":"x"},"steps":{"main":[{"name":"a"},{"run":"x","name":"m"},{"name":"c","run":"y"}]}}
env: .steps |= (.main[1].env.A = 2) -> {"base":{"run":"x","env":{"A":2}},"steps":{"main":[{"name":"a"},{"run":"x","env":{"A":2},"name":"m"},{"name":"c","run":"y"}]}}
env: .steps |= (.main[1].run = "q" | .main[3].name = "z") -> {"base":{"run":"q","env":{"A":1}},"steps":{"main":[{"name":"a"},{"run":"q","env":{"A":1},"name":"m"},{"name":"c","run":"y"},{"name":"z"}]}}
same: .steps |= (.main[0].run = "q" | .main[2] = {"k": 5}) -> {"base":{"run":"q","k":1},"steps":{"main":[{"run":"q","k":1},{"run":"q","k":1},{"k":5}]}}
"#,
    )
}
