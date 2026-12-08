//! #8419: a fold whose step shares subtrees through slices (`[., 1] | [.[0:2], .[0:1]]`) doubles
//! its spelled-out text every step, so at N = 30 the tree has 2^30 paths through 60 nodes.
//!
//! #8428 fixed `reindex_bridge_is_identity` to visit each shared storage once; with the call
//! machine on (the default), `succinctly jq` hands values with shared subtrees that reach the
//! shipped evaluators' JSON re-index bridge to the call machine, so they run as held without
//! spelling the tree out. Turning the call machine off (`set_call_machine(false)`) routes those
//! values through the shipped evaluators' JSON re-index bridge instead (which spells them out at
//! size exponential in sharing depth); that library opt-out trade-off is documented on
//! `set_call_machine`.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with the same
//! program (`-nc`).

use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

/// #8419's three rows at N = 30 on `succinctly jq`'s own routes: as given, and behind a recursive
/// `def` (which routes the whole program to the call machine). Not on the shipped evaluators
/// (`set_call_machine(false)` / `run_jq_shipped`), where binding or reading a shared-subtree value
/// across the JSON re-index bridge writes the value at its spelled-out size, 2^N.
#[test]
fn shared_subtree_fold_answers_at_once_on_the_cli_8419() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    const FOLD: &str = "reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]])";
    for (tail, want) in [
        ("1", "1\n"),
        (". as $x | 1", "1\n"),
        ("[.[0][1], (.[1] | length)]", "[1,1]\n"),
    ] {
        let program = format!("{FOLD} | {tail}");
        for form in [program.clone(), format!("{D}{program}")] {
            let (output, code) = spawn_with_signal_retry(
                || {
                    let mut command = Command::new(succinctly_bin());
                    command.args(["jq", "-nc", &form]);
                    command
                },
                None,
            )?;
            assert_eq!(
                (
                    String::from_utf8(output.stdout)?.as_str(),
                    String::from_utf8(output.stderr)?.as_str(),
                    code
                ),
                (want, "", 0),
                "{form}"
            );
        }
    }
    Ok(())
}
