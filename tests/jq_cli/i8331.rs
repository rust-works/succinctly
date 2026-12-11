//! #8331: a `try` closure argument whose body raises after an output (`try (g + (1, error("x")))
//! catch 0`: jq's `try` runs the handler after the output it raised behind, so it yields two) was
//! taken by the settle rule (#7828's widening) to answer once, and a recursion that nests one per
//! level ran every call to all of its outputs before its consumer could stop it: 15.8 s at depth 4
//! and killed at a 3 GB memory cap at depth 5 on the shipped evaluators (jq answers depth 8 at
//! once). `settle_then_replay` now holds at most `SETTLED_OUTPUT_CAP` (32) outputs and streams the
//! rest, which these pin: the issue's ladder, and a call that yields 31, 32, 33 and 100 outputs
//! and then raises, read through `try`, `?`, `limit`, `first`, `label`/`break`, `as`, an operator
//! and an object. The expected outputs are jq 1.7.1's (`/usr/bin/jq -nc`).

use anyhow::Result;
use std::time::Duration;

use crate::{run_jq_shipped, run_jq_shipped_within};

/// `def f(g; $n)` passing `try (g + (1, error("x"))) catch 0` down a doubly recursive call, with
/// the depth `n` and the first output past 30.
fn program(n: u32) -> String {
    format!(
        "def f(g; $n): if $n > 0 then f(try (g + (1, error(\"x\"))) catch 0; $n - 1) \
         + f(g; $n - 1) else g end; first(f(null; {n}) | select(. > 30))"
    )
}

/// How long one depth may run before its child is killed (#8404). Before #8331 depth 4 took 15.8 s
/// on an Apple M5 Max release build and about 65 s in this test's debug build on an Apple M5, and
/// depth 5 was killed at a 3 GB memory cap; with that rule restored this test fails at depth 5, at
/// this deadline. The fixed code answers every depth in about a second there. The deadline is
/// enforced while the child runs, so a regression fails here instead of running on: the 20 s bound
/// it replaces was checked after each run ended, and failed the fixed code on an instrumented shard
/// sharing its runner with three others (depth 13, 23.4 s).
const DEPTH_LIMIT: Duration = Duration::from_secs(120);

/// `(depth, jq's answer)`.
const DEPTHS: &[(u32, &str)] = &[
    (4, "32\n"),
    (5, "80\n"),
    (6, "192\n"),
    (8, "1024\n"),
    (10, "5120\n"),
];

/// Depths 4, 5, 6 and 8 answer jq's `32`, `80`, `192` and `1024` on the shipped evaluators
/// (`run_jq_shipped_within`, the machine off), where they took 15.8 s and an exhausted memory cap
/// before; so does 10 (`jq` answers each at once). Each depth's child is killed at
/// [`DEPTH_LIMIT`], so the cost #8331 removed fails here at depth 5 within that bound.
///
/// Depth 11 is refused there since #8332 deleted the shipped evaluators' jq-only settle rule (they
/// answered 12 and 13 before, and were refused from 14), on every build and chip measured, where
/// jq 1.7.1 answers `11264`. Pinned on purpose: a change to the floor is a change to
/// ADR-0032's #8332 amendment.
#[test]
fn a_try_closure_argument_that_raises_late_answers_at_depth_on_the_shipped_evaluators_8331(
) -> Result<()> {
    for &(n, want) in DEPTHS {
        let (out, err, code) = run_jq_shipped_within(&["-nc", &program(n)], None, DEPTH_LIMIT)?;
        assert_eq!((out.as_str(), code), (want, 0), "depth {n}: {err}");
    }
    let (out, err, code) = run_jq_shipped_within(&["-nc", &program(11)], None, DEPTH_LIMIT)?;
    assert_eq!((out.as_str(), code), ("", 5), "depth 11: {err}");
    assert!(
        err.trim_end().ends_with("exceeded maximum recursion depth"),
        "depth 11: {err}"
    );
    Ok(())
}

/// A def `own` yielding `m` outputs (`1, 1, 2, ..., m - 1`) and then raising `end`: each is one
/// more `try` around the one before, whose handler yields its own depth after the output its
/// body raised behind.
pub(crate) fn own(m: usize) -> String {
    let mut chain = String::from("1");
    for i in 1..m {
        chain = format!("try ({chain} + (0, error(\"x\"))) catch {i}");
    }
    format!("def own: ({chain}, error(\"end\"));")
}

/// `(outputs, form)` for each of `m` in 31, 32, 33 and 100, with jq's stdout and exit status.
const ROWS: &[(usize, &str, &str, i32)] = &[
    (31, "[try (own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n", 0),
    (31, "[(own | . + 1)?]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31]\n", 0),
    (31, "[limit(5; own | . + 1)]", "[2,2,3,4,5]\n", 0),
    (31, "[try limit(33; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n", 0),
    (31, "[try limit(32; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n", 0),
    (31, "first(own | . + 1)", "2\n", 0),
    (31, "[label $l | try (own | if . == 31 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n", 0),
    (31, "[label $l | try (own | if . == 32 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n", 0),
    (31, "[try (own as $x | $x * 2) catch \"c\"]", "[2,2,4,6,8,10,12,14,16,18,20,22,24,26,28,30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,\"c\"]\n", 0),
    (31, "[try (own + 0) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n", 0),
    (31, "[try ({a: own} | .a) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n", 0),
    (31, "[try (own | if . == 32 then error(\"mid\") else . end) catch \"c:\\(.)\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c:end\"]\n", 0),
    (31, "[try [own | . + 1] catch \"c\"]", "[\"c\"]\n", 0),
    (31, "try (own | . + 1) catch \"c\"", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n\"c\"\n", 0),
    (31, "own | . + 1", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n", 5),
    (31, "[own | . + 1]", "", 5),
    (31, "own as $x | $x * 2", "2\n2\n4\n6\n8\n10\n12\n14\n16\n18\n20\n22\n24\n26\n28\n30\n32\n34\n36\n38\n40\n42\n44\n46\n48\n50\n52\n54\n56\n58\n60\n", 5),
    (31, "own + 0", "1\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n", 5),
    (32, "[try (own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,\"c\"]\n", 0),
    (32, "[(own | . + 1)?]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]\n", 0),
    (32, "[limit(5; own | . + 1)]", "[2,2,3,4,5]\n", 0),
    (32, "[try limit(33; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,\"c\"]\n", 0),
    (32, "[try limit(32; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]\n", 0),
    (32, "first(own | . + 1)", "2\n", 0),
    (32, "[label $l | try (own | if . == 31 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n", 0),
    (32, "[label $l | try (own | if . == 32 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n", 0),
    (32, "[try (own as $x | $x * 2) catch \"c\"]", "[2,2,4,6,8,10,12,14,16,18,20,22,24,26,28,30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,62,\"c\"]\n", 0),
    (32, "[try (own + 0) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n", 0),
    (32, "[try ({a: own} | .a) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n", 0),
    (32, "[try (own | if . == 32 then error(\"mid\") else . end) catch \"c:\\(.)\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c:end\"]\n", 0),
    (32, "[try [own | . + 1] catch \"c\"]", "[\"c\"]\n", 0),
    (32, "try (own | . + 1) catch \"c\"", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n\"c\"\n", 0),
    (32, "own | . + 1", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n", 5),
    (32, "[own | . + 1]", "", 5),
    (32, "own as $x | $x * 2", "2\n2\n4\n6\n8\n10\n12\n14\n16\n18\n20\n22\n24\n26\n28\n30\n32\n34\n36\n38\n40\n42\n44\n46\n48\n50\n52\n54\n56\n58\n60\n62\n", 5),
    (32, "own + 0", "1\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n", 5),
    (33, "[try (own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,\"c\"]\n", 0),
    (33, "[(own | . + 1)?]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33]\n", 0),
    (33, "[limit(5; own | . + 1)]", "[2,2,3,4,5]\n", 0),
    (33, "[try limit(33; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33]\n", 0),
    (33, "[try limit(32; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]\n", 0),
    (33, "first(own | . + 1)", "2\n", 0),
    (33, "[label $l | try (own | if . == 31 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n", 0),
    (33, "[label $l | try (own | if . == 32 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n", 0),
    (33, "[try (own as $x | $x * 2) catch \"c\"]", "[2,2,4,6,8,10,12,14,16,18,20,22,24,26,28,30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,62,64,\"c\"]\n", 0),
    (33, "[try (own + 0) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,\"c\"]\n", 0),
    (33, "[try ({a: own} | .a) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,\"c\"]\n", 0),
    (33, "[try (own | if . == 32 then error(\"mid\") else . end) catch \"c:\\(.)\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c:mid\"]\n", 0),
    (33, "[try [own | . + 1] catch \"c\"]", "[\"c\"]\n", 0),
    (33, "try (own | . + 1) catch \"c\"", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n33\n\"c\"\n", 0),
    (33, "own | . + 1", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n33\n", 5),
    (33, "[own | . + 1]", "", 5),
    (33, "own as $x | $x * 2", "2\n2\n4\n6\n8\n10\n12\n14\n16\n18\n20\n22\n24\n26\n28\n30\n32\n34\n36\n38\n40\n42\n44\n46\n48\n50\n52\n54\n56\n58\n60\n62\n64\n", 5),
    (33, "own + 0", "1\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n", 5),
    (100, "[try (own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,\"c\"]\n", 0),
    (100, "[(own | . + 1)?]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100]\n", 0),
    (100, "[limit(5; own | . + 1)]", "[2,2,3,4,5]\n", 0),
    (100, "[try limit(33; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33]\n", 0),
    (100, "[try limit(32; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]\n", 0),
    (100, "first(own | . + 1)", "2\n", 0),
    (100, "[label $l | try (own | if . == 31 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n", 0),
    (100, "[label $l | try (own | if . == 32 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n", 0),
    (100, "[try (own as $x | $x * 2) catch \"c\"]", "[2,2,4,6,8,10,12,14,16,18,20,22,24,26,28,30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,62,64,66,68,70,72,74,76,78,80,82,84,86,88,90,92,94,96,98,100,102,104,106,108,110,112,114,116,118,120,122,124,126,128,130,132,134,136,138,140,142,144,146,148,150,152,154,156,158,160,162,164,166,168,170,172,174,176,178,180,182,184,186,188,190,192,194,196,198,\"c\"]\n", 0),
    (100, "[try (own + 0) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,\"c\"]\n", 0),
    (100, "[try ({a: own} | .a) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,\"c\"]\n", 0),
    (100, "[try (own | if . == 32 then error(\"mid\") else . end) catch \"c:\\(.)\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c:mid\"]\n", 0),
    (100, "[try [own | . + 1] catch \"c\"]", "[\"c\"]\n", 0),
    (100, "try (own | . + 1) catch \"c\"", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n33\n34\n35\n36\n37\n38\n39\n40\n41\n42\n43\n44\n45\n46\n47\n48\n49\n50\n51\n52\n53\n54\n55\n56\n57\n58\n59\n60\n61\n62\n63\n64\n65\n66\n67\n68\n69\n70\n71\n72\n73\n74\n75\n76\n77\n78\n79\n80\n81\n82\n83\n84\n85\n86\n87\n88\n89\n90\n91\n92\n93\n94\n95\n96\n97\n98\n99\n100\n\"c\"\n", 0),
    (100, "own | . + 1", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n33\n34\n35\n36\n37\n38\n39\n40\n41\n42\n43\n44\n45\n46\n47\n48\n49\n50\n51\n52\n53\n54\n55\n56\n57\n58\n59\n60\n61\n62\n63\n64\n65\n66\n67\n68\n69\n70\n71\n72\n73\n74\n75\n76\n77\n78\n79\n80\n81\n82\n83\n84\n85\n86\n87\n88\n89\n90\n91\n92\n93\n94\n95\n96\n97\n98\n99\n100\n", 5),
    (100, "[own | . + 1]", "", 5),
    (100, "own as $x | $x * 2", "2\n2\n4\n6\n8\n10\n12\n14\n16\n18\n20\n22\n24\n26\n28\n30\n32\n34\n36\n38\n40\n42\n44\n46\n48\n50\n52\n54\n56\n58\n60\n62\n64\n66\n68\n70\n72\n74\n76\n78\n80\n82\n84\n86\n88\n90\n92\n94\n96\n98\n100\n102\n104\n106\n108\n110\n112\n114\n116\n118\n120\n122\n124\n126\n128\n130\n132\n134\n136\n138\n140\n142\n144\n146\n148\n150\n152\n154\n156\n158\n160\n162\n164\n166\n168\n170\n172\n174\n176\n178\n180\n182\n184\n186\n188\n190\n192\n194\n196\n198\n", 5),
    (100, "own + 0", "1\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n33\n34\n35\n36\n37\n38\n39\n40\n41\n42\n43\n44\n45\n46\n47\n48\n49\n50\n51\n52\n53\n54\n55\n56\n57\n58\n59\n60\n61\n62\n63\n64\n65\n66\n67\n68\n69\n70\n71\n72\n73\n74\n75\n76\n77\n78\n79\n80\n81\n82\n83\n84\n85\n86\n87\n88\n89\n90\n91\n92\n93\n94\n95\n96\n97\n98\n99\n", 5),
];

/// Outputs and the error past the settle cap read as jq reads them: the order of the outputs, the
/// error, and where a `limit`, `first`, `break` or `try` stops them, at 31 outputs (inside the
/// cap), 32 (at it), 33 (one past) and 100.
#[test]
fn a_call_that_yields_past_the_cap_and_then_raises_reads_as_jq_does_8331() -> Result<()> {
    for &(m, form, want, code) in ROWS {
        let program = format!("{} {form}", own(m));
        let (out, err, status) = run_jq_shipped(&["-nc", &program], None)?;
        assert_eq!(
            (out.as_str(), status),
            (want, code),
            "{m} outputs: {form}: {err}"
        );
        if code == 5 {
            assert!(
                err.contains("jq: error (at <unknown>): end"),
                "{m}: {form}: {err}"
            );
        }
    }
    Ok(())
}
