//! #8568: `json_fast` builds arrays at their exact block capacity (stack fast paths for 1- and
//! 2-element arrays, reusable scratch stack sliced with `from_vec_tail` for 3+ elements, direct
//! external takeover only for large outermost arrays).
//!
//! Every expected jq answer was captured from `/usr/bin/jq` (1.7.1-apple, macOS arm64).

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_full, run_jq_shipped};

#[test]
fn json_fast_arrays_preserve_jq_parity_across_sizes_and_loaders_8568() -> Result<()> {
    // Cases supported by both `run_jq_full` and `run_jq_shipped` (`-c` / `-n` flags).
    let parity_cases: &[(&[&str], &str, &str, &str, i32)] = &[
        (
            &["-c", "fromjson"],
            "\"[]\"\n\"[1]\"\n\"[1,2]\"\n\"[1,2,3]\"\n\"[1,2,3,4,5]\"\n\"[[],[1],[1,2],[1,2,3],[1,2,3,4,5]]\"\n",
            "[]\n[1]\n[1,2]\n[1,2,3]\n[1,2,3,4,5]\n[[],[1],[1,2],[1,2,3],[1,2,3,4,5]]\n",
            "",
            0,
        ),
        (
            &["-c", "sort"],
            "[[2,3],[1,2],[1],[],[1,2,3]]\n",
            "[[],[1],[1,2],[1,2,3],[2,3]]\n",
            "",
            0,
        ),
        (
            &["-c", "tojson"],
            "[[],[1],[1,2],[1,2,3],[1,2,3,4,5]]\n",
            "\"[[],[1],[1,2],[1,2,3],[1,2,3,4,5]]\"\n",
            "",
            0,
        ),
        (
            &["-c", "group_by(.[0])"],
            "[[2,1],[1,3],[2,0],[1,2]]\n",
            "[[[1,3],[1,2]],[[2,1],[2,0]]]\n",
            "",
            0,
        ),
        // Non-plain / malformed JSON arrays still fall back to the general route.
        (
            &["-c", "fromjson"],
            "\"[1,NaN,3]\"",
            "[1,null,3]\n",
            "",
            0,
        ),
        (
            &["-c", "fromjson"],
            "\"[1,2,3,]\"",
            "",
            "jq: error (at <stdin>:0): Expected another array element at line 1, column 8 (while parsing '[1,2,3,]')\n",
            5,
        ),
        (
            &["-c", "fromjson"],
            "\"[1,2\"",
            "",
            "jq: error (at <stdin>:0): Unfinished JSON term at EOF at line 1, column 4 (while parsing '[1,2')\n",
            5,
        ),
    ];

    for &(args, input, stdout, stderr, exit) in parity_cases {
        let want = (stdout.to_string(), stderr.to_string(), exit);
        assert_eq!(
            run_jq_full(args, Some(input))?,
            want,
            "run_jq_full: {args:?} on {input:?}"
        );
        assert_eq!(
            run_jq_shipped(args, Some(input))?,
            want,
            "run_jq_shipped: {args:?} on {input:?}"
        );
    }

    // Raw-input `-R fromjson` and lazy `[inputs]` across 0, 1, 2, 3, 5, and nested arrays.
    assert_eq!(
        run_jq_full(
            &["-c", "-R", "fromjson"],
            Some("[]\n[1]\n[1,2]\n[1,2,3]\n[1,2,3,4,5]\n[[],[1],[1,2],[1,2,3],[1,2,3,4,5]]\n"),
        )?,
        (
            "[]\n[1]\n[1,2]\n[1,2,3]\n[1,2,3,4,5]\n[[],[1],[1,2],[1,2,3],[1,2,3,4,5]]\n"
                .to_string(),
            String::new(),
            0,
        )
    );
    assert_eq!(
        run_jq_full(
            &["-c", "-n", "[inputs]"],
            Some("[]\n[1]\n[1,2]\n[1,2,3]\n[1,2,3,4,5]\n"),
        )?,
        (
            "[[],[1],[1,2],[1,2,3],[1,2,3,4,5]]\n".to_string(),
            String::new(),
            0,
        )
    );

    // 300-element matrix rows via `fromjson` and `sort`.
    let row300 = format!(
        "[{}]",
        (0..300)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    let mat = format!("[{row300},{row300},{row300}]");
    let want_mat = ("[3,300,299]\n".to_string(), String::new(), 0);
    assert_eq!(
        run_jq_full(
            &[
                "-c",
                "-Rs",
                "fromjson | [length, (.[0] | length), .[2][299]]"
            ],
            Some(&mat),
        )?,
        want_mat
    );
    assert_eq!(
        run_jq_shipped(
            &["-c", "sort | [length, (.[0] | length), .[2][299]]"],
            Some(&mat),
        )?,
        want_mat
    );

    // Large flat array (>= 16 KiB) via `fromjson` and `tojson`.
    let big600 = format!(
        "[{}]",
        (0..600)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    let want_big = ("[600,0,599]\n".to_string(), String::new(), 0);
    assert_eq!(
        run_jq_full(
            &["-c", "-Rs", "fromjson | [length, .[0], .[-1]]"],
            Some(&big600),
        )?,
        want_big
    );
    assert_eq!(
        run_jq_shipped(
            &["-c", "tojson | fromjson | [length, .[0], .[-1]]"],
            Some(&big600),
        )?,
        want_big
    );

    // `--slurpfile` exercises `parse_plain_stream` across small exact-inline and large external arrays.
    let mut file = NamedTempFile::new()?;
    std::io::Write::write_all(
        &mut file,
        format!("[]\n[1]\n[1,2]\n[1,2,3]\n{row300}\n{big600}\n").as_bytes(),
    )?;
    let path = file.path().to_str().unwrap();
    let want_slurp = ("[0,1,2,3,300,600]\n".to_string(), String::new(), 0);
    assert_eq!(
        run_jq_full(
            &["-c", "-n", "--slurpfile", "x", path, "[$x[] | length]"],
            None,
        )?,
        want_slurp
    );

    Ok(())
}
