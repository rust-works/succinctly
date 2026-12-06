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

/// Two arrays of one document, `{"a":[1..100],"b":[101..200]}`.
const O: &str = r#"{"a":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100],"b":[101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127,128,129,130,131,132,133,134,135,136,137,138,139,140,141,142,143,144,145,146,147,148,149,150,151,152,153,154,155,156,157,158,159,160,161,162,163,164,165,166,167,168,169,170,171,172,173,174,175,176,177,178,179,180,181,182,183,184,185,186,187,188,189,190,191,192,193,194,195,196,197,198,199,200]}"#;

/// Two arrays of one shape and other values, one per input.
const ND: &str = "[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100]\n[101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127,128,129,130,131,132,133,134,135,136,137,138,139,140,141,142,143,144,145,146,147,148,149,150,151,152,153,154,155,156,157,158,159,160,161,162,163,164,165,166,167,168,169,170,171,172,173,174,175,176,177,178,179,180,181,182,183,184,185,186,187,188,189,190,191,192,193,194,195,196,197,198,199,200]";

/// The answers around the array a document keeps read whole (#8432 review), captured from
/// `/usr/bin/jq` 1.7.1: slices of two arrays in turn, which replace each other in the one slot,
/// with `path($x)` telling a window on the same storage (`"same"`) from a copy; one shape over
/// two inputs, where a stale array would answer for the second; narrow `.[$i:$i+2]` slices
/// served from a filled array; the short tails and explicit ends that fill it by the count of
/// what their slices copied; and jq's copy of a slice at offset 65,536 or more (on storage, so
/// `.[1:][65535:]` is copied and `.[1:][65534:]` is not) through an array read whole from
/// standard input.
#[test]
fn slices_of_an_array_read_whole_answer_as_jq_does_8432() -> Result<()> {
    let big = format!(
        "[{}]",
        (0..70_003)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    check(&[
        (r#".a[1:] as $x | .b[1:] as $y | .a[1:] | try (path($x) | "same") catch "copied""#, O, "\"same\"\n", "", 0),
        (r#".a[1:] as $x | .b[1:] as $y | .b[1:] | try (path($y) | "same") catch "copied""#, O, "\"same\"\n", "", 0),
        ("[.a[1:], .b[1:], .a[1:], .b[-3:]] | map(length), .[3]", O, "[99,99,99,3]\n[198,199,200]\n", "", 0),
        ("[range(0;3) as $i | .a[$i:][0], .b[$i:][0]]", O, "[1,101,2,102,3,103]\n", "", 0),
        ("[range(0;100) as $i | .a[$i:] as $t | .b[$i:] as $u | $t[0] + $u[0]] | .[0], .[99], length", O, "102\n300\n100\n", "", 0),
        (".[1:] | .[0], .[-1], length", ND, "2\n100\n99\n102\n200\n99\n", "", 0),
        (r#".[1:] as $x | .[1:] | try (path($x) | "same") catch "copied""#, ND, "\"same\"\n\"same\"\n", "", 0),
        ("[range(0;length) as $i | .[$i:] as $t | $t[:2]] | .[0], .[99]", ND, "[1,2]\n[100]\n[101,102]\n[200]\n", "", 0),
        (".[1:] as $t | [range(0;3) as $i | .[$i:$i+2]]", W, "[[1,2],[2,3],[3,4]]\n", "", 0),
        ("[range(0;length) as $i | .[$i:$i+2]] | .[0], .[50], .[99]", W, "[1,2]\n[51,52]\n[100]\n", "", 0),
        (r#"[range(0;length) as $i | .[$i:$i+2]] as $n | .[60:62] as $x | .[60:62] | try (path($x) | "same") catch "copied""#, W, "\"same\"\n", "", 0),
        ("[range(length-1;-1;-1) as $i | .[$i:] as $t | $t[:2]] | .[0], .[99]", W, "[100]\n[1,2]\n", "", 0),
        ("[range(0;length) as $i | .[-($i+1):] as $t | $t[:2]] | .[0], .[99]", W, "[100]\n[1,2]\n", "", 0),
        ("[range(0;length) as $i | .[$i:length] as $t | $t[:2]] | .[0], .[99]", W, "[1,2]\n[100]\n", "", 0),
        (".[1:] | length", &big, "70002\n", "", 0),
        (r#".[1:] as $w | .[60000:] as $x | .[60000:] | try (path($x) | "same") catch "copied""#, &big, "\"same\"\n", "", 0),
        (r#".[1:] as $w | .[66000:] as $x | .[66000:] | try (path($x) | "same") catch "copied""#, &big, "\"copied\"\n", "", 0),
        (r#".[1:] as $w | .[1:][65535:] as $x | .[1:][65535:] | try (path($x) | "same") catch "copied""#, &big, "\"copied\"\n", "", 0),
        (r#".[1:] as $w | .[1:][65534:] as $x | .[1:][65534:] | try (path($x) | "same") catch "copied""#, &big, "\"same\"\n", "", 0),
        (r#".[1:] as $w | .[1:][65536:] as $x | .[1:][65536:] | try (path($x) | "same") catch "copied""#, &big, "\"copied\"\n", "", 0),
        (".[1:] as $w | .[66000:][0], (.[60000:][6000:] | .[0], length), .[-1]", &big, "66000\n66000\n4003\n70002\n", "", 0),
    ])
}

/// The path-mode prefix: a computed `null` bound makes the write's target dynamic, which the
/// call machine runs in path mode. A literal `null` bound is static since #8427, so it no longer
/// reaches that mode (`.[(null|.):2]`, as i8413 spells it).
const PATH_MODE: &str = "([1] | .[(null|.):2] = []) as $qq | ";

/// The loops keep one array and two elements a step, on every route, from standard input and from
/// `-n`: at 10,000 elements each peaked at 2.5 GB from standard input before, where jq peaks at
/// 4 MB, and at 4,000 at 294 MB from `-n` before #8423. The bound is far above what they hold now
/// (about 8 MB in a release build and 19 MB in a debug build on an Apple M5 Max) and far below
/// what one kept tail per step costs. `-n` runs the shorter array because a debug build checks
/// each bridged slice's range against a fresh copy (#8413), which is quadratic over a loop of
/// tails: 45-60 s a program at 10,000.
///
/// From standard input three more loops are measured, which kept every tail until the #8432
/// review: a tail spelled with an explicit end, `.[$i:length]` (2.5 GB), and tails short at
/// first, from the end or by a negative bound (650 MB each); they are read whole once the
/// elements their slices copied reach the array's length.
#[test]
#[cfg(unix)]
fn a_loop_of_slices_of_tails_keeps_no_tail_alive_8432() -> Result<()> {
    const BOUND: u64 = 100 << 20;
    const FORWARD: &str = "range(0;length)";
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("in.json");
    let elements: Vec<String> = (0..10_000).map(|i| i.to_string()).collect();
    std::fs::write(&input, format!("[{}]", elements.join(",")))?;
    let within_bound = |program: &str, run: (String, i32, u64)| {
        let (stderr, code, peak) = run;
        assert_eq!((stderr.as_str(), code), ("", 0), "{program}");
        assert!(peak < BOUND, "{program} peaked at {} MiB", peak >> 20);
    };
    for (indices, body, null_too) in [
        (FORWARD, "(.[$i:])[:2]", true),
        (FORWARD, ".[$i:] as $t | $t[:2]", true),
        (FORWARD, "2 as $k | .[$i:][:$k]", true),
        (FORWARD, ".[$i:][:2]", true),
        (FORWARD, ".[$i:length] as $t | $t[:2]", false),
        ("range(length-1;-1;-1)", ".[$i:] as $t | $t[:2]", false),
        (FORWARD, ".[-($i+1):] as $t | $t[:2]", false),
    ] {
        for prefix in ["", "def d: if false then d else . end; ", PATH_MODE] {
            let stdin = format!("{prefix}[{indices} as $i | {body}] | length");
            within_bound(
                &stdin,
                super::i8381::run_peak_on(&stdin, Some(&input), 8 << 30)?,
            );
            if null_too {
                let null = format!("{prefix}[range(4000)] | [{indices} as $i | {body}] | length");
                within_bound(&null, super::i8381::run_peak(&null, 8 << 30)?);
            }
        }
    }
    Ok(())
}

/// One pass over an array in disjoint pieces never reads it whole (the #8432 review's second
/// round): the tally of elements slices copied counts the slices *before* this one, so the last
/// piece of a single pass, which brings it to the array's length, stays a copy of its range.
/// Counting the piece itself filled the cache on that last piece and held the whole array read for
/// nothing: 400,000 objects of eight fields each peaked at 571 MB in a release build where they
/// peaked at 83 MB before, and took 1.75x as long. Each program here is pinned against a control
/// that reads the same document and never reaches the length (`.[$i:$i+999]`), with a margin far
/// below what the array read whole costs (48 MiB at 40,000 such objects in a debug build).
#[test]
#[cfg(unix)]
fn one_pass_of_disjoint_slices_reads_no_array_whole_8432() -> Result<()> {
    const MARGIN: u64 = 24 << 20;
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("objs.json");
    let objects: Vec<String> = (0..40_000)
        .map(|i| {
            format!(
                r#"{{"id":{i},"name":"user{i}","email":"user{i}@example.com","tags":["a","b","c"],"score":{i}.5,"active":true,"addr":{{"city":"city{c}","zip":"{z}"}}}}"#,
                c = i % 100,
                z = 10_000 + i % 9_000
            )
        })
        .collect();
    std::fs::write(&input, format!("[{}]", objects.join(",")))?;
    let peak = |program: &str| -> Result<u64> {
        let (stderr, code, peak) = super::i8381::run_peak_on(program, Some(&input), 8 << 30)?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{program}");
        Ok(peak)
    };
    let control = peak("[range(0;length;1000) as $i | .[$i:$i+999] | map(.id) | add] | add")?;
    for program in [
        "[range(0;length;1000) as $i | .[$i:$i+1000] | map(.id) | add] | add",
        "[range(0;length) as $i | .[$i:$i+1] | .[0].id] | add",
    ] {
        let held = peak(program)?;
        assert!(
            held < control + MARGIN,
            "{program} peaked at {} MiB, the control at {} MiB",
            held >> 20,
            control >> 20
        );
    }
    Ok(())
}
