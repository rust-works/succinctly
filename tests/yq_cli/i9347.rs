//! #9347: a metadata write over N alias items took time quadratic in N. It runs `TARGET |= .`,
//! which went through the loop that detaches an anchor per replaced target and scanned every alias
//! for each one. `.` replaces nothing. The output is what it was.
//!
//! The time cap is far over the run (a few seconds in a debug build, where the quadratic loop took
//! minutes), so a loaded machine does not trip it.

use std::time::{Duration, Instant};

use anyhow::Result;

use crate::run_yq_stdin;

fn aliases(n: usize) -> String {
    let mut doc = String::from("x: &x 1\nl:\n");
    for _ in 0..n {
        doc.push_str("  - *x\n");
    }
    doc
}

#[test]
fn test_a_metadata_write_over_many_aliases_is_not_quadratic_9347() -> Result<()> {
    let n = 60_000;
    let doc = aliases(n);
    for filter in [".l[] line_comment = \"c\"", ".l[] |= ."] {
        let started = Instant::now();
        let (stdout, code) = run_yq_stdin(filter, &doc, &[])?;
        let took = started.elapsed();
        assert_eq!(code, 0, "{filter}");
        let line = if filter.ends_with('.') {
            "  - *x\n"
        } else {
            "  - *x # c\n"
        };
        assert!(
            stdout == format!("x: &x 1\nl:\n{}", line.repeat(n)),
            "{filter}"
        );
        assert!(took < Duration::from_secs(60), "{filter} took {took:?}");
    }
    Ok(())
}
