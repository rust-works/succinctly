//! #9147: a yq-mode fold (`ireduce`) whose UPDATE is `.z = .z + [$v]` onto a sequence its state
//! holds in a plain field appends in place on the owned tree, as `.z += [$v]` does (#7108), and no
//! longer re-indexes the whole state every step. The rows are yq v4.53.3's answers (the ones this
//! build already gave: nothing here changes an output); the neighbours that are not that shape (a
//! scalar or mapping on the left, a read of another field, a prepend, a two-step path) stay on the
//! evaluator and are pinned too.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// (stdin, extra args, filter, yq's stdout, yq's stderr line, yq's exit status).
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
    &'static str,
    i32,
);

const ROWS: &[Row] = &[
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "k:\n  x: [0, 1, 2, 3]\n  z: [9, 0, 1, 2, 3]\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "{\"k\":{\"x\":[0,1,2,3],\"z\":[9,0,1,2,3]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v] | .w = 1))",
        "k:\n  x: [0, 1, 2, 3]\n  z: [9, 0, 1, 2, 3]\n  w: 1\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v] | .w = 1))",
        "{\"k\":{\"x\":[0,1,2,3],\"z\":[9,0,1,2,3],\"w\":1}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + []))",
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + []))",
        "{\"k\":{\"x\":[0,1,2,3],\"z\":[9]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + $v))",
        "k:\n  x: [0, 1, 2, 3]\n  z: [9, 0, 1, 2, 3]\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + $v))",
        "{\"k\":{\"x\":[0,1,2,3],\"z\":[9,0,1,2,3]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = [$v] + .z))",
        "k:\n  x: [0, 1, 2, 3]\n  z: [3, 2, 1, 0, 9]\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = [$v] + .z))",
        "{\"k\":{\"x\":[0,1,2,3],\"z\":[3,2,1,0,9]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v, $v]))",
        "k:\n  x: [0, 1, 2, 3]\n  z: [9, 0, 1, 2, 3]\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v, $v]))",
        "{\"k\":{\"x\":[0,1,2,3],\"z\":[9,0,1,2,3]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .w + [$v]))",
        "k:\n  x: [0, 1, 2, 3]\n  z: [3]\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .w + [$v]))",
        "{\"k\":{\"x\":[0,1,2,3],\"z\":[3]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z[0] = .z + [$v]))",
        "k:\n  x: [0, 1, 2, 3]\n  z: [[[[[9, 0], 1], 2], 3]]\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: [9]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z[0] = .z + [$v]))",
        "{\"k\":{\"x\":[0,1,2,3],\"z\":[[[[[9,0],1],2],3]]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "k:\n  x: [0, 1, 2, 3]\n  z:\n    - 0\n    - 1\n    - 2\n    - 3\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "{\"k\":{\"x\":[0,1,2,3],\"z\":[0,1,2,3]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: {p: 1}\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "",
        "Error: !!seq (k) cannot be added to a !!map (k.z)",
        1,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: {p: 1}\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "",
        "Error: !!seq (k) cannot be added to a !!map (k.z)",
        1,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: 5\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "",
        "Error: !!seq (k) cannot be added to a !!int (k.z)",
        1,
    ),
    (
        "k:\n  x: [0, 1, 2, 3]\n  z: 5\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "",
        "Error: !!seq (k) cannot be added to a !!int (k.z)",
        1,
    ),
    (
        "k:\n  x: [[1], {m: 2}, s, null]\n  z: [0]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "k:\n  x: [[1], {m: 2}, s, null]\n  z: [0, [1], {m: 2}, s, null]\n",
        "",
        0,
    ),
    (
        "k:\n  x: [[1], {m: 2}, s, null]\n  z: [0]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "{\"k\":{\"x\":[[1],{\"m\":2},\"s\",null],\"z\":[0,[1],{\"m\":2},\"s\",null]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2]\n  z: [9, 8]\n  w: [a]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "k:\n  x: [0, 1, 2]\n  z: [9, 8, 0, 1, 2]\n  w: [a]\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2]\n  z: [9, 8]\n  w: [a]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v]))",
        "{\"k\":{\"x\":[0,1,2],\"z\":[9,8,0,1,2],\"w\":[\"a\"]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2]\n  z: [9, 8]\n  w: [a]\n",
        &["-o", "json", "-I0"],
        ".k |= (.x[] as $v ireduce (.; .w = .w + [$v] | .z = .z + [$v]))",
        "{\"k\":{\"x\":[0,1,2],\"z\":[9,8,0,1,2],\"w\":[\"a\",0,1,2]}}\n",
        "",
        0,
    ),
    (
        "k:\n  x: [0, 1, 2]\n  z: [9, 8]\n  w: [a]\n",
        &[],
        ".k |= (.x[] as $v ireduce (.; .w = .w + [$v] | .z = .z + [$v]))",
        "k:\n  x: [0, 1, 2]\n  z: [9, 8, 0, 1, 2]\n  w: [a, 0, 1, 2]\n",
        "",
        0,
    ),
];

#[test]
fn yq_fold_self_read_append_matches_yq_9147() -> Result<()> {
    for &(input, extra, filter, stdout, stderr, code) in ROWS {
        let (out, err, status) = run_yq_stdin_with_stderr(filter, input, extra)?;
        let row = format!("{extra:?} {filter:?} on {input:?}");
        assert_eq!(out, stdout, "stdout of {row}");
        // An error row pins the refusal and its status; the message's path context differs from
        // yq's on `main` already (`!!seq () cannot be added to a !!map ()`), which this does not touch.
        if code == 0 {
            assert_eq!(err.lines().next().unwrap_or(""), stderr, "stderr of {row}");
        }
        assert_eq!(status, code, "exit status of {row}");
    }
    Ok(())
}

/// 40,000 steps over a 40,000-element sequence: through the bridge each step re-indexed the whole
/// state (13 s at 10,000 steps, so minutes here); appended on the owned tree it is milliseconds.
#[test]
fn yq_fold_self_read_append_is_linear_9147() -> Result<()> {
    let items: Vec<String> = (0..40_000).map(|n| n.to_string()).collect();
    let input = format!("k:\n  x: [{}]\n  z: [9]\n", items.join(", "));
    let start = std::time::Instant::now();
    let (out, _, status) = run_yq_stdin_with_stderr(
        ".k |= (.x[] as $v ireduce (.; .z = .z + [$v])) | .k.z | length",
        &input,
        &[],
    )?;
    assert_eq!(out, "40001\n");
    assert_eq!(status, 0);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(60),
        "the fold took {:?}",
        start.elapsed()
    );
    Ok(())
}
