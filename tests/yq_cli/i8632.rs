//! #8632: a `del` that names one sequence slot thousands of times removes a slot per mention, as
//! yq does. The evaluator's replay of a repeated mention was bounded by `mentions x elements`
//! (2^27), and past it fell back to deleting the slot once: 7,000 mentions of `.a[0]` over 20,000
//! elements removed one element where yq removes 7,000.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew): the issue's repro prints `  - 7000
//! # c7000` as the first element.

use anyhow::Result;

use crate::run_yq_stdin;

const ELEMENTS: usize = 20_000;

fn document() -> String {
    let mut doc = String::from("a:\n");
    for i in 0..ELEMENTS {
        doc.push_str(&format!("  - {i} # c{i}\n"));
    }
    doc
}

fn mentions(slot: &str, count: usize) -> String {
    format!("del({})", vec![slot; count].join(", "))
}

fn survivors(from: usize) -> String {
    let mut out = String::from("a:\n");
    for i in from..ELEMENTS {
        out.push_str(&format!("  - {i} # c{i}\n"));
    }
    out
}

/// Both sides of the old bound (6,710 and 6,711 mentions over 20,000 elements) and well past it.
#[test]
fn thousands_of_mentions_of_one_slot_remove_a_slot_each_8632() -> Result<()> {
    let doc = document();
    for count in [6_710, 6_711, 7_000] {
        let (out, code) = run_yq_stdin(&mentions(".a[0]", count), &doc, &[])?;
        assert_eq!(code, 0, "{count} mentions");
        assert_eq!(out, survivors(count), "{count} mentions");
    }
    Ok(())
}

/// The mentions are not all the same slot: the replay's keys, not the slots, decide what goes.
#[test]
fn thousands_of_mentions_across_two_slots_remove_a_slot_each_8632() -> Result<()> {
    let doc = document();
    // Last mention first: `.a[1]` removes element 1, then each `.a[0]` removes whatever holds key
    // 0: element 0, then 2, 3 ... so 7,001 elements go and 7,001 is the first survivor.
    let filter = format!("del({}, .a[1])", vec![".a[0]"; 7_000].join(", "));
    let (out, code) = run_yq_stdin(&filter, &doc, &[])?;
    assert_eq!(code, 0);
    assert_eq!(out, survivors(7_001));
    Ok(())
}
