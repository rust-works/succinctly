//! #7977 step 10: yq-mode programs on the call machine, the mode passed in as a value.
//!
//! A yq-mode program that holds a recursive `def` (a `--jq-extensions` program) runs on the
//! machine, compiled in yq mode, when the run writes JSON (`-o json`), and only then: the
//! machine's values are owned and keep no comment, anchor, alias, tag or style, which a YAML output
//! writes back from the document. yq has no `def`, so the reference is succinctly yq's own shipped
//! route, the same binary with `SUCCINCTLY_CALL_MACHINE=0`: each test runs both and compares
//! stdout, stderr and the exit status byte for byte, and reads the machine's routing decisions
//! from `SUCCINCTLY_DEBUG_CALL_MACHINE_LOG`.
//!
//! Each mode-dependent rule is pinned by a program whose answer differs between jq and yq, run in
//! both modes: a rule the machine's code does not follow in yq mode makes it decline the program
//! there (the shipped route answers), and the rules it does follow are taken.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::spawn_with_signal_retry;

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";
const DOCUMENT_LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_LOG";

/// A document whose YAML holds what a JSON output drops: comments, an anchor and its alias, a
/// tag, quoting, a flow collection and a `~`.
const DOC: &str =
    "# head\na: &anc\n  x: 1 # line\n  y: [1, 2]\nb: *anc\nc: \"q\"\nd: ~\nt: !!str 12\n";

#[derive(Debug, PartialEq, Eq)]
struct Answer {
    stdout: String,
    stderr: String,
    exit: i32,
}

/// Run `succinctly <mode> <args>` over `stdin` with the switch set to `switch`, and the machine's
/// decisions (`taken`, `declined`), the compilations left out.
fn run(
    mode: &str,
    args: &[&str],
    switch: &str,
    stdin: &str,
    dir: &Path,
) -> Result<(Answer, Vec<String>)> {
    let log = dir.join(format!("decisions-{mode}-{switch}.log"));
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
            command
                .arg(mode)
                .args(args)
                .env(SWITCH, switch)
                .env(LOG, &log);
            command
        },
        Some(stdin.as_bytes()),
    )?;
    let decisions = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == "taken" || *line == "declined")
        .map(String::from)
        .collect();
    Ok((
        Answer {
            stdout: String::from_utf8(output.stdout)?,
            stderr: String::from_utf8(output.stderr)?,
            exit,
        },
        decisions,
    ))
}

/// Run a yq program on the machine (`=1`) and on the shipped route (`=0`), assert they answer
/// alike, and return the answer and the machine's decisions.
fn yq_both(args: &[&str], stdin: &str) -> Result<(Answer, Vec<String>)> {
    let dir = tempfile::tempdir()?;
    let (on, decisions) = run("yq", args, "1", stdin, dir.path())?;
    let (off, off_decisions) = run("yq", args, "0", stdin, dir.path())?;
    assert_eq!(
        on, off,
        "yq {args:?}: the machine answers otherwise than the shipped route"
    );
    assert!(
        off_decisions.is_empty(),
        "yq {args:?}: =0 decided {off_decisions:?}"
    );
    Ok((on, decisions))
}

/// [`yq_both`] for jq, whose shipped route is the reference for the machine too.
fn jq_both(args: &[&str], stdin: &str) -> Result<(Answer, Vec<String>)> {
    let dir = tempfile::tempdir()?;
    let (on, decisions) = run("jq", args, "1", stdin, dir.path())?;
    let (off, _) = run("jq", args, "0", stdin, dir.path())?;
    assert_eq!(
        on, off,
        "jq {args:?}: the machine answers otherwise than the shipped route"
    );
    Ok((on, decisions))
}

fn taken() -> Vec<String> {
    vec![String::from("taken")]
}

fn declined() -> Vec<String> {
    vec![String::from("declined")]
}

/// Run `succinctly yq <args>` over `stdin` with the machine on, and its document log: one line
/// `document` per document it runs over, then `given-back` for one it gave back.
fn documents(args: &[&str], stdin: &str) -> Result<(String, i32, String)> {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("documents.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
            command.arg("yq").args(args).env(DOCUMENT_LOG, &log);
            command
        },
        Some(stdin.as_bytes()),
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        exit,
        std::fs::read_to_string(&log).unwrap_or_default(),
    ))
}

#[test]
fn a_recursive_def_with_json_output_runs_on_the_machine_7977() -> Result<()> {
    // Over anchors, an alias and a tag: `keys`, `type` and the fields are yq's own leaves over the
    // document's nodes (`!!map`, not `object`; the tagged `!!str 12` a string), and the machine
    // answers the document itself, giving nothing back to the shipped route.
    let program =
        "def n($d): if $d > 2 then (keys | length), type, .c, .t else n($d + 1) end; n(0)";
    let args = ["--jq-extensions", "-o", "json", "-I0", program];
    let (answer, decisions) = yq_both(&args, DOC)?;
    assert_eq!(decisions, taken());
    assert_eq!(answer.stdout, "5\n\"!!map\"\n\"q\"\n\"12\"\n");
    let (stdout, exit, log) = documents(&args, DOC)?;
    assert_eq!(
        (stdout, exit, log.as_str()),
        (answer.stdout, 0, "document\n")
    );
    Ok(())
}

#[test]
fn a_node_the_machine_would_read_as_a_value_goes_back_to_the_shipped_route_7977() -> Result<()> {
    // `[.a, .t]` builds an array of the document's nodes, which the shipped route keeps as nodes
    // (their tags, their YAML text) and the machine would hold as owned values: the machine gives
    // the document back, and the shipped route answers it.
    let program = "def f($d): if $d > 0 then [.a, .t] else f($d + 1) end; f(0)";
    let args = ["--jq-extensions", "-o", "json", "-I0", program];
    let (answer, decisions) = yq_both(&args, DOC)?;
    assert_eq!(decisions, taken());
    assert_eq!(answer.stdout, "[{\"x\":1,\"y\":[1,2]},\"12\"]\n");
    let (_, exit, log) = documents(&args, DOC)?;
    assert_eq!((exit, log.as_str()), (0, "document\ngiven-back\n"));
    Ok(())
}

#[test]
fn a_yaml_output_never_reaches_the_machine_7977() -> Result<()> {
    // The shipped route writes the node back with its comments and anchor, which the machine's
    // owned values do not hold: no decision is made, and the output keeps them.
    let program = "def f($d): if $d > 2 then .a else f($d + 1) end; f(0)";
    for args in [
        &["--jq-extensions", program][..],
        &["--jq-extensions", "-o", "yaml", program],
        &["--jq-extensions", "-P", program],
        &["--jq-extensions", "-o", "props", program],
    ] {
        let (answer, decisions) = yq_both(args, DOC)?;
        assert!(decisions.is_empty(), "{args:?} decided {decisions:?}");
        assert_eq!(answer.exit, 0, "{args:?}");
    }
    let (answer, _) = yq_both(&["--jq-extensions", program], DOC)?;
    assert_eq!(answer.stdout, "&anc\nx: 1 # line\ny: [1, 2]\n");
    Ok(())
}

#[test]
fn deep_recursion_is_answered_on_the_machine_7977() -> Result<()> {
    let program = "def f($n): if $n <= 0 then 0 else f($n - 1) end; f(100000)";
    let dir = tempfile::tempdir()?;
    let args = ["--jq-extensions", "-n", "-o", "json", program];
    let (on, decisions) = run("yq", &args, "1", "", dir.path())?;
    assert_eq!(decisions, taken());
    assert_eq!((on.stdout.as_str(), on.exit), ("0\n", 0));
    // The shipped route refuses it at its native-stack floor.
    let (off, _) = run("yq", &args, "0", "", dir.path())?;
    assert_eq!(off.exit, 1);
    assert!(
        off.stderr.contains("exceeded maximum recursion depth"),
        "{off:?}"
    );
    Ok(())
}

#[test]
fn several_documents_compile_once_7977() -> Result<()> {
    let program = "def f($d): if $d > 1 then .a else f($d + 1) end; f(0)";
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
            command
                .args(["yq", "--jq-extensions", "-o", "json", "-I0", program])
                .env(LOG, &log);
            command
        },
        Some(b"a: 1\n---\na: [2]\n---\nb: 3\n"),
    )?;
    assert_eq!(exit, 0);
    assert_eq!(String::from_utf8(output.stdout)?, "1\n[2]\nnull\n");
    let decisions = std::fs::read_to_string(&log)?;
    assert_eq!(decisions, "compiled\ntaken\n");
    Ok(())
}

/// A program whose answer in yq mode is the rule `rule` of `EvalSemantics`, run in both modes: in
/// jq mode the machine takes it, and in yq mode it declines it (`taken_in_yq: false`) or takes it.
struct Pin {
    rule: &'static str,
    program: &'static str,
    jq: &'static str,
    yq: &'static str,
    taken_in_yq: bool,
}

const PINS: &[Pin] = &[
    Pin {
        rule: "BINARY_FANOUT_IS_LEFT_MAJOR",
        program: "def f($d): if $d > 0 then (1, 2) else f($d + 1) end; [f(0) + (10, 20)]",
        jq: "[11,12,21,22]\n",
        yq: "[11,21,12,22]\n",
        taken_in_yq: false,
    },
    Pin {
        rule: "EMPTY_OPERAND_BINARY_RULE",
        program: "def f($d): if $d > 0 then empty else f($d + 1) end; [f(0) + 1]",
        jq: "[]\n",
        yq: "[1]\n",
        taken_in_yq: false,
    },
    Pin {
        rule: "READ_ONLY_ABSENT_KEY_IS_EMPTY",
        program: "def f($d): if $d > 0 then .zz else f($d + 1) end; {} | [f(0) * 2]",
        jq: "jq: error (at <unknown>): null (null) and number (2) cannot be multiplied\n",
        yq: "[]\n",
        taken_in_yq: false,
    },
    Pin {
        rule: "ALTERNATIVE_IS_PER_LEFT_OUTPUT",
        program: "def f($d): if $d > 0 then (null, 1) else f($d + 1) end; [f(0) // 2]",
        jq: "[1]\n",
        yq: "[2,1]\n",
        taken_in_yq: false,
    },
    Pin {
        rule: "SELECT_EMITS_ONCE_IF_ANY_TRUTHY",
        program: "def f($d): if $d > 0 then (true, true) else f($d + 1) end; [1 | select(f(0))]",
        jq: "[1,1]\n",
        yq: "[1]\n",
        taken_in_yq: false,
    },
    Pin {
        rule: "ERROR_OF_EMPTY_MESSAGE_ABORTS",
        program: "def f($d): if $d > 0 then empty else f($d + 1) end; [error(f(0))]",
        jq: "[]\n",
        yq: "Error: aborted\n",
        taken_in_yq: false,
    },
    Pin {
        rule: "CONSUMERS_DRIVE_PREFETCHED_BODY",
        program: "def f($d): if $d > 0 then (1, error(\"E\")) else f($d + 1) end; [first(f(0))]",
        jq: "[1]\n",
        yq: "[]\n",
        taken_in_yq: false,
    },
    Pin {
        rule: "ERROR_DISCARDS_THE_OUTPUTS_BEFORE_IT",
        program: "def f($d): if $d > 0 then (1, error(\"E\")) else f($d + 1) end; f(0)",
        jq: "1\njq: error (at <unknown>): E\n",
        yq: "Error: E\n",
        taken_in_yq: true,
    },
    Pin {
        rule: "a leaf's value rules (a field of a number is empty in yq)",
        program: "def f($d): if $d > 0 then (1 | .a) else f($d + 1) end; [f(0)]",
        jq: "jq: error (at <unknown>): Cannot index number with string \"a\"\n",
        yq: "[]\n",
        taken_in_yq: true,
    },
];

#[test]
fn each_mode_dependent_rule_is_the_modes_own_on_the_machine_7977() -> Result<()> {
    for pin in PINS {
        let (jq, jq_decisions) = jq_both(&["-n", "-c", pin.program], "")?;
        assert_eq!(jq_decisions, taken(), "{}: jq mode", pin.rule);
        assert_eq!(jq.stdout + &jq.stderr, pin.jq, "{}: jq mode", pin.rule);
        let (yq, yq_decisions) = yq_both(
            &["--jq-extensions", "-n", "-o", "json", "-I0", pin.program],
            "",
        )?;
        let expected = if pin.taken_in_yq { taken() } else { declined() };
        assert_eq!(yq_decisions, expected, "{}: yq mode", pin.rule);
        assert_eq!(yq.stdout + &yq.stderr, pin.yq, "{}: yq mode", pin.rule);
    }
    Ok(())
}

#[test]
fn an_unbound_variable_yields_nothing_on_the_machine_in_yq_mode_7977() -> Result<()> {
    // UNBOUND_VARIABLE_YIELDS_NOTHING: the machine emits a backtrack for `$nope` in yq mode, where
    // jq rejects the program before it runs.
    let program = "def f($d): if $d > 0 then $d else ($nope, f($d + 1)) end; [f(0)]";
    let (yq, decisions) = yq_both(&["--jq-extensions", "-n", "-o", "json", "-I0", program], "")?;
    assert_eq!(decisions, taken());
    assert_eq!(yq.stdout, "[1]\n");
    let (jq, _) = jq_both(&["-n", "-c", program], "")?;
    assert_eq!(jq.exit, 3);
    Ok(())
}

#[test]
fn a_leaf_reads_a_nodes_presentation_as_the_shipped_route_does_7977() -> Result<()> {
    // `tostring` of a node writes its YAML text, anchors and comments included: a leaf over a
    // node runs on the shipped evaluator over the node itself, so it writes the same text.
    for program in [
        "def f($d): if $d > 0 then tostring else f($d + 1) end; f(0)",
        r#"def f($d): if $d > 0 then "x\(.a)" else f($d + 1) end; f(0)"#,
        "def f($d): if $d > 0 then to_yaml else f($d + 1) end; f(0)",
    ] {
        let (answer, decisions) = yq_both(&["--jq-extensions", "-o", "json", program], DOC)?;
        assert_eq!(decisions, taken(), "{program}");
        assert!(answer.stdout.contains("&anc"), "{program}: {answer:?}");
    }
    Ok(())
}

#[test]
fn inplace_and_eval_all_never_reach_the_machine_7977() -> Result<()> {
    let program = "def f($d): if $d > 1 then .a else f($d + 1) end; f(0)";
    let dir = tempfile::tempdir()?;
    let (all, decisions) = run(
        "yq",
        &["--jq-extensions", "-o", "json", "--eval-all", program],
        "1",
        DOC,
        dir.path(),
    )?;
    assert!(decisions.is_empty(), "{decisions:?}");
    assert_eq!(all.exit, 0);
    for switch in ["1", "0"] {
        let file = dir.path().join(format!("doc-{switch}.yaml"));
        std::fs::write(&file, DOC)?;
        let path = file.to_str().expect("utf-8 path");
        let (answer, decisions) = run(
            "yq",
            &["--jq-extensions", "-o", "json", "-i", program, path],
            switch,
            "",
            dir.path(),
        )?;
        assert!(decisions.is_empty(), "{decisions:?}");
        assert_eq!(answer.exit, 0, "{answer:?}");
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("doc-1.yaml"))?,
        std::fs::read_to_string(dir.path().join("doc-0.yaml"))?
    );
    Ok(())
}

#[test]
fn each_document_is_answered_or_given_back_whole_7977() -> Result<()> {
    // Three documents at a depth the shipped route answers too: the two mappings build a mapping
    // over a node, so the machine gives each back to the shipped route before it has written
    // anything of it (its outputs are held until the document's run ends); the sequence's
    // `length` it answers itself. The output is the shipped route's, document by document.
    let program = r#"def f($n): if $n <= 0 then (if type == "!!map" then {a: .a} else length end) else f($n - 1) end; f(100)"#;
    let input = "a: 1 # c\n---\n- 1\n- 2\n---\na: &x [3]\nb: *x\n";
    let args = ["--jq-extensions", "-o", "json", "-I0", program];
    let (answer, decisions) = yq_both(&args, input)?;
    assert_eq!(decisions, taken());
    assert_eq!(answer.stdout, "{\"a\":1}\n2\n{\"a\":[3]}\n");
    let (stdout, exit, log) = documents(&args, input)?;
    assert_eq!((stdout, exit), (answer.stdout, 0));
    assert_eq!(
        log,
        "document\ngiven-back\ndocument\ndocument\ngiven-back\n"
    );
    Ok(())
}

#[test]
fn a_document_with_more_outputs_than_the_machine_holds_goes_back_7977() -> Result<()> {
    // The machine holds a document's outputs until its run ends; past 65,536 of them it gives the
    // document back to the shipped route, which answers it whole.
    let program = "def f($d): if $d > 0 then range(70000) else f($d + 1) end; f(0)";
    let args = ["--jq-extensions", "-n", "-o", "json", "-I0", program];
    let (answer, decisions) = yq_both(&args, "")?;
    assert_eq!(decisions, taken());
    assert_eq!(answer.stdout.lines().count(), 70000);
    let (_, exit, log) = documents(&args, "")?;
    assert_eq!((exit, log.as_str()), (0, "document\ngiven-back\n"));
    // At the cap itself it answers the document.
    let program = "def f($d): if $d > 0 then range(65536) else f($d + 1) end; f(0)";
    let args = ["--jq-extensions", "-n", "-o", "json", "-I0", program];
    let (answer, _) = yq_both(&args, "")?;
    assert_eq!(answer.stdout.lines().count(), 65536);
    let (_, exit, log) = documents(&args, "")?;
    assert_eq!((exit, log.as_str()), (0, "document\n"));
    Ok(())
}

/// A definition that calls itself once and answers its input, around which the repros below put
/// stages that raise.
const R: &str = "def r($d): if $d > 0 then . else r($d + 1) end;";

/// A pipe stage before the last that may raise after an output (#8293's reviews): yq collects a
/// stage before the next one runs, where the shipped yq route streams the stages depth-first and,
/// once one raises, runs the earlier ones again to report the error yq would (#8294). The machine
/// declines such a pipe: each program here is declined, and `=1` answers byte for byte as `=0`.
const DECLINED_PIPES: &[(&str, &str, &str)] = &[
    // The first review's repros.
    (
        r#"(1, error("a")) | r(0) | if . == 1 then error("b") else . end"#,
        "",
        "Error: a\n",
    ),
    (
        r#"def fail: error("late"); (.[0], error("early")) | r(0) | fail"#,
        "- 1\n- x\n",
        "Error: early\n",
    ),
    (
        r#"def f(x): x | r(0); [f(1, error("a")) | f(error("b"))]"#,
        "",
        "Error: a\n",
    ),
    // The second review's: stages the shipped route streams on its cursor route.
    (
        r#"def fail: error("late"); (.a[] | (. * 2)) | fail"#,
        "a: [1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def fail: error("late"); ((.a[] | (. * 2))) | fail"#,
        "a: [1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def fail: error("late"); (if true then .a[] | (. * 2) else error("x") end) | fail"#,
        "a: [1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def fail: error("late"); (if true then .a[] | (. * 2) else 0 end) | fail"#,
        "a: [1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def fail: error("late"); (.a[] as $x | $x * 2) | fail"#,
        "a: [1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def fail: error("late"); (.a | .[] | . * 2) | fail"#,
        "a: [1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def fail: error("late"); ((.a[] | (. * 2)) // 0) | fail"#,
        "a: [1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def fail: error("late"); (.a[] | select(true) | . * 2) | fail"#,
        "a: [1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def fail: error("late"); [limit(2; .a[] | . * 2)][] | fail"#,
        "a: [1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def fail: error("late"); (.zz // (1, error("a"))) | fail"#,
        "",
        "Error: a\n",
    ),
    // Round 3's fuzz (seed 909): the same split inside `[...]`, in a recursive body, and through a
    // closure argument used as a stage.
    (
        r#"def f($d): if $d > 1 then keys else [(.zz // (1, error("e8"))) | f($d + 1)] end; f(0)"#,
        "",
        "Error: e8\n",
    ),
    (
        r"def f($d): if $d > 1 then keys else [(.[]? | . * 2) | f($d + 1)] end; f(0)",
        "[1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r"def f($d): if $d > 1 then keys else [(.[]? as $x | $x * 2) | f($d + 1)] end; f(0)",
        "[1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def f($d; g): if $d > 1 then keys else [(if length > 1 then .[]? | . * 2 else error("e7") end) | f($d + 1; g)] end; f(0; .)"#,
        "[1, {}]\n",
        "Error: cannot multiply !!map with !!int\n",
    ),
    (
        r#"def f($d; g): if $d > 1 then keys else [g | f($d + 1; g)] end; f(0; (1, error("e")))"#,
        "",
        "Error: e\n",
    ),
];

#[test]
fn a_pipe_stage_that_may_raise_after_an_output_is_declined_7977() -> Result<()> {
    for (body, input, expected) in DECLINED_PIPES {
        let program = format!("{R} {body}");
        let mut args = vec!["--jq-extensions", "-o", "json", "-I0"];
        if input.is_empty() {
            args.push("-n");
        }
        args.push(&program);
        let (answer, decisions) = yq_both(&args, input)?;
        assert_eq!(decisions, declined(), "{program}");
        assert_eq!(
            (answer.stdout.as_str(), answer.stderr.as_str(), answer.exit),
            ("", *expected, 1),
            "{program}"
        );
    }
    // Several documents, each reported, under `--on-error continue`.
    let program = format!(r#"{R} def fail: error("late"); (.a[] | (. * 2)) | fail"#);
    let args = [
        "--jq-extensions",
        "-o",
        "json",
        "--on-error",
        "continue",
        &program,
    ];
    let (answer, decisions) = yq_both(&args, "a: [1, {}]\n---\na: [2, {}]\n")?;
    assert_eq!(decisions, declined());
    assert_eq!(
        answer.stderr,
        "Error: cannot multiply !!map with !!int\nError: cannot multiply !!map with !!int\n"
    );
    Ok(())
}

#[test]
fn a_pipe_whose_earlier_stages_answer_once_is_taken_7977() -> Result<()> {
    // A stage that answers at most once, or a `[...]`, cannot raise after an output, so both
    // models raise the same error first, and the machine takes the pipe.
    for (program, expected) in [
        (
            format!(r#"{R} def e($d): if $d > 0 then error("b") else e($d + 1) end; .a | e(0)"#),
            "Error: b\n",
        ),
        (
            format!(r"{R} [.a[] | . * 2] | r(0)"),
            "Error: cannot multiply !!map with !!int\n",
        ),
    ] {
        let args = ["--jq-extensions", "-o", "json", "-I0", program.as_str()];
        let (answer, decisions) = yq_both(&args, "a: [1, {}]\n")?;
        assert_eq!(decisions, taken(), "{program}");
        assert_eq!(
            (answer.stderr.as_str(), answer.exit),
            (expected, 1),
            "{program}"
        );
    }
    Ok(())
}

#[test]
fn a_union_before_a_long_loop_is_declined_and_answers_at_once_7977() -> Result<()> {
    // `(1, error("stop"))` may raise after an output, so the pipe is declined: the shipped route
    // answers `Error: stop` without starting the 50,000,001-round loop after it.
    let program = r#"def spin($n): if $n > 50000000 then $n else spin($n + 1) end; (1, error("stop")) | spin(0)"#;
    let args = ["--jq-extensions", "-n", "-o", "json", program];
    let (answer, decisions) = yq_both(&args, "")?;
    assert_eq!(decisions, declined());
    assert_eq!((answer.stderr.as_str(), answer.exit), ("Error: stop\n", 1));
    // Not a timing: a run that went into the loop would still be running after ten seconds.
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .env(SWITCH, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(
        status.and_then(|s| s.code()),
        Some(1),
        "still running after 10 s"
    );
    Ok(())
}

/// The documents round 3's yq fuzz (seed 909) ran its 11 differences over
/// (`scripts/call_machine/yq_fuzz.py`'s `DOCS`).
const FUZZ_DOCS: &[(&str, &str)] = &[
    (
        "doc.json",
        r#"{"a": {"b": [1, {"c": null}], "d": "x"}, "e": [[], {}], "f": 2.0, "g": -0}
"#,
    ),
    (
        "merge.yaml",
        r"base: &base
  p: 1
  q: [1, 2]
child:
  <<: *base
  q: 3
list: [*base, {r: 4}]
",
    ),
    (
        "multi.yaml",
        r"a: 1
b: [1, 2, 3]
---
a: [x, y]
b: {c: 3}
---
- 1
- [2, 3]
- {k: v}
",
    ),
    (
        "scalars.yaml",
        r#"- 0
- -1
- 3.25
- true
- false
- null
- ""
- "a b"
- yes
- 1e3
- [ ]
- { }
"#,
    ),
    (
        "tags.yaml",
        r#"t: !!str 12
i: !!int "3"
c: !foo bar
d: 2001-12-14
g: "0x10"
h: 0o17
k: +12
o: [!bar {x: 1}, !!str 3]
m: !baz
  q: ~
"#,
    ),
    (
        "tree.yaml",
        r"t:
  l: {v: 1, l: {v: 2}, r: {v: 3}}
  r: {v: 4, r: {v: 5, l: {v: 6}}}
  v: 0
s: [3, 1, 2, [5, [4]]]
",
    ),
];

/// Round 3's 11 differences (seed 909, ids in the comments), each a pipe stage before the last
/// that may raise after an output inside `[...]`, a recursive body or a closure argument, where
/// the shipped route collected the stage. Each is now declined (#8293's reviews).
const ROUND_3_DIFFS: &[(&str, &[&str], &[&str], bool)] = &[
    // 1956
    (
        r#"def u: .; def f($d; g): if $d > 2 then g else [(.zz // (1, error("e8"))) | f($d + 1; g)] | length end; f(0; with_entries(.))"#,
        &["-o", "json", "-I4"],
        &["tree.yaml"],
        true,
    ),
    // 7545
    (
        r#"def u: .; def f($d): if $d > 1 then keys else [(.zz // (1, error("e8"))) | f($d + 1)] end; f(0)"#,
        &["-o", "json"],
        &["tags.yaml"],
        false,
    ),
    // 8787
    (
        r#"def u: (.[]? | . * 2); def f($d; g): if $d > 2 then g else [(if length > 1 then .[]? | . * 2 else error("e7") end) | f($d + 1; g)] end; f(0; (error("eb"), if . then 1 else 2 end))"#,
        &["-o", "json", "-I0"],
        &["multi.yaml"],
        false,
    ),
    // 9832
    (
        r#"def u: .; def f($d; g): if $d > 3 then g else [(if length > 1 then .[]? | . * 2 else error("e7") end) | f($d + 1; g)] | length end; f(0; null)"#,
        &["-o", "json", "-I0", "-r"],
        &["tags.yaml", "doc.json"],
        false,
    ),
    // 12842
    (
        r#"def u: (., error("eu")); def f($d; g): if $d > 1 then g else [(.zz // (1, error("e8"))) | f($d + 1; g)] | length end; f(0; (error("eb"), try error("x") catch .))"#,
        &["-o", "json", "-r"],
        &["doc.json"],
        false,
    ),
    // 16635
    (
        r"def u: (.[]? | . * 2); def f($d): if $d <= 0 then to_entries | .[0].value else [if (. | tostring | length) > 2 then f($d - 1) else .[1:] end] end; [(.[]? | . * 2) | f(1)]",
        &["-o", "json", "-I0"],
        &["tags.yaml"],
        false,
    ),
    // 22898
    (
        r#"def u: (., error("eu")); def f($d; g): if $d > 1 then g else [(if length > 1 then .[]? | . * 2 else error("e7") end) | f($d + 1; g)] | length end; f(0; objects)"#,
        &["-o", "json", "-I4"],
        &["tags.yaml"],
        false,
    ),
    // 24187
    (
        r#"def u: .; def f($d): if $d <= 0 then . == null else (reduce .[]? as $x (0; . + 1), error("e1")) | (if . == null then .[]? | . * 2 else error("e7") end) | f($d - 1) end; [limit(2; .[]? | . * 2)][] | f(2)"#,
        &["-o", "json", "-I0", "-r"],
        &["scalars.yaml"],
        false,
    ),
    // 25191
    (
        r#"def u: (., error("eu")); def f($d): if $d <= 0 then to_entries else [(.zz // (1, error("e8"))) | f($d - 1)] end; f(3)"#,
        &["-o", "json", "-I4", "-e"],
        &["tree.yaml", "tags.yaml"],
        false,
    ),
    // 25829
    (
        r#"def u: (.[]? | . * 2); def f($d; g): if $d > 2 then g else [(.zz // (1, error("e8"))) | f($d + 1; g)] | length end; f(0; ($__loc__, error("ea")))"#,
        &["-o", "json", "-I0"],
        &["merge.yaml"],
        false,
    ),
    // 25972
    (
        r"def u: .; def f($d): if $d <= 0 then keys else f($d - 1) | values end; [(.[]? as $x | $x * 2) | f(2)]",
        &["-o", "json"],
        &["tags.yaml"],
        false,
    ),
];

#[test]
fn round_3s_fuzz_differences_are_declined_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (name, text) in FUZZ_DOCS {
        std::fs::write(dir.path().join(name), text)?;
    }
    for (program, flags, files, null_input) in ROUND_3_DIFFS {
        let mut args: Vec<String> = vec![String::from("--jq-extensions")];
        if *null_input {
            args.push(String::from("-n"));
        }
        args.extend(flags.iter().map(|f| String::from(*f)));
        args.push(String::from(*program));
        if !null_input {
            for file in *files {
                args.push(dir.path().join(file).to_string_lossy().into_owned());
            }
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (answer, decisions) = yq_both(&args, "")?;
        assert_eq!(decisions, declined(), "{program}");
        assert_eq!(answer.exit, 1, "{program}");
    }
    Ok(())
}
