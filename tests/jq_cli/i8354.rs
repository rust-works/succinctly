//! #8354: an array index held the node id of every element up to 2^21 of them
//! (`array_index::MAX_INDEXED_ELEMENTS`) and refused a longer array, so each positional read of
//! one walked it from its start: `[.[length-1-range(0;length)]]` took 13.6 G instructions at
//! 2,000,000 elements and more than 847 G at 2,200,000, on the shipped route and on the call
//! machine alike. Past the cap the index now samples the array (every second element at
//! 2,200,000), and a read walks from the sample before it.
//!
//! `SUCCINCTLY_DEBUG_ARRAY_INDEX_CAP` lowers the cap so a 1,000-element array is sampled (one
//! id in 32 at a cap of 40; at a cap of 1, one id for the whole array), which reaches every
//! sampled read, slice and path-context read with a small input. Every expected answer was
//! captured from `/usr/bin/jq` 1.7.1 (macOS arm64) with `-c` over the same input. The unit tests in
//! `src/jq/array_index.rs` pin that a loop of reads walks the array a bounded number of times.

use anyhow::Result;

use crate::{run_jq_full, spawn_jq_with_env};

/// A recursive `def` the program never calls: its presence hands the program to the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

const CAP_ENV: &str = "SUCCINCTLY_DEBUG_ARRAY_INDEX_CAP";

/// `(program, stdout)` over `[0, 1, ..., 999]`.
const ROWS: &[(&str, &str)] = &[
    (
        "[.[length-1-range(0;length)]] | (length, .[0], .[-1], add)",
        "1000\n999\n0\n499500\n",
    ),
    ("[range(0;length) as $i | .[$i]] == .", "true\n"),
    ("[range(0;length;7) as $i | .[$i]] | add", "71071\n"),
    ("[range(length-1;-1;-13) as $i | .[$i]] | add", "38885\n"),
    (
        ". as $a | reduce range(0;$a|length) as $i (0; . + $a[$i])",
        "499500\n",
    ),
    (
        "[.[-1], .[-2], .[-1000], .[-1001], .[1000], .[1005], .[2.5], .[999.9], .[-0.5], \
         .[-1000.5], .[1e300], .[-1e300], .[nan]]",
        "[999,998,0,null,null,null,2,999,0,0,null,null,null]\n",
    ),
    (
        "nth(500), first, last, nth(999), nth(1000)",
        "500\n0\n999\n999\nnull\n",
    ),
    ("[limit(3; .[997:][])]", "[997,998,999]\n"),
    (
        ".[997:], .[-3:], .[:3], .[500.5:503.2], .[-1002:2], .[998:1500]",
        "[997,998,999]\n[997,998,999]\n[0,1,2]\n[500,501,502,503]\n[0,1]\n[998,999]\n",
    ),
    (
        "[range(0;length;100) as $i | .[$i:$i+2]] | add",
        "[0,1,100,101,200,201,300,301,400,401,500,501,600,601,700,701,800,801,900,901]\n",
    ),
    (
        "[range(0;length) as $i | path(.[$i])] | (.[0], .[-1], length)",
        "[0]\n[999]\n1000\n",
    ),
    (
        "[range(length-1;-1;-1) as $i | path(getpath([$i]))] | (.[0], .[-1], length)",
        "[999]\n[0]\n1000\n",
    ),
    (
        "[range(length+1;-1;-3) as $i | path(.[$i])] | .[0:2]",
        "[[1001],[998]]\n",
    ),
    (
        "reduce range(0;length) as $i (.; .[$i] |= . + 1) | add",
        "500500\n",
    ),
    // A read inside a prefix's partial last block, a read past it, then a re-read of an element
    // the extension recorded into that block: the block's ids were cached short of it, and the
    // re-read indexed past them (a panic; review of #8354). At a cap of 4 the stride is 256, at 40
    // it is 32.
    (
        "path(.[100],.[100],.[100],.[97],.[105],.[103])",
        "[100]\n[100]\n[100]\n[97]\n[105]\n[103]\n",
    ),
    (
        "path(.[500],.[500],.[500],.[499],.[501],.[501],.[502],.[503],.[503])",
        "[500]\n[500]\n[500]\n[499]\n[501]\n[501]\n[502]\n[503]\n[503]\n",
    ),
    (
        "getpath([5]), getpath([-1]), getpath([1000])",
        "5\n999\nnull\n",
    ),
    ("[range(0;length) as $i | .[-1 - $i]] == reverse", "true\n"),
];

/// Every row with the cap lowered (sampled), and as shipped (every element's id), on the shipped
/// route and on the call machine.
#[test]
fn positional_reads_of_a_sampled_array_agree_with_jq_8354() -> Result<()> {
    let input = format!(
        "[{}]",
        (0..1000)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    for (program, want) in ROWS {
        for def in ["", DEF] {
            let program = format!("{def}{program}");
            for cap in [Some("40"), Some("4"), Some("1"), None] {
                let args = ["-c", program.as_str()];
                let (out, err, code) = match cap {
                    Some(cap) => {
                        let (output, code) =
                            spawn_jq_with_env(&args, CAP_ENV, cap, Some(input.as_bytes()))?;
                        (
                            String::from_utf8(output.stdout)?,
                            String::from_utf8(output.stderr)?,
                            code,
                        )
                    }
                    None => run_jq_full(&args, Some(&input))?,
                };
                assert_eq!(
                    (out.as_str(), err.as_str(), code),
                    (*want, "", 0),
                    "{program} (cap {cap:?})"
                );
            }
        }
    }
    Ok(())
}

/// The issue's own program, past the real cap: 2,200,000 numbers reversed by position, on both
/// routes, and the path-context reads of the same array (the prefix, which stopped recording at
/// the cap). Each walked the array once per read before. The last program re-reads an element the
/// prefix recorded into a block it had cached while partial, which panicked (review of #8354).
#[test]
fn positional_reads_past_the_index_cap_agree_with_jq_8354() -> Result<()> {
    let n = 2_200_000;
    let input = format!(
        "[{}]",
        (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
    );
    for program in [
        "[.[length-1-range(0;length)]] | length, .[0], .[-1], .[1100000]",
        "[range(length-1;-1;-1) as $i | path(.[$i])] | length, .[0], .[-1], .[1100000]",
        "path(.[2199998], .[2199998], .[2199998], .[2199998], .[2199999], .[2199999])",
    ] {
        for def in ["", DEF] {
            let program = format!("{def}{program}");
            let (out, err, code) = run_jq_full(&["-c", &program], Some(&input))?;
            let want = if program.contains("2199998") {
                "[2199998]\n[2199998]\n[2199998]\n[2199998]\n[2199999]\n[2199999]\n"
            } else if program.contains("path") {
                "2200000\n[2199999]\n[0]\n[1099999]\n"
            } else {
                "2200000\n2199999\n0\n1099999\n"
            };
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                (want, "", 0),
                "{program}"
            );
        }
    }
    Ok(())
}
