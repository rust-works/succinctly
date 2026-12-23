//! jq-compatible command runner for succinctly.
//!
//! This module implements a jq-compatible CLI interface using the succinctly
//! JSON semi-indexing and jq expression evaluator.

use anyhow::{Context, Result};
use indexmap::IndexMap;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use succinctly::dsv::{build_index as build_dsv_index, DsvConfig, DsvRows};
use succinctly::jq::document::{
    any_hash_repeats, effective_keys_shared, key_hash, key_span_fingerprint, shared_key_hashes,
    sorted_effective_keys_shared, DistinctKeyCursors, DocumentCursor, DocumentValue, IndentSpec,
    JsonConvention, PAIRWISE_SPAN_SCAN_LIMIT,
};
use succinctly::jq::escape::{write_json_body_jq, write_json_body_jq_ascii};
use succinctly::jq::eval_generic::{
    check_nesting_depth, depth_guard_panic_message, eval_with_cursor_prechecked,
    to_owned as generic_to_owned, to_owned_checked as generic_to_owned_checked, validate_cursor,
    GenericResult, LazyElem,
};
use succinctly::jq::utf8_document::SubstitutionEdit;
use succinctly::jq::walk::{map_builtin_subexprs, map_pattern_subexprs, stamp_loc_file};
use succinctly::jq::{
    self, format_i64_bytes, format_jq_bare_float_bytes, format_number_jq_compat, format_u64_bytes,
    is_jq_canonical_number, nonfinite_display_string, Builtin, ErrorKind, EvalError,
    EvalErrorPayload, Expr, FieldMap, FuncDefBound, JqSemantics, JqValue, MetaObject, MetaValue,
    OwnedValue, Param, Pattern, Program, StreamStats, MAX_VALUE_TREE_DEPTH,
};
use succinctly::json::light::{preceding_gap_ok, JsonCursor, JsonString, StandardJson};
use succinctly::json::validate::{self, ValidationError};
use succinctly::json::JsonIndex;

use super::m2_gate::can_use_m2_streaming;
use super::{JqCommand, OnError};
use crate::cli::jq_reader_profile::JQ_READER;
use crate::cli::output::{
    self, exit_codes, flush_then_err, ColorScheme, DiagStyle, ErrorSink, InputLocation,
    JsonFormatOpts, LoudFlushWriter, StreamFault, Terminator,
};
use reader_model::JQ_LINE_READS;

pub(crate) mod call_machine;
mod eof_location;
// ADR-0033's reader model (#7987): the routes' read arithmetic is its `Fgets` and `LineReads`
// (step 4), the materializing route of `read_inputs` enters its `ReaderState` on a trigger
// (step 5, `model_read`), and the default route enters it and hands back at the next sync point
// (step 6, `model_default`), the routes that read a window at a time feed it the windows they
// hold (step 7, `model_window`), and the windowed `--seq` routes enter it in its `--seq` mode
// (step 8, `model_seq`).
mod model_default;
mod model_lazy;
mod model_read;
mod model_seq;
mod model_seq_walk;
mod model_window;
pub(crate) mod reader_model;
mod window;

mod args;
use super::{jq_option_arity, looks_like_negative_filter, stdin_offset};
use args::*;
pub(crate) use args::{
    exit_invalid_json_text, named_flag_order_of, report_named_argument_error, CheckedJson,
    NamedFlag, PositionalWord,
};

mod module_loader;
use module_loader::*;

mod compile_errors;
use compile_errors::*;

mod write_output;
use write_output::*;

use std::borrow::Cow as PreparedCow;
use std::collections::hash_map::Entry;
use std::collections::HashMap;

mod object_fields;
use object_fields::*;

/// What the exit status remembers of the top-level inputs already finished (#5471).
///
/// jq's exit status is the *last* input's outcome: `main.c` reassigns its status from each
/// `process()` call, so an error on an earlier input is forgotten. Under `-e`, an input that
/// produced nothing falls back to `last_result`, which only an input that produced output and
/// raised no error updates. This is that `last_result`; the runner's own `had_output` and
/// `last_output` hold the current input's.
#[derive(Default)]
struct FinishedInputs {
    had_output: bool,
    last_output: Option<OwnedValue>,
}

impl FinishedInputs {
    /// Close the input that just finished and start the next one. `false` once
    /// `--on-error=stop` has seen an error: the caller then evaluates no further input.
    #[must_use]
    fn next_input(
        &mut self,
        on_error: Option<OnError>,
        sink: &mut ErrorSink,
        had_output: &mut bool,
        last_output: &mut Option<OwnedValue>,
    ) -> bool {
        if stopped(on_error, sink) {
            return false;
        }
        self.close(sink, had_output, last_output);
        sink.start_input();
        true
    }

    fn close(
        &mut self,
        sink: &ErrorSink,
        had_output: &mut bool,
        last_output: &mut Option<OwnedValue>,
    ) {
        if *had_output && !sink.input_failed() {
            self.had_output = true;
            self.last_output = last_output.take();
        }
        *had_output = false;
        *last_output = None;
    }
}

/// Whether `--on-error=stop` has seen an error, so nothing more is read or evaluated (#5471).
fn stopped(on_error: Option<OnError>, sink: &ErrorSink) -> bool {
    // #5576: jq's parser reads nothing after the fault it has reported.
    sink.parse_stopped() || (on_error == Some(OnError::Stop) && sink.hit())
}

/// The exit code of a run `halt`/`halt_error` ended: its own, unless an input file did not
/// open, which makes it 2 as it does every other end of the run (`open_failed`, #5472).
/// Also the code of a run a fault in the input ended (#6476): it is `code` unless a file did not open.
fn halt_exit_code(code: i32, open_failed: bool) -> i32 {
    if open_failed
        || LAZY_OPEN_FAILED.with(std::cell::Cell::get)
        || INPUT_READ_FAILED.with(std::cell::Cell::get)
    {
        exit_codes::USAGE_ERROR
    } else {
        code
    }
}

/// The exit code once every input has run (halt has already returned its own).
///
/// An uncaught error outranks -e: jq's 5 says the filter failed, -e's 1/4 describe an
/// otherwise-successful result that happened to be falsy (#355 vs #178). Which errors count
/// is `--on-error`'s: by default only the last input's, as in jq, plus anywhere an error jq
/// would not have raised there ([`ErrorSink::beyond_jq`], #5471).
///
/// A file that would not open outranks both: jq sets its exit status to 2 once the run is
/// over, whatever the filter left (`open_failed`, #5472).
fn jq_exit_code(
    args: &JqCommand,
    sink: &ErrorSink,
    mut finished: FinishedInputs,
    mut had_output: bool,
    mut last_output: Option<OwnedValue>,
    open_failed: bool,
) -> i32 {
    if open_failed
        || LAZY_OPEN_FAILED.with(std::cell::Cell::get)
        || INPUT_READ_FAILED.with(std::cell::Cell::get)
    {
        return exit_codes::USAGE_ERROR;
    }
    let failed = match args.on_error {
        None => sink.input_failed() || sink.beyond_jq(),
        Some(OnError::Continue | OnError::Stop) => sink.hit(),
    };
    if failed {
        return DiagStyle::Jq.error_exit_code();
    }
    if args.exit_status {
        finished.close(sink, &mut had_output, &mut last_output);
        if !finished.had_output {
            return exit_codes::NO_OUTPUT;
        }
        if let Some(OwnedValue::Null | OwnedValue::Bool(false)) = finished.last_output {
            return exit_codes::FALSE_OR_NULL;
        }
    }
    exit_codes::SUCCESS
}

/// Install, once per process, a panic hook that stays silent for the depth
/// guards' exact messages so the raw `thread panicked` line does not precede
/// the diagnostic `run_jq` and `run_yq` report from the panic they catch
/// (#5526); every other panic goes to the hook that was there. Installed
/// once rather than swapped per call: the hook is process-global, so a
/// per-call take/restore would interleave across threads and nest one
/// wrapper deeper per call.
// `PanicInfo` is the hook's old name (1.81 renamed it `PanicHookInfo` and deprecates it).
#[allow(deprecated)]
pub(crate) fn silence_depth_guard_panic_line() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let previous: Box<dyn Fn(&std::panic::PanicInfo<'_>) + Sync + Send> =
            std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if depth_guard_panic_message(info.payload()).is_none() {
                previous(info);
            }
        }));
    });
}

/// The smallest value whose document a program the path-mode interpreter runs keeps to the end of
/// the run, when it is the last of the run or of a window (#7697, `jq::path_mode::kept_document`).
///
/// Keeping only pays where the tree is large. A document kept as a window's last value that is not
/// the run's is given back once the next window has been read instead of at the end of its own
/// run, which moves its frees after that window's allocations: on a stream of 100,000 one-line
/// records, keeping every such document cost 0.8% of the run's instructions in the allocator
/// (cachegrind, AMD Ryzen 9 7950X), for documents of a hundred bytes whose teardown it only moved.
const KEEP_DOCUMENT_MIN_BYTES: usize = 64 << 10;

/// The index of one input value, which the last value of the run (of a window, for a windowed file)
/// leaves in `held` at its end, for the next window to give back or for the run to forget (#7332).
///
/// The process ends after the run's last value, and freeing its index first is not free: those
/// buffers are the first large blocks the allocator sees go back after the run's own small frees.
/// When the program has just dropped a large array of small strings (`.numbers | sort | .[0]` over a
/// million numbers), glibc's `free` of a block that joins its neighbours past 64 KiB first sweeps
/// every freed small chunk in its fast bins (`malloc_consolidate`): 25 ms at a million chunks, 3
/// million extra L1 misses. Whether the index buffers sit side by side decides it, and a change that
/// only moved the start-up allocations (#7151) flipped it.
///
/// Every other value's index is freed at its value's end, as before. A windowed file hands the loop
/// a last value for each window, so the one held is given back when the next window arrives (or
/// when the next value builds its own), and the run never holds more than one.
struct RunIndex<'a> {
    index: Option<JsonIndex>,
    /// Where to leave the index at the end of this value, when it is the last of the run or window.
    hold_in: Option<&'a mut Option<JsonIndex>>,
}

impl<'a> RunIndex<'a> {
    fn build(
        json: &[u8],
        held: &'a mut Option<JsonIndex>,
        last_of_its_run_or_window: bool,
    ) -> Self {
        // A previous window's last index is given back before this one is built.
        *held = None;
        Self {
            index: Some(JsonIndex::build(json)),
            hold_in: last_of_its_run_or_window.then_some(held),
        }
    }

    /// [`build`](Self::build) for an index the caller built already, with
    /// [`JsonIndex::try_build`]: a document of 4 GiB or more (#7537), whose caller has given
    /// `held` back first. Every other document takes `build`, which writes the index in place.
    fn of_built(
        index: JsonIndex,
        held: &'a mut Option<JsonIndex>,
        last_of_its_run_or_window: bool,
    ) -> Self {
        *held = None;
        Self {
            index: Some(index),
            hold_in: last_of_its_run_or_window.then_some(held),
        }
    }
}

impl core::ops::Deref for RunIndex<'_> {
    type Target = JsonIndex;

    fn deref(&self) -> &JsonIndex {
        self.index
            .as_ref()
            .expect("the index is taken only when the value is dropped")
    }
}

impl Drop for RunIndex<'_> {
    fn drop(&mut self) {
        // Only a value that is held moves its index; the others free it where it lies.
        if let Some(held) = self.hold_in.take() {
            *held = self.index.take();
        }
    }
}

/// Run the jq command with the given arguments.
/// Returns the exit code (0 for success, non-zero for various errors).
///
/// The caller must end the process on return: the named arguments (`--slurpfile`, `--argjson`)
/// are not freed (#5673), so a second call in one process would leak them.
///
/// A value the program builds is bounded by the native-stack floor `main` registered, not by
/// `MAX_VALUE_TREE_DEPTH`, as jq bounds it by its C stack alone (#5554).
/// `succinctly jq`'s refusal of jq's `--run-tests` (#7715), after `jq: `.
const RUN_TESTS_UNSUPPORTED: &str =
    "--run-tests is not supported: succinctly jq does not run jq's test files";

pub fn run_jq(args: JqCommand) -> Result<i32> {
    let run = jq::with_value_depth_on_stack_floor(|| run_jq_on_stack_floor(args));
    // #7455: a regular file on standard input the run did not read to the end is left where jq's
    // reader would have left it.
    super::stdin_offset::restore();
    match run {
        // jq's own report and status for a write to standard output that failed, a closed descriptor included (#7214).
        Err(e) => match super::output::output_write_failure(&e) {
            Some(strerror) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "jq: error: writing output failed: {strerror}"
                );
                Ok(exit_codes::USAGE_ERROR)
            }
            None => Err(e),
        },
        ok => ok,
    }
}

/// The most element ids an array index holds before it samples the array
/// (`jq::set_array_index_cap`, #8354), for the tests that read arrays past it
/// without building millions of elements; unset, the library's own.
const ARRAY_INDEX_CAP_ENV: &str = "SUCCINCTLY_DEBUG_ARRAY_INDEX_CAP";

fn configure_array_index_cap() {
    if let Some(cap) = std::env::var_os(ARRAY_INDEX_CAP_ENV)
        .and_then(|value| value.to_str()?.trim().parse::<usize>().ok())
    {
        jq::set_array_index_cap(cap);
    }
}

fn run_jq_on_stack_floor(mut args: JqCommand) -> Result<i32> {
    // SIGPIPE as the process inherited it, as jq keeps it (#5547, #7732).
    super::sigpipe::restore_inherited();
    // A run starts with every file still to open (#6006): a thread that ran jq before must not
    // carry a missing file's stop into this run.
    FIRST_OPEN_FAILURE_AT.with(|first| first.set(None));
    // Nor may one carry a standard input that failed (#7126).
    INPUT_READ_FAILED.with(|failed| failed.set(false));
    // #7977: the call machine's switch, before anything decides a route.
    call_machine::configure();
    configure_array_index_cap();
    super::stdin_offset::start_run();
    silence_depth_guard_panic_line();
    args.resolve_positional_args();
    super::stdin_offset::set_run(
        stdin_items(&args),
        !args.null_input,
        &get_input_files(&args),
    );
    // The order only matters between two or more named flags: a command line with fewer builds no clap definition for it.
    // `parse_jq` has already read it off clap's matches (#7260); a `JqCommand` matched inside the whole `Cli` tree
    // (a global flag before `jq`) has not, and scans argv here.
    if args.named_order.is_empty()
        && (args.arg.len() + args.argjson.len() + args.slurpfile.len() + args.rawfile.len()) / 2
            >= 2
    {
        // The words' lossy text, which is all a scan of option shapes reads (`std::env::args` panics on
        // a word that is not UTF-8, #7426).
        let argv: Vec<String> = std::env::args_os()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        args.named_order = named_flag_order(&argv);
    }

    // Handle --version flag
    if args.version {
        println!(
            "succinctly jq - JSON processor [version {}]",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(exit_codes::SUCCESS);
    }

    // Handle --build-configuration flag
    if args.build_configuration {
        output::print_build_configuration("jq");
        return Ok(exit_codes::SUCCESS);
    }

    // Build evaluation context from arguments. A bad --argjson/--slurpfile/
    // --rawfile is jq's own usage error (exit 2, a single `jq: ...` line),
    // not the generic `anyhow`-reported exit 1 every other `Other` failure
    // here still takes (#3051).
    let context = match build_context(&mut args) {
        Ok(context) => context,
        Err(BuildContextError::Usage(message)) => {
            report_usage_error_bytes(&message);
            return Ok(exit_codes::USAGE_ERROR);
        }
        Err(BuildContextError::Other(e)) => return Err(e),
    };
    // Not freed, see the doc comment: giving back a 100 MB `--slurpfile` (millions of small
    // allocations) to a process about to end was a quarter of the run (#5673).
    let mut context = std::mem::ManuallyDrop::new(context);
    share_named_strings(&mut context);

    // jq's test-file runner is not implemented (#7715, docs/compliance/jq/limitations.md). jq
    // reaches the option after the named arguments before it, so their errors come first.
    if args.run_tests {
        report_usage_error(RUN_TESTS_UNSUPPORTED);
        return Ok(exit_codes::USAGE_ERROR);
    }

    // `-f` with no program file is jq 1.8.2's usage error (#7439), reached after the named
    // arguments are read, as jq reads them while it parses argv.
    if args.from_file && args.program_file.is_none() {
        eprint!("{}", jq_short_usage());
        return Ok(exit_codes::USAGE_ERROR);
    }

    // jq's `main.c` takes `.` for a missing program unless standard input and output are both
    // terminals, where it prints its usage and exits 2 instead of waiting for input there (#7462).
    // Short-circuit before calling `is_terminal()` when a program is already provided.
    if !(args.filter.is_some() || args.program_file.is_some())
        && no_program_is_a_usage_error(
            false,
            std::io::stdin().is_terminal(),
            std::io::stdout().is_terminal(),
        )
    {
        eprint!("{}", jq_short_usage());
        return Ok(exit_codes::USAGE_ERROR);
    }

    // Get the filter expression. An unreadable `-f`/`--from-file` file is
    // jq's own usage error (exit 2), so it gets the same two-arm treatment
    // as the build_context failure above -- mirror that match, don't drift
    // from it (#3098).
    let filter_str = match get_filter(&args) {
        Ok(filter_str) => filter_str,
        Err(BuildContextError::Usage(message)) => {
            report_usage_error_bytes(&message);
            return Ok(exit_codes::USAGE_ERROR);
        }
        Err(BuildContextError::Other(e)) => return Err(e),
    };

    // The main filter is parsed *twice* (#2395 -- see the re-parse below), and
    // the second result is the one that runs, so a drift between the two in
    // mode or extensions would be silent: the first parse's shape would simply
    // be discarded. One closure therefore owns that choice for both calls
    // rather than each spelling it out. It reproduces `jq::parse_program`'s own
    // defaults (`ParserMode::Jq`, extensions off -- `jq_extensions` is ignored
    // in jq mode regardless), which is what this call site used before the
    // second parse existed.
    let parse_filter = |extra: &BTreeSet<String>| {
        jq::parse_program_with_extra_shadowable_defs_all(
            &filter_str,
            jq::ParserMode::Jq,
            false,
            extra,
        )
    };

    // Parse the filter as a full program (with module directives).
    //
    // Returns the exit code rather than an `anyhow` error (#1473): a failed
    // parse is jq's compile error, exit 3, and routing it through `anyhow`
    // gave exit 1 *and* printed a second, stray `Error: compile error` line
    // from `main`'s own reporting. Both were confirmed live against jq 1.7.1,
    // which exits 3 with no such line. Nothing else distinguished this arm
    // from a resolution failure below, so the two now answer identically.
    let program = match parse_filter(&BTreeSet::new()) {
        // A program with no expression of its own -- empty, only a comment, or only
        // definitions and directives -- is a compile error in jq, not the identity (#5591). It
        // is raised right after the parse, so a `include "missing";` with no body reports only
        // this, never the module (jq 1.7.1: `Top-level program not given (try ".")`, one
        // error, exit 3).
        Ok(program) if !program.has_main_expr => {
            eprintln!("jq: error: Top-level program not given (try \".\")");
            eprintln!("jq: 1 compile error");
            return Ok(exit_codes::COMPILE_ERROR);
        }
        Ok(program) => program,
        Err(e) => {
            report_syntax_error(&e, &filter_str, "<top-level>");
            return Ok(exit_codes::COMPILE_ERROR);
        }
    };

    // Create module loader and process imports/includes only when the program
    // actually uses modules, `~/.jq` exists as a file, or the filter mentions
    // `modulemeta` / `get_search_list` / `get_jq_origin` / `get_prog_origin`.
    // In the overwhelmingly common case (a plain jq filter with no imports and
    // no `~/.jq` file), this avoids `current_dir()`, `canonicalize()`,
    // `library_dirs()`, and `ModuleLoader` allocation entirely.
    let needs_module_or_origin = !program.includes.is_empty()
        || !program.imports.is_empty()
        || filter_str.contains("modulemeta")
        || filter_str.contains("get_search_list")
        || filter_str.contains("get_jq_origin")
        || filter_str.contains("get_prog_origin")
        || std::env::var_os("HOME").is_some_and(|h| PathBuf::from(h).join(".jq").is_file());

    let (expr, module_loader) = if !needs_module_or_origin {
        let expr = if filter_str.contains("::") {
            rewrite_namespaced_calls(program.expr)
        } else {
            program.expr
        };
        (expr, None)
    } else {
        let program_ctx = program_context(&args);
        let mut module_loader = ModuleLoader::new_with_origins(
            &args.library_path,
            program_ctx.prog_origin.as_deref(),
            program_ctx.jq_origin.as_deref(),
        );
        jq::cli_context::set_program(program_ctx);
        let module_lib_dirs = module_loader.lib_dirs().to_vec();
        let module_lib_note = module_loader.default_note.clone();
        jq::cli_context::set_module_resolver(move |name| {
            module_meta_outcome(&module_lib_dirs, module_lib_note.as_deref(), name)
        });

        let module_def_names = match module_loader.unqualified_def_names(&program) {
            Ok(names) => names,
            Err(e) => {
                report_module_load_error(&e);
                return Ok(exit_codes::COMPILE_ERROR);
            }
        };
        let program = if module_def_names.is_empty() {
            program
        } else {
            parse_filter(&module_def_names).unwrap_or(program) // patchcov: coverage tolerate-line reason="unreachable: widening the shadow-candidate set never rejects a program the first parse accepted -- a newly covered name only wraps an already-successful dedicated parse, and a failing one would have propagated its error in the first parse too, so the retry budget is charged at the identical sites in both (#2395)"
        };

        let expr = match module_loader.process_program(&program) {
            Ok(expr) => expr,
            Err(e) => {
                report_module_load_error(&e);
                return Ok(exit_codes::COMPILE_ERROR);
            }
        };
        (expr, Some(module_loader))
    };

    // Build the $ARGS special variable, only for a program that uses it (#5713): the object
    // holds a handle on every named argument, and a `--rawfile` of 84 MB was copied into it for a
    // program that never reads `$ARGS`.
    let args_value = args_var_if_named(&expr, &context);

    // Substitute variables from context into the expression. `$ARGS` goes first: each variable is
    // substituted in a pass over the whole expression, and a container named argument becomes a
    // literal tree as large as the value, so a variable substituted after one walks all of it
    // (#5673).
    let mut all_vars: Vec<(&str, &OwnedValue)> = Vec::new();
    all_vars.extend(args_value.as_ref().map(|value| ("ARGS", value)));
    all_vars.extend(context.named.iter().map(|(k, v)| (k.as_str(), v)));

    // #7880: whether the run spells jq's label value is noted here, from the program as written
    // and (only for a program that raises with `error`) the argument values and the environment,
    // so that the route walk below does not read every string of the substituted program: a
    // `--rawfile` value is one of them.
    let sentinel_note =
        jq::path_mode::SentinelNote::of(&expr, all_vars.iter().map(|&(_, value)| value), || {
            // Lossy is enough: `__jq` is ASCII, and a replaced byte spells nothing.
            let spells = |text: &std::ffi::OsStr| {
                jq::path_mode::text_spells_sentinel(text.to_string_lossy().as_bytes())
            };
            std::env::vars_os().any(|(name, value)| spells(&name) || spells(&value))
        });

    // #8213: a named argument whose name a `?//` chain binds and reads in one of its own patterns'
    // keys is bound with an `as` around the program instead of substituted. jq gives the chain's
    // names one slot that those keys read, and a substituted literal would stand in its place
    // (`--arg x o '. as {a: $x, ($x): $v} ?// $z | $v'` read `"o"`, where jq reads the `.a` the
    // pattern stored). Bound, the name is a variable the call machine's router sees and binds.
    let mut expr = if all_vars.is_empty() {
        expr
    } else {
        let slot_names = jq::path_mode::alternation_slot_names(&expr);
        let (bound, all_vars): (Vec<_>, Vec<_>) = all_vars
            .into_iter()
            .partition(|(name, _)| slot_names.iter().any(|slot| slot == name));
        let mut expr = jq::substitute_named_args(&expr, all_vars);
        for (name, value) in bound.into_iter().rev() {
            let literal = jq::substitute_vars(&jq::Expr::Var(name.to_string()), [(name, value)]);
            expr = jq::Expr::As {
                expr: Box::new(literal),
                var: name.to_string(),
                body: Box::new(expr),
            };
        }
        expr
    };

    // #1473: resolve every function call against the `def`s, parameters and
    // builtins in scope at its position, exactly as real jq's compiler does —
    // before any input is read, unconditionally, and beyond the reach of any
    // `try`/`?` in the filter.
    //
    // Placed *after* `process_program`, which is what inlines
    // `include`/`import`/`~/.jq` definitions as `FuncDef` wrappers and rewrites
    // `ns::f` into a matching `FuncCall`; running it earlier would report every
    // module function as undefined. `substitute_vars` above substitutes
    // `OwnedValue`s, never sub-expressions, so it cannot introduce a call and
    // running after it rather than before is equivalent.
    //
    // #2734: `resolve_all` also rejects an unbound `$variable` reference at
    // this same compile stage, in the same walk -- real jq resolves `$name`
    // at compile time exactly like a function call (`$nope` alone is `jq: 1
    // compile error`, exit 3, zero output; `succinctly jq` previously let it
    // reach evaluation and error there instead, at exit 5, after any earlier
    // output had already been written). yq mode does not go through this
    // function at all (`yq_runner.rs` calls `resolve_func_calls`, the
    // call-only view) -- see that function's own doc comment for why: real
    // yq is fully permissive about unbound variables (#2981), the opposite
    // direction of divergence from what this fixes here.
    //
    // #3391: reduced to the errors jq itself reports -- one in the main body
    // hides every one in a `def` or call argument below it.
    let compile_errors = jq::resolve_all_jq(&mut expr);
    if !compile_errors.is_empty() {
        let loader = module_loader
            .unwrap_or_else(|| ModuleLoader::new_with_origins(&args.library_path, None, None));
        report_compile_errors(&compile_errors, &filter_str, &loader);
        return Ok(exit_codes::COMPILE_ERROR);
    }
    // #5233: a dynamic path target beside a succinctly extension the path-mode
    // interpreter does not run is refused once, at jq's compile-error status
    // (jq rejects the extension itself, `key/0 is not defined`), not once per
    // document by the evaluator entries, which refuse it too for the library.
    //
    // #7719: the evaluator entries ask for the program's route once per document; decide it once
    // for the run. `expr` stays where it is until this function returns.
    //
    // #7880: one walk of the program answers both.
    let _route_pin = match jq::path_mode::pin_route_noted(&expr, sentinel_note) {
        Ok(pin) => pin,
        Err(message) => {
            eprintln!("jq: error: {message}");
            eprintln!("jq: 1 compile error");
            return Ok(exit_codes::COMPILE_ERROR);
        }
    };
    let _anchor_scope = jq::pin_anchor_scope_jq(&expr);

    // Whether the filter references `input`/`inputs`/`input_line_number`
    // (#723), which decides below whether the shared input queue gets seeded
    // at all.
    //
    // Deliberately computed *here* rather than at the top of this function:
    // it must see the expanded tree. `module_loader.process_program` above is
    // what inlines a `-L`/`import`/`include`-loaded module body, so a call
    // that exists only inside an imported module's own function -- never
    // spelled out in `filter_str` -- becomes visible only at this point. The
    // substring scan of `filter_str` this replaced missed exactly that case,
    // and the miss was not benign: the unseeded queue made every document
    // report spurious exhaustion (#1309, oracle-confirmed against jq 1.7.1).
    //
    // `substitute_vars` cannot introduce one of these builtins -- it
    // substitutes `OwnedValue`s, not sub-expressions -- so walking after it
    // rather than immediately after `process_program` is equivalent, and
    // keeps this to a single `expr` binding.
    //
    // Exact in both directions now, where the substring scan over-reported as
    // well as under-reported: `.input`, `.inputs` and an `"input"` string
    // literal no longer force the non-lazy read path.
    //
    // #5498: a plain `--stream` walk (no `-n`, no `-s`) reads its events through the same queue, from
    // the stream reader, so it holds neither the document nor its event list; the driver loop pops
    // them as `input` does. `-n` has no input of its own, so it reads only if the program does.
    // So this is "reads through the queue", not "calls `input`": the reader's seeding in
    // `get_inputs` checks `stream_walk_by_reader` itself, so a caller cannot send a plain walk down
    // the document parse by mistake (`stream_walk_by_reader_agrees_with_get_inputs_5498`).
    // `program_reads_inputs` is that meaning alone; the lazy route's gate below keeps it, so that
    // a clean `--seq` stream still takes #5674's route.
    // #7571: so does a plain `--stream-errors` walk, whose faults are events like any other.
    let program_reads_inputs = jq::walk::uses_input_builtins(&expr) || walk_by_stream_reader(&args);
    // #6147: a `--seq` run reads through the queue whatever the program is, so that the reader's
    // faults come out in order with the values, as jq's main loop meets them. A clean stream has
    // no fault to order and is taken off the queue again by #5674's probe.
    let uses_input_builtins = program_reads_inputs || seq_faults_by_queue(&args);
    PROGRAM_READS_INPUTS.with(|reads| reads.set(program_reads_inputs));
    PROGRAM_PULLS_INPUTS.with(|pulls| pulls.set(jq::walk::pulls_inputs(&expr)));
    PROGRAM_HALTS.with(|halts| halts.set(jq::walk::can_halt(&expr)));
    let uses_cursor_metadata = jq::walk::uses_cursor_metadata_builtins(&expr);
    // #7859: whether a construction's argument may have an effect is a property of the program
    // text, asked here once for the whole run instead of per record of every construction.
    let _program_effects = jq::enter_program_effects_scope(&expr);

    // Configure output
    let output_config = OutputConfig::from_args(&args);
    // #6598: `-R` takes over from `--seq` on input, so past the output's RS what jq reads is
    // `-R`'s alone. Every input-side `args.seq` test then sees the `-R` route, rather than each
    // one having to exclude `args.raw_input` itself. From here `args.seq` means "reads as `--seq`";
    // the output's RS framing is `output_config.seq`, taken above, so output code must read that.
    // #6616: so do `--stream` and `--stream-errors`, which jq's JSON parser reads and `-R` bypasses.
    if args.raw_input {
        args.seq = false;
        args.stream = false;
        args.stream_errors = false;
    }

    // #5553, #5558: jq writes the line `debug`/`debug(msg)` send to stderr with its dump options
    // minus the indent flags, so `-C` colors it and `-S`/`-a` sort and escape it. Without any of
    // the three the library's own compact rendering is already that line.
    if output_config.color_output || output_config.sort_keys || output_config.ascii_output {
        let colored = output_config.color_output;
        let scheme = output_config.color_scheme.clone();
        let (sort_keys, ascii, convention) = (
            output_config.sort_keys,
            output_config.ascii_output,
            output_config.convention,
        );
        succinctly::jq::set_debug_line_renderer(move |line| {
            let opts = JsonFormatOpts {
                indent: "",
                compact: true,
                sort_keys,
                ascii,
                convention,
                json_sourced: false,
                mark_nan_for_color: colored,
            };
            let text = output::format_json(line, &opts);
            if colored {
                output::colorize_json(&text, &scheme)
            } else {
                text
            }
        });
    }

    // #1576: the jq-side M2 fast path -- `can_use_m2_streaming` (shared
    // with `yq_runner.rs`, `m2_gate.rs`) is the AST-shape half of the gate;
    // the flag exclusions below are its own, scoped narrower than yq's for
    // this first slice. `-S`/color/ascii/`--unbuffered` aren't excluded
    // because the underlying writer can't do them (it can: `JsonCursor`'s
    // new writer honors `sort_keys`, and `-C`/`-a`/`--unbuffered` are
    // orthogonal) -- they're excluded because this path only ever runs
    // nested inside `can_use_lazy_path`'s own file-reading loop below,
    // which already excludes `sort_keys`/`color_output`/`ascii_output` for
    // reasons unrelated to this issue; breaking those out into their own
    // top-level branch (duplicating that loop's file/multi-document/
    // line-counting machinery) is a well-scoped, low-risk follow-up rather
    // than something this change needs to do in one PR. `-r`/`-j`/
    // `--raw-output0` are excluded because no M2 JSON streamer here
    // implements raw-string unquoting, matching `yq_runner.rs`'s own
    // identical exclusion (#1715); `--unbuffered` because this path's own
    // per-document write doesn't replicate `write_terminator`'s per-value
    // flush. Named variables (`--arg`/`--argjson`) are excluded because
    // `eval_with_cursor` only takes an expression and a cursor, with no
    // variable-binding context threaded through the way the DOM path's
    // `context.named` machinery provides.
    //
    // `m2_json_fallback_safe` narrows `can_use_m2_streaming`'s own AST
    // whitelist further, jq-only (yq's own gate in `yq_runner.rs` is
    // unaffected): only an expression guaranteed to produce *at most one*
    // top-level result may take this path, because `evaluate_m2_fast_path`
    // falls back to the general path on any detected malformation rather
    // than trying to replicate jq's own issue-by-issue-tuned malformed-
    // input behavior (see that function's own doc comment) -- safe only
    // when nothing has been written to `out` yet for *this* document. For
    // `.[]`/`Iterate` (excluded here) or `select` with a fan-out `cond`
    // (also excluded, conservatively), a later result's failure could
    // follow already-written earlier ones, and falling back would
    // duplicate them.
    // #2662: `evaluate_m2_fast_path` takes `sort_keys` directly -- its
    // handling was already correct, just newly *exercised* here for the
    // first time, since `sort_keys` could never reach this gate before
    // (the outer `can_use_lazy_path` excluded it outright). It has no
    // `ascii` handling of its own, though: `ascii_output` routes to the
    // general lazy path below instead, which applies it by materializing the
    // one output value and reusing `format_json`'s existing `ascii` option
    // (see `write_output_jq_value`'s own comment on that branch). `-C` takes
    // this path for a result that is one cursor, colored as it is written
    // (#5415, see the call below).
    let can_json_fast_path = can_use_m2_streaming(&expr)
        && m2_json_fallback_safe(&expr)
        && !m2_has_stderr_effect(&expr)
        && !m2_has_recurse_cond(&expr)
        && !output_config.raw_output
        && !output_config.join_output
        && !output_config.raw_output0
        && !output_config.unbuffered
        && !output_config.ascii_output
        // #5674: the streamer writes no RS before a record, which `--seq` input reaching this
        // route has to see.
        && !output_config.seq
        // #7605: the streamer's width 0 is `-c`'s layout (`IndentSpec::is_compact`), and jq 1.8
        // prints `--indent 0` with newlines and no indentation, which it has no spelling for.
        && !output_config.indents_by_zero()
        && context.named.is_empty();

    // Indent width/unit for the fast path's streamer -- built directly from
    // `args`, not `output_config.indent_string` (a pre-rendered string),
    // mirroring `yq_runner.rs`'s own M2 setup and its own reasoning: a
    // streamer needs the semantic width/unit pair, not rendered text.
    // Priority matches `OutputConfig::from_args`'s `indent_string`
    // construction exactly (tab > explicit `--indent N` > `-c` > default 2).
    let json_indent = if args.uses_tab_indent() {
        IndentSpec {
            width: 1,
            unit: '\t',
        }
    } else if let Some(n) = args.indent {
        IndentSpec::spaces(n as usize)
    } else if args.compact_output {
        IndentSpec::COMPACT
    } else {
        IndentSpec::spaces(2)
    };
    // #2874: was this same two-way derive-from-bool, one of the four
    // independent encodings of the axis. `OutputConfig::from_args` now owns
    // the decision (including the #2209 `JqPreserveInput`-never-`Preserve`
    // rule, recorded there) and this site just reads it.
    let json_numbers = output_config.convention;

    // Set up output writer (64 KiB matches typical OS pipe buffer size and cuts
    // write(2) syscalls 8x on large outputs; `--unbuffered` still flushes per record).
    let mut out = LoudFlushWriter::with_capacity(64 * 1024, super::output::JqStdout::new());
    // One record's rendered body and container validation stacks, reused across records (#3265).
    let mut record_scratch = Vec::new();
    let mut field_scratch: Vec<PreparedField> = Vec::new();
    let mut array_scratch: Vec<(usize, usize)> = Vec::new();

    // Track last output for exit status: the current top-level input's, and
    // what the inputs before it left behind (#5471).
    let mut last_output: Option<OwnedValue> = None;
    let mut had_output = false;
    let mut finished = FinishedInputs::default();
    // Uncaught evaluation errors. Evaluation continues past one (as jq does),
    // so the failure is remembered here, and `jq_exit_code` turns the ones its
    // `--on-error` mode counts into exit 5 (#355, #5471).
    let mut sink = ErrorSink::default();
    sink.set_halt_negative_as_abs(args.exit_status);
    // An input file jq could not open is reported and skipped, and the run then exits 2
    // whatever else happened (#5472).
    let mut open_failed = false;

    // Validate DSV delimiter if provided
    if let Some(delim) = args.input_dsv {
        validate_dsv_delimiter(delim)?;
    }

    // Streaming DSV path: process DSV without materializing all rows into memory.
    // This uses the DSV cursor to iterate rows and writes JSON arrays directly to output.
    // Memory usage: file bytes + DSV index (~3-4% overhead) + small output buffer.
    if let Some(delimiter) = args.input_dsv {
        if !args.slurp && !args.null_input && !uses_input_builtins {
            // Streaming mode: process each row independently
            let files = get_input_files(&args);
            let (files, mut raw_inputs, failures) = if files.is_empty() {
                (files, vec![read_stdin_bytes()?], Vec::new())
            } else {
                read_input_files(&files, false, false)
            };
            join_dsv_records_across_files(&mut raw_inputs, dsv_config(delimiter).quote_char);
            // #6585: as `-R`'s main loop does (#6531), a file that did not open is reported when
            // the row read from past it is reached, and the loop ends after that one row, so a
            // failure past the file that row comes from is never reached. `--validate` does not
            // read DSV and keeps reporting every failure up front.
            let mut failures = failures;
            if args.validate {
                report_open_failures(&failures, &mut open_failed);
                failures.clear();
            } else {
                let reached = open_failures_reached(&failures, &raw_inputs, &args, true).len();
                failures.truncate(reached);
            }
            if let Some(&(at, _)) = failures.first() {
                note_open_failure_at(at);
            }
            // Nothing is pending on the common run, which pays nothing per row for it.
            let pending_failures = !failures.is_empty();
            defer_open_failures(failures, false);
            let mut ended_early = false;
            // `input_filename` on this route too (#3046 review), named after the files that
            // opened: `raw_inputs`' indexes are its source tags (#5472).
            jq::cli_context::set_input_names(input_names(&files));

            'files: for (file_idx, raw) in raw_inputs.into_iter().enumerate() {
                if stopped(args.on_error, &sink) {
                    ended_early = true;
                    break;
                }
                jq::cli_context::set_current_source(u32::try_from(file_idx).ok());
                let file = files.get(file_idx).map(|p| input_display_name(p));

                // Build DSV index (memory-efficient with SIMD)
                let config = dsv_config(delimiter);
                let index = build_dsv_index(&raw, &config);

                // Stream rows using the cursor - no materialization of all rows
                let mut rows = DsvRows::new(&raw, &index).enumerate().peekable();
                let mut dsv_door = DoorMemory::default();
                // #6669: a record still open at the end of the last file that opened (the join
                // has moved any other forward) asks for the next file, so reading it reaches
                // every failure behind it, as `-R`'s line with no newline does.
                let open_tail = pending_failures
                    && open_dsv_record_start(&raw, dsv_config(delimiter).quote_char).is_some();

                while let Some((row_idx, row)) = rows.next() {
                    // #6585: a file that did not open is reported before the first row read from
                    // past it.
                    if pending_failures && row_idx == 0 {
                        report_reached_open_failures(u32::try_from(file_idx).ok(), false);
                    }
                    if open_tail && rows.peek().is_none() {
                        report_reached_open_failures(None, false);
                    }
                    // Each row is one top-level input.
                    if !finished.next_input(
                        args.on_error,
                        &mut sink,
                        &mut had_output,
                        &mut last_output,
                    ) {
                        ended_early = true;
                        break 'files;
                    }
                    // One row per line, so the row index is the line. Approximate
                    // for fields containing an embedded newline; jq has no DSV
                    // input mode, so there is no oracle to match here anyway.
                    // This path is gated on `!uses_input_builtins`, so nothing
                    // here can move the shared queue's position: fixed.
                    let at = ErrorAt::Fixed(InputLocation::at(file.as_deref(), row_idx + 1));
                    // Build JSON array for this row and write directly
                    let fields: Vec<OwnedValue> = row
                        .fields()
                        .map(|field| {
                            let field_str = strip_quotes_and_decode(field);
                            OwnedValue::String(field_str.into())
                        })
                        .collect();

                    let row_value = OwnedValue::array_from(fields);

                    // Evaluate expression on this row, streaming (#1653):
                    // each output must reach stdout before the next one is
                    // evaluated, or a mid-stream `debug`/`stderr`/`error`
                    // side effect lands ahead of output that preceded it.
                    // The row is already an OwnedValue array with no JSON
                    // source text, so evaluate it directly on the owned route
                    // whenever the owned evaluator answers the program without
                    // re-indexing, backing off via `dsv_door` otherwise.
                    let dsv_route = if !uses_cursor_metadata && dsv_door.is_open() {
                        OwnedRoute::WhereAnswered
                    } else {
                        OwnedRoute::Off
                    };
                    let outcome = evaluate_input_streaming_via(
                        &row_value,
                        &expr,
                        &context,
                        &at,
                        &mut sink,
                        &output_config,
                        dsv_route,
                        &mut |sink, result| {
                            had_output = true;
                            let stop = route_write_error(
                                sink,
                                &mut out,
                                || at.resolve(),
                                |o| write_output_owned_value(o, &result, &output_config),
                            )?;
                            if !stop {
                                observe_exit_status(args.exit_status, &mut last_output, || {
                                    result.is_truthy()
                                });
                            }
                            Ok(!stop)
                        },
                    )?;
                    dsv_door.note(outcome);
                    // halt/halt_error (#791) outranks everything else,
                    // including remaining rows/files still to process.
                    if let Some(code) = sink.halted() {
                        out.flush()?;
                        return Ok(halt_exit_code(code, open_failed));
                    }
                    // row_value is dropped here, freeing memory for this row
                    // #6585: jq's main loop reads no further input once its reader has read from a
                    // file past one that did not open; the row that took it there is processed.
                    if pending_failures && source_is_past_open_failure(u32::try_from(file_idx).ok())
                    {
                        ended_early = true;
                        break 'files;
                    }
                }
            }

            // #6585: the files past the last row, which the reader asks for when it finds none.
            if !ended_early && !stopped(args.on_error, &sink) {
                report_reached_open_failures(None, false);
            }
            out.flush()?;
            return Ok(jq_exit_code(
                &args,
                &sink,
                finished,
                had_output,
                last_output,
                open_failed,
            ));
        }
        // Fall through to original path for slurp mode
    }

    // The lazy path preserves number formatting and uses less memory.
    // It's available when:
    // - Not using features that require serde_json parsing (raw_input, seq input, dsv).
    //   `--slurp` is no longer one of them (#2847, see below).
    // - Not using input/inputs/input_line_number (#723): those need the
    //   "original" path's own already-materialized Vec<OwnedValue> to share
    //   with the shared input queue below; the lazy path never builds one.
    // Both the jq convention (reformatting numbers) and preserve mode (keeping original formatting)
    // use the lazy path for correctness.
    //
    // #2662: `sort_keys`/`color_output`/`ascii_output` used to be excluded
    // here too, sending every `-S`/`-C`/`-a` invocation to the
    // materializing path below (which validates the whole document before
    // the filter runs, #2103's own divergence from the default route).
    // None of the three actually need materialization of the *input*:
    // `write_output_jq_value` materializes just the one *output* value
    // when any of the three is set, reusing `format_json`'s existing
    // `sort_keys`/`ascii`/color options (already correct on the
    // pre-existing DOM route) rather than a separate streaming-writer
    // mechanism -- unlike `yq_runner.rs`'s own `AsciiEscapeWriter`
    // wrapping (#1700) for its M2 streamers, which this file does not use
    // at all (`print_json`'s `Out` is bound to `std::io::Write`, not the
    // `core::fmt::Write` `AsciiEscapeWriter` implements, so reusing it here
    // would need its own adapter -- not attempted by this change).
    //
    // #2847: `--slurp` joined them. It used to build the whole `Vec<OwnedValue>`
    // here too (`get_inputs`), so `-s '1+1'` on a malformed member exited 5
    // and paid the full DOM where the default route answered `2`. The lazy
    // route now indexes one synthesized `[v1,v2,...]` buffer instead
    // (`slurp_documents`). `-n -s` is still excluded by the `!args.null_input`
    // test below, and `-R`/`--seq`/DSV `-s` stay on the materializing path.
    //
    // #5674: `--seq` input joins them when the stream is clean, whatever the program (see
    // [`seq_plain_json_inputs`]): the records are then a plain JSON stream, and reading them as
    // one skips the per-record index the materializing route builds.
    // Everything but `--seq` itself that the lazy route requires, named once so the probe below
    // and the route's own gate cannot drift apart.
    let lazy_route_open = !args.raw_input
        && args.input_dsv.is_none()
        && !args.stream // the program reads tostream events, not documents (#4397)
        && !args.stream_errors // ... read by jq's own streaming parser (#5474)
        && !program_reads_inputs; // not `uses_input_builtins`: a clean `--seq` stream has no fault to queue (#6147)

    // #7082: a lone regular file of RFC 7464's own framing is read a window at a time, as the plain
    // route reads its file (#6920), so the run holds a window where it held the file; #7164: a pipe
    // too, up to its first record that is not that framing; #7322: and past such a record, when
    // plain records follow it.
    // #7775: a main loop that can halt over a pipe is walked as it is read (`walked_seq_sources`), so it
    // answers at the record it halts on, as jq does, where the windows wait for 4 MiB or the pipe's end.
    let halting_stdin = args.seq && lazy_route_open && halting_seq_stdin(&args);
    let mut seq_windowed = if args.seq && lazy_route_open && !halting_stdin {
        windowed_seq_file(&args)
    } else {
        None
    };
    let mut seq_plain: Option<PreparedInputs> = if args.seq
        && lazy_route_open
        && !halting_stdin
        && seq_windowed.is_none()
        && !args.validate
        && !args.null_input
    {
        seq_plain_json_inputs(&args)?
    } else {
        None
    };
    // `--seq` input otherwise parses differently.
    let can_use_lazy_path =
        lazy_route_open && (!args.seq || seq_plain.is_some() || seq_windowed.is_some());

    // #7164: a `--seq` pipe whose windows ended at a record that is not plain hands the rest of its
    // stream to the materializing path below, which the run goes on to once they are out.
    let mut seq_tail_handed_on = false;
    let lazy_path_taken = can_use_lazy_path && !args.null_input;
    if lazy_path_taken {
        // Lazy path: read files as raw bytes and process directly
        // This preserves original number formatting like "4e4"
        // #6920: regular files are read a window at a time (#7024: several, as the one stream jq reads),
        // so the run holds a window of them where it held the whole files; the loop below then has an
        // empty buffer for each file and is handed their windows.
        let mut windowed: Option<window::WindowedFiles> = None;
        let mut reread: Option<std::rc::Rc<window::Reread>> = None;
        let (files, mut raw_inputs, mut failures) = match seq_plain.take() {
            Some(prepared) => prepared,
            None => match seq_windowed.take().or_else(|| windowed_plain_file(&args)) {
                Some((files, reader, again)) => {
                    window::note_route(if args.seq { "seq" } else { "plain" });
                    windowed = Some(reader);
                    reread = Some(again);
                    // One empty buffer for each file: the windows are what the loop reads, and the
                    // files after the one it is at are all empty to the check for the last value.
                    let buffers = vec![Vec::new(); files.len().max(1)];
                    (files, buffers, Vec::new())
                }
                None => {
                    let files = get_input_files(&args);
                    if files.is_empty() {
                        (files, vec![read_stdin_bytes()?], Vec::new())
                    } else {
                        // #7478: a named pipe the windowed gate read and found short hands its
                        // bytes on here, since it gives them once.
                        take_named_pushback(&files).unwrap_or_else(|| {
                            read_input_files(&files, false, stops_at_broken_mark(&args))
                        })
                    }
                }
            },
        };
        // A slurp reads every file in the one fetch that meets the first failure, so it
        // reports them all up front and cuts nothing. Otherwise jq reports a file when its
        // reader gets there, which the loop below does too (#5472).
        let mut stop_at = failures.first().map(|(at, _)| *at).filter(|_| !args.slurp);
        // #7024: the files of a long list that did not open when the windowed reader reached them,
        // until the run is past them.
        let mut noted: Vec<(usize, InputFileOpenError)> = Vec::new();
        if args.slurp {
            // #7754, #7755: jq's slurp ends at the first fault of the text, which its main loop
            // reports as a parse error, after the files its reader met before it: the program
            // never runs. The scan that places the failures has found that fault, so it is
            // reported as jq reports it, whatever the program would have read of the array (the
            // lazy slurp of #2847 reads only that, so `-s length` printed `2` and exited 0 with a
            // file that did not open after `[1,x]`, and a directory in the list read the members
            // a fault after it as its own error). A fault at the end of the text is the slurp's
            // own (#6004), and a run with no failure is not scanned (#7176).
            // `--seq` reads its records with its own reader, and `--validate` checks each file.
            let scanned = !failures.is_empty() && !args.validate && !args.seq;
            let fault = scanned.then(|| first_stream_fault(&raw_inputs)).flatten();
            // The failures [`open_failures_reached`] names, from the one scan.
            let reached = match fault {
                Some((file, false)) => failures.iter().take_while(|&&(at, _)| at <= file).count(),
                _ if scanned => failures.len(),
                _ => open_failures_reached(&failures, &raw_inputs, &args, false).len(),
            };
            report_open_failures(&failures[..reached], &mut open_failed);
            if let Some((_, false)) = fault {
                if let Some(message) = jq::jq_stream_fault(past_stream_bom(&raw_inputs), 1, 0) {
                    sink.report_parse_error(&message);
                    return Ok(halt_exit_code(DiagStyle::Jq.error_exit_code(), open_failed));
                }
            }
        }
        let mut next_failure = if args.slurp { failures.len() } else { 0 };
        let mut run_stopped = false;
        // `input_filename`'s names for this route's source tags, which are the
        // indexes into `raw_inputs` below (#3046). Only the files that opened have a tag, so
        // the names are taken after the ones that did not are dropped (#5472).
        // #6480: a slurp reads to the end, which leaves jq's reader at a last file that did not
        // open, so the slurped document answers for that file, at line 0, from one more source.
        let tail_name = unopened_tail_name(&failures, files.len());
        let slurp_tail = tail_name.clone().filter(|_| args.slurp);
        // #6480: the same for a last value that completes only at the end of the input: jq's parser
        // asks for more before it is complete, which reaches the missing file.
        let value_tail = tail_name
            .clone()
            .filter(|_| !args.slurp && last_value_reaches_end(&raw_inputs, &args));
        // #6683: and a directory given last, which has a source of its own and so no tail name:
        // the same last value is read on into it, so the read counts the failure, `halt` or
        // `halt_error` after that value included (jq exits 2 for it, not the halt's status).
        let value_dir_tail = !args.slurp
            && ends_in_last_directory(&failures)
            && last_value_reaches_end(&raw_inputs, &args);
        // With no file open, the tail is the only source: there is no stdin entry before it.
        let names = match &tail_name {
            Some(tail) => {
                let mut names: Vec<Option<String>> =
                    files.iter().map(|p| Some(input_display_name(p))).collect();
                names.push(Some(tail.clone()));
                names
            }
            None => input_names(&files),
        };
        jq::cli_context::set_input_names(names);
        // ADR-0033 step 6 (#7987): plain JSON read whole enters jq's reader model on a trigger and
        // hands back at the next sync point ([`model_default`]). Not `--slurp`, `--seq` or
        // `--validate`, whose readers are other steps', a window at a time (step 7), or with a file
        // that did not open, whose report the reads place. (No closure is added to this function for
        // the model: the link order names them by number.)
        let model_as_read = if windowed.is_none()
            && !args.slurp
            && !args.seq
            && !args.validate
            && failures.is_empty()
        {
            Some(model_default::AsRead::of(&raw_inputs))
        } else {
            None
        };
        // #7987 step 7: the windowed route feeds jq's reader model the windows it holds.
        let window_model_on = windowed.is_some() && !args.slurp && !args.seq && !args.validate;
        // #5291: jq skips a BOM at the start of its input, `--validate` included.
        let bom_cuts = strip_leading_json_bom(raw_inputs.iter_mut());
        // #4305: see [`stitch_json_file_seams`]. Not under `--validate`, which is strict per file.
        let mut seams = if args.validate {
            Vec::new()
        } else {
            stitch_json_file_seams(raw_inputs.iter_mut(), false, false, &bom_cuts)
        };
        note_bom_leads(&mut seams, &bom_cuts, raw_inputs.len());
        // Not `map`: a closure here would renumber this function's later ones (the link order).
        #[allow(clippy::manual_map)]
        let mut model = match model_as_read {
            Some(as_read) => Some(model_default::DefaultModel::new(as_read, &bom_cuts)),
            None => None,
        };
        // Substitution is skipped under `--validate` so the strict validator
        // in the loop below still sees the *original* bytes (#1247).
        // Substituting first silently repaired a non-UTF-8 document, leaving
        // the one check `--validate` exists to perform with nothing to find:
        // `sjq --validate` exited 0 where `succinctly json validate` on the
        // same file still exits 1. Nothing is lost by skipping it here --
        // any document that would have been substituted is a document
        // `validate_json_input` rejects.
        // #5964: jq's parser counts the bytes as read, so a message that names where it stopped
        // is worded over the originals of the files the substitution changed.
        let (raw_inputs, originals): (Vec<Vec<u8>>, Vec<Option<LossySource>>) = if args.validate {
            (raw_inputs, Vec::new())
        } else {
            raw_inputs
                .into_iter()
                .enumerate()
                .map(|(index, raw)| utf8_lossy_document(raw, seams.get_mut(index)))
                .unzip()
        };

        // #2847: `--slurp` replaces the per-file documents with the single
        // synthesized array, evaluated once below. Everything the per-file
        // loop derives from a file (its name, its source tag, the line a
        // diagnostic names) is carried here instead, since the one document
        // no longer belongs to any single file.
        let (raw_inputs, slurped) = if args.slurp {
            match slurp_documents(raw_inputs, &originals, &files, args.validate, &seams) {
                Ok(mut slurped) => (vec![std::mem::take(&mut slurped.combined)], Some(slurped)),
                // `--validate` already printed its own report.
                Err(SlurpFailure::Validation(exit_code)) => return Ok(exit_code),
                // #6476: a file that did not open makes the run exit 2 after any of these faults.
                Err(SlurpFailure::DepthLimit(message)) => {
                    sink.report_parse_error(
                        message
                            .as_deref()
                            .unwrap_or("Exceeds depth limit for parsing"),
                    );
                    return Ok(halt_exit_code(DiagStyle::Jq.error_exit_code(), open_failed));
                }
                // Line 0 of the first file, where `get_inputs` has always
                // named a `--slurp` stream it could not finish splitting: the
                // one combined value has no document position of its own.
                Err(SlurpFailure::Unsplittable(Some(message))) => {
                    sink.report_parse_error(&message);
                    return Ok(halt_exit_code(DiagStyle::Jq.error_exit_code(), open_failed));
                }
                // patchcov: coverage tolerate reason="defensive: the splitter stops only at a fault jq's parser also meets, so `slurp_fault` names one; kept so a disagreement between them prints the old line-0 message rather than none (#5555)"
                Err(SlurpFailure::Unsplittable(None)) => {
                    let file = files.first().map(|p| input_display_name(p));
                    sink.report(
                        DiagStyle::Jq,
                        &EvalError::new("Invalid JSON text"),
                        &InputLocation::at(file.as_deref(), 0),
                    );
                    return Ok(halt_exit_code(DiagStyle::Jq.error_exit_code(), open_failed));
                } // patchcov: coverage end
            }
        } else {
            (raw_inputs, None)
        };
        // #5576: a malformed member this route meets when the filter reads it is worded as jq's
        // parser words it, from the stream's first fault. The buffers are shared with the loop
        // below, not copied; a slurped stream's are gone, so it is read again from its files.
        let raw_inputs = std::rc::Rc::new(raw_inputs);
        // A slurped stream is one buffer now, and its fault is read again from the files.
        let originals = std::rc::Rc::new(if slurped.is_some() {
            Vec::new()
        } else {
            originals
        });
        sink.set_stream_fault(match (&slurped, &reread) {
            // #6920: the text before a window is gone, so the fault is read again from the file.
            (None, Some(reread)) => {
                let reread = std::rc::Rc::clone(reread);
                StreamFault::new(move || reread.stream_fault())
            }
            (None, None) => {
                let raw_inputs = std::rc::Rc::clone(&raw_inputs);
                let originals = std::rc::Rc::clone(&originals);
                // #7987: jq's first fault, from the reader model where the run reads with it.
                let facts = model.as_ref().map(model_default::DefaultModel::facts);
                StreamFault::new(move || match &facts {
                    Some(facts) => facts.first_fault(&raw_inputs, &originals),
                    None => jq::jq_stream_fault(parser_chunks(&raw_inputs, &originals), 1, 0),
                })
            }
            (Some(_), _) => {
                let files = files.clone();
                StreamFault::new(move || reread_stream_fault(&files))
            }
        });

        // Check if we can use the identity fast path (raw bytes output, no materialization)
        let use_identity_fast_path = expr.is_identity() && output_config.can_use_raw_identity();
        // #1653 introduced streaming, gated so only a cursor-transparent
        // filter took it; #2103 dropped the gate, so every M2 filter streams
        // unconditionally now. That means a filter validates only what it
        // reads: `1+1` on a malformed document answers `2` at exit 0 where
        // jq 1.7.1 exits 5. See "Every M2 filter streams" in
        // `docs/compliance/jq/limitations.md` for the full list of affected
        // rows and the reasoning, and `scripts/jq-m2-streaming-sweep.sh` for
        // the sweep that measures them.

        // A seam belongs to the file at its position; a lookup that missed would count that
        // file's lines as #4305 left them (#4316).
        let seams_align = seams.is_empty() || seams.len() == raw_inputs.len();
        debug_assert!(slurped.is_some() || seams_align);
        let mut whole_files = raw_inputs.iter().enumerate();
        // #7332: where the last value of the run or of a window leaves its index (see `RunIndex`); the
        // one left when the loop ends is forgotten below, unless the run goes on.
        let mut held_index: Option<JsonIndex> = None;
        // #7697: likewise the document a program the path-mode interpreter runs had as its tree,
        // which that run would otherwise take apart (see `jq::path_mode::kept_document`), unless
        // the program can walk it with `..` (which frees the tree as it walks it) or mutates
        // containers in place (#8358: holding a second handle on the root keeps every container's
        // refcount at 2 and forces copy-on-write copies of every mutated container).
        let keeps_document = matches!(
            jq::path_mode::route(&expr),
            jq::path_mode::Route::Interpreter
        ) && !jq::path_mode::walks_recursively(&expr)
            && !jq::path_mode::mutates_document(&expr);
        let mut held_document: Option<OwnedValue> = None;
        let uses_cursor_metadata = jq::walk::uses_cursor_metadata_builtins(&expr);
        let mut primary_batch_limit = LAZY_BATCH_FIRST_BYTES;
        'files: loop {
            // The next file's text, or for a windowed file its next window with the documents the
            // window holds (#6920): the splitter already ran over it, and `lines_before` line
            // breaks and `window_substituted` come with it.
            let (
                idx,
                raw,
                window_split,
                lines_before,
                window_substituted,
                window_place,
                notes,
                window_edits,
                window_model,
            ) = match windowed.as_mut() {
                Some(reader) => match reader.next_window_noting(&mut |at, failure| {
                    noted.push((at, failure));
                }) {
                    Ok(Some((idx, next))) => (
                        idx,
                        next.raw,
                        Some((next.values, next.split_error)),
                        next.lines_before,
                        next.substituted,
                        Some((next.seam, next.origin)),
                        next.notes,
                        next.edits,
                        Some(next.model),
                    ),
                    Ok(None) => break,
                    // patchcov: coverage tolerate reason="untestable: a read that fails after the file opened"
                    Err(error) => {
                        report_input_read_failure(&error);
                        break;
                    } // patchcov: coverage end
                },
                None => match whole_files.next() {
                    Some((idx, raw)) => (
                        idx,
                        raw.as_slice(),
                        None,
                        0,
                        false,
                        None,
                        Vec::new(),
                        Vec::new(),
                        None,
                    ),
                    None => break,
                },
            };
            // #7332: the next window is here, so the last index of the one before it is given back,
            // and its last document (#7697).
            held_index = None;
            held_document = None;
            // #7024: a file of a long list that did not open when the windowed reader reached it is
            // one jq's reader meets once the run is past it, as a file the whole-file route could not
            // open is: up to this window's file, and, for a window that ends in a fault, only before
            // the file the fault lies in, since the reader read on for the document's end and jq's
            // stops at the fault. Once met, it is reported below and the run ends after the next
            // value (`stop_at`).
            if !noted.is_empty() {
                // A fault whose file the second read cannot tell (it declined a file replaced since)
                // meets none of them: jq's reader may have stopped before any.
                let fault_at = match (&window_split, &reread) {
                    (Some((_, Some(_))), Some(reread)) => Some(reread.fault_source().unwrap_or(0)),
                    _ => None,
                };
                let met = noted
                    .iter()
                    .take_while(|(at, _)| *at <= idx && fault_at.is_none_or(|fault| *at < fault))
                    .count();
                for (at, failure) in noted.drain(..met) {
                    stop_at.get_or_insert(at);
                    failures.push((at, failure));
                }
            }
            // The files that would not open before this one, reported now: jq's reader meets
            // them as it moves on to this file (#5472).
            while let Some((_, e)) = failures.get(next_failure).filter(|(at, _)| *at <= idx) {
                report_unopenable_input(e, &mut open_failed);
                next_failure += 1;
            }
            // The slurped document answers for the last file (`input_filename`,
            // and the file a diagnostic names), as the materializing route's
            // `InputLocations::single` always did.
            let source = match (&slurped, &slurp_tail) {
                (Some(_), Some(_)) => files.len(),
                (Some(s), None) => s.last_source,
                (None, _) => idx,
            };
            jq::cli_context::set_current_source(u32::try_from(source).ok());
            let filename: Option<String> = match &slurp_tail {
                Some(tail) if slurped.is_some() => Some(tail.clone()),
                _ => files.get(source).map(|p| input_display_name(p)),
            };
            // Validate JSON if --validate flag is set. Under `--slurp` this
            // already ran per file, on each file's own bytes, inside
            // `slurp_documents`; the synthesized buffer is not input.
            if args.validate && slurped.is_none() {
                if let Err(exit_code) = validate_json_input(raw, filename.as_deref()) {
                    // Every other return from this loop that can run after
                    // `out` has already buffered real output flushes
                    // explicitly first (#1563; review: not a blanket claim
                    // about the whole function -- the separate materializing
                    // branch below has its own early returns that provably
                    // run before anything is ever written to `out`, so
                    // nothing to flush there). This one used to rely on
                    // `out`'s own `Drop` impl to flush any already-buffered
                    // output from files processed before this one, which
                    // works today but silently swallows a flush error (e.g.
                    // a closed stdout) instead of propagating it, unlike
                    // every sibling return path in this loop.
                    out.flush()?;
                    return Ok(exit_code);
                }
            }
            // Process as JSON stream (handle multiple JSON values in one input).
            // Every value before a malformed one is still processed, and the
            // parse error is reported after them, as jq's incremental parser
            // does (#2961) -- see the report below the per-value loop.
            //
            // A slurped input is already split: the one span is the whole
            // synthesized array, and scanning it again would be a second pass
            // over the entire input for nothing.
            let (mut values, mut split_error) = if slurped.is_some() {
                (vec![(0, raw.len())], None)
            } else if let Some(split) = window_split {
                split
            } else {
                split_json_values(raw)
            };
            // #7987: the file's triggers read by jq's reader model, which gives the values there and
            // the fault the run stops at ([`model_default`]).
            let model_fault = match model.as_mut() {
                Some(model)
                    if model
                        .plans(split_error, originals.get(idx).is_some_and(Option::is_some)) =>
                {
                    let texts = model_default::Texts {
                        files: &raw_inputs,
                        lossy: &originals,
                        seams: &seams,
                    };
                    model.plan(idx, &texts, &mut values, &mut split_error)
                }
                _ => None,
            };
            // #7987 step 7: a window's substituted lines read by jq's reader model, as the whole-file
            // route reads a file's ([`model_window`]).
            if let (Some(facts), Some((seam, origin)), true, false) = (
                &window_model,
                &window_place,
                window_model_on,
                window_edits.is_empty(),
            ) {
                if noted.is_empty() && failures.is_empty() {
                    let window = model_window::Window {
                        raw,
                        edits: &window_edits,
                        facts,
                        file: idx,
                        files: files.len().max(1),
                        lines_before,
                        line: origin.0,
                        base: seam.base,
                    };
                    model_window::plan_window(&window, &mut values, &mut split_error);
                }
            }
            // jq's main loop ends the run once an open has failed, after the one value it was
            // fetching when it met the failure: the first the files past it hold. It reads
            // nothing beyond that value, so a fault further on is never reached (#5472).
            // #6480: the file's last value before the cut below, which keeps one value past a
            // file that did not open: that one is the input's last only if it was already.
            let last_span = values.last().copied();
            // #4311: a number or literal the fault's own byte completes is
            // never read (`1\n2]` reads `1`, then the error).
            // #7752: before the cut below, which keeps the one value past a file that did not open:
            // when that value is such a token (`1}`), jq's fetch past the failure returns the fault
            // instead, so the run reports it.
            if let (Some(offset), Some(&last)) = (split_error, values.last()) {
                if bare_token_lost_to_fault(raw, last, offset, false) {
                    values.pop();
                }
            }
            let past_open_failure = stop_at.is_some_and(|at| idx >= at) && !values.is_empty();
            let split_error = if past_open_failure {
                values.truncate(1);
                None
            } else {
                split_error
            };
            // `values`' end offsets are non-decreasing (find_json_values is
            // a single left-to-right scan), so one LineCounter shared across
            // every value in this file keeps the whole loop O(n) (#1213).
            // `locator` wraps it and must be asked for non-decreasing `end`s.
            //
            // jq names the line the input value ends on, counted in the whole
            // file rather than in this value's slice. Only a diagnostic reads
            // it, so it is resolved when one does (#4160 on the M2 fast path,
            // #4178 on the general path through `LazyLocation`).
            // #4316: the bytes a stitched file starts with came from the previous file, so
            // its lines start after them.
            let seam = if slurped.is_some() {
                Seam::NONE
            } else if let Some((seam, _)) = &window_place {
                // #7024: what the files stitched into one stream did to this window.
                seam.clone()
            } else {
                seams.get(idx).cloned().unwrap_or_default()
            };
            // #7934: a file the substitution changed has its reads counted in the bytes jq read; a
            // window's text through the edits the window kept (#7938).
            let lossy = (slurped.is_none() && window_place.is_none())
                .then(|| originals.get(idx).and_then(Option::as_ref))
                .flatten();
            let edits: &[SubstitutionEdit] = match (lossy, slurped.is_none()) {
                (Some(lossy), _) => &lossy.edits,
                (None, true) => &window_edits,
                (None, false) => &[],
            };
            let locator = ValueLocator::new(
                raw,
                filename.as_deref(),
                slurped.as_ref().map(|slurped| {
                    if slurp_tail.is_some() {
                        0
                    } else {
                        slurped.eof_line
                    }
                }),
                seam.clone(),
            )
            .reading_edits(edits)
            .with_lines_before(lines_before);
            let tail_locator = ValueLocator::new(b"", value_tail.as_deref(), Some(0), Seam::NONE);
            // #7322: what jq's `--seq` reader warns of in a stretch of the window that was not plain
            // records, each printed when the run reaches where the reader met it, as jq's main loop
            // prints it between the values it reads.
            let mut notes = notes.into_iter().peekable();
            // Cursor metadata builtins (`line`, `column`, `at_offset`, `at_position`, etc.)
            // report positions relative to the single document's own text (`cursor.text()`),
            // so programs using them must keep per-document indexes rather than sharing a
            // multi-document batch buffer.
            let batch_eligible = values.len() >= 2
                && slurped.is_none()
                && !use_identity_fast_path
                && !uses_cursor_metadata;
            let mut primary_batch: Option<LazyBatch> = None;
            for (span_idx, &(start, end)) in values.iter().enumerate() {
                if !finished.next_input(args.on_error, &mut sink, &mut had_output, &mut last_output)
                {
                    run_stopped = true;
                    break 'files;
                }
                // #7455: what the program took, for where a halt leaves standard input.
                super::stdin_offset::note_taken();
                while let Some((_, warning)) = notes.next_if(|&(at, _)| at < start) {
                    eprintln!("{warning}");
                }
                // #6480: the last value, read at a last file that did not open, which its read
                // reports first.
                // The stitch can have moved the value into a later file, so its file is the last
                // with bytes as they stand now.
                let is_last_value = Some((start, end)) == last_span
                    && raw_inputs[idx + 1..].iter().all(Vec::is_empty);
                let at_tail = value_tail.is_some() && is_last_value;
                // #6683: the last value of a text read on into a directory given last counts the
                // failure (and says whatever failed before it) when it is read, before the program
                // runs on it.
                if value_dir_tail && is_last_value {
                    report_open_failures(&failures[next_failure..], &mut open_failed);
                    next_failure = failures.len();
                }
                let locator = if at_tail {
                    report_open_failures(&failures[next_failure..], &mut open_failed);
                    next_failure = failures.len();
                    jq::cli_context::set_current_source(u32::try_from(files.len()).ok());
                    &tail_locator
                } else {
                    &locator
                };
                let json_bytes = &raw[start..end];

                // Fast path for identity query: output raw bytes directly without materialization.
                // This avoids building the index and materializing JqValue, saving significant memory.
                if use_identity_fast_path {
                    had_output = true;
                    // For exit_status, inspect the raw JSON token so that `null`
                    // and `false` inputs still produce the falsy exit code (jq: 1)
                    // on the identity fast path. Only these two literals are falsy;
                    // a quoted "false"/"null" string or any number stays truthy.
                    if args.exit_status {
                        last_output = Some(identity_exit_status_value(json_bytes));
                    }
                    output_config.write_identity_bytes(&mut out, json_bytes)?;
                    out.write_all(b"\n")?;
                    continue;
                }

                // Pre-index canonical-compact identity fast path: for unsorted,
                // uncolored JqCompat `.` (compact `-c` or indented), certify the
                // raw bytes *before* building `JsonIndex` (depth <= 128, guaranteed
                // below jq's 256 parse depth limit). On a hit we write directly and
                // skip `JsonIndex::build` + `jq_input_depth_fault`; on a decline or
                // repeated-key object we pass the scan result into
                // `evaluate_m2_fast_path_cursor` so late-failing docs are never scanned twice.
                let pre_canonical_scan = if expr.is_identity()
                    && can_json_fast_path
                    && !args.sort_keys
                    && !output_config.color_output
                    && json_numbers == JsonConvention::JqCompat
                    && slurped.is_none()
                {
                    let mut writer = FmtWriter::new(&mut out);
                    let pre = succinctly::json::light::try_write_canonical_identity_pre_index(
                        json_bytes,
                        json_indent,
                        &mut writer,
                    )
                    .map_err(|_| formatted_write_failure(writer.failed.take()))?;
                    if pre.is_none() {
                        out.write_all(b"\n")?;
                        had_output = true;
                        if args.exit_status {
                            last_output = Some(identity_exit_status_value(json_bytes));
                        }
                        continue;
                    }
                    pre
                } else {
                    None
                };

                // Multi-document primary-route batching: amortize `JsonIndex::build` and
                // `jq_input_depth_fault` across a contiguous run of separated NDJSON documents
                // instead of building and dropping an index per record.
                let batched_cursor = if batch_eligible {
                    let need_new = primary_batch.as_ref().is_none_or(|b| span_idx >= b.end);
                    if need_new {
                        drop(primary_batch.take());
                        held_index = None;
                        let batch =
                            LazyBatch::build_primary(raw, &values, span_idx, primary_batch_limit);
                        primary_batch_limit =
                            (primary_batch_limit.saturating_mul(2)).min(LAZY_BATCH_MAX_BYTES);
                        primary_batch = Some(batch);
                    }
                    primary_batch
                        .as_ref()
                        .and_then(|b| b.root_cursor(raw, span_idx))
                } else {
                    None
                };

                // #7537: a document of 4 GiB or more (a slurp of that much included) is indexed
                // like any other unless it holds more than 2^31 values; #7425: one no index can
                // hold is read into a tree without one, and the program runs on the tree. Its
                // index is boxed, so every other document carries a pointer here and builds its
                // own in place below.
                let single_index = if batched_cursor.is_some() {
                    None
                } else {
                    let long_index = if JsonIndex::can_index(json_bytes.len()) {
                        None
                    } else {
                        // A previous window's last index is given back before this one is built.
                        held_index = None;
                        Some(JsonIndex::try_build(json_bytes).map(Box::new))
                    };
                    if let Some(None) = long_index {
                        let at = ErrorAt::Fixed(locator.at(end));
                        evaluate_unindexable_document(
                            json_bytes,
                            &expr,
                            &context,
                            &at,
                            &mut sink,
                            &output_config,
                            &mut |sink, result| {
                                had_output = true;
                                let stop = route_write_error(
                                    sink,
                                    &mut out,
                                    || at.resolve(),
                                    |o| write_output_owned_value(o, &result, &output_config),
                                )?;
                                if !stop {
                                    observe_exit_status(args.exit_status, &mut last_output, || {
                                        result.is_truthy()
                                    });
                                }
                                Ok(!stop)
                            },
                        )?;
                        if let Some(code) = sink.halted() {
                            out.flush()?;
                            return Ok(halt_exit_code(code, open_failed));
                        }
                        continue;
                    }

                    // Slow path: build index and evaluate expression
                    let index = match long_index.flatten() {
                        None => RunIndex::build(json_bytes, &mut held_index, is_last_value),
                        Some(index) => RunIndex::of_built(*index, &mut held_index, is_last_value),
                    };
                    // #5497: jq's parser refuses a document past its depth limit before any filter
                    // runs, and reads nothing after it, this file or any later one.
                    let source = if slurped.is_some() {
                        jq::InputSource::Slurped
                    } else {
                        jq::InputSource::Stream
                    };
                    if let Some(message) =
                        jq::jq_input_depth_fault(json_bytes, index.bp(), source, || {
                            if let Some((_, origin)) = &window_place {
                                // Where the window starts in jq's input, which reads the files as one stream.
                                advance_position(*origin, &raw[..start])
                            } else {
                                jq_stream_position(&raw_inputs, idx, start)
                            }
                        })
                    {
                        // #6465: that position and column are counted over the substituted text; where
                        // the substitution changed the stream, jq's parser read the originals.
                        let reworded = if let Some(reread) = &reread {
                            // #6920: the file read again, where a window was substituted.
                            window_substituted.then(|| reread.stream_fault()).flatten()
                        } else {
                            originals
                                .iter()
                                .any(Option::is_some)
                                .then(|| {
                                    jq::jq_stream_fault(
                                        parser_chunks(&raw_inputs, &originals),
                                        1,
                                        0,
                                    )
                                })
                                .flatten()
                        };
                        let message = reworded
                            .filter(|read| jq::is_jq_depth_fault(read))
                            .unwrap_or(message);
                        // #6628: a slurp joined the documents, so the position is that of the files
                        // read again as one stream, and the fault is the first jq meets there (stdin
                        // and a pipe cannot be read again, and keep the bare message).
                        let message = if source == jq::InputSource::Slurped {
                            reread_stream_fault(&files).unwrap_or(message)
                        } else {
                            message
                        };
                        sink.report_parse_error(&message);
                        run_stopped = true;
                        break 'files;
                    }
                    Some(index)
                };
                let doc_cursor = match batched_cursor {
                    Some(cursor) => cursor,
                    None => single_index
                        .as_ref()
                        .expect("single_index built when batched_cursor is None")
                        .root(json_bytes),
                };
                // #1576: the M2 fast path, mirroring `yq_runner.rs`'s own
                // (`can_use_m2_streaming`/`GenericResult::stream_json`) but
                // scoped to jq's own atomicity contract for array
                // construction (see `evaluate_m2_fast_path`'s own doc
                // comment for why `map`/`sort`/etc. buffer while plain
                // navigation streams straight to `out`). Wrapped in the
                // same `catch_unwind` as the general path below, for the
                // same #1793 reason -- `eval_with_cursor`'s own fallback
                // arms (`LazyKeys`'s sorted branch, `sequence_streamable_
                // cursors`'s `None` fallback) can still reach
                // `to_owned_cursor_at_depth`'s panic guard.
                // #5415: `-C` takes it too, colored as it is written, with
                // two exceptions that keep `-C`'s bytes what the materializing
                // route made them. `color_streams` is false under
                // `--preserve-input`, which echoes source text the colored
                // route re-renders, and for a document `colored_stream_safe`
                // does not vouch for. And a result that is not one cursor,
                // which `evaluate_m2_fast_path` hands back (see there).
                let color_streams = output_config.color_output
                    && !output_config.convention.preserves_source_values()
                    && colored_stream_safe(json_bytes);
                if can_json_fast_path && (!output_config.color_output || color_streams) {
                    let color = output_config
                        .color_output
                        .then_some(&output_config.color_scheme);
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        evaluate_m2_fast_path_cursor(
                            doc_cursor,
                            &expr,
                            &mut sink,
                            &mut out,
                            json_indent,
                            args.sort_keys,
                            json_numbers,
                            color,
                            args.exit_status,
                            &mut had_output,
                            &mut last_output,
                            pre_canonical_scan,
                        )
                    }));
                    // `Ok(true)`: written (or halted), move on to the next
                    // document. `Ok(false)`: this document was malformed --
                    // `evaluate_m2_fast_path`'s own doc comment explains why
                    // nothing was written and why falling through to the
                    // general path below (rather than reporting from here)
                    // is the right way to handle it (#1576 review). The
                    // panic arm is unrelated to that distinction -- an
                    // adversarial-depth panic is already fully handled here,
                    // same as before this fast path existed.
                    let handled = match outcome {
                        Ok(handled) => handled?,
                        Err(payload) => {
                            let Some(message) = depth_guard_panic_message(&*payload) else {
                                std::panic::resume_unwind(payload);
                            };
                            sink.report(DiagStyle::Jq, &EvalError::new(message), &locator.at(end));
                            true
                        }
                    };
                    if let Some(code) = sink.halted() {
                        out.flush()?;
                        return Ok(halt_exit_code(code, open_failed));
                    }
                    if handled {
                        continue;
                    }
                    // Else: fall through to the general path just below,
                    // for this one document only.
                }

                // The general path reads the location in several places below,
                // all of them diagnostics; it is counted on the first read (#4178).
                let at = LazyLocation::new(locator, end);
                // #7697: the last value's document is held as its index is (`RunIndex`), when it is
                // large enough for its tree to matter (`KEEP_DOCUMENT_MIN_BYTES`).
                let keep_this_document =
                    keeps_document && is_last_value && json_bytes.len() >= KEEP_DOCUMENT_MIN_BYTES;
                if keep_this_document {
                    jq::path_mode::kept_document::keep_next();
                }

                // A builtin with no native lazy fast path (`sort`, `join`,
                // ...) falls back to a full `to_owned_cursor` materialization
                // of whatever value it's handed -- for a bare `sort`/`join`
                // piped directly off `.`, that's the whole document. Unlike
                // `#1194`-style malformed-document errors (handled a few
                // lines below via `sink.report` + `continue`, isolating just
                // this one document), an adversarially/accidentally deep
                // document here used to escape as an uncaught panic instead,
                // aborting the whole run and silently dropping every
                // subsequent document in the stream (#1793). `catch_unwind`
                // isolates it the same way #1194's own error already is,
                // without touching `to_owned_cursor_at_depth`'s panic itself
                // -- that guard's docs (`eval_generic.rs`, above
                // `assert_nesting_depth`) explain why threading this through
                // `EvalError` at its 58+ interior call sites was tried and
                // reverted (#1021): only the two outermost call sites
                // reachable from ordinary CLI usage are wrapped here, not
                // the guard itself.
                //
                // The write now happens *inside* the guard, because a
                // streaming filter panics from within the sink callback
                // rather than before the caller's loop starts. That puts
                // `out`, `sink`, `had_output` and `last_output` under
                // `AssertUnwindSafe`, which stays sound: `write_output_jq_value`
                // below is panic-free for depth as of #2850 (`try_materialize`,
                // not the panicking `materialize`), but `evaluate_bytes_streaming`
                // above it is not -- `to_owned_cursor_at_depth`'s own panic
                // (sort/join, described just above) and `eval_generic.rs`'s
                // path-tracking `assert_nesting_depth` calls (`path()`/
                // `setpath`/`del()`/assignment operators on deep input) both
                // still reach the panicking guard during *evaluation*, ahead
                // of this closure's write. `out`'s writer is not mid-record
                // when either unwinds, and the other three are plain data
                // regardless.
                field_scratch.clear();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    evaluate_bytes_streaming_cursor(
                        doc_cursor,
                        &expr,
                        &at,
                        &mut sink,
                        &mut |sink, result| {
                            had_output = true;
                            let stop = route_write_error(
                                sink,
                                &mut out,
                                || at.get().clone(),
                                |o| match &result {
                                    OutputItem::Lazy(v) => write_output_jq_value_with_scratch(
                                        o,
                                        v,
                                        &output_config,
                                        &mut record_scratch,
                                        &mut field_scratch,
                                        &mut array_scratch,
                                        color_streams,
                                    ),
                                    OutputItem::Owned(v) => {
                                        write_output_owned_value(o, v, &output_config)
                                    }
                                },
                            )?;
                            // #7757: `-e` observes what was written, after the write, so
                            // a fault ends the document as it does without `-e`.
                            if !stop {
                                observe_exit_status(args.exit_status, &mut last_output, || {
                                    match &result {
                                        OutputItem::Lazy(v) => v.is_truthy(),
                                        OutputItem::Owned(v) => v.is_truthy(),
                                    }
                                });
                            }
                            Ok(!stop)
                        },
                    )
                }));
                match outcome {
                    Ok(written) => written?,
                    Err(payload) => {
                        // `&*payload`, not `&payload` -- `payload` is a
                        // `Box<dyn Any + Send>`, and a bare `&payload`
                        // coerces to `&(dyn Any + Send)` by treating the
                        // *Box* as the concrete type under test (`Box<T>`
                        // is itself `Any` via a blanket impl), not the value
                        // it holds -- so every `downcast_ref` inside the
                        // helper would silently miss regardless of the
                        // panic's real payload type. Confirmed live: `&payload`
                        // here made the panic-message helper return
                        // `None` even for this exact panic.
                        let Some(message) = depth_guard_panic_message(&*payload) else {
                            // Not the specific guard this catch exists for --
                            // an unexpected panic must still crash loudly,
                            // not be silently absorbed as if it were #1793.
                            std::panic::resume_unwind(payload);
                        };
                        // Reported through the same channel, and so with
                        // the same exit code (5), as any other uncaught
                        // EvalError on this loop -- deliberately: this is an
                        // internal architectural ceiling, not a jq-level
                        // type/arity error, but the alternative (keeping the
                        // panic's own exit 101) would still be a hard,
                        // uncontrolled process exit for what #1793 exists to
                        // turn into an ordinary, recoverable diagnostic.
                        sink.report(DiagStyle::Jq, &EvalError::new(message), at.get());
                        // Mirrors the same check a few lines below, after the
                        // ordinary per-result loop -- halt/halt_error (#791)
                        // outranks everything else, including remaining
                        // values/files, and this `continue` would otherwise
                        // skip straight past that check for this iteration
                        // (review: every other early-exit in this loop still
                        // reaches it on the same iteration; this one didn't).
                    }
                }
                if keep_this_document {
                    held_document = jq::path_mode::kept_document::take();
                }
                // halt/halt_error (#791) outranks everything else, including
                // remaining values/files still to process. The panic arm above
                // used to `continue` past this check and repeat it itself;
                // with the write loop folded into the guard there is nothing
                // left between the two, so the single check below now covers
                // both paths.
                if let Some(code) = sink.halted() {
                    out.flush()?;
                    return Ok(halt_exit_code(code, open_failed));
                }
            }
            if past_open_failure {
                run_stopped = true;
                break;
            }
            // The malformed value, reported only once everything before it
            // has been processed. jq's parser stops at the first malformed
            // value and reads nothing after it, this file or any later one
            // (#4313), so the files that follow are not run either.
            if stopped(args.on_error, &sink) {
                run_stopped = true;
                break;
            }
            // #7322: the warnings met after the window's last value.
            for (_, warning) in notes {
                eprintln!("{warning}");
            }
            if let Some(message) = model_fault {
                sink.report_parse_error(&message);
                run_stopped = true;
                break;
            }
            if let Some(offset) = split_error {
                // #5497: jq meets its depth limit first when the refused bracket comes before
                // the fault the splitter stopped at.
                // #5555: jq's parser names the first fault of its input, whether it is the depth
                // limit or not, and a value the splitter delimits can hold one ahead of the
                // splitter's.
                if let Some(message) = if let Some(reread) = &reread {
                    // #6920: the stream's first fault, from the file read again.
                    reread.stream_fault()
                } else {
                    jq::jq_stream_fault(parser_chunks(&raw_inputs, &originals), 1, 0)
                } {
                    // #6476: a text that ends inside a value is a fault jq's parser meets at the end
                    // of the last file's bytes, after its reader has moved on to the files that
                    // would not open, so it reports them first and the run exits 2 with them.
                    if fault_is_at_eof(&message) {
                        report_open_failures(&failures[next_failure..], &mut open_failed);
                        next_failure = failures.len();
                    }
                    sink.report_parse_error(&message);
                    run_stopped = true;
                    break;
                }
                // patchcov: coverage tolerate reason="defensive: the splitter stops only at a fault jq's parser also meets, so `jq_stream_fault` names one; kept so a disagreement between them prints the old line placement rather than none (#5555)"
                let at = InputLocation::at(
                    filename.as_deref(),
                    parse_error_line_after(raw, offset, seam, false, lines_before),
                );
                sink.report(DiagStyle::Jq, &EvalError::new("Invalid JSON text"), &at);
                run_stopped = true;
                break;
                // patchcov: coverage end
            }
        }
        // Past the last file that opened: the ones that would not open after it, which jq's
        // reader meets when it asks for more and finds none -- unless the run had stopped.
        // #7221: or, for `--seq` files whose windows stopped at one that is not plain, as it moves on
        // to that one, whose first value then ends the run.
        let past_open_failure = stop_at.is_some() || !noted.is_empty();
        if !run_stopped {
            failures.append(&mut noted);
            report_open_failures(&failures[next_failure..], &mut open_failed);
        }
        // A run that stopped reads no further, as jq's main loop does.
        seq_tail_handed_on = !run_stopped
            && (hand_on_seq_pipe_tail(&args) || hand_on_seq_files_tail(&args, past_open_failure));
        // #7332: the last value's index is not given back when the run ends here, see `RunIndex`; a
        // run that goes on frees it. So are its document (#7697) and the raw input buffer(s).
        drop(whole_files);
        if !seq_tail_handed_on {
            std::mem::forget(held_index);
            std::mem::forget(held_document);
            std::mem::forget(raw_inputs);
        }
    }
    if !lazy_path_taken && args.null_input && !uses_input_builtins && !seq_tail_handed_on {
        // Plain `-n` without `input`/`inputs`: bypass `get_inputs`, boxed
        // iterators, and `Vec<OwnedValue>` collection, while keeping
        // `OwnedRoute::Off` so cursor/path-context semantics and the startup
        // link-order block remain unchanged.
        jq::cli_context::set_input_names(vec![None]);
        jq::cli_context::set_current_source(None);
        if finished.next_input(args.on_error, &mut sink, &mut had_output, &mut last_output) {
            let at = ErrorAt::Fixed(InputLocation::unknown());
            evaluate_input_streaming_via(
                &OwnedValue::Null,
                &expr,
                &context,
                &at,
                &mut sink,
                &output_config,
                OwnedRoute::Off,
                &mut |sink, result| {
                    had_output = true;
                    let stop = route_write_error(
                        sink,
                        &mut out,
                        || at.resolve(),
                        |o| write_output_owned_value(o, &result, &output_config),
                    )?;
                    if !stop {
                        observe_exit_status(args.exit_status, &mut last_output, || {
                            result.is_truthy()
                        });
                    }
                    Ok(!stop)
                },
            )?;
            if let Some(code) = sink.halted() {
                out.flush()?;
                return Ok(halt_exit_code(code, open_failed));
            }
        }
    } else if !lazy_path_taken || seq_tail_handed_on {
        // The materializing path: reads every document up front into a
        // `Vec<OwnedValue>`, which is what the input-builtin queue below needs
        // to seed from and what `-R`/`--seq`/DSV input need in order to
        // combine or reshape the whole stream. Plain `--slurp` is no longer
        // among them (#2847): `slurp_documents` joins its values into one
        // array the lazy route indexes. It lands here only combined with one
        // of those modes, or with `input`/`inputs`.
        //
        // This comment used to say "parse through serde_json (loses number
        // formatting)". Both halves went stale: `parse_json_stream` routes
        // through the crate's own fidelity-preserving semi-indexer since
        // #1058/#1093, so this path preserves number literals exactly as the
        // lazy path does. Verified rather than assumed while removing #1309's
        // false-positive detection: a field access or string literal that
        // merely spells "input" (`.input`, `.inputs`, `"input"`) no longer
        // gets misrouted into this materializing path by that stale
        // substring scan -- it now correctly stays on the lazy path above,
        // where `test_jq_field_named_input_is_not_an_input_builtin_1309`
        // pins `1.10`, `4E+4` and `2.50` round-tripping unchanged. This
        // path's own fidelity (verified separately, not by that test) is
        // what makes the routing change itself a non-issue either way.
        //
        // `force_read_under_null_input`: under `-n` the inputs are read only when the program asks
        // for them. #6464: under `-n` it is `input`/`inputs` that ask jq for a file;
        // `input_line_number` alone leaves the files unopened, so a missing one is not reported.
        // #7742: a terminal on standard input is read too, as jq reads it. It was left unread (#723),
        // so `input`/`inputs` saw an empty stream, for fear of blocking on a terminal the program never
        // reads: the lazy route reads nothing of a terminal until `input` asks (`lone_lazy_start`).
        let force_read_under_null_input =
            uses_input_builtins && (!args.null_input || jq::walk::pulls_inputs(&expr));
        let mut opened = Vec::new();
        let (inputs, locations, trailing_error, resumed_errors) = match get_inputs(
            &args,
            force_read_under_null_input,
            uses_input_builtins,
            &mut open_failed,
            &mut opened,
        ) {
            Ok(Ok(inputs)) => inputs,
            // A malformed or undecodable document is a data error, so it goes
            // out in jq's own diagnostic shape at exit 5 rather than through
            // `anyhow` at exit 1 with an `Error:` prefix jq never prints
            // (#1194). Everything else here really is I/O and keeps the
            // `anyhow` path.
            //
            // Line 0, the same placeholder the lazy path prints when it has
            // no better position. Only `--slurp` still fails here: it reads
            // the whole stream into one value, so there is no document
            // position to name. A non-slurped stream keeps its clean prefix
            // and reports its parse error after it instead (#2961).
            Ok(Err(e)) => {
                // Nothing is read after this, so what it left pending is said now.
                report_reached_open_failures(None, false);
                let malformed = e.downcast::<MalformedJsonError>()?;
                let err = malformed.to_eval_error();
                // The files that opened: `source` indexes them (#5472).
                let name_of = |source: usize| opened.get(source).map(|p| input_display_name(p));
                // #5555: jq's own parse error reads a slurped stream before the program
                // runs, so it is a parse error; under `-n` it is the error `inputs` raises,
                // at the position the parser stood on.
                match malformed.stream_fault {
                    Some((source, line)) if args.null_input => {
                        let at = InputLocation::at(name_of(source).as_deref(), line);
                        sink.report(DiagStyle::Jq, &err, &at);
                    }
                    Some(_) => sink.report_parse_error(&err.message),
                    // patchcov: coverage tolerate reason="defensive: the only malformed document `get_inputs` returns here is a slurped stream, which carries the read that met its fault unless `slurp_fault_at` finds none (unreachable, see there); kept as the line-0 placement every other malformed document gets (#5555)"
                    None => {
                        let at = InputLocation::at(name_of(0).as_deref(), 0);
                        sink.report(DiagStyle::Jq, &err, &at);
                    } // patchcov: coverage end
                }
                // #6476: a file that would not open makes the run exit 2, whatever else it reports.
                return Ok(halt_exit_code(DiagStyle::Jq.error_exit_code(), open_failed));
            }
            // Validation error. The run reads no further, so what it left pending is said now.
            Err(exit_code) => {
                report_reached_open_failures(None, false);
                return Ok(exit_code);
            }
        };
        // `input_filename`'s names for this route's source tags (#3046). Stdin
        // is one unnamed source, which this table records as no sources at
        // all.
        jq::cli_context::set_input_names(if locations.files().is_empty() {
            vec![None]
        } else {
            locations.files().to_vec()
        });

        // Read before the queue takes `trailing_error` over (#3201). The
        // queue holds at most this one trailing error, so whatever
        // `InputPop::ParseError` the driver pops *is* it.
        let trailing_is_seq_warning = trailing_error.as_ref().is_some_and(|t| t.seq_warning);
        // #6589: the warning a `--seq -s` read defers past the array comes from a read jq's main
        // loop never makes once a file has failed to open; the program's own `input` still makes it.
        let seq_warning_unread = seq_slurp_places_failures(&args) && open_failed;
        // #6115: `--seq --stream` reads a fault as a record's end, and the main loop warns and goes
        // on to the next input.
        let seq_stream_warns = seq_by_stream_reader(&args) && !args.stream_errors;
        // #6137: the `--seq` reader's faults the queue holds behind the documents, read as inputs.
        // Under `-n` there is no main loop to pop one.
        let seq_faults_warn = seq_faults_by_queue(&args);
        if uses_input_builtins {
            // Seed `input`/`inputs`/`input_line_number`'s shared queue
            // (#723) with every document `get_inputs` just read -- under
            // `-n`, `force_read_under_null_input` (passed above) made it
            // read the real documents instead of faking `[null]`, precisely
            // so they're available here.
            //
            // `!force_read_under_null_input` (under `-n`, a program that reads
            // only `input_line_number`, #6464) is the one case where `inputs` isn't real data -- it's
            // `get_inputs`'s own `[null]` placeholder for plain `-n`
            // (review catch: seeding straight from `inputs` unconditionally
            // fed that placeholder into the queue as if it were a genuine
            // document, so `input` silently returned `null` instead of
            // reporting exhausted). Seed nothing in that case instead --
            // `input`/`inputs` then correctly see an empty queue, matching
            // this function's own stated safety goal.
            if args.null_input && !force_read_under_null_input {
                jq::seed_remaining_inputs(Vec::new(), locations.exhausted(args.slurp));
            } else if let Some(lazy) = LAZY_STREAM_INPUTS.with(|slot| slot.borrow_mut().take()) {
                // #5498: `--stream` and `--stream-errors` read as the program asks. The end of the
                // stream is settled when the reader reaches it.
                debug_assert!(locations.per_value().is_empty());
                // #6480: the reader settles its own end at the last file that opened, which a
                // missing last file does not move yet.
                jq::seed_remaining_inputs_from(end_producer_at(
                    locations.unopened_end(),
                    stream_reader_producer(lazy),
                ));
                if locations.unopened_end().is_some() {
                    jq::hold_reads_past_end();
                } else {
                    jq::count_reads_past_end();
                }
                // #6624: a directory given last is placed by these reads, as on the other routes.
                install_open_failure_hook();
            } else {
                seed_input_queue(
                    args.slurp,
                    inputs,
                    &locations,
                    trailing_error,
                    resumed_errors,
                );
            }

            if args.null_input {
                // `.` is null exactly once, matching `-n`'s own existing
                // contract -- `input`/`inputs` inside the filter draw from
                // the queue just seeded above, not from this invocation.
                //
                // `Live`, not `unknown()`: `-n` starts with nothing read, so
                // the marker *is* `<unknown>` until the filter's own `input`
                // moves it -- and once it does, jq names where the parser
                // ended up. `printf '' | jq -n 'input'` reports `<stdin>:0`,
                // not `<unknown>` (#1309, item 5).
                // Streaming, not collect-then-write (#1653) -- see
                // `evaluate_input_streaming`.
                evaluate_input_streaming_via(
                    &OwnedValue::Null,
                    &expr,
                    &context,
                    &ErrorAt::Live(&locations),
                    &mut sink,
                    &output_config,
                    OwnedRoute::Off,
                    &mut |sink, result| {
                        had_output = true;
                        let stop = route_write_error(
                            sink,
                            &mut out,
                            || ErrorAt::Live(&locations).resolve(),
                            |o| write_output_owned_value(o, &result, &output_config),
                        )?;
                        if !stop {
                            observe_exit_status(args.exit_status, &mut last_output, || {
                                result.is_truthy()
                            });
                        }
                        Ok(!stop)
                    },
                )?;
                if let Some(code) = sink.halted() {
                    out.flush()?;
                    return Ok(halt_exit_code(code, open_failed));
                }
            } else {
                // The outer loop and `input`/`inputs` draw from the exact
                // same queue (#723): a document a filter's own `input` call
                // consumes mid-evaluation is never also re-processed here as
                // a fresh top-level invocation, and vice versa -- one shared
                // cursor, not two kept in sync by hand.
                //
                // `ErrorAt::Live`, not a location captured here: the filter's
                // own `input`/`inputs` calls move jq's input position during
                // the very evaluation this loop kicks off, and jq's marker
                // names where the parser ended up, not where this document
                // started (#1309, item 4).
                //
                // A parse error the stream ended in reaches this loop only if
                // the filter's own `input` calls did not read it first: the
                // loop reports it uncaught, at exit 5, and stops -- the prefix
                // before it already ran, and nothing after it exists (#2961).
                // #6620: what the loop has learned of the owned door.
                let mut door = DoorMemory::default();
                // #6796: a slurp reads every file in its first call, so a failure it counted ends jq's
                // loop after that call, whatever the stream still holds for the program's `input`.
                let mut slurp_read_made = false;
                loop {
                    if stopped(args.on_error, &sink)
                        || !main_loop_reads_on()
                        || (slurp_read_made && args.slurp && !args.null_input && open_failed)
                    {
                        if plain_stream_errors(&args) {
                            count_directory_stopped_at(None);
                        }
                        break;
                    }
                    // #6604: the loop's own read, which a slurp's directory is not read by.
                    MAIN_LOOP_READ.with(|own| own.set(true));
                    let popped = jq::pop_input();
                    MAIN_LOOP_READ.with(|own| own.set(false));
                    let input = match popped {
                        jq::InputPop::Document(input) => {
                            slurp_read_made = true;
                            input
                        }
                        jq::InputPop::ParseError(error) if seq_stream_warns => {
                            eprintln!(
                                "{}",
                                crate::cli::jq_seq_reader::ignored_parse_error(&error.message)
                            );
                            continue;
                        }
                        // jq's main loop prints a `--seq` parse error as
                        // ignored, and reads on to the end (#3201).
                        jq::InputPop::ParseError(error) if trailing_is_seq_warning => {
                            if !seq_warning_unread {
                                eprintln!(
                                    "{}",
                                    crate::cli::jq_seq_reader::ignored_parse_error(&error.message)
                                );
                            }
                            break;
                        }
                        // #6137: and so does a fault of the `--seq` reader the program's own
                        // `input` did not read first, which need not be the last thing the
                        // stream holds.
                        jq::InputPop::ParseError(error) if seq_faults_warn => {
                            eprintln!(
                                "{}",
                                crate::cli::jq_seq_reader::ignored_parse_error(&error.message)
                            );
                            continue;
                        }
                        // jq's `main` prints any fault of its parser as a parse error, with no
                        // input location: its depth refusal of the next input (#5497), its
                        // streaming parser's fault under `--stream` (#5498), and a malformed
                        // document (#5965). A fault the program's own `input` reads is an error
                        // of the program, with its marker, and never reaches this loop.
                        jq::InputPop::ParseError(error) => {
                            sink.report_parse_error(&error.message);
                            break;
                        }
                        jq::InputPop::Exhausted => break,
                    };
                    // Only this loop's pops start a top-level input: a
                    // document the filter's own `input` reads belongs to the
                    // input that read it, as in jq.
                    if !finished.next_input(
                        args.on_error,
                        &mut sink,
                        &mut had_output,
                        &mut last_output,
                    ) {
                        break;
                    }
                    // Streaming, not collect-then-write (#1653) -- see
                    // `evaluate_input_streaming`.
                    //
                    // #5498: a `--stream` event is a tree with no source text, read where it is
                    // as the lazy walk's events were (#5681).
                    //
                    // #6620: a `--seq` record the queue converted is one too, read where it is for
                    // a program the owned evaluator answers without the reindex bridge, which took
                    // 30-40% off `.name` over a stream with a diagnostic. `--preserve-input`
                    // writes its own text and keeps its route, as does a slurped stream.
                    evaluate_queue_record(
                        &args,
                        &mut door,
                        &input,
                        &expr,
                        &context,
                        &ErrorAt::Live(&locations),
                        &mut sink,
                        &output_config,
                        &mut |sink, result| {
                            had_output = true;
                            let stop = route_write_error(
                                sink,
                                &mut out,
                                || ErrorAt::Live(&locations).resolve(),
                                |o| write_output_owned_value(o, &result, &output_config),
                            )?;
                            if !stop {
                                observe_exit_status(args.exit_status, &mut last_output, || {
                                    result.is_truthy()
                                });
                            }
                            Ok(!stop)
                        },
                    )?;
                    if let Some(code) = sink.halted() {
                        out.flush()?;
                        // #6732: a program that halts after its `input` read the closer the file
                        // before a directory held back has read the directory, which counts.
                        if plain_stream_errors(&args) {
                            count_directory_stopped_at(None);
                        }
                        return Ok(halt_exit_code(code, open_failed));
                    }
                }
            }
        } else {
            // #6437: `-R`'s lines are made strings as the loop gets to them, from the producer
            // `input` reads them through; every other input was read up front. Each comes with
            // its location and source, as `locations` places it.
            let raw_lines = LAZY_RAW_INPUTS.with(|slot| slot.borrow_mut().take());
            debug_assert!(raw_lines.is_none() || (inputs.is_empty() && trailing_error.is_none()));
            let documents: Box<
                dyn Iterator<Item = (std::borrow::Cow<'_, OwnedValue>, InputLocation, Option<u32>)>,
            > = match raw_lines {
                Some(files) => {
                    // #6480: a last line with no newline is read at a last file that did not open.
                    let windows = LAZY_RAW_WINDOWS.with(|slot| slot.borrow_mut().take());
                    let mut lines = last_item_at(
                        locations.last_value_end(),
                        None,
                        lazy_raw_producer_windowed(files, windows, None),
                    );
                    let locations = &locations;
                    Box::new(std::iter::from_fn(move || match lines() {
                        jq::ProducedInput::Document(line_text, tag, line) => Some((
                            std::borrow::Cow::Owned(line_text),
                            locations.resolve(tag, line),
                            (line != UNKNOWN_LINE).then_some(tag),
                        )),
                        // The producer of `-R`'s lines raises no error.
                        jq::ProducedInput::End(_) | jq::ProducedInput::Error(..) => None,
                    }))
                }
                // #6480: no value here is read at an unopened last file but `-s -R`'s one, which
                // `InputLocations::single_at_end` already places there; the modes that take
                // this branch otherwise (`--seq`, `--stream`, DSV) place their own.
                None => Box::new(inputs.iter().enumerate().map(|(idx, document)| {
                    (
                        std::borrow::Cow::Borrowed(document),
                        locations.get(idx),
                        locations.source_at(idx),
                    )
                })),
            };
            // #6531: whether the loop stopped before its last document (`-R`'s pending open failures
            // are then not reached).
            let mut ended_early = false;
            // Nothing is pending on the common run, which pays nothing per line for it. #7024: a
            // long list of files `-R` opens as it reaches them has failures only the run finds.
            let pending_failures = PENDING_OPEN_FAILURES
                .with(|pending| !pending.borrow().is_empty())
                || RAW_OPEN_FAILURES_POSSIBLE.with(std::cell::Cell::get);
            // #7567: what the owned route asks of the run, once and not per document: a plain
            // `--stream-errors` walk's events, and the array a stream slurps.
            let stream_errors_events = plain_stream_errors(&args) && !args.slurp;
            let slurped_stream =
                stream_slurp_by_reader(&args) || (plain_stream_errors(&args) && args.slurp);
            'documents: for (document, location, source) in documents {
                // #6531: a file that did not open is reported when the line read from past it is
                // reached, before that line.
                if let (true, Some(source)) = (pending_failures, source) {
                    report_reached_open_failures(Some(source), false);
                }
                // `UNKNOWN_LINE`, not just any missing entry, must clear the
                // source too (#3202): `input_filename` can't otherwise tell
                // "this value's file is genuinely stdin" apart from "no
                // position at all" -- both read back as `INPUT_NAMES[0] ==
                // None` once `InputLocations::single` has folded a lost
                // slurp position (`--seq -s`) down to source index `0`
                // unconditionally (#1542's own invariant, kept for
                // `input`/`inputs`). Mirrors `remaining_inputs::last_line`'s
                // own `UNKNOWN_LINE` check for `input_line_number` (#1549).
                // `source_at` shares `resolve`'s own gate rather than
                // re-deriving it here.
                jq::cli_context::set_current_source(source);
                // Nothing on this branch can consume an input document, so
                // the per-value location is fixed before evaluation.
                let at = ErrorAt::Fixed(location);
                // Streaming, not collect-then-write (#1653): each output has
                // to reach stdout before the *next* one is evaluated, or a
                // mid-stream `debug`/`stderr`/`error` side effect lands ahead
                // of output that logically preceded it.
                //
                // #5675: a `-R` line is already the string the filter reads, so it is handed over
                // as that tree rather than written out as JSON text, indexed and read back for
                // every line.
                //
                // #5744: so is the array `--stream -s` slurps the events into: it has no source
                // text either, and writing it out as JSON to index and read it back was 31% of
                // the instructions of `--stream -s 'length'`.
                //
                // #5764: the slurped array takes it only for a program the owned evaluator answers
                // without the reindex bridge; any other reads the array's own index, as before #5744,
                // which that bridge made 10-15% slower on `[limit(5;.[])]` and `select`.
                // #7567: every input a `--stream-errors` read gives is a tree with no source text
                // too, its events and the array `-s` slurps them into, and each took the reindex
                // bridge, which cost an event its path's length: the closes of a document nested
                // `n` deep cost `O(n^2)`. Its events are read where they are, and its array as
                // `--stream -s`'s is.
                let owned_route = owned_route_for(
                    stream_errors_events,
                    args.raw_input
                        && args.input_dsv.is_none()
                        && matches!(*document, OwnedValue::String(_)),
                    slurped_stream && matches!(*document, OwnedValue::Array(_)),
                );
                if !finished.next_input(args.on_error, &mut sink, &mut had_output, &mut last_output)
                {
                    ended_early = true;
                    break 'documents;
                }
                // #7455: what the program took, for where a halt leaves standard input (`-n`'s one
                // `null` is not read from it).
                if !args.null_input {
                    super::stdin_offset::note_taken();
                }
                evaluate_input_streaming_via(
                    &document,
                    &expr,
                    &context,
                    &at,
                    &mut sink,
                    &output_config,
                    owned_route,
                    &mut |sink, result| {
                        had_output = true;
                        let stop = route_write_error(
                            sink,
                            &mut out,
                            || at.resolve(),
                            |o| write_output_owned_value(o, &result, &output_config),
                        )?;
                        if !stop {
                            observe_exit_status(args.exit_status, &mut last_output, || {
                                result.is_truthy()
                            });
                        }
                        Ok(!stop)
                    },
                )?;
                if let Some(code) = sink.halted() {
                    out.flush()?;
                    return Ok(halt_exit_code(code, open_failed));
                }
                // #6464: jq's main loop reads no further input once its reader has read from a
                // file past one that did not open, and the value that took it there is still
                // processed (`-R . missing lines.txt` prints the first line and stops).
                // #6646: and one the program's own `input` calls moved the reader past, where a
                // `--stream-errors` event is read by the stream parser, which is how it reads
                // the closer the file before the failure held back.
                if source_is_past_open_failure(source)
                    || (plain_stream_errors(&args) && !main_loop_reads_on())
                {
                    if plain_stream_errors(&args) {
                        count_directory_stopped_at(source);
                    }
                    ended_early = true;
                    break 'documents;
                }
            }
            // #6531: the files past the last line, which its reader asks for when it finds none.
            if !ended_early && !stopped(args.on_error, &sink) {
                report_reached_open_failures(None, false);
            }
            // The parse error the stream ended in, reported after the
            // documents before it (#2961) -- or, for `--seq -s`, the warning
            // jq defers past the filter (#3201).
            if let Some(t) = trailing_error.filter(|_| !stopped(args.on_error, &sink)) {
                if t.seq_warning && seq_warning_unread {
                    // #6589: see `seq_warning_unread`.
                } else if t.seq_warning {
                    eprintln!(
                        "{}",
                        crate::cli::jq_seq_reader::ignored_parse_error(&t.error.message)
                    );
                } else if t.as_parse_error {
                    sink.report_parse_error(&t.error.message);
                } else {
                    sink.report(
                        DiagStyle::Jq,
                        &t.error,
                        &locations.resolve(t.source, t.line),
                    );
                }
            }
            // Caller ends the process on return (see `run_jq` contract, #5673): skip recursively
            // dropping the materialized input DOM right before `exit()`.
            std::mem::forget(inputs);
        }
        std::mem::forget(locations);
    }

    out.flush()?;
    // Caller ends the process on return (see `run_jq` contract, #5673): skip recursively
    // dropping `expr` (which embeds substituted `--argjson`/`--slurpfile` literals) and
    // scratch buffers right before `exit()`.
    std::mem::forget(expr);
    std::mem::forget(record_scratch);
    std::mem::forget(array_scratch);
    Ok(jq_exit_code(
        &args,
        &sink,
        finished,
        had_output,
        last_output,
        open_failed,
    ))
}

mod input_reader;
use input_reader::*;

mod seq_inputs;
use seq_inputs::*;

mod input_locations;
pub(crate) use input_locations::line_seed;
use input_locations::*;

mod open_failures;
use open_failures::*;

mod input_files;
use input_files::*;

mod windowed_sources;
use windowed_sources::*;

mod seams;
use seams::*;

mod json_split;
pub(crate) use json_split::split_json_values_strict;
use json_split::*;

mod lazy_start;
use lazy_start::*;

mod lazy_windows;
use lazy_windows::*;

mod lazy_tail;
use lazy_tail::*;

mod lazy_scan;
use lazy_scan::*;

mod json_values;
pub(crate) use json_values::is_json_whitespace;
use json_values::*;

mod dsv_input;
use dsv_input::*;

mod evaluation;
use evaluation::*;

/// Test-only count of [`bridge_doc_of`] calls on this thread.
#[cfg(test)]
mod bridge_docs {
    use std::cell::Cell;

    thread_local! {
        static BUILT: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn bump() {
        BUILT.with(|n| n.set(n.get() + 1));
    }

    pub(super) fn built() -> usize {
        BUILT.with(Cell::get)
    }
}

mod json_checks;
pub(crate) use json_checks::json_bytes_to_owned_value_checked;
use json_checks::*;

// =============================================================================
// LiteralFormatter trait and implementations
// =============================================================================

use std::borrow::Cow;

mod json_printer;
use json_printer::*;

#[cfg(test)]
mod tests;

/// #6501: [`crate::cli::jq_seq_reader::plain_record_sequence`] is a second definition of part of what
/// the walk decides, so this holds the two together: `true` must imply that the walk finds the
/// same clean stream, under both `-s` values, and each guard is dropped in turn to show the test
/// can fail without it.
#[cfg(test)]
mod plain_record_sequence_tests {
    use super::*;
    use crate::cli::jq_seq_reader::{plain_record_sequence, PlainGuards};

    /// xorshift64: a fixed stream of streams, so a failure repeats.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        fn chance(&mut self, percent: usize) -> bool {
            self.below(100) < percent
        }
    }

    /// Records that are valid RFC 8259, near-misses of it, and shapes only jq reads.
    const RECORDS: &[&str] = &[
        r#"{"a":1}"#,
        r#"{"id":12,"name":"x y","score":1.5e3,"tags":["p","q"],"ok":true,"n":null}"#,
        "[1,2,3]",
        "[]",
        "{}",
        "[[],{}]",
        r#""s""#,
        r#""""#,
        "0",
        "-0",
        "1",
        "12.5",
        "1e5",
        "1E+5",
        "-1.5e-3",
        "true",
        "false",
        "null",
        r#""😀""#,
        r#""é""#,
        r#""\ud83d\ude00""#,
        r#""\u0000""#,
        r#""\udc00""#,
        r#""\ud800""#,
        r#""a\"b\\c\/\n""#,
        r#"{"a":{"b":[{"c":null}]}}"#,
        "nan",
        "007",
        ".5",
        "+1",
        "1.",
        "1,2",
        "1 2",
        "}",
        "]",
        "[1,",
        "{\"a\"",
        "\"open",
        "tru",
        "nul",
        "n",
        "1e",
        "-",
        // Past double range, long digit strings, lone surrogates in a key, an escaped RS, and the
        // nesting either side of the validator's limit of 128.
        "1e999",
        "-1e999",
        "1e-999",
        "123456789012345678901234567890",
        "0.1e1",
        r#"{"\udc00":1}"#,
        r#"{"\ud800\udc00":[]}"#,
        r#""a\u001eb""#,
        "\"a\x1eb\"",
        "\"a\x01b\"",
        "[1]\r",
        "{\"a\":\t1}",
    ];
    /// `[[...]]` nested `depth` levels.
    fn nested(depth: usize) -> Vec<u8> {
        let mut out = vec![b'['; depth];
        out.extend(std::iter::repeat_n(b']', depth));
        out
    }

    /// Bytes a mutation inserts: RS, newlines, whitespace, structure, digits and literal letters,
    /// and control bytes.
    const ALPHABET: &[u8] = b"\x1e\x1e\n\n \t\r\"\\{}[],:01-.eEnulltrufas\x1f\x7f\x00";

    fn stream(rng: &mut Rng) -> Vec<u8> {
        let mut out = Vec::new();
        if rng.chance(3) {
            out.extend_from_slice(b"junk\n");
        }
        for _ in 0..=rng.below(5) {
            if rng.chance(96) {
                out.push(ASCII_RS);
            }
            if rng.chance(4) {
                out.extend_from_slice(b"  ");
            }
            // The last two picks are the nesting either side of the validator's limit of 128.
            let mut record = match rng.below(RECORDS.len() + 2) {
                n if n < RECORDS.len() => RECORDS[n].as_bytes().to_vec(),
                n if n == RECORDS.len() => nested(127),
                _ => nested(129),
            };
            if rng.chance(25) {
                for _ in 0..=rng.below(2) {
                    let byte = ALPHABET[rng.below(ALPHABET.len())];
                    let at = rng.below(record.len() + 1);
                    match rng.below(3) {
                        0 => record.insert(at, byte),
                        1 if at < record.len() => record[at] = byte,
                        2 if at < record.len() => {
                            record.remove(at);
                        }
                        _ => {}
                    }
                }
            }
            out.extend_from_slice(&record);
            match rng.below(20) {
                0 => {}
                1 => out.push(b' '),
                2 => out.extend_from_slice(b"\r\n"),
                3 => out.extend_from_slice(b"\n\n"),
                4 => out.extend_from_slice(b" \n"),
                _ => out.push(b'\n'),
            }
        }
        out
    }

    /// What one sweep found, over streams the runner's own gate lets through (valid UTF-8, no
    /// byte-order mark), each under `-s` and without it.
    struct Sweep {
        /// Streams the gate let through.
        streams: u64,
        /// Streams the check said were clean.
        accepted: u64,
        /// Checks (a stream under one `-s` value) where the check said clean and the walk did not,
        /// or blanked to different text.
        unsound: u64,
        /// The first stream that was.
        example: Option<Vec<u8>>,
    }

    fn sweep(guards: PlainGuards, cases: u64) -> Sweep {
        let mut found = Sweep {
            streams: 0,
            accepted: 0,
            unsound: 0,
            example: None,
        };
        let mut rng = Rng(0x6501_6501_6501_6501);
        for _ in 0..cases {
            let raw = stream(&mut rng);
            if raw.first() == Some(&0xEF) || std::str::from_utf8(&raw).is_err() {
                continue;
            }
            found.streams += 1;
            let blanked: Vec<u8> = raw
                .iter()
                .map(|&b| if b == ASCII_RS { b' ' } else { b })
                .collect();
            let mut accepted = false;
            for slurp in [false, true] {
                if !seq_stream_is_plain_records(&raw, slurp, guards) {
                    continue;
                }
                accepted = true;
                match seq_stream_walked_as_plain_json(raw.clone(), slurp) {
                    Ok(text) if text == blanked => {}
                    _ => {
                        found.unsound += 1;
                        found.example.get_or_insert_with(|| raw.clone());
                    }
                }
            }
            found.accepted += u64::from(accepted);
        }
        found
    }

    fn cases() -> u64 {
        std::env::var("SEQ_RECORD_CHECK_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(600_000)
    }

    #[test]
    fn a_stream_the_record_check_vouches_for_is_clean_to_the_walk_6501() {
        let cases = cases();
        let found = sweep(PlainGuards::ALL, cases);
        assert_eq!(
            found.unsound,
            0,
            "unsound on {:?}",
            found
                .example
                .as_deref()
                .map(|e| String::from_utf8_lossy(e).into_owned())
        );
        // A check that vouched for nothing would be sound for nothing: the generator makes a
        // clean stream about one time in ten.
        assert!(
            found.accepted * 20 > found.streams,
            "only {} of {} streams accepted",
            found.accepted,
            found.streams
        );
    }

    /// Each guard is needed: with it dropped, the same streams find a stream the check vouches for
    /// and the walk does not.
    #[test]
    fn each_guard_of_the_record_check_is_needed_6501() {
        let cases = cases();
        let all = PlainGuards::ALL;
        for (name, guards) in [
            (
                "starts_on_rs",
                PlainGuards {
                    starts_on_rs: false,
                    ..all
                },
            ),
            (
                "ends_on_newline",
                // The record guard implies it, so both go.
                PlainGuards {
                    ends_on_newline: false,
                    record_ends_on_newline: false,
                    ..all
                },
            ),
            (
                "record_ends_on_newline",
                PlainGuards {
                    record_ends_on_newline: false,
                    ..all
                },
            ),
        ] {
            let found = sweep(guards, cases);
            assert!(
                found.unsound > 0,
                "{name}: no unsound stream in {cases} cases, so the test cannot fail without it"
            );
        }
    }

    /// What [`plain_record_sequence`] was before #7082 made it a run of [`PlainRecords`], kept as the
    /// reference the checker is held to.
    fn reference_plain_record_sequence(raw: &[u8], guards: PlainGuards) -> bool {
        use succinctly::json::validate::validate;
        if guards.starts_on_rs && raw.first() != Some(&ASCII_RS) {
            return false;
        }
        if guards.ends_on_newline && raw.last() != Some(&b'\n') {
            return false;
        }
        let record_ok = |record: &[u8]| {
            (!guards.record_ends_on_newline || record.last() == Some(&b'\n'))
                && validate(record).is_ok()
        };
        let last = raw.rsplit(|&b| b == ASCII_RS).next().unwrap_or(raw);
        if !record_ok(last) {
            return false;
        }
        let mut records = raw.split(|&b| b == ASCII_RS);
        if raw.first() == Some(&ASCII_RS) {
            records.next();
        }
        let mut any = false;
        for record in records {
            if !record_ok(record) {
                return false;
            }
            any = true;
        }
        any
    }

    /// #7082: the checker the windowed route runs a chunk at a time gives the verdict of the whole-slice
    /// one it replaced, for every stream, every set of guards and every way of cutting the stream.
    #[test]
    fn the_record_check_gives_one_verdict_however_the_stream_is_cut_7082() {
        use crate::cli::jq_seq_reader::PlainRecords;
        let all = PlainGuards::ALL;
        let none = PlainGuards {
            starts_on_rs: false,
            ends_on_newline: false,
            record_ends_on_newline: false,
        };
        let mut rng = Rng(0x7082_7082_7082_7082);
        let mut accepted = 0;
        for _ in 0..(cases() / 10).max(2_000) {
            let raw = stream(&mut rng);
            let shown = String::from_utf8_lossy(&raw).into_owned();
            for guards in [all, none] {
                let want = reference_plain_record_sequence(&raw, guards);
                assert_eq!(plain_record_sequence(&raw, guards), want, "whole {shown:?}");
                accepted += usize::from(want);
                // The windowed route has no separate UTF-8 gate: the records that pass are valid
                // UTF-8 whole.
                assert!(
                    !want || std::str::from_utf8(&raw).is_ok(),
                    "vouched for bytes that are not UTF-8: {shown:?}"
                );
                for cut in [1usize, 2, 3, 5, 8, 13, 64, 1 + rng.below(40)] {
                    let mut check = PlainRecords::new(guards);
                    let mut alive = true;
                    for piece in raw.chunks(cut) {
                        // An empty piece says nothing.
                        alive = check.feed(&[]) && check.feed(piece);
                        if !alive {
                            break;
                        }
                    }
                    assert_eq!(
                        alive && check.finish_with(&[]),
                        want,
                        "cut every {cut} bytes: {shown:?}"
                    );
                }
            }
        }
        assert!(accepted > 100, "only {accepted} streams were accepted");
    }

    /// Under `-s` the values are wrapped in one array, a level more than the deepest has, so a stream
    /// near the nesting ceiling keeps the walk (#2847): the record check alone vouches for a record
    /// 100 levels deep, and [`seq_stream_is_plain_records`] declines it under `-s` only.
    #[test]
    fn a_deep_record_under_slurp_keeps_the_walk_6501() {
        let mut raw = vec![ASCII_RS];
        raw.extend(nested(100));
        raw.push(b'\n');
        let all = PlainGuards::ALL;
        assert!(plain_record_sequence(&raw, all));
        assert!(seq_stream_is_plain_records(&raw, false, all));
        assert!(!seq_stream_is_plain_records(&raw, true, all));
    }

    /// The streams of the issue, one per guard, and the shapes the check must take.
    #[test]
    fn the_record_check_on_the_streams_of_the_issue_6501() {
        let all = PlainGuards::ALL;
        for (raw, want) in [
            (&b"\x1e{\"a\":1}\n\x1e[2]\n"[..], true),
            (b"\x1e1\n", true),
            (b"\x1e1 \n\x1e2\n", true),
            // Bytes before the first RS, no final newline, an RS straight after a number.
            (b"false\n", false),
            (b"\x1e12.5", false),
            (b"\x1e1\x1e", false),
            (b"\x1e1\n\x1e2", false),
            // Nothing, an empty record, a record that is not RFC 8259.
            (b"", false),
            (b"\x1e\n", false),
            (b"\x1e1\n\x1e\n", false),
            (b"\x1e007\n", false),
            (b"\x1enan\n", false),
        ] {
            assert_eq!(
                plain_record_sequence(raw, all),
                want,
                "{:?}",
                String::from_utf8_lossy(raw)
            );
        }
    }
}

/// #7472: jq counts its input lines in a `size_t` (`util.c`'s `current_line`), so past 2^32 lines
/// `input_line_number` and the `(at FILE:N)` marker go on counting: a value on line 4294967302 is
/// on that line in jq 1.7.1 and 1.8.2, where these routes used to answer 6. Each route's count
/// starts from [`TEST_LINE_SEED`] here, two line breaks short of 2^32, in place of a 4 GiB input.
#[cfg(test)]
mod lines_past_u32_tests_7472 {
    use super::tests::{observe_inputs_with, observe_seq};
    use super::*;

    /// Two line breaks short of 2^32: the first line counted is `u32::MAX`, which used to collide
    /// with the "no position" sentinel, and the ones after it are past 2^32.
    const SEED: usize = (1 << 32) - 2;

    /// Sets [`TEST_LINE_SEED`] for its lifetime.
    struct Seeded;

    impl Seeded {
        fn new(lines: usize) -> Self {
            TEST_LINE_SEED.with(|seed| seed.set(lines));
            Self
        }
    }

    impl Drop for Seeded {
        fn drop(&mut self) {
            TEST_LINE_SEED.with(|seed| seed.set(0));
        }
    }

    /// `seen`, as [`observe_inputs_with`] gives it, with every `Some((source, line))` moved `by`
    /// lines on: what a count that started `by` line breaks into each source reads.
    fn shifted(seen: &[String], by: u64) -> Vec<String> {
        seen.iter()
            .map(|row| {
                let Some(at) = row.find("at Some((") else {
                    return row.clone();
                };
                let (head, place) = row.split_at(at + "at Some((".len());
                let (source, line) = place
                    .trim_end_matches("))")
                    .split_once(", ")
                    .expect("a (source, line) pair");
                let line: u64 = line.parse().expect("a line");
                format!("{head}{source}, {}))", line + by)
            })
            .collect()
    }

    const STREAMS: &[&[&[u8]]] = &[
        &[b"1\n2\n3\n"],
        &[b"1\n2\n3"],
        &[b"1 2\n\n3\n\n"],
        // A fault partway: the documents after it are read eagerly, into the line table.
        &[b"{\"a\":1}\n[2]\n}\n{\"a\":4}\n5\n"],
        &[b"1\n2\n", b"3\n\n4\n"],
        &[b"1\n2\n", b"3 }\n4\n"],
    ];

    /// The lazy JSON route, the eager one (the line table and the queue's run table), a stream
    /// that turned malformed (the table the lazy tail hands out), and `-R`'s lines: each counts on
    /// past 2^32 as it counts from 0.
    #[test]
    fn json_and_raw_routes_count_past_two_to_the_32_7472() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut compared = 0;
        for files in STREAMS {
            for flags in [&[][..], &["-R"][..]] {
                for lazy_off in [false, true] {
                    let (from_zero, _) =
                        observe_inputs_with(dir.path(), files, flags, lazy_off, None);
                    let seeded = Seeded::new(SEED);
                    let (from_seed, _) =
                        observe_inputs_with(dir.path(), files, flags, lazy_off, None);
                    drop(seeded);
                    assert_eq!(
                        from_seed,
                        shifted(&from_zero, SEED as u64),
                        "{files:?} {flags:?} lazy_off={lazy_off}"
                    );
                    compared += 1;
                }
            }
        }
        assert_eq!(compared, STREAMS.len() * 4);
    }

    /// What the first stream reads, spelled out: lines 4294967295 (once the sentinel), 4294967296
    /// and 4294967297, and the end of the stream at 4294967297, on both routes.
    #[test]
    fn a_value_on_line_two_to_the_32_plus_one_is_on_that_line_7472() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _seeded = Seeded::new(SEED);
        for lazy_off in [false, true] {
            let (seen, _) = observe_inputs_with(dir.path(), &[b"1\n2\n3\n"], &[], lazy_off, None);
            assert_eq!(
                seen,
                [
                    "doc NumberLiteral(Int(1), \"1\") at Some((0, 4294967295))",
                    "doc NumberLiteral(Int(2), \"2\") at Some((0, 4294967296))",
                    "doc NumberLiteral(Int(3), \"3\") at Some((0, 4294967297))",
                    "end at Some((0, 4294967297))",
                    "end at None",
                    "end at None",
                ],
                "lazy_off={lazy_off}"
            );
        }
    }

    /// `--seq` keeps every record's place in [`LazySeqInputs`]' table (and the eager route in the
    /// line table): a stream resumed that many line breaks in (#7260) counts from there.
    #[test]
    fn seq_records_count_past_two_to_the_32_7472() {
        let dir = tempfile::tempdir().expect("tempdir");
        let streams: &[&[u8]] = &[
            b"\x1e1\n\x1e2\n\x1e3\n",
            b"\x1e1\n\x1e[2\n\x1e3\n",
            b"\x1e{\"a\":1}\n\n\x1e4\n",
        ];
        for stream in streams {
            for lazy_off in [false, true] {
                let (_, _, from_zero) = observe_seq(dir.path(), &[stream], &["-n"], lazy_off);
                crate::cli::jq_seq_reader::seed_line_base(SEED);
                let (_, _, from_seed) = observe_seq(dir.path(), &[stream], &["-n"], lazy_off);
                crate::cli::jq_seq_reader::seed_line_base(0);
                assert_eq!(
                    from_seed,
                    shifted(&from_zero, SEED as u64),
                    "{stream:?} lazy_off={lazy_off}"
                );
            }
        }
    }

    /// `--stream`'s reader counts its lines as it reads, one location at a time.
    #[test]
    fn stream_inputs_count_past_two_to_the_32_7472() {
        use clap::Parser;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("s.json");
        std::fs::write(&path, "1\n[2]\n3\n").unwrap();
        let read = |seed: usize| {
            let _seeded = Seeded::new(seed);
            let argv = ["jq", "-n", "--stream", "inputs", path.to_str().unwrap()];
            let cmd = JqCommand::try_parse_from(argv).unwrap();
            let (mut open_failed, mut opened) = (false, Vec::new());
            get_inputs(&cmd, true, true, &mut open_failed, &mut opened)
                .expect("no exit code")
                .expect("reads");
            let lazy = LAZY_STREAM_INPUTS
                .with(|slot| slot.borrow_mut().take())
                .expect("--stream reads as the program asks");
            jq::seed_remaining_inputs_from(stream_reader_producer(lazy));
            jq::count_reads_past_end();
            let mut seen = Vec::new();
            while let jq::InputPop::Document(value) = jq::pop_input() {
                seen.push(format!(
                    "doc {} at {:?}",
                    value.to_json(),
                    jq::current_input_location()
                ));
            }
            seen.push(format!("end at {:?}", jq::current_input_location()));
            seen
        };
        let from_zero = read(0);
        assert!(from_zero.len() > 4, "{from_zero:?}");
        assert_eq!(read(SEED), shifted(&from_zero, SEED as u64));
    }

    /// The `(at FILE:N)` marker prints the whole line, and an `UNKNOWN_LINE` entry still reads as
    /// `<unknown>`, past 2^32 lines as below.
    #[test]
    fn the_marker_names_a_line_past_two_to_the_32_7472() {
        let mut locations = InputLocations::new(vec![Some("nl.json".to_string())]);
        locations.push(0, (1 << 32) + 6);
        locations.push(0, usize::MAX);
        locations.push(0, u32::MAX as usize);
        assert_eq!(locations.get(0).to_string(), "nl.json:4294967302");
        assert_eq!(locations.get(1).to_string(), "<unknown>");
        assert_eq!(locations.get(2).to_string(), "nl.json:4294967295");
        assert_eq!(locations.source_at(1), None);
        assert_eq!(locations.source_at(2), Some(0));
        assert_eq!(
            locations.resolve(0, (1 << 32) + 6).to_string(),
            "nl.json:4294967302"
        );
        assert_eq!(
            InputLocations::single(InputLocation::at(Some("nl.json"), (1 << 33) + 1))
                .get(0)
                .to_string(),
            "nl.json:8589934593"
        );
        locations.eof_tail = Some(EofTail {
            newlines: (1 << 32) + 7,
            unknown: false,
        });
        assert_eq!(locations.exhausted(false), Some((0, (1 << 32) + 7)));
        assert_eq!(
            locations.slurp_eof(Some((1 << 32) + 7)),
            Some((0, (1 << 32) + 7))
        );
        // A window's dropped line breaks are added in 64 bits.
        let dropped = DroppedText {
            bytes: 1,
            newlines: 1 << 32,
            moved_newlines: 0,
            own_read: 0,
        };
        let tail = EofTail {
            newlines: 5,
            unknown: false,
        };
        assert_eq!(dropped.count_in(tail).newlines, (1 << 32) + 5);
    }

    /// Below 2^32 lines nothing grows: the line table keeps 8 bytes a value and no run of high
    /// words, and the queue it seeds keeps 40 bytes a document.
    #[test]
    fn the_line_table_is_unchanged_below_two_to_the_32_7472() {
        use clap::Parser;

        assert_eq!(std::mem::size_of::<(u32, u32)>(), 8);
        assert_eq!(std::mem::size_of::<(OwnedValue, u32, u32)>(), 40);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("fault.json");
        let mut text = String::from("{\"a\":1}\n}\n");
        for n in 0..1000 {
            text.push_str(&format!("{n}\n"));
        }
        std::fs::write(&path, &text).unwrap();
        let read = |seed: usize| {
            let _seeded = Seeded::new(seed);
            let argv = ["jq", "-n", "inputs", path.to_str().unwrap()];
            let cmd = JqCommand::try_parse_from(argv).unwrap();
            let (mut open_failed, mut opened) = (false, Vec::new());
            let (inputs, locations, ..) =
                get_inputs(&cmd, true, true, &mut open_failed, &mut opened)
                    .expect("no exit code")
                    .expect("reads");
            LAZY_JSON_INPUTS.with(|slot| slot.borrow_mut().take());
            (inputs.len(), locations)
        };
        let (values, below) = read(0);
        assert_eq!(values, 1001);
        let table = below.per_value();
        assert_eq!(table.len(), 1001);
        assert_eq!(table.highs().runs(), 0, "no run below 2^32 lines");
        // The entries are the 8-byte pairs, at the capacity the plain vector had.
        assert_eq!(std::mem::size_of_val(table.entries()), 8 * 1001);
        let mut plain: Vec<(u32, u32)> = Vec::new();
        for _ in 0..1001 {
            plain.push((0, 0));
        }
        assert_eq!(table.capacity(), plain.capacity());
        // Crossing 2^32 partway adds one run, and the entries stay the same size.
        let (_, above) = read(SEED);
        assert_eq!(above.per_value().highs().runs(), 1);
        assert_eq!(above.per_value().capacity(), plain.capacity());
        assert_eq!(above.per_value().get(0), Some((0, SEED as u64 + 1)));
        assert_eq!(above.per_value().get(1000), Some((0, SEED as u64 + 1002)));
    }

    #[test]
    fn write_newline_indent_matches_repeat_across_widths_and_depths() {
        for indent in ["", " ", "  ", "    ", "\t", "->"] {
            for level in [0, 1, 2, 16, 40, 70] {
                let mut got = Vec::new();
                write_newline_indent(&mut got, indent, level).unwrap();
                let want = format!("\n{}", indent.repeat(level));
                assert_eq!(
                    String::from_utf8(got).unwrap(),
                    want,
                    "indent={indent:?} level={level}"
                );
            }
        }
    }
}
