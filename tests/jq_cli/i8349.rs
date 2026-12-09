//! #8349: call-machine per-call floor optimizations (in-place/inlined `Stack`, scalar
//! `clone_fast`/`drop_fast`, value-argument `TailJump`, inline `(Int, Int)` fast paths for
//! `Bin`/`BinK`/`Cmp`/`CmpK`, and small-arity `Vm::call`).
//!
//! Expected outputs captured from `/usr/bin/jq` 1.7.1.

use anyhow::Result;

use crate::run_jq_full;

#[test]
fn recursive_tail_and_tree_ladders_match_jq_8349() -> Result<()> {
    let tail = run_jq_full(
        &[
            "-n",
            "def t($n): if $n <= 0 then 0 else t($n-1) end; 0 | t(131072)",
        ],
        None,
    )?;
    assert_eq!(tail, ("0\n".to_string(), String::new(), 0));

    let tree = run_jq_full(
        &[
            "-n",
            "def t($n): if $n<=0 then \"a\" else t($n-1) + t($n-1) end; 0 | t(16) | length",
        ],
        None,
    )?;
    assert_eq!(tree, ("65536\n".to_string(), String::new(), 0));

    let forked = run_jq_full(
        &[
            "-nc",
            "def f($n): if $n <= 0 then $n else f($n - 1, $n - 2) end; [0 | f(4)]",
        ],
        None,
    )?;
    assert_eq!(
        forked,
        ("[0,-1,0,0,-1,0,-1,0]\n".to_string(), String::new(), 0)
    );

    let overflow = run_jq_full(
        &[
            "-nc",
            "def r($n): if $n <= 0 then . else r($n - 1) end; \
             r(1) | [9223372036854775807 + 1, -9223372036854775808 - 1, \
             9007199254740992 + 1, -9007199254740992 - 1, \
             1000000000 * 1000000000]",
        ],
        None,
    )?;
    assert_eq!(
        overflow,
        (
            "[9223372036854776000,-9223372036854776000,9007199254740992,-9007199254740992,1e+18]\n"
                .to_string(),
            String::new(),
            0
        )
    );

    let neg_zero = run_jq_full(
        &[
            "-nc",
            "def r($n): if $n <= 0 then . else r($n - 1) end; \
             r(1) | [0 * -1, (-1) * 0, (0 as $z | -1 as $m | $z * $m, $m * $z)]",
        ],
        None,
    )?;
    assert_eq!(neg_zero, ("[-0,-0,-0,-0]\n".to_string(), String::new(), 0));

    let div_neg_zero = run_jq_full(
        &[
            "-nc",
            "def r($n): if $n <= 0 then . else r($n - 1) end; r(1) | 1 / (0 * -1)",
        ],
        None,
    )?;
    assert_eq!(div_neg_zero.2, 5);
    assert!(
        div_neg_zero.1.contains("number (-0) cannot be divided"),
        "expected -0 in divisor error, got: {:?}",
        div_neg_zero.1
    );

    Ok(())
}
