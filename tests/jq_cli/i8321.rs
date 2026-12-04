//! #8321: an eager `repeat` (the nearest consumer is a `[...]`, a `reduce` or a `last`, which take
//! every output) in a program with a recursive `def`.
//!
//! jq 1.7.1 never answers any of these programs: `def repeat(f): f, repeat(f);` reruns `f` on the
//! same input, so a `repeat` whose `f` outputs nothing (`.[]?` over `null`, `empty`) spins forever
//! and one that outputs grows memory without end (`timeout 5 jq -nc '[limit(5; repeat(.[]?))]'`
//! and `[limit(3; repeat(empty))]` are killed). Both routes bound it (ADR-0018 rule 4(c)); this
//! file pins the bound each gives.
//!
//! The call machine, which `succinctly jq` runs a recursive `def` on, refuses every such collector
//! with `repeat: maximum iterations exceeded`, whatever stage follows the `repeat`, as the shipped
//! evaluators do for a bare `[repeat(f)]`. The shipped evaluators (yq mode, programs that read one
//! of succinctly's extensions, the library with the machine off) refuse some of these shapes and
//! answer `[]` (or, under `last`, nothing) for the rest: a collector or `last` that reaches the
//! `repeat` through the streaming driver (a stage with a possible effect, such as a call, before the
//! last stage; a bind; a label) meets the demand-driven loop, which ends after
//! `MAX_EMPTY_REPEAT_ROUNDS` empty rounds without a refusal, as it does for a `limit` or `first`.
//! The pins below follow that rule, not jq, and are recorded in
//! `docs/compliance/jq/limitations.md` ("A `repeat` that outputs nothing under a collector
//! (#8321)"). #8332 shrinks the routes that reach it.

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

const DEF: &str = "def r($n): if $n <= 0 then . else r($n - 1) end; ";

const REFUSED: &str = "jq: error (at <unknown>): repeat: maximum iterations exceeded\n";

/// Every collector over a `repeat` is refused on the machine, however the stage after it is
/// spelled, and the refusal is not catchable.
#[test]
fn test_an_eager_repeat_is_refused_on_the_machine_whatever_follows_8321() -> Result<()> {
    for body in [
        "[repeat(.[]?) | r(1) | type]",
        "[repeat(.[]?) | r(1)] | length",
        "[repeat(.[]?) | type]",
        "[repeat(.[]?)] | length",
        "[repeat(empty) | r(1)]",
        "[repeat(empty) | r(1) | type]",
        "[repeat(1) | r(1) | type] | length",
        "[repeat(1) | r(1)] | length",
        "reduce (repeat(.[]?) | r(1)) as $x (0; . + 1)",
        "last(repeat(.[]?) | r(1) | type)",
        "[(repeat(.[]?) | r(1)) | type]",
        "[1 | repeat(.[]?) | r(1) | type]",
        "[label $f | repeat(.[]?) | r(1) | type]",
        "[repeat(.[]?) as $x | $x | r(1) | type]",
        r#"try ([repeat(.[]?) | r(1) | type]) catch "caught""#,
    ] {
        let filter = format!("{DEF}{body}");
        let (stdout, stderr, code) = run_jq_full(&["-nc", &filter], None)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", REFUSED, 5),
            "`{filter}`"
        );
    }
    Ok(())
}

/// A `repeat` a consumer can stop is not eager: its stream ends after 1,000 empty rounds, on both
/// routes, where jq never answers.
#[test]
fn test_a_stoppable_repeat_ends_after_its_empty_rounds_on_both_routes_8321() -> Result<()> {
    for body in [
        "[limit(3; repeat(.[]?) | r(1))]",
        "[first(repeat(.[]?) | r(1))]",
        "[limit(3; repeat(.[]?))]",
    ] {
        let filter = format!("{DEF}{body}");
        let machine = run_jq_full(&["-nc", &filter], None)?;
        let shipped = run_jq_shipped(&["-nc", &filter], None)?;
        assert_eq!(machine.0, "[]\n", "machine `{filter}` -- {:?}", machine.1);
        assert_eq!(machine.2, 0, "machine `{filter}`");
        assert_eq!(shipped.0, "[]\n", "shipped `{filter}` -- {:?}", shipped.1);
        assert_eq!(shipped.2, 0, "shipped `{filter}`");
    }
    Ok(())
}

/// The run's own output is not a collector: the stream ends after the same empty rounds on both
/// routes, with no output and no error.
#[test]
fn test_a_top_level_empty_repeat_ends_silently_on_both_routes_8321() -> Result<()> {
    let filter = format!("{DEF}repeat(.[]?) | r(1) | type");
    let machine = run_jq_full(&["-nc", &filter], None)?;
    let shipped = run_jq_shipped(&["-nc", &filter], None)?;
    assert_eq!((machine.0.as_str(), machine.2), ("", 0), "{:?}", machine.1);
    assert_eq!((shipped.0.as_str(), shipped.2), ("", 0), "{:?}", shipped.1);
    Ok(())
}

/// The shipped evaluators refuse a collector or `reduce` that drains the `repeat` eagerly, and
/// answer `[]` (or nothing, under `last`) when the collector reaches it through the streaming
/// driver: the empty-round rule (#8332 shrinks the routes that reach it).
#[test]
fn test_the_shipped_route_refuses_or_ends_an_empty_repeat_by_how_it_is_drained_8321() -> Result<()>
{
    for body in [
        "[repeat(.[]?)] | length",
        "[repeat(.[]?) | type]",
        "[repeat(.[]?) | r(1)] | length",
        "[repeat(1) | r(1)] | length",
        "reduce (repeat(.[]?) | r(1)) as $x (0; . + 1)",
    ] {
        let filter = format!("{DEF}{body}");
        let (stdout, stderr, code) = run_jq_shipped(&["-nc", &filter], None)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", REFUSED, 5),
            "shipped `{filter}`"
        );
    }
    for body in [
        "[repeat(.[]?) | r(1) | type]",
        "[repeat(empty) | r(1) | type]",
        "[repeat(.[]?) | r(1) | debug | type]",
        "[(repeat(.[]?) | r(1)) | type]",
        "[1 | repeat(.[]?) | r(1) | type]",
        "[label $f | repeat(.[]?) | r(1) | type]",
        "[repeat(.[]?) as $x | $x | r(1) | type]",
    ] {
        let filter = format!("{DEF}{body}");
        let (stdout, stderr, code) = run_jq_shipped(&["-nc", &filter], None)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("[]\n", "", 0),
            "shipped `{filter}`"
        );
    }
    let filter = format!("{DEF}last(repeat(.[]?) | r(1) | type)");
    let (stdout, stderr, code) = run_jq_shipped(&["-nc", &filter], None)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "", 0),
        "shipped `{filter}`"
    );
    Ok(())
}
