//! #8313: the call machine (#7977, ADR-0032) declined a recursive program that reaches a module
//! both directly and as another module's dependency: `include "shared"; include "consumer"; ...`
//! was declined with `no definition of <NUL>link:2::g/0`, so it ran on the shipped route with its
//! recursion ceiling. The loader links such a module once (#2955, #3153) and wraps forwarding stubs
//! (`def g: <NUL>link:<id>::g;`) into each def of the module that depends on it; the link run keeps
//! only the defs a reached body names, so the stubs of a def the program never calls name nothing.
//! The machine's compiler compiled every `def`, called or not, and declined at the first such stub.
//! It now compiles a `def` only once a call reaches it, as jq compiles only the definitions a
//! binding references.
//!
//! Each row runs with the switch unset (taken by the machine, per the decision log) and with the
//! switch `0`. The rows cover the issue's program in both orders, a module included twice, one
//! reached through a consumer and through a diamond (`left`, `right`), through a chain (`top` ->
//! `mid` -> `shared`), imported under two aliases, imported by a module that is also included,
//! and a module that includes another whose def shadows a builtin (`length`). Every answer was
//! captured from `/usr/bin/jq` (1.7.1, macOS arm64) with the same modules and program. A row
//! that recurses 100,000 deep is one the shipped route refuses at its native-stack floor, which
//! the `0` arm pins; jq answers it.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

const SWITCH: &str = "SUCCINCTLY_CALL_MACHINE";
const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// The modules every row may load, by name. `shared` repeats a name (`c`, whose first definition
/// only `g` reaches) and holds two recursions: `rec`, over a closure argument, and `d`, over a
/// value, which the deep rows use (a closure chain 100,000 deep is quadratic on any evaluator).
const MODULES: &[(&str, &str)] = &[
    (
        "shared",
        "def helper: 111; def c: 7; def g: c; def c: 8; def p($x): $x + helper; \
         def f(h): [h, helper]; def rec(n): if n == 0 then 0 else 1 + rec(n - 1) end; \
         def pa: .a; def d($n): if $n == 0 then 0 else 1 + d($n - 1) end;\n",
    ),
    (
        "consumer",
        "include \"shared\"; def use_helper: helper; def use: [g, c]; def up: p(1); \
         def uf: f(2); def ur: rec(5); def ud($n): d($n);\n",
    ),
    ("top", "include \"mid\"; def t: m;\n"),
    ("mid", "include \"shared\"; def m: [helper, g];\n"),
    ("left", "include \"shared\"; def l: helper;\n"),
    ("right", "include \"shared\"; def r: c;\n"),
    (
        "icons",
        "import \"shared\" as s; def iu: [s::helper, s::g, s::rec(7)];\n",
    ),
    (
        "a",
        "def length: 5; def deep($n): if $n == 0 then length else 1 + deep($n - 1) end;\n",
    ),
    // `bd` names `deep`, which `b` cannot see (`a` is not its dependency): jq reports it only
    // when something calls `bd`, so a program that does not loads `b` without error.
    ("b", "def bl: [1,2] | length; def bd: deep(3);\n"),
    (
        "c",
        "include \"a\"; def bl2: [1,2,3] | length; \
         def walkdeep($n): if $n == 0 then length else 1 + walkdeep($n - 1) end;\n",
    ),
];

/// `(stdout, stderr, exit, routes)` of `succinctly jq -nc -L <dir> <program>`, with the switch
/// removed (`switch: None`) or set. `routes` holds the decision log's routing lines.
fn run(program: &str, switch: Option<&str>, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", "-L"])
                .arg(dir)
                .arg(program)
                .env(LOG, &log);
            match switch {
                Some(value) => command.env(SWITCH, value),
                None => command.env_remove(SWITCH),
            };
            command
        },
        None,
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "compiled")
            .map(|line| format!("{line}\n"))
            .collect(),
    ))
}

/// One row: the program, jq's stdout (stderr empty, exit 0), and whether it recurses deep enough
/// that the shipped route refuses it.
type Row<'a> = (&'a str, &'a str, bool);

/// Check each row on the machine (it must be taken and answer as jq) and with the switch `0`
/// (jq's answer, or the native-stack floor's refusal for a deep row).
fn check(rows: &[Row<'_>]) -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (name, body) in MODULES {
        std::fs::write(dir.path().join(format!("{name}.jq")), body)?;
    }
    for &(program, want, deep) in rows {
        let (out, err, code, routes) = run(program, None, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "machine: {program}"
        );
        assert_eq!(routes, "taken\n", "machine: {program}");

        let (out, err, code, routes) = run(program, Some("0"), dir.path())?;
        assert_eq!(routes, "", "=0 makes no decision: {program}");
        if deep {
            assert_eq!((out.as_str(), code), ("", 5), "=0: {program}: {err}");
            assert!(
                err.contains("exceeded maximum recursion depth"),
                "=0: {program}: {err}"
            );
        } else {
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                (want, "", 0),
                "=0: {program}"
            );
        }
    }
    Ok(())
}

/// The issue's program, in both orders, and the same consumer reached alone: `use`, `up`, `uf`
/// and `ur` each carry stubs for the linked defs they name, and the link run drops the ones the
/// program does not reach.
#[test]
fn a_module_linked_and_included_runs_on_the_machine_8313() -> Result<()> {
    check(&[
        (
            r#"include "shared"; include "consumer"; [p(5), f(9), rec(30), up, uf, ur]"#,
            "[116,[9,111],30,112,[2,111],5]\n",
            false,
        ),
        (
            r#"include "consumer"; include "shared"; [p(5), f(9), rec(30), up, uf, ur]"#,
            "[116,[9,111],30,112,[2,111],5]\n",
            false,
        ),
        (
            r#"include "shared"; include "consumer"; [d(100000), ud(3)]"#,
            "[100000,3]\n",
            true,
        ),
        (
            r#"include "consumer"; include "shared"; [ud(100000), d(2)]"#,
            "[100000,2]\n",
            true,
        ),
        (
            r#"include "consumer"; [ur, uf, up, use, ud(100000)]"#,
            "[5,[2,111],112,[7,8],100000]\n",
            true,
        ),
    ])
}

/// A module included twice, reached through a diamond (`left` and `right` both include it) and
/// through a chain of includes (`top` -> `mid` -> `shared`), in either order with the direct
/// include.
#[test]
fn a_module_included_twice_or_through_other_modules_runs_on_the_machine_8313() -> Result<()> {
    check(&[
        (
            r#"include "shared"; include "shared"; [d(100000), g, c]"#,
            "[100000,7,8]\n",
            true,
        ),
        (
            r#"include "shared"; include "left"; include "right"; [l, r, helper, c, d(100000)]"#,
            "[111,8,111,8,100000]\n",
            true,
        ),
        (
            r#"include "top"; include "shared"; [t, helper, g, d(100000)]"#,
            "[[111,7],111,7,100000]\n",
            true,
        ),
        (
            r#"include "shared"; include "top"; [t, rec(3)]"#,
            "[[111,7],3]\n",
            false,
        ),
    ])
}

/// `import` under two aliases, beside a consumer that includes the same module, and a module that
/// imports it under an alias of its own while the program includes or imports it too.
#[test]
fn a_module_imported_under_two_aliases_runs_on_the_machine_8313() -> Result<()> {
    check(&[
        (
            r#"import "shared" as a; import "shared" as b; include "consumer"; [a::g, b::c, use, a::p(2), b::f(3), a::rec(40), b::d(100000)]"#,
            "[7,8,[7,8],113,[3,111],40,100000]\n",
            true,
        ),
        (
            r#"import "shared" as a; import "shared" as b; [a::d(100000), b::rec(5)]"#,
            "[100000,5]\n",
            true,
        ),
        (
            r#"include "icons"; include "shared"; [iu, d(100000)]"#,
            "[[111,7,7],100000]\n",
            true,
        ),
        (
            r#"include "icons"; import "shared" as s; [iu, s::d(100000)]"#,
            "[[111,7,7],100000]\n",
            true,
        ),
    ])
}

/// A module that includes another whose def shadows a builtin. `length` is `a`'s inside `a` and
/// `c`, and in a program that includes `a`; it is the builtin in `b`, which sits beside `a` and
/// cannot see it, and in a program that includes only `c`. `b`'s `bd` names a def `b` cannot see
/// and is never called, so it is never compiled.
#[test]
fn a_module_that_includes_another_runs_on_the_machine_8313() -> Result<()> {
    check(&[
        (
            r#"include "a"; include "b"; def r: if false then r else . end; [bl, length, r]"#,
            "[2,5,null]\n",
            false,
        ),
        (
            r#"include "c"; [bl2, walkdeep(3), length]"#,
            "[5,8,0]\n",
            false,
        ),
        (
            r#"include "c"; include "shared"; [bl2, walkdeep(100000), rec(2)]"#,
            "[5,100005,2]\n",
            true,
        ),
    ])
}
