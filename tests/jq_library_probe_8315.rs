//! #8315: a probe source that makes no probe leaves a run's byte budget as it was.
//!
//! The CLI installs a source for the process's memory probe, which makes none where the process's
//! memory cannot be read (Windows, Linux without `/proc`). A run's byte budget is the gigabyte
//! wherever a caller installed a probe or a source, and only without one the reach of the
//! caller's stack budget: deciding by whether the source had made a probe moved the budget to the
//! reach after the first run that asked for a sample, so the same program answered and then was
//! refused. Its own test binary, since the source is installed once for the process.

#![cfg(feature = "std")]

use succinctly::jq::path_mode::set_call_machine_memory_lazily;
use succinctly::jq::{eval, parse, with_stack_budget, JqSemantics, QueryResult};
use succinctly::json::JsonIndex;

/// Three runs of a recursion 300,000 deep, on a 64 MiB thread inside a 64 MiB stack budget, after
/// installing a source that makes no probe: each answers, as the first did.
#[test]
fn a_source_that_makes_no_probe_keeps_the_budget_8315() {
    set_call_machine_memory_lazily(|| None);
    const STACK: usize = 64 * 1024 * 1024;
    let answers = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            with_stack_budget(STACK, || {
                let program = parse("def f: if . == 0 then 0 else (. - 1 | f) + 1 end; 300000 | f")
                    .expect("parses");
                let json = b"null";
                let index = JsonIndex::build(json);
                (0..3)
                    .map(
                        |_| match eval::<Vec<u64>, JqSemantics>(&program, index.root(json)) {
                            QueryResult::Owned(v) => v.to_json(),
                            QueryResult::Error(e) => format!("error: {}", e.message),
                            other => format!("{other:?}"),
                        },
                    )
                    .collect::<Vec<_>>()
            })
        })
        .expect("spawns")
        .join()
        .expect("answers");
    assert_eq!(answers, ["300000", "300000", "300000"]);
}
