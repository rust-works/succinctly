//! #8404: `run_jq_shipped_within` kills the shipped evaluators' child once it has run for its limit,
//! so a pin against a cost that grows without bound (i8331's depth ladder) fails at the deadline
//! instead of running on until the runner's memory is gone. This pins the deadline itself: without
//! it, a fault in the kill path would only show once the regression it guards against came back.

use anyhow::Result;
use std::time::Duration;

use crate::{run_jq_shipped_within, SHIPPED_PAST_ITS_DEADLINE};

/// A child still running at its limit is killed and reaped, and answers
/// [`SHIPPED_PAST_ITS_DEADLINE`] with no output: `last(range(1e18))` never ends, holds one value
/// at a time, and writes nothing until it ends.
#[test]
fn a_shipped_child_past_its_deadline_is_killed_8404() -> Result<()> {
    let (out, err, code) =
        run_jq_shipped_within(&["-nc", "last(range(1e18))"], None, Duration::from_secs(1))?;
    assert_eq!(
        (out.as_str(), code),
        ("", SHIPPED_PAST_ITS_DEADLINE),
        "{err}"
    );
    assert!(err.contains("ran past 1s and was killed"), "{err}");
    Ok(())
}

/// A child that ends inside its limit answers as [`crate::run_jq_shipped`] does.
#[test]
fn a_shipped_child_inside_its_deadline_answers_as_without_one_8404() -> Result<()> {
    let program = ["-nc", "[limit(3; range(10))], (1 | error)"];
    let within = run_jq_shipped_within(&program, None, Duration::from_secs(120))?;
    let without = crate::run_jq_shipped(&program, None)?;
    assert_eq!(within, without);
    assert_eq!(within.2, 5, "{}", within.1);
    Ok(())
}
