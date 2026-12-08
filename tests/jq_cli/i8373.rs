//! #8373: two (or more) arrays read in alternation past the positional index budget previously
//! retired the older sampled (or >cap/2 exact) index to `Kind::Refused`, so every later read of
//! it walked from the start. The memo now coarsens active indexes/prefixes to share the budget,
//! retiring only at the slot limit or when every active entry is already down to one id.
//!
//! `SUCCINCTLY_DEBUG_ARRAY_INDEX_CAP` lowers the cap so 1,000-element arrays hit both
//! exact-to-sampled coarsening (cap 1200), sampled-to-coarser coarsening across 2/3/4 arrays
//! (cap 40), and tiny-cap fallback retirement (cap 2 and 1). Every expected answer was captured
//! from `/usr/bin/jq` 1.7.1 (macOS arm64) with `-c` over the same input. Step-count bounds are
//! pinned by unit tests in `src/jq/array_index.rs`.

use anyhow::Result;

use crate::{run_jq_full, spawn_jq_with_env};

/// A recursive `def` the program never calls: its presence hands the program to the call machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

const CAP_ENV: &str = "SUCCINCTLY_DEBUG_ARRAY_INDEX_CAP";

/// `(program, stdout)` over `{"a":[0..999],"b":[0,-1,..,-999],"c":[0,2,..,1998],"d":[999,..,0]}`.
const ROWS: &[(&str, &str)] = &[
    (
        "[range(0;1000) as $i | .a[$i] + .b[$i]] | (length, .[0], .[-1], add)",
        "1000\n0\n0\n0\n",
    ),
    (
        "[range(999;-1;-1) as $i | .a[$i] - .b[$i]] | (length, .[0], .[-1], add)",
        "1000\n1998\n0\n999000\n",
    ),
    (
        "[range(0;1000;7) as $i | .a[$i] + .b[-1 - $i]] | (length, .[0], .[-1], add)",
        "143\n-999\n989\n-715\n",
    ),
    (
        "[range(0;20) as $i | .a[$i * 50], .b[-1 - $i * 50], .a[1000 + $i], .b[-1001 - $i]]",
        "[0,-999,null,null,50,-949,null,null,100,-899,null,null,150,-849,null,null,\
         200,-799,null,null,250,-749,null,null,300,-699,null,null,350,-649,null,null,\
         400,-599,null,null,450,-549,null,null,500,-499,null,null,550,-449,null,null,\
         600,-399,null,null,650,-349,null,null,700,-299,null,null,750,-249,null,null,\
         800,-199,null,null,850,-149,null,null,900,-99,null,null,950,-49,null,null]\n",
    ),
    (
        "[range(0;1000) as $i | .a[$i] + .b[$i] + .c[$i]] | (length, .[0], .[-1], add)",
        "1000\n0\n1998\n999000\n",
    ),
    (
        "[range(0;1000) as $i | .a[$i] + .b[$i] + .c[$i] + .d[$i]] | (length, .[0], .[-1], add)",
        "1000\n999\n1998\n1498500\n",
    ),
    (
        "[range(0;1000;100) as $i | .a[$i:$i+2] + .b[$i:$i+2]] | add",
        "[0,1,0,-1,100,101,-100,-101,200,201,-200,-201,300,301,-300,-301,400,401,-400,-401,\
         500,501,-500,-501,600,601,-600,-601,700,701,-700,-701,800,801,-800,-801,\
         900,901,-900,-901]\n",
    ),
    (
        "[range(0;1000) as $i | path(.a[$i], .b[$i])] | (length, .[0], .[1], .[-2], .[-1])",
        "2000\n[\"a\",0]\n[\"b\",0]\n[\"a\",999]\n[\"b\",999]\n",
    ),
    (
        "[range(999;-1;-1) as $i | path(.a[$i], .b[$i])] | (length, .[0], .[1], .[-2], .[-1])",
        "2000\n[\"a\",999]\n[\"b\",999]\n[\"a\",0]\n[\"b\",0]\n",
    ),
];

/// Every row across caps that exercise exact-to-sampled coarsening (`1200`),
/// multi-array sampled coarsening (`40`), tiny-cap retirement (`2`, `1`), and
/// the default cap, on both the shipped route and the call machine.
#[test]
fn interleaved_reads_across_coarsened_arrays_agree_with_jq_8373() -> Result<()> {
    let a = (0..1000)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let b = (0..1000)
        .map(|i| (-i).to_string())
        .collect::<Vec<_>>()
        .join(",");
    let c = (0..1000)
        .map(|i| (2 * i).to_string())
        .collect::<Vec<_>>()
        .join(",");
    let d = (0..1000)
        .map(|i| (999 - i).to_string())
        .collect::<Vec<_>>()
        .join(",");
    let input = format!("{{\"a\":[{a}],\"b\":[{b}],\"c\":[{c}],\"d\":[{d}]}}");

    for (program, want) in ROWS {
        for def in ["", DEF] {
            let program = format!("{def}{program}");
            for cap in [Some("1200"), Some("40"), Some("2"), Some("1"), None] {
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
