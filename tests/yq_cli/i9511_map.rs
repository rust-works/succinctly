//! A read's `map(f)` refuses an alias operand in `f`, as `[.[] | f]` does and as yq does (#9511).
//!
//! Every answer is yq v4.53.3's, except that yq writes each operand's path in the parentheses.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: &al 4\nb: *al\nl: [1, *al]\nr: [*al, 1]\nm: {p: 1, q: *al}\ns: [x, *al]\n\
                   nn: [null, *al]\nll: &ll [[1], *al]\nla: *ll\nt: [{v: 1, w: *al}]\n\
                   plain: [1, 2]\nem: []\n";

const ADD_INT: &str = "Error:  () cannot be added to a !!int ()";

#[test]
fn a_map_body_refuses_an_alias_operand_9511() -> Result<()> {
    for (filter, want) in [
        (".l | map(1 + .)", ADD_INT),
        (".r | map(1 + .)", ADD_INT),
        (".m | map(1 + .)", ADD_INT),
        (
            ".s | map(\"q\" + .)",
            "Error:  () cannot be added to a !!str ()",
        ),
        (
            ".l | map(1 - .)",
            "Error:  () cannot be subtracted from !!int",
        ),
        (
            ".l | map(. / 2)",
            "Error:  () cannot be divided by !!int ()",
        ),
        (
            ".l | map(2 / .)",
            "Error: !!int () cannot be divided by  ()",
        ),
        (".l | map(3 % .)", "Error: !!int () cannot modulo by  ()"),
        (
            ".l | map(. * 2)",
            "Error: strconv.ParseInt: parsing \"al\": invalid syntax",
        ),
        (".t | map(.v + .w)", ADD_INT),
        (".l | map([1 + .])", ADD_INT),
        (".l | map({\"k\": 1 + .})", ADD_INT),
        (".t | map(map(1 + .))", ADD_INT),
        (".l | map(.) | map(1 + .)", ADD_INT),
        (".l as $l | $l | map(1 + .)", ADD_INT),
        ("[.l | map(1 + .)]", ADD_INT),
        ("{\"k\": (.l | map(1 + .))}", ADD_INT),
        (".l | map(1 + .) | tojson", ADD_INT),
    ] {
        for args in [&[][..], &["-o=json", "-I=0"]] {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, args)?;
            let got = (out.as_str(), err.lines().next(), code);
            assert_eq!(got, ("", Some(want), 1), "{filter} {args:?}");
        }
    }
    Ok(())
}

#[test]
fn a_map_body_yq_answers_is_not_refused_9511() -> Result<()> {
    for (filter, want) in [
        // yq accepts the alias after a null, a sequence or an alias.
        (".l | map(null + .)", "[1,4]\n"),
        (".l | map([1] + .)", "[[1,1],[1,4]]\n"),
        (".ll | map([1] + .)", "[[1,1],[1,4]]\n"),
        (".la | map([] + .)", "[[1],[4]]\n"),
        // What the body reads of the alias is no alias.
        (".l | map(1 + length)", "[2,1]\n"),
        (".l | map(1 + tag)", "[\"1!!int\",\"1\"]\n"),
        // No alias is read, or the body never runs.
        (".plain | map(1 + .)", "[2,3]\n"),
        (".plain | map(. / 2)", "[0.5,1.0]\n"),
        (".em | map(1 + .)", "[]\n"),
        (".b | map(1 + .)", "4\n"),
        // The alias is gone.
        (".l | explode(.) | map(1 + .)", "[2,5]\n"),
        ("explode(.) | .l | map(1 + .)", "[2,5]\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// yq compares the alias node, drops it and answers `[]`. The comparison reads the anchor's value
/// here and lets it through, so the body must not raise for it.
#[test]
fn a_map_body_behind_a_condition_is_not_refused_9511() -> Result<()> {
    for filter in [
        ".l | map(select(. == 4) | 1 + .)",
        ".l | map(select(. == 4)) | map(1 + .)",
        ".l | map(. == 4 and 1 + . > 0)",
    ] {
        let (_, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}");
    }
    Ok(())
}
