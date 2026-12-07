//! #8475: the `$qq` prefix that sends a program down the path-mode route.
//!
//! Several per-issue tests repeat their rows behind a binding whose slice store has a `null`
//! bound, to run them on the path-mode interpreter as well as the plain route. The spelling
//! matters. A *literal* `null` bound (`.[null:2]`) is an absent one in jq mode, as in jq, whose
//! grammar compiles `.[:2]` as `.[null:2]`: the parser folds it into the static `Expr::Slice`
//! (`finish_slice`, #8424), which `is_static_target` accepts, so the store is no dynamic path
//! target and the program keeps the plain route. A *computed* `null` (`.[(null|.):2]`) is not a
//! literal, so it stays an `Expr::SliceExpr`, which `is_static_target` does not list, and any
//! program holding it routes to the path-mode interpreter (`route_walked`).
//!
//! [`PATH_MODE_PREFIX`] is the one spelling the tests use. The test here holds it to the route
//! through the `succinctly jq` binary: the interpreter refuses a succinctly extension in a program
//! with a dynamic path target at compile time (exit 3), and the plain route answers it.

use anyhow::Result;

use crate::run_jq_full;

/// A binding in front of a program that sends it down the path-mode route: its slice store has a
/// computed `null` bound, a dynamic path target. A literal bound (`.[null:2]`) folds into the
/// slice and runs on the plain route (#8475).
pub(crate) const PATH_MODE_PREFIX: &str = "([1] | .[(null|.):2] = []) as $qq | ";

/// The literal spelling, which the plain route answers: the contrast [`PATH_MODE_PREFIX`] is held
/// against.
const LITERAL_PREFIX: &str = "([1] | .[null:2] = []) as $qq | ";

/// A `succinctly` extension in a program with a dynamic path target is refused at compile time by
/// the path-mode interpreter (`line`, `parent`), and answered by the plain route. So a prefix that
/// reaches path mode is refused, and a literal one is not.
#[test]
fn the_path_mode_prefix_reaches_path_mode_8475() -> Result<()> {
    let input = Some(r#"{"a":[1,2,3]}"#);
    for (program, want) in [(".a | line", "1\n"), (".a | parent", "{\"a\":[1,2,3]}\n")] {
        let literal = format!("{LITERAL_PREFIX}{program}");
        let (stdout, stderr, code) = run_jq_full(&["-c", &literal], input)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want, 0),
            "the literal prefix keeps the plain route: `{literal}`: {stderr}"
        );
        let prefixed = format!("{PATH_MODE_PREFIX}{program}");
        let (stdout, stderr, code) = run_jq_full(&["-c", &prefixed], input)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 3),
            "the prefix reaches path mode: `{prefixed}`: {stderr}"
        );
        assert!(
            stderr.contains(
                "is not supported in a program whose path expression does more than navigate"
            ),
            "`{prefixed}`: {stderr}"
        );
    }
    Ok(())
}
