//! #8492: a streamed result never writes `*name` for an anchor it does not hold. yq prints
//! `!!merge <<: *b` and `q: *x` there, which neither tool can read back (`unknown anchor`); rule
//! 4(a) in `docs/compliance/yq/limitations.md`. A `<<` merging such a node is written resolved, as
//! `-o=json` lists it; any other such alias is written as the node it names, in flow style, and
//! a node that holds aliases of its own carries its anchor there (`&x [...]`) so that a later alias
//! to it in the result is written `*x` again. An alias whose anchor is in the same result keeps
//! `*name`, as in yq.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// A block mapping merging an anchor declared outside `a`.
const MERGE: &str = "b: &b {x: 1, y: 2}\na:\n  - <<: *b\n    z: 3\n";
/// A `<<` listing two anchors, in flow and in block style.
const MULTI: &str = "p: &p {x: 1}\nq: &q {y: 2}\na:\n  - <<: [*p, *q]\n    z: 3\n";
const MULTI_BLOCK: &str =
    "p: &p {x: 1}\nq: &q {y: 2}\na:\n  - <<:\n      - *p\n      - *q\n    z: 3\n";
/// A merge inside a flow mapping, and one a level down.
const FLOW_MERGE: &str = "b: &b {x: 1}\na: [{<<: *b, z: 3}]\n";
const NESTED: &str = "b: &b {x: 1}\na:\n  - k:\n      <<: *b\n      z: 3\n";
/// Plain aliases: a value, a chain through another anchor, a key and a sequence item.
const PLAIN: &str = "x: &x 1\na:\n  - q: *x\n    r: 2\n";
const CHAIN: &str = "y: &y 1\nx: &x {p: *y}\na:\n  - *x\n  - {q: *x}\n";
const KEY: &str = "k: &k key\na:\n  - *k : 1\n";
const SEQ: &str = "s: &s [1, 2]\na:\n  - [*s, 3]\n";
/// A node holding aliases, named twice: written once with its anchor, then as `*x` (#7224's chain).
const TWICE: &str = "y: &y {p: 1}\nx: &x [*y, *y]\na:\n  - [*x, *x]\n";
/// A node written in place of an alias carries none of its own anchors: `&n [old]` inside the
/// copy would capture the result's later `*n`, which names `&n [new]`.
const HZ1: &str = "src: &s {b: &n [old]}\nres:\n  first: &n [new]\n  e: *s\n  use: *n\n";
const HZ2: &str = "src: &s {b: &n [old], c: *n}\nres:\n  first: &n [new]\n  e: *s\n  use: *n\n";
const HZ3: &str = "n0: &n [old]\nsrc: &s {b: *n}\nres:\n  first: &n [new]\n  e: *s\n  use: *n\n";
const HZ4: &str = "src: &s {b: &n [old]}\nres:\n  - &n [new]\n  - *s\n  - *n\n";
const HZ5: &str =
    "src: &s\n  <<: {}\n  b: &n [old]\nm: &m {k: &n [mid]}\nres:\n  first: &n [new]\n  <<: *m\n  use: *n\n";
/// Anchors declared inside `a`, so `.a` holds them and a single item may not.
const IN_RESULT: &str = "a:\n  - &b {x: 1}\n  - <<: *b\n    z: 3\n";
const INNER: &str = "a:\n  - m: &m {x: 1}\n    n: *m\n  - o: *m\n";

#[test]
fn a_streamed_result_writes_no_alias_whose_anchor_it_does_not_hold_8492() -> Result<()> {
    let rows: [(&str, &str, &str); 23] = [
        (MERGE, ".a | .[]", "x: 1\ny: 2\nz: 3\n"),
        (MERGE, ".a[0]", "x: 1\ny: 2\nz: 3\n"),
        (MERGE, ".a", "- x: 1\n  y: 2\n  z: 3\n"),
        (MULTI, ".a[0]", "y: 2\nx: 1\nz: 3\n"),
        (MULTI_BLOCK, ".a | .[]", "y: 2\nx: 1\nz: 3\n"),
        (FLOW_MERGE, ".a | .[]", "{x: 1, z: 3}\n"),
        (NESTED, ".a[0].k", "x: 1\nz: 3\n"),
        (PLAIN, ".a[0]", "q: 1\nr: 2\n"),
        (CHAIN, ".a | .[]", "{p: 1}\n{q: &x {p: 1}}\n"),
        (KEY, ".a | .[]", "key: 1\n"),
        (SEQ, ".a[0]", "[[1, 2], 3]\n"),
        (TWICE, ".a[0]", "[&x [{p: 1}, {p: 1}], *x]\n"),
        (TWICE, ".a", "- [&x [{p: 1}, {p: 1}], *x]\n"),
        (HZ1, ".res", "first: &n [new]\ne: {b: [old]}\nuse: *n\n"),
        (
            HZ2,
            ".res",
            "first: &n [new]\ne: &s {b: [old], c: [old]}\nuse: *n\n",
        ),
        (HZ3, ".res", "first: &n [new]\ne: &s {b: [old]}\nuse: *n\n"),
        (HZ4, ".res", "- &n [new]\n- {b: [old]}\n- *n\n"),
        (HZ5, ".res", "first: &n [new]\nk: [mid]\nuse: *n\n"),
        (IN_RESULT, ".a[1]", "x: 1\nz: 3\n"),
        (INNER, ".a[1]", "o: {x: 1}\n"),
        // The anchor is in the result: `*name` stays, as yq prints it.
        (IN_RESULT, ".a", "- &b {x: 1}\n- !!merge <<: *b\n  z: 3\n"),
        (INNER, ".a", "- m: &m {x: 1}\n  n: *m\n- o: *m\n"),
        (INNER, ".a[0]", "m: &m {x: 1}\nn: *m\n"),
    ];
    for (doc, filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter} over {doc:?}"
        );
        // What is written reads back, as the value the filter answers. `CHAIN`'s two results are
        // two documents' worth of text with no `---` between them.
        if doc != CHAIN {
            let (back, stderr, code) =
                run_yq_stdin_with_stderr(".", &stdout, &["-o=json", "-I=0"])?;
            assert_eq!((stderr.as_str(), code), ("", 0), "read back {stdout:?}");
            let (want, _, _) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
            assert_eq!(back, want, "{filter} over {doc:?} read back");
        }
    }
    Ok(())
}

/// #7224's chain of nodes naming the last twice, in each of two documents that use the same
/// anchor names: each is written once per link, not 2^depth times, and within a bound so that a
/// regression fails the test instead of hanging it.
#[test]
fn a_chain_in_each_of_two_documents_is_written_once_per_link_8492() -> Result<()> {
    fn chain(depth: usize) -> String {
        let mut text = String::from("x0: &x0 [0]\n");
        for n in 1..=depth {
            text.push_str(&format!("x{n}: &x{n} [*x{}, *x{}]\n", n - 1, n - 1));
        }
        text
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let input = format!("{}---\n{}", chain(40), chain(40));
        let _ = tx.send(
            run_yq_stdin_with_stderr(".x3", &input, &[]).and_then(|three| {
                run_yq_stdin_with_stderr(".x40", &input, &[]).map(|forty| (three, forty))
            }),
        );
    });
    let ((three, _, code3), (forty, _, code40)) = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("two documents' chains are written in linear time")?;
    let doc = "&x3 [&x2 [&x1 [[0], [0]], *x1], *x2]\n";
    assert_eq!(
        (three.as_str(), code3),
        (format!("{doc}---\n{doc}").as_str(), 0)
    );
    assert_eq!(code40, 0);
    assert!(forty.len() < 4096, "{} bytes", forty.len());
    Ok(())
}

/// The same chain, followed by a result that re-declares every name in it: the copied links take
/// names the result does not use (`x3__1`), and are still written once per link, where giving
/// them no anchor wrote 2^depth copies (7.3 MB at depth 20).
#[test]
fn a_chain_whose_names_the_result_reuses_is_written_once_per_link_8492() -> Result<()> {
    fn input(depth: usize) -> String {
        let mut text = String::from("x0: &x0 [0]\n");
        for n in 1..=depth {
            text.push_str(&format!("x{n}: &x{n} [*x{}, *x{}]\n", n - 1, n - 1));
        }
        text.push_str(&format!("res:\n  - *x{depth}\n"));
        for n in 0..=depth {
            text.push_str(&format!("  - &x{n} v{n}\n"));
        }
        text
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runs: Result<Vec<_>> = [3, 16, 20, 40]
            .into_iter()
            .map(|depth| run_yq_stdin_with_stderr(".res", &input(depth), &[]))
            .collect();
        let _ = tx.send(runs);
    });
    let runs = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("a chain whose names the result reuses is written in linear time")?;
    let (three, stderr, code) = &runs[0];
    assert_eq!(
        (three.as_str(), stderr.as_str(), *code),
        (
            "- &x3__1 [&x2__1 [&x1__1 [[0], [0]], *x1__1], *x2__1]\n\
             - &x0 v0\n- &x1 v1\n- &x2 v2\n- &x3 v3\n",
            "",
            0
        )
    );
    for ((out, stderr, code), depth) in runs.iter().zip([3, 16, 20, 40]) {
        assert_eq!((stderr.as_str(), *code), ("", 0), "depth {depth}");
        assert!(out.len() < 4096, "depth {depth}: {} bytes", out.len());
        // It reads back as the value the filter answers.
        if depth <= 20 {
            let (back, _, code) = run_yq_stdin_with_stderr(".", out, &["-o=json", "-I=0"])?;
            let (want, _, _) =
                run_yq_stdin_with_stderr(".res", &input(depth), &["-o=json", "-I=0"])?;
            assert_eq!((back, code), (want, 0), "depth {depth} read back");
        }
    }
    Ok(())
}
