//! #8282: a growth of the call machine's stacks or accumulators reads the process's memory only
//! when the last sample is over a millisecond old or the growth could spend half the room it left,
//! instead of at every growth (three system calls a record on NDJSON, one per container on a walk
//! of a document). These rows pin that the refusals of #8064 stand across many documents: a
//! document deep enough to pass the memory limit between the small ones around it is still
//! refused at its own growth, with the recursion wording, and the documents around it answer.

use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const MEMORY: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_MEMORY_LIMIT";

/// 256 MiB: a recursion three million deep needs more for its stacks, one a few thousand deep
/// far less.
const LOW: &str = "268435456";

/// `(stdout, stderr, exit)` of `succinctly jq -c <filter>` over `input` on stdin, with the
/// machine's memory limit at [`LOW`].
fn run(filter: &str, input: &[u8]) -> Result<(String, String, i32)> {
    let (output, exit) = spawn_with_signal_retry(
        || {
            let mut command = Command::new(succinctly_bin());
            command.args(["jq", "-c", filter]);
            command.env(MEMORY, LOW);
            command
        },
        Some(input),
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
    ))
}

/// Many small documents, each growing the machine's stacks from what the last one left, and one
/// three million calls deep among them: the deep one is refused at its stack's growth past the
/// limit, with the recursion wording, and every other answers.
#[test]
fn a_deep_document_among_small_ones_is_refused_at_its_growth_8282() -> Result<()> {
    let filter = "def f($n): if $n == 0 then 0 else f($n - 1) + 1 end; f(.)";
    let mut docs: Vec<String> = (0..2000).map(|i| (i % 50).to_string()).collect();
    docs[1000] = String::from("3000000");
    let input = docs.join("\n") + "\n";
    let want: String = docs
        .iter()
        .filter(|doc| doc.as_str() != "3000000")
        .map(|doc| format!("{doc}\n"))
        .collect();
    let (stdout, stderr, exit) = run(filter, input.as_bytes())?;
    assert_eq!(exit, 5, "{stderr}");
    assert!(stdout == want, "the small documents' answers");
    let refusal = stderr.strip_prefix("jq: error (at <stdin>:1001): ");
    assert!(
        matches!(
            refusal,
            Some("f/1 exceeded maximum recursion depth\n" | "exceeded maximum recursion depth\n")
        ),
        "{stderr}"
    );
    Ok(())
}
