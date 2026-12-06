//! #8432: a slice of a slice of a document array kept every tail alive. On the generic route a
//! slice of a document array was a copy of its range, so in a loop of `.[$i:] as $t | $t[:2]` each
//! step's tail was an array of its own, and the window `[:2]` made on it kept all of it: 2.5 GB
//! at 10,000 elements read from standard input, where jq 1.7.1 peaks at 4 MB. The paren spelling
//! `(.[$i:])[:2]` and a computed inner bound `.[$i:][:$k]` did the same; the fused `.[$i:][:2]`
//! head never built the tail.
//!
//! A slice of a document array is now a window on the array read whole, kept for the document
//! (`document_array_window`), as jq's slice is a window on its array's storage. Expected answers
//! were captured from `/usr/bin/jq` (1.7.1, macOS arm64); every row runs through `i8310::check`
//! (the call machine, the document read through its index, the plain route and the shipped
//! evaluators).

use anyhow::Result;

use super::i8310::check;

/// A hundred integers, wide enough (64 elements or more) for a slice to read its array whole.
const W: &str = "[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100]";

/// [`W`] with an array second, so an element read through two slices can be a container.
const WN: &str = "[0,[1],2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99]";

/// What a window on the array read whole answers, and what jq answers: the same slice taken twice
/// is one value (`path($x)` is `[]`), a rebuilt array is not, a slice of a slice keeps its
/// offsets, a write to a slice leaves the document's other slices alone, and the loops answer as
/// before.
#[test]
fn a_slice_of_a_document_array_answers_as_a_window_8432() -> Result<()> {
    check(&[
        (".[0:2] as $x | .[0:2] | path($x)", W, "[]\n", "", 0),
        (".[1:] as $x | .[1:] | path($x)", W, "[]\n", "", 0),
        (
            ".[1:] as $t | $t[:2] as $y | $t[:2] | path($y)",
            W,
            "[]\n",
            "",
            0,
        ),
        (
            "(.[1:])[:2] as $y | (.[1:])[:2] | path($y)",
            W,
            "[]\n",
            "",
            0,
        ),
        (
            "[.[1:], .[1:]] | .[0] as $x | .[1] | path($x)",
            W,
            "[]\n",
            "",
            0,
        ),
        (".[-60:] as $t | .[40:] | path($t)", W, "[]\n", "", 0),
        (
            ".[1:] as $t | .[5:7] as $x | .[5:7] | path($x)",
            W,
            "[]\n",
            "",
            0,
        ),
        (".[1:][0] as $x | .[1:2][0] | path($x)", WN, "[]\n", "", 0),
        (
            "try (.[0:2] as $x | [1,2] | path($x)) catch .",
            W,
            "\"Invalid path expression with result [1,2]\"\n",
            "",
            0,
        ),
        (".[1:] | first, last, length", W, "2\n100\n99\n", "", 0),
        ("[limit(2; .[1:][])]", W, "[2,3]\n", "", 0),
        (".[1:] | length, .[0]", W, "99\n2\n", "", 0),
        ("[.[1:][]] | length", W, "99\n", "", 0),
        (".[1:] as $t | .[0] = 99 | .[1:] == $t", W, "true\n", "", 0),
        (
            ".[-2:], .[98:], .[:2]",
            W,
            "[99,100]\n[99,100]\n[1,2]\n",
            "",
            0,
        ),
        (
            "[range(0;length) as $i | (.[$i:])[:2] | add] | .[0], .[98], .[99]",
            W,
            "3\n199\n100\n",
            "",
            0,
        ),
        (
            "[range(0;length) as $i | .[$i:] as $t | $t[:2]] | .[97:]",
            W,
            "[[98,99],[99,100],[100]]\n",
            "",
            0,
        ),
        (
            "[range(0;length) as $i | 2 as $k | .[$i:][:$k]] | .[0], .[99]",
            W,
            "[1,2]\n[100]\n",
            "",
            0,
        ),
    ])
}

/// The loops keep one array and two elements a step, on every route, from standard input and from
/// `-n`: at 10,000 elements each peaked at 2.5 GB from standard input before, where jq peaks at
/// 4 MB, and at 4,000 at 294 MB from `-n` before #8423. The bound is far above what they hold now
/// (about 8 MB in a release build and 19 MB in a debug build on an Apple M5 Max) and far below
/// what one kept tail per step costs. `-n` runs the shorter array because a debug build checks
/// each bridged slice's range against a fresh copy (#8413), which is quadratic over a loop of
/// tails: 45-60 s a program at 10,000.
#[test]
#[cfg(unix)]
fn a_loop_of_slices_of_tails_keeps_no_tail_alive_8432() -> Result<()> {
    const BOUND: u64 = 100 << 20;
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("in.json");
    let elements: Vec<String> = (0..10_000).map(|i| i.to_string()).collect();
    std::fs::write(&input, format!("[{}]", elements.join(",")))?;
    for body in [
        "(.[$i:])[:2]",
        ".[$i:] as $t | $t[:2]",
        "2 as $k | .[$i:][:$k]",
        ".[$i:][:2]",
    ] {
        for prefix in [
            "",
            "def d: if false then d else . end; ",
            "([1] | .[null:2] = []) as $qq | ",
        ] {
            let stdin = format!("{prefix}[range(0;length) as $i | {body}] | length");
            let null = format!("{prefix}[range(4000)] | [range(0;length) as $i | {body}] | length");
            for (program, run) in [
                (
                    &stdin,
                    super::i8381::run_peak_on(&stdin, Some(&input), 8 << 30)?,
                ),
                (&null, super::i8381::run_peak(&null, 8 << 30)?),
            ] {
                let (stderr, code, peak) = run;
                assert_eq!((stderr.as_str(), code), ("", 0), "{program}");
                assert!(peak < BOUND, "{program} peaked at {} MiB", peak >> 20);
            }
        }
    }
    Ok(())
}
