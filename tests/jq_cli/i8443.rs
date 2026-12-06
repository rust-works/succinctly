//! #8443: a loop that held slices of several document arrays in turn kept every tail. Since
//! #8432 a slice of a document array is a window on the array read whole, and the document kept
//! one such array: a loop over two arrays read each whole again at every step, and the windows
//! kept every copy (549 MB over two arrays of 3,000 integers, where jq 1.7.1 peaks at 3 MB).
//!
//! The document now keeps the arrays that prove to be read again -- a slice served from one, or
//! one read whole again after being let go -- within 16 arrays and a budget of elements, and lets
//! an array read whole once go when the next one is read. Expected answers were captured from
//! `/usr/bin/jq` (1.7.1, macOS arm64); every row runs through `i8310::check`.

use anyhow::Result;

use super::i8310::check;

/// Three arrays of a hundred integers, each wide enough (64 elements or more) for a slice to read
/// it whole.
const ABC: &str = r#"{"a":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100],"b":[101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127,128,129,130,131,132,133,134,135,136,137,138,139,140,141,142,143,144,145,146,147,148,149,150,151,152,153,154,155,156,157,158,159,160,161,162,163,164,165,166,167,168,169,170,171,172,173,174,175,176,177,178,179,180,181,182,183,184,185,186,187,188,189,190,191,192,193,194,195,196,197,198,199,200],"c":[201,202,203,204,205,206,207,208,209,210,211,212,213,214,215,216,217,218,219,220,221,222,223,224,225,226,227,228,229,230,231,232,233,234,235,236,237,238,239,240,241,242,243,244,245,246,247,248,249,250,251,252,253,254,255,256,257,258,259,260,261,262,263,264,265,266,267,268,269,270,271,272,273,274,275,276,277,278,279,280,281,282,283,284,285,286,287,288,289,290,291,292,293,294,295,296,297,298,299,300]}"#;

/// Slices of arrays held at once answer as jq's windows do: a slice taken again is the same value
/// (`path($x)` is `[]`), another slice keeps its own offsets, and a write leaves the held arrays
/// alone.
#[test]
fn slices_of_several_arrays_held_at_once_answer_as_jq_does_8443() -> Result<()> {
    check(&[
        // Slices of two arrays taken in turn, then one of them again: one value, as in jq.
        (".a[1:] as $x | .b[1:] as $y | .a[1:] | try (path($x)|\"same\") catch \"diff\"", ABC, "\"same\"\n", "", 0),
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | .a[1:] as $x | .a[1:] | try (path($x)|\"same\") catch \"diff\"", ABC, "\"same\"\n", "", 0),
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | .b[1:] as $x | .b[1:] | try (path($x)|\"same\") catch \"diff\"", ABC, "\"same\"\n", "", 0),
        (".a[1:] as $x | (.b[1:] | length) as $m | (.c[1:] | length) as $n | .a[1:] | try (path($x)|\"same\") catch \"diff\"", ABC, "\"same\"\n", "", 0),
        // Other slices of an array held with another: windows with their own offsets.
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | .a[2:] as $x | .a[2:] | try (path($x)|\"same\") catch \"diff\"", ABC, "\"same\"\n", "", 0),
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | .a[1:3] as $x | .a[1:3] | try (path($x)|\"same\") catch \"diff\"", ABC, "\"same\"\n", "", 0),
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | .a[-2:] as $x | .a[-2:] | try (path($x)|\"same\") catch \"diff\"", ABC, "\"same\"\n", "", 0),
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | .a[2:] as $x | .a[1:][1:] | try (path($x)|\"same\") catch \"diff\"", ABC, "\"same\"\n", "", 0),
        // A write to a slice, and to the document, with both arrays held.
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | .a[1:] as $x | (.a[1:] | .[0] = 9) | try (path($x)|\"same\") catch \"diff\"", ABC, "\"diff\"\n", "", 0),
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | (.a[1:] | .[0] = 9) as $m | .a[1:] | .[0:3]", ABC, "[2,3,4]\n", "", 0),
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | .a |= map(.+1) | .a[1:3], .b[1:3]", ABC, "[3,4]\n[102,103]\n", "", 0),
        (".a[1:] as $q | .b[1:] as $y | .a[1:] as $z | .b[1:] as $w | .a = [] | .a[1:], .b[98:]", ABC, "[]\n[199,200]\n", "", 0),
        // The loops of the issue, over three arrays.
        ("[range(0;100) as $i | (.a[$i:] as $t | $t[:2]), (.b[$i:] as $u | $u[:2]), (.c[$i:] as $v | $v[:2])] | map(add) | add", ABC, "89997\n", "", 0),
        ("[range(0;100) as $i | .[] | .[-($i+1):] as $t | $t[:2]] | map(add) | add", ABC, "89997\n", "", 0),
        ("[range(0;5) as $i | .a[$i:], .b[$i:], .c[$i:]] | map(length) | add", ABC, "1470\n", "", 0),
    ])
}

/// The issue's loops hold each array once (#8443), from standard input. Each peaked at 549 MB
/// and 1,251 MB before in a release build, against 485 MB and 1,032 MB before #8432 and 3.4 MB
/// and 5.3 MB in jq 1.7.1; the bound is far below one kept tail per step.
#[test]
#[cfg(unix)]
fn a_loop_over_several_arrays_keeps_no_tail_alive_8443() -> Result<()> {
    const BOUND: u64 = 100 << 20;
    let dir = tempfile::tempdir()?;
    let ints = |n: usize| {
        let elements: Vec<String> = (0..n).map(|i| i.to_string()).collect();
        format!("[{}]", elements.join(","))
    };
    let two = dir.path().join("two.json");
    std::fs::write(&two, format!(r#"{{"a":{0},"b":{0}}}"#, ints(3_000)))?;
    let sixteen = dir.path().join("sixteen.json");
    let keys: Vec<String> = (0..16)
        .map(|k| format!(r#""k{k}":{}"#, ints(1_500)))
        .collect();
    std::fs::write(&sixteen, format!("{{{}}}", keys.join(",")))?;
    for (program, input) in [
        (
            "[range(0;3000) as $i | (.a[$i:] as $t | $t[:2]), (.b[$i:] as $u | $u[:2])] | length",
            &two,
        ),
        (
            "[range(0;1500) as $i | .[] | .[-($i+1):] as $t | $t[:2]] | length",
            &sixteen,
        ),
    ] {
        let (stderr, code, peak) = super::i8381::run_peak_on(program, Some(input), 8 << 30)?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{program}");
        assert!(peak < BOUND, "{program} peaked at {} MiB", peak >> 20);
    }
    Ok(())
}

/// A document of many arrays each sliced in turn holds one array read whole at a time, as it did
/// before #8443: an array read whole is let go when the next one is read, however often it was
/// sliced meanwhile.
/// Pinned against a control whose narrow slices read no array whole, with a margin far below the
/// 16 arrays a cache keeping every array read would hold (about 40 MiB in a debug build here).
#[test]
#[cfg(unix)]
fn arrays_sliced_in_turn_are_not_all_held_8443() -> Result<()> {
    const MARGIN: u64 = 16 << 20;
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("arrays.json");
    let object = |i: usize| {
        format!(
            r#"{{"id":{i},"name":"user{i}","email":"user{i}@example.com","tags":["a","b","c"],"score":{i}.5,"active":true,"addr":{{"city":"city{c}","zip":"{z}"}}}}"#,
            c = i % 100,
            z = 10_000 + i % 9_000
        )
    };
    let arrays: Vec<String> = (0..64)
        .map(|_| {
            let objects: Vec<String> = (0..2_000).map(object).collect();
            format!("[{}]", objects.join(","))
        })
        .collect();
    std::fs::write(&input, format!("[{}]", arrays.join(",")))?;
    let peak = |program: &str| -> Result<u64> {
        let (stderr, code, peak) = super::i8381::run_peak_on(program, Some(&input), 8 << 30)?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{program}");
        Ok(peak)
    };
    let control = peak("[.[] | .[1:2] | map(.id) | add] | add")?;
    // Sliced once each; sliced twice each before moving on, which is no loop over several
    // arrays (the #8451 review: pinning every array a slice was served from held all sixteen of
    // a 59 MB document, 223 MB against 104); and a loop over sixteen of them, which keeps them
    // only while they weigh at most twice the largest in document bytes (the elements alone,
    // 2,000 each, were within the budget). In a release build the last two peaked at 73 MB and
    // 71 MB against the control's 31 MB before the review's fix, and at 36 MB and 41 MB after.
    for program in [
        "[.[] | .[1:] | map(.id) | add] | add",
        "[.[] | (.[1:] as $t | $t[:1] | length), (.[2:] as $t | $t[:1] | length)] | add",
        "[range(0;2) as $i | .[range(0;16)] | .[$i:] as $t | $t[:1] | length] | add",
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
