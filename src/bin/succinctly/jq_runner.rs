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

/// Evaluation context for passing variables to the jq evaluator.
#[derive(Debug, Default)]
pub struct EvalContext {
    /// Named arguments from --arg, --argjson, --slurpfile, --rawfile
    pub named: IndexMap<String, OwnedValue>,
    /// Positional arguments from --args or --jsonargs
    pub positional: Vec<OwnedValue>,
}

/// A module or filter's function definitions, as extracted from its parsed
/// `Expr`: name, parameters, body. Named (#2703) so the two-parameter
/// `Result<_, ModuleLoadError>` signatures this module needs don't also
/// spell out this tuple-of-a-tuple inline, which clippy's `type_complexity`
/// lint flags once it stops being folded into `anyhow::Result`'s single-
/// parameter alias.
type FuncDefList = Vec<(String, Vec<Param>, Expr)>;

/// One module's dependencies, grouped by the module each group came from
/// (#2951), in declaration order, with the alias an `import` group was
/// brought in under (`None` for an `include`). Only each dependency's
/// signature (name, params) travels here: the bodies stay in the cache and
/// are linked once, as a run of their own, by [`ModuleLoader::process_program`]
/// (#2955); a consuming def reaches them through forwarding stubs built from
/// these signatures by [`dep_stubs_for`].
type DepGroups = Vec<(u32, Option<String>, Vec<(String, Vec<Param>)>)>;

/// The run id reserved for `~/.jq`'s own defs (#2951) -- assigned in
/// [`ModuleLoader::new`] before any module can claim one.
const AUTO_LOAD_RUN_ID: u32 = 0;

/// Module loader for resolving and loading jq modules.
#[derive(Debug)]
pub struct ModuleLoader {
    /// Search path for modules (in order of priority): the current directory (#5327), then
    /// [`Self::lib_dirs`]
    search_path: Vec<PathBuf>,
    /// The library directories alone, which `modulemeta` searches (#5321)
    lib_dirs: Vec<PathBuf>,
    /// The note a `module not found` on [`Self::search_path`] or [`Self::lib_dirs`] carries: jq
    /// cannot expand the `~/` of `~/.jq` or of a `-L` entry with `HOME` unset, and says so (#7608).
    default_note: Option<String>,
    /// The directory a relative `search` entry in the main program's own directives is
    /// relative to: the working directory, or the `-f` file's directory (#5338)
    prog_origin: PathBuf,
    /// jq's own directory, which a `search` entry's `$ORIGIN/` stands for (#5338)
    jq_origin: PathBuf,
    /// Loaded modules, keyed by [`Self::run_key`] -- the same canonical-file
    /// key [`Self::run_ids`]/[`Self::run_origins`] intern by, not the literal
    /// path a caller happened to write (function definitions: name, params,
    /// body). Two different literal spellings of one module (`"dep"` from one
    /// includer, `"./dep"` from another) canonicalize to the same key here,
    /// so the module loads once regardless of how many spellings reach it
    /// (#2955) -- keying on the literal path used to let each spelling load
    /// and cache its own copy.
    loaded_modules: BTreeMap<String, FuncDefList>,
    /// Per module (same key as [`Self::loaded_modules`], same length and
    /// order as its `FuncDefList`): each def's own body's called names
    /// *plus* the link-name target of every stub actually wrapped around it
    /// (#3154). Recorded once, in [`Self::load_and_bind_module`], from data
    /// already computed there for [`dep_stubs_for`]'s own use -- exactly what
    /// a second `called_func_names` walk over the *wrapped* body would
    /// recompute, which is what [`Self::link_dependency_runs`] used to do
    /// before this table existed.
    reachable_calls: BTreeMap<String, Vec<BTreeSet<String>>>,
    /// Auto-loaded ~/.jq file definitions (if file exists): name, params, body
    auto_loaded_defs: FuncDefList,
    /// A `~/.jq` file that carries an `include`/`import`, parsed and waiting for
    /// [`Self::bind_dot_jq`] to resolve those directives (#5339). `None` for a `~/.jq`
    /// without any, whose defs are already in [`Self::auto_loaded_defs`], and once bound.
    dot_jq: Option<DotJq>,
    /// The path of a `~/.jq` that carries directives, bound or not, or that cannot be used
    /// at all, so [`Self::failure_report`] can walk it last, where jq does (#5339, #5351).
    /// `None` for one with neither: there is nothing of it to walk.
    dot_jq_path: Option<PathBuf>,
    /// Why a `~/.jq` that was read cannot be used (#5351): it does not parse, or holds a main
    /// expression (one that does not read is left out, #7665). jq refuses to compile anything
    /// while it is so, and
    /// [`Self::bind_dot_jq`] raises this.
    dot_jq_failure: Option<ReportEntry>,
    /// The modules whose own dependencies are currently being loaded, by resolved
    /// canonical file, outermost first (#2865).
    ///
    /// The cycle guard, and it has to be separate from `loaded_modules`: a
    /// module is *absent* from that cache for exactly as long as its own
    /// dependencies are loading, which is precisely the window in which a
    /// cycle closes. Keyed on the resolved file rather than the written path
    /// so `include "./m"` inside `m.jq` is still caught.
    loading: Vec<PathBuf>,
    /// Run id per origin, keyed by canonical file (#2951). One id per
    /// *source*, not per directive: a module included once and imported twice
    /// is one id wrapped in three runs, which is right -- the id names where
    /// a def was written, and each run's own alias is what distinguishes the
    /// copies.
    run_ids: BTreeMap<String, u32>,
    /// `run id -> canonical path`, so a compile error raised inside a module
    /// body can say which file it came from instead of `<top-level>`.
    run_origins: BTreeMap<u32, String>,
    /// Next unused run id. `0` is reserved for `~/.jq`.
    next_run_id: u32,
    /// `run id -> (decl_index, run id)` of that module's own dependencies
    /// (#2955), `decl_index` shared across `include`/`import` exactly as
    /// [`Import::decl_index`]/[`Include::decl_index`] number them. Read by
    /// [`Self::walk_modules`] (so by both [`Self::hoist_order`] and the
    /// compile-error order, [`Self::error_report_rank`]), which sorts by
    /// `decl_index` before recursing --
    /// insertion order alone is *not* declaration order here, because
    /// [`Self::module_dep_defs`] records all of a module's `include`s before
    /// any of its `import`s, regardless of how the two are interleaved in the
    /// source.
    deps_of: BTreeMap<u32, Vec<(usize, u32)>>,
    /// Each top-level `include`/non-data `import`'s `(decl_index, run id)`,
    /// exactly as [`Self::process_program`] resolved them via
    /// [`Self::run_id_for`] while wrapping their runs -- kept rather than
    /// re-derived from `Program`'s paths so [`Self::walk_modules`] does not
    /// repeat those filesystem lookups.
    top_ids: Vec<(usize, u32)>,
}

/// A parsed `~/.jq` whose `include`/`import` directives are not resolved yet (#5339).
#[derive(Debug)]
struct DotJq {
    program: Program,
    contents: String,
    path: PathBuf,
}

/// How [`ModuleLoader::walk_modules`] reached a module.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ModuleReach {
    /// The module's first expansion, after all of its dependencies.
    Expanded,
    /// A reach as some module's dependency (any number of times).
    AsDependency,
}

/// A [`ModuleLoader`] failure, structured enough to report in jq's own
/// per-case shape (#2703) -- unlike a flattened `anyhow::Error`, which loses
/// the distinction [`report_module_load_error`] needs.
///
/// One or more `include`/`import` directives that could not be honoured, in
/// the order jq prints them, with the trailer's count (#3573).
///
/// A single failure reaches the loader's callers as a one-entry report (see
/// [`Self::single`]); the two entry points that report to the user
/// ([`ModuleLoader::unqualified_def_names`] and
/// [`ModuleLoader::process_program`]) replace it with the whole program's
/// report, because jq prints every failure its walk reaches and the loader
/// stops at the first (see [`ModuleLoader::failure_report`]).
#[derive(Debug)]
pub(crate) struct ModuleLoadError {
    entries: Vec<ReportEntry>,
    /// The trailer's `N compile errors`. Not always `entries.len()`: a missing
    /// module returns `1` for the level it stops, discarding what that level
    /// had counted, and the level that loaded a module adds that `1` to its
    /// own count.
    errors: usize,
}

impl ModuleLoadError {
    /// A single directive failure, counted once.
    fn single(entry: ReportEntry) -> Self {
        Self {
            entries: vec![entry],
            errors: 1,
        }
    }
}

/// One failure in jq's compile-error report ([`ModuleLoadError`]).
#[derive(Debug)]
pub(crate) enum ReportEntry {
    /// No `{module_path}.jq` (or, for a data import, `.json`) was found
    /// anywhere in the search path. jq's own shape has no source location to
    /// show for this case: `module not found: {module_path}`, a blank line
    /// standing in for the missing echo, then the usual trailer. Confirmed
    /// live against jq 1.7.1, byte-for-byte.
    NotFound {
        module_path: String,
        /// jq's parenthesised note after the message: the last search entry it could not
        /// expand (`Could not expand ~/.jq. (Could not find home directory.)` with `HOME`
        /// unset, #7608), or `None`.
        note: Option<String>,
    },
    /// A module's own `include`/`import` chain leads back to a module still
    /// being loaded (`ca` includes `cb` includes `ca`, or a module including
    /// itself). jq 1.8.2 reports `circular import of {path}` (CVE-2026-44777, #7530)
    /// and treats it as a missing module does: it stops that level and returns
    /// `1` for it, and the levels above go on. `path` is the canonical absolute
    /// path of the module that was re-entered, as jq names it.
    ///
    /// jq 1.7.1 does not diagnose this at all: it recurses until it dies
    /// (`jq -L . -n 'include "ca"; a'` exits **139**, SIGSEGV, with no output on
    /// either stream), so 1.8.2 is the only reference for the output (#2865).
    Cycle { path: PathBuf },
    /// The module's own contents failed to parse -- jq's fourth compile-error
    /// kind (#2703). Carries everything [`report_module_load_error`] needs to
    /// build jq's shape: the module's *canonical absolute* path (jq names the
    /// module by it, and canonicalizing turns `/tmp/...` into
    /// `/private/tmp/...`), the module's text for the line echo, and the
    /// parser error holding the byte position. The message wording stays
    /// succinctly's own (jq's `syntax error, unexpected ...` phrasing is
    /// per-parse-state -- see [`report_syntax_error`]), and jq's source-echo
    /// padding is not a fixed formula (the issue's own follow-up note), so
    /// the padding reuses the same column rule the undefined-name path uses.
    Syntax {
        path: PathBuf,
        contents: String,
        error: jq::ParseError,
    },
    /// A data import's file exists but could not be read or parsed (#2956),
    /// or a module's file exists but could not be read (#3573): jq loads a
    /// module through the same reader, so an unreadable module is printed
    /// `error loading data file <path>: ...` and counted, and the walk goes on
    /// (`include "m1"; include "perm"` prints `perm`, then `m1`). A module with
    /// invalid UTF-8 is not unreadable: jq parses the raw bytes, and so does
    /// [`read_library`] (#5351).
    ///
    /// Past the `error loading data file {path}:` prefix, a file that is not
    /// JSON is worded as jq's parser words it (`Invalid numeric literal at
    /// line 1, column 4` for `not json`), from the crate's model of that parser
    /// (#7769, [`parse_json_file`]). `path` is the resolved file, matching
    /// [`Self::Syntax`]'s own by-path naming.
    Data(DataFileFailure),
    /// A library -- a module, or `~/.jq` -- holds an expression of its own after its
    /// definitions (#5351). jq checks this right after parsing the file, before it
    /// looks at the file's own `import`/`include`, and counts it as one error:
    /// `jq: error: jq: error: library should only have function definitions, not a main
    /// expression`, then `<unknown location>` where the source echo would be. The doubled
    /// `jq: error:` prefix is jq's own, captured live against 1.7.1.
    MainExpression,
}

/// A data import's file that exists but could not be read or parsed
/// ([`ReportEntry::Data`]).
#[derive(Debug)]
pub(crate) struct DataFileFailure {
    path: PathBuf,
    detail: String,
}

mod compile_errors;
use compile_errors::*;

/// Print one [`ReportEntry`] the way jq prints it (#2703, #2956, #3573).
fn print_report_entry(entry: &ReportEntry) {
    match entry {
        // jq's own shape for a module it cannot find: the message, then a blank
        // line standing in for the missing source echo.
        ReportEntry::NotFound { module_path, note } => {
            // jq rejects a malformed path before it searches, in the same report (#5322).
            match invalid_module_path(module_path) {
                Some(message) => eprintln!("jq: error: {message}"),
                None => eprintln!(
                    "jq: error: {}",
                    module_not_found(module_path, note.as_deref())
                ),
            }
            eprintln!();
        }
        ReportEntry::Cycle { path } => {
            eprintln!("jq: error: circular import of {}", path.display());
            eprintln!();
        }
        // jq 1.7.1 names the module by its resolved *absolute* path, and the next
        // entry or the trailer follows the echoed source line directly: no blank
        // line, as after a top-level syntax error (#3624, measured on the pinned
        // macOS `/usr/bin/jq` and on the static Linux 1.7.1 release binary).
        ReportEntry::Syntax {
            path,
            contents,
            error,
        } => print_syntax_error(
            &error.message,
            contents,
            error.position,
            &path.display().to_string(),
        ),
        ReportEntry::Data(DataFileFailure { path, detail }) => {
            eprintln!("jq: error loading data file {}: {detail}", path.display());
            eprintln!();
        }
        ReportEntry::MainExpression => {
            eprintln!(
                "jq: error: jq: error: library should only have function definitions, not a main expression"
            );
            eprintln!("<unknown location>");
        }
    }
}

/// Print a [`ModuleLoadError`] the way `run_jq`'s two call sites both need
/// to (#2703): one shared place so the not-found case's jq-matching shape
/// can't drift between them the way the two `eprintln!("jq: module error:
/// {e}")` sites used to have to be kept in step by hand.
fn report_module_load_error(e: &ModuleLoadError) {
    for entry in &e.entries {
        print_report_entry(entry);
    }
    eprintln!(
        "jq: {} compile error{}",
        e.errors,
        if e.errors == 1 { "" } else { "s" }
    );
}

/// A [`build_context`] (or [`get_filter`]) failure that jq treats as a
/// *usage* error -- `--argjson`/`--jsonargs` given a bad value,
/// `--slurpfile`/`--rawfile` given an unreadable file or malformed JSON,
/// `-f`/`--from-file` given an unreadable filter file -- as opposed to some
/// other, unrelated `anyhow::Error` the two might still propagate (#3051,
/// #3096, #3098).
///
/// Distinguished the same way [`ModuleLoadError`] is: an opaque
/// `anyhow::Error` routed through `main`'s own top-level `?` prints a
/// generic two-part `Error: .../Caused by:` block and exits 1, where jq
/// prints one line prefixed `jq:` (plus, for `--argjson`/`--jsonargs`, a
/// usage-hint trailer) and exits 2 (`USAGE_ERROR`) -- each `message` below
/// confirmed live against jq 1.7.1. `message` is pre-formatted by each call
/// site below so [`report_usage_error`] only has to print it.
enum BuildContextError {
    /// Bytes, not text: a message names a file by the bytes of its argv word, as jq does (#7426).
    Usage(Vec<u8>),
    Other(anyhow::Error),
}

impl From<anyhow::Error> for BuildContextError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

/// The text of a library file -- a module, or `~/.jq` -- read as jq reads it (#5351): jq parses
/// the raw bytes, so a byte that is not UTF-8 is harmless inside a comment, reads as U+FFFD
/// inside a string, and is a syntax error anywhere else. Decoding it lossily hands the parser
/// the same three outcomes, where `read_to_string` refused the whole file. A file that is UTF-8
/// throughout becomes the text with no copy (#7814).
fn read_library(path: &Path) -> std::io::Result<String> {
    std::fs::read(path).map(|bytes| {
        String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    })
}

/// Strip Rust's `std::io::Error` Display's own `" (os error N)"` suffix,
/// which has no jq equivalent -- jq's C `strerror()` call never appends an
/// errno number. Leaves any other message untouched.
fn strerror_only(e: &std::io::Error) -> String {
    let full = e.to_string();
    match full.rsplit_once(" (os error ") {
        Some((message, _)) => message.to_string(),
        None => full,
    }
}

/// The `<detail>` of jq's `Could not open <file>: <detail>` for a file it reads whole (`-f`,
/// `--slurpfile`, `--rawfile`: jq's `jv_load_file`), which checks for a directory itself and says
/// `It's a directory` where `strerror` would say `Is a directory` (#7439, captured from jq 1.7.1:
/// `jq -f`, `jq -n --rawfile x . 1`). Any other failure is `strerror`'s text.
fn load_file_detail(e: &std::io::Error) -> String {
    if e.raw_os_error() == Some(EISDIR) {
        "It's a directory".to_string()
    } else {
        strerror_only(e)
    }
}

/// Read `--slurpfile`/`--rawfile`'s file argument, wrapped in jq's own
/// `Bad JSON in --<flag> <name> <file>: Could not open <file>: <detail>`
/// shape on a read failure (#3051, confirmed live for both flags) -- one
/// place so a future wording tweak can't land on one flag and not the
/// other the way the two near-identical inline blocks it replaces could
/// have drifted.
///
/// The file is opened by the bytes of its argv word (#7426), and the prefix names the variable and
/// the file by theirs, as jq's `fprintf` does; the detail after it is jq's own text, so the file
/// there reads as [`crate::cli::jq_word_text`] makes it. The file's bytes are handed back as read:
/// jq reads them whatever they hold, a byte that is not UTF-8 included (#7436).
fn read_arg_file(
    flag: &str,
    name: &std::ffi::OsStr,
    file: &std::ffi::OsStr,
) -> Result<Vec<u8>, BuildContextError> {
    std::fs::read(file).map_err(|e| {
        // #7576: a file there is no room for is jq's `cannot allocate memory`, not one that would not open.
        abort_if_out_of_memory(&e);
        bad_arg_file(
            flag,
            name,
            file,
            &format!(
                "Could not open {}: {}",
                crate::cli::jq_word_text(file),
                load_file_detail(&e)
            ),
        )
    })
}

/// The text jq 1.7.1's `jv_load_file` makes of a file it reads raw (#7436): the program of `-f` and the
/// string of `--rawfile`. It reads the file 4,096 bytes at a time, reads on to the end of a character
/// the last byte of a full read starts (`jvp_utf8_backtrack`), and appends each read to the string on
/// its own (`jv_string_append_buf`), so a byte that is not UTF-8 is U+FFFD by jq's rule
/// ([`succinctly::text::utf8::substitute_invalid_utf8_jq_style`]) over the read that holds it: a
/// sequence a read ends inside is one U+FFFD to the read's end, the bytes the next read starts with
/// a text of their own.
///
/// Every read of a file that is UTF-8 throughout is UTF-8 too, since each one ends on a whole
/// character, so such a file's text is its bytes: the buffer becomes the string with no copy, and
/// only a file with a byte that is not UTF-8 takes the walk (#7814). The walk then starts at the
/// read that holds the first such byte, keeping the reads before it in place.
fn jq_raw_file_text(bytes: Vec<u8>) -> String {
    let e = match String::from_utf8(bytes) {
        Ok(text) => return text,
        Err(e) => e,
    };
    let valid = e.utf8_error().valid_up_to();
    let mut bytes = e.into_bytes();
    // The reads wholly inside the valid prefix; the first invalid byte is in the next one.
    let mut at = 0;
    loop {
        let len = jq_raw_read_len(&bytes[at..]);
        if at + len > valid {
            break;
        }
        at += len;
    }
    let rest = bytes.split_off(at);
    let mut text =
        String::from_utf8(bytes).expect("the reads before the first invalid byte are UTF-8");
    text.reserve(rest.len());
    let mut rest = rest.as_slice();
    while !rest.is_empty() {
        let (read, after) = rest.split_at(jq_raw_read_len(rest));
        match std::str::from_utf8(read) {
            Ok(valid) => text.push_str(valid),
            Err(_) => text.push_str(&succinctly::text::utf8::substitute_invalid_utf8_jq_style(
                read,
            )),
        }
        rest = after;
    }
    text
}

/// The length of the read [`jq_raw_file_text`] takes at the start of `rest`, the bytes of the file
/// not yet read: 4,096 bytes, and on to the end of the character a full read ends inside; a short
/// read met the end of the file, so only a full one reads on.
fn jq_raw_read_len(rest: &[u8]) -> usize {
    const READ: usize = 4096;
    let len = rest.len().min(READ);
    if len == READ {
        len + utf8_bytes_missing_at_end(&rest[..len]).min(rest.len() - len)
    } else {
        len
    }
}

/// How many bytes the character `read` ends inside is short of, as jq's `jvp_utf8_backtrack` counts
/// them from the last byte back to the lead (#7436): 0 for a read that ends on a whole character,
/// on a byte that leads nothing, on continuation bytes with no lead before them, or on one byte.
fn utf8_bytes_missing_at_end(read: &[u8]) -> usize {
    // jq's `utf8_coding_length`: 0xFF for a continuation byte, 0 for a byte that is never a lead.
    const CONTINUATION: usize = 0xFF;
    let coding_length = |byte: u8| match byte {
        0x00..=0x7F => 1,
        0x80..=0xBF => CONTINUATION,
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 0,
    };
    if read.len() < 2 {
        return 0;
    }
    let mut seen = 1;
    let mut length = CONTINUATION;
    for &byte in read.iter().rev() {
        length = coding_length(byte);
        if length != CONTINUATION {
            break;
        }
        seen += 1;
    }
    if length == 0 || length == CONTINUATION {
        0
    } else {
        length.saturating_sub(seen)
    }
}

#[cfg(test)]
mod raw_file_text_tests {
    use super::{jq_raw_file_text, utf8_bytes_missing_at_end};

    /// The walk over every read from the first byte, as #7436 wrote it: the answer
    /// [`jq_raw_file_text`]'s shortcuts must keep (#7814).
    fn every_read_walked(bytes: &[u8]) -> String {
        const READ: usize = 4096;
        let mut text = String::with_capacity(bytes.len());
        let mut at = 0;
        while at < bytes.len() {
            let mut len = (bytes.len() - at).min(READ);
            if len == READ {
                len += utf8_bytes_missing_at_end(&bytes[at..at + len]).min(bytes.len() - at - len);
            }
            let read = &bytes[at..at + len];
            match std::str::from_utf8(read) {
                Ok(valid) => text.push_str(valid),
                Err(_) => text.push_str(&succinctly::text::utf8::substitute_invalid_utf8_jq_style(
                    read,
                )),
            }
            at += len;
        }
        text
    }

    /// The last character boundary of `text` at or before `at`.
    fn boundary_at_or_before(text: &str, at: usize) -> usize {
        (0..=at.min(text.len()))
            .rev()
            .find(|&i| text.is_char_boundary(i))
            .unwrap_or(0)
    }

    /// Files that are UTF-8 throughout, and files with one or two bad sequences at the start, in a
    /// read, at and either side of a read's edge, and at the end, behind text of one- to four-byte
    /// characters so that reads end inside characters and read on.
    fn files() -> Vec<Vec<u8>> {
        let fills: [&str; 4] = ["a", "\u{e9}", "\u{20ac}", "\u{1f600}"];
        let bad: [&[u8]; 9] = [
            b"\xff",
            b"\xc3",
            b"\xe1\x41",
            b"\xf0\x9f\x98",
            b"\xed\xa0\x80",
            b"\x80",
            b"\xc0\xaf",
            b"\xf4\x90\x80\x80",
            b"\xe2\x82",
        ];
        let at = [
            0, 1, 2, 4093, 4094, 4095, 4096, 4097, 4098, 8190, 8191, 8192, 12289,
        ];
        let mut files = vec![Vec::new(), b"\0".to_vec(), b"\xef\xbb\xbfab\0c".to_vec()];
        for fill in fills {
            let text = fill.repeat(13_000 / fill.len());
            files.push(text.clone().into_bytes());
            for seq in bad {
                for &cut in &at {
                    let cut = boundary_at_or_before(&text, cut);
                    let mut once = text.as_bytes()[..cut].to_vec();
                    once.extend_from_slice(seq);
                    files.push(once.clone());
                    once.extend_from_slice(&text.as_bytes()[cut..]);
                    files.push(once.clone());
                    let later = boundary_at_or_before(&text, cut + 4100);
                    let mut twice = once[..later + seq.len()].to_vec();
                    twice.extend_from_slice(b"\xff");
                    twice.extend_from_slice(&once[later + seq.len()..]);
                    files.push(twice);
                }
            }
        }
        files
    }

    #[test]
    fn shortcuts_answer_as_the_walk_over_every_read() {
        for file in files() {
            assert_eq!(
                jq_raw_file_text(file.clone()),
                every_read_walked(&file),
                "file of {} bytes",
                file.len()
            );
        }
    }

    #[test]
    fn a_file_that_is_utf8_throughout_is_its_own_text_with_no_copy() {
        let bytes = "\u{1f600}".repeat(5_000).into_bytes();
        let buffer = bytes.as_ptr();
        let text = jq_raw_file_text(bytes);
        assert_eq!(text.as_ptr(), buffer);
        assert_eq!(text, "\u{1f600}".repeat(5_000));
    }
}

/// jq's `Bad JSON in --<flag> <name> <file>: <detail>` (#3051), `name` and `file` as the bytes of
/// their argv words (#7426).
fn bad_arg_file(
    flag: &str,
    name: &std::ffi::OsStr,
    file: &std::ffi::OsStr,
    detail: &str,
) -> BuildContextError {
    let mut message = format!("Bad JSON in --{flag} ").into_bytes();
    message.extend_from_slice(&crate::cli::os_word_bytes(name));
    message.push(b' ');
    message.extend_from_slice(&crate::cli::os_word_bytes(file));
    message.extend_from_slice(format!(": {detail}").as_bytes());
    BuildContextError::Usage(message)
}

/// Why jq refuses `module_path` as a relative module path before searching for it (#5322): its
/// `validate_relpath`, the same three checks in the same order, confirmed live against jq 1.7.1.
///
/// A NUL byte comes before all of them (#7450): jq 1.8.2 refuses it with `Module path contains a
/// NUL byte` (CVE-2026-43895, commit 9d223f153c), where 1.7.1 looked the path up as a C string cut
/// at the NUL, so `include "a\u0000b"` read `module not found: a`. The newer answer is taken: the
/// 1.7.1 lookup could open a different file from the one the program names.
///
/// A backslash next; then the components left to right, where the first of "equal to the one
/// before it" (`b/b`, and `a///b` for its empty ones) and `..` ends the scan -- so `../a/a` is a
/// parent-directory error and `a/a/..` an equal-components one. `a//b`, `a/./b`, `/abs` and `b/`
/// pass, and are simply not found when nothing is there.
fn invalid_module_path(module_path: &str) -> Option<String> {
    if module_path.contains('\0') {
        return Some("Module path contains a NUL byte".to_string());
    }
    if module_path.contains('\\') {
        return Some(format!(
            "Modules must be named by relative paths using '/', not '\\' ({module_path})"
        ));
    }
    let mut previous = None;
    for component in module_path.split('/') {
        if previous == Some(component) {
            return Some(format!(
                "module names must not have equal consecutive components: {module_path}"
            ));
        }
        if component == ".." {
            return Some(format!(
                "Relative paths to modules may not traverse to parent directories ({module_path})"
            ));
        }
        previous = Some(component);
    }
    None
}

/// What one directive asks the search to find: the path as written and, when the directive
/// carries `search` metadata, the directories that replace the default list for it (#5338).
struct Target<'a> {
    path: &'a str,
    search: Option<Vec<PathBuf>>,
    /// The note a `module not found` for `search` carries ([`unexpanded_home_note`]).
    search_note: Option<String>,
}

#[cfg(test)]
impl<'a> Target<'a> {
    /// A directive without `search` metadata, resolved on the default list.
    const fn plain(path: &'a str) -> Self {
        Self {
            path,
            search: None,
            search_note: None,
        }
    }
}

/// jq's `module not found: <path>`, with the note of the search list it was looked for in, in
/// parentheses, when there is one (#7608).
fn module_not_found(module_path: &str, note: Option<&str>) -> String {
    match note {
        Some(note) => format!("module not found: {module_path} ({note})"),
        None => format!("module not found: {module_path}"),
    }
}

/// The note jq's `find_lib` puts after a `module not found` (#7608): `build_lib_search_chain`
/// expands each search entry in turn and keeps the error of the last one that does not expand.
/// Only a `~/` entry can fail, and only with `HOME` unset (`get_home`); an empty `HOME` expands
/// (to `/...`). `entries` are the search list as written, in order.
fn unexpanded_home_note<'e>(entries: impl IntoIterator<Item = &'e str>) -> Option<String> {
    if std::env::var_os("HOME").is_some() {
        return None;
    }
    entries
        .into_iter()
        .filter(|entry| entry.starts_with("~/"))
        .last()
        .map(|entry| format!("Could not expand {entry}. (Could not find home directory.)"))
}

/// [`unexpanded_home_note`] for the library list ([`library_dirs`]): the `-L` entries, or jq's
/// default list when there are none. A `-L` entry that names a directory as written is no `~/`
/// to jq, which takes its real path first.
fn library_note(cli_dirs: &[PathBuf]) -> Option<String> {
    if cli_dirs.is_empty() {
        unexpanded_home_note(DEFAULT_LIBRARY_ENTRIES)
    } else {
        unexpanded_home_note(
            cli_dirs
                .iter()
                .filter(|entry| !entry.is_dir())
                .filter_map(|entry| entry.to_str()),
        )
    }
}

/// The directories an `import`/`include`'s `search` metadata names, or `None` for a directive
/// without it, which uses the default list (#5338).
///
/// A `search` **replaces** the default list for that one directive: the current directory and
/// `-L` are not tried after it, so `{search:"./nonexist"}` finds nothing even where the current
/// directory holds the module. A string is a list of one; an array contributes its string
/// entries and skips the rest; any other value (a number, `null`, an object) is an empty list
/// and finds nothing. Each entry is `~/...` under `$HOME`, `$ORIGIN/...` under jq's own
/// directory (`jq_origin`), a path that starts with `/` as it stands, and anything else
/// (including the empty string, but not exactly `.`, which is the working directory)
/// relative to `origin`: the directory of the file that holds the directive, or for the main
/// program the working directory (the `-f` file's directory under `-f`). Captured live
/// against jq 1.7.1, including that a relative entry in a *module's* directive (or in
/// `~/.jq`) resolves against that file's directory and not the working one. A
/// `module {search: ...};` header is not read.
fn directive_search(
    metadata: Option<&MetaObject>,
    origin: &Path,
    jq_origin: &Path,
) -> Option<Vec<PathBuf>> {
    Some(
        directive_search_entries(metadata)?
            .into_iter()
            .filter_map(|entry| expand_search_entry(entry, origin, jq_origin))
            .collect(),
    )
}

/// The `search` entries of a directive's metadata as written, or `None` without one; see
/// [`directive_search`].
fn directive_search_entries(metadata: Option<&MetaObject>) -> Option<Vec<&str>> {
    let (_, value) = metadata?.iter().find(|(key, _)| key == "search")?;
    Some(match value {
        MetaValue::String(entry) => vec![entry.as_str()],
        MetaValue::Array(items) => items
            .iter()
            .filter_map(|item| match item {
                MetaValue::String(entry) => Some(entry.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}

/// The note a `module not found` for a directive with `search` metadata carries (#7608).
fn directive_search_note(metadata: Option<&MetaObject>) -> Option<String> {
    unexpanded_home_note(directive_search_entries(metadata)?)
}

/// One `search` entry as a directory; see [`directive_search`].
fn expand_search_entry(entry: &str, origin: &Path, jq_origin: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("HOME");
    expand_search_entry_with(entry, home.as_deref().map(Path::new), origin, jq_origin)
}

/// [`expand_search_entry`] with `$HOME` given, so it can be tested without touching the
/// environment.
fn expand_search_entry_with(
    entry: &str,
    home: Option<&Path>,
    origin: &Path,
    jq_origin: &Path,
) -> Option<PathBuf> {
    if let Some(rest) = entry.strip_prefix("~/") {
        // jq refuses a `~/` it cannot expand; here the entry finds nothing.
        // jq joins with a `/` as text, so an empty `$HOME` gives `/rest`.
        let mut dir = home?.as_os_str().to_os_string();
        dir.push("/");
        dir.push(rest);
        return Some(PathBuf::from(dir));
    }
    if let Some(rest) = entry.strip_prefix("$ORIGIN/") {
        Some(jq_origin.join(rest))
    } else if Path::new(entry).is_absolute() {
        Some(PathBuf::from(entry))
    } else if entry == "." {
        // Exactly `.` is the working directory, whatever file holds the directive.
        Some(PathBuf::from("."))
    } else {
        Some(origin.join(entry))
    }
}

/// jq's own search list when no `-L` is given, unexpanded (`get_search_list` reports it so).
const DEFAULT_LIBRARY_ENTRIES: [&str; 3] = ["~/.jq", "$ORIGIN/../lib/jq", "$ORIGIN/../lib"];

/// The module library directories (#7428, #7430): the `-L` entries, or jq's default list when
/// there are none -- never both, so a `-L` turns `~/.jq` and `$ORIGIN/../lib` off.
///
/// A `-L` entry that names a directory as written is kept as it stands (jq takes its real path when
/// it exists, so a directory literally called `~` wins over the `$HOME` expansion). Any other
/// entry is expanded the way jq's `build_lib_search_chain` does: `~/` under `$HOME`, `$ORIGIN/`
/// under jq's own directory, an absolute path as it is, `.` as the working directory, and the
/// rest relative to `origin`; `~` and `$ORIGIN` without a slash are not expanded. An entry that
/// cannot be expanded (`~/` with no `$HOME`) is skipped, and so is one that is no directory. The
/// `JQ_LIBRARY_PATH` directories (a succinctly extension) follow the `-L` ones.
fn library_dirs(
    cli_dirs: &[PathBuf],
    env_dirs: &[PathBuf],
    origin: &Path,
    jq_origin: &Path,
) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME");
    let expand = |entry: &Path, as_written: bool| -> Option<PathBuf> {
        if as_written && entry.is_dir() {
            return Some(entry.to_path_buf());
        }
        // An empty `-L ""` searches nothing: jq does not take it for the working directory.
        let text = entry.to_str().filter(|text| !text.is_empty())?;
        let dir =
            expand_search_entry_with(text, home.as_deref().map(Path::new), origin, jq_origin)?;
        dir.is_dir().then_some(dir)
    };
    let mut dirs: Vec<PathBuf> = cli_dirs
        .iter()
        .filter_map(|entry| expand(entry, true))
        .collect();
    dirs.extend(env_dirs.iter().cloned());
    if cli_dirs.is_empty() {
        dirs.extend(
            DEFAULT_LIBRARY_ENTRIES
                .iter()
                .filter_map(|entry| expand(Path::new(entry), false)),
        );
    }
    dirs
}

/// Resolve a module path to a file path within `search_path`.
///
/// A free function rather than a `ModuleLoader` method (#2395). The original
/// reason -- its caller holding a mutable borrow of the module cache across
/// the call -- went away with #2865, which had to drop that `entry()`
/// spelling to make the loader re-entrant; it stays a free function because
/// it reads nothing but the search path, and its caller
/// ([`ModuleLoader::load_and_bind_module`]) does re-enter `&mut self` around
/// it to load the module's own dependencies.
fn resolve_module_in(search_path: &[PathBuf], module_path: &str) -> Option<PathBuf> {
    // #2702: real jq appends `.jq` unconditionally -- `include "m.jq"` looks
    // for `m.jq.jq`, never `m.jq` itself. Confirmed live against jq 1.7.1.
    resolve_with_suffix(search_path, module_path, ".jq")
}

/// The first file jq finds for the relative `module_path` plus `suffix`, trying
/// every spelling in one search directory before the next directory (#5294).
///
/// jq 1.7.1 looks for `m{suffix}`, then the directory-module spellings
/// `m/jq/main{suffix}` and `m/<last component of m>{suffix}` (`b/b.jq` for
/// `import "b"`, `p/q/q.jq` for `import "p/q"`), in that order -- confirmed live with
/// all three present, where `b/jq/main.jq` beat `b/b.jq`, and with one directory
/// holding `b/b.jq` ahead of a later one holding `b.jq`, where the earlier directory won.
///
/// A spelling is found when `stat` finds anything there, as in jq's `find_lib` (#7663): a
/// directory, or a file that will not open, is the module, and reading it then fails with
/// `error loading data file <path>: Could not open <path>: It's a directory` (or the open's own
/// error), never `module not found` or a module further down the path. Only a spelling `stat`
/// says is absent (`ENOENT`) moves on to the next spelling; any other failure (a symlink loop,
/// a file where a directory should be) moves on to the next search directory, skipping the
/// directory-module spellings, as jq does.
fn resolve_with_suffix(
    search_path: &[PathBuf],
    module_path: &str,
    suffix: &str,
) -> Option<PathBuf> {
    if invalid_module_path(module_path).is_some() {
        return None;
    }
    let last = module_path.rsplit('/').next().unwrap_or(module_path);
    let spellings = [
        format!("{module_path}{suffix}"),
        format!("{module_path}/jq/main{suffix}"),
        format!("{module_path}/{last}{suffix}"),
    ];
    for base in search_path {
        for spelling in &spellings {
            // #6120: jq joins the directory and the name with a `/`, so a name that starts with
            // one is `lib//a.jq`, the file system's `lib/a.jq`. `Path::join` would take it as an
            // absolute path and drop the directory.
            let full_path = base.join(spelling.trim_start_matches('/'));
            match std::fs::metadata(&full_path) {
                Ok(_) => return Some(full_path),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => break,
            }
        }
    }
    None
}

/// The `<detail>` of jq's `error loading data file <path>: <detail>` for a module or data file
/// that was found but would not read (#7663): jq's `jv_load_file` says `Could not open <path>:
/// <reason>`, naming the file by the resolved path the report names it by, with `It's a
/// directory` for a directory ([`load_file_detail`]).
fn library_read_detail(canonical: &Path, e: &std::io::Error) -> String {
    format!(
        "Could not open {}: {}",
        canonical.display(),
        load_file_detail(e)
    )
}

/// Resolve a **data** import's path (`{module_path}.json`) against the
/// search path (#2865), mirroring [`resolve_module_in`]'s own first-match
/// search but for the `.json` suffix a data import reads instead of the
/// unconditional `.jq` one (#2702) a module import does.
///
/// Confirmed live against jq 1.7.1, which resolves `import "data" as $d;`
/// to `data.json` and reports `module not found: data` when there is none.
fn resolve_data_file_in(search_path: &[PathBuf], module_path: &str) -> Option<PathBuf> {
    resolve_with_suffix(search_path, module_path, ".json")
}

/// Load one **data** import's binding value (#2956): resolve `{path}.json`
/// on the search path, read it, and parse it exactly as `--slurpfile` parses
/// its own file -- a whitespace/self-delineated *stream* of JSON values,
/// wrapped in one array (`parse_json_stream` plus `OwnedValue::array_from`,
/// the same pair [`build_context`]'s own `--slurpfile` arm uses). Confirmed
/// live against jq 1.7.1: a data file holding more than one top-level value
/// wraps all of them (`{"z":9}\n{"y":1}` imports as `[{"z":9},{"y":1}]`), and
/// a file holding a single array value still wraps it once more
/// (`[1,2,3]` imports as `[[1,2,3]]`) -- the array is always the *stream*
/// wrapper, never unwrapped even when the lone value is itself an array.
///
/// Distinguishes [`ReportEntry::NotFound`] (no such file -- reported
/// identically to a missing module import) from [`ReportEntry::Data`] (the
/// file exists but a read or parse failed), matching jq's own two-way split
/// confirmed live: `module not found: nope` for the former, `error loading
/// data file <path>: <detail>` for the latter.
fn load_data_import(
    search_path: &[PathBuf],
    note: Option<String>,
    module_path: &str,
    raw: bool,
) -> Result<OwnedValue, ModuleLoadError> {
    let Some(path) = resolve_data_file_in(search_path, module_path) else {
        return Err(ModuleLoadError::single(ReportEntry::NotFound {
            module_path: module_path.to_string(),
            note,
        }));
    };
    read_data_file(&path, raw)
        .map_err(|failure| ModuleLoadError::single(ReportEntry::Data(failure)))
}

/// Whether a data import's metadata asks for its file's text (#7645): `import "f" as $d {raw:
/// true};` binds `$d` to one string, the file read as `--rawfile` reads its file, where any other
/// import parses it as a stream of JSON values. jq's `process_dependencies` reads `raw` as raw only
/// when it is `true` itself, so `raw: 1`, `raw: "true"` and `raw: null` parse the file (captured
/// against jq 1.7.1 and 1.8.2). A library import reads its file as text either way, so `raw` means
/// nothing to one.
fn data_import_is_raw(metadata: Option<&MetaObject>) -> bool {
    metadata.is_some_and(|metadata| {
        metadata
            .iter()
            .any(|(key, value)| key == "raw" && *value == MetaValue::Bool(true))
    })
}

/// Read and parse one resolved data file ([`load_data_import`]'s second half),
/// so the failure report's walk reads a data import exactly as the loader does
/// (#3573). A `raw` import's file is its text instead, one string ([`data_import_is_raw`]).
fn read_data_file(path: &Path, raw: bool) -> Result<OwnedValue, DataFileFailure> {
    let unreadable = |detail: String| DataFileFailure {
        path: canonical_or_self(path),
        detail,
    };
    let bytes = std::fs::read(path)
        .map_err(|e| unreadable(library_read_detail(&canonical_or_self(path), &e)))?;
    if raw {
        // `jv_load_file(path, 1)`, as for `--rawfile` (#7645).
        return Ok(OwnedValue::String(jq_raw_file_text(bytes).into()));
    }
    // jq's parser reads the bytes (`jv_load_file`, as for `--slurpfile`), and a string's that are
    // not UTF-8 are U+FFFD by the rule the main input's are (#7604).
    let values = parse_json_file(&bytes).map_err(|e| unreadable(format!("{e:#}")))?;
    Ok(OwnedValue::array_from(values))
}

/// What `modulemeta` answers for a module name (#5321), resolved against the library
/// directories the way `import` resolves its module -- but without the current directory
/// [`ModuleLoader::new`] puts first, which jq's `modulemeta` does not search (a `cw.jq` in
/// the working directory is `module not found: cw`, captured live against jq 1.7.1).
///
/// The answer is the module header's metadata in source order, then `deps` (one object per
/// `import`/`include` in source order: the directive's own metadata, then `as` for an
/// import, `is_data` and `relpath`) and `defs` (`name/arity` of each top-level `def`). A
/// module that fails to load is not an error of the filter: jq prints the diagnostic and
/// answers `null`, with exit 0, so it comes back as stderr text.
fn module_meta_outcome(
    lib_dirs: &[PathBuf],
    note: Option<&str>,
    name: &str,
) -> jq::cli_context::ModuleMetaOutcome {
    use jq::cli_context::ModuleMetaOutcome::{Error, LoadFailure, Meta};

    if let Some(message) = invalid_module_path(name) {
        return Error(message);
    }
    let Some(file) = resolve_module_in(lib_dirs, name) else {
        return Error(module_not_found(name, note));
    };
    let canonical = canonical_or_self(&file);
    // Lossily, as `import` reads a module (#5351, #7429): jq parses the raw bytes. A module that
    // was found but will not read (a directory, a file the user cannot open) is `null`, with
    // nothing on stderr: jq's `load_module_meta` drops the failed `jv_load_file` without a word,
    // where `import` reports it (#7663, captured from jq 1.7.1 and 1.8.2).
    let Ok(contents) = read_library(&file) else {
        return Meta(OwnedValue::Null);
    };
    let program = match jq::parse_program(&contents) {
        Ok(program) => program,
        Err(e) => {
            let (line_no, line_text, column) = syntax_error_site(&contents, e.position);
            return LoadFailure(position_error_text(
                format_args!("{}", e.message),
                &canonical.display().to_string(),
                line_no,
                &line_text,
                column,
            ));
        }
    };

    let mut defs = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut tail = &program.expr;
    while let Expr::FuncDef {
        name, params, then, ..
    } = tail
    {
        // jq lists the block's bindings, one per name and arity, at the position of the
        // first `def` of it: `def f: 1; def g: 1; def f: 3;` is `["f/0","g/0"]` (#7432).
        let entry = format!("{name}/{}", params.len());
        if seen.insert(entry.clone()) {
            defs.push(OwnedValue::string(entry));
        }
        tail = then;
    }
    if !matches!(tail, Expr::Identity) {
        return LoadFailure(
            "jq: error: jq: error: library should only have function definitions, not a main expression\n<unknown location>\n"
                .to_string(),
        );
    }

    let mut directives = Vec::new();
    for import in &program.imports {
        let mut entry = meta_object_pairs(import.metadata.as_deref());
        set_pair(&mut entry, "as", OwnedValue::string(import.alias.clone()));
        set_pair(&mut entry, "is_data", OwnedValue::Bool(import.data));
        set_pair(
            &mut entry,
            "relpath",
            OwnedValue::string(import.path.clone()),
        );
        directives.push((import.decl_index, entry));
    }
    for include in &program.includes {
        let mut entry = meta_object_pairs(include.metadata.as_deref());
        set_pair(&mut entry, "is_data", OwnedValue::Bool(false));
        set_pair(
            &mut entry,
            "relpath",
            OwnedValue::string(include.path.clone()),
        );
        directives.push((include.decl_index, entry));
    }
    crate::util::sort::sort_slice_by_key(&mut directives, |(index, _)| *index);

    let mut meta = meta_object_pairs(program.module.as_ref().map(|m| m.metadata.as_slice()));
    set_pair(
        &mut meta,
        "deps",
        OwnedValue::Array(
            directives
                .into_iter()
                .map(|(_, entry)| OwnedValue::object_from(entry))
                .collect(),
        ),
    );
    set_pair(&mut meta, "defs", OwnedValue::array_from(defs));
    Meta(OwnedValue::object_from(meta))
}

/// A metadata object as `(key, value)` pairs in source order.
fn meta_object_pairs(object: Option<&[(String, jq::MetaValue)]>) -> Vec<(String, OwnedValue)> {
    object
        .unwrap_or_default()
        .iter()
        .map(|(key, value)| (key.clone(), meta_value_to_owned(value)))
        .collect()
}

fn meta_value_to_owned(value: &jq::MetaValue) -> OwnedValue {
    match value {
        jq::MetaValue::Null => OwnedValue::Null,
        jq::MetaValue::Bool(b) => OwnedValue::Bool(*b),
        jq::MetaValue::String(s) => OwnedValue::string(s.clone()),
        jq::MetaValue::Number(literal) => OwnedValue::from(literal.clone()),
        jq::MetaValue::Array(items) => {
            OwnedValue::Array(items.iter().map(meta_value_to_owned).collect())
        }
        jq::MetaValue::Object(pairs) => OwnedValue::object_from(meta_object_pairs(Some(pairs))),
    }
}

/// Set `key` the way jq's object update does: replace the value in place if the key is
/// there already, else append it.
fn set_pair(pairs: &mut Vec<(String, OwnedValue)>, key: &str, value: OwnedValue) {
    match pairs.iter_mut().find(|(seen, _)| seen == key) {
        Some(pair) => pair.1 = value,
        None => pairs.push((key.to_string(), value)),
    }
}

/// Fold a list of `(name, value)` bindings so a repeated name keeps only its
/// *last* occurrence, in source order (#2956) -- the same rule a repeated
/// `--arg`/`--argjson` name already follows in [`build_context`], and
/// confirmed live for data imports too: `import "a" as $d; import "b" as
/// $d; $d` binds `$d` to `b`'s contents, not `a`'s.
///
/// Exists because [`jq::substitute_vars`] cannot apply this rule itself: one
/// call for one name replaces every unshadowed `Expr::Var` of that name with
/// a literal, so a *second* call for the same name has nothing left to find
/// -- calling it once per binding in source order would let the first
/// (wrong) value win instead of the last, not the reverse.
///
/// Also where jq's second spelling is bound (#5295): a data import `import "d" as $a;` is
/// `$a` and `$a::a`, in the main program and inside a module alike, and both callers fold
/// their bindings through here.
fn dedup_bindings_last_wins(bindings: Vec<(String, OwnedValue)>) -> Vec<(String, OwnedValue)> {
    let mut map = BTreeMap::new();
    for (name, value) in bindings {
        map.insert(format!("{name}::{name}"), value.clone());
        map.insert(name, value);
    }
    map.into_iter().collect()
}

/// Adapt an owned `(name, value)` list into the `(&str, &OwnedValue)` pairs
/// [`jq::substitute_vars`] takes -- the library crate's own `as_var_refs`
/// (`src/jq/eval.rs`) does the identical one-line projection, but is
/// `pub(crate)` to that crate and so unreachable from this binary crate;
/// this is the local twin [`ModuleLoader::load_and_bind_module`] and
/// [`ModuleLoader::process_program`] both call rather than each writing the
/// same closure inline.
fn as_var_refs(bindings: &[(String, OwnedValue)]) -> impl Iterator<Item = (&str, &OwnedValue)> {
    bindings.iter().map(|(n, v)| (n.as_str(), v))
}

/// Extract a module's function definitions and stamp every `$__loc__` in
/// each def's body with that module's own canonical (symlink-resolved)
/// path (#2774) -- confirmed live against jq 1.7.1, and the same shape a
/// `resolved_path` reaches this function through either way: an
/// `include`d/`import`ed module (via [`resolve_module_in`]) or `~/.jq`
/// (found directly, never searched for).
///
/// A free function rather than a `ModuleLoader` method for the same reason
/// [`resolve_module_in`] is: it reads nothing off the loader, and its caller
/// re-enters `&mut self` around it.
///
/// `canonicalize` can fail (a module deleted between resolving and reading
/// it, a race no real program depends on); fall back to `resolved_path`
/// as-is rather than failing a load that already succeeded.
fn extract_and_stamp_func_defs(expr: &Expr, resolved_path: PathBuf) -> FuncDefList {
    let canonical_path = std::fs::canonicalize(&resolved_path).unwrap_or(resolved_path);
    let loc_file: std::rc::Rc<str> = canonical_path.to_string_lossy().into();
    extract_func_defs(expr)
        .into_iter()
        .map(|(name, params, body)| (name, params, stamp_loc_file(&body, &loc_file)))
        .collect()
}

/// Wrap `expr` in one `Expr::FuncDef` per entry of `defs`, so that `defs`'
/// **last** entry ends up innermost -- the one jq's innermost-first scoping
/// resolves a name to -- and its first entry outermost.
///
/// One definition of that ordering rule (#2865). It used to be written out
/// three times in [`ModuleLoader::process_program`] (includes, `~/.jq`,
/// imports) and this fix adds a fourth site inside the module loader itself;
/// four copies of "which end wins" is exactly the duplicated-predicate trap
/// `CLAUDE.md` calls out, and the copies are individually correct only by
/// inspection.
fn wrap_defs(mut expr: Expr, defs: FuncDefList) -> Expr {
    for (name, params, body) in defs.into_iter().rev() {
        expr = Expr::FuncDef {
            name,
            params,
            body: Box::new(body),
            then: Box::new(expr),
            bound: FuncDefBound::default(),
        };
    }
    expr
}

/// [`wrap_defs`], with the run bracketed by a begin/end marker pair so the
/// wrapped bodies cannot see anything the chain wraps *around* them (#2951).
///
/// This is the whole loader side of the module-scope boundary. See
/// [`jq::ModuleRun`] for why the boundary is encoded as two extra defs whose
/// names begin with a NUL byte, and [`jq::ModuleRun::parse`]'s callers in
/// `resolve.rs` for the one rule that reads them. A module linked once as
/// another module's dependency is the same shape with a hidden alias
/// (#2955); see [`ModuleLoader::process_program`].
///
/// An empty run is not bracketed: a boundary with nothing inside it can only
/// hide names from the code below, never reveal any, and `~/.jq` is usually
/// absent entirely.
fn wrap_run(expr: Expr, defs: FuncDefList, id: u32, alias: Option<&str>) -> Expr {
    if defs.is_empty() {
        return expr;
    }
    let marker = |name: String| (name, Vec::new(), Expr::Identity);
    let mut bracketed: FuncDefList = Vec::with_capacity(defs.len() + 2);
    bracketed.push(marker(jq::ModuleRun::begin_marker(id, alias)));
    bracketed.extend(defs);
    bracketed.push(marker(jq::ModuleRun::end_marker(id)));
    wrap_defs(expr, bracketed)
}

/// Every function name called anywhere inside `expr`, including inside nested
/// def bodies (#2865).
///
/// **Names only, deliberately not (name, arity).** A module's own source is
/// parsed by plain `jq::parse_program` with no shadow-candidate seeding, so a
/// call site inside it can still be carrying #2036's un-resolved
/// `shadow_fallback`, and such a node holds an empty `args` by construction --
/// its arity reads 0 whatever it really is. Keying on the name alone
/// over-keeps a little (a stub for `g/1` is emitted when only `g/0` is
/// called) where keying on arity could silently *drop* a dependency a call
/// genuinely needs, turning a program that compiles into a compile error.
/// The clash test in [`dep_stubs_for`] still keys on (name, arity), where it
/// has to: there the exact pair is the semantics.
///
/// `any_subexpr` with a predicate that never answers `true` is a full
/// traversal -- the "must not rely on visiting every node" caveat in its doc
/// comment is about short-circuiting, which cannot happen here.
fn called_func_names(expr: &Expr) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    succinctly::jq::walk::any_subexpr(expr, &mut |node| {
        match node {
            Expr::FuncCall {
                name,
                builtin_fallback,
                ..
            } => {
                names.insert(name.clone());
                // `any_subexpr`'s own `FuncCall` arm does not descend into
                // `builtin_fallback`, which is sound only *after*
                // `resolve::check` has run -- and a module's source has just
                // been parsed here, so it has not. A module that defines a
                // builtin's name turns every call to that builtin into a
                // shadowable-call node whose real sub-expressions live in the
                // fallback with `args` left empty, so skipping it hides them:
                // `def limit: "s"; def h: [limit(1; g)];` would not see `g` at
                // all and would drop the dependency that defines it, turning a
                // program jq compiles into a compile error.
                if let Some(fallback) = builtin_fallback {
                    names.extend(called_func_names(fallback));
                }
            }
            Expr::NamespacedCall {
                namespace, name, ..
            } => {
                names.insert(format!("{namespace}::{name}"));
            }
            // A destructuring pattern's computed key (`. as {(kf): $v} | $v`,
            // #2734) no longer needs a separate walk here -- `any_subexpr`
            // descends `patterns` itself (#3017), so a call reached only
            // from such a key is already visited by this same traversal.
            _ => {}
        }
        false
    });
    names
}

/// The forwarding stubs one of a module's own defs is wrapped in for one of
/// its dependency groups, in [`wrap_defs`] order (#2955): one per dependency
/// (name, arity) the body calls directly, each a def of that name and arity
/// whose body calls the dependency where it was linked, by its
/// [`jq::ModuleRun::link_name`], forwarding every parameter as written.
///
/// `group` is one origin module's signatures, linked as run `run` (with
/// `alias` when it is an `import`, so its stubs are `alias::name`, exactly
/// as the run's own defs would be named at the top level). `called` is every
/// name the def's own body calls, as written. Returns the stubs alongside
/// each one's own link-name target, in the same order (#3154) -- the
/// caller folds the latter into its own reachability bookkeeping without
/// needing to re-derive it from the stub bodies it just built.
///
/// ### Why stubs, not copies
///
/// Before #2955 the dependency *bodies* were copied into every def that
/// reached them, each copy carrying its own module's dependencies in turn, so
/// a chain of modules compounded as the fan-out to the power of the depth.
/// A stub is a fixed size, and the body it forwards to exists once. Nothing in
/// a stub is lexable: no free name a consumer could capture (#2962's whole
/// family), no `$variable`, no `$__loc__`, so it needs no run of its own.
///
/// ### Direct calls only
///
/// A dependency's own free names -- its module's siblings, and the modules
/// *it* includes -- are its own run's business: they resolve there, under the
/// run's alias retry and its stubs, so the transitive closure the copying
/// loader had to compute is gone. What remains is jq's `block_bind_referenced`
/// rule at the call site: a def's body is wrapped only in what it names, and
/// dropping an unreferenced dependency is unobservable, since nothing resolves
/// to it and jq agrees an unreferenced dependency whose own body calls an
/// undefined function is an error in neither tool.
///
/// **Names only, not (name, arity)**: `called` comes from
/// [`called_func_names`], so a called name gets a stub at every arity the
/// group defines it at. The resolver picks the right one; an unused stub
/// costs one node and can capture nothing.
///
/// ### Dependencies only -- a module's own siblings are deliberately absent
///
/// A module's defs are emitted as siblings in the chain they are exported
/// into, exactly as a filter's own defs are, so they already see each other
/// there with jq's lexical rule. Nesting a copy of one inside another's body
/// instead puts it under scopes it was never written in, and anything free
/// in it is then captured by them -- not just module-level names, but
/// **builtins**:
///
/// ```text
/// def a: length;                 jq: [1,2] | h(9) is 2
/// def h(length): a;              nested: 9, the parameter captured a's call
///
/// def a: b;                      jq: b/0 is not defined (exit 3)
/// def h(b): a;                   nested: 99, the error silently swallowed
/// ```
///
/// ### Two names never get a stub
///
/// The stubs are wrapped *inside* the def, so a stub would shadow two of the
/// def's own bindings for the body:
///
/// - **The def's own (name, arity).** jq binds a def's own recursive call to
///   itself: with `inner`'s `g/0` in scope, `def g: if . == 0 then "base"
///   else (. - 1 | g) end;` answers `"base"`.
/// - **A parameter's name, at arity 0.** A parameter binds the bare call-site
///   namespace (`Param::Dollar`'s `$g` binds `g` too) and wins: `def f(g): g;
///   def q: f(7);` answers `7` in jq even with a dependency `g` in scope.
///
/// The body's own calls to such a name are therefore never the dependency's.
/// Another dependency's calls to it are answered inside that dependency's
/// own run, where the clash does not exist -- with `inner.jq` = `def c: 7;
/// def g: c;` and `mid.jq` = `include "inner"; def c: if . == 0 then g else
/// (. - 1 | c) end;`, `0 | c` is `7`, and `g`'s `c` is `inner`'s because `g`
/// was linked next to it. The copying loader had to *rename* such a
/// dependency to get that row right (#2962); linking makes the rename moot.
fn dep_stubs_for(
    group: &[(String, Vec<Param>)],
    run: u32,
    alias: Option<&str>,
    name: &str,
    params: &[Param],
    called: &BTreeSet<String>,
) -> (FuncDefList, Vec<String>) {
    let param_names: BTreeSet<&str> = params.iter().map(Param::name).collect();
    let arity = params.len();
    let mut seen: BTreeSet<(String, usize)> = BTreeSet::new();
    let mut stubs: FuncDefList = Vec::new();
    // Every stub's own link-name target, in the same order -- the caller
    // (`load_and_bind_module`) folds these into its own `reachable` set
    // instead of re-deriving them by pattern-matching each stub's body back
    // apart (#3154 review): this loop already builds the exact value
    // `forwarding_stub` embeds, so returning it here is the source, not a
    // second, independently-maintained encoding of the same fact.
    let mut link_names = Vec::new();
    for (dep_name, dep_params) in group {
        let stub_name = match alias {
            Some(alias) => format!("{alias}::{dep_name}"),
            None => dep_name.clone(),
        };
        // A qualified `alias::name` call can never collide with the
        // consuming def's own bare (name, arity) or a bare parameter name --
        // only an `include`d (unaliased) dependency's bare spelling can.
        let clashes = alias.is_none()
            && ((dep_name == name && dep_params.len() == arity)
                || (dep_params.is_empty() && param_names.contains(dep_name.as_str())));
        if clashes || !called.contains(&stub_name) {
            continue;
        }
        // Two same-(name, arity) entries in one module are one export -- the
        // later one, innermost in its own run -- so one stub serves both.
        if !seen.insert((stub_name.clone(), dep_params.len())) {
            continue;
        }
        let link_name = jq::ModuleRun::link_name(run, dep_name);
        stubs.push(forwarding_stub(stub_name, dep_params, link_name.clone()));
        link_names.push(link_name);
    }
    (stubs, link_names)
}

/// `def <name>(p1; ...; pn): <target>(p1; ...; pn);` -- a def that forwards
/// every argument to `target` as a closure (#2955).
///
/// The parameters are the dependency's own names, spelt bare even where the
/// dependency spells them `$p`: a bare parameter forwards the caller's
/// argument expression unevaluated, and the dependency does its own `$p`
/// binding on arrival, exactly as it would for a direct call. A parameter
/// named like the target cannot clash with it -- the
/// target is a NUL-prefixed link name -- and one named like the stub itself
/// binds only at arity 0, while the forwarded call is at the stub's arity.
fn forwarding_stub(name: String, params: &[Param], target: String) -> (String, Vec<Param>, Expr) {
    let forwarded: Vec<Param> = params
        .iter()
        .map(|p| Param::Bare(p.name().to_string()))
        .collect();
    let args = forwarded
        .iter()
        .map(|p| Expr::FuncCall {
            name: p.name().to_string(),
            args: Vec::new(),
            builtin_fallback: None,
        })
        .collect();
    let body = Expr::FuncCall {
        name: target,
        args,
        builtin_fallback: None,
    };
    (name, forwarded, body)
}

/// `path` resolved through the filesystem, falling back to `path` itself.
///
/// `canonicalize` can fail (a module deleted between resolving and reading it,
/// a race no real program depends on); a non-canonical key only weakens the
/// cycle guard's aliasing coverage, it never turns a legal program into an
/// error, so falling back is strictly better than failing a load that already
/// succeeded.
fn canonical_or_self(path: &std::path::Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// One `include`/`import` directive, flattened out of a [`Program`] so the two
/// kinds can be walked in one order (#3573).
struct Directive<'a> {
    decl_index: usize,
    /// The module path, exactly as written.
    path: &'a str,
    /// A data import (`import "f" as $d;`), read from `{path}.json` rather
    /// than loaded as a module.
    data: bool,
    /// The directories its `search` metadata names in place of the default list (#5338).
    search: Option<Vec<PathBuf>>,
    /// The note a `module not found` for `search` carries (#7608).
    search_note: Option<String>,
    /// A data import whose metadata says `raw: true`, read as text (#7645).
    raw: bool,
}

/// `program`'s directives in jq's walk order: last-declared first. `origin` is the directory
/// of the file that holds them (the working directory for the main program), which a relative
/// `search` entry is relative to.
fn directives_of<'p>(program: &'p Program, origin: &Path, jq_origin: &Path) -> Vec<Directive<'p>> {
    let mut directives: Vec<Directive<'_>> = program
        .includes
        .iter()
        .map(|include| Directive {
            decl_index: include.decl_index,
            path: &include.path,
            data: false,
            search: directive_search(include.metadata.as_ref(), origin, jq_origin),
            search_note: directive_search_note(include.metadata.as_ref()),
            raw: false,
        })
        .chain(program.imports.iter().map(|import| Directive {
            decl_index: import.decl_index,
            path: &import.path,
            data: import.data,
            search: directive_search(import.metadata.as_ref(), origin, jq_origin),
            search_note: directive_search_note(import.metadata.as_ref()),
            raw: import.data && data_import_is_raw(import.metadata.as_ref()),
        }))
        .collect();
    crate::util::sort::sort_slice_by_key(&mut directives, |directive| {
        core::cmp::Reverse(directive.decl_index)
    });
    directives
}

/// jq's walk over a program's directives, collecting every failure it reaches
/// (#3573). [`ModuleLoader::failure_report`] documents the rules this follows.
struct FailureWalk<'a> {
    search_path: &'a [PathBuf],
    /// The note a `module not found` on `search_path` carries (#7608).
    default_note: Option<&'a str>,
    /// jq's own directory, which a `search` entry's `$ORIGIN/` stands for (#5338).
    jq_origin: &'a Path,
    /// The modules already reached, by canonical file, whether or not they
    /// parsed: jq loads a module once, so a second path to it reports and
    /// counts nothing. Recorded when a module is finished, not when it starts,
    /// so a module still being walked is a cycle, not a repeat. A module that
    /// could not be read is never recorded, as jq never caches one (#7709).
    visited: BTreeSet<PathBuf>,
    /// The modules whose own directives are being walked, by canonical file.
    chain: Vec<PathBuf>,
    entries: Vec<ReportEntry>,
}

impl FailureWalk<'_> {
    /// jq's `process_dependencies` for one level: the failures reported and
    /// the count this level returns, `directives` already in walk order.
    ///
    /// `dot_jq` is the `~/.jq` file at the top level: jq declares it ahead of every
    /// directive in the program, so it is reached after all of them and only if none
    /// of them stopped the level (#5339).
    fn directives(&mut self, directives: &[Directive<'_>], dot_jq: Option<&Path>) -> usize {
        let mut errors = 0;
        for directive in directives {
            let search = directive.search.as_deref().unwrap_or(self.search_path);
            let resolved = if directive.data {
                resolve_data_file_in(search, directive.path)
            } else {
                resolve_module_in(search, directive.path)
            };
            let Some(resolved) = resolved else {
                // A missing module stops this level and returns `1` for it,
                // whatever the level had counted.
                let note = match &directive.search {
                    Some(_) => directive.search_note.clone(),
                    None => self.default_note.map(str::to_string),
                };
                self.entries.push(ReportEntry::NotFound {
                    module_path: directive.path.to_string(),
                    note,
                });
                return 1;
            };
            if directive.data {
                // Counted, and never deduplicated: the same file imported
                // twice is reported twice.
                if let Err(failure) = read_data_file(&resolved, directive.raw) {
                    self.entries.push(ReportEntry::Data(failure));
                    errors += 1;
                }
                continue;
            }
            // A module still being walked is a cycle: reported, and this level stops
            // and returns `1` for it, as for a missing module (jq 1.8.2, #7530).
            if self.is_cycle(&resolved) {
                return 1;
            }
            errors += self.module(&resolved);
        }
        if let Some(file) = dot_jq {
            if self.is_cycle(file) {
                return 1;
            }
            errors += self.module(file);
        }
        errors
    }

    /// Whether `file` is a module whose own directives are being walked; if so, reports
    /// `circular import of` it, as jq 1.8.2's `process_dependencies` does when it finds the
    /// resolved path loading (#7530).
    fn is_cycle(&mut self, file: &Path) -> bool {
        let canonical = canonical_or_self(file);
        if self.chain.contains(&canonical) {
            self.entries.push(ReportEntry::Cycle { path: canonical });
            return true;
        }
        false
    }

    /// jq's `load_library` for one module: what it adds to its includer's
    /// count.
    fn module(&mut self, file: &Path) -> usize {
        let canonical = canonical_or_self(file);
        if self.visited.contains(&canonical) {
            return 0;
        }
        match read_library(file) {
            // An unreadable module is counted like a data file that did not
            // load, and the walk goes on (see [`ReportEntry::Data`]). It is not
            // recorded as reached: jq's `load_library` (1.7.1 and 1.8.2) returns
            // before it enters a file it could not open in its table, so every
            // directive that reaches it reports it again (#7709).
            Err(e) => {
                self.entries.push(ReportEntry::Data(DataFileFailure {
                    detail: library_read_detail(&canonical, &e),
                    path: canonical,
                }));
                1
            }
            Ok(contents) => {
                let errors = self.parsed_module(file, &canonical, contents);
                self.visited.insert(canonical);
                errors
            }
        }
    }

    /// [`Self::module`] for a module whose text was read.
    fn parsed_module(&mut self, file: &Path, canonical: &Path, contents: String) -> usize {
        match jq::parse_program(&contents) {
            // A module that does not parse counts once, and its own directives
            // are never reached.
            Err(error) => {
                self.entries.push(ReportEntry::Syntax {
                    path: canonical.to_path_buf(),
                    contents,
                    error,
                });
                1
            }
            // A main expression counts once and, as for a syntax error, its own directives
            // are never reached (#5351).
            Ok(program) if program.has_main_expr => {
                self.entries.push(ReportEntry::MainExpression);
                1
            }
            Ok(program) => {
                self.chain.push(canonical.to_path_buf());
                let origin = file
                    .parent()
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let errors =
                    self.directives(&directives_of(&program, origin, self.jq_origin), None);
                self.chain.pop();
                errors
            }
        }
    }
}

impl ModuleLoader {
    /// Create a new module loader with the given search paths and origins,
    /// computing `library_dirs` once.
    pub fn new_with_origins(
        library_paths: &[PathBuf],
        prog_origin: Option<&str>,
        jq_origin: Option<&str>,
    ) -> Self {
        let mut auto_loaded_defs = Vec::new();
        let mut dot_jq = None;
        let mut dot_jq_path = None;
        let mut dot_jq_failure = None;

        // `JQ_LIBRARY_PATH` is not read by jq (1.7.1 and 1.8.2 both ignore it); it is a succinctly
        // extension that comes after the `-L` directories.
        let mut env_dirs = Vec::new();
        if let Ok(jq_lib_path) = std::env::var("JQ_LIBRARY_PATH") {
            for path_str in jq_lib_path.split(':') {
                let path = PathBuf::from(path_str);
                if path.is_dir() {
                    env_dirs.push(path);
                }
            }
        }

        // Handle ~/.jq - can be either a file or directory
        let mut run_origins: BTreeMap<u32, String> = BTreeMap::new();
        if let Some(home) = std::env::var_os("HOME") {
            let jq_path = PathBuf::from(home).join(".jq");
            if jq_path.is_file() {
                // Auto-load ~/.jq file - functions defined here are always available
                //
                // One that does not parse is a compile error for every program (#5351), which
                // this constructor cannot return: the failure waits for `bind_dot_jq`.
                //
                // One that does not read is left out, as an absent one is (#7665): jq imports
                // `~/.jq` as an `optional` library, and its `load_library` reports a file
                // `jv_load_file` cannot read only for an import that is not optional
                // (captured from jq 1.7.1 and 1.8.2).
                let canonical = canonical_or_self(&jq_path);
                match read_library(&jq_path) {
                    Err(_) => {}
                    Ok(contents) => match jq::parse_program(&contents) {
                        Err(error) => {
                            dot_jq_path = Some(jq_path.clone());
                            dot_jq_failure = Some(ReportEntry::Syntax {
                                path: canonical,
                                contents,
                                error,
                            });
                        }
                        Ok(program) if program.has_main_expr => {
                            dot_jq_path = Some(jq_path.clone());
                            dot_jq_failure = Some(ReportEntry::MainExpression);
                        }
                        Ok(program) => {
                            // #2774: same stamping as an `include`d module's
                            // defs, using `~/.jq`'s own canonical path.
                            // Run id 0 is reserved for `~/.jq` (#2951): it is
                            // wrapped as its own run like any module, so its
                            // bodies cannot see an `include`d or `import`ed name
                            // either -- real jq keeps both out.
                            run_origins
                                .insert(AUTO_LOAD_RUN_ID, canonical.to_string_lossy().into_owned());
                            if program.includes.is_empty() && program.imports.is_empty() {
                                auto_loaded_defs =
                                    extract_and_stamp_func_defs(&program.expr, jq_path);
                            } else {
                                // Its directives resolve against the search path, which is
                                // not complete until the end of this function, and a failure
                                // is a compile error this constructor cannot return (#5339).
                                dot_jq_path = Some(jq_path.clone());
                                dot_jq = Some(DotJq {
                                    program,
                                    contents,
                                    path: jq_path,
                                });
                            }
                        }
                    },
                }
            }
            // A `~/.jq` directory is one of jq's default search directories, which
            // [`library_dirs`] adds when no `-L` was given (#7428).
        }

        let prog_origin = prog_origin.map_or_else(|| PathBuf::from("."), PathBuf::from);
        let jq_origin = jq_origin.map_or_else(|| PathBuf::from("."), PathBuf::from);

        // #5327: jq 1.7.1 prepends the current directory to the list of every
        // `import`/`include` that carries no `search` metadata, ahead of the
        // `-L` directories -- for the main program and for a module's own nested
        // imports alike (a nested import is *not* resolved against the
        // importing module's directory: with `k.jq` in both the current
        // directory and next to the module, the current directory's wins).
        // `get_search_list` reports the `-L` list alone, so this does
        // not belong in the CLI facts it reads.
        let lib_dirs = library_dirs(library_paths, &env_dirs, &prog_origin, &jq_origin);
        let mut search_path = vec![PathBuf::from(".")];
        search_path.extend(lib_dirs.iter().cloned());

        Self {
            search_path,
            lib_dirs,
            default_note: library_note(library_paths),
            prog_origin,
            jq_origin,
            loaded_modules: BTreeMap::new(),
            reachable_calls: BTreeMap::new(),
            auto_loaded_defs,
            dot_jq,
            dot_jq_path,
            dot_jq_failure,
            loading: Vec::new(),
            run_ids: BTreeMap::new(),
            run_origins,
            next_run_id: AUTO_LOAD_RUN_ID + 1,
            deps_of: BTreeMap::new(),
            top_ids: Vec::new(),
        }
    }

    /// Create a new module loader with the given search paths.
    #[cfg(test)]
    pub fn new(library_paths: &[PathBuf]) -> Self {
        Self::new_with_origins(library_paths, None, None)
    }

    /// `path` as a [`Target`] for a directive of the main program, or of the module whose
    /// file is `module_file` (#5338).
    fn target_in<'a>(
        &self,
        path: &'a str,
        metadata: Option<&MetaObject>,
        module_file: Option<&Path>,
    ) -> Target<'a> {
        let origin = match module_file {
            Some(file) => file
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
            None => self.prog_origin.clone(),
        };
        Target {
            path,
            search: directive_search(metadata, &origin, &self.jq_origin),
            search_note: directive_search_note(metadata),
        }
    }

    /// The library directories alone (`-L`, `JQ_LIBRARY_PATH`, `~/.jq`): the search path
    /// without the current directory [`Self::new`] puts first (#5327). `modulemeta` searches
    /// these and not the current directory (#5321).
    fn lib_dirs(&self) -> &[PathBuf] {
        &self.lib_dirs
    }

    /// The run id for `module_path`, interned by canonical file so the same
    /// module included and imported shares one id (#2951).
    ///
    /// Falls back to the path as written when the module cannot be resolved:
    /// the caller is about to fail the load anyway, and a run id is only ever
    /// a diagnostic key, never a correctness one -- `scan_scope` pairs a
    /// begin with an end by nesting, not by id.
    fn run_id_for(&mut self, target: &Target<'_>) -> u32 {
        let key = self.run_key(target);
        if let Some(&id) = self.run_ids.get(&key) {
            return id;
        }
        let id = self.next_run_id;
        self.next_run_id += 1;
        self.run_ids.insert(key.clone(), id);
        self.run_origins.insert(id, key);
        id
    }

    /// The key [`Self::run_id_for`] interns `module_path` under: its
    /// canonical file, or the path as written when it cannot be resolved.
    fn run_key(&self, target: &Target<'_>) -> String {
        resolve_module_in(self.search_for(target), target.path).map_or_else(
            || target.path.to_string(),
            |p| canonical_or_self(&p).to_string_lossy().into_owned(),
        )
    }

    /// The directories `target` is looked for in: its own `search` list, else the default.
    fn search_for<'t>(&'t self, target: &'t Target<'_>) -> &'t [PathBuf] {
        target.search.as_deref().unwrap_or(&self.search_path)
    }

    /// The note a `module not found` for `target` carries: its own `search` list's, else the
    /// default list's (#7608).
    fn note_for(&self, target: &Target<'_>) -> Option<String> {
        match &target.search {
            Some(_) => target.search_note.clone(),
            None => self.default_note.clone(),
        }
    }

    /// The canonical file a run id names, for compile-error attribution.
    #[must_use]
    pub fn run_origin(&self, id: u32) -> Option<&str> {
        self.run_origins.get(&id).map(String::as_str)
    }

    /// Load a module if it is not already cached, and borrow its function
    /// definitions (name, params, body) in place.
    ///
    /// Borrowing, so a caller that only needs to *read* the defs --
    /// [`Self::unqualified_def_names`], which wants their names -- does not
    /// pay for a deep clone of every def body it is about to drop (#2395).
    /// [`Self::process_program`] clones only the bodies it wraps.
    ///
    /// The defs handed back are the module's **own** defs only, each with
    /// forwarding stubs for its module's dependencies already wrapped around
    /// its body (#2865, #2955) -- so a transitively included name is visible
    /// to the module that included it and to nobody else. See
    /// [`Self::load_and_bind_module`] for why that shape, rather than
    /// splicing the dependencies into the exported chain, is what real jq
    /// does.
    fn ensure_module_loaded(
        &mut self,
        target: &Target<'_>,
    ) -> Result<&FuncDefList, ModuleLoadError> {
        // Keyed by the canonical file (#2955), not `module_path` as written:
        // two spellings of the same module (`"dep"`, `"./dep"`) must share one
        // cache entry, or each distinct spelling pays its own full
        // parse-and-bind pass. `run_key` is the same canonicalize-or-fall-back
        // helper `run_id_for` interns run ids by, so this map and `run_ids`
        // agree on what "the same module" means.
        let key = self.run_key(target);

        // `contains_key` -> load -> `insert` -> re-`get`, rather than the
        // `entry` spelling this used to have (#2865). `entry` holds a mutable
        // borrow of `loaded_modules` across the whole load, which the loader
        // now has to be able to re-enter to pull in the module's own
        // dependencies -- so the `expect` on the re-lookup that the old doc
        // comment here was written to avoid comes back, as the cost of
        // recursion being possible at all. It is genuinely unreachable: the
        // insert immediately above it is unconditional on this path.
        if !self.loaded_modules.contains_key(&key) {
            let (defs, reachable) = self.load_and_bind_module(target)?;
            self.loaded_modules.insert(key.clone(), defs);
            self.reachable_calls.insert(key.clone(), reachable);
        }

        Ok(self
            .loaded_modules
            .get(&key)
            .expect("just inserted above, or already present"))
    }

    /// Read, parse and bind one module: its own defs, each wrapped in
    /// forwarding stubs for whatever its own `include`/`import` directives
    /// bring into scope (#2865, #2955).
    ///
    /// ### Why wrap each *body* rather than splice into the exported chain
    ///
    /// The issue's own suggested fix ("apply `process_program` recursively")
    /// gets three of jq's rows wrong at once. Wrapping the bodies buys all of
    /// them from one mechanism, with no special-casing (every row captured
    /// live against jq 1.7.1, fixtures `inner.jq` = `def g: 42;`):
    ///
    /// - `include "outer"; h` where `outer.jq` is `include "inner"; def h: g;`
    ///   answers `42` -- the dependency is visible inside the module.
    /// - `include "outer"; g` is a **compile error**: the dependency is *not*
    ///   re-exported to the includer, which splicing into the chain would do.
    /// - where the module is `include "inner"; def g: 7; def h: g;`, `h`
    ///   answers **`42`, not `7`** -- the dependency is innermost, so it beats
    ///   the module's own same-name sibling. (At the top level the same
    ///   collision goes the *other* way, since a filter's own defs bind at
    ///   parse time; that row already passes and is unchanged.)
    /// - ...while that module's own `g` is still what it exports: `7`.
    ///
    /// ### What each body is wrapped in
    ///
    /// [`dep_stubs_for`] decides that per def and per origin group: one
    /// forwarding stub per dependency (name, arity) the body calls directly,
    /// except the def's own name and its parameters (#2962). The dependency
    /// bodies themselves are not here at all: each dependency module is
    /// linked once, as a run of its own, by [`Self::process_program`], and
    /// the stubs call into it by an unlexable name. That is what keeps a
    /// chain of modules linear in size (#2955), and it is also what binds a
    /// dependency's own free names where jq binds them -- inside its own
    /// module -- rather than inside whichever def happened to copy it. The
    /// module's *own* defs are deliberately not wrapped in either -- they
    /// are emitted as siblings in the chain they are exported into, where
    /// jq's lexical rule already relates them. That function's doc comment
    /// carries the oracle row behind each rule.
    ///
    /// ### Search-path resolution
    ///
    /// A nested `include` resolves against the global search path only, never
    /// the including module's own directory -- `sub/usedeep.jq` saying
    /// `include "deep"` reports `module not found: deep` even with `deep.jq`
    /// sitting next to it (unless `deep.jq` is in the *current* directory,
    /// which is the first entry of that path, #5327). So reusing the search
    /// path verbatim is both the simple implementation and the faithful one.
    fn load_and_bind_module(
        &mut self,
        target: &Target<'_>,
    ) -> Result<(FuncDefList, Vec<BTreeSet<String>>), ModuleLoadError> {
        let module_path = target.path;
        // Resolve the module path
        let file_path =
            resolve_module_in(self.search_for(target), module_path).ok_or_else(|| {
                ModuleLoadError::single(ReportEntry::NotFound {
                    module_path: module_path.to_string(),
                    note: self.note_for(target),
                })
            })?;

        let canonical = canonical_or_self(&file_path);
        if self.loading.contains(&canonical) {
            return Err(ModuleLoadError::single(ReportEntry::Cycle {
                path: canonical,
            }));
        }

        // Read and parse the module
        let contents = read_library(&file_path).map_err(|e| {
            ModuleLoadError::single(ReportEntry::Data(DataFileFailure {
                detail: library_read_detail(&canonical, &e),
                path: canonical.clone(),
            }))
        })?;

        let program = jq::parse_program(&contents).map_err(|e| {
            ModuleLoadError::single(ReportEntry::Syntax {
                path: canonical.clone(),
                contents: contents.clone(),
                error: e,
            })
        })?;

        // jq checks this straight after parsing, before it reads the module's own
        // directives (#5351).
        if program.has_main_expr {
            return Err(ModuleLoadError::single(ReportEntry::MainExpression));
        }

        let own_id = self.run_id_for(target);
        self.bind_parsed_module(program, &contents, file_path, canonical, own_id)
    }

    /// Resolve `~/.jq`'s own `include`/`import` directives and bind its defs to them, as
    /// any module's are (#5339). A no-op once done, and for a `~/.jq` with no directives.
    ///
    /// jq treats `~/.jq` as an `include` declared ahead of everything in the program, so
    /// its dependencies resolve on the default search list (the current directory, then
    /// `-L`) unless one carries `search` metadata, whose relative entries are relative to
    /// the `~/.jq` file's directory (#5338), and stay its own: like a module's, they are
    /// not visible to the main filter.
    /// Run id [`AUTO_LOAD_RUN_ID`] is its own run, which is where those dependencies are
    /// linked from (see [`Self::walk_modules`]).
    fn bind_dot_jq(&mut self) -> Result<(), ModuleLoadError> {
        if let Some(failure) = self.dot_jq_failure.take() {
            return Err(ModuleLoadError::single(failure));
        }
        let Some(dot) = self.dot_jq.take() else {
            return Ok(());
        };
        let canonical = canonical_or_self(&dot.path);
        let (defs, _reachable) = self.bind_parsed_module(
            dot.program,
            &dot.contents,
            dot.path,
            canonical,
            AUTO_LOAD_RUN_ID,
        )?;
        self.auto_loaded_defs = defs;
        Ok(())
    }

    /// The part of [`Self::load_and_bind_module`] that follows reading and parsing, for a
    /// module with run id `own_id` (`~/.jq` is [`AUTO_LOAD_RUN_ID`], #5339).
    fn bind_parsed_module(
        &mut self,
        program: Program,
        contents: &str,
        file_path: PathBuf,
        canonical: PathBuf,
        own_id: u32,
    ) -> Result<(FuncDefList, Vec<BTreeSet<String>>), ModuleLoadError> {
        self.loading.push(canonical);
        let deps = self.module_dep_defs(&program, own_id, &file_path);
        self.loading.pop();
        let (deps, data_bindings) = deps?;

        // #2950: mirror `run_jq`'s own top-level two-phase parse (#2395) so a
        // `def` arriving through *this module's own* `include` can shadow a
        // builtin inside the module's body too -- #2865 put such a def in
        // scope there, but the module was still parsed with no knowledge of
        // it. The candidate names are read directly out of `deps`, already
        // computed by `module_dep_defs` just above (which already attempted
        // every include/import this module names, and is the only pass that
        // does): `include`-origin groups carry `alias: None`, matching
        // `module_dep_defs`'s own `defs.push((id, None, sigs))` for an
        // `include` versus `Some(alias)` for an `import` -- exactly
        // `unqualified_def_names`'s own "includes only, imports are
        // namespaced and do not shadow" rule, one level down.
        //
        // Deliberately *not* a second, independent traversal (an earlier
        // version of this fix was): re-attempting every include here as its
        // own pass, on top of `module_dep_defs`'s own attempt moments
        // earlier, doubled the cost of resolving a *failing* include at
        // every level -- module_dep_defs is the only pass that can ever
        // actually observe a failure (this derivation only runs after `?`
        // has already confirmed every directive resolved), so a second
        // independent attempt at the same directives had nothing to save by
        // existing and compounded multiplicatively with chain/cycle depth
        // (empirically O(2^depth) instead of O(depth) for a chain that
        // fails N levels deep, caught in code review). Reading the names
        // back out of `deps` costs nothing further: the directive list
        // (`program.includes`/`program.imports`) a re-parse widens is
        // identical to what produced `deps`, since widening only changes
        // how the body's own calls resolve, never which modules the
        // directives themselves name.
        let module_def_names: BTreeSet<String> = deps
            .iter()
            .filter(|(_, alias, _)| alias.is_none())
            .flat_map(|(_, _, sigs)| sigs.iter().map(|(name, _)| name.clone()))
            .collect();
        let program = if module_def_names.is_empty() {
            program
        } else {
            // Widening is monotone, the same reasoning `run_jq`'s own
            // fallback comment gives in full: this can only succeed wherever
            // the plain parse above did.
            jq::parse_program_with_extra_shadowable_defs(
                contents,
                jq::ParserMode::Jq,
                false,
                &module_def_names,
            )
            .unwrap_or(program) // patchcov: coverage tolerate-line reason="unreachable: widening the shadow-candidate set never rejects a program the first parse accepted, for the identical reason run_jq's own analogous fallback (#2395) is tolerated -- see that line's own comment (#2950)"
        };

        // Stamp `$__loc__` BEFORE wrapping, never after: `stamp_loc_file`
        // overwrites `file` unconditionally, so a wrap-then-stamp order would
        // silently re-stamp an inner module's already-correct `$__loc__` with
        // *this* module's path, regressing #2774.
        let own = extract_and_stamp_func_defs(&program.expr, file_path);
        // Last alias wins (confirmed live, same rule a repeated `--arg`/
        // `--argjson` name already follows): fold before substituting, not
        // once per binding, since a name `substitute_vars` has already
        // replaced has no `Expr::Var` left for a later call targeting the
        // same name to find (#2956).
        let data_bindings = dedup_bindings_last_wins(data_bindings);

        // Each def wrapped in stubs for the dependencies it names, and in
        // this module's own data-import bindings (#2956) -- scoped here,
        // per module, rather than globally: confirmed live against jq 1.7.1
        // that a module's own `import "f" as $d;` binds `$d` only inside
        // that module's own defs, never inside an includer's unrelated
        // scope (an includer's *own* `$d`, from its own import or
        // `--arg`/`--argjson`, is untouched by a module's). The module's own
        // defs are left to the chain it is exported into -- see
        // [`dep_stubs_for`] for why nesting them here is unsound.
        //
        // Alongside each wrapped body, `reachable` records what
        // `link_dependency_runs` needs from a `called_func_names` walk over
        // that *wrapped* body, without walking it (#3154): `called`, the
        // original body's own called names, already computed here for
        // `dep_stubs_for`'s use, plus the link-name target of every stub
        // this loop actually wraps in -- `dep_stubs_for` hands that target
        // back directly (its own doc comment explains why), so no
        // re-derivation from the stub bodies is needed.
        //
        // Not quite the *same* set the old walk found, only a more precise
        // one: `any_subexpr` also descends into `forwarding_stub`'s own
        // forwarded-argument calls, so the old walk additionally saw each
        // stub's *own dependency's* parameter names (e.g. `p1`/`p2` in
        // `def stub(p1;p2): link(p1;p2);`). Those can never resolve to a
        // same-named sibling here -- they are the stub's own bound
        // parameters, unconditionally nearer by jq's lexical scoping -- so
        // that extra membership only ever caused `link_dependency_runs` to
        // spuriously over-keep an unreachable sibling, never to miss a
        // genuinely reachable one (#3332 review; unchanged by every
        // module-linking test in the suite, including the ones this exact
        // shape would exercise).
        let (own, reachable): (FuncDefList, Vec<BTreeSet<String>>) = own
            .into_iter()
            .map(|(name, params, body)| {
                let body = jq::substitute_vars(&body, as_var_refs(&data_bindings));
                // Groups keep declaration order, and each is wrapped in turn
                // so the last-declared ends up innermost, exactly as the flat
                // `wrap_defs` did before the grouping: `include "pa";
                // include "pb";` with both defining `foo` resolves `foo` to
                // `pb`'s, as at the top level.
                // `called` doubles as `reachable` from here on: extending it
                // with each group's own emitted link names (never shaped
                // like an ordinary `stub_name`, so this can never make a
                // later group's own `called.contains(&stub_name)` check
                // answer differently) avoids a second, otherwise-unneeded
                // `BTreeSet<String>` clone per def (#3332 review).
                let mut called = called_func_names(&body);
                let mut wrapped = body;
                for (origin, alias, group) in deps.iter().rev() {
                    let (stubs, link_names) =
                        dep_stubs_for(group, *origin, alias.as_deref(), &name, &params, &called);
                    called.extend(link_names);
                    wrapped = wrap_defs(wrapped, stubs);
                }
                ((name, params, wrapped), called)
            })
            .unzip();

        Ok((own, reachable))
    }

    /// The signature of every def one module's own `include`/`import`
    /// directives bring into that module's scope, in [`wrap_defs`] order
    /// (last entry innermost, so last-declared wins), recording on the way
    /// that `own_id` depends on each of them (#2955).
    ///
    /// Declaration order is what produces that: a later `include` is appended
    /// later, so it lands nearer the end and therefore nearer the body --
    /// matching jq, where a module with `include "pa"; include "pb";` and both
    /// defining `foo` resolves `foo` to `pb`'s. That is the same rule
    /// [`Self::process_program`] documents for the top level, which is why
    /// both go through `wrap_defs`.
    ///
    /// `~/.jq` is deliberately **not** included here: its defs are not visible
    /// inside a module body in real jq (`def uh: hj;` in a module reports
    /// `hj/0 is not defined` even with `def hj: 1234;` in `~/.jq`). They still
    /// leak in today through the top-level chain -- a separate, pre-existing
    /// gap this fix neither widens nor closes.
    fn module_dep_defs(
        &mut self,
        program: &Program,
        own_id: u32,
        module_file: &Path,
    ) -> Result<(DepGroups, Vec<(String, OwnedValue)>), ModuleLoadError> {
        let mut defs: DepGroups = Vec::new();
        // A module's own data imports, in source order -- see
        // [`Self::load_and_bind_module`]'s own doc comment for how these end
        // up bound only within *this* module's def bodies, confirmed live
        // against jq 1.7.1 not to leak into an includer's own scope (#2956).
        let mut data_bindings: Vec<(String, OwnedValue)> = Vec::new();

        for include in &program.includes {
            let target =
                self.target_in(&include.path, include.metadata.as_ref(), Some(module_file));
            let id = self.run_id_for(&target);
            let sigs = self.dependency_signatures(&target, id, own_id, include.decl_index)?;
            defs.push((id, None, sigs));
        }

        // A module `import`ed by a module keeps its bare signatures here;
        // [`dep_stubs_for`] spells the stubs `ns::name`, as `process_program`
        // spells a top-level import's defs, and leaves them for the single
        // `rewrite_namespaced_calls` pass at the end of `process_program`,
        // which rewrites the `NamespacedCall`s inside module bodies along
        // with every other one.
        //
        // A *data* import (`import "f" as $d;`, which binds a `$`-variable to
        // the file's parsed JSON rather than a namespace of defs) contributes
        // no defs -- it is recorded in `data_bindings` above instead, for
        // `load_and_bind_module` to bind into this module's own def bodies
        // (#2956).
        for import in &program.imports {
            let target = self.target_in(&import.path, import.metadata.as_ref(), Some(module_file));
            if import.data {
                data_bindings.push((
                    import.alias.clone(),
                    load_data_import(
                        self.search_for(&target),
                        self.note_for(&target),
                        import.path.as_str(),
                        data_import_is_raw(import.metadata.as_ref()),
                    )?,
                ));
                continue;
            }
            let id = self.run_id_for(&target);
            let sigs = self.dependency_signatures(&target, id, own_id, import.decl_index)?;
            defs.push((id, Some(import.alias.clone()), sigs));
        }

        Ok((defs, data_bindings))
    }

    /// Load `module_path` as a dependency of the module with run id `own_id`
    /// and borrow out its defs' signatures (#2955): the names and parameters
    /// the stubs are built from. The bodies stay in the cache, to be linked
    /// once by [`Self::process_program`], which is what this also records:
    /// that `id` needs a link run, and that `own_id` depends on it at
    /// `decl_index` -- the position [`Self::hoist_order`] sorts by, since
    /// `own_id`'s dependencies are recorded include-block-then-import-block
    /// here (see [`Self::module_dep_defs`]), not in true source order.
    fn dependency_signatures(
        &mut self,
        target: &Target<'_>,
        id: u32,
        own_id: u32,
        decl_index: usize,
    ) -> Result<Vec<(String, Vec<Param>)>, ModuleLoadError> {
        let sigs = self
            .ensure_module_loaded(target)?
            .iter()
            .map(|(name, params, _)| (name.clone(), params.clone()))
            .collect();
        self.deps_of
            .entry(own_id)
            .or_default()
            .push((decl_index, id));
        Ok(sigs)
    }

    /// The one depth-first walk over the module graph that both
    /// [`Self::hoist_order`] and [`Self::error_report_rank`] read, so the
    /// two cannot disagree on how the graph is traversed.
    ///
    /// Top-level directives ([`Self::top_ids`]) are visited last-declared
    /// first, and so is each module's own `deps_of`. Sorted here rather than
    /// trusting `deps_of`' insertion order: `dependency_signatures` records a
    /// module's includes before its imports (see `module_dep_defs`), which is
    /// not source order when the two are interleaved; `decl_index` is. `on`
    /// sees [`ModuleReach::Expanded`] once per module, after its
    /// dependencies, and [`ModuleReach::AsDependency`] every time a module is
    /// reached as some module's dependency, after that reach's expansion.
    fn walk_modules(&self, on: &mut dyn FnMut(u32, ModuleReach)) {
        fn visit(
            loader: &ModuleLoader,
            id: u32,
            as_dependency: bool,
            expanded: &mut BTreeSet<u32>,
            on: &mut dyn FnMut(u32, ModuleReach),
        ) {
            if expanded.insert(id) {
                if let Some(deps) = loader.deps_of.get(&id) {
                    let mut deps = deps.clone();
                    crate::util::sort::sort_slice_by_key(&mut deps, |(decl, _)| {
                        core::cmp::Reverse(*decl)
                    });
                    for (_, dep) in deps {
                        visit(loader, dep, true, expanded, on);
                    }
                }
                on(id, ModuleReach::Expanded);
            }
            if as_dependency {
                on(id, ModuleReach::AsDependency);
            }
        }

        // Last declared first, exactly as their runs nest (`process_program`
        // wraps the last-declared include innermost).
        let mut top = self.top_ids.clone();
        crate::util::sort::sort_slice_by_key(&mut top, |(decl, _)| core::cmp::Reverse(*decl));
        let mut expanded = BTreeSet::new();
        for (_, id) in top {
            visit(self, id, false, &mut expanded, on);
        }
        // `~/.jq` is declared ahead of everything in the program (#5339), so it is the
        // last one the last-declared-first walk reaches.
        if self.deps_of.contains_key(&AUTO_LOAD_RUN_ID) {
            visit(self, AUTO_LOAD_RUN_ID, false, &mut expanded, on);
        }
    }

    /// The modules that need a link run (#2955), outermost first: a module
    /// that some other module depends on, placed outside everything that
    /// depends on it, each once, a diamond included.
    ///
    /// [`Self::walk_modules`] visits each module's directives in **reverse**
    /// declaration order, and this records a module at its first reach *as a
    /// dependency*, after its own dependencies, so the runs are wrapped --
    /// and `resolve::check` meets their bodies -- a dependency before its
    /// includer, the last-declared dependency first, and a chain's deepest
    /// module first. That is jq 1.7.1's report order within the linked set;
    /// across top-level modules the reporter restores jq's order by
    /// [`Self::error_report_rank`] instead (#3313), since the wrap order
    /// cannot follow it. A module that is also a top-level
    /// `include`/`import` is walked for its dependencies but not recorded
    /// for itself unless something depends on it: its top-level run already
    /// carries its defs. When something does, it is recorded like any
    /// dependency, and its top-level run forwards to the link run instead of
    /// carrying a second copy of the bodies (#3153, [`Self::top_run_defs`]).
    fn hoist_order(&self) -> Vec<u32> {
        let mut recorded = BTreeSet::new();
        let mut order = Vec::new();
        self.walk_modules(&mut |id, reach| {
            if reach == ModuleReach::AsDependency && recorded.insert(id) {
                order.push(id);
            }
        });
        order
    }

    /// Each module's position in jq 1.7.1's compile-error report (#3313).
    ///
    /// jq reports modules in a depth-first post-order walk: top-level
    /// directives last-declared first (`include` and `import` share one
    /// `decl_index` sequence), each module's own dependencies before the
    /// module, also last-declared first, and each module once, at its
    /// *first* reach. Captured live, including the row that separates first
    /// reach from dependency position: `include "cerr2"; include "other2";
    /// include "serr2"` (`serr2` a dependency of `cerr2`) reports `serr2`,
    /// then `other2`, then `cerr2`.
    ///
    /// The same walk as [`Self::hoist_order`], recorded at each module's
    /// first expansion instead of its first reach as a dependency. The wrap
    /// order cannot follow this one -- link runs must stay outermost (#2955,
    /// #3153) -- so the reporter reorders the collected errors instead.
    fn error_report_rank(&self) -> BTreeMap<u32, usize> {
        let mut rank = BTreeMap::new();
        self.walk_modules(&mut |id, reach| {
            if reach == ModuleReach::Expanded {
                let next = rank.len();
                rank.insert(id, next);
            }
        });
        rank
    }

    /// Every def name this program's modules will put into the main filter's
    /// scope *unqualified*, for seeding the parser's shadow-candidate set
    /// (#2395).
    ///
    /// That is `~/.jq`'s own defs plus every `include`d module's defs --
    /// exactly the two sources [`Self::process_program`] inlines under their
    /// bare names. `program.imports` is deliberately excluded: those defs are
    /// inlined as `ns::name`, and real jq agrees they do not shadow
    /// (`import "m" as m; length` is the builtin `length` even when the module
    /// defines one; only `m::length` reaches the module's).
    ///
    /// Loading here rather than in `process_program` costs nothing:
    /// [`Self::ensure_module_loaded`] memoizes on the module path and this
    /// only borrows the names out of it, so the later `process_program`
    /// re-reads and re-parses nothing. A module that cannot be resolved fails
    /// here instead of there, one step earlier but still after the main filter
    /// has parsed, so the caller's error and exit code are unchanged.
    pub fn unqualified_def_names(
        &mut self,
        program: &Program,
    ) -> Result<BTreeSet<String>, ModuleLoadError> {
        if let Err(e) = self.bind_dot_jq() {
            return Err(self.failure_report(program, e));
        }
        let mut names: BTreeSet<String> = self
            .auto_loaded_defs
            .iter()
            .map(|(name, _, _)| name.clone())
            .collect();

        // The first directive that fails to load ends this pass: jq prints every
        // failure its walk reaches, in its own order, and the loader stops at
        // the first, so [`Self::failure_report`] re-walks the whole program
        // for the report (#3573; before it, #2857 kept the last failing
        // directive and #3327 the data-file failures after it). Only
        // `includes` contribute *names*; `imports` are probed purely for
        // their failures.
        for include in &program.includes {
            let target = self.target_in(&include.path, include.metadata.as_ref(), None);
            match self.ensure_module_loaded(&target) {
                Ok(defs) => names.extend(defs.iter().map(|(name, _, _)| name.clone())),
                Err(e) => return Err(self.failure_report(program, e)),
            }
        }
        for import in &program.imports {
            let target = self.target_in(&import.path, import.metadata.as_ref(), None);
            // Same data-import split the real loading path uses (#2865):
            // a data import reads `{path}.json`, not `{path}.jq`. Reading it
            // is `process_program`'s job; a missing file is found here.
            if import.data {
                if resolve_data_file_in(self.search_for(&target), &import.path).is_none() {
                    let missing = ModuleLoadError::single(ReportEntry::NotFound {
                        module_path: import.path.clone(),
                        note: self.note_for(&target),
                    });
                    return Err(self.failure_report(program, missing));
                }
                continue;
            }
            if let Err(e) = self.ensure_module_loaded(&target) {
                return Err(self.failure_report(program, e));
            }
        }
        Ok(names)
    }

    /// What jq reports for a program whose directives do not all load, given
    /// the failure `first` the loader stopped at (#3573).
    ///
    /// The loader stops at the first failure; jq's `process_dependencies` does
    /// not, so this walks the program the way jq does and reports what it
    /// would. Captured live against jq 1.7.1 (`bad.json`/`bad2.json` hold `not
    /// json`, `synerr.jq` is `def f: 1 +;`, `m1` is absent):
    ///
    /// - directives are walked **last-declared first**, and a module's own
    ///   directives the same way, one level down;
    /// - a data file that cannot be read or parsed is printed and **counted**
    ///   (`import "bad" as $d; import "bad2" as $e` prints `bad2`, `bad`,
    ///   `2 compile errors`) -- and is never deduplicated, so the same file
    ///   imported twice is printed twice;
    /// - a module that does not parse is printed and counted, and **its own
    ///   directives are skipped**; the walk goes on (`include "synerr"; include
    ///   "synerr2"` prints both, `2 compile errors`);
    /// - a **missing module** stops its level and returns `1` for it,
    ///   discarding what the level had counted; the level above adds that `1`
    ///   to its own count and goes on (`include "m1"; import "bad" as $d` is
    ///   `bad`, `m1`, `1 compile error`, but a *module* that includes `m1`,
    ///   included beside the same data import, is `bad`, `m1`, `2 compile
    ///   errors`);
    /// - a module is reached **once**, whether or not it parsed: a second
    ///   `include` of it, or a second path to it, prints nothing and counts
    ///   nothing.
    ///
    /// - a module that exists but cannot be read is printed as `error loading
    ///   data file` and counted, and the walk goes on, as for a data file --
    ///   and, as for a data file, at **every** directive that reaches it: jq
    ///   1.7.1 and 1.8.2 never cache a file they could not open (#7709).
    ///
    /// A module cycle is #2865's divergence (jq runs out of stack). It ends the
    /// walk the way a missing module does, after what jq printed before it
    /// died: the first cycle in jq's own walk order, last-declared first.
    fn failure_report(&self, program: &Program, first: ModuleLoadError) -> ModuleLoadError {
        let mut walk = FailureWalk {
            search_path: &self.search_path,
            default_note: self.default_note.as_deref(),
            jq_origin: &self.jq_origin,
            visited: BTreeSet::new(),
            chain: Vec::new(),
            entries: Vec::new(),
        };
        let directives = directives_of(program, &self.prog_origin, &self.jq_origin);
        let errors = walk.directives(&directives, self.dot_jq_path.as_deref());
        // The walk repeats the loader's resolution, parse and cycle checks, so
        // a directive the loader failed on is one it fails on too. If the two
        // ever drift apart, the loader's own report is the one to print: an
        // empty one would read `jq: 0 compile errors` with no message.
        if walk.entries.is_empty() {
            return first; // patchcov: coverage tolerate-line reason="unreachable while the walk and the loader agree on what fails: both resolve with resolve_module_in/resolve_data_file_in, parse with parse_program and name a cycle by canonical file, which the fuzz in #3573 held over thousands of programs; kept so drift prints the loader's failure and not `0 compile errors`"
        }
        ModuleLoadError {
            entries: walk.entries,
            errors,
        }
    }

    /// Process imports and includes, returning the modified expression with all functions defined.
    pub fn process_program(&mut self, program: &Program) -> Result<Expr, ModuleLoadError> {
        let mut expr = program.expr.clone();

        if let Err(e) = self.bind_dot_jq() {
            return Err(self.failure_report(program, e));
        }

        // As in `unqualified_def_names`, the first directive that fails to load
        // ends the pass, and [`Self::failure_report`] walks the whole program
        // for what jq reports (#3573).
        //
        // Loading is a pass of its own, ahead of any wrapping (#3153): which
        // top-level runs carry bodies and which carry forwarding stubs
        // depends on which modules end up linked, and that is only known once
        // every directive -- and so every module's own dependencies -- has
        // loaded. The wrapping order below is bit-for-bit what it was before.

        // Every top-level `include`/non-data `import`'s (decl_index, run id),
        // collected as each is resolved below so `hoist_order` can place them
        // without re-resolving the same paths through the filesystem a second
        // time.
        let mut top_ids: Vec<(usize, u32)> = Vec::new();
        // The top-level runs to wrap, in wrapping order: run id and, for an
        // `import`, its alias. `~/.jq` is wrapped between the two blocks and
        // is not listed.
        let mut include_runs: Vec<u32> = Vec::new();
        let mut import_runs: Vec<(u32, &str)> = Vec::new();
        // Top-level data imports' bindings (#2956), in source order --
        // folded with `dedup_bindings_last_wins` and substituted into `expr`
        // below, *before* any wrap (see that call site's own comment for
        // why the order relative to wrapping matters, and `run_jq`'s own
        // `substitute_vars` call for why the order relative to
        // `--arg`/`--argjson` does too).
        let mut data_bindings: Vec<(String, OwnedValue)> = Vec::new();

        // #2682: each `expr = FuncDef { .., then: expr }` wraps the *previous*
        // `expr` one layer further in, so whichever source is processed
        // FIRST ends up nearest the original body -- the innermost def, and
        // therefore the one jq's own innermost-first scoping resolves a
        // name to. The two facts this loop order has to get right, both
        // confirmed live against jq 1.7.1:
        //
        // - `include` outranks `~/.jq`: a name defined in both resolves to
        //   the `include`d one (`~/.jq`'s own def is still visible, and
        //   still outranks the same name in a module that was never
        //   included -- just not one that was).
        // - among multiple `include`s defining the same name, the *last*
        //   declared one wins, not the first -- `include "pa"; include
        //   "pb"; foo` answers `pb`'s `foo`, and reversing the two
        //   `include`s reverses the answer.
        //
        // Hence `.rev()` below (last-declared include processed first, so
        // it ends up innermost) and the whole includes block running before
        // the `~/.jq` block that follows it.
        for include in program.includes.iter().rev() {
            let target = self.target_in(&include.path, include.metadata.as_ref(), None);
            if let Err(e) = self.ensure_module_loaded(&target) {
                return Err(self.failure_report(program, e));
            }
            let id = self.run_id_for(&target);
            top_ids.push((include.decl_index, id));
            include_runs.push(id);
        }

        // Process imports (definitions available under namespace::)
        for import in &program.imports {
            let target = self.target_in(&import.path, import.metadata.as_ref(), None);
            // A data import binds a `$`-variable rather than a namespace of
            // defs, so it contributes nothing to `top_ids`/`import_runs` --
            // its binding is recorded in `data_bindings` above instead, for
            // substitution into `expr` once every other wrap below is done
            // (#2956). A load failure (missing file, unreadable, bad JSON)
            // ends the pass like any other directive's.
            if import.data {
                match load_data_import(
                    self.search_for(&target),
                    self.note_for(&target),
                    &import.path,
                    data_import_is_raw(import.metadata.as_ref()),
                ) {
                    Ok(value) => data_bindings.push((import.alias.clone(), value)),
                    Err(e) => return Err(self.failure_report(program, e)),
                }
                continue;
            }
            if let Err(e) = self.ensure_module_loaded(&target) {
                return Err(self.failure_report(program, e));
            }
            let id = self.run_id_for(&target);
            top_ids.push((import.decl_index, id));
            import_runs.push((id, import.alias.as_str()));
        }

        // Top-level data imports' bindings (#2956), substituted into the
        // main filter's own expression *before* any `wrap_run`/`wrap_defs`
        // call adds a module's own body around it -- everything below this
        // wraps `expr` in outer layers, never revisits what is already
        // inside it, so substituting here rather than after is what keeps
        // this scoped to the main filter alone. Confirmed live against jq
        // 1.7.1 that this must NOT reach an included module's own def body:
        // unlike `--arg`/`--argjson` (substituted in `run_jq`, globally,
        // and confirmed live to reach every included module's own defs too),
        // a top-level `import "f" as $d;` does not -- `import "data" as $d;
        // include "usesd"; f` with `usesd.jq` = `def f: $d;` is `$d is not
        // defined`, not the top level's value. Run before `run_jq`'s own
        // `substitute_vars` call for `--arg`/`--argjson` regardless -- see
        // `data_bindings`'s own doc comment above for why that order matters
        // too.
        if !data_bindings.is_empty() {
            let data_bindings = dedup_bindings_last_wins(data_bindings);
            expr = jq::substitute_named_args(&expr, as_var_refs(&data_bindings));
        }

        // Every module some module depends on, outermost first, and every
        // name reached from the main filter through the top-level runs --
        // see `link_dependency_runs`. Both are computed before any top-level
        // run is wrapped, because a module that is linked *and* top-level
        // gets stubs rather than bodies in its top-level run (#3153).
        self.top_ids = top_ids;
        let order = self.hoist_order();
        let linked: BTreeSet<u32> = order.iter().copied().collect();
        let wanted = if linked.is_empty() {
            BTreeSet::new()
        } else {
            self.top_level_wanted(program, &include_runs, &import_runs, &linked)
        };

        for &id in &include_runs {
            // #2951: bracketed as a run, so these defs' own bodies cannot
            // see the sibling `include`s and `~/.jq` block wrapped around
            // them. Before this, `def sa: sb;` in one module resolved `sb`
            // from an unrelated module that merely happened to be included
            // first -- and reversing the two `include`s made it agree with
            // jq again, by accident.
            let defs = self.top_run_defs(id, None, &linked, &wanted);
            expr = wrap_run(expr, defs, id, None);
        }

        // `~/.jq`'s own defs: lowest priority of the two unqualified
        // sources (loses to any `include`d module of the same name, but
        // still beats a name that was never `include`d at all).
        expr = wrap_run(expr, self.auto_loaded_defs.clone(), AUTO_LOAD_RUN_ID, None);

        // Reversed, like the includes above (#5296): a later `import ... as f` shadows an
        // earlier one for the names it defines, so it must be wrapped nearest the body.
        for &(id, namespace) in import_runs.iter().rev() {
            // Each function under a namespaced name (namespace::funcname).
            // The alias rides the begin marker (#2989): only the defs of
            // *this* run were namespaced, so a bare sibling call inside one
            // of their bodies is retried as `alias::name` by the resolver,
            // and only within this run.
            let defs = self.top_run_defs(id, Some(namespace), &linked, &wanted);
            expr = wrap_run(expr, defs, id, Some(namespace));
        }

        expr = self.link_dependency_runs(&order, wanted, expr);

        // Transform NamespacedCall expressions to regular FuncCall expressions
        expr = rewrite_namespaced_calls(expr);

        Ok(expr)
    }

    /// The defs of one top-level run: module `id`'s own defs, spelt
    /// `alias::name` for an `import` and bare for an `include`.
    ///
    /// ### A module that is also linked carries stubs, not bodies (#3153)
    ///
    /// When `id` is in `linked` -- some other module depends on it, so it
    /// also gets a link run of its own -- every def the main filter reaches
    /// (its spelling is in `wanted`) is emitted as a
    /// [`forwarding_stub`] into that link run instead of as a second copy of
    /// its body, and its link name is added to `wanted` so the link run keeps
    /// the body. The body then exists once, in the link run, which sits
    /// outermost and is therefore visible from every stub, whatever order
    /// the directives were declared in. The other way round -- keeping the
    /// bodies here and aliasing the link names to them -- only works when
    /// the dependent happens to be wrapped inside this run, and never when
    /// the dependent is itself a link run.
    ///
    /// Inside the link run the bodies resolve their siblings exactly as they
    /// do here, one run over: a bare sibling call floors at the run's begin
    /// marker and is retried under its alias. Same-name entries need no
    /// special case even though their link names collapse onto one: the main
    /// filter only ever reaches the last one, and an earlier one is reached
    /// only from a sibling's body, which is itself a stub now and resolves it
    /// lexically inside the link run (`def c: 7; def g: c; def c: 8;` still
    /// gives `[g, c]` as `[7, 8]`, as jq does).
    ///
    /// A def of such a module that nothing reaches under this run's
    /// spelling is dropped rather than emitted: nothing resolves to it, so
    /// the drop is unobservable (the resolver never checks an unreached body
    /// either, #2740), and emitting it would be a second copy of a body the
    /// link run may well carry because a dependent reaches it under another
    /// spelling (`import "m" as q; include "c"` with `c` = `include "m"`).
    /// A module that is not linked keeps every def, reached or not, exactly
    /// as before.
    fn top_run_defs(
        &self,
        id: u32,
        alias: Option<&str>,
        linked: &BTreeSet<u32>,
        wanted: &BTreeSet<String>,
    ) -> FuncDefList {
        let Some(defs) = self.module_defs(id) else {
            return Vec::new();
        };
        let is_linked = linked.contains(&id);
        defs.iter()
            .filter_map(|(name, params, body)| {
                let spelled = match alias {
                    Some(ns) => format!("{ns}::{name}"),
                    None => name.clone(),
                };
                if !is_linked {
                    Some((spelled, params.clone(), body.clone()))
                } else if wanted.contains(&spelled) {
                    // `top_level_wanted` already put the link name in
                    // `wanted`, so the link run keeps the body.
                    Some(forwarding_stub(
                        spelled,
                        params,
                        jq::ModuleRun::link_name(id, name),
                    ))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Module `id`'s loaded defs. `run_origin` and `loaded_modules` are both
    /// keyed by the same canonical file (#2955), so `id`'s origin is directly
    /// a `loaded_modules` key -- no separate `id -> loaded_modules key` map is
    /// needed once both agree on canonicalization.
    fn module_defs(&self, id: u32) -> Option<&FuncDefList> {
        self.run_origin(id).and_then(|k| self.loaded_modules.get(k))
    }

    /// Module `id`'s own [`reachable_calls`](Self::reachable_calls) entry,
    /// same key and per-def order as [`Self::module_defs`] (#3154). The two
    /// are inserted together, in exactly one place
    /// ([`Self::ensure_module_loaded`]), so this is `Some` whenever
    /// `module_defs(id)` is.
    fn reachable_calls_for(&self, id: u32) -> Option<&[BTreeSet<String>]> {
        self.run_origin(id)
            .and_then(|k| self.reachable_calls.get(k))
            .map(Vec::as_slice)
    }

    /// Every name reached from the main filter through the top-level runs,
    /// as the reaching call spells it: bare for an `include`d or `~/.jq`
    /// def, `alias::name` for an `import`ed one, and a link name for a stub
    /// a reached body carries. Seeded from the main filter, then closed over
    /// the top-level runs' defs.
    ///
    /// An `import`ed def calls its siblings bare, and the resolver retries
    /// that call as `alias::name` (#2989); the closure has to retry it the
    /// same way, or a sibling reached only that way looks unreached and what
    /// *it* depends on is never linked (a compile error naming the missing
    /// link, in a program jq runs).
    ///
    /// This is the top-level twin of the per-linked-module fixed point in
    /// [`Self::link_dependency_runs`]: both share `grow_to_fixed_point` for
    /// the "grow until nothing new resolves" iteration itself, but what a
    /// visit *does* still differs, over a different candidate list (`top`'s
    /// alias-qualified entries here, `defs`'s bare-named ones there) because
    /// a module can be imported under several different aliases at the top
    /// level but a hoisted link run is keyed by one globally unique id. A
    /// retry rule fixed in one almost certainly needs the same fix in the
    /// other.
    ///
    /// A reached def of a module in `linked` contributes its link name
    /// instead of its body's calls (#3153): its top-level entry is a
    /// forwarding stub into the link run, so the body -- and what it calls,
    /// siblings and dependencies alike -- is reached from there, by
    /// [`Self::link_dependency_runs`]' own fixed point. Expanding it here as
    /// well would mark siblings only the link run can reach, and give each a
    /// top-level stub nothing calls.
    ///
    /// At the fixed point an entry is reached exactly when its spelling is in
    /// the returned set, which is what [`Self::top_run_defs`] reads.
    fn top_level_wanted(
        &self,
        program: &Program,
        include_runs: &[u32],
        import_runs: &[(u32, &str)],
        linked: &BTreeSet<u32>,
    ) -> BTreeSet<String> {
        struct Entry<'a> {
            spelled: String,
            body: &'a Expr,
            alias: Option<&'a str>,
            // The link name to forward to, for a def of a linked module.
            link: Option<String>,
            kept: bool,
        }
        let mut wanted: BTreeSet<String> = called_func_names(&program.expr);
        let mut top: Vec<Entry> = Vec::new();
        let runs = include_runs
            .iter()
            .map(|&id| (id, None))
            .chain(import_runs.iter().map(|&(id, ns)| (id, Some(ns))));
        for (id, alias) in runs {
            let Some(defs) = self.module_defs(id) else {
                continue;
            };
            let is_linked = linked.contains(&id);
            top.extend(defs.iter().map(|(n, _, b)| Entry {
                spelled: alias.map_or_else(|| n.clone(), |ns| format!("{ns}::{n}")),
                body: b,
                alias,
                link: is_linked.then(|| jq::ModuleRun::link_name(id, n)),
                kept: false,
            }));
        }
        top.extend(self.auto_loaded_defs.iter().map(|(n, _, b)| Entry {
            spelled: n.clone(),
            body: b,
            alias: None,
            link: None,
            kept: false,
        }));
        grow_to_fixed_point(top.len(), |i| {
            let entry = &mut top[i];
            if entry.kept || !wanted.contains(entry.spelled.as_str()) {
                return false;
            }
            entry.kept = true;
            let before = wanted.len();
            if let Some(link) = &entry.link {
                wanted.insert(link.clone());
                return wanted.len() != before;
            }
            for called in called_func_names(entry.body) {
                if let Some(alias) = entry.alias {
                    if !called.contains("::") {
                        wanted.insert(format!("{alias}::{called}"));
                    }
                }
                wanted.insert(called);
            }
            wanted.len() != before
        });
        wanted
    }

    /// Wrap `expr` in one link run per module in `order` (#2955), which is
    /// [`Self::hoist_order`]'s: each such module's defs, once, under their
    /// [`jq::ModuleRun::link_name`]s, in a run whose alias is the module's
    /// [`jq::ModuleRun::link_alias`], outermost of everything -- outside the
    /// imports, `~/.jq` and includes already wrapped around `expr` -- so
    /// every module sits outside the modules that depend on it. `wanted` is
    /// [`Self::top_level_wanted`], plus the link name of every def a
    /// top-level run forwards here instead of carrying (#3153, see
    /// [`Self::top_run_defs`]).
    ///
    /// A consuming def reaches a linked def through the forwarding stub
    /// [`dep_stubs_for`] wrapped into its body; a linked def's own bare calls
    /// to its siblings miss the link names, floor at the run's begin marker,
    /// and are retried under the alias by the resolver, exactly as a bare
    /// sibling call inside an `import`ed module is (#2989). The names are
    /// unlexable, so the run exports nothing: `include "mid"; g` where only
    /// `mid`'s dependency defines `g` is still `g/0 is not defined`.
    ///
    /// ### Only what is referenced is linked
    ///
    /// jq's `block_bind_referenced` rule, applied per module: a def is
    /// emitted only if some body that is itself reached names it -- a stub
    /// in a module that depends on this one, or a kept sibling of its own.
    /// "Reached" is by name from the main filter outward: the filter's own
    /// calls, then the top-level runs' defs those name and everything *they*
    /// name (including the top-level stubs of a module that is linked too),
    /// and only then each linked module, dependents first (the reverse
    /// of the wrapping order), so it is a single pass. Dropping the rest is
    /// unobservable, since nothing resolves to a def nobody reached names --
    /// the resolver never checks an unreached body either (#2740). What it
    /// buys is that a large utility module used for one function costs one
    /// def in the chain, not all of them, and a wide module chain of which
    /// the filter uses one def costs one def per level: every linked def is
    /// a def in the chain the evaluator installs, so the chain's length is
    /// the cost that matters (linear since #3307 installs a direct spine in
    /// one pass; it was quadratic when each def was installed over the whole
    /// program below it). Seeding from *every* top-level def instead
    /// measured 22 MB against 12 MB for a six-level forty-def chain the
    /// filter walks one def of.
    ///
    /// Every same-name entry is kept together, in declaration order, so the
    /// innermost-first rule among them is the module's own (`def c: 7; def
    /// c: 8; def g: c;` exports `g` as 8, and `def c: 7; def g: c; def c: 8;
    /// def k: [g, c];` as `[7, 8]`, both as jq answers).
    fn link_dependency_runs(
        &self,
        order: &[u32],
        mut wanted: BTreeSet<String>,
        mut expr: Expr,
    ) -> Expr {
        for &id in order.iter().rev() {
            let Some(defs) = self.module_defs(id) else {
                continue;
            };
            // Recorded once, at load time, by `load_and_bind_module` -- see
            // `reachable_calls`'s own doc comment (#3154). Guaranteed
            // `Some` whenever `defs` is: `reachable_calls_for`'s own doc
            // comment explains why.
            let reachable = self
                .reachable_calls_for(id)
                .expect("reachable_calls is inserted alongside loaded_modules for every run id");

            // Name -> index, built once so the fixed point below is O(log D)
            // per sibling call rather than an O(D) scan of the whole module.
            let name_index: BTreeMap<&str, usize> = defs
                .iter()
                .enumerate()
                .map(|(i, (name, _, _))| (name.as_str(), i))
                .collect();

            // Seeds: this module's defs some stub already names. Then the
            // fixed point over its own bare sibling calls, via the same
            // `grow_to_fixed_point` the top-level closure above uses -- what
            // a visit *does* still differs (this one grows a local
            // `kept_names` by sibling name, and only forwards a link name
            // into the shared `wanted`, where the top-level one grows
            // `wanted` itself and retries an alias), because a module can be
            // `import`ed under several different aliases at the top level
            // but a hoisted link run is keyed by one globally unique id --
            // see the top-level closure's comment for the oracle rows this
            // asymmetry is checked against. A retry rule fixed in one almost
            // certainly needs the same fix in the other.
            let mut kept_names: BTreeSet<&str> = defs
                .iter()
                .map(|(name, _, _)| name.as_str())
                .filter(|name| wanted.contains(&jq::ModuleRun::link_name(id, name)))
                .collect();
            let mut keep = vec![false; defs.len()];
            grow_to_fixed_point(defs.len(), |i| {
                let (name, _, _) = &defs[i];
                if keep[i] || !kept_names.contains(name.as_str()) {
                    return false;
                }
                keep[i] = true;
                let mut grew = false;
                for called in &reachable[i] {
                    if jq::ModuleRun::is_link_name(called) {
                        wanted.insert(called.clone());
                    } else if let Some(&sibling_i) = name_index.get(called.as_str()) {
                        grew |= kept_names.insert(defs[sibling_i].0.as_str());
                    }
                }
                grew
            });

            let linked: FuncDefList = defs
                .iter()
                .zip(&keep)
                .filter(|(_, keep)| **keep)
                .map(|((name, params, body), _)| {
                    (
                        jq::ModuleRun::link_name(id, name),
                        params.clone(),
                        body.clone(),
                    )
                })
                .collect();
            let alias = jq::ModuleRun::link_alias(id);
            expr = wrap_run(expr, linked, id, Some(&alias));
        }
        expr
    }
}

/// Visit every index in `0..len` via `expand`, repeating the full pass until
/// one changes nothing -- the "grow until nothing new resolves" fixed point
/// [`ModuleLoader::link_dependency_runs`]'s two reachability closures both
/// need, pulled out once so a fix to the iteration itself (when to stop,
/// what order a pass visits) is made in one place rather than two. `expand`
/// reports whether visiting `i` changed anything it manages; the two callers
/// still decide, separately, what a visit *does* -- see each call site's own
/// comment for why that differs.
fn grow_to_fixed_point(len: usize, mut expand: impl FnMut(usize) -> bool) {
    loop {
        let mut grew = false;
        for i in 0..len {
            grew |= expand(i);
        }
        if !grew {
            break;
        }
    }
}

/// Rewrite every computed-key `Expr` inside a `reduce`/`foreach`/`as {...}`
/// pattern list (#2677's `ObjectKey::Expr`) the same way
/// [`rewrite_namespaced_calls`] rewrites everywhere else -- see #2957:
/// `Expr::Reduce`/`Expr::Foreach`/`Expr::AsPattern` carry a `Vec<Pattern>`
/// that a hand-rolled match previously passed through untouched, so a
/// namespaced call reachable only from a destructuring key
/// (`. as {(m::f): $v}`) reached evaluation as a raw `NamespacedCall`.
/// `map_pattern_subexprs` is the one exhaustive definition of what a pattern
/// contains, matching the fix `called_func_names` already applies to the same
/// blind spot.
fn rewrite_namespaced_calls_in_patterns(patterns: Vec<Pattern>) -> Vec<Pattern> {
    patterns
        .iter()
        .map(|p| map_pattern_subexprs(p, &mut |key| rewrite_namespaced_calls(key.clone())))
        .collect()
}

/// Recursively rewrite NamespacedCall expressions to regular FuncCall expressions
/// by transforming `namespace::func(args)` to `namespace::func(args)` as a regular call
fn rewrite_namespaced_calls(expr: Expr) -> Expr {
    match expr {
        // #1371: parse-time only, so neither can occur -- both are built by
        // evaluation, which happens after this rewrite. Named rather than
        // wildcarded so a future evaluation-time caller gets a compile error
        // here instead of silently keeping a `NamespacedCall` inside one.
        Expr::Shared(_) | Expr::DefCall { .. } => expr,
        Expr::NamespacedCall {
            namespace,
            name,
            args,
        } => {
            // Convert to a regular function call with the namespaced name
            let full_name = format!("{namespace}::{name}");
            let rewritten_args: Vec<Expr> =
                args.into_iter().map(rewrite_namespaced_calls).collect();
            Expr::FuncCall {
                name: full_name,
                args: rewritten_args,
                // A `namespace::name` call is never itself a candidate for
                // #2036's shadow-detection (that only wraps bare-identifier
                // keyword dispatch, never `::`-qualified syntax).
                builtin_fallback: None,
            }
        }
        // Recursively process all other expression types
        Expr::Pipe(exprs) => Expr::Pipe(exprs.into_iter().map(rewrite_namespaced_calls).collect()),
        Expr::Comma(exprs) => {
            Expr::Comma(exprs.into_iter().map(rewrite_namespaced_calls).collect())
        }
        Expr::Optional(inner) => Expr::Optional(Box::new(rewrite_namespaced_calls(*inner))),
        Expr::Paren(inner) => Expr::Paren(Box::new(rewrite_namespaced_calls(*inner))),
        Expr::Array(inner) => Expr::Array(Box::new(rewrite_namespaced_calls(*inner))),
        Expr::Object(entries) => {
            let new_entries = entries
                .into_iter()
                .map(|entry| jq::ObjectEntry {
                    key: match entry.key {
                        jq::ObjectKey::Expr(e) => {
                            jq::ObjectKey::Expr(Box::new(rewrite_namespaced_calls(*e)))
                        }
                        other => other,
                    },
                    value: rewrite_namespaced_calls(entry.value),
                })
                .collect();
            Expr::Object(new_entries)
        }
        Expr::FuncCall {
            name,
            args,
            builtin_fallback,
        } => {
            let new_args: Vec<Expr> = args.into_iter().map(rewrite_namespaced_calls).collect();
            Expr::FuncCall {
                name,
                args: new_args,
                // #2036: preserved and recursed into -- this pass runs
                // *before* `resolve.rs`'s own rewrite (see
                // `process_program`'s ordering doc comment), so a
                // shadow-candidate's fallback can itself contain a
                // `namespace::f(...)` call (e.g. inside a shadowed
                // `limit(n; ns::f)`) that still needs rewriting here too.
                builtin_fallback: builtin_fallback.map(|b| Box::new(rewrite_namespaced_calls(*b))),
            }
        }
        Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } => Expr::FuncDef {
            name,
            params,
            body: Box::new(rewrite_namespaced_calls(*body)),
            then: Box::new(rewrite_namespaced_calls(*then)),
            bound: FuncDefBound::default(),
        },
        Expr::Arithmetic {
            op, left, right, ..
        } => Expr::arithmetic(
            op,
            rewrite_namespaced_calls(*left),
            rewrite_namespaced_calls(*right),
        ),
        Expr::Negate(inner) => Expr::Negate(Box::new(rewrite_namespaced_calls(*inner))),
        Expr::Compare { op, left, right } => Expr::Compare {
            op,
            left: Box::new(rewrite_namespaced_calls(*left)),
            right: Box::new(rewrite_namespaced_calls(*right)),
        },
        Expr::And(left, right) => Expr::And(
            Box::new(rewrite_namespaced_calls(*left)),
            Box::new(rewrite_namespaced_calls(*right)),
        ),
        Expr::Or(left, right) => Expr::Or(
            Box::new(rewrite_namespaced_calls(*left)),
            Box::new(rewrite_namespaced_calls(*right)),
        ),
        Expr::Alternative(left, right) => Expr::Alternative(
            Box::new(rewrite_namespaced_calls(*left)),
            Box::new(rewrite_namespaced_calls(*right)),
        ),
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => Expr::If {
            cond: Box::new(rewrite_namespaced_calls(*cond)),
            then_branch: Box::new(rewrite_namespaced_calls(*then_branch)),
            else_branch: Box::new(rewrite_namespaced_calls(*else_branch)),
        },
        Expr::Try { expr, catch } => Expr::Try {
            expr: Box::new(rewrite_namespaced_calls(*expr)),
            catch: catch.map(|e| Box::new(rewrite_namespaced_calls(*e))),
        },
        Expr::Error(inner) => Expr::Error(inner.map(|e| Box::new(rewrite_namespaced_calls(*e)))),
        Expr::As { expr, var, body } => Expr::As {
            expr: Box::new(rewrite_namespaced_calls(*expr)),
            var,
            body: Box::new(rewrite_namespaced_calls(*body)),
        },
        Expr::YqAsWithOuter(b) => {
            let jq::YqAsWithOuter {
                expr,
                var,
                body,
                outer,
                outer_doc,
            } = *b;
            Expr::YqAsWithOuter(Box::new(jq::YqAsWithOuter {
                expr: rewrite_namespaced_calls(expr),
                var,
                body: rewrite_namespaced_calls(body),
                outer: rewrite_namespaced_calls(outer),
                outer_doc,
            }))
        }
        Expr::Reduce {
            input,
            patterns,
            init,
            update,
        } => Expr::Reduce {
            input: Box::new(rewrite_namespaced_calls(*input)),
            patterns: rewrite_namespaced_calls_in_patterns(patterns),
            init: Box::new(rewrite_namespaced_calls(*init)),
            update: Box::new(rewrite_namespaced_calls(*update)),
        },
        Expr::Foreach {
            input,
            patterns,
            init,
            update,
            extract,
        } => Expr::Foreach {
            input: Box::new(rewrite_namespaced_calls(*input)),
            patterns: rewrite_namespaced_calls_in_patterns(patterns),
            init: Box::new(rewrite_namespaced_calls(*init)),
            update: Box::new(rewrite_namespaced_calls(*update)),
            extract: extract.map(|e| Box::new(rewrite_namespaced_calls(*e))),
        },
        Expr::Limit { n, expr } => Expr::Limit {
            n: Box::new(rewrite_namespaced_calls(*n)),
            expr: Box::new(rewrite_namespaced_calls(*expr)),
        },
        Expr::FirstExpr(inner) => Expr::FirstExpr(Box::new(rewrite_namespaced_calls(*inner))),
        Expr::LastExpr(inner) => Expr::LastExpr(Box::new(rewrite_namespaced_calls(*inner))),
        Expr::NthExpr { n, expr } => Expr::NthExpr {
            n: Box::new(rewrite_namespaced_calls(*n)),
            expr: Box::new(rewrite_namespaced_calls(*expr)),
        },
        Expr::Until { cond, update } => Expr::Until {
            cond: Box::new(rewrite_namespaced_calls(*cond)),
            update: Box::new(rewrite_namespaced_calls(*update)),
        },
        Expr::While { cond, update } => Expr::While {
            cond: Box::new(rewrite_namespaced_calls(*cond)),
            update: Box::new(rewrite_namespaced_calls(*update)),
        },
        Expr::Repeat(inner) => Expr::Repeat(Box::new(rewrite_namespaced_calls(*inner))),
        Expr::Range { from, to, step } => Expr::Range {
            from: Box::new(rewrite_namespaced_calls(*from)),
            to: to.map(|e| Box::new(rewrite_namespaced_calls(*e))),
            step: step.map(|e| Box::new(rewrite_namespaced_calls(*e))),
        },
        Expr::AsPattern {
            expr,
            patterns,
            body,
        } => Expr::AsPattern {
            expr: Box::new(rewrite_namespaced_calls(*expr)),
            patterns: rewrite_namespaced_calls_in_patterns(patterns),
            body: Box::new(rewrite_namespaced_calls(*body)),
        },
        Expr::StringInterpolation(parts) => {
            let new_parts = parts
                .into_iter()
                .map(|part| match part {
                    jq::StringPart::Literal(s) => jq::StringPart::Literal(s),
                    jq::StringPart::Expr(e) => {
                        jq::StringPart::Expr(Box::new(rewrite_namespaced_calls(*e)))
                    }
                })
                .collect();
            Expr::StringInterpolation(new_parts)
        }
        // Assignment operators
        Expr::Assign { path, value } => Expr::Assign {
            path: Box::new(rewrite_namespaced_calls(*path)),
            value: Box::new(rewrite_namespaced_calls(*value)),
        },
        Expr::Update { path, filter } => Expr::Update {
            path: Box::new(rewrite_namespaced_calls(*path)),
            filter: Box::new(rewrite_namespaced_calls(*filter)),
        },
        Expr::CompoundAssign { op, path, value } => Expr::CompoundAssign {
            op,
            path: Box::new(rewrite_namespaced_calls(*path)),
            value: Box::new(rewrite_namespaced_calls(*value)),
        },
        Expr::AlternativeAssign { path, value } => Expr::AlternativeAssign {
            path: Box::new(rewrite_namespaced_calls(*path)),
            value: Box::new(rewrite_namespaced_calls(*value)),
        },
        // #798: yq-mode-only grammar (the parser never produces this in jq
        // mode, where namespaced calls/imports live), but still rewritten
        // for consistency with every other assignment-family variant above.
        // patchcov: coverage tolerate reason="unreachable: `try_parse_meta_op` only fires under `ParserMode::Yq` (src/jq/parser.rs), and `rewrite_namespaced_calls` is only reached via `ModuleProcessor::process_program`, which jq_runner's own jq-mode `run` is the sole caller of -- so a `MetaAssign` node can never reach this function (#798)"
        Expr::MetaAssign {
            target,
            slot,
            value,
            is_update,
        } => Expr::MetaAssign {
            target: Box::new(rewrite_namespaced_calls(*target)),
            slot,
            value: Box::new(rewrite_namespaced_calls(*value)),
            is_update,
        },
        // patchcov: coverage end
        // Label-break
        Expr::Label { name, body } => Expr::Label {
            name,
            body: Box::new(rewrite_namespaced_calls(*body)),
        },
        Expr::Break(name) => Expr::Break(name),
        // Both halves hold sub-expressions, so a namespaced call can appear in
        // either — `.[ns::f]` as much as `(ns::f)[0]`.
        Expr::IndexExpr { target, key } => Expr::IndexExpr {
            target: Box::new(rewrite_namespaced_calls(*target)),
            key: Box::new(rewrite_namespaced_calls(*key)),
        },
        // Same reasoning as `IndexExpr`: a namespaced call can appear in the
        // target or either bound — `.[ns::f():ns::g()]`.
        Expr::SliceExpr { target, start, end } => Expr::SliceExpr {
            target: Box::new(rewrite_namespaced_calls(*target)),
            start: start.map(|e| Box::new(rewrite_namespaced_calls(*e))),
            end: end.map(|e| Box::new(rewrite_namespaced_calls(*e))),
        },
        // A namespaced call can appear inside any of the 82
        // sub-expression-carrying builtins (`map(ns::f)`, `limit(1; ns::f)`,
        // `sub("a"; "b"; ns::f)`, ...) -- #1505. Without this arm, the
        // catch-all below returned `expr` unchanged, so a call nested this
        // way never got rewritten from `Expr::NamespacedCall` to
        // `Expr::FuncCall`, and evaluation failed with "module not loaded".
        // `map_builtin_subexprs` (`jq::walk`) is `builtin_kids`'s mapping
        // twin: exhaustive over every `Builtin` variant with no wildcard, so
        // a future variant that carries a sub-expression is a compile error
        // here until it's declared there, the same discipline this file's
        // own manual `Expr` recursion already follows above.
        //
        // A call to a namespace that was never actually `import`ed now
        // fails the same way in this position as it already did bare
        // (`nonexistent_ns::foo` outside any builtin) or piped -- rewritten
        // to `Expr::FuncCall` unconditionally, regardless of import status,
        // reporting "undefined function" from the general `FuncCall`
        // resolution path rather than `eval.rs`'s own `Expr::NamespacedCall`
        // arm's "module not loaded". Not a regression this fix introduces:
        // confirmed live that the bare/piped case already answered
        // "undefined function" before this change (`rewrite_namespaced_calls`
        // never checked import status anywhere), and that real jq's own
        // message for this shape is closer to "X/0 is not defined" (a
        // compile error) than to either succinctly wording -- this arm
        // brings the builtin-argument position in line with what every
        // other position already did, rather than diverging from it.
        Expr::Builtin(builtin) => Expr::Builtin(map_builtin_subexprs(&builtin, &mut |sub| {
            rewrite_namespaced_calls(sub.clone())
        })),
        // Expressions that don't contain sub-expressions - return as-is
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::ArrayKey(_)
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Literal(_)
        | Expr::Var(_)
        | Expr::TrackedVar(_)
        | Expr::DeferredVar(_)
        | Expr::Loc { .. }
        | Expr::Env
        | Expr::Not
        | Expr::Format(_) => expr,
    }
}

/// Extract function definitions from an expression, preserving parameters.
fn extract_func_defs(expr: &Expr) -> FuncDefList {
    let mut defs = Vec::new();

    fn extract_inner(expr: &Expr, defs: &mut FuncDefList) {
        if let Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } = expr
        {
            defs.push((name.clone(), params.clone(), (**body).clone()));
            extract_inner(then, defs);
        }
    }

    extract_inner(expr, &mut defs);
    defs
}

/// Output formatting configuration
#[derive(Clone)]
struct OutputConfig {
    compact: bool,
    raw_output: bool,
    join_output: bool,
    raw_output0: bool,
    ascii_output: bool,
    color_output: bool,
    color_scheme: ColorScheme,
    sort_keys: bool,
    indent_string: String,
    unbuffered: bool,
    seq: bool,
    /// The active output convention: whether a number literal is reformatted
    /// to jq's own spelling (`JqCompat`, the default) or echoed verbatim
    /// (`JqPreserveInput`, `--preserve-input`/`SUCCINCTLY_PRESERVE_INPUT=1`),
    /// and which tool's escape table strings go through.
    ///
    /// #2874: was `jq_compat: bool`, one layer below where `JsonConvention`
    /// was finally constructed — so the enum was built *late*, from the
    /// bool, and five other consumers each re-derived the same split from
    /// that bool instead. Computing it once here makes this the single
    /// source of truth every consumer reads, via
    /// [`JsonConvention::preserves_source_values`] /
    /// [`JsonConvention::uses_jq_escape_table`] rather than a raw
    /// two-variant pattern (#2209).
    ///
    /// This is jq mode, so it is never `Preserve` — that is yq's whole
    /// bundle, escape table included; see `JsonConvention`'s own doc comment.
    convention: JsonConvention,
}

impl OutputConfig {
    /// This config with `-C` off, for the one record [`drops_color_for_ascii_raw`] says jq writes uncolored (#6047).
    /// Cloned only when `-C`, `-a` and a raw string coincide, so no other record pays for it.
    fn without_color(&self) -> Self {
        Self {
            color_output: false,
            ..self.clone()
        }
    }

    /// `--indent 0` without a later `-c`: pretty output whose indent is empty, which jq 1.8 prints
    /// with its newlines and no indentation (jqlang/jq#3232, #7605); jq 1.7.1 printed it as `-c`.
    fn indents_by_zero(&self) -> bool {
        !self.compact && self.indent_string.is_empty()
    }

    fn from_args(args: &JqCommand) -> Self {
        let indent_string = if args.uses_tab_indent() {
            "\t".to_string()
        } else if let Some(n) = args.indent {
            " ".repeat(n as usize)
        } else if args.compact_output {
            String::new()
        } else {
            "  ".to_string() // Default: 2 spaces
        };

        // Priority is documented on `resolve_color`. Avoid `NO_COLOR` lookup and
        // `isatty(stdout)` when `-M` or `-C` explicitly decides color output.
        let color_choice = crate::cli::env_config::ColorChoice::from_flags(
            args.monochrome_output,
            args.color_output,
        );
        let color_output = match color_choice {
            crate::cli::env_config::ColorChoice::Never => false,
            crate::cli::env_config::ColorChoice::Always => true,
            crate::cli::env_config::ColorChoice::Auto => crate::cli::env_config::resolve_color(
                color_choice,
                crate::cli::env_config::no_color_from_env(),
                std::io::stdout().is_terminal(),
            ),
        };

        // Get color scheme from JQ_COLORS env var (or defaults)
        let color_scheme = ColorScheme::from_env();

        // Determine the output convention with priority:
        // 1. --preserve-input flag forces preserve (keep original formatting)
        // 2. SUCCINCTLY_PRESERVE_INPUT=1 env var does the same
        // 3. Default: jq-compatible formatting
        //
        // #2209: `JqPreserveInput`, never `Preserve` -- this is jq mode, and
        // `Preserve` is yq's whole bundle, escape table included. Selecting
        // that here made `--preserve-input` silently render strings through
        // yq's table on the cursor-streaming path, a divergence from real jq
        // that `--preserve-input` was never meant to cause (it is documented
        // to affect number spelling and duplicate keys only).
        let jq_compat = !args.preserve_input
            && !std::env::var("SUCCINCTLY_PRESERVE_INPUT")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let convention = if jq_compat {
            JsonConvention::JqCompat
        } else {
            JsonConvention::JqPreserveInput
        };

        Self {
            compact: args.compact_output,
            raw_output: args.raw_output || args.join_output || args.raw_output0,
            join_output: args.join_output,
            raw_output0: args.raw_output0,
            ascii_output: args.ascii_output,
            color_output,
            color_scheme,
            sort_keys: args.sort_keys,
            indent_string,
            unbuffered: args.unbuffered,
            seq: args.seq,
            convention,
        }
    }

    /// Returns true if raw identity output can be used (no formatting transformations needed).
    ///
    /// When this returns true for identity queries, we can output the original JSON bytes
    /// directly without parsing or materializing values, saving significant memory.
    fn can_use_raw_identity(&self) -> bool {
        // Raw output is safe when:
        // - Compact mode (output matches compact input format)
        // - No color (would need to inject ANSI codes)
        // - No sort_keys (would need to reorder object keys)
        // - No ascii_output (would need to escape non-ASCII)
        // - No raw_output (would strip quotes from strings)
        // - No seq mode (would need to add RS characters)
        // - Source-preserving convention (jq's own would need to reformat
        //   numbers like 4e4 → 4E+4)
        //
        // This only decides whether the *raw-echo path itself* is taken at
        // all -- DEL-escaping (#2985) is handled separately, inside
        // `write_identity_bytes`, once a document's actual bytes are known.
        // An earlier draft folded `&& !uses_jq_escape_table()` into this
        // function instead, which disabled the fast path for *every*
        // jq-mode document (not just DEL-bearing ones), since
        // `JqCompat`/`JqPreserveInput` are the only two conventions this
        // binary ever constructs -- caught by review as a 2.7x-4.8x
        // slowdown on ordinary input with no DEL at all.
        //
        // `--indent 0` is not compact (#7605): jq 1.8 prints its newlines
        // with no indentation, so it cannot take `-c`'s echo.
        self.compact
            && !self.color_output
            && !self.sort_keys
            && !self.ascii_output
            && !self.raw_output
            && !self.seq
            && self.convention.preserves_source_values()
    }

    /// Writes `json_bytes` on `can_use_raw_identity`'s fast path, escaping
    /// any raw DEL byte (`0x7f`) a jq-escape-table convention requires
    /// (#2985). `Preserve` (yq's own) never re-encodes DEL, so its
    /// documents always take the plain byte-for-byte write.
    ///
    /// This substitutes in place rather than falling back to the
    /// slower, validating write path when DEL is found: this whole path
    /// exists specifically for `--preserve-input`'s lenient, non-validating
    /// echo (e.g. a trailing comma still round-trips), and falling back to
    /// a real parse-and-reencode would make that leniency depend on
    /// whether an unrelated DEL byte happens to also be in the document --
    /// caught by review on the first draft, which did exactly that.
    fn write_identity_bytes(&self, out: &mut impl Write, json_bytes: &[u8]) -> std::io::Result<()> {
        if !self.convention.del_needs_escaping(json_bytes) {
            return out.write_all(json_bytes);
        }
        let mut rest = json_bytes;
        while let Some(pos) = rest.iter().position(|&b| b == 0x7f) {
            out.write_all(&rest[..pos])?;
            out.write_all(b"\\u007f")?;
            rest = &rest[pos + 1..];
        }
        out.write_all(rest)
    }
}

use std::borrow::Cow as PreparedCow;
use std::collections::hash_map::Entry;
use std::collections::HashMap;

mod object_fields;
use object_fields::*;

/// What `-e` keeps of an output a route has just written: whether it was truthy (#3009), which
/// is all the exit status reads of it (`jq_exit_code`, [`FinishedInputs`]).
///
/// Every route that writes its outputs through [`route_write_error`] records them here, once the
/// write has succeeded, so `-e` only observes the outputs: it materializes nothing, reports nothing
/// and cannot stop or continue a document differently from the run without it, as in jq, where
/// `-e` changes the exit status alone (#7757). The lazy route's `-e` used to materialize each result
/// before writing it, and on a fault report it and go on with the document, which printed the
/// outputs after the fault (`[2,]` under `.,1`) and raised on a string the run without `-e`
/// forwards (#5308). `truthy` is asked only under `-e`.
fn observe_exit_status(
    exit_status: bool,
    last_output: &mut Option<OwnedValue>,
    truthy: impl FnOnce() -> bool,
) {
    if exit_status {
        *last_output = Some(OwnedValue::Bool(truthy()));
    }
}

/// Determine the `-e`/`--exit-status` value for a raw JSON token emitted on the
/// identity fast path. Only the bare `null` and `false` literals are falsy; a
/// quoted `"false"`/`"null"` string or any number stays truthy.
fn identity_exit_status_value(json_bytes: &[u8]) -> OwnedValue {
    match trim_ascii_ws(json_bytes) {
        b"null" => OwnedValue::Null,
        b"false" => OwnedValue::Bool(false),
        _ => OwnedValue::Bool(true),
    }
}

/// A document the semi-index accepted that is not, in fact, valid JSON (#1194).
///
/// The printer's failures are otherwise all I/O, which `anyhow` carries to the
/// top and aborts on. This one is a *data* error and belongs in jq's own
/// diagnostic channel -- exit 5 through the [`ErrorSink`], with the rest of
/// the input stream still processed (#355). Giving it a distinct type lets the
/// single place that owns the sink tell the two apart by `downcast_ref`
/// instead of matching on message text.
/// Raise if a finished key walk ran out on an unpaired child (#1194).
///
/// `DistinctKeyCursors` records this as it walks, so asking costs a field
/// read rather than a second pass over the keys -- which matters, because
/// `keys_unsorted` over a 2 MB `wide` document is one of the workloads
/// `scripts/perf-guard.py` pins.
///
/// `doc_text` is the document the last key came from. It is `None` only when
/// the walk yielded nothing, and an object that yields no keys *and* ends
/// unpaired is `{invalid}` -- already refused before the opening bracket by
/// the `unpaired_tail` check, so this arm cannot be the one to report it.
///
/// Also checks [`DistinctKeyCursors::delimiter_fault`] (#1677), the sibling
/// fault the same walk can find: a missing/doubled `,`/`:`. Both share the
/// "ask only once the walk is done" contract -- this writer cannot rewind,
/// so either fault surfaces only here, potentially behind an
/// already-rendered partial `[`/array. Since #3265 that is rendered into
/// the record buffer, not stdout, so the raise leaves nothing behind.
///
/// #2261: also checks [`DistinctKeyCursors::trailing_gap_ok`] -- a trailing
/// stray `,` after the object's own real last key (`{"a":1,}`), same "ask
/// only once the walk is done" contract, same O(1) `next_sibling()` cost.
fn bail_if_keys_malformed<F: succinctly::jq::document::DocumentFields>(
    keys: &DistinctKeyCursors<F>,
    doc_text: Option<&[u8]>,
) -> Result<()> {
    match (
        (keys.is_malformed() || !keys.trailing_gap_ok(b'}')),
        doc_text,
    ) {
        (true, Some(text)) => {
            Err(MalformedJsonError::new(EvalError::malformed_json_text(text)).into())
        }
        _ => Ok(()),
    }
}

/// A malformed-document error travelling through an `anyhow::Result`, to be
/// `downcast` back out at the reporting boundary (#1194).
///
/// It carries the [`EvalError`]'s message and classification, not the
/// `EvalError` itself: `anyhow::Error` needs `Send + Sync`, and since #2999
/// `OwnedValue` holds `Rc`s, so an `EvalError` -- whose payload can be the
/// raw value of `error(v)` -- no longer is either. Every error that reaches
/// this wrapper today is a decode or nesting-depth failure the evaluator
/// raised itself, which never carries a value payload; should one ever
/// arrive, its payload is rendered into the message the way jq prints an
/// uncaught `error(v)` (the string itself, or the value's JSON), so nothing
/// is dropped -- only the payload's *type* is lost, so jq's `(not a string)`
/// suffix would not be appended on this route.
#[derive(Debug)]
pub struct MalformedJsonError {
    message: String,
    kind: Option<ErrorKind>,
    /// jq's own parse error for a slurped stream, and the source (an index into the command
    /// line's files) and line jq's parser stood on when it met it (#5555).
    stream_fault: Option<(usize, usize)>,
}

impl MalformedJsonError {
    /// Wrap `err` for the `anyhow` channel.
    pub fn new(err: EvalError) -> Self {
        let (message, kind) = match err.value {
            EvalErrorPayload::Kind(kind) => (err.message, Some(kind)),
            EvalErrorPayload::None => (err.message, None),
            EvalErrorPayload::Value(OwnedValue::String(text)) => (text.into_string(), None), // patchcov: coverage tolerate-line reason="unreachable by construction: every error this wrapper receives today is a decode or nesting-depth failure the evaluator raised itself, never error(v); kept so a future one is rendered rather than dropped (#2999)"
            EvalErrorPayload::Value(value) => (value.to_json(), None), // patchcov: coverage tolerate-line reason="see the arm above (#2999)"
        };
        Self {
            message,
            kind,
            stream_fault: None,
        }
    }

    /// This error worded by jq's parser, which met the fault in `source` at `line` (#5555).
    fn at_stream_fault(mut self, source: usize, line: usize) -> Self {
        self.stream_fault = Some((source, line));
        self
    }

    /// The [`EvalError`] this was built from.
    pub fn to_eval_error(&self) -> EvalError {
        EvalError {
            message: self.message.clone(),
            value: match self.kind {
                Some(kind) => EvalErrorPayload::Kind(kind),
                None => EvalErrorPayload::None,
            },
        }
    }
}

impl std::fmt::Display for MalformedJsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for MalformedJsonError {}

/// Adapter to use `std::io::Write` with `core::fmt::Write` methods, for the
/// M2 fast path's non-`LazySeq` writes (#1576) -- mirrors `yq_runner.rs`'s
/// local type, and keeps the write's own error, which `core::fmt::Error` cannot carry.
struct FmtWriter<W> {
    out: W,
    failed: Option<std::io::Error>,
}

impl<W> FmtWriter<W> {
    fn new(out: W) -> Self {
        Self { out, failed: None }
    }
}

impl<W: Write> core::fmt::Write for FmtWriter<W> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.out.write_all(s.as_bytes()).map_err(|e| {
            self.failed = Some(e);
            core::fmt::Error
        })
    }
}

/// What a formatted write that failed reports: the write's own error when it kept one, so a failed
/// write to standard output is jq's `writing output failed: <strerror>`, exit 2 (#7214, #7732),
/// and `write error` otherwise.
fn formatted_write_failure(failed: Option<std::io::Error>) -> anyhow::Error {
    match failed {
        Some(e) => anyhow::Error::new(e),
        None => anyhow::anyhow!("write error"),
    }
}

/// Write one result and route a failure into jq's own diagnostic
/// channel, or propagate it as a genuine I/O/internal failure -- the same
/// `MalformedJsonError`-downcast dance `run_jq`'s own result-emission
/// loops each used to hand-copy independently (code review, #1830: this
/// PR took that copy from 1 site to 5, so it earned the extraction it
/// didn't have before).
///
/// A malformed-document error (`#1194`, and now `#1830`'s NUL-content
/// check) is a data error, not an I/O one: it belongs in jq's diagnostic
/// channel (exit 5) rather than aborting the process through `anyhow`.
/// Returns `Ok(true)` when the caller's per-document loop should `break`
/// (stop emitting results for *this* document, but fall through to the
/// halt check and carry on with the rest of the stream, #355).
///
/// Both `write` and `at` are closures, not already-produced values (code
/// review, second pass): `write` receives `out` as its own parameter
/// rather than capturing it, avoiding the double-`&mut out` borrow a
/// plain `fn(...) -> Result<()>` argument alongside this function's own
/// use of `out` in the `flush_then_err` arm would hit; `at` is called at
/// most once, only in the (rare) error arm, so a caller whose location is
/// only cheap to resolve lazily (`ErrorAt::Live`'s `current_input_location`
/// read, or an `InputLocation` clone) no longer pays for it on every
/// successful write -- confirmed by three independent code-review
/// passes as a real per-result cost on the success path, not just the
/// error one.
fn route_write_error<W: Write>(
    sink: &mut ErrorSink,
    out: &mut W,
    at: impl FnOnce() -> InputLocation,
    write: impl FnOnce(&mut W) -> Result<()>,
) -> Result<bool> {
    match write(out) {
        Ok(()) => Ok(false),
        Err(e) => match e.downcast_ref::<MalformedJsonError>() {
            Some(malformed) => {
                let err = malformed.to_eval_error();
                sink.report(DiagStyle::Jq, &err, &at());
                Ok(true)
            }
            // Same reasoning as the `--validate` early return elsewhere
            // in this file (#1563): `out` can already hold buffered
            // output from earlier documents/files in this same run, and
            // a genuine (non-malformed-document) error here shouldn't
            // leave that relying on `Drop`'s own best-effort,
            // error-swallowing flush. `flush_then_err` (review of #1673)
            // keeps `e` as the reported error even if the flush also
            // fails, instead of the flush error silently displacing it.
            None => flush_then_err(out, e),
        },
    }
}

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

/// A parse error that ended a JSON input stream after a clean prefix of
/// documents (#2961): the error, and the `(source, line)` jq's marker names
/// once its parser has stopped there.
struct TrailingParseError {
    error: EvalError,
    source: u32,
    line: u64,
    /// A `--seq -s` warning jq raises only on the `next_input` call after
    /// the slurped array (#3201): the driver prints it as an ignored parse
    /// error, not an uncaught one, and it never costs exit 5. `input`/
    /// `inputs` still receive it as an error.
    seq_warning: bool,
    /// Reported as jq's main loop words a parse error, `jq: parse error: ...`, not as an error at an
    /// input (#6061).
    as_parse_error: bool,
}

/// What [`get_inputs`] read: every document, their locations, and -- when a
/// JSON input stream turned malformed partway -- the parse error that ended
/// it, to be raised only after the documents before it.
///
/// The fourth element is the parse errors documents follow, each with how many
/// documents come before it: a program using `input`/`inputs` sees jq resume
/// after a parse error at its next read (#4311). Empty on every other route,
/// which stops at the first parse error as jq's main loop does.
type Inputs = (
    Vec<OwnedValue>,
    InputLocations,
    Option<TrailingParseError>,
    Vec<(usize, TrailingParseError)>,
);

/// Get input values based on arguments.
/// Returns Err(i32) for validation failures (exit code), Ok(Err) for other errors.
///
/// #6480: when the last file named did not open, jq's reader ends at that file: the locations get
/// one more source past the files that opened, which names it.
fn get_inputs(
    args: &JqCommand,
    force_read_under_null_input: bool,
    track_eof: bool,
    open_failed: &mut bool,
    opened: &mut Vec<PathBuf>,
) -> std::result::Result<Result<Inputs>, i32> {
    let mut inputs = read_inputs(
        args,
        force_read_under_null_input,
        track_eof,
        open_failed,
        opened,
    );
    if let Ok(Ok((_, locations, ..))) = &mut inputs {
        take_unopened_tail(locations);
    }
    inputs
}

/// `producer`, with the end it finds replaced by the unopened last file's (#6480): a lazy route
/// settles its end from the last file that opened.
fn end_producer_at(end: Option<(u32, u64)>, mut producer: jq::InputProducer) -> jq::InputProducer {
    match end {
        None => producer,
        Some(end) => Box::new(move || match producer() {
            jq::ProducedInput::End(_) => jq::ProducedInput::End(Some(end)),
            produced => produced,
        }),
    }
}

/// `producer`, with its last item placed at a last file that did not open (#6480): the last
/// document at `document_end`, a value that completes only at the end of the input, and the last
/// parse error at `fault_end`, a fault at the end of the text. It reads one item ahead to know an
/// item is the last.
fn last_item_at(
    document_end: Option<(u32, u64)>,
    fault_end: Option<(u32, u64)>,
    mut producer: jq::InputProducer,
) -> jq::InputProducer {
    if document_end.is_none() && fault_end.is_none() {
        return producer;
    }
    let mut ahead: Option<jq::ProducedInput> = None;
    Box::new(move || {
        let item = ahead.take().unwrap_or_else(&mut producer);
        // Whether the item just read is the last: the next is the end. Asked only of an item that
        // would be placed.
        let mut is_last = |ahead: &mut Option<jq::ProducedInput>| {
            let next = producer();
            let last = matches!(next, jq::ProducedInput::End(_));
            *ahead = Some(next);
            last
        };
        match item {
            jq::ProducedInput::Document(value, source, line) => {
                let (source, line) = document_end
                    .filter(|_| is_last(&mut ahead))
                    .unwrap_or((source, line));
                jq::ProducedInput::Document(value, source, line)
            }
            // A text whose first fault is at its end holds no other, so a placed fault is the last.
            jq::ProducedInput::Error(error, at) => {
                let at = fault_end.filter(|_| is_last(&mut ahead)).unwrap_or(at);
                jq::ProducedInput::Error(error, at)
            }
            end => end,
        }
    })
}

/// The name of the last file named, when it did not open, among `failures` after `opened` files
/// that did (#6480). A directory last opened, and has its own source already.
fn unopened_tail_name(failures: &[(usize, InputFileOpenError)], opened: usize) -> Option<String> {
    failures
        .last()
        .filter(|(at, failure)| *at >= opened && !failure.is_directory())
        .map(|(_, failure)| input_display_name(&failure.path))
}

/// Gives `locations` the source of the last file named, when it did not open (#6480), unless an
/// earlier call took it: a slurp settles its value's location from it before it returns.
fn take_unopened_tail(locations: &mut InputLocations) {
    if let Some(name) = UNOPENED_TAIL_NAME.with(|tail| tail.borrow_mut().take()) {
        locations.end_at_unopened_tail(name);
        locations.last_value_at_tail = LAST_VALUE_AT_TAIL.with(|at| at.replace(false));
        locations.fault_at_tail = FAULT_AT_TAIL.with(|at| at.replace(false));
    }
}

/// The first fault of the JSON text the files `raws` make, as [`first_stream_fault`] says it, for
/// the modes that read a JSON text with its own parser: `-R`, `--seq`, `--stream`,
/// `--stream-errors`, DSV and `--validate` raise their own faults, or none. One definition for
/// [`fault_reaches_end`] and [`json_text_faults`].
fn json_text_first_fault(raws: &[Vec<u8>], args: &JqCommand) -> Option<(usize, bool)> {
    if args.raw_input
        || args.seq
        || args.stream
        || args.stream_errors
        || args.input_dsv.is_some()
        || args.validate
    {
        return None;
    }
    first_stream_fault(raws)
}

/// Whether the JSON text the files `raws` make faults somewhere (#6663). The reads of a program that
/// reads `input` meet each fault and go on past it, reaching the failures after it as they do, so
/// the hook places them, whatever the text's last token is. The up-front route cuts its report at
/// the first fault, which is right only for the main loop's own read of it, and that route is the
/// one a last value that completes only at its end (`2` of `1 }` and `2`) sends the run to.
fn json_text_faults(raws: &[Vec<u8>], args: &JqCommand) -> bool {
    json_text_first_fault(raws, args).is_some()
}

/// Whether the first fault of the JSON text the files `raws` make is at its end (#6480): `[1,`
/// waits for more, so jq's parser asks the reader past the last file before it gives up, and the
/// fault is raised there. `--seq` and the streaming readers raise their own faults.
fn fault_reaches_end(raws: &[Vec<u8>], args: &JqCommand) -> bool {
    matches!(json_text_first_fault(raws, args), Some((_, true)))
}

/// Whether the last value of the text the files `raws` make completes only at its end (#6480): a
/// bare number or literal in the last bytes (`12`, the `2` of `1\n2`), or under `-R` a last line
/// with no newline. jq's parser asks the reader for more before it knows the value is complete,
/// which sends the reader past the last file, so the value carries the position there. A string or
/// container ends on its own closing byte, and a text that faults first is a fault's to place.
/// `--seq` and the streaming readers place their values themselves, and `--validate` checks each
/// file on its own.
fn last_value_reaches_end(raws: &[Vec<u8>], args: &JqCommand) -> bool {
    last_value_reaches_end_past_faults(raws, args, false)
}

/// [`last_value_reaches_end`], where `past_faults` says the reads of the program go on past a fault
/// in the text (#6712), so a last value after one is placed at the end like any other.
fn last_value_reaches_end_past_faults(
    raws: &[Vec<u8>],
    args: &JqCommand,
    past_faults: bool,
) -> bool {
    if args.seq || args.stream || args.stream_errors || args.validate {
        return false;
    }
    if let Some(delimiter) = args.input_dsv {
        // #6669: a quote still open at the end of the last file with bytes leaves its one record
        // asking for more, and no file after it opened to join it (#6601), so the row is read at
        // the file that did not open, as `-R`'s last line with no newline is.
        return raws
            .iter()
            .rev()
            .find(|raw| !raw.is_empty())
            .is_some_and(|raw| {
                open_dsv_record_start(raw, dsv_config(delimiter).quote_char).is_some()
            });
    }
    let Some(last) = raws.iter().rev().find(|raw| !raw.is_empty()) else {
        return false;
    };
    !source_ends_cleanly(last, args)
        && (args.raw_input || past_faults || first_stream_fault(raws).is_none())
}

/// [`get_inputs`], up to the source for a last file that did not open.
fn read_inputs(
    args: &JqCommand,
    force_read_under_null_input: bool,
    track_eof: bool,
    open_failed: &mut bool,
    opened: &mut Vec<PathBuf>,
) -> std::result::Result<Result<Inputs>, i32> {
    // What an earlier read on this thread deferred for the queue and did not hand over is not
    // this read's (#5857): the call site that seeds the queue takes the first slot it finds.
    LAZY_JSON_INPUTS.with(|slot| *slot.borrow_mut() = None);
    LAZY_RAW_INPUTS.with(|slot| *slot.borrow_mut() = None);
    LAZY_RAW_WINDOWS.with(|slot| *slot.borrow_mut() = None);
    LAZY_STREAM_INPUTS.with(|slot| *slot.borrow_mut() = None);
    LAZY_SEQ_INPUTS.with(|slot| *slot.borrow_mut() = None);
    LAZY_SEQ_WALKS.with(|slot| *slot.borrow_mut() = None);
    defer_open_failures(Vec::new(), false);
    RAW_OPEN_FAILURES_POSSIBLE.with(|possible| possible.set(false));
    LAZY_OPEN_FAILED.with(|seen| seen.set(false));
    SLURP_DIRECTORY_READ.with(|slurp| slurp.set(false));
    LAST_DIRECTORY_READ.with(|read| read.set(false));
    SLURP_READ_SEEN.with(|seen| seen.set(false));
    BROKEN_MARK_STREAM.with(|broken| broken.set(false));
    UNOPENED_TAIL_NAME.with(|tail| *tail.borrow_mut() = None);
    LAST_VALUE_AT_TAIL.with(|at| at.set(false));
    FAULT_AT_TAIL.with(|at| at.set(false));
    // Null input mode: use null as the single input -- unless the filter
    // itself uses `input`/`inputs`/`input_line_number` (#723), in which case
    // the caller passes `force_read_under_null_input: true` to fall through
    // to the real read below instead: `-n` makes the top-level `.` null, but
    // `input`/`inputs` must still see the real stdin/files (`jq -n 'reduce
    // inputs as $x (0;.+$x)'` is jq's own idiomatic streaming-aggregation
    // pattern, oracle-confirmed). The caller is responsible for still
    // presenting `.` as `null` to the filter itself in that case -- this
    // function only controls what gets *read*, not what the top-level
    // invocation's input value is.
    if args.null_input && !force_read_under_null_input {
        // jq prints `(at <unknown>)` under -n: there is no input to point at.
        return Ok(Ok((
            vec![OwnedValue::Null],
            InputLocations::unknown(),
            None,
            Vec::new(),
        )));
    }

    // Get input files
    let files = get_input_files(args);
    // Shared by the open-failure deferral, `seq_warnings_apply` below, the `-n`-forced-read
    // fallback just after it, and the `build_seq_values` gate further down -- one definition rather
    // than hand-copies of the same shape, so a future change to it can't desynchronize them
    // (CLAUDE.md: "Duplicated predicates diverge silently").
    let seq_stream_shape = args.seq && !args.raw_input && args.input_dsv.is_none();
    // #6584: whether the `--seq` readers place each read where jq's reader stands when it completes
    // it, a fault included: their positions follow the reader into the next file, and a last file
    // that did not open is a source of their own (below, #6588). A slurp reads every file first.
    let mut seq_readers_place_reads = false;

    // #5498: a program that asks for the `--stream` events as it goes reads them from the files a
    // chunk at a time, as jq does, and not from their bytes read whole first.
    if stream_read_in_chunks(args, track_eof) {
        let (files, readers, unopened_tail, tail_is_source) = match open_chunked_inputs(&files) {
            Ok(opened_inputs) => opened_inputs,
            Err(e) => return Ok(Err(e)),
        };
        opened.clone_from(&files);
        let locations =
            InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
        // #6531: a last file that did not open is one source more, which `get_inputs` names after
        // this read returns, and the stream ends at it.
        let tail_source = tail_is_source && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some());
        let mut tags: Vec<Option<usize>> = if files.is_empty() {
            vec![None]
        } else {
            (0..files.len()).map(Some).collect()
        };
        if tail_source {
            tags.push(Some(files.len()));
        }
        // #8114: `--seq` reads with the streaming parser in its record-sequence mode. A fault is
        // raised to the program's `input` as under `--stream`, and the main loop warns of one it
        // pops and reads on (`seq_stream_warns`); under `--stream-errors` it is an event.
        if args.seq {
            window::note_route("seq-stream");
        }
        LAZY_STREAM_INPUTS.with(|slot| {
            *slot.borrow_mut() = Some(LazyStreamInputs {
                last_source: u32::try_from(
                    (locations.files().len() + usize::from(tail_source)).saturating_sub(1),
                )
                .unwrap_or(u32::MAX),
                files: tags,
                reader: crate::cli::jq_stream_errors::Reader::from_source_in(
                    Box::new(
                        crate::cli::jq_stream_errors::ChunkedSources::new(readers)
                            .with_tail(unopened_tail, tail_is_source),
                    ),
                    reader_model::ReadMode { seq: args.seq },
                ),
                raise_errors: !args.stream_errors,
            });
        });
        return Ok(Ok((Vec::new(), locations, None, Vec::new())));
    }

    // #7023: `-R` over a lone regular file reads its lines a window at a time, as the plain route
    // reads its documents; #7024: so does `-R` over standard input, and over several regular files,
    // each a window at a time and in turn. Anything the gate turns down is read whole below.
    if let Some(sources) = raw_windowed_sources(args, &files) {
        window::note_route("raw");
        let mut windows: Vec<Option<window::LineWindows>> = sources
            .into_iter()
            .map(|(reader, len, front)| {
                Some(window::LineWindows::new(
                    reader,
                    len,
                    lazy_window_bytes(),
                    front,
                ))
            })
            .collect();
        // The first file's first window now, as for one file; the others when the lines get there.
        let first = windows[0]
            .as_mut()
            .and_then(|first| first.next_window(None, report_input_read_failure))
            .map(raw_window_text)
            .unwrap_or_default();
        let mut texts = vec![(0, first)];
        texts.extend((1..windows.len()).map(|at| {
            let tag = u32::try_from(at).expect("a source for each file named");
            (tag, String::new())
        }));
        opened.clone_from(&files);
        let mut locations =
            InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
        // How the stream ends is settled when the producer gets there, from the lines it counted.
        locations.eof_tail = track_eof.then_some(EofTail {
            newlines: 0,
            unknown: true,
        });
        LAZY_RAW_INPUTS.with(|slot| *slot.borrow_mut() = Some(texts));
        LAZY_RAW_WINDOWS.with(|slot| *slot.borrow_mut() = Some(windows));
        return Ok(Ok((Vec::new(), locations, None, Vec::new())));
    }

    // #7024: several regular files a program reading `input`/`inputs` reads are each a lazy source
    // read a window at a time, in turn, as the lone source past its front is (#7023). The producer reads
    // a file when it gets to it, and a fault, or a number or literal a file ends in, hands the rest of
    // the stream to the eager reader there, which reads what is left of the files whole
    // ([`hand_off_later_sources`]). Anything the gate turns down is read whole below.
    if let Some(windows) = several_lazy_windowed_files(args, track_eof, &files) {
        window::note_route("inputs");
        #[cfg(test)]
        SEVERAL_WINDOWED_STARTS.with(|n| n.set(n.get() + 1));
        let sources = windows
            .into_iter()
            .map(|(windows, lead)| (String::new(), Vec::new(), LazyRest { windows }, lead))
            .collect();
        return Ok(Ok(defer_windowed_lazy_sources(&files, opened, sources)));
    }

    // #6451: a lone source the lazy route reads starts on the front of it, so the first document
    // does not wait for the whole file to be read and checked; the rest is read when the scan gets
    // there. A source the route turns down on that front is read whole here and goes on below.
    let mut read_whole: Option<Vec<u8>> = None;
    if lone_lazy_read(args, track_eof, &files) {
        match lone_lazy_start(&files) {
            Ok(LoneStart::Lazy {
                text,
                spans,
                rest,
                lead,
                lossy,
            }) => {
                #[cfg(test)]
                LONE_FRONT_STARTS.with(|n| n.set(n.get() + 1));
                let sources = vec![(text, spans, rest, lead)];
                let inputs = defer_windowed_lazy_sources(&files, opened, sources);
                if let Some(lossy) = lossy {
                    mark_lazy_lossy(lossy);
                }
                return Ok(Ok(inputs));
            }
            Ok(LoneStart::Read(bytes)) => read_whole = Some(bytes),
            Ok(LoneStart::BrokenMark(front)) => {
                opened.clone_from(&files);
                let tag = (!files.is_empty()).then_some(0);
                return Ok(Ok(model_read::read_whole_as_read(&[(tag, front)], &files)));
            }
            Ok(LoneStart::Declined) => {}
            // patchcov: coverage tolerate-line reason="untestable: stdin failing part-way"
            Err(e) => return Ok(Err(e)),
        }
    }

    // #7775: a `--seq` stream the `input` queue reads is walked as it is read, so a program that reads
    // its first records reads only the bytes they are in, as jq does: every value, fault and place is
    // the whole walk's. Anything the gate turns down is read whole below.
    if let Some(sources) = walked_seq_sources(args, track_eof, &files) {
        opened.clone_from(&files);
        let mut locations = InputLocations::new(input_names(&files));
        // How the stream ends is settled when the producer gets there.
        locations.eof_tail = Some(EofTail {
            newlines: 0,
            unknown: true,
        });
        LAZY_SEQ_WALKS.with(|slot| *slot.borrow_mut() = Some(WalkedSeqInputs::new(sources)));
        window::note_route("seq-walk");
        return Ok(Ok((Vec::new(), locations, None, Vec::new())));
    }

    // Collect raw input from files or stdin. Read as bytes and decode below
    // rather than through `read_to_string`, which refused the whole input on
    // a stray byte and reported it as a *read* failure when the read had in
    // fact succeeded (#1247).
    //
    // `files` is then the ones that opened (#5472): every source index below is a position in
    // it, and the `InputLocations` built from it, so a file that did not open takes no index.
    // A main input `read_file_bytes` couldn't open is jq's own exit-2 usage error (#3098),
    // reported here and left out; `opened` hands the caller the names that remain.
    // #6004: a file that would not open after the last one that did is read after it, so the
    // stream does not end where the last opened file does.
    let mut unopened_tail = false;
    // #7718: whether the last file is a directory, whose failed read jq 1.7.1 took for the last
    // refill, as for a file that did not open. jq 1.8.2 reads once more there (and says `Is a
    // directory`), which #7607 leaves to jq 1.7.1, so `--seq --stream` keeps 1.7.1's refills then.
    // (`any_open_failure` may not count it: a directory opens.)
    let mut last_is_directory = false;
    // #6620: the walk `seq_plain_json_inputs` made of this stream, with whether it recorded faults and
    // the length of the bytes it walked, when this read is of the same source.
    let mut handed: Option<HandedWalk> = None;
    // #6481: whether any input file failed to open, in the middle of the list or at its end.
    let mut any_open_failure = false;
    // #6589: the open failures a `--seq -s` read reports among its warnings, as jq's reader reaches
    // them ([`seq_slurp_places_failures`]).
    let mut held_open_failures: std::collections::VecDeque<(usize, InputFileOpenError)> =
        std::collections::VecDeque::new();
    // Whether a last directory was left to the read that reaches it (#6604): it fails the run
    // whether or not a read does, but only once the warnings have been placed among the others.
    let mut seq_directory_deferred = false;
    // #6591, #6676: whether a `--seq --stream -s` run holds its open failures to place them among
    // the warnings, as `--seq -s` does ([`seq_slurp_places_failures`]).
    let mut seq_stream_places_failures = false;
    // #6646, #6725: `--stream-errors` and `--seq --stream` read the text as one stream through jq's
    // streaming parser, which reads a file that did not open as an empty read. Not `--stream` alone
    // (read as JSON documents, #6680 for its chunked reader).
    // #6730: so does a slurp by the streaming parser (`-s --stream`, `-s --stream-errors`): each file
    // that did not open is one more read of the stream, an empty one, and the fault a token left open
    // across files ends in comes with the read of the last, not of the first.
    // #6773: so does `--seq -s --stream-errors` ([`seq_slurp_by_stream_errors`]).
    let failed_as_sources = (((plain_stream_errors(args) || seq_by_stream_reader(args))
        && !args.slurp)
        || slurp_by_stream_parser(args)
        || seq_slurp_by_stream_errors(args))
        && !args.validate;
    let (files, mut raw_bytes): OpenedInputs = if let Some(bytes) = read_whole {
        // Stdin is the one source with no file index.
        let tag = (!files.is_empty()).then_some(0);
        (files, vec![(tag, bytes)])
    } else if files.is_empty() {
        let pushed_back = STDIN_PUSHBACK.with(|slot| slot.borrow().is_some());
        match read_stdin_bytes() {
            Ok(b) => {
                if pushed_back && seq_stream_shape && !args.slurp {
                    take_seq_preread(PrereadSource::Stdin(&b), &mut handed);
                }
                (files, vec![(None, b)])
            }
            Err(e) => return Ok(Err(e)),
        }
    } else {
        let preread = (seq_stream_shape && !args.slurp)
            .then(|| take_seq_preread(PrereadSource::Files(&files), &mut handed))
            .flatten()
            .or_else(|| take_named_pushback(&files));
        let (files, raws, failures) = match preread {
            Some(prepared) => prepared,
            None => read_input_files(&files, failed_as_sources, stops_at_broken_mark(args)),
        };
        unopened_tail = failures.iter().any(|&(at, _)| at >= files.len());
        last_is_directory = ends_in_last_directory(&failures);
        if let Some(name) = unopened_tail_name(&failures, files.len()) {
            UNOPENED_TAIL_NAME.with(|tail| *tail.borrow_mut() = Some(name));
            LAST_VALUE_AT_TAIL.with(|at| {
                at.set(last_value_reaches_end_past_faults(
                    &raws,
                    args,
                    args.null_input || track_eof,
                ));
            });
            FAULT_AT_TAIL.with(|at| at.set(fault_reaches_end(&raws, args)));
        }
        any_open_failure = !failures.is_empty();
        if let Some(first) = failures.first() {
            let (at, failure) = (first.0, &first.1);
            // #6646: the main loop ends at the read of a directory that delivers the closer the file
            // before it held back, so a directory in the middle is the read it stops at; its
            // message is placed past it, where the reader moves on.
            // #6730: a slurp by the streaming parser reads a last directory in the call that closes
            // its array, so the loop has stopped by the time it would read what follows.
            // So does `--seq -s --stream-errors`, whose fault is an event of the stream as well.
            let held_back_at_directory = (failed_as_sources
                && (failure.kind == InputFileErrorKind::Directory { last: false }
                    || (slurp_by_stream_parser(args)
                        && failure.kind == InputFileErrorKind::Directory { last: true })))
                || (seq_slurp_by_stream_errors(args)
                    && failure.kind == InputFileErrorKind::Directory { last: true })
                // #6761: a last directory is read where it delivers the closer the file before it
                // held back, as one in the middle is: the loop stops there, short of a fault at the
                // end of the text.
                || (failed_as_sources
                    && seq_by_stream_reader(args)
                    && failure.kind == InputFileErrorKind::Directory { last: true })
                // #6732: and so does a last directory that takes the read delivering a closer the
                // file before it held back: the fault a token left open across files ends the text
                // in is then for the program's own reads, not the loop's.
                || (failed_as_sources
                    && plain_stream_errors(args)
                    && failure.kind == InputFileErrorKind::Directory { last: true }
                    && held_back_closer_before(args, &raws, &failures[0]));
            note_open_failure_at(at.saturating_sub(usize::from(held_back_at_directory)));
        }
        // #6475: under `-n` the program asks for each file as it goes, and says what it cannot
        // open when its read gets there. A slurp reads them all first, and so does a text that
        // does not end where a value does: its last token completes only at the end of the file,
        // which sends jq's reader on to the next one.
        // #6480: past the last file that opened, the read of a last value that completes only at
        // the end is placed at the missing file, so it reports what it reached itself.
        let last_value_at_tail = LAST_VALUE_AT_TAIL.with(std::cell::Cell::get);
        // #6602: `-R` needs no such test: a line that runs to the end of its file is read whole
        // from the next file, so the value carries that file's source index and the hook reports
        // the failure between them when a read of that line reaches it, not before. A read that
        // stops on an earlier line never gets there, as in jq. `--stream` and `--stream-errors`
        // place that tail themselves and keep the test.
        let raw_lines_read_whole = args.raw_input && !args.stream && !args.stream_errors;
        // A last failure that is not a source of its own (a directory) is reported by a read past
        // the end, which a fault raised first never makes: that stream keeps #6586's rule below.
        let unplaced_tail = failures.last().is_some_and(|&(at, _)| at >= files.len())
            && unopened_tail_name(&failures, files.len()).is_none();
        seq_readers_place_reads = seq_stream_shape && !args.slurp && !unplaced_tail;
        // #6643: a directory last beside a stream the `--seq` reader finds faults in: each fault says
        // whether it is at the end, for the hook to place the directory's read by (see
        // `SEQ_FAULT_ENDS`). Only the reader of the queue, which delivers them in this order.
        // #6661: `--seq --stream` and `--seq --stream-errors` take it too. The flags come from the
        // plain `--seq` walk, whose faults are not always the stream reader's (`12` at a record's
        // end is a fault there and the event `[[],12]` here), so a flag the reader never pops is
        // harmless but a fault only the walk sees, ahead of one at the end, would pop the wrong
        // one; `tests/jq_cli/i6661.rs` pins that shape.
        let seq_fault_ends_of_stream = if (args.null_input || track_eof)
            && !args.slurp
            && args.seq
            && !args.raw_input
            && args.input_dsv.is_none()
            && any_open_failure
            && unplaced_tail
        {
            seq_fault_ends(&raws, unopened_tail)
        } else {
            Vec::new()
        };
        // #6643: the reader's own faults stand in for the JSON text's rule of where a value ends: a
        // number at the end of the last file is the fault `Potentially truncated top-level numeric
        // value at EOF`, which the hook places by the fault's own read.
        // #6663: a JSON text that faults counts as ending cleanly too. Where its last token
        // completes is then the fault's to place along with the failures around it: the reads that
        // meet each fault go on past it, and the up-front route would stop at the first.
        // #7176: with no file that failed to open there is nothing to place (`all` over no failure is
        // true below), and `json_text_faults` is a walk of jq's parser model over every byte of
        // every file, so it is not asked.
        let ends_cleanly = failures.is_empty()
            || raw_lines_read_whole
            || !seq_fault_ends_of_stream.is_empty()
            || seq_readers_place_reads
            || json_text_faults(&raws, args)
            // #6732: `--stream-errors` places a program's reads of `input` the same way, so the
            // reads reach what the file before a failure left open, and a program that halts first
            // never does.
            || (plain_stream_errors(args) && track_eof)
            || failures.iter().all(|&(at, ref failure)| {
                // #6615: the reads place a directory given last ([`reach_last_directory`]).
                failure.is_last_directory()
                    // The last file with bytes before it: an empty one between sends the reader on
                    // too.
                    || (last_value_at_tail && at >= raws.len())
                    // #6657: under `-n` the program asks for each file as it goes. A failure with a
                    // file that opened after it is met by the read of the value that spans them
                    // (the last value of the file before it, which completes only in the next one),
                    // and a program that stops before that value never makes the read. So the
                    // reads place it, and only a failure at the tail (past every file that opened)
                    // still depends on how the last value ends, in the rule below.
                    // #6708: so does a program that reads `input` without `-n`, whose main loop
                    // reads the first value and stops one value past a failure.
                    || ((args.null_input || track_eof) && at < raws.len())
                    || raws
                        .iter()
                        .take(at)
                        .rev()
                        .find(|raw| !raw.is_empty())
                        .is_none_or(|raw| source_ends_cleanly(raw, args))
            });
        // #6525: so does a program that reads `input` without `-n`, whose main loop reads the first
        // file before the program does and stops one value past a failure. Every route that reads
        // `input` seeds the queue the hook reports from.
        // #6555, #6584: `-R` reads the lines of a `--seq` stream with its own reader, as it reads
        // any text, and the `--seq` readers place each read where the reader stands, a fault
        // included, so their reads reach the failures as a JSON stream's do. A stream they cannot
        // place the reads of is deferred only when it reads without a fault, as a JSON stream's
        // values are placed then; with nothing to report the walk is not worth its copy of the text.
        if (args.null_input || track_eof)
            && !args.slurp
            // #6585: `--input-dsv` reads its records through the queue the hook reports from; with
            // `--seq` it keeps the up-front route.
            && (args.input_dsv.is_none() || !args.seq)
            && (!args.seq
                || args.raw_input
                || seq_readers_place_reads
                || (any_open_failure
                    // #6610: a directory last is read only by a read past the end, which a fault
                    // before the end stops the program ahead of: jq's exit status is that fault's.
                    // A fault at the end is raised by that same read, which reaches the directory.
                    // #6643: the reader's faults are told apart one by one, for the reads of the
                    // queue; the streaming readers keep the rule of faults all before the end.
                    // #6588: the streaming readers (`read_seq`) still end the stream at the
                    // final buffer of the last file that opened (#6591), so for them an unopened
                    // file after it does not change what the walk calls clean.
                    && (seq_text_reads_clean(&raws, unopened_tail && !seq_by_stream_reader(args))
                        || !seq_fault_ends_of_stream.is_empty()
                        || (unplaced_tail
                            && seq_by_stream_reader(args)
                            && seq_faults_all_before_end(&raws, false)))))
            && ends_cleanly
        {
            // The `--seq` readers place their own faults: the JSON text's fault is not theirs.
            // A JSON text's fault; DSV reads no JSON, so none ends its text (#6585).
            // #7176: where the text's fault is only matters to a failure it places, so a run with no
            // failure does not walk the files for it.
            let fault_ends_text = !failures.is_empty()
                && args.input_dsv.is_none()
                && !seq_readers_place_reads
                && matches!(first_stream_fault(&raws), Some((_, true)));
            defer_open_failures(failures, fault_ends_text);
            SEQ_FAULT_ENDS.with(|ends| *ends.borrow_mut() = seq_fault_ends_of_stream.into());
        } else {
            // #6522: only the main loop reads, one value at a time, when nothing asks for more.
            let main_loop_only = !args.null_input
                && !args.slurp
                && (!track_eof || (args.seq && !PROGRAM_READS_INPUTS.with(std::cell::Cell::get)));
            let reached = open_failures_reached(&failures, &raws, args, main_loop_only).len();
            // The first fault of a `-n` slurp's text, which decides how its reads place the
            // failures (#6671): the slurp hands them the fault and then the array.
            // #7176: and only a failure it places makes it worth the walk.
            let slurp_fault = (args.slurp && args.null_input && !failures.is_empty())
                .then(|| first_stream_fault(&raws))
                .flatten();
            let text_faults = slurp_fault.is_some();
            if main_loop_only
                && (args.raw_input
                    || args.input_dsv.is_some()
                    || stream_errors_main_loop_places_failures(args, &failures[..reached], &raws))
                && !args.validate
            {
                // #6531: `-R`'s main loop reports a file when the line it reads comes from past it,
                // after the lines before. #6585: and `--input-dsv`'s, for a record. #6683: and
                // `--stream-errors`', which a program that halts first never reaches past.
                let mut failures = failures;
                failures.truncate(reached);
                defer_open_failures(failures, false);
            } else if fault_leaves_failures_to_reads(args, &failures, reached, text_faults) {
                // #6625: a `-n` run over a text that faults hands the fault to the first read
                // and then goes on: jq's reader reaches what follows the fault on the reads after
                // it, and a program that stops at the fault never does. So the failures past it
                // are for those reads to place, a last directory included (#6615).
                let fault_ends_text = matches!(slurp_fault, Some((_, true)));
                defer_open_failures(failures, fault_ends_text);
            } else if args.slurp && args.null_input && seq_by_stream_reader(args) {
                // #6676: under `-n` the program's `input` reads the stream, a fault it meets stops
                // the program before the failures after it, and a failure counts when a read
                // reaches the file, as for the stream that is not read by the stream reader. A
                // program that names `input` and never makes the read reports nothing.
                defer_open_failures(failures, false);
            } else if seq_stream_slurp_places_failures(args) {
                // #6676: a slurp reads them all in its first call, and every failure, a last
                // directory included, is held for the stream reader's warnings to place.
                held_open_failures = failures.into();
                seq_stream_places_failures = true;
            } else if args.slurp
                && (args.null_input || track_eof)
                && !seq_slurp_places_failures(args)
                // #6599: `--seq -s -n` defers every failure, a last directory included.
                && !seq_slurp_defers_failures(args)
                && ends_in_last_directory(&failures[..reached])
            {
                // #6604: a slurp that reads `input` asks for one more input after the array, and
                // jq's reader reads the directory then, so the read that finds the stream at its
                // end says `Is a directory`. A program that never makes that read does not.
                let mut failures = failures;
                failures.truncate(reached);
                let directory = failures.split_off(reached - 1);
                report_open_failures(&failures, open_failed);
                // It fails the run whether or not a read reaches it.
                *open_failed = true;
                leave_last_directory_to_slurp_read(directory);
            } else if seq_slurp_places_failures(args) {
                let mut failures = failures;
                // #6604, as above: a last directory is read by the extra input a program that
                // reads `input` asks for after the array, so it is left to that read. A stream the
                // `--seq` reader warns of at its end has no such read: the warning is raised by the
                // read that has been through the directory, and jq's main loop stops there with the
                // array lost (#6676).
                if track_eof
                    && ends_in_last_directory(&failures)
                    && !seq_fault_ends(&raws, unopened_tail)
                        .last()
                        .copied()
                        .unwrap_or(false)
                {
                    let directory = failures.split_off(failures.len() - 1);
                    leave_last_directory_to_slurp_read(directory);
                    seq_directory_deferred = true;
                }
                held_open_failures = failures.into();
            } else if seq_slurp_defers_failures(args) {
                // #6599: under `-n` nothing prints while the stream is read: the program's `input`
                // reads it, and a failure is for the read that reaches the file (a fault met
                // before it stops the program first). A last directory is read by the extra
                // `input` the array's read makes way for (#6604), as the plain slurp's is.
                defer_open_failures(failures, false);
                // #6676: each fault the slurp hands out says whether it is at the end, as for a
                // stream that is not slurped (#6643).
                SEQ_FAULT_ENDS.with(|ends| {
                    *ends.borrow_mut() = seq_fault_ends(&raws, unopened_tail).into();
                });
            } else if last_directory_left_to_reads(args, track_eof, &failures, reached) {
                // #6625: an earlier failure sent the run up front, which reports every failure
                // at once. The directory given last is still the reads' to place (#6615): jq says
                // `Is a directory` for it on the program's next read after the one that reaches
                // it, as it does with nothing before it, and the failures before it are said as
                // the reader moves past them, which this route already does.
                let mut failures = failures;
                let directory = failures.split_off(failures.len() - 1);
                report_open_failures(&failures, open_failed);
                let fault_ends_text = matches!(first_stream_fault(&raws), Some((_, true)));
                defer_open_failures(directory, fault_ends_text);
            } else if main_loop_only
                && failed_as_sources
                // #6755: every file may have opened, which leaves nothing to index.
                && failures.first().is_some_and(|first| {
                    matches!(first.1.kind, InputFileErrorKind::Directory { last: false })
                        && held_back_closer_before(args, &raws, first)
                })
            {
                // #6646: the main loop ends at the read of a directory that delivers the held-back
                // closer, which counts the failure and says nothing: the message comes on the
                // read after it, which is never made.
                *open_failed = true;
            } else {
                report_open_failures(&failures[..reached], open_failed);
            }
        }
        let mut raws: Vec<(Option<usize>, Vec<u8>)> = raws
            .into_iter()
            .enumerate()
            .map(|(idx, raw)| (Some(idx), raw))
            .collect();
        // #6646: a last file that did not open is the read the stream ends at, which a bare token
        // at the end of the file before it completes in: a source with no bytes of its own.
        if failed_as_sources && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some()) {
            raws.push((Some(files.len()), Vec::new()));
        }
        (files, raws)
    };
    opened.clone_from(&files);

    // JSON input mode is the only mode that runs the strict validator at all
    // -- `-R`, `--seq` and DSV never do, and must not start now.
    let json_input_mode = args.input_dsv.is_none() && !args.raw_input && !args.seq;
    // #6115: `--seq` with `--stream` or `--stream-errors` reads with jq's streaming parser in its
    // record-sequence mode: the program reads the events a record produces, not its document.
    let seq_by_stream_reader = seq_by_stream_reader(args);
    // #5498: plain `--stream`, under `-n`, reads the way `--stream-errors` does (jq's streaming
    // parser, which carries a token over a file boundary itself) and raises each fault as the
    // error jq raises; the rest of `--stream` keeps its own route for now.
    // `-s` (#5498) reads the same way, whether or not the program reads `input`: the array holds
    // the events, and the first fault is the error jq raises.
    let stream_by_reader =
        json_input_mode && args.stream && !args.stream_errors && (track_eof || args.slurp);
    // ADR-0033 step 5 (#7987): a plain JSON stream this route reads enters jq's reader model on a
    // trigger ([`model_read`]). Not under `--slurp`, `--stream` or `--stream-errors`, whose readers
    // are later steps', nor with a file that did not open, whose report the reads place.
    let model_route = json_input_mode
        && reads_plain_json(args)
        && !args.stream
        && !args.stream_errors
        && !args.slurp
        && track_eof
        && !any_open_failure
        && !unopened_tail
        && handed.is_none();
    // The triggers known before anything is read as JSON: a mark that is not whole, and several
    // sources not all UTF-8 (never read lazily). The model reads the whole input, as it was read.
    // (No closure is added to this function for the model: the link order names them by number.)
    let sources_utf8 = if model_route {
        model_read::sources_utf8(&raw_bytes)
    } else {
        None
    };
    if model_route && model_read::read_whole_on_trigger(&raw_bytes, sources_utf8) {
        return Ok(Ok(model_read::read_whole_as_read(&raw_bytes, &files)));
    }
    // What the model needs of the sources as read, should the loop below meet a trigger.
    let model_sources = model_read::SourcesAsRead::of(model_route, &raw_bytes);
    // `--seq` keeps the mark: its reader removes it as jq's does, and reacts to one that breaks off.
    // So does the stream reader (#7987, step 9b): the reader model matches the mark itself, its
    // share of the first read included.
    let stream_reader_reads = json_input_mode && (args.stream_errors || stream_by_reader);
    let bom_cuts = if json_input_mode && !stream_reader_reads {
        // #5291: jq skips a BOM at the start of its input.
        strip_leading_json_bom(raw_bytes.iter_mut().map(|(_, raw)| raw))
    } else {
        Vec::new()
    };
    // #7863: the plain reader (`--stream` has its own, #7603) that meets a mark broken off at the
    // front of the stream is in jq's fault for good, whichever source it breaks off in.
    if json_input_mode
        && reads_plain_json(args)
        && !args.stream
        && !args.stream_errors
        && bom_cuts.iter().all(|&cut| cut == 0)
    {
        let mut mark = crate::cli::front_matter::StreamBomMatch::default();
        let broken = raw_bytes.iter().any(|(_, raw)| mark.breaks_in(raw));
        BROKEN_MARK_STREAM.with(|flag| flag.set(broken));
    }
    // #4305: jq reads every input file as one byte stream, so a token still open at the end of
    // a file continues in the next one.
    // `--validate` is strict per file (an empty file is rejected too), so it reads the files as
    // written.
    // #5857: several files the lazy route may take, when every one is UTF-8 and `--validate` (strict
    // per file) is off. #6455: their stitch waits for the route to turn the stream down or hand its
    // rest to the eager reader, so a program that stops early does not scan every file but the last
    // whole: the files before the one a scan reaches are clean, with nothing open for the next.
    // The model's route asked it above, before the mark was cut, which changes no answer there: a
    // mark it reads is whole in one source, valid UTF-8 cut whole.
    let several_lazy = lazy_read_flags(args, track_eof)
        && raw_bytes.len() > 1
        && match sources_utf8 {
            Some(all) => all,
            None => raw_bytes
                .iter()
                .all(|(_, raw)| std::str::from_utf8(raw).is_ok()),
        };
    let mut seams = if several_lazy {
        vec![Seam::NONE; raw_bytes.len()]
    } else if json_input_mode && !args.validate && !args.stream_errors && !stream_by_reader {
        stitch_json_file_seams(
            raw_bytes.iter_mut().map(|(_, raw)| raw),
            track_eof,
            args.stream,
            &bom_cuts,
        )
    } else {
        Vec::new()
    };
    note_bom_leads(&mut seams, &bom_cuts, raw_bytes.len());

    // #1525: real jq warns on stderr when it drops a malformed --seq
    // record; succinctly silently ignored malformed records entirely
    // (RFC 7464's own recommended failure mode, #1243, still correct for
    // *output*) with no diagnostic. `!args.raw_input` and
    // `args.input_dsv.is_none()` matter: `-R` takes over raw-text
    // handling entirely (matching `slurp_eof_line` below's identical
    // priority), and DSV content read via `-s`/`-n 'inputs'` (the only
    // way DSV input reaches this function -- non-slurp DSV has its own
    // streaming path that bypasses `get_inputs` entirely) never contains
    // RFC 7464 records at all, so neither combination should ever trigger
    // this. `!args.null_input` matters too: under `-n` combined with a
    // filter that forces a real read (`force_read_under_null_input`, the
    // only way this function is even reached with `args.null_input` true),
    // real jq treats the condition `seq_no_rs_byte_warning` checks for as
    // a *fatal* error (exit 5), not a warning -- `input`/`inputs` raise it,
    // which the `-n` branch below seeds as a trailing parse error (#5636),
    // so the softer "ignoring parse error" wording is not printed there.
    //
    // The two arms are exactly disjoint: `seq_no_rs_byte_warning` answers
    // `Some` only for a stream with no RS byte anywhere, which is the one
    // case `jq_seq_reader` is not asked about (#1723). Raw bytes, before
    // the UTF-8 substitution below, because jq counts columns in bytes.
    // That same reader walk also answers `--seq -s`'s EOF-location
    // question, so it runs once here and is used twice -- a second pass
    // over the whole stream measured +15% on a 12 MB `--seq -s -c length`
    // (interleaved A/B, release, output-identity gated).
    let mut seq_slurp_position_lost = false;
    // #6481: whether the `--seq` walk printed a fault before the program runs.
    let mut seq_warned = false;
    // The raw walk's value ranges (`jq_seq_reader::SeqStreamWalk::values`,
    // #3247): the same pass that decides jq's warnings decides its values,
    // over the same raw bytes, to the stream's end as jq 1.8.2 reads it (#7718).
    // Empty for #1525's no-RS-byte stream, where nothing ever leaves
    // `WAITING_FOR_RS`: the warning arm runs no walk, and under `-n` the walk
    // finds no value but records the `Unfinished abandoned text` fault `input` raises
    // (#5636, #5640).
    let mut seq_values: Vec<(usize, usize)> = Vec::new();
    // And each value's `(source index, line)` from the same walk (#3250).
    let mut seq_value_locations: Vec<(usize, usize)> = Vec::new();
    // The walk's diagnostics, kept only where `input`/`inputs` raise them ([`seq_faults_queued`]):
    // each comes out in order with the values, where a plain run prints it as a warning.
    let mut seq_fault_errors: Vec<(usize, TrailingParseError)> = Vec::new();
    // #7987 step 10a: under `-s` the reader model's walk returns the array where jq 1.7.1's slurp loop
    // does, so what it meets after the array (#3201, #3003) is raised by the reads after it.
    let mut seq_after_array: Vec<(usize, TrailingParseError)> = Vec::new();
    // #6584: a last file that did not open is one more source to jq's `--seq` readers, an empty one
    // they stand at, line 0. The walk's own `Tail` (#6588) places jq 1.7.1's final buffer there for
    // the positions; this source is where what is read past it is placed: the fault at
    // the end of the text (#6531) and a value that completes only there.
    // #6599: `-s -n` reads the same stream through the program's `input`, so the fault at the end of
    // the text is raised there too.
    // #6676: so does a slurp by the stream reader: the source keeps its array open past the last
    // file that opened (a held-back closing event goes in it), and places the array at the failure,
    // so that a read of the array reaches it.
    if (seq_readers_place_reads
        || seq_slurp_defers_failures(args)
        || (seq_by_stream_reader && args.slurp)
        // #6724: `--validate` reads the files whole, so no failed file is a source of the stream
        // before this one (`failed_as_sources`), and the last of them is pushed here.
        || (args.validate && slurp_by_stream_parser(args)))
        && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some())
        // #6773: `--seq -s --stream-errors` has been given its tail by `failed_as_sources`, and a
        // second one would be one more read of the stream.
        && !(seq_slurp_by_stream_errors(args) && failed_as_sources)
    {
        raw_bytes.push((Some(files.len()), Vec::new()));
    }
    // #6589: whether jq's main loop stopped on a warning met after a file that did not open, so the
    // slurp hands over no array.
    let mut seq_slurp_stopped = false;
    let seq_warnings_apply = seq_stream_shape && !args.null_input && !seq_by_stream_reader;
    if seq_by_stream_reader {
        // The streaming reader finds the records and their faults itself.
    } else if seq_warnings_apply {
        // A *malformed* BOM is the one case where "no RS byte anywhere"
        // does not imply #1525's template: it costs jq a `parser_reset`
        // that leaves the parser reading rather than waiting for an RS, so
        // the reader owns that case too (#1723).
        seq_slurp_position_lost = match seq_no_rs_byte_warning(&raw_bytes) {
            Some(warning) => {
                seq_warned = true;
                if seq_slurp_places_failures(args) {
                    // #6589: the template is the EOF branch's report, met after every file.
                    seq_slurp_stopped =
                        report_held_open_failures(&mut held_open_failures, usize::MAX, open_failed);
                } else {
                    // #6555: a stream with no record separator holds no value, so jq's reader
                    // reads past every file before it warns at the end: each deferred failure
                    // comes first.
                    report_reached_open_failures(None, false);
                }
                eprintln!("{warning}");
                // #1525's arm prints its own template instead of the
                // reader's, but the location still needs the walk. A
                // stream with no RS byte anywhere yields nothing, so
                // this is the degenerate input, never the hot path --
                // and `seq_values` stays empty, correctly: nothing ever
                // leaves `WAITING_FOR_RS`, so no value can exist. Only
                // read under `-s` below, so the walk is skipped
                // otherwise.
                args.slurp && crate::cli::jq_seq_reader::slurp_eof_position_lost(&raw_bytes)
            }
            None => {
                // #6137: a program that reads `input`/`inputs` meets each fault as an input,
                // as under `-n`, so it is queued rather than printed here.
                let queue_faults = seq_faults_queued(args, track_eof);
                let ends = crate::cli::jq_seq_reader::source_ends(&raw_bytes);
                // #6620: the walk the clean check made is this one when it queued the same faults
                // over the same bytes, from a first source that opened; its warnings are queued as
                // faults, which this route's own would not have printed.
                let handed_walk = handed.take().filter(|handed| {
                    queue_faults
                        && handed.collect_faults
                        && !args.slurp
                        && !unopened_tail
                        && matches!(raw_bytes.as_slice(), [(_, only)] if only.len() == handed.len)
                });
                // ADR-0033 step 10a (#7987): a stream read whole is read by the reader model in its
                // `--seq` mode, as the windowed routes read what is not plain (step 8); the clean
                // check's walk handed on is the model's too ([`seq_stream_walked_as_plain_json_with`]).
                // (No closure is added to this function for the model: the link order names
                // them by number.)
                let walk = if let Some(HandedWalk { walk, .. }) = handed_walk {
                    *walk
                } else {
                    seq_whole_walk(
                        &raw_bytes,
                        args,
                        queue_faults,
                        (unopened_tail, files.len()),
                        &mut |warning, at| {
                            // #6589: jq's main loop reads no further after a warning once a file has
                            // failed to open.
                            if queue_faults || seq_slurp_stopped {
                                return;
                            }
                            // The source the warning was met in: a failure before it is reported
                            // first, as jq's reader opens the files in order.
                            let source = if at == crate::cli::jq_seq_reader::AT_EOF {
                                usize::MAX
                            } else {
                                ends.partition_point(|&end| end <= at)
                            };
                            seq_slurp_stopped = report_held_open_failures(
                                &mut held_open_failures,
                                source,
                                open_failed,
                            );
                            seq_warned = true;
                            eprintln!("{warning}");
                        },
                    )
                };
                seq_values = walk.values;
                seq_value_locations = walk.locations;
                seq_fault_errors = seq_fault_errors_of(walk.faults, &raw_bytes, args.slurp);
                seq_after_array = seq_fault_errors_of(walk.after_array, &raw_bytes, false);
                walk.slurp_position_lost
            }
        };
    } else if seq_stream_shape {
        // The only way this function still runs `build_seq_values` with
        // `seq_warnings_apply` false is `-n` forcing a real read: DSV and
        // `-R` are excluded from both gates identically. That combination
        // skips the warnings but still needs the values and `-s`'s
        // location, so it runs the walk here with a no-op sink.
        let walk = seq_whole_walk(
            &raw_bytes,
            args,
            true,
            (unopened_tail, files.len()),
            &mut |_, _| {},
        );
        seq_values = walk.values;
        seq_value_locations = walk.locations;
        // `input`/`inputs` raise what a plain run only warns about (#5640).
        seq_fault_errors = seq_fault_errors_of(walk.faults, &raw_bytes, args.slurp);
        seq_after_array = seq_fault_errors_of(walk.after_array, &raw_bytes, false);
        seq_slurp_position_lost = walk.slurp_position_lost;
    }

    // #6589: what the warnings did not reach is reached at the end of the read, unless a warning
    // stopped it first.
    if !seq_slurp_stopped && !seq_stream_places_failures {
        report_held_open_failures(&mut held_open_failures, usize::MAX, open_failed);
    }
    if seq_directory_deferred {
        *open_failed = true;
    }

    // Answered here, before the UTF-8 substitution below consumes
    // `raw_bytes`: the rule reads jq's own byte stream, and a substituted
    // byte changes both the offsets and the reader's own BOM verdict (see
    // the function's docs). `-R` takes over entirely from `--seq` for
    // raw-text mode, keeping the same priority the location has below.
    let seq_trailing_record_dropped = args.slurp && args.seq && !args.raw_input && {
        // Every `--seq` stream shape already walked above, `-n` included;
        // `--input-dsv` skips that walk but can still reach the location,
        // so it pays for its own here. The rule itself lives with the
        // reader:
        // `jq_seq_reader::SeqStreamWalk::slurp_position_lost`.
        if seq_stream_shape {
            seq_slurp_position_lost
        } else {
            crate::cli::jq_seq_reader::slurp_eof_position_lost(&raw_bytes)
        }
    };

    // #6115: the events `--seq --stream` reads, with the faults of the records as the warnings
    // jq's main loop prints for `--seq` (or, under `--stream-errors`, as events of their own).
    if seq_by_stream_reader {
        // A `--seq` run without `-s` gets each fault in its queue: `input` raises it, and the main
        // loop warns when it pops one (#5640, #6147). So does `-n -s`, whose program reads the
        // stream. Only `-s` without `-n` warns up front, a program that reads `input` included:
        // jq's main loop has read the whole slurp before it runs (#6676).
        let faults_as_inputs = args.null_input || (track_eof && !args.slurp);
        let read = crate::cli::jq_stream_errors::read_seq(
            &raw_bytes,
            args.slurp,
            args.stream_errors,
            // #7718: a failed last file's read is the last refill in both releases, and what jq 1.8.2
            // reads past a last directory is #7607's.
            unopened_tail || last_is_directory,
        );
        let mut locations =
            InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
        for &at in &read.locations {
            let (source, line) = stream_location(&raw_bytes, at);
            locations.push(source, line);
        }
        if track_eof && !args.slurp {
            locations.eof_tail = Some(EofTail {
                newlines: read.open_at_end.unwrap_or(0) as u64,
                unknown: read.open_at_end.is_none(),
            });
        }
        let mut resumed: Vec<(usize, TrailingParseError)> = Vec::new();
        let mut trailing_error = None;
        // #6676: a slurp that places its failures among the warnings lost the array where a
        // warning was met after one was reported, as the record reader's does (#6589). A fault
        // that is the call after the array's is met after every file, so it loses the array
        // beside any file that failed (#6481).
        let mut slurp_stopped = false;
        // #6700: but a stream that ends in an unfinished term, with every failure before the last
        // file that has bytes, is read through to its end before the failure is met again: jq
        // prints the array and never says the warning.
        let eof_term_after_failures = seq_stream_places_failures
            && args.slurp
            && !held_open_failures.is_empty()
            && raw_bytes
                .iter()
                .rposition(|(_, raw)| !raw.is_empty())
                .is_some_and(|last| {
                    // #6730: one read behind the last file with bytes (a file that did not open, a
                    // directory or an empty file) brings out the closing event that file held back,
                    // and the fault comes after the array; a second one is the read the fault is
                    // met in, inside the array. The source pushed for a last file that did not open
                    // is that file's read, not another.
                    let reads_behind = raw_bytes[last + 1..]
                        .iter()
                        .filter(|(source, _)| source.is_some_and(|source| source < files.len()))
                        .count()
                        + held_open_failures
                            .iter()
                            .filter(|(at, failure)| *at > last && !failure.is_directory())
                            .count();
                    held_open_failures.iter().all(|&(at, _)| at <= last) || reads_behind <= 1
                });
        let eof_term_dropped = |fault: &crate::cli::jq_stream_errors::SeqFault| -> bool {
            eof_term_after_failures
                && fault.after_array
                && fault.message.starts_with("Unfinished JSON term at EOF")
        };
        let array_lost = slurped_array_lost(
            args.slurp && !faults_as_inputs,
            any_open_failure,
            if seq_stream_places_failures {
                read.faults
                    .iter()
                    .any(|fault| fault.after_array && !eof_term_dropped(fault))
            } else {
                !read.faults.is_empty()
            },
        );
        for fault in read.faults {
            if faults_as_inputs {
                // `input`/`inputs` raise what a plain run only warns about (#5640).
                // #6788: the fault at the end of the text is met at a last file that did not open,
                // line 0, where the stream has closed and has no position of its own.
                let (source, line) = fault_is_at_eof(&fault.message)
                    .then(|| unopened_tail_location(&files))
                    .flatten()
                    .unwrap_or_else(|| stream_location(&raw_bytes, fault.location));
                resumed.push((
                    fault.before,
                    TrailingParseError {
                        error: EvalError::new(fault.message),
                        source: u32::try_from(source).unwrap_or(u32::MAX),
                        line: line as u64,
                        seq_warning: false,
                        as_parse_error: false,
                    },
                ));
            } else if !fault.after_array {
                if seq_stream_places_failures {
                    if slurp_stopped {
                        continue;
                    }
                    // The warning at the end of the text is raised by the read that has been
                    // through every file (#6676).
                    let source = if fault_is_at_eof(&fault.message) {
                        usize::MAX
                    } else {
                        stream_location(&raw_bytes, fault.location).0
                    };
                    let reported =
                        report_held_open_failures(&mut held_open_failures, source, open_failed);
                    slurp_stopped = args.slurp && reported;
                }
                eprintln!(
                    "{}",
                    crate::cli::jq_seq_reader::ignored_parse_error(&fault.message)
                );
            } else if slurp_stopped
                || (eof_term_dropped(&fault)
                    && !(track_eof && PROGRAM_PULLS_INPUTS.with(std::cell::Cell::get)))
            {
                // Never said (#6700): a warning stopped the loop first, so no program runs (#6676),
                // or the program cannot read it. One that names `input` is handed it, and says it
                // only if a read reaches it: the main loop never does, having read past the failure
                // for the array ([`main_loop_reads_on`]). `input_line_number` reads nothing, so it
                // is not handed it (#6774).
            } else if trailing_error.is_none() {
                // The warning of a call after the slurped array: jq prints it once the program
                // has run on the array, and has lost its position by then (#3201). Only one can
                // come after it: what follows the array is the events the last byte left pending
                // and the one report of the EOF branch.
                // #6788: but a last file that did not open is the read the program stands at when
                // it takes the fault, line 0, as it is for the array (`input_filename` names it).
                let at_tail = fault_is_at_eof(&fault.message)
                    .then(|| unopened_tail_location(&files))
                    .flatten();
                trailing_error = Some(TrailingParseError {
                    error: EvalError::new(fault.message),
                    source: at_tail.map_or(NO_SOURCE, |(source, _)| {
                        u32::try_from(source).unwrap_or(u32::MAX)
                    }),
                    line: at_tail.map_or(UNKNOWN_LINE, |(_, line)| line as u64),
                    seq_warning: true,
                    as_parse_error: false,
                });
            }
        }
        if seq_stream_places_failures && !slurp_stopped {
            // #6676: no warning stopped the loop, so a last directory is read by the extra input a
            // program that reads `input` asks for after the array (#6604).
            let reads_directory = args.slurp
                && track_eof
                && held_open_failures
                    .back()
                    .is_some_and(|(_, failure)| failure.is_last_directory());
            let last_directory = if reads_directory {
                held_open_failures.pop_back()
            } else {
                None
            };
            report_held_open_failures(&mut held_open_failures, usize::MAX, open_failed);
            if let Some(directory) = last_directory {
                leave_last_directory_to_slurp_read(vec![directory]);
                *open_failed = true;
            }
        }
        let (values, locations) = if array_lost || slurp_stopped {
            let files = locations.files().to_vec();
            (Vec::new(), InputLocations::new(files))
        } else {
            (read.values, locations)
        };
        return Ok(Ok((values, locations, trailing_error, resumed)));
    }

    // `--seq` keeps its raw bytes: its values are ranges into them, and
    // each is substituted on its own in `build_seq_values` (#3247). The
    // whole-document substitution below would rewrite bytes the reader
    // already decided on. Nothing else below reads a `--seq` source.
    let seq_raw = if seq_stream_shape {
        std::mem::take(&mut raw_bytes)
    } else {
        Vec::new()
    };

    // #5474: `--stream-errors` reads the bytes with jq's own streaming parser, which turns a fault
    // into an input of its own, so neither the document parse nor the `--stream` expansion below
    // can produce what the program reads.
    if (args.stream_errors || stream_by_reader) && json_input_mode {
        if args.validate {
            // The text past the mark jq skips at the front of the stream (#5291), which the reader
            // reads with it.
            let cuts = crate::cli::front_matter::stream_bom_cuts(
                raw_bytes.iter().map(|(_, raw)| raw.as_slice()),
            );
            for (at, (file_idx, raw)) in raw_bytes.iter().enumerate() {
                let filename = file_idx.map(|idx| input_display_name(&files[idx]));
                let text = &raw[crate::cli::front_matter::bom_cut_at(&cuts, at)..];
                validate_json_input(text, filename.as_deref())?;
            }
        }
        let mut locations =
            InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
        // #7603: a stream that opens with part of a byte-order mark and departs from it is
        // `Malformed BOM` before jq's parser reads a byte, on every read, with `--stream-errors`
        // too: there is no input. Under `-n` each `input` raises it (the reader's queue repeats
        // it); otherwise it is the main loop's parse error, whatever `-s` would have read.
        if crate::cli::jq_stream_errors::opens_with_malformed_bom(&raw_bytes) {
            if args.null_input {
                LAZY_STREAM_INPUTS.with(|slot| {
                    *slot.borrow_mut() = Some(LazyStreamInputs {
                        files: raw_bytes.iter().map(|(file, _)| *file).collect(),
                        last_source: u32::try_from(locations.files().len().saturating_sub(1))
                            .unwrap_or(u32::MAX),
                        reader: crate::cli::jq_stream_errors::Reader::from_source(Box::new(
                            crate::cli::jq_stream_errors::MemorySources::new(raw_bytes),
                        )),
                        raise_errors: true,
                    });
                });
                return Ok(Ok((Vec::new(), locations, None, Vec::new())));
            }
            let raised = crate::cli::jq_stream_errors::Reader::new(&raw_bytes[..])
                .next_yielded()
                .filter(|yielded| yielded.raised);
            if let Some(yielded) = raised {
                let (source, line) = stream_location(&raw_bytes, yielded.location);
                let trailing = TrailingParseError {
                    error: EvalError::new(yielded.error.unwrap_or_default()),
                    source: u32::try_from(source).unwrap_or(u32::MAX),
                    line: line as u64,
                    seq_warning: false,
                    as_parse_error: true,
                };
                return Ok(Ok((Vec::new(), locations, Some(trailing), Vec::new())));
            }
        }
        // #5498: the program reads its inputs through `input`/`inputs` (under `-n`) or the driver
        // loop pops them (a plain walk), and the reader hands them out as they are asked for, so a
        // stream of events is never held. Since #7571 that includes `--stream-errors` without `-n`.
        if track_eof && !args.slurp && (args.null_input || walk_by_stream_reader(args)) {
            LAZY_STREAM_INPUTS.with(|slot| {
                *slot.borrow_mut() = Some(LazyStreamInputs {
                    files: raw_bytes.iter().map(|(file, _)| *file).collect(),
                    last_source: u32::try_from(locations.files().len().saturating_sub(1))
                        .unwrap_or(u32::MAX),
                    reader: crate::cli::jq_stream_errors::Reader::from_source(Box::new(
                        crate::cli::jq_stream_errors::MemorySources::new(raw_bytes),
                    )),
                    raise_errors: stream_by_reader,
                });
            });
            return Ok(Ok((Vec::new(), locations, None, Vec::new())));
        }
        // #6005: under `-n` jq reads on the first `input`, so a fault is an input of its own: the
        // faults the slurp loop meets come first, one per call, then the array, then whatever the
        // loop left for the calls after it. A program that never asks for one prints its result.
        if args.slurp && args.null_input && stream_by_reader {
            let read = crate::cli::jq_stream_errors::read_for_deferred_slurp(
                &raw_bytes,
                unopened_tail || last_is_directory,
            );
            let place = |at| stream_location(&raw_bytes, at);
            let fault = |message: String, at: (usize, usize)| {
                let (source, line) = place(at);
                TrailingParseError {
                    error: EvalError::new(message),
                    source: u32::try_from(source).unwrap_or(u32::MAX),
                    line: line as u64,
                    seq_warning: false,
                    as_parse_error: false,
                }
            };
            let mut resumed: Vec<(usize, TrailingParseError)> = Vec::new();
            for (message, at) in read.before {
                resumed.push((0, fault(message, at)));
            }
            let mut values = vec![OwnedValue::array_from(read.array)];
            // #6730: with a last file that did not open, jq's reader goes on to it before the array
            // closes, so the array is read there (line 0) and its read reaches the failure.
            let (source, line) = if UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some()) {
                (files.len(), 0)
            } else {
                place(read.slurp_at)
            };
            locations.push(source, line);
            for item in read.after {
                match item {
                    crate::cli::jq_stream_errors::Afterwards::Value(value, at) => {
                        let (source, line) = place(at);
                        locations.push(source, line);
                        values.push(value);
                    }
                    crate::cli::jq_stream_errors::Afterwards::Fault(message, at) => {
                        resumed.push((values.len(), fault(message, at)));
                    }
                }
            }
            return Ok(Ok((values, locations, None, resumed)));
        }
        let mut read = if args.slurp {
            crate::cli::jq_stream_errors::read_for_slurp(
                &raw_bytes,
                stream_by_reader,
                unopened_tail || last_is_directory,
            )
        } else {
            crate::cli::jq_stream_errors::read(&raw_bytes)
        };
        // Without `--stream-errors` a fault is not an input: `-s` reads everything before it
        // runs the program, so the first one is the whole result (#5498), and the read stopped
        // there.
        if let (true, Some((message, (source, line)))) = (stream_by_reader, read.first_fault.take())
        {
            // #6061: jq closes the slurp array at the call that reads the closing refill (#7807:
            // jq 1.7.1's closed it at the call that consumed the last byte, so a bare token or a `,`
            // last in the input put the fault after the array), so a fault met by a later call
            // comes after the array, which holds the events read. A fault met before the array
            // closes is the whole result.
            // #6481: with a file that did not open after the last one that did, the call that
            // consumes the last byte is not the last call: jq's reader goes on to the missing
            // file, and the fault is met before the array closes, so it is the whole result.
            // #6730: the failed file is a source of the read ([`slurp_by_stream_parser`]), so the
            // reader places the fault itself: before the array's last call it is the whole result,
            // and after it (behind a closing event the file before the failure held back) it is not.
            if args.slurp {
                let deferred = crate::cli::jq_stream_errors::read_for_deferred_slurp(
                    &raw_bytes,
                    unopened_tail || last_is_directory,
                );
                if deferred.before.is_empty() {
                    let place = |at| stream_location(&raw_bytes, at);
                    let (array_source, array_line) = place(deferred.slurp_at);
                    locations.push(array_source, array_line);
                    let mut values = vec![OwnedValue::array_from(deferred.array)];
                    let mut trailing_error = None;
                    for item in deferred.after {
                        match item {
                            crate::cli::jq_stream_errors::Afterwards::Value(value, at) => {
                                let (source, line) = place(at);
                                locations.push(source, line);
                                values.push(value);
                            }
                            // #6485: jq's main loop reads no further once a file has failed to
                            // open, and the fault comes from a read after the array.
                            crate::cli::jq_stream_errors::Afterwards::Fault(..)
                                if any_open_failure
                                    && !PROGRAM_READS_INPUTS.with(std::cell::Cell::get) =>
                            {
                                break;
                            }
                            crate::cli::jq_stream_errors::Afterwards::Fault(message, at) => {
                                let (source, line) = place(at);
                                trailing_error = Some(TrailingParseError {
                                    error: EvalError::new(message),
                                    source: u32::try_from(source).unwrap_or(u32::MAX),
                                    line: line as u64,
                                    seq_warning: false,
                                    as_parse_error: true,
                                });
                                break;
                            }
                        }
                    }
                    return Ok(Ok((values, locations, trailing_error, Vec::new())));
                }
            }
            return Ok(Err(MalformedJsonError::new(EvalError::new(message))
                .at_stream_fault(source, line)
                .into()));
        }
        // The slurp read keeps the last few locations only: more values after the array than that
        // (none seen) are read again with all of them.
        if args.slurp && read.inside < read.locations_from {
            read = crate::cli::jq_stream_errors::read_whole_slurp(
                &raw_bytes,
                unopened_tail || last_is_directory,
            );
        }
        let mut values = read.values;
        let mut value_locations = read.locations;
        // `--slurp` closes its array at the call that reads jq 1.8.2's closing refill
        // ([`jq_stream_errors::slurp`], #7523, #7807), so what that call left behind comes out
        // after the array as inputs of their own.
        let inside = read.inside;
        let after_array = args.slurp.then(|| {
            let outside = values.split_off(inside);
            let outside_locations = value_locations.split_off(inside - read.locations_from);
            let (source, line) = read.slurp_at;
            values = vec![OwnedValue::array_from(std::mem::take(&mut values))];
            value_locations = vec![(source, line)];
            (outside, outside_locations)
        });
        if let Some((outside, outside_locations)) = after_array {
            values.extend(outside);
            value_locations.extend(outside_locations);
        }
        // #6591: the fault event at the end of the text is read at a last file that did not open,
        // line 0, as the JSON reader's fault is (#6480).
        // #6775: a `-n` slurp reads that event as an input of its own, after the array.
        let fault_at_tail = (!args.slurp || args.null_input)
            && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_some())
            && values.last().is_some_and(is_eof_fault_event);
        // #6775: a `-n` slurp over a last directory leaves the directory to the read that finds the
        // stream at its end (#6604). A fault event at the end of the text is that read: jq's reader
        // went past the last file to find the token still open, so it has been through the
        // directory and says so there, where the event read as a value of the first file would not.
        let fault_at_directory = args.slurp
            && args.null_input
            && SLURP_DIRECTORY_READ.with(std::cell::Cell::get)
            && values.last().is_some_and(is_eof_fault_event);
        let directory_at = fault_at_directory
            .then(|| {
                PENDING_OPEN_FAILURES.with(|pending| {
                    pending
                        .borrow()
                        .back()
                        .filter(|(_, failure)| failure.is_last_directory())
                        .map(|&(at, _)| at)
                })
            })
            .flatten();
        debug_assert_eq!(
            values.len(),
            value_locations.len(),
            "one location per value"
        );
        let last = value_locations.len().saturating_sub(1);
        for (index, &at) in value_locations.iter().enumerate() {
            let (source, line) = if fault_at_tail && index == last {
                (files.len(), 0)
            } else if let (Some(directory), true) = (directory_at, index == last) {
                (directory, 0)
            } else {
                stream_location(&raw_bytes, at)
            };
            locations.push(source, line);
        }
        if track_eof && !args.slurp {
            locations.eof_tail = Some(EofTail {
                newlines: read.open_at_end.unwrap_or(0) as u64,
                unknown: read.open_at_end.is_none(),
            });
        }
        return Ok(Ok((values, locations, None, Vec::new())));
    }

    // #4303: how the stream ends, read only by an `input`/`inputs` that runs
    // past it, so only a program using them pays the scan of the last source.
    // From the bytes as read, before the UTF-8 substitution below turns an
    // invalid byte into a three-byte U+FFFD: jq's 4095-byte reads count the
    // file's own bytes. `--slurp` answers `<unknown>` regardless, JSON `--seq`
    // keeps its own record-boundary rules (#2947, #3003), and DSV has no jq
    // oracle.
    let records_eof = track_eof && !args.slurp && !seq_stream_shape && args.input_dsv.is_none();
    // #5661: a stream that may take the lazy route defers this until that route has decided. Its
    // spans answer it without the strict scan (`EofTail::of_clean_source`), and the scan runs
    // only if the route turns the stream down, or here, over the bytes as read, for a stream
    // that is not UTF-8.
    // #5857: several files take it as `several_lazy` admits them, so the bytes as read are the text
    // the route holds.
    let lazy_candidate =
        records_eof && json_input_mode && !args.stream && (raw_bytes.len() == 1 || several_lazy);
    let mut eof_tail = (records_eof && !lazy_candidate).then(|| {
        let sources: Vec<&[u8]> = raw_bytes.iter().map(|(_, raw)| raw.as_slice()).collect();
        EofTail::of(&sources, args.raw_input, &seams, args.stream)
    });

    // All reads happen first, then decoding: a later file's read error still
    // outranks an earlier file's content error, as it did before.
    let mut raw_inputs: Vec<(Option<usize>, String)> = Vec::with_capacity(raw_bytes.len());
    // #5964: the files the substitution changed, as read. A source nothing changed has none.
    let mut lossy_sources: Vec<Option<LossySource>> = Vec::with_capacity(raw_bytes.len());
    for (pos, (file_idx, raw)) in raw_bytes.into_iter().enumerate() {
        let mut lossy = None;
        // `String::from_utf8`, not `String::from_utf8_lossy(&raw).into_owned()`:
        // the latter allocates and copies the whole document even when it is
        // valid, because the `Cow` it returns is `Borrowed` and `into_owned`
        // must then clone it -- measured (pinned hardware, interleaved A/B)
        // as the dominant cost of #1247's whole diff, +9.47% median on a
        // cheap navigation query on x86_64. Taking ownership of the buffer
        // that already exists makes the valid path allocation-free.
        let raw = match String::from_utf8(raw) {
            Ok(s) => s,
            Err(e) => {
                // The substitution below is jq's own behaviour for a
                // non-UTF-8 document (see `utf8_lossy_document`), but it must
                // not run *before* `--validate` (#1247): repairing the
                // document first left the strict validator -- whose whole job
                // is to reject exactly this -- with nothing to find, so
                // `sjq --validate` exited 0 where `succinctly json validate`
                // on the same file still exits 1. `validate_json_input` fails
                // on any input that reaches here, so the substitution after
                // it is unreachable in JSON mode; it stays for the modes that
                // never validate.
                if args.validate && json_input_mode {
                    let filename = file_idx.map(|idx| input_display_name(&files[idx]));
                    validate_json_input(e.as_bytes(), filename.as_deref())?;
                }
                if lazy_candidate {
                    eof_tail = Some(EofTail::of(&[e.as_bytes()], false, &seams, false));
                }
                if args.raw_input && !args.slurp {
                    // #1742: real jq's non-slurp `-R` applies this
                    // end-of-buffer-relative fixup (#1717) per *line*, not
                    // once over the whole document -- splitting the raw
                    // bytes on `b'\n'` first, before substituting, is safe
                    // even amid invalid UTF-8: `\n` (0x0A) can never appear
                    // as a multi-byte sequence's own continuation byte, so
                    // this never risks splitting one mid-sequence. Joining
                    // back on `"\n"` reproduces the original byte layout
                    // exactly (including a trailing newline, which
                    // `split`'s own trailing-empty-segment already accounts
                    // for) -- `raw.lines()` further down re-splits this
                    // same way, so it sees corrected content at unchanged
                    // line boundaries. Slurp mode (`-s`) keeps whole-buffer
                    // substitution below, matching real jq there too.
                    substitute_raw_lines(e.into_bytes())
                } else if args.input_dsv.is_none() && !args.raw_input {
                    // #1743: JSON-shaped input (plain documents, `--slurp`
                    // and `--seq` alike) gets jq's own per-JSON-string
                    // substitution scope. Deliberately *not* gated on
                    // `json_input_mode`, which excludes `--seq` -- `--seq`
                    // input is still JSON text, just RS-separated, and real
                    // jq scopes the substitution to each string there too
                    // (oracle-verified). The two cases this branch must not
                    // capture are the ones left in the `else` below.
                    let (substituted, edits) =
                        succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(
                            e.as_bytes(),
                        );
                    if let Some(seam) = seams.get_mut(pos) {
                        *seam = std::mem::take(seam).after_substitution(e.as_bytes().len(), &edits);
                    }
                    lossy = Some(LossySource::new(e.into_bytes(), edits));
                    substituted
                } else {
                    // `--raw-input --slurp` (the non-slurp `-R` took the
                    // per-line branch above) is genuinely whole-buffer in
                    // real jq -- the entire input is one string, so the
                    // buffer's own end *is* that string's end
                    // (oracle-verified). DSV input is not JSON at all: its
                    // strings are `""`-escaped, not backslash-escaped, so a
                    // JSON string scanner would mis-segment it.
                    succinctly::text::utf8::substitute_invalid_utf8_jq_style(e.as_bytes())
                }
            }
        };
        raw_inputs.push((file_idx, raw));
        lossy_sources.push(lossy);
    }

    debug_assert!(seams.is_empty() || seams.len() == raw_inputs.len());
    let mut locations =
        InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
    locations.eof_tail = eof_tail;

    // `--slurp`'s single combined value has no content of its own to name a
    // line in -- jq instead names the *last source*'s own newline count at
    // EOF (#1520), computed here from the last source (`seq_raw`'s under
    // `--seq`, `raw_inputs`' otherwise) while it's still whole,
    // before either branch below consumes it, and only when slurping: every
    // ordinary invocation would otherwise pay this O(n) scan of the last
    // input for a value neither branch below ever reads. `line_at(bytes,
    // bytes.len())` is exactly this count: its trailing-lookahead byte is
    // always out of bounds at `end == bytes.len()`, so it degenerates to a
    // plain newline count -- the same one-off, single-lookup use its own
    // doc comment describes, not `LineCounter`'s repeated-increasing-offset
    // case. `None` when `--seq`'s trailing record was truncated/malformed
    // and silently dropped (#1542): real jq's own incremental parser loses
    // its EOF position entirely for a record it never finished reading,
    // where a malformed record earlier in the stream (one a later valid
    // record resyncs after) still reports normally. `-R` takes over
    // entirely from `--seq` for raw-text mode (matching the `-R -s` branch
    // below, which never RS-splits either) -- `!args.raw_input` here keeps
    // that same priority for the location, oracle-verified: `-R --seq -s`
    // on a truncated trailing record still reports its plain newline count,
    // not `<unknown>`.
    let last_source: Option<&[u8]> = if seq_stream_shape {
        seq_raw.last().map(|(_, raw)| raw.as_slice())
    } else {
        raw_inputs.last().map(|(_, raw)| raw.as_bytes())
    };
    let slurp_eof_line: Option<usize> = if args.slurp {
        last_source.and_then(|raw| {
            // #1550: the drop check reads across every file as one stream,
            // not just `raw_inputs.last()` alone -- a truncated record's
            // own opening RS byte and its closing/disambiguating bytes can
            // live in different files. Computed above, where the raw bytes
            // still exist.
            if seq_trailing_record_dropped {
                None
            } else {
                // Its own lines, without a token moved onto it (#4316).
                let own = seams.last().map_or(raw, |seam| seam.own(raw));
                Some(line_at(own, own.len()))
            }
        })
    } else {
        None
    };

    // jq -R -s: the entire input (all files concatenated) becomes a single
    // string; no line splitting and no array wrap.
    if args.raw_input && args.slurp && args.input_dsv.is_none() {
        // The first input's buffer becomes the string, and the rest are appended to it once,
        // so a single input is moved and not copied: the run held two copies of its text where
        // jq holds about 1.6 (#7260).
        let rest: usize = raw_inputs.iter().skip(1).map(|(_, raw)| raw.len()).sum();
        let mut sources = raw_inputs.iter_mut().map(|(_, raw)| raw);
        let mut combined = sources.next().map(std::mem::take).unwrap_or_default();
        // #7576: room for several files' text that cannot be had is jq's `cannot allocate memory`.
        if combined.try_reserve_exact(rest).is_err() {
            abort_cannot_allocate(); // patchcov: coverage tolerate-line reason="a run that aborts writes no coverage profile (#7576)"
        }
        for raw in sources {
            combined.push_str(raw);
        }
        // `slurp_eof_line`'s only `None` case is gated on `!args.raw_input`
        // above, which this branch's own `args.raw_input` guard rules out
        // here -- so `slurp_eof` always returns `Some` in this branch, but
        // the `match` still handles `None` explicitly (rather than
        // `.unwrap()`) to stay correct if that gate's condition ever
        // changes, matching this codebase's convention for exhaustive-but-
        // currently-dead defensive arms (#1064).
        take_unopened_tail(&mut locations);
        let at = match locations.slurp_eof(slurp_eof_line) {
            Some((src, line)) => locations.resolve(src, line),
            None => InputLocation::unknown(),
        };
        return Ok(Ok((
            vec![OwnedValue::String(combined.into())],
            InputLocations::single_at_end(at, locations.unopened_tail),
            None,
            Vec::new(),
        )));
    }

    // Process based on input mode
    let mut values = Vec::new();
    let mut resumed_errors: Vec<(usize, TrailingParseError)> = seq_fault_errors;
    // #6019: whether `-n -s` read a stream with a fault the resuming way (below).
    let mut resume_slurp_done = false;
    let mut trailing_error: Option<TrailingParseError> = None;
    // #7987 step 10a: a fault the reader model's `--seq -s` walk met after the array. Under `-n` the
    // program's `input` raises it after the array; otherwise jq's main loop says it once the program
    // has run on the array, by when its position is lost (#3201), and only the first can come.
    for (_, fault) in seq_after_array {
        if args.null_input {
            resumed_errors.push((1, fault));
        } else if trailing_error.is_none() {
            trailing_error = Some(TrailingParseError {
                source: NO_SOURCE,
                line: UNKNOWN_LINE,
                seq_warning: true,
                ..fault
            });
        }
    }

    // `--seq` (RFC 7464, #1571) and raw-input (`-R`, #1809): both can
    // genuinely join content across a file boundary -- real jq's own
    // reader treats every file as one continuous byte stream for parsing
    // purposes (unrelated to whether `-s` is also passed: `-s` only
    // changes what happens to the *values* afterward, not how records/lines
    // are delimited) -- so both handle the whole file list at once via
    // [`build_seq_values`]/[`build_raw_input_values`] rather than per file
    // inside the loop below. Plain JSON keeps the per-file loop: a token
    // open where one file ends is moved onto the next file up front
    // ([`stitch_json_file_seams`], #4305), so each file is a run of whole
    // tokens by the time it gets here. DSV rows are
    // line-oriented and unverified either way (no jq DSV oracle to check
    // against), so they also keep the per-file loop -- including when
    // combined with `-R` (`args.raw_input && args.input_dsv.is_some()`),
    // which the DSV branch inside the loop already takes over first.
    // #6500: a stream read through the `input` queue (every non-slurped `--seq` run, #6147) turns
    // each record into its value when the queue is asked for it, as `-R`'s lines are. The values
    // of the whole stream held ten times its size. What `lazy` would have to place at a last file
    // that did not open (#6480, #6531), or defer past the array (#3201), keeps the eager route.
    let seq_lazy = seq_stream_shape
        && !args.slurp
        && track_eof
        && !any_open_failure
        && trailing_error.is_none()
        && UNOPENED_TAIL_NAME.with(|tail| tail.borrow().is_none())
        && !lazy_route_forced_off();
    if seq_lazy {
        // The end of the stream is where an `input` that runs past it names its source (#6146).
        locations.eof_tail = Some(seq_eof_tail(&seq_raw, &seq_values));
        LAZY_SEQ_INPUTS.with(|slot| {
            *slot.borrow_mut() = Some(LazySeqInputs::new(
                seq_raw,
                std::mem::take(&mut seq_values),
                &seq_value_locations,
                std::mem::take(&mut resumed_errors),
            ));
        });
    } else if seq_stream_shape {
        values = build_seq_values(
            &seq_raw,
            &seq_values,
            &seq_value_locations,
            &mut locations,
            args.slurp,
        );
        if !args.slurp {
            debug_assert_eq!(locations.len(), values.len(), "one location per value");
            // #6146: where an `input` that runs past the end of the stream names its source. jq's
            // rule is the one for plain JSON (#4303), with the values the `--seq` reader yielded:
            // the position is lost when the read that reached the end of input completed the
            // stream's last value, and is the last source's newline count otherwise, a stream
            // with no value at all included.
            if track_eof {
                locations.eof_tail = Some(seq_eof_tail(&seq_raw, &seq_values));
            }
        }
    } else if args.raw_input && args.input_dsv.is_none() {
        // Never reached with `args.slurp`: `-R -s` without `--input-dsv`
        // already returned early above this point.
        if !args.stream && !lazy_route_forced_off() {
            // #5857: each line becomes a string when the program reads it, as a JSON document
            // does (#5661). The end of the stream was recorded above, from the bytes as read.
            // #6437: and when the main loop gets to it, for a program that reads no `input`: a
            // string per line built up front held 3.5x the file.
            LAZY_RAW_INPUTS.with(|slot| {
                *slot.borrow_mut() = Some(
                    raw_inputs
                        .into_iter()
                        .map(|(file_idx, raw)| {
                            (
                                u32::try_from(file_idx.unwrap_or(0)).unwrap_or(u32::MAX),
                                raw,
                            )
                        })
                        .collect(),
                );
            });
        } else {
            values = build_raw_input_values(&raw_inputs, &mut locations);
            debug_assert_eq!(locations.len(), values.len(), "one location per value");
        }
    } else {
        // Where the next file starts in jq's input, which reads every file as one stream; only
        // the depth limit's message reads it (#5497). The files are consumed as they are read,
        // so this is the one count made ahead of a refusal: a newline count of each file but
        // the last, on a route that already decodes every byte of each, and none at all where
        // no message can read it (`--stream`, DSV).
        if let Some(delimiter) = args.input_dsv {
            join_dsv_records_across_files(&mut raw_inputs, dsv_config(delimiter).quote_char);
        }
        let last = raw_inputs.len().saturating_sub(1);
        LAZY_JSON_INPUTS.with(|slot| *slot.borrow_mut() = None);
        LAZY_RAW_INPUTS.with(|slot| *slot.borrow_mut() = None);
        LAZY_STREAM_INPUTS.with(|slot| *slot.borrow_mut() = None);
        let mut lazy_inputs = false;
        // ADR-0033 step 5: what the loop read of each source, for the model to be entered after it
        // should it meet a trigger.
        let mut model_files: Vec<model_read::EagerFile> = Vec::new();
        // #8082: a source of `model_files` met a trigger.
        let mut model_triggered = false;
        let counts_files = !args.stream && args.input_dsv.is_none();
        let mut next_file = StreamOrigin::ALONE.file;
        // #5857: a clean stream of several files converts each document when the program reads
        // it, as a single file does. One file the route turns down sends them all to the loop
        // below, with the end of the stream read from the files' bytes up front.
        let several = lazy_candidate && raw_inputs.len() > 1;
        let mut start = if several {
            lazy_json_sources(&raw_inputs, None)
        } else {
            SeveralStart::Eager
        };
        // A first file whose start runs into the next one is read after the stitch, which the route
        // then takes as the eager loop would have (#5857).
        let mut stitched = false;
        if matches!(start, SeveralStart::Stitch) {
            stitch_json_texts(&mut raw_inputs, &mut seams, track_eof, args.stream);
            stitched = true;
            start = lazy_json_sources(&raw_inputs, Some(&seams));
        }
        let mut raw_inputs = match start {
            SeveralStart::Lazy(tail, scans) => {
                locations.eof_tail = Some(tail);
                // #6450, #6455: each file goes on scanning as the program reads it. Where a file
                // starts in jq's input is counted when the producer moves on to it.
                let last_source = locations.last_src();
                for (pos, ((file_idx, raw), (spans, more_from))) in
                    raw_inputs.into_iter().zip(scans).enumerate()
                {
                    let seam = if stitched {
                        seams.get(pos).cloned().unwrap_or_default()
                    } else {
                        // The BOM's lead is no stitch (#7569).
                        Seam {
                            lead: seams.get(pos).map_or(0, |seam| seam.lead),
                            ..Seam::NONE
                        }
                    };
                    let more = more_from.map(|(scanned_to, chunks)| LazyMore {
                        scanned_to,
                        chunks,
                        seams: vec![seam.clone()],
                        last_source,
                        last_span: None,
                        recorded_tail: None,
                        rest: None,
                        // #7987 step 7b: a later fault is read by jq's reader model too.
                        model: model_route,
                        sync_before: None,
                    });
                    defer_lazy_start(
                        std::rc::Rc::new(raw),
                        spans,
                        file_idx.unwrap_or(0),
                        seam,
                        more,
                    );
                    if pos == last {
                        mark_lazy_stream_end(!unopened_tail);
                    }
                    if stitched {
                        mark_lazy_stitched();
                    }
                }
                lazy_inputs = true;
                Vec::new()
            }
            SeveralStart::Stitch | SeveralStart::Eager => raw_inputs,
        };
        if several && !lazy_inputs {
            // Turned down: the stitch and the end of the stream this stream's deferral skipped.
            if !stitched {
                stitch_json_texts(&mut raw_inputs, &mut seams, track_eof, args.stream);
            }
            let sources: Vec<&[u8]> = raw_inputs.iter().map(|(_, raw)| raw.as_bytes()).collect();
            locations.eof_tail = Some(EofTail::of(&sources, false, &seams, false));
        }
        // #6019: under `-n -s` jq reads on the first `input`, so a stream with a fault is read the
        // way the resuming route reads it (the faults are inputs, the documents after them are
        // read), and the faults then come out ahead of the array. A clean stream, or a program
        // that does not read inputs, keeps the single parse. (`track_eof` is set only for a program
        // that reads inputs, so the probe parse is paid by `-n -s` with `input`/`inputs` alone.)
        let resume_slurp = args.slurp
            && args.null_input
            && track_eof
            && !args.stream
            && !args.seq
            && args.input_dsv.is_none()
            && raw_inputs
                .iter()
                .any(|(_, raw)| parse_json_stream_prefix(raw, None).1.is_some());
        resume_slurp_done = resume_slurp;
        for (pos, (file_idx, raw)) in raw_inputs.into_iter().enumerate() {
            let src = file_idx.unwrap_or(0);
            let file_start = next_file;
            // #5964: jq counts the bytes it read, not the text the substitution made of them.
            let lossy = lossy_sources.get(pos).and_then(Option::as_ref);
            if counts_files && pos < last {
                next_file = advance_position(
                    next_file,
                    lossy.map_or(raw.as_bytes(), |lossy| &lossy.original),
                );
            }
            // `--stream` reads with jq's streaming parser, which has no depth limit.
            let origin = |before| {
                (!args.stream).then_some(StreamOrigin {
                    file: file_start,
                    before,
                    read: lossy.map(|lossy| lossy.original.as_slice()),
                })
            };
            // #4316: the bytes a stitched file starts with came from the previous file, so
            // its lines start after them.
            let seam = seams.get(pos).cloned().unwrap_or_default();
            // #8082: past a trigger jq's reader model reads the rest of the input, so the loop reads
            // none of it as JSON; a later source only gives the model its text.
            if model_triggered {
                model_files.push(model_read::EagerFile::unread(
                    std::rc::Rc::new(raw),
                    seam.base,
                    values.len(),
                ));
                continue;
            }

            if let Some(delimiter) = args.input_dsv {
                // DSV input: each row becomes a JSON array of strings
                let parsed = parse_dsv_input(&raw, delimiter);
                // One row per line (approximate for embedded newlines; jq has no
                // DSV input mode, so there is no oracle to match here). Skipped
                // under `--slurp` (#1541): the combined array's own location
                // comes from `slurp_eof_line` above, not from any of these
                // per-value entries, which `get_inputs` discards wholesale when
                // it replaces `locations` with `InputLocations::single` below.
                if !args.slurp {
                    for line in 1..=parsed.len() {
                        locations.push(src, line);
                    }
                }
                values.extend(parsed);
            } else {
                // JSON input: validate first if --validate is set
                if args.validate {
                    let filename = file_idx.map(|idx| input_display_name(&files[idx]));
                    validate_json_input(raw.as_bytes(), filename.as_deref())?;
                }
                // #4311: a program using `input`/`inputs` sees jq resume after
                // a parse error, at the read after the one that met the fault.
                if track_eof && (!args.slurp || resume_slurp) {
                    // #5661: one clean plain-JSON source converts each document when the
                    // program reads it, so `first(inputs)` neither parses nor holds the rest.
                    // Anything unusual (an error, a BOM, a deep document) takes the route below.
                    // Each document's line is counted when it is read, and the end of the
                    // stream comes from its spans (#5661, `EofTail::of_clean_source`). Without
                    // `-n` the driver loop pops its inputs from the same queue the program's
                    // `input` does, so it takes the route too (#5855).
                    // A stream that turns malformed after a clean start keeps that start lazy
                    // and the eager loop below reads it from the end of the last lazy document
                    // (#5853).
                    let mut lazy_prefix: Option<Vec<(usize, usize)>> = None;
                    if !args.stream && !args.slurp && pos == 0 && last == 0 {
                        let scan = if lazy_route_forced_off() {
                            LazyChunk {
                                spans: Vec::new(),
                                end: ChunkEnd::Fault,
                                open_tail: false,
                            }
                        } else {
                            lazy_json_scan_chunk(&raw, 0, lazy_chunk_budget(0))
                        };
                        if scan.end != ChunkEnd::Fault {
                            let mut spans = scan.spans;
                            // Set already only for a stream that is not UTF-8, the one case
                            // whose seam the substitution moves.
                            let recorded_tail = locations.eof_tail;
                            // #5856: a stream with more text than the first chunk covers is
                            // scanned on as the program reads it, and its end is settled when the
                            // scan reaches it; until then it is recorded as one jq has not read to.
                            let more = (scan.end == ChunkEnd::More).then(|| LazyMore {
                                scanned_to: spans.last().map_or(0, |&(_, end)| end),
                                chunks: 1,
                                seams: seams.clone(),
                                last_source: locations.last_src(),
                                last_span: None,
                                recorded_tail,
                                rest: None,
                                model: model_route,
                                sync_before: None,
                            });
                            if recorded_tail.is_none() {
                                // A BOM's lead is no stitch (#7569).
                                debug_assert_eq!(
                                    Seam {
                                        lead: 0,
                                        ..seam.clone()
                                    },
                                    Seam::NONE,
                                    "a lone source is unstitched"
                                );
                                locations.eof_tail = Some(if more.is_some() {
                                    EofTail {
                                        newlines: 0,
                                        unknown: true,
                                    }
                                } else {
                                    EofTail::of_clean_source(raw.as_bytes(), &spans, 0)
                                });
                            }
                            if more.is_none() {
                                spans.shrink_to_fit();
                            }
                            defer_lazy_start(std::rc::Rc::new(raw), spans, src, seam, more);
                            // Moved: the stream is this source's alone, and nothing reads it from
                            // here but the producer, its lines and its fault tail.
                            if let Some(lossy) = lossy_sources.get_mut(pos).and_then(Option::take) {
                                mark_lazy_read_as(lossy);
                            }
                            mark_lazy_stream_end(!unopened_tail);
                            lazy_inputs = true;
                            continue;
                        }
                        // Turned down: the scan this stream's deferral skipped.
                        if locations.eof_tail.is_none() {
                            locations.eof_tail =
                                Some(EofTail::of(&[raw.as_bytes()], false, &seams, false));
                        }
                        // Only when the lazy start is a real part of the stream: it keeps the text
                        // alive for the program to read from, and when the fault is early that
                        // costs the whole text for next to no lazy work (a fault within the first
                        // documents of a 64 MB file held 2% to 9% more memory than the eager
                        // route alone).
                        if scan
                            .spans
                            .last()
                            .is_some_and(|&(_, end)| end >= raw.len() / LAZY_START_MIN_FRACTION)
                        {
                            lazy_prefix = Some(scan.spans);
                        }
                    }
                    // Shared with the lazy prefix, which converts from it as the program reads.
                    let raw = std::rc::Rc::new(raw);
                    let documents_before = values.len();
                    let mut ends = Vec::new();
                    let mut offset = 0;
                    // The ends of the values this source's reads hand out, for the model.
                    let mut model_ends: Vec<usize> = Vec::new();
                    if let Some(spans) = lazy_prefix {
                        if model_route {
                            model_read::push_ends(&mut model_ends, &spans);
                        }
                        offset = spans.last().map_or(0, |&(_, end)| end);
                        defer_lazy_start(std::rc::Rc::clone(&raw), spans, src, seam.clone(), None);
                        // #7948: its documents' lines count jq's reads in the bytes jq read, as
                        // the moved stream's do above (#7934).
                        if let Some(lossy) = lossy {
                            mark_lazy_read_as(lossy.clone());
                        }
                        lazy_inputs = true;
                    }
                    let tail_cx = TailContext {
                        stream: args.stream,
                        file_start,
                        src,
                        seam: &seam,
                        lossy,
                        ends_stream: pos == last && !unopened_tail,
                        lines_before: 0,
                        stop_at_fault: model_route,
                    };
                    let mut first_fault = None;
                    if let Err(error) = read_json_tail(
                        &raw,
                        offset,
                        &tail_cx,
                        &mut values,
                        &mut ends,
                        &mut resumed_errors,
                        &mut first_fault,
                    ) {
                        return Ok(Err(error));
                    }
                    locations.extend_from_ends(
                        src,
                        &raw,
                        seam.clone(),
                        lossy,
                        &ends,
                        values.len() - documents_before,
                    );
                    if model_route {
                        let lazy = model_ends.len();
                        // Moved, not copied, where no lazy prefix comes first: the loop is done
                        // with them.
                        if lazy == 0 {
                            model_ends = ends;
                        } else {
                            model_ends.append(&mut ends);
                        }
                        let file = model_read::EagerFile {
                            text: std::rc::Rc::clone(&raw),
                            base: seam.base,
                            ends: model_ends,
                            lazy,
                            values_before: documents_before,
                            trigger: model_read::EagerFile::trigger_of(first_fault, lossy),
                        };
                        model_triggered |= file.trigger.is_some();
                        model_files.push(file);
                    }
                    continue;
                }
                // Parse as JSON stream: the clean prefix, and the parse error
                // that ended it if the stream turned malformed (#2961).
                let (mut parsed, parse_error) = parse_json_stream_prefix(&raw, origin(&[]));
                // `--slurp` stays all-or-nothing: jq prints nothing for a
                // slurped stream it could not finish parsing. The error goes
                // out in jq's channel at exit 5, like every other malformed
                // document, rather than through `anyhow` at exit 1.
                // #7807: that includes a bare number or literal straight before the stream's last
                // byte, an opener (`1[`), which jq 1.7.1 put in the array before the error (#6004):
                // jq 1.8.2 reads the closing refill before it closes the array, and meets the fault
                // there ([`jq_stream_errors::slurp`]).
                if args.slurp {
                    if let Some(error) = &parse_error {
                        let malformed = MalformedJsonError::new(error.clone());
                        // #5555: the read that met the fault, as the resuming route places it.
                        return Ok(Err(
                            match slurp_fault_at(&raw, seam, parsed.len(), args.stream) {
                                Some(line) => malformed.at_stream_fault(src, line),
                                None => malformed, // patchcov: coverage tolerate-line reason="unreachable: the prefix parse stopped at value `parsed`, which the splitter either delimits or stopped at, so a read is found; kept so a disagreement falls back to line 0 (#5555)"
                            }
                            .into(),
                        ));
                    }
                }
                // Skipped under `--slurp` (#1541) -- see the DSV branch above.
                // The splitter exists here only to feed
                // `locations.extend_from_ends`, so slurp mode skips that scan
                // entirely rather than running it and discarding the result.
                let mut error_line = 0;
                if !args.slurp {
                    // The splitter recognizes every span the parse above
                    // produced a value for (it is the more lenient of the two,
                    // and the prefix parse materializes from its spans), so
                    // it cannot come up short here; unreachable through this
                    // crate's own public CLI surface, and surfaced as an
                    // internal error rather than silently reusing a stale or
                    // wrong offset list if that ever stops holding (#1064).
                    let (spans, split_error) = split_json_values(raw.as_bytes());
                    if spans.len() < parsed.len() {
                        return Ok(Err(anyhow::anyhow!(
                            "internal error: the JSON splitter found {} values where the \
                             stream parse found {}",
                            spans.len(),
                            parsed.len()
                        )));
                    }
                    // The malformed value starts at the first span the parse
                    // did not produce a value for, or where the splitter
                    // itself gave up.
                    let malformed_start = parse_error.is_some().then(|| {
                        spans
                            .get(parsed.len())
                            .map(|&(start, _)| start)
                            .or(split_error)
                            .unwrap_or(raw.len())
                    });
                    // A number or literal the fault's own byte completes is
                    // never read (#5635), as on the resuming route.
                    if let (Some(start), Some(&span)) = (
                        malformed_start,
                        parsed.len().checked_sub(1).and_then(|i| spans.get(i)),
                    ) {
                        if bare_token_lost_to_fault(raw.as_bytes(), span, start, args.stream) {
                            parsed.pop();
                        }
                    }
                    let ends: Vec<usize> = spans
                        .iter()
                        .take(parsed.len())
                        .map(|&(_, end)| end)
                        .collect();
                    locations.extend_from_ends(src, &raw, seam.clone(), lossy, &ends, parsed.len());
                    if let Some(start) = malformed_start {
                        error_line = parse_error_line(raw.as_bytes(), start, seam, args.stream);
                    }
                }
                values.extend(parsed);
                // jq's parser stops at the first malformed value: nothing
                // after it is read, this file or any later one, and the error
                // is raised once the documents before it have been (#2961).
                if let Some(error) = parse_error {
                    trailing_error = Some(TrailingParseError {
                        error,
                        source: u32::try_from(src).unwrap_or(u32::MAX),
                        line: error_line as u64,
                        seq_warning: false,
                        as_parse_error: false,
                    });
                    break;
                }
            }

            // Scoped to `!args.slurp` (#1541): under slurp, `locations` is left
            // empty by design (the branches above skip their pushes), so this
            // invariant no longer holds there and isn't meaningful to check --
            // the real slurp-mode invariant is `InputLocations::single`'s own
            // unconditional single push, asserted independently by `run_jq`'s
            // `debug_assert_eq!(inputs.len(), locations.per_value().len())`.
            if !args.slurp && !lazy_inputs {
                debug_assert_eq!(locations.len(), values.len(), "one location per value");
            }
        }
        // ADR-0033 step 5 (#7987): the loop met a trigger (a fault, or a lone source's first byte
        // that is not UTF-8). Its values before the last sync point ahead of it stand, and jq's
        // reader model reads the rest of the input from there, over the sources as they were read.
        model_read::enter_after_trigger(
            &model_files,
            &model_sources,
            &lossy_sources,
            &bom_cuts,
            model_read::Sink {
                values: &mut values,
                locations: &mut locations,
                errors: &mut resumed_errors,
            },
        );
    }

    // #5661: a lazy candidate's tail is set on whichever route took the stream, as every other
    // stream's is above.
    // #6146: a `--seq` stream's is recorded from its own reader's values (`seq_eof_tail`).
    debug_assert_eq!(
        locations.eof_tail.is_some(),
        records_eof || (track_eof && !args.slurp && seq_stream_shape),
        "the end of stream is recorded where it can be read"
    );

    // Slurp mode: wrap all inputs in an array
    if args.slurp {
        take_unopened_tail(&mut locations);
        let at = match locations.slurp_eof(slurp_eof_line) {
            Some((src, line)) => locations.resolve(src, line),
            None => InputLocation::unknown(),
        };
        // #6589: a read that places its failures among its warnings knows whether one stopped it.
        let array_lost = if seq_slurp_places_failures(args) {
            seq_slurp_stopped
        } else if seq_slurp_defers_failures(args) {
            // #6599: no main loop reads the stream under `-n`, so no failure stops it: a fault the
            // slurp's own call met is queued ahead of the array, and one it did not is queued
            // behind it.
            false
        } else {
            slurped_array_lost(
                args.seq,
                any_open_failure,
                seq_warned || trailing_error.as_ref().is_some_and(|t| t.seq_warning),
            )
        };
        let slurped = if array_lost {
            Vec::new()
        } else {
            vec![OwnedValue::array_from(values)]
        };
        // #6019: the faults a stream held come out of `input` one per call, all of them ahead of
        // the array, the one that ended the stream included. Each names its file by the table
        // `locations` holds, so the array's location is one entry in that table.
        if resume_slurp_done {
            let (src, line) = locations
                .slurp_eof(slurp_eof_line)
                .unwrap_or((0, UNKNOWN_LINE));
            let mut slurped_locations = InputLocations::new(locations.files().to_vec());
            slurped_locations.unopened_tail = locations.unopened_tail;
            // #6480: the faults go ahead of the array, the one at the end of the text included.
            slurped_locations.fault_at_tail = locations.fault_at_tail;
            slurped_locations.push(src as usize, line as usize);
            let mut ahead: Vec<(usize, TrailingParseError)> = resumed_errors
                .into_iter()
                .map(|(_, fault)| (0, fault))
                .collect();
            ahead.extend(trailing_error.take().map(|fault| (0, fault)));
            return Ok(Ok((slurped, slurped_locations, None, ahead)));
        }
        // No array, no location: the queue of a program that reads `input` holds nothing (#6589).
        let slurped_locations = if array_lost {
            InputLocations::new(locations.files().to_vec())
        } else if seq_slurp_defers_failures(args) {
            // #6599: a fault the queue raises names the file it was met in by its index in the
            // whole table, and a read of the array reaches the failures up to its source, so the
            // table stays whole and the array is one entry in it, at the last source
            // (`single_at_end` keeps only the array's own file).
            let (src, line) = locations
                .slurp_eof(slurp_eof_line)
                .unwrap_or((0, UNKNOWN_LINE));
            let mut slurped = InputLocations::new(locations.files().to_vec());
            slurped.unopened_tail = locations.unopened_tail;
            slurped.push(src as usize, line as usize);
            slurped
        } else {
            InputLocations::single_at_end(at, locations.unopened_tail)
        };
        Ok(Ok((
            slurped,
            slurped_locations,
            // A plain-JSON parse error fails `--slurp` outright instead
            // (above); only `--seq`'s deferred warning follows the array
            // (#3201).
            {
                debug_assert!(trailing_error
                    .as_ref()
                    .is_none_or(|t| t.seq_warning || t.line == UNKNOWN_LINE));
                trailing_error
            },
            resumed_errors,
        )))
    } else {
        Ok(Ok((values, locations, trailing_error, resumed_errors)))
    }
}

/// Whether the faults of a `--seq` stream's reader are queued for `input`/`inputs` to raise
/// (#5640), where a plain run prints each as an ignored parse error before the program runs:
/// under `-n`, and without `-s` (#6137 for a program that reads `input`/`inputs`, #6147 for any
/// other). jq's `input` raises a fault it reads as an error, and its main loop prints one it pops as ignored and reads
/// on, so the records after a fault pair with the main loop as they do in jq. `-s` reads the whole
/// stream before the program runs, warning as it goes. Only a `--seq` stream read as JSON texts
/// has the reader: `-R` and `--input-dsv` take over from it. `--stream`/`--stream-errors` read it
/// with the streaming parser ([`seq_by_stream_reader`]) and take the same route: its faults
/// (`--stream`) wait in the queue as the record reader's do, and a failure is said by the read that
/// reaches the file (#6725).
fn seq_faults_queued(args: &JqCommand, track_eof: bool) -> bool {
    args.seq
        && !args.raw_input
        && args.input_dsv.is_none()
        && (args.null_input || (track_eof && !args.slurp))
}

/// Whether a `--seq` run holds the reader's faults in the input queue whatever the program is: a
/// program with no `-n` and no `-s`, over a stream read as JSON texts. jq's main loop prints each
/// fault when it reaches it, after the values before it (#6147).
fn seq_faults_by_queue(args: &JqCommand) -> bool {
    seq_faults_queued(args, true) && !args.null_input
}

/// The `--seq` reader's faults ([`crate::cli::jq_seq_reader::walk_stream_collecting`]) as the parse
/// errors the input queue holds, each with how many values come before it (#5640).
fn seq_fault_errors_of(
    faults: Vec<crate::cli::jq_seq_reader::SeqFault>,
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    slurp: bool,
) -> Vec<(usize, TrailingParseError)> {
    faults
        .into_iter()
        .map(|fault| {
            let source = raw_bytes
                .get(fault.source)
                .and_then(|(index, _)| *index)
                .unwrap_or(0);
            (
                // `-s` reads the whole stream into one array, so every fault the reader
                // met is raised by a read before that array is handed over.
                if slurp { 0 } else { fault.values_before },
                TrailingParseError {
                    error: EvalError::new(fault.body),
                    source: if fault.position_lost {
                        NO_SOURCE
                    } else {
                        u32::try_from(source).unwrap_or(u32::MAX)
                    },
                    line: if fault.position_lost {
                        UNKNOWN_LINE
                    } else {
                        fault.line as u64
                    },
                    seq_warning: false,
                    as_parse_error: false,
                },
            )
        })
        .collect()
}

/// Whether `value` is the `--stream-errors` event of a parse error at the end of the text: the
/// `[message, path]` a path event (`[[...], leaf]`) is told from by its string first element.
fn is_eof_fault_event(value: &OwnedValue) -> bool {
    value
        .as_array()
        .and_then(|event| event.first())
        .and_then(OwnedValue::as_str)
        .is_some_and(fault_is_at_eof)
}

/// Whether a plain `--stream` walk (#5498) is read by the stream reader through the input queue:
/// a program with no `-n` and no `-s`, over JSON documents. Under `-n` the program asks for its
/// inputs itself, and `-s` holds the whole array.
fn stream_walk_by_reader(args: &JqCommand) -> bool {
    args.stream && !args.stream_errors && plain_walk_over_json(args)
}

/// Whether a plain `--stream-errors` walk is read by the stream reader through the input queue
/// (#7571), as a plain `--stream` walk is ([`stream_walk_by_reader`]): it held every event of the
/// input as an owned value before the program ran, about 34 times the input (350 MB for 9.7 MB of
/// NDJSON). Kept apart from [`stream_walk_by_reader`] because a fault is an event here, which the
/// main loop hands the program, where under `--stream` it prints as a parse error.
fn stream_errors_walk_by_reader(args: &JqCommand) -> bool {
    args.stream_errors && plain_walk_over_json(args)
}

/// Whether either plain walk is read by the stream reader ([`stream_walk_by_reader`],
/// [`stream_errors_walk_by_reader`]): the gate of the reader's seeding, its reading in chunks, and
/// the queue the main loop pops.
fn walk_by_stream_reader(args: &JqCommand) -> bool {
    stream_walk_by_reader(args) || stream_errors_walk_by_reader(args)
}

/// The shape both plain stream walks share: no `-n`, no `-s`, JSON documents and not `--seq`.
fn plain_walk_over_json(args: &JqCommand) -> bool {
    !args.null_input && !args.slurp && args.input_dsv.is_none() && !args.raw_input && !args.seq
}

/// The source tag and line an input of the stream reader is placed at: `(source, line)` as the
/// reader gives it, with a closed input (`input_filename` is `null`, `input_line_number` is `0`)
/// and a source that never opened placed where the rest of the queue puts them.
fn stream_location(
    sources: &[(Option<usize>, Vec<u8>)],
    (source, line): (usize, usize),
) -> (usize, usize) {
    if line == crate::cli::jq_stream_errors::CLOSED {
        (0, UNKNOWN_LINE as usize)
    } else {
        // `get` and not an index: a slurped array has a location even when no file opened
        // (`--stream -s` over only a missing file is `[]`, #6006).
        (sources.get(source).and_then(|raw| raw.0).unwrap_or(0), line)
    }
}

/// The walk of a `--seq` stream read whole: the reader model's in its `--seq` mode
/// ([`model_seq::walk_whole`], #7987 step 10a). `tail` is whether a last file did not open, and how
/// many opened.
fn seq_whole_walk(
    raw_bytes: &[(Option<usize>, Vec<u8>)],
    args: &JqCommand,
    collect_faults: bool,
    (unopened_tail, opened): (bool, usize),
    emit: &mut dyn FnMut(&str, usize),
) -> crate::cli::jq_seq_reader::SeqStreamWalk {
    model_seq::walk_whole(
        raw_bytes,
        args.slurp,
        collect_faults,
        unopened_tail && !seq_tail_pushed(raw_bytes, opened),
        emit,
    )
}

/// Whether `raw_bytes` already ends in the empty source of a last file that did not open (#6584),
/// which the `--seq` readers read as one more source: the model's walk is not given a second.
fn seq_tail_pushed(raw_bytes: &[(Option<usize>, Vec<u8>)], opened: usize) -> bool {
    raw_bytes
        .last()
        .is_some_and(|(tag, raw)| raw.is_empty() && *tag == Some(opened))
}

/// Whether `--seq` is read by the streaming parser in its record-sequence mode (#6115): with
/// `--stream` or `--stream-errors`, and not under `-R` or `--input-dsv`, which take over the input.
/// One definition for the read in `get_inputs` and for the main loop that warns about its faults.
fn seq_by_stream_reader(args: &JqCommand) -> bool {
    args.seq && !args.raw_input && args.input_dsv.is_none() && (args.stream || args.stream_errors)
}

/// Whether `args` slurp a `--seq` stream with `--stream-errors` (#6773): the stream reader's fault is
/// an event of the stream, met at the read of the last file that failed, so a failed file in the
/// middle of the list is a source of the read (`failed_as_sources`). `--seq -s --stream` is not:
/// its fault is a warning, placed by [`seq_slurp_places_failures`] (#6764).
fn seq_slurp_by_stream_errors(args: &JqCommand) -> bool {
    seq_by_stream_reader(args) && args.slurp && args.stream_errors
}

/// Whether a `--seq -s` read reports its open failures among the reader's warnings (#6589), as
/// jq's reader reaches each file: a stream read as JSON texts by the record reader, outside `-n`
/// (where the program's `input` reads the stream). jq's main loop reads the whole slurp in its
/// first call, and stops at the first warning it meets once a file has failed to open: the array
/// is then lost, and nothing after that warning is read or reported.
fn seq_slurp_places_failures(args: &JqCommand) -> bool {
    args.seq
        && args.slurp
        && !args.null_input
        && !args.raw_input
        && args.input_dsv.is_none()
        && !seq_by_stream_reader(args)
}

/// Whether a `--seq -s -n` read leaves its open failures to the reads of the program's `input`
/// (#6599), as [`defer_open_failures`] does for the non-slurp queue (#6475): the same stream as
/// [`seq_slurp_places_failures`] reads, under `-n`. `--seq --stream` under `-n` defers its failures
/// the same way, from its own branch of `read_inputs` (#6676).
fn seq_slurp_defers_failures(args: &JqCommand) -> bool {
    args.seq
        && args.slurp
        && args.null_input
        && !args.raw_input
        && args.input_dsv.is_none()
        && !seq_by_stream_reader(args)
}

/// Whether a `--seq --stream -s` run reports its open failures among the stream reader's warnings
/// (#6676), as [`seq_slurp_places_failures`] does for the record reader: jq's main loop reads the
/// whole slurp in its first call, before the program runs, whether or not the program reads `input`,
/// and a warning met once a file has failed to open stops it with the array lost. A file is opened,
/// and a failure said, when the reader gets to it, so a warning met before it leaves the array, and
/// the end of the stream counts a directory given last. What the program's `input` reads comes after
/// all of that: the events and the one fault the slurp's last call left behind the array, then the
/// end of the stream.
fn seq_stream_slurp_places_failures(args: &JqCommand) -> bool {
    seq_by_stream_reader(args) && !args.stream_errors && args.slurp && !args.null_input
}

/// Reports the held open failures of [`seq_slurp_places_failures`] that sit before the opened
/// source `source` (`usize::MAX` for the end of the stream), and answers whether any failure has
/// been reported by now, so that a warning met there stops jq's main loop.
fn report_held_open_failures(
    held: &mut std::collections::VecDeque<(usize, InputFileOpenError)>,
    source: usize,
    open_failed: &mut bool,
) -> bool {
    while held.front().is_some_and(|&(at, _)| at <= source) {
        if let Some((_, failure)) = held.pop_front() {
            report_unopenable_input(&failure, open_failed);
        }
    }
    *open_failed
}

/// Whether a `--seq` slurp has no array to print (#6481): jq's main loop reads no further once a
/// file has failed to open, and a stream that holds a fault has the fault, not the array, in its
/// last call, so with a file that did not open the warning is all there is and the run exits 2.
/// `seq_slurp` says the run is one that reads the stream whole, `faulted` that it holds a fault.
/// One definition for the two routes that read a `--seq` stream. The record reader's plain `-s`
/// route places each failure among its warnings instead, and so knows where the loop stopped
/// ([`seq_slurp_places_failures`], #6589).
fn slurped_array_lost(seq_slurp: bool, any_open_failure: bool, faulted: bool) -> bool {
    seq_slurp && any_open_failure && faulted
}

/// Whether `--stream -s` (#5498) is read by the stream reader: the array holds the events, and the
/// first fault is the parse error jq raises.
fn stream_slurp_by_reader(args: &JqCommand) -> bool {
    args.stream
        && !args.stream_errors
        && args.slurp
        && args.input_dsv.is_none()
        && !args.raw_input
        && !args.seq
}

mod input_locations;
pub(crate) use input_locations::line_seed;
use input_locations::*;

/// The walk [`seq_plain_json_inputs`] hands on (#6620).
struct HandedWalk {
    walk: Box<crate::cli::jq_seq_reader::SeqStreamWalk>,
    /// Whether it recorded the reader's faults, as the route that queues them asks.
    collect_faults: bool,
    /// The length of the bytes it walked.
    len: usize,
}

/// What [`seq_plain_json_inputs`] read and walked of a `--seq` stream it found not clean, for the
/// materializing route to take instead of reading and walking it again (#6620).
struct SeqPreread {
    /// The files named on the command line; none for stdin.
    named: Vec<PathBuf>,
    /// The source's length, which the route that takes the walk checks against the bytes it has.
    len: usize,
    /// Where stdin's bytes are in memory (they move to [`STDIN_PUSHBACK`] and back without being
    /// copied), so that the read that takes them is known to hold the bytes the walk saw; 0 for a
    /// named source.
    stdin_at: usize,
    /// The files that opened and their bytes, for a named source (stdin's are in
    /// [`STDIN_PUSHBACK`]).
    prepared: Option<PreparedInputs>,
    /// The walk ([`model_seq::walk_whole`]'s).
    walk: Box<crate::cli::jq_seq_reader::SeqStreamWalk>,
    /// Whether that walk recorded the reader's faults, as the route that queues them asks.
    collect_faults: bool,
}

thread_local! {
    /// The walk [`seq_plain_json_inputs`] hands the materializing route (#6620).
    static SEQ_PREREAD: RefCell<Option<SeqPreread>> = const { RefCell::new(None) };
    /// Stdin's bytes, read by [`seq_plain_json_inputs`] and handed back when the stream is not
    /// the clean kind it serves (#5674): stdin can be read once, and the materializing route
    /// reads it through [`read_stdin_bytes`].
    static STDIN_PUSHBACK: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    /// The named source [`seq_plain_json_inputs`] read and found not clean, when it has no walk to
    /// hand on (#7200): the files named and what it read of them, for the read that would otherwise
    /// open them again.
    static NAMED_PUSHBACK: RefCell<Option<(Vec<PathBuf>, PreparedInputs)>> = const { RefCell::new(None) };
    /// The read of stdin that failed before the probe of a pipe saw 4 MiB (#7024): the route that reads
    /// stdin whole reports it, as it would have had it made the read itself.
    static STDIN_PUSHBACK_ERROR: RefCell<Option<std::io::Error>> = const { RefCell::new(None) };
    /// A source the stream reader was reading failed part-way (#5498): jq reports it and exits 2.
    static INPUT_READ_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Where the first input that would not open was among the ones that did, as the queue's
    /// source tags count them (#6006): jq's main loop reads no further input once its reader has
    /// moved past it.
    static FIRST_OPEN_FAILURE_AT: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
    /// The input files that would not open, which `input`/`inputs` have not reached yet (#6475):
    /// each with the number of files that opened before it, in order. jq opens a file when its
    /// reader has read the one before and asks for more, so a failure is said then, and not at
    /// all by a program that stops reading earlier.
    static PENDING_OPEN_FAILURES: RefCell<std::collections::VecDeque<(usize, InputFileOpenError)>> =
        const { RefCell::new(std::collections::VecDeque::new()) };
    /// Whether the read hook is installed for failures found as the run goes (#7024): `-R` and
    /// `input`/`inputs` (#7197) over a long list of files open each when they reach it, so none is
    /// pending when the queue is seeded.
    static RAW_OPEN_FAILURES_POSSIBLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether a pending failure was reported by a read, which makes the run exit 2 (#6475).
    static LAZY_OPEN_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the pending failure is a directory last in a slurp that reads `input` (#6604): the
    /// read that finds the stream at its end says it, where every other route leaves it out. The
    /// `--seq -s -n` routes do not set it (#6676): their array read reaches the directory like any
    /// other read ([`reach_last_directory`]), and a stream warned of at its end has no such read.
    static SLURP_DIRECTORY_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether a read has reached the directory that is the last file, outside a slurp (#6615):
    /// jq's reader then counts the failure, and says it on the program's next read.
    static LAST_DIRECTORY_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether a read has been made since a slurp's last directory was left to the reads (#6789):
    /// the slurp's own read went through the directory, and the program's next read says it.
    static SLURP_READ_SEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the failure being reported is reported by such a read, and not by the run's own
    /// flush of what its reads did not reach.
    static REPORTED_BY_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the read in progress is the main loop's own (#6604), and not the program's.
    static MAIN_LOOP_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the program itself reads `input`, `inputs` or `input_line_number` (#6522), which
    /// [`read_inputs`]' `track_eof` cannot say for `--seq`: its main loop reads through the queue
    /// whatever the program is.
    static PROGRAM_READS_INPUTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the program calls `input` or `inputs` (#6774): the part of
    /// [`PROGRAM_READS_INPUTS`] that reads the text after the read it is in. `input_line_number`
    /// asks where the read stands and reads nothing, so a warning it cannot reach is not said.
    static PROGRAM_PULLS_INPUTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the program calls `halt` or `halt_error` (#7775), so its main loop can stop before the
    /// last input: [`windowed_seq_file`] then reads no file whole before the first record runs.
    static PROGRAM_HALTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the plain JSON stream [`get_inputs`] read opens with part of the byte-order mark and
    /// departs from it (#7863): jq's parser stays in that fault, so every read of `input` after
    /// the first meets `Malformed BOM` again, and [`seed_input_queue`] arms the queue to do so.
    static BROKEN_MARK_STREAM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The name of the last file named, when it did not open (#6480), for [`get_inputs`] to give a
    /// source of its own.
    static UNOPENED_TAIL_NAME: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Whether the last value of the text completes only at its end (#6480), for
    /// [`take_unopened_tail`] to hand to the locations with the name above.
    static LAST_VALUE_AT_TAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the text's first fault is at its end (#6480), for [`take_unopened_tail`].
    static FAULT_AT_TAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the first fault of the text is at its end (#6480): the read of that fault sent
    /// jq's reader past the last file, so it reaches every pending failure.
    static FAULT_ENDS_TEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// For each fault the `--seq` reader holds, in the order its reads deliver them, whether the
    /// fault is at the end of the text (#6643): a stream that faults in the middle and at its end
    /// has one of each, and only the read of the last reaches a directory given last. Empty where
    /// [`FAULT_ENDS_TEXT`] decides alone. A `-n` slurp's text with several faults fills it too
    /// (#6625), in `seed_input_queue` after `defer_open_failures` has cleared it.
    static SEQ_FAULT_ENDS: RefCell<std::collections::VecDeque<bool>> =
        const { RefCell::new(std::collections::VecDeque::new()) };
}

/// Leaves `failures` for the reads of the `input` queue to report as they reach them (#6475).
/// `fault_ends_text` says the text the files make first faults at its end, which a read reaches
/// only by asking past the last file (#6480).
fn defer_open_failures(failures: Vec<(usize, InputFileOpenError)>, fault_ends_text: bool) {
    PENDING_OPEN_FAILURES.with(|pending| *pending.borrow_mut() = failures.into());
    FAULT_ENDS_TEXT.with(|ends| ends.set(fault_ends_text));
    SEQ_FAULT_ENDS.with(|ends| ends.borrow_mut().clear());
}

/// Whether `--seq`'s own reader over the text the files `raws` make faults, and only before the end
/// of the text (#6610): a fault in the middle of the stream stops a program that reads it before a
/// read past the last file is made. The reader's report of what it holds open at the end
/// (`... at EOF`) is raised by that read instead, which reaches a directory last, and a stream
/// holding both is not told apart by the hook, which treats every fault read alike.
fn seq_faults_all_before_end(raws: &[Vec<u8>], unopened_tail: bool) -> bool {
    let sources: Vec<(Option<usize>, Vec<u8>)> = raws
        .iter()
        .enumerate()
        .map(|(at, raw)| (Some(at), raw.clone()))
        .collect();
    let walk = crate::cli::jq_seq_reader::walk_stream_collecting(
        &sources,
        false,
        true,
        crate::cli::jq_seq_reader::Tail::of(unopened_tail),
        &mut |_| {},
    );
    !walk.faults.is_empty()
        && walk
            .faults
            .iter()
            .all(|fault| !fault_is_at_eof(&fault.body))
}

/// For each fault `--seq`'s own reader holds over the text the files `raws` make, in order, whether
/// it is at the end of the text (#6643), for [`SEQ_FAULT_ENDS`]. Empty for a stream without a fault.
fn seq_fault_ends(raws: &[Vec<u8>], unopened_tail: bool) -> Vec<bool> {
    let sources: Vec<(Option<usize>, Vec<u8>)> = raws
        .iter()
        .enumerate()
        .map(|(at, raw)| (Some(at), raw.clone()))
        .collect();
    crate::cli::jq_seq_reader::walk_stream_collecting(
        &sources,
        false,
        true,
        crate::cli::jq_seq_reader::Tail::of(unopened_tail),
        &mut |_| {},
    )
    .faults
    .iter()
    .map(|fault| fault_is_at_eof(&fault.body))
    .collect()
}

/// Whether `--seq`'s own reader reads the text the files `raws` make without a fault (#6555): no
/// diagnostic, so each value is read
/// where a JSON stream's is and nothing else comes out of the input queue. That holds for
/// `--stream` and `--stream-errors` too, whose events of a clean record stream are placed as their
/// values'. A slurp reads every file before the program runs, so this is asked only of a run
/// without `-s`. Since #6584 it decides only a run whose last failure is not a source of its own
/// (a directory), the rest being placed by `seq_readers_place_reads`.
fn seq_text_reads_clean(raws: &[Vec<u8>], unopened_tail: bool) -> bool {
    let sources: Vec<(Option<usize>, Vec<u8>)> = raws
        .iter()
        .enumerate()
        .map(|(at, raw)| (Some(at), raw.clone()))
        .collect();
    let mut warned = false;
    // Collecting the faults, as the queue's own walk does.
    let walk = crate::cli::jq_seq_reader::walk_stream_collecting(
        &sources,
        false,
        true,
        crate::cli::jq_seq_reader::Tail::of(unopened_tail),
        &mut |_| {
            warned = true;
        },
    );
    !warned && walk.faults.is_empty()
}

/// The open failures jq's reader reaches before its parser stops (#6485): it opens the files in
/// order, so one is reported when the reader has read the file before it, and a fault in the text
/// stops the main loop, which opens no file after it. A failure sits after the `at` files that
/// opened before it. A fault at the end of the text is met after the last file (#6476), and a run
/// with no fault reads them all. Only a JSON text has such a fault: `-R`, `--seq`, DSV and
/// `--stream-errors` read on past one.
fn open_failures_reached<'a>(
    failures: &'a [(usize, InputFileOpenError)],
    raws: &[Vec<u8>],
    args: &JqCommand,
    main_loop_only: bool,
) -> &'a [(usize, InputFileOpenError)] {
    if failures.is_empty()
        // `--validate` is its own, stricter check of the files, which reports in its own order.
        || args.validate
    {
        return failures;
    }
    if args.raw_input || args.seq || args.input_dsv.is_some() || args.stream_errors {
        // #6522: these read on past a fault, but jq's main loop still ends the run one value past
        // the first open failure: a failure after the file that value comes from is never
        // reached, when the file holds the whole value.
        if main_loop_only {
            // #6646: a `--seq --stream` text whose last file before the failure ends in a
            // container with a scalar before its closer holds that closer's event back until
            // the next read, which is the open of the failed file: the main loop ends there, so
            // the failures after the first are not reached.
            if held_back_closer_before(args, raws, &failures[0]) {
                return &failures[..1];
            }
            // #6732: the stream parser's own first yield past the first failure says which file the
            // value the main loop reads comes from, and what its reader has asked of the failures
            // by then.
            if plain_stream_errors(args) {
                match first_yield_past_failure(raws, failures[0].0) {
                    Some(YieldPast::EndOfText) => return failures,
                    Some(YieldPast::File(file)) => {
                        let reached = failures.iter().take_while(|&&(at, _)| at <= file).count();
                        return &failures[..reached];
                    }
                    None => {}
                }
            }
            // The first file with bytes from the first failure on holds the value, or the end of
            // one that started before it. A line with no newline goes on into the next file with
            // bytes; the other readers stop where they cannot tell.
            let mut files = raws
                .iter()
                .enumerate()
                .skip(failures[0].0)
                .filter(|(_, raw)| !raw.is_empty());
            let file = if args.raw_input || args.input_dsv.is_some() {
                files
                    .find(|(_, raw)| first_value_completes_in(raw, args))
                    .map(|(at, _)| at)
            } else {
                files
                    .next()
                    .filter(|(at, _)| first_value_completes_at(raws, *at, args))
                    .map(|(at, _)| at)
                    // #6732: a first event that a file hands on to the next (`1` then `1\n`) is
                    // read where the files together complete it.
                    .or_else(|| {
                        plain_stream_errors(args)
                            .then(|| first_event_completing_file(raws))
                            .flatten()
                            .filter(|&file| file >= failures[0].0)
                    })
            };
            if let Some(file) = file {
                let reached = failures.iter().take_while(|&&(at, _)| at <= file).count();
                return &failures[..reached];
            }
        }
        return failures;
    }
    match first_stream_fault(raws) {
        Some((file, false)) => {
            let reached = failures.iter().take_while(|&&(at, _)| at <= file).count();
            &failures[..reached]
        }
        _ => failures,
    }
}

/// Whether `args` read JSON text with `--stream-errors` and no `--seq`: jq's streaming parser reads
/// the files as one stream, so a file that did not open is an empty read in it and a closing event
/// the file before it held back is read there (#6646).
fn plain_stream_errors(args: &JqCommand) -> bool {
    args.stream_errors && !args.seq && !args.raw_input && args.input_dsv.is_none()
}

/// Whether `args` slurp JSON text through jq's streaming parser without `--seq` (`-s --stream`,
/// `-s --stream-errors`, #6730): the files are one stream there too, so a file that did not open is
/// an empty read of it.
fn slurp_by_stream_parser(args: &JqCommand) -> bool {
    args.slurp
        && !args.seq
        && !args.raw_input
        && args.input_dsv.is_none()
        && (args.stream || args.stream_errors)
}

/// Whether the source read just before `failure` ends in a closing event the stream parser holds
/// back until the next read (#6646), which is the read of the failed file: the main loop ends
/// there. A file between the two, even an empty one, takes that read, and the failure is then met
/// by a later one. `--seq --stream` and `--stream-errors` read with the streaming parser, as does
/// plain `--stream-errors`.
fn held_back_closer_before(
    args: &JqCommand,
    raws: &[Vec<u8>],
    failure: &(usize, InputFileOpenError),
) -> bool {
    let streams = (args.seq && (args.stream || args.stream_errors)) || plain_stream_errors(args);
    // A directory is a source of its own, which the failure is placed after (#6472); a file that
    // did not open is placed at the source it would have been, which is an empty one on the routes
    // that give it one (#6646), and at the end of the sources for the last file named.
    let (at, ref error) = *failure;
    let own = if error.is_directory() { at - 1 } else { at };
    streams
        && own.checked_sub(1).is_some_and(|before| {
            raws.get(before).is_some_and(|raw| {
                // A fault met before the end (`1` after a value with no separator) is raised
                // where it is, and the closer after it is not the read the directory takes.
                // #6732: that holds for a closer that is a whole value of its own file too
                // (`[1,2` then `{"a":1}` faults at the `{`).
                let faults_before_end = plain_stream_errors(args)
                    && matches!(first_stream_fault(&raws[..=before]), Some((_, false)));
                !faults_before_end
                    && (closing_event_lags(raw, args.seq)
                        // #6732: the files are one byte stream, so the closer may belong to a
                        // container an earlier file left open, which the file alone is not a value
                        // of. A file between, even an empty one, takes the read, so the closer is
                        // its own.
                        || (plain_stream_errors(args)
                            && !raw.is_empty()
                            && !last_read_fills_buffer(raw)
                            && closer_lags_in_joined_text(&raws[..=before])))
            })
        })
}

/// Where the first thing `--stream-errors` yields past the first open failure comes from (#6732).
enum YieldPast {
    /// The parse error that ends the text, or a value completed only by asking past the last file:
    /// the reader has opened, and counted, every file that did not open by then.
    EndOfText,
    /// A value or a fault read while the parser was in this file.
    File(usize),
}

/// The first thing the stream parser yields once its reader is past the first open failure (one
/// that opened after `first_failure` files). A number or a literal the files end in completes only
/// when the reader asks for more, so the yield may come from a file past a second failure (`[` then
/// `1 2` then `[`: the fault is raised in the third file) or from the end of the text (`[` then
/// `1 2`), and jq has by then opened, and counted, every file that did not open before it. `None`
/// for a text longer than [`crate::cli::jq_stream_errors::FIRST_EVENT_PREFIX_LIMIT`], which is not read
/// for it, and for a stream that yields nothing past the failure.
fn first_yield_past_failure(raws: &[Vec<u8>], first_failure: usize) -> Option<YieldPast> {
    if raws.iter().map(Vec::len).sum::<usize>()
        > crate::cli::jq_stream_errors::FIRST_EVENT_PREFIX_LIMIT
    {
        return None;
    }
    let sources: Vec<(Option<usize>, Vec<u8>)> = past_stream_bom(raws)
        .into_iter()
        .enumerate()
        .map(|(at, text)| (Some(at), text.to_vec()))
        .collect();
    let mut reader = crate::cli::jq_stream_errors::Reader::new(&sources[..]);
    while let Some(yielded) = reader.next_yielded() {
        if yielded.location.0 >= first_failure {
            // Only a fault is placed here: a value is placed by the rules below.
            let fault = yielded.error.as_deref()?;
            // One at the end of the text is raised by the read that asks past the last file.
            return Some(if fault_is_at_eof(fault) {
                YieldPast::EndOfText
            } else {
                YieldPast::File(yielded.location.0)
            });
        }
    }
    None
}

/// Whether the text the files `raws` make, read as one stream, ends in a closing event the stream
/// parser holds back (#6732): its last byte closes a container, and the byte before it is a
/// scalar's. [`closing_event_lags`] asks the same of one file that is a whole value; here the closer
/// may close a container an earlier file opened (`[` then `{"a":1}`, `[[` then `1]`), so the whole
/// stream is scanned, and a text whose brackets do not match, which faults, does not lag.
fn closer_lags_in_joined_text(raws: &[Vec<u8>]) -> bool {
    let total: usize = raws.iter().map(Vec::len).sum();
    let (mut open, mut in_string, mut escaped) = (Vec::new(), false, false);
    let mut previous = 0u8;
    for (at, &byte) in raws.iter().flatten().enumerate() {
        if in_string {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
            previous = byte;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' => open.push(b']'),
            b'{' => open.push(b'}'),
            b']' | b'}' => {
                if open.pop() != Some(byte) {
                    return false;
                }
                if at + 1 == total {
                    return !matches!(previous, b'[' | b'{' | b']' | b'}' | b',' | b':');
                }
            }
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            _ => {}
        }
        previous = byte;
    }
    false
}

/// Whether the last read of the file `raw` fills jq's `fgets` buffer, so that a read of the same
/// file that returns nothing follows it (#6760). One definition for [`closing_event_lags`] and the
/// joined-text test of [`held_back_closer_before`] (#6732), which must agree on it.
fn last_read_fills_buffer(raw: &[u8]) -> bool {
    crate::cli::jq_seq_reader::fgets_reads(raw)
        .last()
        .is_some_and(|read| read.fills(JQ_READER.read_len))
}

/// Whether the last record of the `--seq` text `raw` leaves jq's stream parser holding its closing
/// event until the next read (#6646): a top-level container that ends at the last byte of the text,
/// whose closer follows a scalar. `[1]`, `{"a":"b"}`, `[[],1]` and `[1,2]` do; `[]`, `[[1]]`,
/// `{"a":{}}` and a text with a byte after the closer (`[1]\n`) do not, as the closer then reads
/// with the scalar's own token. Captured from jq 1.7.1.
///
/// `seq` is a `--seq` stream, whose last record is what follows its last record separator; plain
/// JSON's last value is the text's end (#6646).
fn closing_event_lags(raw: &[u8], seq: bool) -> bool {
    // A last read that fills jq's buffer is followed by a read of the same file that returns
    // nothing, and the closer comes out of that one, in the file itself (#6760).
    if last_read_fills_buffer(raw) {
        return false;
    }
    let record = if seq {
        raw.rsplit(|&b| b == 0x1e).next().unwrap_or(raw)
    } else {
        raw
    };
    let start = record
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .unwrap_or(record.len());
    let record = &record[start..];
    let [b'[' | b'{', .., b']' | b'}'] = record else {
        return false;
    };
    // A text that is not one well-formed value (`[1}`, `{"a"}`) faults, and jq reports differently.
    if serde_json::from_slice::<serde::de::IgnoredAny>(record).is_err() {
        return false;
    }
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    let mut previous = 0u8;
    for (at, &byte) in record.iter().enumerate() {
        if in_string {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
            previous = byte;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => {
                depth = match depth.checked_sub(1) {
                    Some(depth) => depth,
                    None => return false,
                };
                if depth == 0 {
                    // The top-level closer is the last byte, and a scalar's last byte is before it.
                    return at + 1 == record.len()
                        && !matches!(previous, b'[' | b'{' | b']' | b'}' | b',' | b':');
                }
            }
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            _ => {}
        }
        previous = byte;
    }
    false
}

/// Whether the first value a reader takes from `raw` (a line for `-R`, a record for `--seq` or
/// `--input-dsv`, an event for `--stream-errors`) is complete inside it, so that reading it asks for
/// no more of the files after it (#6522, #6585). `false` where it cannot tell.
fn first_value_completes_in(raw: &[u8], args: &JqCommand) -> bool {
    if let Some(delimiter) = args.input_dsv {
        // A record still open at the end of a file is joined to the next file's (#6601) and read
        // from the file it ends in, so the first row after a missing file is read from the first
        // file past it that has bytes, whichever file closes it (#6585). A file that is still
        // open at its end and has no earlier record in it is the last that opened (the join has
        // emptied any other), and its one row asks for the next file (#6669), as `-R`'s line with
        // no newline does.
        open_dsv_record_start(raw, dsv_config(delimiter).quote_char) != Some(0)
    } else if args.raw_input {
        raw.contains(&b'\n')
    } else {
        // A record ends at the next record separator.
        raw.iter().filter(|&&b| b == 0x1e).count() >= 2
    }
}

/// [`first_value_completes_in`] for the file at `at` of `raws`, and for `--stream-errors`, whose
/// first event is complete inside the file when the next file's bytes cannot change it (#6591),
/// whatever follows it in the file: `[1,` is complete, `[1` is not.
///
/// That holds only when the files before it leave the parser between tokens
/// ([`text_ends_between_tokens`]). One that ends inside a string, a number or a literal hands its
/// token on, so the first event is made of its end and this file's start, and this file alone
/// cannot say whether it is complete: it is judged as a clean whole, as it was before.
fn first_value_completes_at(raws: &[Vec<u8>], at: usize, args: &JqCommand) -> bool {
    if args.stream_errors && !args.seq {
        let raw = &raws[at][..];
        if !text_ends_between_tokens(&raws[..at]) {
            // #6732: a number or a literal the files before end in goes on into this one, and the
            // first event is complete where this file has a byte that does not continue it, so a
            // file of several values (`1 2`) completes it whatever its own last token is. One that
            // ends inside a string is judged as a clean whole.
            let completes = if text_ends_in_string(&raws[..at]) {
                source_ends_cleanly(raw, args)
            } else {
                raw.iter().any(|&byte| {
                    !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
                })
            };
            return completes && first_stream_fault(&raws[at..=at]).is_none();
        }
        // jq skips a byte-order mark at the front of its input, which the first files with bytes
        // may share (#7566).
        let cuts = crate::cli::front_matter::stream_bom_cuts(raws.iter().map(Vec::as_slice));
        let bom = crate::cli::front_matter::bom_cut_at(&cuts, at);
        crate::cli::jq_stream_errors::first_event_completes_in(&raw[bom..])
    } else {
        first_value_completes_in(&raws[at], args)
    }
}

/// The file the first event of the `--stream-errors` text the files `raws` make is complete in
/// (#6732), whatever follows it: a bare number (`1`, then `1\n`) or a container's scalar (`[1`,
/// then `,2]`) that a file hands on is finished by the next one, which a judgment of one file at a
/// time ([`first_value_completes_at`]) cannot see. `None` where no file ends it or it is too long
/// to read for.
fn first_event_completing_file(raws: &[Vec<u8>]) -> Option<usize> {
    let limit = crate::cli::jq_stream_errors::FIRST_EVENT_PREFIX_LIMIT;
    let mut text: Vec<u8> = Vec::new();
    // jq skips a byte-order mark at the front of its input, which the first files with bytes may
    // share (#7566).
    let texts = past_stream_bom(raws);
    let files = raws.iter().enumerate().filter(|(_, raw)| !raw.is_empty());
    for (at, _) in files {
        // Never more than the prefix a first event is read in: a longer one is not worth the copy.
        let room = limit - text.len();
        let bytes = texts[at];
        text.extend_from_slice(&bytes[..bytes.len().min(room)]);
        if crate::cli::jq_stream_errors::first_event_completes_in(&text) {
            return Some(at);
        }
        if text.len() >= limit {
            return None;
        }
    }
    None
}

/// Whether the text the files `raws` make ends between JSON tokens (#6591): outside a string, and
/// not on a byte a number or a literal goes on with. The next file then starts a token of its own.
fn text_ends_between_tokens(raws: &[Vec<u8>]) -> bool {
    let last = raws.iter().rev().find_map(|raw| raw.last());
    !text_ends_in_string(raws)
        && last.is_none_or(|&byte| {
            !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        })
}

/// Whether the text the files `raws` make ends inside a string (#6732): one pass over the bytes,
/// tracking only quotes and backslashes.
fn text_ends_in_string(raws: &[Vec<u8>]) -> bool {
    let (mut in_string, mut escaped) = (false, false);
    for &byte in raws.iter().flatten() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
        }
    }
    in_string
}

/// The file jq's parser is reading when it meets the first fault of the text the files `raws`
/// make, and whether that fault is at the end of the text, or `None` when it reads every value
/// ([`jq::jq_stream_fault_chunk`]). jq skips the byte-order mark at the front of its input, which the
/// first files with bytes may share (#7566).
fn first_stream_fault(raws: &[Vec<u8>]) -> Option<(usize, bool)> {
    jq::jq_stream_fault_chunk(past_stream_bom(raws))
}

/// Reports the pending open failures a read has reached (#6475): the ones before the source it
/// read, or every one when it found the stream at its end (`None`). A read of a `fault` at the end
/// of the text found the end too (#6480): `[1,` waits for more, so jq's reader asks the next file
/// before it raises `Unfinished JSON term at EOF`.
fn report_reached_open_failures(read: Option<u32>, fault: bool) {
    // #6643: a `--seq` stream names, per fault, whether it is at the end; the rest of the routes hold
    // one fault at most, which the flag of the whole read names.
    let ends_text = fault
        && SEQ_FAULT_ENDS
            .with(|ends| ends.borrow_mut().pop_front())
            .unwrap_or_else(|| FAULT_ENDS_TEXT.with(std::cell::Cell::get));
    let read = read.filter(|_| !ends_text);
    // #6789: a slurp's own read is the first one made; the failures it reaches before the directory
    // given last do not change that, so the flag is taken here and not where the directory is met.
    let after_slurp_read = SLURP_READ_SEEN.with(|seen| seen.replace(true));
    // #6725: a read that comes from a directory in the middle of the list (the closer the file
    // before it held back, read where its own read failed) has counted the failure already,
    // which makes the run exit 2 whatever else it does; what jq says of it comes on a read after.
    PENDING_OPEN_FAILURES.with(|pending| {
        if let (Some(&(at, ref failure)), Some(source)) = (pending.borrow().front(), read) {
            if failure.kind == (InputFileErrorKind::Directory { last: false })
                && at.checked_sub(1) == Some(source as usize)
            {
                LAZY_OPEN_FAILED.with(|seen| seen.set(true));
            }
        }
    });
    loop {
        // The failure the read reached, and whether it is a directory given last that this read
        // says (#6615), which `report_unopenable_input` would leave out.
        let next = PENDING_OPEN_FAILURES.with(|pending| {
            let mut pending = pending.borrow_mut();
            let last_directory = pending
                .front()
                .is_some_and(|(_, failure)| is_last_directory_outside_slurp(failure));
            let reached = match pending.front() {
                Some(&(at, _)) if last_directory => reach_last_directory(at, read),
                Some((at, failure))
                    if failure.is_last_directory()
                        && SLURP_DIRECTORY_READ.with(std::cell::Cell::get) =>
                {
                    slurp_directory_reached(*at, read, after_slurp_read)
                }
                Some(&(at, _)) => read.is_none_or(|source| at <= source as usize),
                None => false,
            };
            reached
                .then(|| pending.pop_front())
                .flatten()
                .map(|(_, failure)| (failure, last_directory))
        });
        let Some((failure, last_directory)) = next else {
            return;
        };
        if last_directory {
            failure.report();
            return;
        }
        let mut failed = false;
        report_unopenable_input(&failure, &mut failed);
        LAZY_OPEN_FAILED.with(|seen| seen.set(seen.get() || failed));
    }
}

/// Whether `failure` is a directory given last, in a run that is not a slurp (#6615), whose
/// reads [`reach_last_directory`] follows. A slurp's is [`SLURP_DIRECTORY_READ`]'s (#6604).
fn is_last_directory_outside_slurp(failure: &InputFileOpenError) -> bool {
    failure.is_last_directory() && !SLURP_DIRECTORY_READ.with(std::cell::Cell::get)
}

/// What a read does to the directory given last, pending after the `at` files before it (#6615),
/// and whether it says `Is a directory` now. jq's reader counts the failure when its read of the
/// directory fails, which makes the run exit 2, and prints the message the next time it is asked
/// for more. A read reaches the directory when its value comes from it (a last value that
/// completes only at the end of the text, read on into the directory) or when it finds the stream
/// at its end (`read` is `None`). Only the program asks again after that: jq's main loop reads no
/// more once a read has failed. The message comes with the first read after the one that reached
/// it, whatever that read returns: past the end it is `break`, and for a slurp whose text faulted
/// it is the array the faults were ahead of (#6625).
fn reach_last_directory(at: usize, read: Option<u32>) -> bool {
    // Once a read has reached it, every read after is the one that is asked again, whatever the
    // source it carries (a slurp's array sits at its first file, #6676).
    let read_before = LAST_DIRECTORY_READ.with(std::cell::Cell::get);
    if !read_before && read.is_some_and(|source| (source as usize) + 1 < at) {
        return false;
    }
    LAZY_OPEN_FAILED.with(|seen| seen.set(true));
    LAST_DIRECTORY_READ.with(|seen| seen.set(true));
    read_before && REPORTED_BY_READ.with(std::cell::Cell::get)
}

/// Whether a read reaches the directory a slurp's last file is (#6604, #6789): the read that finds
/// the stream at its end, a read from a source past it, and the program's read after the slurp's
/// own, which went through the directory when it read every file: jq's reader says the failure on
/// the next read it is asked for, whatever that read returns (the fault event a `--seq -s
/// --stream-errors` stream ends in is such a read). The main loop's own read never says it.
fn slurp_directory_reached(at: usize, read: Option<u32>, after_slurp_read: bool) -> bool {
    (after_slurp_read && REPORTED_BY_READ.with(std::cell::Cell::get))
        || read.is_none_or(|source| at <= source as usize)
}

/// Whether the directory given last, behind other failures that the run reports up front, is left
/// to the reads that [`reach_last_directory`] follows (#6625): a run whose program reads `input`
/// (or `-n`), over JSON or `-R` text that is not slurped, with every failure reached.
fn last_directory_left_to_reads(
    args: &JqCommand,
    track_eof: bool,
    failures: &[(usize, InputFileOpenError)],
    reached: usize,
) -> bool {
    (args.null_input || track_eof)
        && !args.slurp
        && (reads_place_json_or_text_failures(args) || stream_errors_reads_place_failures(args))
        && failures.len() > 1
        && reached == failures.len()
        && ends_in_last_directory(failures)
}

/// Whether a `--stream-errors` run whose main loop alone reads (#6522) leaves the failures it
/// reached to that loop's reads, as `-R` does (#6683): a file is reported, and a directory counted,
/// only when a read gets there, so a program that halts first reports nothing.
///
/// Only where the first value the loop reads completes inside its own file, before the first
/// failure: one that needs the next file to end (a bare number with no newline) sends the reader
/// into the failure on that first read, which then counts it whatever the program does next. A file
/// with bytes behind the failure does not matter then (#6683): the loop reads its next value from
/// there, and a program that halts first never gets so far, so jq reports nothing and exits with the
/// halt's status.
fn stream_errors_main_loop_places_failures(
    args: &JqCommand,
    reached: &[(usize, InputFileOpenError)],
    raws: &[Vec<u8>],
) -> bool {
    let Some(&(first_failure, _)) = reached.first() else {
        return false;
    };
    if !stream_errors_reads_place_failures(args) {
        return false;
    }
    // #6732: a first event that a file hands on to the next (`1` then `1\n`) completes in the
    // file that ends it, so the failure behind that file is not the first read's.
    raws.iter()
        .position(|raw| !raw.is_empty())
        .is_some_and(|file| file < first_failure && first_value_completes_at(raws, file, args))
        || first_event_completing_file(raws).is_some_and(|file| file < first_failure)
}

/// Whether `args` read JSON text with `--stream-errors` alone: its in-memory route (without `-n`, or
/// with a program that reads `input`) is placed by the reads as a JSON text is (#6661), where
/// `--seq`, DSV and `--validate` place their own. Not [`reads_place_json_or_text_failures`], which
/// also gates [`fault_leaves_failures_to_reads`]: a `--stream-errors` fault is an event the
/// reader goes on past, not one that stops the program ahead of the directory.
fn stream_errors_reads_place_failures(args: &JqCommand) -> bool {
    args.stream_errors && !(args.seq || args.input_dsv.is_some() || args.validate)
}

/// Whether a `-n` run's text faults before some of its open failures, which the fault left out of
/// the failures its reads reached (#6625, #6656): the reads that follow the fault place them, and
/// a directory given last by [`reach_last_directory`].
fn fault_leaves_failures_to_reads(
    args: &JqCommand,
    failures: &[(usize, InputFileOpenError)],
    reached: usize,
    text_faults: bool,
) -> bool {
    args.null_input
        && !args.raw_input
        && (reads_place_json_or_text_failures(args) || slurp_stream_reads_place_failures(args))
        // A slurp's text that faults hands its reads the fault and then the array (#6671).
        && !failures.is_empty()
        && (reached < failures.len() || (args.slurp && text_faults))
}

/// Whether `-n -s --stream` reads a JSON text in memory (#6730): the stream reader's faults are
/// events the program's `input` meets one by one and goes on past, and then the array, so the
/// failures after a fault are the reads' to place as the plain `-n -s` text's are. `--seq`,
/// `--stream-errors`, `-R`, DSV and `--validate` place their own.
fn slurp_stream_reads_place_failures(args: &JqCommand) -> bool {
    args.slurp
        && args.stream
        && !(args.stream_errors
            || args.seq
            || args.raw_input
            || args.input_dsv.is_some()
            || args.validate)
}

/// Whether the input is JSON text or `-R` lines, the readers whose reads [`reach_last_directory`]
/// follows (#6625), and not `--seq`, `--stream`, `--stream-errors`, DSV or `--validate`, which
/// place their own (#6624).
fn reads_place_json_or_text_failures(args: &JqCommand) -> bool {
    !(args.seq || args.stream || args.stream_errors || args.input_dsv.is_some() || args.validate)
}

/// Leaves a slurp's last directory to the extra input a program that reads `input` asks for after
/// the array (#6604), which says `Is a directory` where the main loop's own read would not.
fn leave_last_directory_to_slurp_read(directory: Vec<(usize, InputFileOpenError)>) {
    defer_open_failures(directory, false);
    SLURP_DIRECTORY_READ.with(|slurp| slurp.set(true));
}

/// Whether the last of `failures` is a directory given last.
fn ends_in_last_directory(failures: &[(usize, InputFileOpenError)]) -> bool {
    failures
        .last()
        .is_some_and(|(_, failure)| failure.is_last_directory())
}

/// Whether a source's last byte ends what jq's parser reads there, so that a read of its last value
/// does not go on to the next file for more (#6475). Only a bare number or literal at the end of the
/// file completes at its end, so what ends in a letter, a digit or `+`, `-` or `.` does not; with
/// `-R` a line is complete at its newline alone.
fn source_ends_cleanly(bytes: &[u8], args: &JqCommand) -> bool {
    if args.input_dsv.is_some() {
        // A record left open at the end of a file is joined to the next file's (#6601), so the row
        // carries the file it ends in and the hook reports a failure between them when it is read,
        // as `-R`'s line is (#6585): no file sends the reader on past one that did not open.
        return true;
    }
    match bytes.last() {
        None => true,
        Some(&last) if args.raw_input => last == b'\n',
        Some(&last) => !(last.is_ascii_alphanumeric() || matches!(last, b'+' | b'-' | b'.')),
    }
}

/// Has the `input` queue report the failures [`defer_open_failures`] left, as its reads reach them
/// (#6475). After the seed, which clears the hook.
fn install_open_failure_hook() {
    if PENDING_OPEN_FAILURES.with(|pending| !pending.borrow().is_empty())
        || RAW_OPEN_FAILURES_POSSIBLE.with(std::cell::Cell::get)
    {
        jq::set_input_read_hook(|read, fault| {
            REPORTED_BY_READ
                .with(|by_read| by_read.set(!MAIN_LOOP_READ.with(std::cell::Cell::get)));
            report_reached_open_failures(read, fault);
            REPORTED_BY_READ.with(|by_read| by_read.set(false));
        });
    }
}

/// Note that the input at `at` (among the ones that opened) is past a file that did not open,
/// unless an earlier one already was (#6006).
fn note_open_failure_at(at: usize) {
    FIRST_OPEN_FAILURE_AT.with(|first| {
        if first.get().is_none() {
            first.set(Some(at));
        }
    });
}

/// Whether jq's main loop would read another input: not once its reader has read from a file past
/// one that did not open (`while (jq_util_input_errors(...) == 0 && ...)` in jq's `main`). The
/// input that took it there is still processed: `missing a.json` under `--stream` prints the first
/// event of `a.json` and stops (#6006).
///
/// Two signs say the reader got there, and either ends the loop: the location of the value read
/// last names a source past the failure, or a read has reported the failure
/// ([`LAZY_OPEN_FAILED`], #6781). The second covers the closing event a file held back, which is
/// read at the end of the text and names no later source: a program's own `input` that reads it
/// leaves the first sign false.
fn main_loop_reads_on() -> bool {
    match FIRST_OPEN_FAILURE_AT.with(std::cell::Cell::get) {
        None => true,
        // #6781: a failure a read has reached is counted whatever the location of the value that
        // read returned last: the closing event a file held back is read at the end of the text, a
        // position that names no later source, and the program's own `input` may have read it.
        Some(at) => {
            !LAZY_OPEN_FAILED.with(std::cell::Cell::get)
                && jq::current_input_location().is_none_or(|(source, _)| (source as usize) < at)
        }
    }
}

/// Counts, without a word, the directory in the middle of the list that jq's main loop stopped at
/// (#6646): the read of it failed, which makes the run exit 2, and what jq says of it comes on a
/// read after that one, which a loop that has stopped never makes. `source` is where the value that
/// stopped the loop was read, or where the program's own reads left the reader.
fn count_directory_stopped_at(source: Option<u32>) {
    let source = source.or_else(|| jq::current_input_location().map(|(source, _)| source));
    if !source_is_past_open_failure(source) {
        return;
    }
    let first = FIRST_OPEN_FAILURE_AT.with(std::cell::Cell::get);
    PENDING_OPEN_FAILURES.with(|pending| {
        let mut pending = pending.borrow_mut();
        let at_directory = pending.front().is_some_and(|(at, failure)| {
            first.is_some_and(|first| at.checked_sub(1) == Some(first))
                && failure.kind == InputFileErrorKind::Directory { last: false }
        });
        if at_directory {
            pending.pop_front();
            LAZY_OPEN_FAILED.with(|seen| seen.set(true));
        }
    });
}

/// Whether a value read from `source` (a position among the files that opened, as a location's
/// source tag counts them) is the one that took jq's reader past a file that did not open, after
/// which its main loop reads no further input (#6464).
fn source_is_past_open_failure(source: Option<u32>) -> bool {
    match (FIRST_OPEN_FAILURE_AT.with(std::cell::Cell::get), source) {
        (Some(at), Some(source)) => source as usize >= at,
        _ => false,
    }
}

/// Whether the `--stream` events are read a chunk at a time (#5498): the reader serves them to the
/// program as it asks (`-n` with `input`/`inputs`, or a plain walk the driver loop pops), so it
/// need not hold the files. `--validate` reads the bytes whole, and `-s` holds every event anyway.
/// #8114: so is `--seq --stream` (and `--seq --stream-errors`), whose every run without `-s` reads
/// through the queue ([`seq_faults_by_queue`]): it read the stream whole and held every event of it
/// before the program ran ([`jq_stream_errors::read_seq`](crate::cli::jq_stream_errors::read_seq)),
/// 258 MiB for a 10 MB stream where jq 1.7.1 holds 2.4 MiB.
fn stream_read_in_chunks(args: &JqCommand, track_eof: bool) -> bool {
    let json_input_mode = args.input_dsv.is_none() && !args.raw_input;
    json_input_mode
        && !args.validate
        && !args.slurp
        && track_eof
        && (args.stream || args.stream_errors)
        && (args.seq || args.null_input || walk_by_stream_reader(args))
}

/// The input files that opened, how to open each again for the reader, and what the reader says
/// when it asks past the last of them ([`open_chunked_inputs`]).
type ChunkedInputs = (
    Vec<PathBuf>,
    Vec<crate::cli::jq_stream_errors::Opener>,
    crate::cli::jq_stream_errors::Tail,
    bool,
);

/// Wraps `open` so that the reader, on reaching the source, first says what jq says of the files
/// that would not open before it (#6485): jq reports a file when its reader gets there, and one
/// the reader never reaches, past a fault or a program that stopped asking, is not reported.
fn report_unopened_before(
    failures: Vec<InputFileOpenError>,
    open: crate::cli::jq_stream_errors::Opener,
) -> crate::cli::jq_stream_errors::Opener {
    if failures.is_empty() {
        return open;
    }
    Box::new(move || {
        report_lazy_open_failures(&failures);
        open()
    })
}

/// Reports `failures` as reached by the reader, which makes the run exit 2 ([`LAZY_OPEN_FAILED`]).
fn report_lazy_open_failures(failures: &[InputFileOpenError]) {
    for failure in failures {
        // A directory said last is reported here too: the reader asked past it (#6472 only keeps
        // quiet for a run that ends at it).
        failure.report();
        LAZY_OPEN_FAILED.with(|seen| seen.set(true));
    }
}

/// Open the main input files, or stdin, for the stream reader (#5498): a source that does not
/// open is reported and left out, as [`read_input_files`] does (#5472).
///
/// Each file is probed with a read of its first bytes and closed, so a file that opens but cannot
/// be read (a directory) fails here with the message `std::fs::read` gave. The reader opens
/// each file when it gets to it and drops it when it is read, so a run over many files holds one.
/// A pipe or socket named by path is the exception (#7295), and since #7737 a device (a terminal named
/// as `/dev/pts/N` or `/dev/stdin`): it cannot be opened again or seeked, so the probe's handle is kept
/// (until the reader gets to it) and read on from the probe.
/// Stdin is read for its first bytes and kept.
///
/// Each opener reads its source from its first byte, a BOM included: the reader model matches the
/// mark as jq's parser does, in the first `fgets` read of the source (#7569), across the first
/// sources with bytes (#7566), and a stream that ends inside it is empty input (#7454).
fn open_chunked_inputs(files: &[PathBuf]) -> Result<ChunkedInputs> {
    let mut opened = Vec::with_capacity(files.len());
    let mut openers: Vec<crate::cli::jq_stream_errors::Opener> =
        Vec::with_capacity(files.len().max(1));
    if files.is_empty() {
        let pushed_back = STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take());
        let mut stdin =
            std::io::Cursor::new(pushed_back.unwrap_or_default()).chain(super::stdin_offset::Stdin);
        // #7126: standard input that cannot be read is an empty one and ends the run with exit 2.
        let head = if crate::cli::stdin_access::unreadable() {
            note_stdin_read_failed();
            Vec::new()
        } else {
            read_head(&mut stdin).unwrap_or_else(|_| {
                note_stdin_read_failed();
                Vec::new()
            })
        };
        openers.push(Box::new(move || {
            let rest = std::io::Cursor::new(head).chain(stdin);
            Ok(Box::new(std::io::BufReader::with_capacity(64 * 1024, rest)))
        }));
        return Ok((opened, openers, Vec::new(), false));
    }
    // The files that would not open since the last one that did: said when the reader reaches
    // the next source, or its end (#6485).
    let mut unopened: Vec<InputFileOpenError> = Vec::new();
    let mut dash_seen = false;
    for (at, path) in files.iter().enumerate() {
        if is_stdin_dash(path) {
            // `-` is standard input: the first one holds it all (kept whole), a later one is empty.
            let first = !std::mem::replace(&mut dash_seen, true);
            let (bytes, failed) = if first {
                dash_stdin_read()
            } else {
                (Vec::new(), false)
            };
            opened.push(path.clone());
            openers.push(report_unopened_before(
                std::mem::take(&mut unopened),
                // #7126: a standard input that failed ends the run with exit 2 once the reader gets to it.
                Box::new(move || {
                    if failed {
                        note_stdin_read_failed();
                    }
                    Ok(Box::new(std::io::Cursor::new(bytes)))
                }),
            ));
            continue;
        }
        let probed = std::fs::File::open(path)
            .and_then(|mut file| {
                let head = read_head(&mut file)?;
                // #8114: the first source is the one the reader opens first, so its probed handle
                // is read on from where the probe stopped, which saves the reopen (an `lseek`, a
                // `close` and an `open`: about 190,000 instructions, 0.6% of a `--seq --stream` run
                // at startup). Only in a one-file run: with more files, the held descriptor would
                // stay open while the probe opens the rest, and a run with one free descriptor
                // could no longer open its second file (#7477).
                let keep = (at == 0 && files.len() == 1) || probe_keeps_handle(&file);
                if !keep {
                    // A path naming a held descriptor (`/dev/stdin`, `/dev/fd/7`) opens as that
                    // descriptor on macOS, sharing its offset, which the probe moved: back to where
                    // it stood, so the reopen reads the stream from there, as jq does (#7568).
                    let back = -i64::try_from(head.len()).unwrap_or(0);
                    let _ = std::io::Seek::seek(&mut file, std::io::SeekFrom::Current(back));
                }
                Ok((head.len() < 3, keep, file, head))
            })
            .map(|(at_end, keep, file, head)| {
                // #7295: a pipe or socket named by path (`/dev/stdin`, `/dev/fd/0`, a FIFO), and a
                // device (#7737: a terminal), cannot be seeked, and what the probe read is gone from
                // it: the handle is kept and read on from
                // where the probe stopped, unless the probe met the end of it (then the head is all of it).
                let kept = keep.then_some((!at_end).then_some(file));
                (head, kept)
            })
            .map_err(|e| InputFileOpenError::from_io(path, &e, at + 1 == files.len()));
        match probed {
            Ok((head, kept)) => {
                let path = path.clone();
                opened.push(path.clone());
                openers.push(report_unopened_before(
                    std::mem::take(&mut unopened),
                    Box::new(move || {
                        if let Some(file) = kept {
                            let front = std::io::Cursor::new(head);
                            let rest: Box<dyn std::io::Read> = match file {
                                Some(file) => Box::new(front.chain(file)),
                                None => Box::new(front),
                            };
                            return Ok(
                                Box::new(std::io::BufReader::with_capacity(64 * 1024, rest))
                                    as Box<dyn std::io::BufRead>,
                            );
                        }
                        let file = std::fs::File::open(&path)?;
                        Ok(Box::new(std::io::BufReader::with_capacity(64 * 1024, file)))
                    }),
                ));
            }
            // #6472: a directory is a source with no bytes, past which jq's reader has moved.
            Err(e) if e.is_directory() => {
                // #6680: the main loop ends at the read that fails, which delivers an event the
                // file before it held back (`[1,2]` with no newline), so that read is the source
                // it stops at.
                note_open_failure_at(opened.len());
                opened.push(path.clone());
                // jq counts the failure when its read of the directory fails, and says so on the
                // read after it: the run fails once the reader gets here, whether or not it goes on.
                openers.push(report_unopened_before(
                    std::mem::take(&mut unopened),
                    Box::new(|| {
                        LAZY_OPEN_FAILED.with(|seen| seen.set(true));
                        Ok(Box::new(std::io::Cursor::new(Vec::new())))
                    }),
                ));
                unopened.push(e);
            }
            // #6680: a file that did not open, in the middle of the list, is an empty read to jq's
            // reader, as a directory is: the event the file before it held back is read there, and
            // the main loop ends at it. The last file named is the tail's, a source of its own
            // already (#6004).
            Err(e) if at + 1 < files.len() => {
                note_open_failure_at(opened.len());
                opened.push(path.clone());
                openers.push(report_unopened_before(
                    std::mem::take(&mut unopened),
                    Box::new(move || {
                        report_lazy_open_failures(&[e]);
                        Ok(Box::new(std::io::Cursor::new(Vec::new())))
                    }),
                ));
            }
            Err(e) => {
                note_open_failure_at(opened.len());
                unopened.push(e);
            }
        }
    }
    // #6004: the last file named, when it did not open, is a source of its own in jq's reader, so
    // the last file that did open does not end the stream: a number at its end waits for the next
    // read, which opens the one that failed. A directory opened, and is a source already.
    let tail_is_source = unopened
        .last()
        .is_some_and(|failure| !failure.is_directory());
    // #6531: and `input_filename` names it from there on, once `get_inputs` hands it to the
    // locations.
    if let Some(failure) = unopened.last().filter(|_| tail_is_source) {
        let name = input_display_name(&failure.path);
        UNOPENED_TAIL_NAME.with(|tail| *tail.borrow_mut() = Some(name));
    }
    let tail: crate::cli::jq_stream_errors::Tail = if unopened.is_empty() {
        Vec::new()
    } else if tail_is_source {
        vec![Box::new(move || report_lazy_open_failures(&unopened))]
    } else {
        // A directory last has been read, and counted: what jq says of it comes on a read after
        // that one, which `jq -c --stream .` never makes and `[inputs]` does (#6624). The `input`
        // queue's reads place it ([`reach_last_directory`]), as they do on the other routes
        // (#6615), so it waits there for the read that reaches it.
        let at = opened.len();
        PENDING_OPEN_FAILURES.with(|pending| {
            pending
                .borrow_mut()
                .extend(unopened.into_iter().map(|failure| (at, failure)));
        });
        Vec::new()
    };
    Ok((opened, openers, tail, tail_is_source))
}

/// Whether the probe's handle on a source is the one the reader reads on: a source that gives its
/// bytes once ([`read_as_stream`]): a pipe or a socket (#7295), and since #7737 a device too. A
/// terminal named by its path (`/dev/pts/N`, `/dev/ttysNNN`, or `/dev/stdin` on one) cannot be seeked,
/// so a reopen lost the bytes the probe read and went on after them. A regular file and a handle
/// whose type cannot be read are reopened and seeked, as they always were, and so hold no descriptor
/// between the probe and the read.
#[cfg(unix)]
fn probe_keeps_handle(file: &std::fs::File) -> bool {
    file.metadata()
        .is_ok_and(|meta| read_as_stream(meta.file_type()))
}

#[cfg(not(unix))]
fn probe_keeps_handle(_file: &std::fs::File) -> bool {
    false
}

/// The first three bytes of `reader`, or fewer at its end.
fn read_head(reader: &mut impl std::io::Read) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(3);
    let mut byte = [0u8; 3];
    while head.len() < 3 {
        match reader.read(&mut byte[..3 - head.len()]) {
            Ok(0) => break,
            Ok(n) => head.extend_from_slice(&byte[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(head)
}

/// A read of standard input failed, or it cannot be read at all (`jq . 0>>file`, `jq . 0<&-`,
/// `jq . < /`): jq reads what it got (nothing, for a descriptor it cannot read), says nothing, and
/// exits 2 once the run is over, whatever the program left (#7126).
fn note_stdin_read_failed() {
    INPUT_READ_FAILED.with(|failed| failed.set(true));
}

/// Read stdin to bytes. A stdin that cannot be read (closed, write-only, a directory) is an empty
/// one that ends the run with exit 2, as it does in jq (#7126), and so is the end of one that
/// failed part-way, after the bytes it gave.
fn read_stdin_bytes() -> Result<Vec<u8>> {
    let (bytes, failed) = read_stdin_bytes_unreported();
    if failed {
        note_stdin_read_failed();
    }
    Ok(bytes)
}

/// [`read_stdin_bytes`] without noting a failure: the bytes read, and whether the read failed. For
/// a caller that notes it when jq's reader reaches the source, not when the source is opened.
fn read_stdin_bytes_unreported() -> (Vec<u8>, bool) {
    // Rust's `stdin` reads a descriptor it cannot read as empty, which hides the failure.
    if crate::cli::stdin_access::unreadable() {
        STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take());
        STDIN_PUSHBACK_ERROR.with(|slot| slot.borrow_mut().take());
        return (Vec::new(), true);
    }
    if let Some(bytes) = STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take()) {
        let error = STDIN_PUSHBACK_ERROR.with(|slot| slot.borrow_mut().take());
        if let Some(error) = &error {
            abort_if_out_of_memory(error);
        }
        return (bytes, error.is_some());
    }
    let mut buf = Vec::new();
    // What `read_to_end` appended before a failure stays in `buf`.
    // #7455: read by a reader that counts what it took, for where the run leaves the descriptor.
    let read = super::stdin_offset::Stdin.read_to_end(&mut buf);
    // #7576: room that could not be had is jq's `cannot allocate memory`, not an input that ends early.
    if let Err(error) = &read {
        abort_if_out_of_memory(error);
    }
    (buf, read.is_err())
}

/// Whether an input file argument is `-`, which jq reads as standard input (#6023).
fn is_stdin_dash(path: &Path) -> bool {
    path.as_os_str() == "-"
}

thread_local! {
    /// What standard input held when a `-` input first asked for it (#6023). A route can read the
    /// file list, decline it and leave the next route to read it again; stdin can be read once, so
    /// the bytes are kept and each pass over the list hands them to its first `-` again.
    static DASH_STDIN: RefCell<Option<(Vec<u8>, bool)>> = const { RefCell::new(None) };
}

/// Standard input as the first `-` of a pass over the input files sees it: all of it. A later `-`
/// in the same pass reads nothing, as jq's does (its stdin is spent).
fn dash_stdin_bytes() -> Result<Vec<u8>> {
    let (bytes, failed) = dash_stdin_read();
    if failed {
        note_stdin_read_failed();
    }
    Ok(bytes)
}

/// [`dash_stdin_bytes`] with the failure of the read left to the caller (#7126): the stream reader notes it
/// when it reaches the source, as jq's reader does, so a `-` the program never gets to (`jq -n input
/// f.json -`) does not end the run with exit 2.
fn dash_stdin_read() -> (Vec<u8>, bool) {
    DASH_STDIN.with(|cache| {
        cache
            .borrow_mut()
            .get_or_insert_with(read_stdin_bytes_unreported)
            .clone()
    })
}

/// How an input file is named in `input_filename` and in error locations: jq calls `-` `<stdin>`.
///
/// A name that is not UTF-8 reads as jq's `jv_string` makes it, each bad sequence one U+FFFD by
/// jq's rule (#7426).
fn input_display_name(path: &Path) -> String {
    if is_stdin_dash(path) {
        "<stdin>".to_string()
    } else {
        crate::cli::jq_word_text(path.as_os_str())
    }
}

/// Read a file to bytes.
///
/// A file `std::fs::read` cannot open is an [`InputFileOpenError`], not a
/// generic `anyhow` failure: jq reports a main input it cannot open with its
/// own one-line diagnostic at exit 2, so the call sites convert it back
/// (via [`report_unopenable_input`])
/// rather than letting it escape as `Error: .../Caused by:` at exit 1
/// (#3098).
fn read_file_bytes(path: &Path, last: bool) -> std::result::Result<Vec<u8>, InputFileOpenError> {
    std::fs::read(path).map_err(|e| {
        abort_if_out_of_memory(&e);
        InputFileOpenError::from_io(path, &e, last)
    })
}

/// jq's answer to an allocation that fails: `jv_mem_alloc`'s `memory_exhausted` prints `jq: error:
/// cannot allocate memory` and calls `abort()`, which a shell reports as exit 134 (src/jv_alloc.c at
/// jq-1.7.1 and jq-1.8.2). Captured from jq 1.7.1 under a `ulimit -v` smaller than an input it reads
/// whole (`-s`, `-R -s`, `--slurpfile`, `--rawfile`, `-f`, standard input) (#7576).
///
/// An input read whole is read before anything runs, so there is no output to lose. The rest of a
/// stream read whole after its windows (a `--seq` tail, text that is not UTF-8) can fail after output
/// was written: what the output buffer holds is lost then, as jq's `abort()` loses what its `stdout`
/// buffer holds.
pub(super) fn abort_cannot_allocate() -> ! {
    // patchcov: coverage tolerate reason="a run that aborts writes no coverage profile (#7576)"
    use std::io::Write;
    let _ = std::io::stderr().write_all(b"jq: error: cannot allocate memory\n");
    std::process::abort()
    // patchcov: coverage end
}

/// [`abort_cannot_allocate`] when `error` is an allocation that failed (`std::fs::read` reserves a
/// file's length at once, and `read_to_end` each step it grows by, with `try_reserve`) (#7576). That
/// failure used to read as a file that would not open (`Could not open file ...: out of memory`), or as
/// standard input ending early, and the run went on over the input as if it were empty or short:
/// `-s length` printed `0`.
pub(super) fn abort_if_out_of_memory(error: &std::io::Error) {
    if error.kind() == std::io::ErrorKind::OutOfMemory {
        abort_cannot_allocate(); // patchcov: coverage tolerate-line reason="a run that aborts writes no coverage profile (#7576)"
    }
}

/// Whether the plain JSON reader reads the input: not `--seq`, `--validate`, `-R` or DSV.
fn reads_plain_json(args: &JqCommand) -> bool {
    !args.seq && !args.validate && !args.raw_input && args.input_dsv.is_none()
}

/// Skip the UTF-8 byte-order mark at the front of the JSON input stream (#5291).
///
/// jq's parser consumes a leading `EF BB BF` before it looks at a token
/// (`jv_parser_set_buf`), so a BOM-prefixed file (PowerShell's `Out-File`,
/// Notepad, .NET serializers) parses like the same file without it. The
/// parser is one for the whole run, over every input file as a single byte
/// stream (#4305), so only the very start of the stream is skipped: a BOM at
/// the front of a later file is a byte in the middle of a value there, and
/// stays one. An empty file contributes no bytes, so the BOM may sit at the
/// front of the first file that has any, and the mark itself may be cut across
/// the first files with bytes (#7566): jq's parser matches it a byte at a time.
/// A stream that ends inside the mark is empty input, not a fault (#7454).
///
/// `-R` and `--seq` never come through here: raw input is never parsed, and
/// the `--seq` reader accounts for the BOM itself (`bom_prefix`), including
/// the malformed forms.
///
/// The cuts are handed back, one per file (empty when there is no mark): jq's `fgets` still reads
/// the mark, so the reads of a file's first line start that many bytes before its text (#7569).
fn strip_leading_json_bom<'a>(raws: impl Iterator<Item = &'a mut Vec<u8>>) -> Vec<usize> {
    let raws: Vec<&mut Vec<u8>> = raws.collect();
    let cuts = crate::cli::front_matter::stream_bom_cuts(raws.iter().map(|raw| raw.as_slice()));
    for (raw, &cut) in raws.into_iter().zip(&cuts) {
        raw.drain(..cut);
    }
    cuts
}

/// Puts the BOM cuts [`strip_leading_json_bom`] made on the seams of the `files` files, as each
/// file's [`Seam::lead`] (#7569), filling an empty list of seams with [`Seam::NONE`] when there is a
/// mark to record.
fn note_bom_leads(seams: &mut Vec<Seam>, cuts: &[usize], files: usize) {
    if cuts.iter().all(|&cut| cut == 0) {
        return;
    }
    if seams.is_empty() {
        seams.resize(files, Seam::NONE);
    }
    for (seam, &cut) in seams.iter_mut().zip(cuts) {
        seam.lead = cut;
    }
}

/// Each of `raws` past the cut [`crate::cli::front_matter::stream_bom_cuts`] gives it: the text
/// jq's parser reads of each file of a stream that starts with a BOM (#5291, #7566).
fn past_stream_bom(raws: &[Vec<u8>]) -> Vec<&[u8]> {
    let cuts = crate::cli::front_matter::stream_bom_cuts(raws.iter().map(Vec::as_slice));
    raws.iter()
        .enumerate()
        .map(|(at, raw)| &raw[crate::cli::front_matter::bom_cut_at(&cuts, at)..])
        .collect()
}

/// A main input file [`read_file_bytes`] couldn't open (#3098).
///
/// jq reports an unreadable main input with `jq: error: Could not open file
/// <path>: <detail>` at exit 2 (`USAGE_ERROR`) -- not the generic exit-1
/// `Error: .../Caused by:` block -- confirmed live against jq 1.7.1 for
/// both a plain `jq '.' file` invocation and `jq 'inputs' file`. Modeled on
/// [`MalformedJsonError`]: a concrete `std::error::Error` the `anyhow`
/// channels in `run_jq`/`get_inputs` carry so the call sites can `downcast`
/// it back into jq's own diagnostic shape. The `error:` prefix (present
/// here, absent from `-f`'s own "Could not open" wording -- see
/// [`get_filter`]) lives in `Display`, so the same string paints the whole
/// [`report_usage_error`] line.
#[derive(Debug)]
pub struct InputFileOpenError {
    path: PathBuf,
    detail: String,
    kind: InputFileErrorKind,
}

/// Where a main input file failed (#6472).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputFileErrorKind {
    /// It would not open: `jq: error: Could not open file <path>: <detail>`.
    Open,
    /// A directory. `fopen` succeeds on one and the first read fails with `EISDIR`, so jq's reader
    /// has the file open and finds `ferror` set when it asks for more input, which is when it
    /// prints `jq: error: Is a directory`. It never asks after the last file, so `last` says
    /// whether any file follows, and the message is left out when none does. The exit status is 2
    /// once a read has reached it (`state->failures`): a `-n` program that stops reading earlier
    /// exits 0, and a read after the one that reached it still prints the message (#6615).
    Directory { last: bool },
}

/// `EISDIR`, the errno a read of a directory fails with on Linux and on macOS (`std`'s
/// `ErrorKind::IsADirectory` needs a newer Rust than the crate's).
const EISDIR: i32 = 21;

impl InputFileOpenError {
    fn new(path: &Path, detail: String) -> Self {
        Self {
            path: path.to_path_buf(),
            detail,
            kind: InputFileErrorKind::Open,
        }
    }

    /// The failure of `error` on `path`, which is the last file given when `last`: a directory
    /// when the read said so (#6472).
    fn from_io(path: &Path, error: &std::io::Error, last: bool) -> Self {
        let mut failure = Self::new(path, strerror_only(error));
        if error.raw_os_error() == Some(EISDIR) {
            failure.kind = InputFileErrorKind::Directory { last };
        }
        failure
    }

    /// [`report_usage_error`] of the failure, naming the file by the bytes of its argv word, as jq's
    /// `fprintf` does (#7426); [`Display`](std::fmt::Display) can only show their lossy text.
    fn report(&self) {
        match self.kind {
            InputFileErrorKind::Open => {
                let mut message = b"error: Could not open file ".to_vec();
                message.extend_from_slice(&crate::cli::os_word_bytes(self.path.as_os_str()));
                message.extend_from_slice(format!(": {}", self.detail).as_bytes());
                report_usage_error_bytes(&message);
            }
            InputFileErrorKind::Directory { .. } => report_usage_error(&self.to_string()),
        }
    }

    /// Whether the file is a directory: it opened, and is a source of no bytes (#6472).
    fn is_directory(&self) -> bool {
        matches!(self.kind, InputFileErrorKind::Directory { .. })
    }

    /// Whether the file is a directory given last (#6472).
    fn is_last_directory(&self) -> bool {
        self.kind == InputFileErrorKind::Directory { last: true }
    }
}

impl std::fmt::Display for InputFileOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            InputFileErrorKind::Open => write!(
                f,
                "error: Could not open file {}: {}",
                self.path.display(),
                self.detail
            ),
            InputFileErrorKind::Directory { .. } => write!(f, "error: {}", self.detail),
        }
    }
}

impl std::error::Error for InputFileOpenError {}

/// Report an [`InputFileOpenError`] the way jq does and answer with the exit
/// code jq takes for it: `jq: error: Could not open file <path>: <detail>`,
/// exit 2 (`USAGE_ERROR`) (#3098).
///
/// jq carries on with the other files and exits 2 at the end, so this only reports and notes
/// the failure in `open_failed` (#5472).
fn report_unopenable_input(e: &InputFileOpenError, open_failed: &mut bool) {
    // #6472: jq's reader does not ask for more after the last file, so a directory there is not
    // reported, but it still fails the run. A read that asks again after reaching it does say it,
    // which the deferred reads follow outside a slurp ([`reach_last_directory`], #6615).
    // #6604: but a slurp's extra read does read it.
    let by_slurp_read = SLURP_DIRECTORY_READ.with(std::cell::Cell::get)
        && REPORTED_BY_READ.with(std::cell::Cell::get);
    if by_slurp_read || !e.is_last_directory() {
        e.report();
    }
    *open_failed = true;
}

/// The input files that opened, and the bytes of each tagged with its position among them
/// (`None` for stdin) ([`get_inputs`]).
type OpenedInputs = (Vec<PathBuf>, Vec<(Option<usize>, Vec<u8>)>);

/// The input files that did not open, each with the number of files that opened before it
/// ([`read_input_files`]).
type OpenFailures = Vec<(usize, InputFileOpenError)>;

/// Read every main input file, setting aside each one that will not open and carrying on with
/// the rest (#5472). jq's `jq: error: Could not open file ...` is one line per file, the run
/// still reads the others, and its exit status is 2 at the end.
///
/// The files returned are the ones that opened, paired index for index with the bytes, so a
/// source tag and `input_filename` name the right file. A failure is `(index, error)`, where
/// the index is how many files opened before it: the position it sits at among them. It is
/// the caller that reports it ([`report_open_failures`]), because jq reports a file when its
/// reader reaches it, and the run can end before that.
///
/// With `stops_at_broken_mark` (the routes jq's JSON parser reads, [`stops_at_broken_mark`]) the
/// read stops at a file the byte-order mark at the front of the stream breaks off in (#7851): jq's
/// parser faults there with `Malformed BOM`, its main loop stops, and its reader never opens the
/// files after it, so none of them is reported and a `(at FILE:0)` names that file.
fn read_input_files(
    files: &[PathBuf],
    failed_as_sources: bool,
    stops_at_broken_mark: bool,
) -> (Vec<PathBuf>, Vec<Vec<u8>>, OpenFailures) {
    let mut opened = Vec::with_capacity(files.len());
    let mut raws = Vec::with_capacity(files.len());
    let mut failures = Vec::new();
    let mut dash_seen = false;
    let mut mark = crate::cli::front_matter::StreamBomMatch::default();
    for (at, path) in files.iter().enumerate() {
        let read = if is_stdin_dash(path) {
            // `-` is standard input: the first one holds it all, a later one is empty.
            let first = !std::mem::replace(&mut dash_seen, true);
            if first {
                dash_stdin_bytes().map_err(|e| InputFileOpenError::new(path, e.to_string()))
            } else {
                Ok(Vec::new())
            }
        } else {
            read_file_bytes(path, at + 1 == files.len())
        };
        match read {
            Ok(raw) => {
                let broke = stops_at_broken_mark && mark.breaks_in(&raw);
                opened.push(path.clone());
                raws.push(raw);
                if broke {
                    break;
                }
            }
            // #6472: a directory is an input file that has no bytes, and what jq says of it
            // comes once its reader moves on, so it stands between this file and the next.
            Err(e) if e.is_directory() => {
                opened.push(path.clone());
                raws.push(Vec::new());
                failures.push((opened.len(), e));
            }
            // #6646: to jq's reader a file that did not open in the middle of the list is an
            // empty read, as a directory is, so a stream reader has the file as a source with no
            // bytes: what the file before it held back is read there.
            Err(e) if failed_as_sources && at + 1 < files.len() => {
                failures.push((opened.len(), e));
                opened.push(path.clone());
                raws.push(Vec::new());
            }
            Err(e) => failures.push((opened.len(), e)),
        }
    }
    (opened, raws, failures)
}

/// Whether [`read_input_files`] stops at a file the byte-order mark at the front of the stream breaks
/// off in (#7851): the routes jq's JSON parser reads, `--stream` included. `--seq` goes on past a
/// parse fault, `-R` and `--input-dsv` have no mark to match, and `--validate` checks each file.
fn stops_at_broken_mark(args: &JqCommand) -> bool {
    reads_plain_json(args)
}

/// A source that failed part-way ends there: jq reports it and exits 2 (#5498).
fn report_input_read_failure(error: &std::io::Error) {
    eprintln!("jq: error: {}", strerror_only(error));
    INPUT_READ_FAILED.with(|failed| failed.set(true));
}

/// Whether `meta` is the file standard input is open on, which a path names as `/dev/stdin`, a
/// symlink to it or `/dev/fd/0`. The run would read it again from its start, where a stdin that
/// something has already read from (or that shares its offset with the path, as on macOS) is
/// somewhere else, and the fault's wording would cover bytes the run never read; where the path opens
/// the file again from its start instead, both tools read it from there ([`shares_stdin`], #7698).
#[cfg(unix)]
fn names_stdin(meta: &std::fs::Metadata) -> bool {
    use std::os::fd::AsFd;
    names_descriptor(std::io::stdin().as_fd(), meta)
}

/// Whether `path`, whose file is `meta`, is the file standard input is open on and a new open of it
/// shares descriptor 0's offset. A path that names the file and opens it again from its start (Linux's
/// `/dev/stdin`, `/dev/fd/0` and `/proc/self/fd/0`, which are `/proc/self/fd` links whose `stat` is the
/// file's own, and the file's own name) is read as any named file is, from its start, and leaves
/// descriptor 0 alone, as jq's `fopen` of it does (#7698). Decided by how the open behaves, not by the
/// platform. (macOS's `/dev/stdin` and `/dev/fd/0` do share the offset, but their `stat` names the
/// descriptor file system's device, so [`names_stdin`] does not match them: they are read from where
/// the offset stands, as `/dev/fd/7` is, #7446.) The open is made only for a path [`names_stdin`]
/// already matched, so an ordinary named file costs nothing more.
fn shares_stdin(path: &Path, meta: &std::fs::Metadata) -> bool {
    names_stdin(meta) && !super::stdin_offset::opens_apart_from_stdin(path)
}

/// Whether `meta` is the file descriptor `fd` is open on.
#[cfg(unix)]
fn names_descriptor(fd: std::os::fd::BorrowedFd<'_>, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    file_identity(fd) == Some((meta.dev(), meta.ino()))
}

/// The device and inode of the file the descriptor `fd` is open on.
#[cfg(unix)]
fn file_identity(fd: std::os::fd::BorrowedFd<'_>) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fd.try_clone_to_owned()
        .ok()
        .map(std::fs::File::from)
        .and_then(|held| held.metadata().ok())
        .map(|held| (held.dev(), held.ino()))
}

/// The files the run's own descriptors are open on: standard input, output and error, which
/// [`names_stdin`] and [`names_output`] ask of one file. A list of hundreds of files asks of each, and
/// each such question duplicates a descriptor to read its `fstat` (three descriptors, so nine system
/// calls a file, more than the rest of judging one), where this asks once ([`RunFiles::names`]).
#[cfg_attr(not(unix), allow(dead_code))] // read only by the Unix descriptor checks
struct RunFiles(Vec<(u64, u64)>);

impl RunFiles {
    #[cfg(unix)]
    fn new() -> Self {
        use std::os::fd::AsFd;
        Self(
            [
                file_identity(std::io::stdin().as_fd()),
                file_identity(std::io::stdout().as_fd()),
                file_identity(std::io::stderr().as_fd()),
            ]
            .into_iter()
            .flatten()
            .collect(),
        )
    }

    #[cfg(not(unix))]
    fn new() -> Self {
        Self(Vec::new())
    }

    /// Whether `meta` is a file standard input, output or error is open on.
    #[cfg(unix)]
    fn names(&self, meta: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        self.0.contains(&(meta.dev(), meta.ino()))
    }

    #[cfg(not(unix))]
    fn names(&self, _: &std::fs::Metadata) -> bool {
        false
    }
}

/// Whether `meta` is a file the run writes its output or errors to (`jq . f 1<>f`, `>> f`): the windows
/// are read a few at a time while the output is written, so output landing in the file would be read, or
/// would overwrite bytes not yet read, where the whole-file route had read all of it first (#7024).
#[cfg(unix)]
fn names_output(meta: &std::fs::Metadata) -> bool {
    use std::os::fd::AsFd;
    names_descriptor(std::io::stdout().as_fd(), meta)
        || names_descriptor(std::io::stderr().as_fd(), meta)
}

#[cfg(not(unix))]
fn names_output(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(not(unix))]
fn names_stdin(_: &std::fs::Metadata) -> bool {
    false
}

/// The smallest file `-R` reads a window at a time (#7023), and the fewest bytes between them several
/// files need for `-R` or a program reading `input`/`inputs` to read them so (#7024): below it the input
/// is read whole as before.
fn raw_window_min_bytes() -> u64 {
    #[cfg(test)]
    if let Some(bytes) = LAZY_RAW_MIN_OVERRIDE.with(std::cell::Cell::get) {
        return bytes;
    }
    window::min_windowed_file_bytes()
}

#[cfg(test)]
thread_local! {
    /// Test-only: [`raw_window_min_bytes`] in its place, so a short file is read in windows.
    static LAZY_RAW_MIN_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The lone regular file `-R` reads a window at a time (#7023), opened; or `None` for a run that is not
/// one. `-R` is a line reader, so it needs no more of the text before a line than the number of line
/// breaks, which the producer keeps as it goes, and a stream of lines has no fault to word: every flag
/// that has the route read the stream whole (`--slurp`, `--validate`, DSV), and every shape
/// [`lone_regular_file`] turns down, keeps the route that reads it whole. The file is read to the end it
/// has when the reads get there, not to the length `stat` gave here, as jq reads it (#7446).
fn lone_raw_windowed_file(args: &JqCommand, files: &[PathBuf]) -> Option<std::fs::File> {
    if !raw_window_flags(args) {
        return None;
    }
    let (path, _) = lone_regular_file(files, raw_window_min_bytes())?;
    std::fs::File::open(path).ok()
}

/// Whether `-R` may read its source a window at a time: every flag that has the route read the stream
/// whole (`--slurp`, `--validate`, `--seq`, the streaming parsers, DSV) turns it down. One test for the
/// file [`lone_raw_windowed_file`] judges and for standard input ([`raw_windowed_stdin`]), so the two
/// cannot drift apart.
fn raw_window_flags(args: &JqCommand) -> bool {
    args.raw_input
        && !args.slurp
        && !args.stream
        && !args.stream_errors
        && !args.seq
        && args.input_dsv.is_none()
        && !args.validate
        && !lazy_route_forced_off()
}

/// What `-R` reads a window at a time: the source, how much of it is left when that is known, and the
/// bytes already read from it, which come first.
type RawWindowed = (Box<dyn Read>, Option<u64>, Vec<u8>);

/// The sources `-R` reads a window at a time, one for each file in order, or `None` for a run that reads
/// its input whole: [`raw_windowed_source`]'s one, or several regular files named on the command line,
/// 4 MiB or more between them, judged as the plain route judges them (#7024). Up to
/// [`MAX_WINDOWED_FILES`] are opened to be judged and held from the start; a longer list is judged by
/// `stat` alone ([`judge_regular_paths`]) and each file is opened when the run reaches it
/// ([`window::OpenWhenRead`]), as jq opens them. Each
/// file's lines are decoded on their own, a line jq's reader runs on into the next file included, as jq
/// decodes them.
fn raw_windowed_sources(args: &JqCommand, files: &[PathBuf]) -> Option<Vec<RawWindowed>> {
    if files.len() < 2 {
        return raw_windowed_source(args, files).map(|source| vec![source]);
    }
    if !raw_window_flags(args) {
        return None;
    }
    let mut sources: Vec<RawWindowed> = Vec::with_capacity(files.len());
    if files.len() > MAX_WINDOWED_FILES {
        judge_regular_paths(files, raw_window_min_bytes())?;
        sources.extend(files.iter().enumerate().map(|(at, path)| {
            let reader = window::OpenWhenRead::new(path.clone(), at, at + 1 == files.len());
            let source: RawWindowed = (Box::new(reader), None, Vec::new());
            source
        }));
        // A file that will not open when the run reaches it is found by a read, which the hook
        // reports as the reads of the whole-file route's queue do ([`note_raw_open_failure`]).
        RAW_OPEN_FAILURES_POSSIBLE.with(|possible| possible.set(true));
        return Some(sources);
    }
    // No length: each file is read to the end it has when the reads get there, as jq reads it (#7223).
    judge_regular_files(files, raw_window_min_bytes(), |_, file, _| {
        sources.push((Box::new(file), None, Vec::new()));
    })?;
    Some(sources)
}

/// A file of a long list that `-R` (#7024) or `input`/`inputs` (#7197) reads did not open when the run
/// reached it ([`window::OpenWhenRead`]): jq's reader meets it as it moves on from the file before it, reports it
/// and exits 2, and its main loop reads no further after the next value. That is what the whole-file
/// route's failures do, which are known before the run starts and wait in [`PENDING_OPEN_FAILURES`] for
/// the reads to reach them; this one is found as the run goes, and joins them, `at` files in.
fn note_raw_open_failure(path: &Path, at: usize, error: &std::io::Error, last: bool) {
    PENDING_OPEN_FAILURES.with(|pending| {
        pending
            .borrow_mut()
            .push_back((at, InputFileOpenError::from_io(path, error, last)));
    });
    note_open_failure_at(at);
}

/// The source `-R` reads a window at a time (#7023), or `None` for a run that reads its input whole: the
/// lone regular file named on the command line, or standard input when no file is named (#7024).
fn raw_windowed_source(args: &JqCommand, files: &[PathBuf]) -> Option<RawWindowed> {
    if files.is_empty() {
        return if raw_window_flags(args) {
            raw_windowed_stdin()
        } else {
            None
        };
    }
    // No length: the file is read to the end it has when the reads get there (#7446).
    if let Some(file) = lone_raw_windowed_file(args, files) {
        return Some((Box::new(file), None, Vec::new()));
    }
    raw_windowed_named_pipe(args, files)
}

/// `-R`'s read of a lone input named on the command line that gives its bytes once (#7478): `-` as
/// standard input ([`raw_windowed_stdin`]), and a FIFO or socket by its path ([`named_pipe`]) as a pipe on
/// standard input is read, a window at a time once it holds one, so `-R -n input` over a producer that
/// never ends its stream answers at once, as jq does. A pipe that ends sooner hands its bytes to the
/// route that reads it whole ([`hand_back_short_pipe`]).
#[cfg(unix)]
fn raw_windowed_named_pipe(args: &JqCommand, files: &[PathBuf]) -> Option<RawWindowed> {
    if !raw_window_flags(args) {
        return None;
    }
    if let [path] = files {
        if is_stdin_dash(path) {
            return raw_windowed_stdin();
        }
    }
    let path = named_pipe(files)?;
    let file = std::fs::File::open(path).ok()?;
    let front = probe_pipe(&file, raw_window_min_pipe_bytes(), Some(path))?;
    Some((Box::new(file), None, front))
}

#[cfg(not(unix))]
fn raw_windowed_named_pipe(_args: &JqCommand, _files: &[PathBuf]) -> Option<RawWindowed> {
    None
}

/// Standard input for `-R` (#7024) when it is a regular file with [`raw_window_min_bytes`] or more left
/// from the offset it stands at (`jq -R . < log`), or a pipe or socket that holds a window or more
/// ([`raw_window_min_pipe_bytes`], `cat log | jq -R .`), or since #7737 a device that does
/// ([`read_as_stream`]: `jq -R . < /dev/urandom`, a terminal). A stream of lines has no fault to word, so
/// neither is read again: a duplicate of descriptor 0 is read from where it stands, and a run that stops
/// early leaves the descriptor where its last window ended, as jq does. A pipe's length is not known, so
/// its front is read to learn it ([`probe_stdin_pipe`]); one that ends sooner (a terminal's `^D`) is
/// handed to the route that reads it whole, as is every standard input [`stdin_to_window`] turns down.
#[cfg(unix)]
fn raw_windowed_stdin() -> Option<RawWindowed> {
    let (file, meta) = stdin_to_window()?;
    let kind = meta.file_type();
    if kind.is_file() {
        raw_windowed_regular_stdin(file, &meta, raw_window_min_bytes())
    } else if read_as_stream(kind) {
        raw_windowed_pipe(file, raw_window_min_pipe_bytes())
    } else {
        None
    }
}

#[cfg(not(unix))]
fn raw_windowed_stdin() -> Option<RawWindowed> {
    None
}

/// [`raw_windowed_stdin`] over a regular file it has judged: windowed when `min` bytes or more are left
/// from the offset the handle stands at ([`regular_stdin_left`]). It is read to its end as the file stands
/// when the reads get there, as the route that reads it whole reads it, so lines a writer appends while
/// the run reads are read too.
#[cfg(unix)]
fn raw_windowed_regular_stdin(
    mut file: std::fs::File,
    meta: &std::fs::Metadata,
    min: u64,
) -> Option<RawWindowed> {
    regular_stdin_left(&mut file, meta, min)?;
    Some((Box::new(file), None, Vec::new()))
}

/// The fewest bytes a pipe on standard input holds for `-R` to read it a window at a time: one window
/// (256 KiB in every build that ships, #7412). The probe that learns it is held until its lines are
/// run, as the first window, so its size is the run's peak: four windows (1 MiB) held `-R` over a pipe
/// at 1.68 MiB of anonymous memory on the 7950X at every size from 1 MB to 100 MB, where the same lines
/// read from a file held 0.91 and jq 1.7.1 holds 0.84. A pipe that ends sooner is read whole, which
/// holds no more than the window would. A line reader has no certifying thread, so the plain route's
/// two windows ([`window::min_windowed_pipe_bytes`]) are not needed.
#[cfg(unix)]
fn raw_window_min_pipe_bytes() -> u64 {
    lazy_window_bytes() as u64
}

/// [`raw_windowed_stdin`] over a pipe it has judged, which is windowed once it holds `min` bytes.
#[cfg(unix)]
fn raw_windowed_pipe(file: std::fs::File, min: u64) -> Option<RawWindowed> {
    let front = probe_stdin_pipe(&file, min)?;
    Some((Box::new(file), None, front))
}

/// The regular file, or the several regular files (#7218), a `--seq` stream is read from a window at a time (#7082), in the shape
/// [`windowed_plain_file`] gives, with each RS byte read as a space, or the pipe on standard input
/// ([`windowed_seq_pipe`], #7164); or `None` for a run that is not one.
///
/// What the whole-file route does for a stream that is "clean" (see [`seq_plain_json_inputs`]) is blank
/// its RS bytes and read it as plain JSON, so this does the same a window at a time, and only for the
/// streams [`window::Reread::is_plain_seq_records`] can vouch for without holding the file: those of
/// RFC 7464's own framing, every record `RS value LF`. Any other stream, whatever it holds (a fault, a
/// truncated tail, records the strict validator turns down), is left to the route that walks it
/// whole, with the text untouched: the prepass reads the file by position and moves nothing. A
/// `--slurp` run holds every value anyway, and `--validate` and `-n` are other routes.
fn windowed_seq_file(args: &JqCommand) -> Option<WindowedSource> {
    if args.slurp || args.validate || args.null_input || lazy_route_forced_off() {
        return None;
    }
    // #7218: several files are windowed when each is plain records on its own and ends in an LF (the
    // prepass says so, file by file), so what the join holds is what each file holds; any other list is
    // the whole-file route's.
    let files = get_input_files(args);
    SEQ_FILES_TAIL.with(|tail| *tail.borrow_mut() = None);
    SEQ_PIPE_TAIL.with(|tail| *tail.borrow_mut() = None);
    let Some((files, reader, reread)) =
        windowed_source(args, window::min_windowed_seq_file_bytes())
    else {
        // #7164: a pipe on standard input, which cannot be read twice, is certified as it is read.
        return files.is_empty().then(windowed_seq_pipe).flatten();
    };
    if reread.opens_files_by_path() {
        // #7221: a long list, whose files the run opens as it reaches them, is judged a file at a
        // time on the handle the run opened; from the first that is not plain records the stream is
        // the whole-file route's ([`hand_on_seq_files_tail`]).
        let slot = window::SeqFilesTailSlot::default();
        SEQ_FILES_TAIL.with(|tail| *tail.borrow_mut() = Some(std::rc::Rc::clone(&slot)));
        reread.blank_rs();
        return Some((
            files,
            reader.blanking_rs().certifying_seq_files(slot),
            reread,
        ));
    }
    // #7775: a program that can halt can stop at its first record, where jq has read no further, so no
    // file is read whole first to vouch for it: each is judged as the run reaches it, a lone one by
    // the gate of #7262, several as from a first file that is not plain (#7341).
    let plain = if PROGRAM_HALTS.with(std::cell::Cell::get) {
        if files.len() < 2 {
            drop(reader);
            return gated_seq_source(files);
        }
        0
    } else {
        reread.plain_seq_files()
    };
    // #7341: the first file not plain may be the first of all: the files from it are judged as the run
    // reaches them, and one that opens with an RS is read by a gate of its own.
    if files.len() > 1 && plain < files.len() {
        // #7279: several files the run holds, the first `plain` of them plain records ending in an LF: those
        // are read a window at a time, and the ones from the first that is not are judged as the run
        // reaches them, as for a long list; what is not read so is the whole-file route's
        // ([`hand_on_seq_files_tail`]).
        let slot = window::SeqFilesTailSlot::default();
        SEQ_FILES_TAIL.with(|tail| *tail.borrow_mut() = Some(std::rc::Rc::clone(&slot)));
        reread.blank_rs();
        return Some((
            files,
            reader.blanking_rs().stopping_seq_files_at(slot, plain),
            reread,
        ));
    }
    if plain < files.len().max(1) {
        // #7262: a lone source the prepass turns down is read as a `--seq` pipe is (#7164), up to its first
        // record that is not plain, so one bad record does not cost the whole stream its windows.
        drop(reader);
        return gated_seq_source(files);
    }
    reread.blank_rs();
    Some((files, reader.blanking_rs(), reread))
}

/// A lone `--seq` source that is a regular file (named, or on standard input) which the prepass of
/// [`windowed_seq_file`] could not vouch for (#7262): it holds a record that is not `RS value LF`, or
/// none at all. It is read as a `--seq` pipe is ([`window::WindowedFiles::seq_pipe`], #7164): from where it
/// stands, a window at a time while its records are plain, each certified when the RS after it is read. A
/// record that is not plain with plain records after it is read as jq's reader reads it, and the windows
/// carry on (#7322: a bad first record no longer costs the whole file). From the first the windows cannot
/// carry on after, the rest is read and handed to the route that walks a stream whole
/// ([`hand_on_seq_pipe_tail`]), where jq's reader stands after the records already run. A stream that is
/// not plain from its first byte is handed on whole, as that route would have read it. Several files are
/// [`window::WindowedFiles::stopping_seq_files_at`]'s, which gives such a file a gate of its own (#7341).
#[cfg(unix)]
fn gated_seq_source(files: Vec<PathBuf>) -> Option<WindowedSource> {
    use std::io::Seek;
    let mut file = match files.as_slice() {
        // A duplicate of descriptor 0, at the offset the prepass (which reads by position) left alone.
        [] => stdin_to_window()?.0,
        [path] => std::fs::File::open(path).ok()?,
        _ => return None, // patchcov: coverage tolerate-line reason="unreachable: several files go to stopping_seq_files_at before this is asked (#7341)"
    };
    // A file the whole-file route could not hold (a sparse file of terabytes) is that route's to report,
    // as it reads it before it runs anything (`jq: error: cannot allocate memory`, #7576): read here, the
    // records before the bad one would be run first.
    let start = file.stream_position().ok()?;
    let left = file.metadata().ok()?.len().saturating_sub(start);
    if !could_hold(left) {
        return None;
    }
    let block = window::window_bytes();
    let slot = window::SeqTailSlot::default();
    SEQ_PIPE_TAIL.with(|tail| *tail.borrow_mut() = Some(std::rc::Rc::clone(&slot)));
    Some((
        files,
        window::WindowedFiles::seq_pipe(std::rc::Rc::new(file), Vec::new(), block, slot),
        std::rc::Rc::new(window::Reread::seen(window::SeenFault::default())),
    ))
}

#[cfg(not(unix))]
fn gated_seq_source(_files: Vec<PathBuf>) -> Option<WindowedSource> {
    None
}

/// Whether `len` bytes can be allocated, as the whole-file route allocates a file it reads
/// (`std::fs::read` reserves the file's length at once and fails, not aborts, when it cannot). The room
/// is given back at once.
#[cfg_attr(not(unix), allow(dead_code))]
fn could_hold(len: u64) -> bool {
    usize::try_from(len).is_ok_and(|len| Vec::<u8>::new().try_reserve_exact(len).is_ok())
}

/// The regular files the plain route reads a window at a time (#6920), opened, and the means to read
/// them again for a fault's wording, with the file list the run then has (the paths, or none for a
/// standard input that is a regular file, #7024); or `None` for a run that is not one: a pipe, a
/// directory or a terminal, a list with a path that is not a regular file, files too small between them
/// to be worth it (a lone file of 4 MiB, or [`windowed_regular_files`]'s several), and every flag that has
/// the route read the stream whole (`--slurp`, `--validate`, `--seq`). A file that does not open here is
/// left to the route that reports it.
///
/// The path is judged by `stat`, which opens nothing: opening a named pipe (`<(cmd)`, `mkfifo`)
/// pairs with its writer, and a handle dropped on the way to another route would take the
/// writer's bytes with it. A path that names a descriptor the run already holds (`/dev/stdin`,
/// `/dev/fd/N`) is left alone too: the file it opens may share an offset with the descriptor on
/// some systems, so it is not read from its start, and the fault is worded from its start.
fn windowed_plain_file(args: &JqCommand) -> Option<WindowedSource> {
    if args.slurp || args.validate || args.seq || args.null_input {
        return None;
    }
    windowed_source(args, window::min_windowed_file_bytes()).or_else(|| {
        // #7024: a pipe on standard input, read a window at a time with its first fault kept as it is
        // read (`--seq` over a pipe is [`windowed_seq_pipe`]'s, #7164).
        let files = get_input_files(args);
        if files.is_empty() {
            windowed_stdin_pipe()
        } else {
            // #7478: a lone pipe named on the command line, or `-`, is read as standard input is.
            windowed_named_pipe(&files)
        }
    })
}

/// What a route that reads its source a window at a time is handed: the file list the run then has,
/// the reader, and the means to read the stream again for a fault's wording.
type WindowedSource = (
    Vec<PathBuf>,
    window::WindowedFiles,
    std::rc::Rc<window::Reread>,
);

/// The source [`windowed_plain_file`] and [`windowed_seq_file`] read a window at a time, once their own
/// flags have let the run through: a regular file of `min` bytes or more named on the command line
/// (4 MiB for the plain route, [`window::min_windowed_seq_file_bytes`] for `--seq`, #7260), several
/// regular files (4 MiB or more between them), or standard input when it is one (#7024). Each file is
/// read on past the length `stat` gives here, to the end it has when the reads get there, as jq reads it
/// (#7446); a `--seq` stream stops at that length, which its prepass vouched for.
fn windowed_source(args: &JqCommand, min: u64) -> Option<WindowedSource> {
    let files = get_input_files(args);
    if files.is_empty() {
        let (reader, reread) = windowed_stdin_file(min)?;
        return Some((files, reader, reread));
    }
    if files.len() > 1 {
        let (reader, reread) = windowed_regular_files(&files)?;
        return Some((files, reader, reread));
    }
    let (path, meta) = lone_regular_file(&files, min)?;
    let (file, start, len) = lone_windowed_file(path, &meta)?;
    let reread = window::Reread::new(&file, start, len, path.clone()).ok()?;
    Some((
        files,
        window::WindowedFiles::new(vec![(std::rc::Rc::new(file), len)], window::window_bytes()),
        std::rc::Rc::new(reread),
    ))
}

/// Whether the first of `sources` with a byte holds only the start of the BOM (`EF` or `EF BB`), which
/// the sources after it go on with or end (#7566). One definition for the windowed route's refusal
/// ([`bom_cut_across_files`]) and the tests that compare that route with the one that reads the files
/// whole.
#[cfg(any(unix, test))]
fn first_with_bytes_is_a_cut_bom(sources: impl IntoIterator<Item = impl AsRef<[u8]>>) -> bool {
    sources
        .into_iter()
        .find(|source| !source.as_ref().is_empty())
        .is_some_and(|first| crate::cli::front_matter::truncated_bom_len(first.as_ref()) > 0)
}

/// Whether the list `files` opens with a mark cut across files ([`first_with_bytes_is_a_cut_bom`]).
/// The windows skip a mark at the front of the first file with bytes alone, so such a list is left to
/// the route that reads the files whole, which joins the mark across them ([`strip_leading_json_bom`]).
/// A file that will not open or read here is left to that route too.
#[cfg(unix)]
fn bom_cut_across_files(files: &[PathBuf]) -> bool {
    let mut unreadable = false;
    let heads = files.iter().map(|path| {
        std::fs::File::open(path)
            .and_then(|mut file| read_head(&mut file))
            .unwrap_or_else(|_| {
                // patchcov: coverage tolerate reason="untestable: a file judged readable a moment ago that fails to read"
                unreadable = true;
                Vec::new()
                // patchcov: coverage end
            })
    });
    first_with_bytes_is_a_cut_bom(heads) || unreadable
}

/// How many files the several-files route holds open: each is kept by the second read that words a
/// fault, which reads them all again, and a process has only so many descriptors. A process's descriptor
/// table starts at 64 slots and doubling it waits for an RCU grace period (35 ms on the 7950X's Linux, for
/// each doubling) when the process has a thread besides, so a list that took the table past 64 added more
/// than the whole of a 10 MiB run: 32 files and the standard ones stay under it. A longer list is opened a
/// file at a time, by path ([`window::NamedFile`]).
const MAX_WINDOWED_FILES: usize = 32;

/// Several regular files, 4 MiB or more between them, read a window at a time as the one stream jq reads
/// them as (#7024). Each is judged as the lone file is ([`regular_file`]), and one that is not or one
/// that does not open leaves the run to the route that reads them whole and reports what it finds. Up to
/// [`MAX_WINDOWED_FILES`] are held open from the start; a longer list is opened to be judged, closed, and
/// opened again when the run reaches each file, which reads what the path names then, as jq does
/// ([`window::NamedFile`]); one that will not open then is reported as jq's reader would.
#[cfg(unix)]
fn windowed_regular_files(
    files: &[PathBuf],
) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    if files.len() > MAX_WINDOWED_FILES {
        // Each file is closed once judged, so the descriptors held stay a few.
        let mut named = Vec::with_capacity(files.len());
        judge_regular_files(files, window::min_windowed_file_bytes(), |path, _, _| {
            named.push(std::rc::Rc::new(window::NamedFile::new(path.clone())));
        })?;
        if bom_cut_across_files(files) {
            return None;
        }
        return Some((
            window::WindowedFiles::named(&named, window::window_bytes()),
            std::rc::Rc::new(window::Reread::new_named(&named)),
        ));
    }
    let mut opened = Vec::with_capacity(files.len());
    judge_regular_files(files, window::min_windowed_file_bytes(), |_, file, meta| {
        opened.push((std::rc::Rc::new(file), meta.len()));
    })?;
    if bom_cut_across_files(files) {
        return None;
    }
    let reread = window::Reread::new_many(&opened);
    Some((
        window::WindowedFiles::new(opened, window::window_bytes()),
        std::rc::Rc::new(reread),
    ))
}

#[cfg(not(unix))]
fn windowed_regular_files(
    _files: &[PathBuf],
) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    None
}

/// The judgement of several files for a route that reads them a window at a time (#7024), the plain
/// filter's and `-R`'s: each a regular file by `stat`, `min` bytes or more between them, and then, each
/// opened, a regular file that is not the run's standard input or output. Every path is judged by `stat`
/// before any is opened, so a list of small files is turned down without the cost of opening them.
/// `keep` gets each file as it is opened, with its path and `fstat`, in order; `None` for a list that is
/// turned down, part-way included.
fn judge_regular_files(
    files: &[PathBuf],
    min: u64,
    mut keep: impl FnMut(&PathBuf, std::fs::File, std::fs::Metadata),
) -> Option<()> {
    let mut total = 0u64;
    for path in files {
        total = total.checked_add(regular_file(path)?.len())?;
    }
    if total < min {
        return None;
    }
    let run = RunFiles::new();
    for path in files {
        let file = std::fs::File::open(path).ok()?;
        // What was opened, not what the path named a moment ago.
        let meta = file.metadata().ok()?;
        if !meta.is_file() || run.names(&meta) {
            return None;
        }
        keep(path, file, meta);
    }
    Some(())
}

/// [`judge_regular_files`] for a list whose files are opened when the run reaches them (`-R`'s past
/// [`MAX_WINDOWED_FILES`], #7024), by `stat` alone: a regular file each, `min` bytes or more between
/// them, none of them a file standard input, output or error is open on. Nothing is opened, so a list of
/// hundreds of files costs the run one system call each beyond what reading them costs. A file that
/// `stat` finds and that will not open (no read permission) is found when the run reaches it, and
/// reported as jq reports it, in jq's words once its reader is past it ([`note_raw_open_failure`]).
fn judge_regular_paths(files: &[PathBuf], min: u64) -> Option<()> {
    let run = RunFiles::new();
    let mut total = 0u64;
    for path in files {
        let meta = regular_file(path)?;
        if run.names(&meta) {
            return None;
        }
        total = total.checked_add(meta.len())?;
    }
    (total >= min).then_some(())
}

/// What `path` is if it is a regular file: judged by `stat`, which opens nothing (opening a named pipe
/// pairs with its writer, and a handle dropped on the way to another route would take the writer's bytes
/// with it); not standard input, nor a path that names a descriptor the run already holds (`/dev/stdin`,
/// `/dev/fd/N`), which may share an offset with it. Whether it is one of the run's own descriptors
/// ([`names_stdin`], [`names_output`]) is left to the caller, which asks once it has a reason to open it.
fn regular_file(path: &PathBuf) -> Option<std::fs::Metadata> {
    if window::whole_file_forced() || is_stdin_dash(path) || path.starts_with("/dev/fd/") {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then_some(meta)
}

/// The one regular file of at least `min_len` bytes that `files` names, with its `stat`: the shape
/// every route that reads a file a window at a time takes (#6920, #7023), judged in one place. Not
/// stdin, standard output or error, a pipe or directory, several files or a small file.
/// The path is judged by `stat`, which opens nothing: opening a named pipe pairs with its writer, and
/// a handle dropped on the way to another route would take the writer's bytes with it. A path that
/// names a descriptor the run holds (`/dev/fd/7 7<f`, `/dev/stdin`) is one: the file it opens may
/// share that descriptor's offset (macOS duplicates the descriptor), so its windows are read from
/// where that offset stands ([`lone_windowed_file`]), as jq reads it, and on to the end it has then
/// (#7446), where the route that reads it whole read it before the program ran. A path whose `stat` is
/// the file standard input is open on (Linux's `/dev/stdin`, `/dev/fd/0` and `/proc/self/fd/0`, or the
/// file's own name) is one where a new open of it does not share descriptor 0's offset
/// ([`shares_stdin`], #7698).
fn lone_regular_file(files: &[PathBuf], min_len: u64) -> Option<(&PathBuf, std::fs::Metadata)> {
    let [path] = files else {
        return None;
    };
    if window::whole_file_forced() {
        return None;
    }
    let meta = match descriptor_path(path) {
        // Standard output and error, whose `stat` on macOS names the descriptor's own file system and so
        // escapes [`names_output`].
        Some(1 | 2) => return None,
        Some(_) => std::fs::metadata(path)
            .ok()
            .filter(std::fs::Metadata::is_file)?,
        None => regular_file(path)?,
    };
    (meta.len() >= min_len && !shares_stdin(path, &meta) && !names_output(&meta))
        .then_some((path, meta))
}

/// The descriptor a `/dev/fd/N` path names.
fn descriptor_path(path: &Path) -> Option<u32> {
    path.strip_prefix("/dev/fd/").ok()?.to_str()?.parse().ok()
}

/// The lone file [`lone_regular_file`] judged, opened, with where its stream starts and how much of it
/// was there to read then: where the open left its offset, which is its start, or for a path that
/// names a descriptor and shares its offset, where that offset stands (#7446). `None` when the offset
/// is past the length `stat` gave.
fn lone_windowed_file(path: &Path, meta: &std::fs::Metadata) -> Option<(std::fs::File, u64, u64)> {
    use std::io::Seek;
    let mut file = std::fs::File::open(path).ok()?;
    let start = file.stream_position().ok()?;
    let len = meta.len().checked_sub(start)?;
    Some((file, start, len))
}

/// Standard input when it is a regular file of 4 MiB or more left to read (`jq … < file`, #7024),
/// read by a duplicate of descriptor 0 from the offset it is at: the stream is what is left of the file
/// from there, and the fault's second read is by position over the same bytes, which a pipe cannot give.
/// A terminal, a pipe, a device and every standard input [`stdin_to_window`] turns down are left to that
/// route.
#[cfg(unix)]
fn windowed_stdin_file(min: u64) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    let (file, _) = stdin_to_window()?;
    windowed_regular_stdin(file, false, min)
}

/// Whether a failed read says the descriptor was not opened for reading (`EBADF`: `jq . 0>file`). Rust's
/// own standard input reads such a descriptor as empty, which is how the route that reads it whole has
/// always answered, so a windowed route declines it rather than report a failure that route never meets
/// (#7024). `EBADF` is 9 on every Unix.
#[cfg(unix)]
fn not_open_for_reading(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(9)
}

/// Standard input as a windowed route may read it (#7024): a duplicate of descriptor 0, with its `stat`.
/// `None` when something has read it already (its bytes are held for the route that reads them whole,
/// [`STDIN_PUSHBACK`]), or when the run also writes to it (`jq . <> f >&0`): the windows are read a few at
/// a time while the output is written, so its writes would land where the next window is read from, and
/// the whole-file route had read all of it first. Which shapes a route takes, and how much of one, is the
/// route's to judge, through [`regular_stdin_left`] and [`probe_stdin_pipe`]; the plain route, `--seq` and
/// `-R` all start here, so they cannot drift apart on what standard input they may read.
#[cfg(unix)]
fn stdin_to_window() -> Option<(std::fs::File, std::fs::Metadata)> {
    use std::os::fd::AsFd;
    if window::whole_file_forced() || STDIN_PUSHBACK.with(|slot| slot.borrow().is_some()) {
        return None;
    }
    let file = std::fs::File::from(std::io::stdin().as_fd().try_clone_to_owned().ok()?);
    let meta = file.metadata().ok()?;
    (!names_output(&meta)).then_some((file, meta))
}

/// Where a regular file on standard input stands, and how much of it is left from there, when that is
/// `min` bytes or more and the descriptor can be read (a one-byte read by position, which moves nothing,
/// finds one opened only for writing, [`not_open_for_reading`]); `None` for anything else.
#[cfg(unix)]
fn regular_stdin_left(
    file: &mut std::fs::File,
    meta: &std::fs::Metadata,
    min: u64,
) -> Option<(u64, u64)> {
    use std::io::Seek;
    use std::os::unix::fs::FileExt;
    if !meta.is_file() {
        return None;
    }
    let start = file.stream_position().ok()?;
    super::stdin_offset::note_origin(start);
    let len = meta.len().checked_sub(start)?;
    let unreadable = file
        .read_at(&mut [0u8], start)
        .is_err_and(|error| not_open_for_reading(&error));
    (len >= min && !unreadable).then_some((start, len))
}

/// The front of a pipe on standard input, read to learn whether it holds `min` bytes, since its length is
/// not known: the bytes when it does. A pipe that ends sooner hands what it held, and the failure if a
/// read failed, to the route that reads it whole ([`STDIN_PUSHBACK`], [`STDIN_PUSHBACK_ERROR`]), as if
/// that route had read them itself, and this returns `None`. A probe that reads all `min` bytes cannot have
/// failed, since its reads stop at the limit. A descriptor not opened for reading reads as empty, as Rust's
/// standard input reads it ([`not_open_for_reading`]).
#[cfg(unix)]
fn probe_stdin_pipe(file: &std::fs::File, min: u64) -> Option<Vec<u8>> {
    probe_pipe(file, min, None)
}

/// [`probe_stdin_pipe`] over standard input (`named` is `None`) or over a pipe named on the command line
/// (#7478), whose short front goes to [`hand_back_short_pipe`].
#[cfg(unix)]
fn probe_pipe(file: &std::fs::File, min: u64, named: Option<&PathBuf>) -> Option<Vec<u8>> {
    // The probe's whole size at once, so that its bytes are not grown and copied on the way.
    let mut front = Vec::with_capacity(usize::try_from(min).unwrap_or(0));
    let error = Read::take(file, min)
        .read_to_end(&mut front)
        .err()
        .filter(|error| !not_open_for_reading(error));
    if (front.len() as u64) < min {
        hand_back_short_pipe(named, front, error);
        return None;
    }
    Some(front)
}

/// What a probe read of a pipe that ended before a windowed route would take it, handed to the route that
/// reads it whole as if that route had read it itself: standard input's through [`STDIN_PUSHBACK`] (and
/// the failure of a read through [`STDIN_PUSHBACK_ERROR`]), a pipe named on the command line's (#7478)
/// through [`NAMED_PUSHBACK`], which that route takes for the same list of files: such a pipe gives its
/// bytes once, and opening it again waits for a writer that has gone.
#[cfg(unix)]
fn hand_back_short_pipe(named: Option<&PathBuf>, bytes: Vec<u8>, error: Option<std::io::Error>) {
    match named {
        None => {
            STDIN_PUSHBACK_ERROR.with(|slot| *slot.borrow_mut() = error);
            STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(bytes));
            // #7741: the probe met the end (or a failure), which a terminal gives once per `^D`; a
            // route that reads on after the bytes handed back reads no more, as jq's stdio does not.
            super::stdin_offset::note_end_of_file();
        }
        // A read of a named pipe that fails after it opened leaves what it read as the pipe's bytes.
        Some(path) => NAMED_PUSHBACK.with(|slot| {
            let files = vec![path.clone()];
            *slot.borrow_mut() = Some((files.clone(), (files, vec![bytes], Vec::new())));
        }),
    }
}

/// A lone input named on the command line that gives its bytes once (#7478): a FIFO or a socket by its
/// path (`mkfifo`, `<(cmd)`), since #7737 a device (`/dev/urandom`, a terminal, a serial line), or
/// `/dev/stdin` or `/dev/fd/N` naming one ([`read_as_stream`]); judged by `stat`, which opens nothing.
/// `-` is standard input, which each route reads as it reads an unnamed one.
#[cfg(unix)]
fn named_pipe(files: &[PathBuf]) -> Option<&PathBuf> {
    let [path] = files else {
        return None;
    };
    if window::whole_file_forced() || is_stdin_dash(path) {
        return None;
    }
    let kind = std::fs::metadata(path).ok()?.file_type();
    read_as_stream(kind).then_some(path)
}

/// Whether a source of type `kind` is read as a stream, the way a pipe on standard input is: anything
/// but a regular file or a directory. A pipe, a FIFO and a socket (#7478) give their bytes once; so does
/// a character device (#7737: a terminal, `/dev/urandom`, a serial line), which may also never end, and
/// which jq reads a line at a time as it reads a pipe. A block device can be read again, but has no
/// length `stat` gives, so it is read as a stream too rather than whole. A directory keeps the routes
/// that report it. One definition for every route that tells a stream from a file (the windowed gates
/// for standard input and for a lone named source, the lazy start, and `--stream`'s probe), so none can
/// judge a source apart from the others.
fn read_as_stream(kind: std::fs::FileType) -> bool {
    !kind.is_file() && !kind.is_dir()
}

/// [`probe_stdin_pipe`] a block at a time (#7260): the probe's bytes as blocks of `block` bytes each,
/// in order, so the windows of the plain route free each once it is run, where one buffer of the
/// probe was held until the last of it was. A pipe that ends sooner is handed on as
/// [`probe_stdin_pipe`] hands it on, its blocks joined: the first has room past a block for the rest of
/// a short one (a stream of a little more than a block, as 1 MB is, is not copied), and room for the
/// bytes a window keeps in front of each (a line).
#[cfg(unix)]
fn probe_stdin_pipe_blocks(
    file: &std::fs::File,
    min: u64,
    block: usize,
) -> Option<std::collections::VecDeque<Vec<u8>>> {
    probe_pipe_blocks(file, min, block, None)
}

/// [`probe_stdin_pipe_blocks`] over standard input (`named` is `None`) or a pipe named on the command
/// line (#7478), whose short front goes to [`hand_back_short_pipe`].
#[cfg(unix)]
fn probe_pipe_blocks(
    file: &std::fs::File,
    min: u64,
    block: usize,
    named: Option<&PathBuf>,
) -> Option<std::collections::VecDeque<Vec<u8>>> {
    const ROOM: usize = 64 << 10;
    let block = block.max(1);
    let mut blocks = std::collections::VecDeque::new();
    let mut total = 0u64;
    let mut error = None;
    while total < min {
        let want = usize::try_from(min - total).map_or(block, |left| left.min(block));
        let mut bytes = Vec::with_capacity(want + ROOM);
        error = Read::take(file, want as u64)
            .read_to_end(&mut bytes)
            .err()
            .filter(|error| !not_open_for_reading(error));
        total += bytes.len() as u64;
        let short = bytes.len() < want;
        blocks.push_back(bytes);
        if short || error.is_some() {
            break;
        }
    }
    if total < min {
        let mut whole = blocks.pop_front().unwrap_or_default();
        for bytes in blocks {
            whole.extend_from_slice(&bytes);
        }
        hand_back_short_pipe(named, whole, error);
        return None;
    }
    Some(blocks)
}

/// [`windowed_stdin_file`] over a handle on descriptor 0 (its half that does not read the process's own
/// descriptors): `None` for anything but a regular file with 4 MiB or more left from the offset the handle
/// is at ([`regular_stdin_left`]), or one the run also writes to.
#[cfg(unix)]
fn windowed_regular_stdin(
    mut file: std::fs::File,
    shares_output: bool,
    min: u64,
) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    if shares_output {
        return None;
    }
    let meta = file.metadata().ok()?;
    let (start, len) = regular_stdin_left(&mut file, &meta, min)?;
    let reread = window::Reread::new(&file, start, len, PathBuf::new()).ok()?;
    Some((
        window::WindowedFiles::new(vec![(std::rc::Rc::new(file), len)], window::window_bytes()),
        std::rc::Rc::new(reread),
    ))
}

#[cfg(not(unix))]
fn windowed_stdin_file(_min: u64) -> Option<(window::WindowedFiles, std::rc::Rc<window::Reread>)> {
    None
}

/// Standard input when it is a pipe (or a socket) that holds two windows or more (#7024; four until
/// #7260, [`window::min_windowed_pipe_bytes`]), read a window at a time. Its length is not known, so
/// the first two windows are read to find out: a pipe that ends sooner hands
/// what it held to the route that reads it whole ([`STDIN_PUSHBACK`]), as if it had read it itself. It
/// cannot be read again for a fault's wording, so its windows are certified as they are read and the
/// first fault is kept ([`window::WindowedFile::from_pipe`]). Since #7737 a device is read so too
/// ([`read_as_stream`]): `/dev/urandom` never ends, and a terminal that streams lines may not, where the
/// route that reads it whole never got to the program. A terminal typed into ends at its `^D` before it
/// holds two windows, and is handed on whole as before. Every standard input [`stdin_to_window`] turns
/// down is left to that route.
#[cfg(unix)]
fn windowed_stdin_pipe() -> Option<WindowedSource> {
    let (file, meta) = stdin_to_window()?;
    if !read_as_stream(meta.file_type()) {
        return None;
    }
    windowed_pipe(file, window::min_windowed_pipe_bytes())
}

/// [`windowed_stdin_pipe`] over a pipe it has judged, which is windowed once it holds `min` bytes
/// ([`probe_stdin_pipe`]). A read that fails past the probe is the stream's end, reported after the
/// documents before it as on a regular file.
#[cfg(unix)]
fn windowed_pipe(file: std::fs::File, min: u64) -> Option<WindowedSource> {
    windowed_pipe_named(file, min, None)
}

/// [`windowed_pipe`] over standard input (`named` is `None`) or a pipe named on the command line
/// (#7478), which is the run's file list then, so its documents and faults name it.
#[cfg(unix)]
fn windowed_pipe_named(
    file: std::fs::File,
    min: u64,
    named: Option<&PathBuf>,
) -> Option<WindowedSource> {
    let blocks = probe_pipe_blocks(&file, min, window::window_bytes(), named)?;
    let seen = window::SeenFault::default();
    let reader = window::WindowedFiles::pipe(
        std::rc::Rc::new(file),
        blocks,
        window::window_bytes(),
        seen.clone(),
    );
    Some((
        named.cloned().into_iter().collect(),
        reader,
        std::rc::Rc::new(window::Reread::seen(seen)),
    ))
}

/// The plain route's read of a lone input named on the command line that gives its bytes once (#7478):
/// `-` is read as standard input is ([`windowed_stdin_pipe`]), named `<stdin>`; a FIFO or socket by its
/// path ([`named_pipe`]) is opened (which waits for its writer, as jq's open does) and read as a pipe on
/// standard input is, a window at a time once it holds two, so `halt` or `first(.), halt` over a producer
/// that never ends its stream ends at once, as jq does; the route that reads it whole read it to its end
/// first. A pipe that ends sooner hands its bytes to that route ([`hand_back_short_pipe`]).
#[cfg(unix)]
fn windowed_named_pipe(files: &[PathBuf]) -> Option<WindowedSource> {
    if let [path] = files {
        if is_stdin_dash(path) {
            let (_, reader, reread) = windowed_stdin_pipe()?;
            return Some((files.to_vec(), reader, reread));
        }
    }
    let path = named_pipe(files)?;
    let file = std::fs::File::open(path).ok()?;
    windowed_pipe_named(file, window::min_windowed_pipe_bytes(), Some(path))
}

#[cfg(not(unix))]
fn windowed_stdin_pipe() -> Option<WindowedSource> {
    None
}

#[cfg(not(unix))]
fn windowed_named_pipe(_files: &[PathBuf]) -> Option<WindowedSource> {
    None
}

/// A pipe (or a socket) on standard input that holds two windows or more of a `--seq` stream (#7164;
/// four until #7260, [`window::min_windowed_pipe_bytes`]), read a window at a time while its records are
/// RFC 7464's own framing ([`window::WindowedFiles::seq_pipe`]), each RS read as a space as
/// [`windowed_seq_file`] reads a regular file. Its length is not known, so the first two windows are
/// read to learn it, and a pipe that ends sooner is the whole-stream route's
/// ([`probe_stdin_pipe_blocks`]). The rest of a stream that turns out not to be plain is handed to that route
/// once the windows before it are out ([`hand_on_seq_pipe_tail`]), so there is no fault to word here.
/// A device on standard input is read so too since #7737 ([`read_as_stream`]).
#[cfg(unix)]
fn windowed_seq_pipe() -> Option<WindowedSource> {
    let (file, meta) = stdin_to_window()?;
    if !read_as_stream(meta.file_type()) {
        return None;
    }
    let blocks = probe_stdin_pipe_blocks(
        &file,
        window::min_windowed_pipe_bytes(),
        window::window_bytes(),
    )?;
    let slot = window::SeqTailSlot::default();
    SEQ_PIPE_TAIL.with(|tail| *tail.borrow_mut() = Some(std::rc::Rc::clone(&slot)));
    Some((
        Vec::new(),
        window::WindowedFiles::seq_pipe_blocks(
            std::rc::Rc::new(file),
            blocks,
            window::window_bytes(),
            slot,
        ),
        std::rc::Rc::new(window::Reread::seen(window::SeenFault::default())),
    ))
}

#[cfg(not(unix))]
fn windowed_seq_pipe() -> Option<WindowedSource> {
    None
}

thread_local! {
    /// Where the `--seq` pipe the run reads a window at a time leaves the rest of its stream (#7164).
    static SEQ_PIPE_TAIL: RefCell<Option<window::SeqTailSlot>> = const { RefCell::new(None) };
    /// Where the `--seq` list of files opened by path that the run reads a window at a time says it
    /// stopped (#7221).
    static SEQ_FILES_TAIL: RefCell<Option<window::SeqFilesTailSlot>> = const { RefCell::new(None) };
}

/// Hands the files of a `--seq` list from the first that was not plain records (#7221) to the route
/// that reads files whole, as the files it reads ([`NAMED_PUSHBACK`]); `true` when the windows stopped
/// at one.
///
/// jq's reader stands after the records already run as it stands after an RS and that many line
/// breaks, with nothing pending (see [`crate::cli::jq_seq_reader::resumed_stream`]), so a source of those
/// bytes goes first, named as the file before: a parse error's line counts every line of the stream,
/// and a byte-order mark is skipped only at its front, as in jq. It is a source of its own because the
/// line a runtime error names (`(at <file>:N)`) counts from its file's start. The files from the one that stopped the windows
/// are read again by path, as the run that reaches them reads them; one that will not open now is
/// reported by that route, past the files before it. `past_open_failure` is a run that met a file that
/// did not open, which jq's main loop ends after the next value: the tail's first.
fn hand_on_seq_files_tail(args: &JqCommand, past_open_failure: bool) -> bool {
    let Some(tail) = SEQ_FILES_TAIL
        .with(|slot| slot.borrow_mut().take())
        .and_then(|slot| slot.borrow_mut().take())
    else {
        return false;
    };
    crate::cli::jq_seq_reader::seed_token_byte(tail.token_byte);
    let named = get_input_files(args);
    let (mut files, mut raws) = (Vec::new(), Vec::new());
    if tail.lines > 0 {
        files.push(named[tail.index - 1].clone());
        raws.push(crate::cli::jq_seq_reader::resumed_stream(
            tail.lines,
            Vec::new(),
        ));
    }
    let front = files.len();
    // #7341: a file a gate of its own read up to a stretch it could not carry on after goes as the rest
    // of it, from that stretch, behind the front that resumes jq's reader after its lines before it; the
    // files after it are read by path.
    let mut failures = Vec::new();
    let from = match tail.front {
        Some(rest) => {
            let path = &named[tail.index];
            // patchcov: coverage tolerate reason="untestable: a read that fails after the file opened"
            if let Some(error) = &rest.error {
                let last = tail.index + 1 == named.len();
                failures.push((front + 1, InputFileOpenError::from_io(path, error, last)));
            }
            // patchcov: coverage end
            files.push(path.clone());
            raws.push(rest.stream);
            tail.index + 1
        }
        None => tail.index,
    };
    let at = files.len();
    let (rest, rest_raws, rest_failures) = read_input_files(&named[from..], false, false);
    files.extend(rest);
    raws.extend(rest_raws);
    failures.extend(
        rest_failures
            .into_iter()
            .map(|(at_file, failure)| (at_file + at, failure)),
    );
    if past_open_failure {
        FIRST_OPEN_FAILURE_AT.with(|first| first.set(Some(front)));
    }
    NAMED_PUSHBACK.with(|slot| *slot.borrow_mut() = Some((named, (files, raws, failures))));
    true
}

/// Hands the rest of a `--seq` pipe whose windows ended at a record that is not plain (#7164) to the
/// route that reads standard input whole, as the bytes it reads ([`STDIN_PUSHBACK`]), where jq's reader
/// would stand after the records already run ([`crate::cli::jq_seq_reader::resumed_stream`]); `true` when
/// there was one.
///
/// #7262: the same for a lone named file read so ([`gated_seq_source`]), whose bytes go to that route as the
/// file's ([`NAMED_PUSHBACK`]): the line a runtime error names counts from the file's start, which the
/// resumed stream's line breaks keep, and a parse error's counts every line of the stream, which is the
/// file. A read that failed part way is reported after the bytes read before it, as a file that failed.
fn hand_on_seq_pipe_tail(args: &JqCommand) -> bool {
    let Some(tail) = SEQ_PIPE_TAIL
        .with(|slot| slot.borrow_mut().take())
        .and_then(|slot| slot.borrow_mut().take())
    else {
        return false;
    };
    crate::cli::jq_seq_reader::seed_token_byte(tail.token_byte);
    crate::cli::jq_seq_reader::seed_line_base(tail.line_base);
    let stream = tail.stream;
    let named = get_input_files(args);
    if let [path] = named.as_slice() {
        let failures = tail
            .error
            .map(|error| (1, InputFileOpenError::from_io(path, &error, true)))
            .into_iter()
            .collect();
        NAMED_PUSHBACK.with(|slot| {
            *slot.borrow_mut() = Some((named.clone(), (named.clone(), vec![stream], failures)));
        });
        return true;
    }
    STDIN_PUSHBACK_ERROR.with(|slot| *slot.borrow_mut() = tail.error);
    STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(stream));
    true
}

/// Report every failure in `failures`, and note that the run must now exit 2.
fn report_open_failures(failures: &[(usize, InputFileOpenError)], open_failed: &mut bool) {
    for (_, e) in failures {
        report_unopenable_input(e, open_failed);
    }
}

mod seams;
use seams::*;

/// [`split_json_values`], with a value the splitter accepts but jq's parser refuses (`[1 2]`,
/// `{1:2}`) taken as the malformed one (#4311): the spans before it, and its start. That is
/// where `get_inputs`' stream parse stops, so the read jq resumes at follows it. Validates
/// every span, so only the routes that resume past a parse error ask for it.
pub(crate) fn split_json_values_strict(bytes: &[u8]) -> (Vec<(usize, usize)>, Option<usize>) {
    let (mut spans, malformed) = split_json_values(bytes);
    match spans
        .iter()
        .position(|&(start, end)| span_is_refused_by_jq(&bytes[start..end]))
    {
        Some(bad) => {
            let start = spans[bad].0;
            spans.truncate(bad);
            (spans, Some(start))
        }
        None => (spans, malformed),
    }
}

/// Find the byte ranges of JSON values in a byte slice.
///
/// This is a simple heuristic that finds the boundaries of top-level JSON values
/// by tracking brace/bracket nesting and handling strings.
///
/// Returns `Err(offset)` -- the byte offset the unparseable value started at
/// -- for content it can't recognize as any JSON value shape (a truncated
/// container/string, or a byte that starts none of the recognized shapes),
/// rather than silently skipping it. An earlier version of this function
/// skipped to the next whitespace and kept going, so `{invalid}`/`[1,2,`
/// produced `{}`/no output at all instead of an error (#1171) -- real jq
/// itself stops at the first parse failure, not skip-and-continue.
fn find_json_values(bytes: &[u8]) -> core::result::Result<Vec<(usize, usize)>, usize> {
    match split_json_values(bytes) {
        (values, None) => Ok(values),
        (_, Some(offset)) => Err(offset),
    }
}

/// What [`read_json_tail`] needs to know of the source it reads.
struct TailContext<'a> {
    /// `--stream`: the documents are read as its events, and no position is kept for the depth limit.
    stream: bool,
    /// Where the file starts in jq's input (#5497).
    file_start: (usize, usize),
    src: usize,
    seam: &'a Seam,
    /// The bytes jq read, where the text is a substitution of them (#5964).
    lossy: Option<&'a LossySource>,
    /// The stream ends in this source's last byte: it is the last file and no file after it
    /// failed to open (#6004).
    ends_stream: bool,
    /// How many line breaks came before the text, which a lone source read in windows has dropped
    /// the front of (#7023); `file_start` is then where the text starts, not the file.
    lines_before: usize,
    /// The read stops at the first fault (#8082): jq's reader model reads the rest of the input
    /// from the last sync point before it ([`model_read::enter_after_trigger`]), so what the reader
    /// would resume to read is read again there, and was all thrown away.
    stop_at_fault: bool,
}

/// The eager reader of a JSON text from byte `offset` on (#4311): the documents it holds, each ending
/// at `ends` in `raw`, and the parse errors jq meets on the way, which it resumes after. They are
/// appended to `values`, `ends` and `resumed_errors`, each error counting the documents in `values`
/// before it.
///
/// #7967 (ADR-0018's #7963 amendment E1): everything through the first fault is jq's, and past it
/// the reader resumes where jq's next read starts, so the documents and faults after it come in jq's
/// order. Their positions are best effort: a segment past a fault starts at its real place in the
/// text, where jq's parser does not count the bytes it dropped (#5923 kept that count, and carried it
/// into the next file).
///
/// `first_fault` is set to where the value the first fault is met in starts, unless it is set
/// already: the earliest byte the reader model has to read again (ADR-0033 step 5, `model_read`).
fn read_json_tail(
    raw: &str,
    mut offset: usize,
    cx: &TailContext,
    values: &mut Vec<OwnedValue>,
    ends: &mut Vec<usize>,
    resumed_errors: &mut Vec<(usize, TrailingParseError)>,
    first_fault: &mut Option<usize>,
) -> Result<()> {
    // #7931, #7934: jq's reads are counted over the bytes it read, not over the substitution.
    let mut faults = LineCounter::at_seam(raw.as_bytes(), cx.seam.clone()).reading(cx.lossy);
    faults.set_lines_before(cx.lines_before);
    // Where the last segment started and its place in jq's input, counted on from there.
    let mut place = (0, cx.file_start);
    let mut past_fault = false;
    loop {
        let mut segment = &raw[offset..];
        // #7470, #7611, #8399: past a fault, only through the next fault. Cutting `segment` (the
        // substituted UTF-8 text) bounds the prefix parse and splitter on `lossy` texts too, where
        // a trailing cut UTF-8 sequence otherwise left every resumed read walking to EOF; `read`
        // below still hands jq's parser model the original bytes from `offset` (stopping at its own
        // first fault), so the fault message and column remain jq's.
        if past_fault {
            segment = &segment[..fault_cut(segment.as_bytes(), cx.stream)];
        }
        #[cfg(test)]
        READ_JSON_TAIL_SEGMENT_BYTES.with(|n| n.set(n.get() + segment.len()));
        let seg_pos = (!cx.stream).then(|| {
            place = (
                offset,
                advance_source(place.1, raw.as_bytes(), cx.lossy, place.0..offset),
            );
            place.1
        });
        // The bytes jq read of this segment, where they are known.
        let read = cx.lossy.map(|lossy| {
            if offset == 0 {
                lossy.original.as_slice()
            } else {
                lossy.bytes(offset..raw.len())
            }
        });
        let seg_origin = seg_pos.map(|file| StreamOrigin {
            file,
            before: &[],
            read,
        });
        let (parsed, parse_error) = parse_json_stream_prefix(segment, seg_origin);
        let (spans, split_error) = split_json_values(segment.as_bytes());
        if spans.len() < parsed.len() {
            // patchcov: coverage tolerate reason="unreachable: the splitter is the more lenient of the two and the prefix parse materializes from its spans, so it cannot find fewer values -- the same internal-error guard as the non-resuming branch below (#1064), kept per segment (#4311)"
            return Err(anyhow::anyhow!(
                "internal error: the JSON splitter found {} values where the \
                 stream parse found {}",
                spans.len(),
                parsed.len()
            ));
            // patchcov: coverage end
        }
        let mut parsed = parsed;
        let start = parse_error.is_some().then(|| {
            offset
                + spans
                    .get(parsed.len())
                    .map(|&(start, _)| start)
                    .or(split_error)
                    .unwrap_or(segment.len())
        });
        // A number or literal the fault's own byte completes is
        // never read.
        if let (Some(start), Some(&(s, e))) = (
            start,
            parsed.len().checked_sub(1).and_then(|i| spans.get(i)),
        ) {
            if bare_token_lost_to_fault(raw.as_bytes(), (offset + s, offset + e), start, cx.stream)
            {
                parsed.pop();
            }
        }
        // #7947: past a fault jq's lexer starts the next read outside any string, which the
        // substitution of the whole text could not know: a quote the fault's read dropped puts the
        // text's strings out of step from there. A value read past a fault is substituted again
        // from the bytes jq read, from its own first byte, where jq's lexer is outside a string.
        // #7967 keeps this past the first fault: it decides the value, which the floor owes jq.
        if let (true, Some(lossy)) = (past_fault, cx.lossy) {
            for (value, &(s, e)) in parsed.iter_mut().zip(&spans) {
                let (vs, ve) = (offset + s, offset + e);
                if !lossy.changes(vs..ve) {
                    continue;
                }
                let fresh = succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(
                    lossy.bytes(vs..ve),
                );
                if fresh.as_bytes() != &raw.as_bytes()[vs..ve] {
                    if let (mut again, None) = parse_json_stream_prefix(&fresh, None) {
                        if again.len() == 1 {
                            *value = again.pop().expect("one value");
                        }
                    }
                }
            }
        }
        let read = parsed.len();
        ends.extend(spans.iter().take(read).map(|&(_, end)| offset + end));
        values.extend(parsed);
        let (Some(error), Some(start)) = (parse_error, start) else {
            break;
        };
        first_fault.get_or_insert(start);
        let (detected, mut line, resume) =
            meet_fault(&mut faults, raw.as_bytes(), start, cx.stream);
        // #6004, #7810: a bare token straight before the last byte, an opener or a quote, completes
        // in the read that reaches the end, so jq names the fault `<unknown>`.
        if cx.ends_stream
            && !cx.stream
            && read
                .checked_sub(1)
                .and_then(|i| spans.get(i))
                .is_some_and(|&(s, e)| {
                    bare_token_before_final_opener(raw.as_bytes(), (offset + s, offset + e), start)
                })
            && final_read_holds_last_byte(raw.as_bytes(), cx.seam, cx.lossy)
        {
            line = UNKNOWN_LINE as usize;
        }
        // A fault met in bytes moved onto this file is in the read of the file they came from,
        // which is the file jq names for it (#6004).
        let fault_source = faults.moved_source(detected).unwrap_or(cx.src);
        resumed_errors.push((
            values.len(),
            TrailingParseError {
                error,
                source: u32::try_from(fault_source).unwrap_or(u32::MAX),
                line: line as u64,
                seq_warning: false,
                as_parse_error: false,
            },
        ));
        if cx.stop_at_fault {
            break;
        }
        past_fault = true;
        let mut next = resume;
        // #5990: the read this one's end leaves starts inside a replacement when
        // the share of moved bytes it ends is cut through the run the
        // substitution replaced (a character the next file does not complete).
        let mut inside_edit = cx
            .lossy
            .and_then(|lossy| cx.seam.raw_start_inside_edit(detected, resume, lossy))
            // #7934: or the read of this file's own bytes ends inside a replaced run.
            .or_else(|| {
                (detected < raw.len() && faults.moved_source(detected).is_none())
                    .then(|| faults.read_end_inside_edit(detected))
                    .flatten()
            });
        // A read that starts inside a character starts on a byte
        // no JSON token begins with: jq raises there too and
        // discards that read as well (`}` padded so the read ends
        // inside `é`, then ` 7\n8\n`, reads the error twice, then
        // `8`). The fault is the parser's own, read from the byte the read starts on (#5975), at
        // that byte's real place (#7967: best effort past the first fault).
        while next < raw.len() && (inside_edit.is_some() || !raw.is_char_boundary(next)) {
            let line = faults.line_at_read_of(next);
            let fault_source = faults.moved_source(next).unwrap_or(cx.src);
            let read = match (inside_edit.take(), cx.lossy) {
                (Some(raw_start), Some(lossy)) => &lossy.original[raw_start..],
                (None, Some(lossy)) => lossy.bytes(next..raw.len()),
                (_, None) => &raw.as_bytes()[next..],
            };
            let error = seg_pos
                .and_then(|at| {
                    let (line, column) = advance_source(at, raw.as_bytes(), cx.lossy, offset..next);
                    jq::jq_stream_fault([read], line, column)
                })
                .map_or_else(|| EvalError::new("Invalid JSON text"), EvalError::new);
            resumed_errors.push((
                values.len(),
                TrailingParseError {
                    error,
                    source: u32::try_from(fault_source).unwrap_or(u32::MAX),
                    line: line as u64,
                    seq_warning: false,
                    as_parse_error: false,
                },
            ));
            next = faults.read_end(next);
        }
        if next >= raw.len() {
            break;
        }
        offset = next;
    }
    Ok(())
}

/// Documents of one source of a clean JSON stream that a program reading `input`/`inputs` converts
/// when they are read, not up front (#5661): the text and each document's byte range in it. A
/// stream of several files is one of these per file, in order (#5857).
struct LazyJsonInputs {
    text: std::rc::Rc<String>,
    spans: Vec<(usize, usize)>,
    /// The source tag of every document.
    source: u32,
    /// The source's [`Seam`], which its line counting starts from.
    seam: Seam,
    /// What the producer needs to scan the rest of the text when it has read `spans`; `None` when
    /// they are all of it (#5856).
    more: Option<LazyMore>,
    /// Where the file starts in jq's input (#5497): the stream's start for the first source, and
    /// counted for each later one when the producer moves on to it (#6455).
    file_start: (usize, usize),
    /// The stream ends in this source's last byte: it is the last file and no file after it failed
    /// to open (#6004). Read by the eager reader a later source's fault hands the stream to.
    ends_stream: bool,
    /// The stream's files were stitched before the route took them (#6455): a source's text and
    /// seam are as the eager loop reads them, and nothing is stitched again.
    stitched: bool,
    /// The text a source read a window at a time has dropped from the front of `text` (#7023): nothing
    /// for a source whose text is whole. Kept past the scan's end, which is where the next of several
    /// files starts in jq's input (#7024).
    dropped: DroppedText,
    /// The bytes jq read, where the text is a substitution of them (#5964): a fault tail is read over
    /// them, and the line of each document counts jq's reads in them (#7934). Kept for a source whose
    /// scan is done too, which is one chunk (`LAZY_CHUNK_FIRST_BYTES`) at most.
    lossy: Option<LossySource>,
}

/// A lazy stream whose scan is not finished (#5856): the producer scans the next chunk of `text`
/// when it has read the documents of the last, and hands a fault to the eager reader as
/// [`get_inputs`] does for one it finds up front.
struct LazyMore {
    /// Where the next chunk starts: the end of the last document scanned.
    scanned_to: usize,
    /// How many chunks have been scanned, which sizes the next.
    chunks: usize,
    /// The seams the end of a stream that turned malformed is read with: the lone source's, or the
    /// last source's of several (#6450).
    seams: Vec<Seam>,
    /// The tag of the last source, which the end of the stream names.
    last_source: u32,
    /// The last document of a chunk already read, which is all the end of the stream is read off:
    /// its first byte, and where it ends in the text. (Not its start: a window drops text before a
    /// document that starts on an earlier line is over, #7023.)
    last_span: Option<(u8, usize)>,
    /// The end of the stream where [`get_inputs`] recorded it before the scan, for a stream that is
    /// not UTF-8 (the one case whose seam the substitution moves); else it is read off the spans
    /// when the scan reaches the end.
    recorded_tail: Option<EofTail>,
    /// The source's bytes after the text, not read yet: a lone source starts on the front of it
    /// (#6451), each of several files read a window at a time on none of it (#7024), and the rest is
    /// read when the scan gets past that ([`read_lazy_rest`]).
    rest: Option<LazyRest>,
    /// A fault the scan meets is read by jq's reader model, which hands back to the scan at the next
    /// sync point ([`lazy_fault_by_model`], #7987 step 7b): a source read a window at a time, or one
    /// the materializing route read whole. Elsewhere the eager reader reads the rest of the stream.
    model: bool,
    /// With `model`: the byte after the last newline among the documents handed out that none of them
    /// holds, a sync point the model can be entered at when a fault comes before any newline after them.
    sync_before: Option<usize>,
}

/// The text a source read in windows has dropped from the front of `LazyJsonInputs::text`
/// (#7023). A window starts at a line start, so the two counts are all the dropped text is to
/// anything that reads the text from its front: the lines before it, and where it is in jq's input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct DroppedText {
    /// How many bytes came before the window.
    bytes: usize,
    /// How many line breaks came before the window.
    newlines: usize,
    /// How many line breaks were in the bytes an earlier file's cut document moved onto the front of
    /// the text (#7480), all of which go with the first window dropped: they are not the file's lines,
    /// but they are in jq's input ahead of the window.
    moved_newlines: usize,
    /// How many of the file's own bytes, as read, came before the window: `bytes` less the moved
    /// bytes, counted over the bytes jq read where the text is a substitution of them (#7987 step 7b:
    /// the reader model names a file's own offsets as read).
    own_read: usize,
}

impl DroppedText {
    /// Where the window starts in jq's input, given where the file does (#5497): at a line start.
    fn window_start(self, file_start: (usize, usize)) -> (usize, usize) {
        if self.bytes == 0 {
            file_start
        } else {
            (file_start.0 + self.moved_newlines + self.newlines, 0)
        }
    }

    /// `tail` with the line breaks of the dropped text added: the end of the stream counts them.
    fn count_in(self, tail: EofTail) -> EofTail {
        EofTail {
            newlines: tail.newlines.saturating_add(self.newlines as u64),
            ..tail
        }
    }
}

/// What is left to read of a lone source the lazy route started on the front of (#6451), or of one of
/// several files (#7024): a window at a time (#7023), with the bytes read after the front's last whole
/// character carried on.
struct LazyRest {
    windows: window::LineWindows,
}

/// How much of a lone source [`lone_lazy_start`] reads before the program starts: room for the
/// documents of the first chunks and the one that ends them. A source shorter than this is read whole
/// instead, so it is not derived from [`LAZY_CHUNK_FIRST_BYTES`]: shrinking the first chunk (#7264)
/// leaves unchanged which files *try* the lazy start (those longer than this). It does not leave
/// unchanged which of them take it: that is decided on the first chunk, 4 KiB where it was 64 KiB, so
/// a stream with a fault, or invalid UTF-8, further in than the first chunk now goes lazy and meets
/// the fault in a later chunk or window, where it used to be read whole by the eager route. The
/// answers are the same (the lazy route hands a fault to the eager reader from where it is).
const LAZY_PREFIX_BYTES: usize = 256 * 1024;

/// How much of a file longer than [`LAZY_PREFIX_BYTES`] [`lone_lazy_start`] reads first: room for the
/// first chunk's documents ([`LAZY_CHUNK_FIRST_BYTES`]) and the one that ends it, when they are not
/// a document of a few KiB; it reads on to the prefix when the first chunk does not fit (#7264).
const LAZY_START_BYTES: usize = 4 * LAZY_CHUNK_FIRST_BYTES;

const _: () = assert!(LAZY_START_BYTES <= LAZY_PREFIX_BYTES);

#[cfg(test)]
thread_local! {
    /// Test-only: [`LAZY_PREFIX_BYTES`] in its place, so a short stream starts on a prefix.
    static LAZY_PREFIX_OVERRIDE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Test-only: how many runs [`get_inputs`] started on the front of a lone source.
    static LONE_FRONT_STARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: the bytes [`lone_lazy_start`] had read when its first chunk was in them (#7264).
    static LONE_START_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: the windows [`read_lazy_window`] read onto the text, and the ones it read into a
    /// buffer of their own because something else held the text (#7264).
    static LAZY_WINDOWS_ONTO_TEXT: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

fn lazy_prefix_bytes() -> usize {
    #[cfg(test)]
    if let Some(bytes) = LAZY_PREFIX_OVERRIDE.with(std::cell::Cell::get) {
        return bytes;
    }
    LAZY_PREFIX_BYTES
}

/// Whether a run reads its one source the way the lazy route's lone source is read (#5661, #5856),
/// so [`get_inputs`] can start it on the front of the source (#6451): a program that reads
/// `input`/`inputs` (`track_eof`), over plain JSON documents, one file or stdin, nothing that
/// needs the whole text first. Every condition is one the lone source's branch of [`get_inputs`]
/// takes the stream on; `lone_lazy_read_is_the_lone_source_route_6451` checks the two agree.
/// A lone `-`, and a lone pipe named by its path, are read as standard input is (#7478).
fn lone_lazy_read(args: &JqCommand, track_eof: bool, files: &[PathBuf]) -> bool {
    lazy_read_flags(args, track_eof) && files.len() <= 1
}

/// The flags of a run whose documents the lazy route reads as the program asks for them: a program
/// that reads `input`/`inputs` (`track_eof`) over plain JSON documents, nothing that needs the whole
/// text first. One definition for the lone source ([`lone_lazy_read`]) and several files read a window
/// at a time ([`several_lazy_windowed_files`]).
fn lazy_read_flags(args: &JqCommand, track_eof: bool) -> bool {
    track_eof
        && !args.slurp
        && !args.stream
        && !args.stream_errors
        && !args.seq
        && !args.raw_input
        && args.input_dsv.is_none()
        && !args.validate
        && !lazy_route_forced_off()
}

/// Several regular files a program reading `input`/`inputs` reads a window at a time (#7024), each a
/// lazy source of its own read in turn, as the lone source past its front is (#7023); or `None` for a
/// run that reads them whole: a flag [`lazy_read_flags`] turns down, a path that is not a regular file
/// (judged as the plain route judges them), less than 4 MiB between them, a file that is not UTF-8, no
/// file with a document, or a first file with one that the route that reads them whole stitches onto
/// the next before it takes them ([`first_document_file_is_lazy`]).
/// Up to [`MAX_WINDOWED_FILES`] files are held open from the start; a longer list is opened a file at a
/// time ([`several_lazy_windowed_files_by_path`], #7197).
///
/// Every file is checked to be UTF-8 here, a block at a time, as the route that reads them whole
/// checks each before it takes them lazily: a file that is not is read as jq's substitution of its
/// bytes, which the reader that takes over at a fault does only for files read whole. The first file
/// with a byte is read past its BOM, which jq skips. Each file is left where its stream starts and is
/// read to its end as it stands when the run gets there (a `/proc` file, whose `stat` size is 0, and a
/// file a writer appends to meanwhile included), as jq reads it and as a longer list does (#7217).
fn several_lazy_windowed_files(
    args: &JqCommand,
    track_eof: bool,
    files: &[PathBuf],
) -> Option<Vec<(window::LineWindows, usize)>> {
    if files.len() < 2 || !lazy_read_flags(args, track_eof) {
        return None;
    }
    if files.len() > MAX_WINDOWED_FILES {
        return several_lazy_windowed_files_by_path(files);
    }
    let mut opened = Vec::with_capacity(files.len());
    judge_regular_files(files, raw_window_min_bytes(), |_, file, _| {
        opened.push(file);
    })?;
    // Each file, where its stream starts, and whether it is white space alone.
    let mut sources = Vec::with_capacity(opened.len());
    let mut before_first_byte = true;
    for mut file in opened {
        let (start, blank) = windowed_file_start(&mut file, &mut before_first_byte)?;
        sources.push((file, start, blank));
    }
    let first = sources.iter().position(|&(.., blank)| !blank)?;
    let count = sources.len();
    let (file, start, _) = &mut sources[first];
    if !first_document_file_is_lazy(file, *start, first, count)? {
        return None;
    }
    Some(
        sources
            .into_iter()
            .map(|(file, start, _)| {
                // No length: the file is read to the end it has when the reads get there.
                let windows =
                    window::LineWindows::new(Box::new(file), None, lazy_window_bytes(), Vec::new());
                // The start past a BOM is the mark jq's first read held (#7569).
                (windows, usize::try_from(start).unwrap_or(0))
            })
            .collect(),
    )
}

/// Where the stream starts in one of several files read a window at a time, and whether it is white
/// space alone; or `None` for a file that is not UTF-8 or will not read. The first file with a byte
/// (`before_first_byte` says no file before it had one, and is updated) starts past a BOM, which jq
/// skips. One definition for the list held open ([`several_lazy_windowed_files`]) and the list opened a
/// file at a time ([`several_lazy_windowed_files_by_path`]), so the two cannot judge a file apart.
fn windowed_file_start(
    file: &mut std::fs::File,
    before_first_byte: &mut bool,
) -> Option<(u64, bool)> {
    let start = if *before_first_byte {
        let mut head = Vec::with_capacity(3);
        (&*file).take(3).read_to_end(&mut head).ok()?;
        *before_first_byte = head.is_empty();
        // A file that is only the start of the mark, which the files after it go on with (#7566), is
        // not UTF-8 on its own, so the check below leaves the list to the route that joins it.
        crate::cli::front_matter::leading_bom_len(&head) as u64
    } else {
        0
    };
    let text = check_file_text(file, start)?;
    text.utf8.then_some((start, text.blank))
}

/// [`several_lazy_windowed_files`] for a list past [`MAX_WINDOWED_FILES`] (#7197): the files are judged
/// by `stat` ([`judge_regular_paths`]) and each is opened, checked to be UTF-8 and closed in turn, so
/// the list holds one descriptor, and each file's windows read through [`window::OpenWhenRead`], which
/// opens the path when the run first reads it, as jq does. A file that will not open then reads as no
/// bytes and is noted for the read hook ([`note_raw_open_failure`]), as for `-R`.
fn several_lazy_windowed_files_by_path(
    files: &[PathBuf],
) -> Option<Vec<(window::LineWindows, usize)>> {
    judge_regular_paths(files, raw_window_min_bytes())?;
    let count = files.len();
    let mut sources = Vec::with_capacity(count);
    let mut before_first_byte = true;
    let mut first: Option<usize> = None;
    for (at, path) in files.iter().enumerate() {
        let mut file = std::fs::File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let (start, blank) = windowed_file_start(&mut file, &mut before_first_byte)?;
        if first.is_none() && !blank {
            first = Some(at);
            if !first_document_file_is_lazy(&mut file, start, at, count)? {
                return None;
            }
        }
        sources.push((path, start, at));
    }
    first?;
    // Each file is opened when the run reaches it, so a failure to open is found by a read
    // ([`note_raw_open_failure`]).
    RAW_OPEN_FAILURES_POSSIBLE.with(|possible| possible.set(true));
    Some(
        sources
            .into_iter()
            .map(|(path, start, at)| {
                // No length: the file is read to its end as it stands when the run gets to it, as jq's
                // reader reads it, where the length a `stat` gave now may be another file's.
                let reader =
                    window::OpenWhenRead::new(path.clone(), at, at + 1 == count).starting_at(start);
                // The start past a BOM is the mark jq's first read held (#7569).
                let lead = usize::try_from(start).unwrap_or(0);
                let windows = window::LineWindows::new(
                    Box::new(reader),
                    None,
                    lazy_window_bytes(),
                    Vec::new(),
                );
                (windows, lead)
            })
            .collect(),
    )
}

/// Whether the first of `count` files with a document, at `pos` and read from `start`, starts the way
/// the route that reads the files whole takes them lazily without stitching them first
/// ([`lazy_json_sources`]): its first chunk clean, and, when that chunk is all of it, not ending in a
/// number or literal the next file could go on with. That route stitches such a file onto the next
/// and goes on lazily over all of them, so the windowed route turns it down. (Since #7480 the windowed
/// route would carry such a file's end onto the next as it carries a later file's; the gate keeps the
/// choice between the two routes where it was.) A file the front
/// ([`lazy_prefix_bytes`]) holds whole is asked of [`lazy_json_sources`] itself; a longer one is taken
/// only when the front's first chunk has more after it, which the whole text's would then too.
///
/// A first chunk the front ends inside (a first document longer than the front, #7447) is read on for,
/// twice as far each time, while more text may end it, as the lone source's start reads on
/// ([`lone_lazy_start`]): turning the files down there read every file whole.
fn first_document_file_is_lazy(
    file: &mut std::fs::File,
    start: u64,
    pos: usize,
    count: usize,
) -> Option<bool> {
    use std::io::{Seek, SeekFrom};
    let mut front = lazy_prefix_bytes();
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    let lazy = loop {
        (&*file)
            .take((front + 1 - bytes.len()) as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() <= front {
            // Every file was checked to be UTF-8.
            let text = String::from_utf8(bytes).ok()?;
            // Only the first file with a document is scanned: the others stand in.
            let mut probe: Vec<(Option<usize>, String)> = (0..count)
                .map(|at| (None, if at < pos { "" } else { "0" }.to_string()))
                .collect();
            probe[pos].1 = text;
            break matches!(lazy_json_sources(&probe, None), SeveralStart::Lazy(..));
        }
        // Up to the last whole character: the front may end inside one.
        let valid = std::str::from_utf8(&bytes[..front]).map_or_else(|e| e.valid_up_to(), str::len);
        let text = std::str::from_utf8(&bytes[..valid]).ok()?;
        let chunk = lazy_json_scan_chunk(text, 0, lazy_chunk_budget(0));
        match chunk.end {
            ChunkEnd::More => break true,
            ChunkEnd::Fault if !chunk.open_tail => break false,
            // More text may end the first chunk: the text ends inside a container or string, or
            // with its documents.
            _ => front = front.saturating_mul(2),
        }
    };
    file.seek(SeekFrom::Start(start)).ok()?;
    Some(lazy)
}

#[cfg(test)]
thread_local! {
    /// Test-only: how many runs [`get_inputs`] read as several files a window at a time.
    static SEVERAL_WINDOWED_STARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: how many times [`hand_off_later_sources`] gave the rest of a stream to the eager reader.
    static HAND_OFFS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: how many faults in a source with no file after it jq's reader model declined, leaving
    /// them to the eager reader ([`lazy_scan_on`]; a lone stream's are not counted).
    static LAST_SOURCE_DECLINES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: total bytes of `segment` passed to the prefix parse and splitter in [`read_json_tail`] (#8399).
    static READ_JSON_TAIL_SEGMENT_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How much of a file [`check_file_text`] reads at a time.
const UTF8_CHECK_BLOCK_BYTES: usize = 1 << 20;

/// What [`check_file_text`] found in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileText {
    /// The bytes are UTF-8.
    utf8: bool,
    /// Every byte is JSON white space (or there is none): the file holds no document.
    blank: bool,
}

/// What `file` holds from byte `start` on, read a block at a time (a character a block ends in is
/// carried to the next), with the file left at `start` when it is UTF-8; `None` when it cannot be read.
fn check_file_text(file: &mut std::fs::File, start: u64) -> Option<FileText> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut block = vec![0u8; UTF8_CHECK_BLOCK_BYTES];
    // The bytes of a character the last block ended inside, moved to the front.
    let mut carried = 0;
    let mut blank = true;
    loop {
        let read = match file.read(&mut block[carried..]) {
            Ok(read) => read,
            // patchcov: coverage tolerate-line reason="untestable: a signal that interrupts a read"
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // patchcov: coverage tolerate-line reason="untestable: a read that fails after the file opened"
            Err(_) => return None,
        };
        if read == 0 {
            break;
        }
        let filled = carried + read;
        blank = blank
            && block[carried..filled]
                .iter()
                .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
        carried = match std::str::from_utf8(&block[..filled]) {
            Ok(_) => 0,
            Err(e) if e.error_len().is_none() => {
                let valid = e.valid_up_to();
                block.copy_within(valid..filled, 0);
                filled - valid
            }
            Err(_) => {
                return Some(FileText {
                    utf8: false,
                    blank: false,
                })
            }
        };
    }
    file.seek(SeekFrom::Start(start)).ok()?;
    Some(FileText {
        utf8: carried == 0,
        blank: blank && carried == 0,
    })
}

/// One source [`defer_windowed_lazy_sources`] defers: the text read of it so far, the documents of its
/// first chunk in that text, the rest of it to read, and the bytes of a BOM before the text that jq's
/// first read of it held ([`Seam::lead`], #7569).
type WindowedLazySource = (String, Vec<(usize, usize)>, LazyRest, usize);

/// The read of a stream the lazy route reads a window at a time, for [`get_inputs`] to hand over:
/// `sources` deferred in order, each with the text read of it so far, the documents of its first chunk
/// in that text, and the rest of it to read. A lone source starts on its front (#6451, #7023), with a
/// chunk scanned; each of several files on none of it (#7024). Every file opened, and every one is UTF-8,
/// so none is a substitution; how the stream ends is settled when the producer's scan gets there.
fn defer_windowed_lazy_sources(
    files: &[PathBuf],
    opened: &mut Vec<PathBuf>,
    sources: Vec<WindowedLazySource>,
) -> Inputs {
    *opened = files.to_vec();
    let mut locations =
        InputLocations::new(files.iter().map(|p| Some(input_display_name(p))).collect());
    locations.eof_tail = Some(EofTail {
        newlines: 0,
        unknown: true,
    });
    let last_source = locations.last_src();
    for (src, (text, spans, rest, lead)) in sources.into_iter().enumerate() {
        let seam = Seam { lead, ..Seam::NONE };
        let more = LazyMore {
            scanned_to: spans.last().map_or(0, |&(_, end)| end),
            chunks: usize::from(!spans.is_empty()),
            seams: vec![seam.clone()],
            last_source,
            last_span: None,
            recorded_tail: None,
            rest: Some(rest),
            // #7987 step 7b: a fault in these sources is read by jq's reader model.
            model: true,
            sync_before: None,
        };
        defer_lazy_start(std::rc::Rc::new(text), spans, src, seam, Some(more));
    }
    mark_lazy_stream_end(true);
    (Vec::new(), locations, None, Vec::new())
}

/// What [`lone_lazy_start`] made of the front of a lone source.
enum LoneStart {
    /// A clean first chunk with more after it: the text up to the last whole character read, the
    /// chunk's documents in it, and the rest of the source.
    Lazy {
        text: String,
        spans: Vec<(usize, usize)>,
        rest: LazyRest,
        /// The BOM before `text`, which jq's first read held (#7569).
        lead: usize,
        /// The bytes `text` is jq's substitution of, for a stream whose front is not UTF-8 (#7738).
        lossy: Option<LossySource>,
    },
    /// Every byte of the source, read for the route that reads it whole.
    Read(Vec<u8>),
    /// Nothing kept: the file is read as it always was (and a failure reported there).
    Declined,
    /// The front of a source whose mark breaks off in it, for jq's reader model, which is stuck on
    /// `Malformed BOM` within the front's first read (#7987, step 7): the rest is never read.
    BrokenMark(Vec<u8>),
}

/// The front of a lone source, for a run [`lone_lazy_read`] admits (#6451). When the lazy route's
/// first chunk is all in it and clean, with more text after, that chunk is where the program
/// starts and the rest is read when the scan reaches it; anything else reads the source whole, as
/// before. The chunk is the one the route scans over the whole text: it ends at a document with a
/// byte after it in the front, and the scan reads nothing past that byte. The lines the producer
/// counts for it read on to the next newline, so a front with none after the chunk is turned down.
///
/// A first chunk the front ends inside (a first document longer than the front, #7447) is read on
/// for, twice as far each time, as the windows after the front read on for a long document: while
/// what was read may still end it (the text ends inside a container or string, after a document with
/// no newline or byte after it, or inside a number), and up to the end of the source, which is then
/// read whole as before. Turning such a start down read the whole of a file whose first line was over
/// 256 KiB, where jq, and this route for the same line anywhere later, holds a line.
///
/// The buffer is not sized for the whole of a file (#7502): room for the windows read onto the text,
/// as for standard input. Under an address-space limit smaller than the file, an infallible
/// reservation of its length aborted a run that reads a window at a time.
fn lone_lazy_start(files: &[PathBuf]) -> Result<LoneStart> {
    let front = lazy_prefix_bytes();
    // #7260: room for the windows read onto the text after the front, so the text is not grown by
    // doubling as they are (a 2.5 MiB buffer copied out of a 1.25 MiB one at the peak); room not
    // written to is not memory the run holds.
    let room = front + 2 * lazy_window_bytes();
    // A regular file's length, which a read whole of it is sized for; `None` for standard input and for
    // a pipe named on the command line (#7478), which are read as a stream.
    let dash = files.first().is_some_and(|path| is_stdin_dash(path));
    // Whether the source is a terminal (#7742), asked only of a source read as a stream.
    let mut terminal = false;
    // Its descriptor (#7812), which only a unix build assigns below (#7388).
    #[cfg(unix)]
    let mut terminal_fd: i32 = 0;
    #[cfg(not(unix))]
    let terminal_fd: i32 = 0;
    let (mut reader, len): (Box<dyn std::io::Read>, Option<usize>) = match files.first() {
        // #7478: `-` is standard input, read below as an unnamed one is (named `<stdin>`), unless a
        // route before has read it whole already.
        Some(_) if dash && DASH_STDIN.with(|cache| cache.borrow().is_some()) => {
            return Ok(LoneStart::Read(dash_stdin_bytes()?)); // patchcov: coverage tolerate-line reason="unreachable today: no route before this one reads a lone `-`; kept so a cached read is never read again"
        }
        Some(path) if !dash => {
            let Ok(file) = std::fs::File::open(path) else {
                return Ok(LoneStart::Declined);
            };
            // A file the front holds whole gains nothing, and a directory keeps its route, which
            // reports it. #7478: a FIFO, a socket or a device (`<(cmd)`, `/dev/stdin` on a pipe) gives
            // its bytes once, so it is read here as standard input is, from the open just made, and
            // never turned back once read: the route that reads it whole read it to its end before the
            // program started, which never ends over an endless producer. [`read_as_stream`] is the one
            // judgement of that the other routes make too (#7737).
            match file.metadata().map(|meta| {
                (
                    meta.is_file(),
                    read_as_stream(meta.file_type()),
                    usize::try_from(meta.len()),
                )
            }) {
                Ok((true, _, Ok(len))) if len > front => (Box::new(file), Some(len)),
                Ok((_, true, _)) => {
                    terminal = file.is_terminal();
                    #[cfg(unix)]
                    {
                        terminal_fd = std::os::fd::AsRawFd::as_raw_fd(&file);
                    }
                    (Box::new(file), None)
                }
                _ => return Ok(LoneStart::Declined),
            }
        }
        _ => {
            let pushed_back = STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take());
            // #7126: standard input that cannot be read is empty, and ends the run with exit 2.
            if crate::cli::stdin_access::unreadable() {
                note_stdin_read_failed();
                return Ok(LoneStart::Read(Vec::new()));
            }
            // A terminal a probe has read from hands its lines back, and is read on as a stream.
            terminal = pushed_back.is_none() && std::io::stdin().is_terminal();
            let stdin = std::io::Cursor::new(pushed_back.unwrap_or_default())
                .chain(super::stdin_offset::Stdin);
            (Box::new(stdin), None)
        }
    };
    // #7742: a terminal is typed into, so nothing of it is read until the program asks for its first
    // input, and then a line at a time, as jq's `fgets` reads it: `-n input` answers the first line as it
    // is typed, and a program that never gets to `input` never waits for the terminal. A front of 256 KiB
    // waited for that much typing or for a `^D` before the program ran.
    if terminal {
        return Ok(LoneStart::Lazy {
            text: String::new(),
            spans: Vec::new(),
            rest: LazyRest {
                windows: window::LineWindows::new(reader, None, lazy_window_bytes(), Vec::new())
                    .typed_into()
                    .ready_on(terminal_fd)
                    .of_kind(window::SourceKind::Stream),
            },
            lead: 0,
            lossy: None,
        });
    }
    let from_stdin = files.is_empty() || dash;
    // Standard input or a named stream: its length is not known, and what is read of it is not read
    // again, so a read past the front is never turned down.
    let streamed = len.is_none();
    // #7738: what a fault or a byte that is not UTF-8 does to the source: a stream named on the command
    // line is known one now, standard input is judged when a failure asks (a file redirected onto it
    // keeps the read whole it had).
    let kind = match (streamed, from_stdin) {
        (false, _) => window::SourceKind::File,
        (true, false) => window::SourceKind::Stream,
        (true, true) => window::SourceKind::Stdin,
    };
    let mut bytes = Vec::with_capacity(len.map_or(room, |len| len.min(room)));
    // A file longer than the front is known to be, so its first chunk is looked for in the first
    // [`LAZY_START_BYTES`] of it and the front is read only when that holds no whole chunk (#7264):
    // reading 256 KiB first was a tenth of `-n 'first(inputs)|.id'`'s time. Standard input may end
    // anywhere, and that it holds a front's worth is how it is told from a short source, so it reads
    // the front at once.
    let mut want = if streamed {
        front
    } else {
        front.min(LAZY_START_BYTES)
    };
    // #7812: jq's parser over a long value the front of a stream is read on for ([`open_value_faults_in`]).
    let mut front_check: Option<OpenValueCheck> = None;
    let more = loop {
        let read = reader
            .by_ref()
            .take((want - bytes.len()) as u64)
            .read_to_end(&mut bytes);
        if read.is_err() {
            // #7126: a standard input that fails (a directory) is the empty stream jq reads, plus
            // what came before the failure, and ends the run with exit 2.
            return if from_stdin {
                note_stdin_read_failed();
                Ok(LoneStart::Read(bytes))
            } else if streamed {
                // patchcov: coverage tolerate reason="untestable: a read that fails after the pipe opened"
                // A named stream cannot be read again: what it gave is the stream.
                Ok(LoneStart::Read(bytes))
                // patchcov: coverage end
            } else {
                // patchcov: coverage tolerate reason="untestable: a read that fails after the file opened"
                Ok(LoneStart::Declined)
                // patchcov: coverage end
            };
        }
        // The whole source (stdin's end, or a file that shrank).
        if bytes.len() < want {
            return Ok(LoneStart::Read(bytes));
        }
        // The scan reads the text after the BOM jq skips (#5291), as `get_inputs` strips it.
        let bom = crate::cli::front_matter::leading_bom_len(&bytes);
        // #7863: a mark that breaks off in the front is jq's fault for good, which the substituted
        // text the route reads would hide (`EF 31` is `U+FFFD` and `1` there).
        if crate::cli::front_matter::StreamBomMatch::default().breaks_in(&bytes) {
            // #7987 step 7: jq's reader model reads it, and is stuck on `Malformed BOM` in its first
            // read, which the front holds: nothing past the front is ever read (#5804 retired on a
            // long pipe's lazy route).
            return Ok(LoneStart::BrokenMark(bytes));
        }
        let utf8 = succinctly::text::utf8::is_utf8(&bytes[bom..]);
        // Up to the last whole character: the front may end inside one.
        let valid_end = if utf8 {
            bytes.len()
        } else {
            match std::str::from_utf8(&bytes[bom..]) {
                Ok(_) => bytes.len(),
                Err(e) if e.error_len().is_none() => bom + e.valid_up_to(),
                Err(_) => bom,
            }
        };
        // #7738: a front a stream cannot start on (a byte that is not UTF-8) is not read to the end of
        // the stream: the front up to its last line break is jq's substitution of it, and the route reads
        // the stream on a window at a time from there.
        if !utf8 && streamed {
            if let Some((text, lossy, pending)) = lossy_stream_front(&bytes, bom, kind) {
                return Ok(LoneStart::Lazy {
                    text,
                    spans: Vec::new(),
                    rest: LazyRest {
                        windows: window::LineWindows::new(
                            reader,
                            None,
                            lazy_window_bytes(),
                            pending,
                        )
                        .of_kind(window::SourceKind::Stream),
                    },
                    lead: bom,
                    lossy: Some(lossy),
                });
            }
        }
        // The line of a document is jq's count through the read that completes it, which runs to the
        // next newline ([`LineCounter::read_end_line`]): a newline after the chunk's last document
        // keeps every count the chunk needs, and the newline the counter keeps for the next, in the
        // front.
        let scanned = std::str::from_utf8(&bytes[bom..valid_end])
            .ok()
            .map(|text| {
                let chunk = lazy_json_scan_chunk(text, 0, lazy_chunk_budget(0));
                let newline_after = chunk
                    .spans
                    .last()
                    .is_some_and(|&(_, end)| text.as_bytes()[end..].contains(&b'\n'));
                (chunk, newline_after)
            });
        match scanned {
            Some((chunk, true)) if chunk.end == ChunkEnd::More => {
                break Some((chunk, bom, valid_end));
            }
            // #7447: past the front, read on only while more text may end the first chunk: a fault
            // no byte can change, a BOM or text that is not UTF-8 is read whole at once, as before.
            // #7812: in a stream, so is a fault inside a container or string that is still open, once jq's
            // parser meets it (the scan's open tail is a bracket and quote count).
            Some((chunk, _))
                if want >= front
                    && chunk.end == ChunkEnd::Fault
                    && (!chunk.open_tail
                        || (streamed
                            && open_value_faults_in(
                                &bytes[bom..valid_end],
                                chunk.spans.last().map_or(0, |&(_, end)| end),
                                &mut front_check,
                            )
                            && window::judge_kind(kind) == window::SourceKind::Stream)) =>
            {
                // #7738: a stream is not read to its end for its fault: the route starts on the front
                // with no document scanned, and its scan meets the fault and reports it from what has
                // been read ([`lazy_scan_on`]).
                if streamed && window::judge_kind(kind) == window::SourceKind::Stream {
                    let pending = bytes.split_off(valid_end);
                    bytes.drain(..bom);
                    let text = String::from_utf8(bytes).expect("the front was validated");
                    return Ok(LoneStart::Lazy {
                        text,
                        spans: Vec::new(),
                        rest: LazyRest {
                            windows: window::LineWindows::new(
                                reader,
                                None,
                                lazy_window_bytes(),
                                pending,
                            )
                            .of_kind(window::SourceKind::Stream),
                        },
                        lead: bom,
                        lossy: None,
                    });
                }
                break None;
            }
            None if want >= front => break None,
            _ => {}
        }
        want = if want < front {
            front
        } else {
            want.saturating_mul(2)
        };
    };
    #[cfg(test)]
    LONE_START_READ.with(|n| n.set(bytes.len()));
    if let Some((chunk, bom, valid_end)) = more {
        let read_len = bytes.len();
        let pending = bytes.split_off(valid_end);
        bytes.drain(..bom);
        match String::from_utf8(bytes) {
            Ok(text) => {
                return Ok(LoneStart::Lazy {
                    text,
                    lead: bom,
                    lossy: None,
                    spans: chunk.spans,
                    rest: LazyRest {
                        windows: {
                            let windows = window::LineWindows::new(
                                reader,
                                // No length: a file is read to the end it has when the reads get
                                // there, as jq reads it (#7446), and stdin ends at a short read.
                                None,
                                lazy_window_bytes(),
                                pending,
                            )
                            .of_kind(kind);
                            // A start on fewer bytes than the front reads the rest of the front
                            // first, so the windows after it fall where they did when it read all.
                            if read_len < front {
                                windows.with_first_window(front - read_len)
                            } else {
                                windows
                            }
                        },
                    },
                });
            }
            // patchcov: coverage tolerate reason="unreachable: the bytes were validated above"
            Err(e) => {
                bytes = e.into_bytes();
                bytes.extend(pending);
            } // patchcov: coverage end
        }
    }
    // A file is read whole into room for its length. One there is no room for is left to the route
    // that reads it whole as it always did, where the failure to allocate is reported (#7502).
    if let Some(len) = len {
        // patchcov: coverage tolerate reason="untestable: an allocation that fails"
        if bytes
            .try_reserve_exact(len.saturating_sub(bytes.len()))
            .is_err()
        {
            return Ok(LoneStart::Declined);
        }
        // patchcov: coverage end
    }
    match reader.read_to_end(&mut bytes) {
        Ok(_) => Ok(LoneStart::Read(bytes)),
        // patchcov: coverage tolerate reason="untestable: a read that fails after the file opened"
        // #7576: the rest of standard input, read whole, is jq's `cannot allocate memory` when it
        // does not fit, not a stream that ended where the room did.
        Err(error) if from_stdin && error.kind() == std::io::ErrorKind::OutOfMemory => {
            abort_cannot_allocate()
        }
        Err(_) if from_stdin => {
            note_stdin_read_failed();
            Ok(LoneStart::Read(bytes))
        }
        // A named stream cannot be read again (#7478).
        Err(_) if streamed => Ok(LoneStart::Read(bytes)),
        Err(_) => Ok(LoneStart::Declined),
        // patchcov: coverage end
    }
}

/// The start of a stream whose front holds a byte that is not UTF-8 (#7738): the front up to its last line
/// break, as jq's substitution of its bytes makes it ([`substitute_invalid_utf8_jq_document_mapped`]), the
/// bytes that substitution was made of, and the rest of the front, which the windows read on from. `None`
/// for a front whose only failure is a character cut at its end (a read on mends it), one with no line
/// break (a window cannot start inside a line), and a source that is no stream ([`window::judge_kind`]):
/// those keep the route they had, which reads a regular file whole.
///
/// [`substitute_invalid_utf8_jq_document_mapped`]: succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped
fn lossy_stream_front(
    bytes: &[u8],
    bom: usize,
    kind: window::SourceKind,
) -> Option<(String, LossySource, Vec<u8>)> {
    let front = &bytes[bom..];
    let invalid = std::str::from_utf8(front).is_err_and(|e| e.error_len().is_some());
    if !invalid {
        return None;
    }
    let cut = front.iter().rposition(|&b| b == b'\n')? + 1;
    if window::judge_kind(kind) != window::SourceKind::Stream {
        return None;
    }
    let raw = front[..cut].to_vec();
    let (text, edits) =
        succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(&raw);
    Some((text, LossySource::new(raw, edits), front[cut..].to_vec()))
}

/// How much of a lone source the lazy route reads at a time once it is past the front (#7023): the
/// text it holds is about this much past the documents it has handed out, and a chunk of the scan
/// ([`LAZY_CHUNK_MAX_BYTES`]) fits in it. It is the plain route's window (256 KiB since #7412, which
/// took the private memory of `reduce inputs` over 100 MB on the 7950X from 2.6 MiB to 1.3).
const LAZY_WINDOW_BYTES: usize = 1 << 18;

#[cfg(test)]
thread_local! {
    /// Test-only: [`LAZY_WINDOW_BYTES`] in its place, so a short stream is read in several windows.
    static LAZY_WINDOW_OVERRIDE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Test-only: the windows [`read_lazy_window`] read, and the bytes [`slide_lazy_window`] dropped.
    static LAZY_WINDOWS_READ: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    /// Test-only: the most text a lone source held when [`lazy_scan_on`] scanned it.
    static LAZY_TEXT_PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test-only: the most window text, over every file, [`lazy_raw_producer_windowed`] held as it read
    /// a window (#7323).
    static LAZY_RAW_HELD_AT_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn lazy_window_bytes() -> usize {
    #[cfg(test)]
    if let Some(bytes) = LAZY_WINDOW_OVERRIDE.with(std::cell::Cell::get) {
        return bytes;
    }
    // A debug build's smaller window (#7376) is this route's too; in a release build both are 256 KiB.
    LAZY_WINDOW_BYTES.min(window::window_bytes())
}

/// What [`read_lazy_window`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowRead {
    /// The text grew by whole lines and the source goes on.
    More,
    /// The text now holds the end of the source, which is all of it from the window on.
    Eof,
}

/// Reads the next window of a lone source the lazy route started on the front of (#6451, #7023) onto
/// the end of its text: at least `want` bytes, and up to a line break, or to the end of the source.
/// A window that is no more than whole lines is what lets the text before it go ([`slide_lazy_window`]):
/// the line breaks the count needs after a document are in the text, and a line is never split.
///
/// A source that turns out not to be UTF-8 becomes jq's substitution of its bytes from the window
/// on, with the end of the stream recorded from the bytes as read, exactly as [`get_inputs`] makes
/// such a stream up front: the text before is UTF-8 and ends between documents, so the substitution
/// leaves it, and the documents already read, as they were. The rest of a regular file is read then, as
/// the substitution is made over the bytes whole, and the file is not read in windows after it. A stream
/// (#7738) is substituted a window at a time instead ([`append_lossy_window`]): it may never end.
fn read_lazy_window(lazy: &mut LazyJsonInputs, more: &mut LazyMore, want: usize) -> WindowRead {
    let Some(mut rest) = more.rest.take() else {
        return WindowRead::Eof; // patchcov: coverage tolerate-line reason="unreachable: the callers read a window only while `rest` is set"
    };
    #[cfg(test)]
    LAZY_WINDOWS_READ.with(|n| n.set((n.get().0 + 1, n.get().1)));
    // #7264: the window after a short start is read onto the text's own buffer, which has room for the
    // front and two windows (#7502), instead of a buffer of its own that is then copied: the copy
    // touched 240 KiB of fresh pages twice (60 more page faults than a start on the whole front,
    // 0.18 ms on a 1 MB file). The text moves out of its `Rc` for it and goes back.
    let mut appended = false;
    // Where the window starts in the text (#7738).
    let before = lazy.text.len();
    // Unreachable by construction as `true`: nothing but `lazy` holds the text's `Rc`. The guard keeps
    // `Rc::make_mut` below from copying the whole text should something ever hold it.
    let shared = std::rc::Rc::strong_count(&lazy.text) != 1;
    #[cfg(test)]
    if rest.windows.first_window_pending() {
        LAZY_WINDOWS_ONTO_TEXT.with(|n| {
            let (onto, shared_text) = n.get();
            n.set((
                onto + usize::from(!shared),
                shared_text + usize::from(shared),
            ));
        });
    }
    // #7260: every window is read onto the text, not only the first after a short start: a window read
    // into a buffer of its own was a block held beside the text it was copied onto (1 MiB of the
    // route's peak), and a copy of every byte of the source.
    let next = if !shared {
        let text = std::mem::take(std::rc::Rc::make_mut(&mut lazy.text)).into_bytes();
        let kept = text.len();
        match rest
            .windows
            .next_window_after(Some(want), text, report_input_read_failure)
        {
            Ok(all) => {
                match String::from_utf8(all) {
                    Ok(all) => {
                        *std::rc::Rc::make_mut(&mut lazy.text) = all;
                        appended = true;
                        Some(Vec::new())
                    }
                    // Not UTF-8: what was read after the text is handled below as any window is.
                    Err(error) => {
                        let mut all = error.into_bytes();
                        let fresh = all.split_off(kept);
                        *std::rc::Rc::make_mut(&mut lazy.text) =
                            String::from_utf8(all).expect("the text was UTF-8");
                        Some(fresh)
                    }
                }
            }
            // Nothing was added: the text is as it was.
            Err(text) => {
                *std::rc::Rc::make_mut(&mut lazy.text) =
                    String::from_utf8(text).expect("the text was UTF-8");
                None
            }
        }
    } else {
        rest.windows
            .next_window(Some(want), report_input_read_failure)
    };
    let Some(fresh) = next else {
        // An empty file of several (#7024), or one that shrank to its front while the run read it.
        return WindowRead::Eof;
    };
    let Ok(new) = std::str::from_utf8(&fresh) else {
        // #7738: a stream is not read to its end for a byte that is not UTF-8: the window is jq's
        // substitution of its bytes, appended to the text with what it was made of, and the stream goes
        // on a window at a time.
        // #7987 step 7b: so is a regular file with the reader model on, whose faults it reads from
        // the bytes as read: the rest of the file is not read for it.
        if rest.windows.is_stream() || more.model {
            append_lossy_window(lazy, more, &fresh);
            return lazy_window_read_on(more, rest);
        }
        // Not UTF-8: the rest of the source, and all of it from here, is bytes as read.
        let mut original = std::mem::take(std::rc::Rc::make_mut(&mut lazy.text)).into_bytes();
        original.extend_from_slice(&fresh);
        original.extend(rest.windows.take_rest(report_input_read_failure));
        // The strict scan reads the stream from the first document not read: the text before is
        // blanked, as it may begin inside the last document a window dropped the front of.
        more.recorded_tail = Some(lazy.dropped.count_in(EofTail::of(
            &[blank_consumed(&original, lazy.dropped, more.scanned_to).as_slice()],
            false,
            &more.seams,
            false,
        )));
        let (text, edits) =
            succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(&original);
        debug_assert!(
            edits.first().is_none_or(
                |edit| edit.raw.start >= more.scanned_to && edit.text.start >= more.scanned_to
            ),
            "the substitution leaves the text already scanned as it was"
        );
        let len = original.len();
        lazy.seam = std::mem::take(&mut lazy.seam).after_substitution(len, &edits);
        more.seams = std::mem::take(&mut more.seams)
            .into_iter()
            .map(|seam| seam.after_substitution(len, &edits))
            .collect();
        lazy.lossy = Some(LossySource::new(original, edits));
        *std::rc::Rc::make_mut(&mut lazy.text) = text;
        return WindowRead::Eof;
    };
    if !appended {
        std::rc::Rc::make_mut(&mut lazy.text).push_str(new);
    }
    // #7738: a window of a stream after one that was substituted is text as read: its bytes are the
    // original's too.
    if let Some(lossy) = lazy.lossy.as_mut() {
        lossy
            .original
            .extend_from_slice(&lazy.text.as_bytes()[before..]);
    }
    lazy_window_read_on(more, rest)
}

/// What [`read_lazy_window`] answers once a window is on the text: the source goes on unless it is read.
fn lazy_window_read_on(more: &mut LazyMore, rest: LazyRest) -> WindowRead {
    if rest.windows.finished() {
        WindowRead::Eof
    } else {
        more.rest = Some(rest);
        WindowRead::More
    }
}

/// A window of a stream that is not UTF-8 (#7738): jq's substitution of its bytes is appended to the text,
/// and the bytes to what the text is a substitution of ([`LazyJsonInputs::lossy`], begun here with the text
/// before it, which is UTF-8 as read), with the edits moved to where the window falls. The window starts at
/// a line start and ends at a line break or at the end of the stream, so no character is cut across two
/// windows. The end of the stream is settled from those bytes when the scan gets there
/// ([`lossy_stream_end`]); until then nothing of the text is dropped ([`slide_lazy_window`]).
fn append_lossy_window(lazy: &mut LazyJsonInputs, more: &mut LazyMore, fresh: &[u8]) {
    let text_len = lazy.text.len();
    let lossy = lazy
        .lossy
        .get_or_insert_with(|| LossySource::new(lazy.text.as_bytes().to_vec(), Vec::new()));
    let raw_len = lossy.original.len();
    let (text, edits) =
        succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document_mapped(fresh);
    let moved: Vec<succinctly::jq::utf8_document::SubstitutionEdit> = edits
        .into_iter()
        .map(|edit| succinctly::jq::utf8_document::SubstitutionEdit {
            raw: edit.raw.start + raw_len..edit.raw.end + raw_len,
            text: edit.text.start + text_len..edit.text.end + text_len,
        })
        .collect();
    lossy.original.extend_from_slice(fresh);
    let len = lossy.original.len();
    lazy.seam = std::mem::take(&mut lazy.seam).after_substitution(len, &moved);
    more.seams = std::mem::take(&mut more.seams)
        .into_iter()
        .map(|seam| seam.after_substitution(len, &moved))
        .collect();
    lossy.edits.extend(moved);
    std::rc::Rc::make_mut(&mut lazy.text).push_str(&text);
}

/// How a stream the lazy route read in windows after a substitution ends (#7738), counted from the bytes
/// as read, as [`read_lazy_window`] counts a source it reads whole at its substitution; `None` for any other.
fn lossy_stream_end(lazy: &LazyJsonInputs, more: &LazyMore) -> Option<EofTail> {
    let lossy = lazy.lossy.as_ref()?;
    let upto = lossy.original_offset(more.scanned_to);
    Some(lazy.dropped.count_in(EofTail::of(
        &[blank_consumed(&lossy.original, lazy.dropped, upto).as_slice()],
        false,
        &more.seams,
        false,
    )))
}

/// `bytes`, the text a source read in windows holds (#7023, #7024), with what comes before `upto` (the
/// first document not yet read, or where the eager reader takes the stream from) blanked out when the
/// front of the text has been dropped: a window starts at
/// the line the last document read ended on, which may be inside it (`2]` of `[1,\n2]`), and the
/// strict scan that settles how the stream ends would read that as a fault. Offsets and line
/// breaks are unchanged.
fn blank_consumed(bytes: &[u8], dropped: DroppedText, upto: usize) -> Vec<u8> {
    let mut blanked = bytes.to_vec();
    if dropped.bytes > 0 {
        // The line breaks stay: the end of the stream counts them, and where its last line starts.
        let upto = upto.min(blanked.len());
        for byte in &mut blanked[..upto] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    blanked
}

/// Reads what is left of the source, for a fault: the eager reader that takes the stream from the end
/// of the last good document reads the stream to its end (#7023).
fn read_lazy_rest(lazy: &mut LazyJsonInputs, more: &mut LazyMore) {
    while read_lazy_window(lazy, more, lazy_window_bytes()) == WindowRead::More {}
}

/// Drops the text of a source read in windows (a lone one, #7023, or one of several files, #7024) that
/// the documents handed out are over: up to the start of the line the producer's counter stands in,
/// which keeps every count the next documents need. The counter is moved with the text; the line
/// breaks and bytes dropped are kept in `lazy.dropped`.
fn slide_lazy_window(
    lazy: &mut LazyJsonInputs,
    more: &mut LazyMore,
    lines: &mut Option<LinePlace>,
) {
    // Nothing read yet: one of several files read a window at a time starts on no text (#7024).
    let Some(place) = lines.as_ref() else {
        return;
    };
    // #7738: a stream read on after a substitution keeps its text, which the bytes it is a
    // substitution of are offsets into. #7987 step 7b: with the reader model on, those are dropped
    // with it ([`drop_lossy_front`]), so a stream or file with invalid UTF-8 holds a window too.
    if lazy.lossy.is_some() && !more.model {
        return;
    }
    // Cheap to keep a little: dropping moves what is left, so it waits for a block's worth.
    let mut drop = place.line_start().min(more.scanned_to);
    // #7987 step 7b: not past the last sync point among the documents handed out (the counter's line
    // start can be inside a document over several lines), so a fault before the next one finds a place
    // to enter the model at in the text.
    if let Some(sync) = more.sync_before.filter(|_| more.model) {
        drop = drop.min(sync);
    }
    if drop == 0 || drop < lazy_window_bytes() / 4 || drop >= more.scanned_to {
        return;
    }
    // The bytes as read the drop takes; `None` when it would cut a substituted run.
    let Some(read_drop) = lazy
        .lossy
        .as_mut()
        .map_or(Some(drop), |lossy| drop_lossy_front(lossy, drop))
    else {
        return;
    };
    #[cfg(test)]
    LAZY_WINDOWS_READ.with(|n| n.set((n.get().0, n.get().1 + drop)));
    // #7480: the bytes an earlier file's cut document moved onto the front go with the first drop (the
    // counter's line start is never before them); their line breaks are jq's input's, not the file's.
    // The counter starts its line at their end, which is no line start in jq's input (the cut document
    // goes on there), so the text waits for a line break of the file's own: a window starts at a line
    // start, which is what `DroppedText` counts it from.
    if lazy.seam.base > 0 && drop <= lazy.seam.base {
        return;
    }
    let moved = lazy.seam.base.min(drop);
    // Every line break before the counter's line start is before its position, and counted; a drop
    // short of that line start (the sync point above) leaves the ones after it in the text.
    let kept_newlines = if drop < place.line_start() {
        count_newlines(&lazy.text.as_bytes()[drop..place.pos])
    } else {
        0
    };
    lazy.dropped = DroppedText {
        bytes: lazy.dropped.bytes + drop,
        newlines: place.newlines_before() - kept_newlines,
        moved_newlines: lazy.dropped.moved_newlines
            + count_newlines(&lazy.text.as_bytes()[..moved]),
        own_read: lazy.dropped.own_read + read_drop - moved,
    };
    std::rc::Rc::make_mut(&mut lazy.text).drain(..drop);
    more.scanned_to -= drop;
    more.last_span = more
        .last_span
        .map(|(first, end)| (first, end.saturating_sub(drop)));
    more.sync_before = more.sync_before.and_then(|at| at.checked_sub(drop));
    lazy.seam = std::mem::take(&mut lazy.seam).after_front_dropped(drop);
    more.seams = std::mem::take(&mut more.seams)
        .into_iter()
        .map(|seam| seam.after_front_dropped(drop))
        .collect();
    *lines = lines.take().map(|place| {
        let mut place = place.after_dropping(drop);
        place.seam = std::mem::take(&mut place.seam).after_front_dropped(drop);
        place
    });
}

/// Drops the first `drop` bytes of the text `lossy` is a substitution of from it (#7987 step 7b): the
/// bytes they were made of, and the edits before them, with the rest moved back. Answers how many bytes
/// as read went, or `None` (and nothing is dropped) when `drop` is inside a substituted run.
fn drop_lossy_front(lossy: &mut LossySource, drop: usize) -> Option<usize> {
    let first = lossy.edits.partition_point(|edit| edit.text.end <= drop);
    if lossy
        .edits
        .get(first)
        .is_some_and(|edit| edit.text.start < drop)
    {
        return None;
    }
    let read_drop = lossy.original_offset(drop);
    lossy.original.drain(..read_drop);
    lossy.edits.drain(..first);
    for edit in &mut lossy.edits {
        edit.raw = edit.raw.start - read_drop..edit.raw.end - read_drop;
        edit.text = edit.text.start - drop..edit.text.end - drop;
    }
    Some(read_drop)
}

/// The first chunk of a lazy stream covers about this much text, and each chunk after it twice the
/// one before up to [`LAZY_CHUNK_MAX_BYTES`], so a program that stops early (`first(inputs)`)
/// scans little more than it reads (#5856).
///
/// It is small because the scan checks every document of the chunk (two parsers run against each
/// other, about 3,600 instructions per 85-byte record) before the first is read: a 64 KiB first chunk
/// was 2.9 M of the 3.9 M instructions of `-n 'first(inputs)|.id'` over a file, where the whole of
/// `-n 1` is 1.1 M (#7264).
const LAZY_CHUNK_FIRST_BYTES: usize = 1 << 12;

/// The most text a chunk of a lazy stream covers, past its first document: a window
/// ([`LAZY_WINDOW_BYTES`], #7412). It was 512 KiB, half the 1 MiB window; half the 256 KiB one slid the
/// text after every chunk, which copied 4.1 bytes for every byte of a 10 MB `reduce inputs` where
/// 512 KiB chunks had copied 2.7 (+1.0% instructions on the 7950X), and a window's chunk copies less
/// than either (-0.3%) for 0.1 MiB more text.
const LAZY_CHUNK_MAX_BYTES: usize = 1 << 18;

/// How many doublings take [`LAZY_CHUNK_FIRST_BYTES`] to [`LAZY_CHUNK_MAX_BYTES`].
const LAZY_CHUNK_DOUBLINGS: u32 =
    LAZY_CHUNK_MAX_BYTES.trailing_zeros() - LAZY_CHUNK_FIRST_BYTES.trailing_zeros();

const _: () = assert!(
    LAZY_CHUNK_FIRST_BYTES.is_power_of_two()
        && LAZY_CHUNK_MAX_BYTES.is_power_of_two()
        && LAZY_CHUNK_FIRST_BYTES <= LAZY_CHUNK_MAX_BYTES
        // The first chunk stays small: that is what #7264 is for.
        && LAZY_CHUNK_FIRST_BYTES <= 4096
);

#[cfg(test)]
thread_local! {
    /// Test-only: the size of every chunk, in place of the doubling from
    /// [`LAZY_CHUNK_FIRST_BYTES`], so short streams are scanned in several (#5856).
    static LAZY_CHUNK_BYTES: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Test-only: the chunks [`lazy_scan_on`] scanned, and how many of them ended at a fault.
    static LAZY_CHUNKS_SCANNED: std::cell::Cell<(usize, usize)> =
        const { std::cell::Cell::new((0, 0)) };
    /// Test-only: the bytes [`lazy_json_scan_chunk`] has scanned, to the end of each chunk's last
    /// document (#6455).
    static LAZY_BYTES_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The budget of the `index`th chunk of a stream (0 is the first).
fn lazy_chunk_budget(index: usize) -> usize {
    #[cfg(test)]
    if let Some(bytes) = LAZY_CHUNK_BYTES.with(std::cell::Cell::get) {
        return bytes;
    }
    // The first chunk doubled `LAZY_CHUNK_DOUBLINGS` times is the cap, so the shift cannot overflow.
    (LAZY_CHUNK_FIRST_BYTES << index.min(LAZY_CHUNK_DOUBLINGS as usize)).min(LAZY_CHUNK_MAX_BYTES)
}

/// The text a batch's index covers is at most this long, past its first document (#5854): a window
/// ([`LAZY_WINDOW_BYTES`]), as it was of the 1 MiB window before #7412.
const LAZY_BATCH_MAX_BYTES: usize = 1 << 18;

/// The first batch of a stream covers about this much text, and each batch after it twice the
/// one before up to [`LAZY_BATCH_MAX_BYTES`], so a program that stops after a few documents
/// (`first(inputs)`) indexes little more than they hold.
const LAZY_BATCH_FIRST_BYTES: usize = 1 << 14;

/// A run of consecutive documents of a [`LazyJsonInputs`] stream, `spans[first..end]`, read
/// through one index in place of an index per document (#5854): building and dropping an index
/// of its own is most of what converting a small document costs.
struct LazyBatch {
    first: usize,
    end: usize,
    /// `None` when the run is a single document, which an index of its own serves as well, when
    /// two of its documents touch with nothing between them, or when the index does not hold
    /// exactly the documents the spans name: the run is then converted a document at a time, and
    /// the producer does not try this run again.
    indexed: Option<LazyIndexed>,
}

struct LazyIndexed {
    index: JsonIndex,
    /// Where the batch's text starts in the stream's text (the index's offset 0), and ends.
    text_start: usize,
    text_end: usize,
    /// The BP position of each document's root, in document order.
    roots: Vec<usize>,
}

impl LazyBatch {
    /// The batch that starts at `spans[first]` and takes documents while their text stays within
    /// `max_bytes` of the first's start (the first always goes in).
    fn build(text: &[u8], spans: &[(usize, usize)], first: usize, max_bytes: usize) -> Self {
        let text_start = spans[first].0;
        let mut end = first + 1;
        while end < spans.len() && spans[end].1 - text_start <= max_bytes {
            end += 1;
        }
        // Only documents with something between them: the index of two touching tokens
        // (`1"b"`) is not the same on every architecture, and a stream like that is not one
        // the batching exists for.
        let separated = spans[first..end].windows(2).all(|w| w[0].1 < w[1].0);
        let indexed = (end - first >= 2 && separated)
            .then(|| {
                let text_end = spans[end - 1].1;
                let covered = &text[text_start..text_end];
                let index = JsonIndex::build(covered);
                let mut roots = Vec::with_capacity(end - first);
                let mut at = Some(index.root(covered));
                while let Some(cursor) = at {
                    roots.push(cursor.bp_position());
                    at = cursor.next_sibling();
                }
                // Serde and the splitter agreed on every span, so a clean stream has one root
                // per span.
                (roots.len() == end - first).then_some(LazyIndexed {
                    index,
                    text_start,
                    text_end,
                    roots,
                })
            })
            .flatten();
        Self {
            first,
            end,
            indexed,
        }
    }

    /// Primary-route batch builder: extends [`Self::build`] with exact per-span
    /// root-position verification and a single batch-wide BP depth check.
    ///
    /// Falls back to per-document indexing (`indexed: None`) if any span fails
    /// alignment or if the batch's balanced-parentheses excess exceeds half of
    /// [`jq::JQ_MAX_PARSING_DEPTH`], so any document deep enough to approach jq's
    /// parse-depth limit takes the per-document `jq_input_depth_fault` path and
    /// reports its exact stream position.
    fn build_primary(
        text: &[u8],
        spans: &[(usize, usize)],
        first: usize,
        max_bytes: usize,
    ) -> Self {
        let mut batch = Self::build(text, spans, first, max_bytes);
        if let Some(indexed) = &batch.indexed {
            let covered = &text[indexed.text_start..indexed.text_end];
            let aligned = indexed.roots.iter().enumerate().all(|(i, &bp_pos)| {
                let cursor = JsonCursor::from_bp_position(&indexed.index, covered, bp_pos);
                cursor.text_position() == Some(spans[first + i].0 - indexed.text_start)
            });
            let depth_ok = aligned
                && !indexed
                    .index
                    .bp()
                    .max_excess_exceeds(jq::JQ_MAX_PARSING_DEPTH / 2);
            if !depth_ok {
                batch.indexed = None;
            }
        }
        batch
    }

    /// Root cursor for `spans[at]` inside this batch's shared index, or `None`
    /// when this batch has no shared index.
    #[inline]
    fn root_cursor<'a>(&'a self, text: &'a [u8], at: usize) -> Option<JsonCursor<'a>> {
        let indexed = self.indexed.as_ref()?;
        Some(JsonCursor::from_bp_position(
            &indexed.index,
            &text[indexed.text_start..indexed.text_end],
            indexed.roots[at - self.first],
        ))
    }

    /// The document `spans[at]`, which this batch covers, converted as
    /// [`Delimiters::SerdeValidated`] converts a document indexed on its own; `None` when the
    /// batch has no index of its own.
    fn document(
        &self,
        text: &[u8],
        spans: &[(usize, usize)],
        at: usize,
    ) -> Option<core::result::Result<OwnedValue, EvalError>> {
        let indexed = self.indexed.as_ref()?;
        let cursor = JsonCursor::from_bp_position(
            &indexed.index,
            &text[indexed.text_start..indexed.text_end],
            indexed.roots[at - self.first],
        );
        debug_assert_eq!(
            cursor
                .text_range()
                .map(|(from, to)| (from + indexed.text_start, to + indexed.text_start)),
            Some(spans[at]),
            "the batch's root is the document the span names"
        );
        let (start, end) = spans[at];
        Some(serde_validated_value(&cursor, &text[start..end]))
    }
}

/// The producer the `input` queue pulls a [`LazyJsonInputs`] stream's documents from (#5661):
/// each read converts the next document and counts its line, one forward pass over the text in
/// all, and the read after the last answers the end of the stream at `exhausted`.
/// The producer the `input` queue pulls a [`LazyJsonInputs`] stream's documents from, for a stream
/// that may have turned malformed after its lazy start (#5853): once
/// every lazy document has been read, `tail` (the documents and parse errors the eager route read
/// after them, in order) is handed out, and then the end of the stream.
///
/// `sources` are the files of the stream in order (#5857), each with its own line count and source
/// tag. A source's text is dropped with its last document.
fn lazy_json_producer_then(
    sources: std::collections::VecDeque<LazyJsonInputs>,
    mut tail: Box<dyn Iterator<Item = jq::ProducedInput>>,
    mut exhausted: Option<(u32, u64)>,
) -> jq::InputProducer {
    // A source with no documents (a file of white space) has nothing to hand out, and is kept for
    // the eager reader an earlier file's fault hands the stream to (#6455).
    let mut sources = sources;
    let mut cursor = LazyCursor::default();
    // #7987 step 7b: what jq's reader model carries from one fault it read to the next, and what it
    // read there that is not handed out yet.
    let mut carry = model_lazy::Carry::default();
    Box::new(move || {
        loop {
            let Some((lazy, later)) = sources.make_contiguous().split_first_mut() else {
                return tail.next().unwrap_or(jq::ProducedInput::End(exhausted));
            };
            // Every document scanned so far is read: scan the next chunk (#5856).
            if cursor.next < lazy.spans.len() {
                break;
            }
            // The model's answers come after the documents the scan found before its entry.
            if let Some(item) = carry.pending.pop_front() {
                return item;
            }
            let handed_off = lazy_scan_on(
                lazy,
                later,
                &mut tail,
                &mut exhausted,
                &mut cursor.lines,
                &mut carry,
            );
            // The documents read are forgotten, so the spans held are a chunk's, not the stream's.
            cursor.next = 0;
            cursor.batch = None;
            let finished = lazy.spans.is_empty() && lazy.more.is_none() && carry.pending.is_empty();
            if handed_off {
                // The eager reader holds every file after this one now.
                sources.truncate(1);
            }
            if finished {
                pop_finished_source_carrying(&mut sources, &mut carry);
                cursor = LazyCursor::default();
            }
        }
        let Some(lazy) = sources.front() else {
            return tail.next().unwrap_or(jq::ProducedInput::End(exhausted));
        };
        let bytes = lazy.text.as_bytes();
        let (start, end) = lazy.spans[cursor.next];
        // #6110: a document of plain RFC 8259 text is read in one pass, without the batch's index;
        // the batch is built when a document is not, and serves the documents it covers, so a
        // declined document is not parsed twice and a run of them reads as it did.
        let batched = cursor.batch.as_ref().is_some_and(|b| cursor.next < b.end);
        let capacity = cursor.siblings.capacity();
        let plain = if batched {
            None
        } else {
            lazy.text
                .get(start..end)
                .and_then(|text| jq::parse_plain_sized(text, capacity))
        };
        if let Some(value) = &plain {
            let members = match value {
                OwnedValue::Object(map) => Some(map.len()),
                _ => None,
            };
            cursor.siblings.push(members, capacity);
        }
        if plain.is_none() && !batched {
            cursor.batch = Some(LazyBatch::build(
                bytes,
                &lazy.spans,
                cursor.next,
                cursor.batch_bytes,
            ));
            cursor.batch_bytes = (cursor.batch_bytes * 2).min(LAZY_BATCH_MAX_BYTES);
        }
        let at = cursor.next;
        cursor.next += 1;
        let place = cursor
            .lines
            .take()
            .unwrap_or_else(|| LineCounter::at_seam(bytes, lazy.seam.clone()).place());
        // #7934: over the bytes jq read where the text is a substitution of them.
        let mut counter = LineCounter::resume(bytes, &place).reading(lazy.lossy.as_ref());
        let line = counter.read_end_line(end);
        cursor.lines = Some(counter.place());
        debug_assert!(
            json_depth_at_most(&bytes[start..end], LAZY_JSON_MAX_DEPTH),
            "a lazily converted document is within the depth the route admits"
        );
        // Serde accepted the span as a whole value and its depth is bounded
        // (`lazy_json_scan_chunk`), so it is the conversion the eager route made, minus
        // a position only a depth error would have read.
        let converted = match plain {
            Some(value) => Ok(value),
            None => cursor
                .batch
                .as_ref()
                .and_then(|batch| batch.document(bytes, &lazy.spans, at))
                .unwrap_or_else(|| stream_document_validated(&bytes[start..end], None, &[], 0)),
        };
        // In 64 bits, as `InputLocations::push` keeps the eager route's lines (#7472).
        let produced = jq::ProducedInput::converted(converted, lazy.source, line as u64);
        if cursor.next == lazy.spans.len() && lazy.more.is_none() && carry.pending.is_empty() {
            // The source's text goes with its last document, not with the read past it; the next
            // source starts its own count.
            pop_finished_source_carrying(&mut sources, &mut carry);
            cursor = LazyCursor::default();
        }
        produced
    })
}

/// Drops the source the producer has read every document of, and counts where the next one starts
/// in jq's input from it (#5497, #6455): over the text it holds, from where that starts, past what a
/// window dropped (#7024).
fn pop_finished_source(sources: &mut std::collections::VecDeque<LazyJsonInputs>) {
    let Some(done) = sources.pop_front() else {
        return; // patchcov: coverage tolerate-line reason="unreachable: called with the source just read at the front"
    };
    if let Some(next) = sources.front_mut() {
        next.file_start = advance_position(
            done.dropped.window_start(done.file_start),
            done.text.as_bytes(),
        );
    }
}

/// [`pop_finished_source`] where jq's reader model reads the faults (#7987 step 7b): where the model
/// handed back in the source done goes with it, and jq's parser's column at the source's end is
/// carried on to the next file ([`model_lazy::Carry::columns`]) while the parser counts no line break:
/// a fault that dropped the rest of a read left it off the stream's.
fn pop_finished_source_carrying(
    sources: &mut std::collections::VecDeque<LazyJsonInputs>,
    carry: &mut model_lazy::Carry,
) {
    // jq's parser's column at the end of the source done, when the model handed back on its last line.
    let end_column = carry.at.take().and_then(|(at, state)| {
        let done = sources.front()?;
        let counted = lazy_text_view(done, true).columns_from(at)?;
        Some(state.parser.column + counted)
    });
    pop_finished_source(sources);
    let Some(next) = sources.front() else {
        carry.columns = None;
        return;
    };
    let (line, column) = next.file_start;
    carry.columns = match end_column {
        Some(parsed) => Some(((line, column), parsed)),
        // A file the model did not read on the same line: its bytes are counted in both columns.
        None => carry
            .columns
            .filter(|&((on, from), _)| on == line && from <= column)
            .map(|((_, from), parsed)| ((line, column), parsed + (column - from))),
    };
}

/// Scans the next chunk of a lazy stream (#5856): its documents replace `lazy.spans`. At the end of
/// the text the end of the stream is settled (`exhausted`); at a fault the eager reader reads the
/// rest from the end of the last document read, and the documents and parse errors it finds are
/// queued in `tail`, exactly as [`get_inputs`] queues them for a fault it finds up front.
///
/// `later` are the files after this one (#6455). With any, the end of this text is not the
/// stream's: the next file reads on from it, and a fault, or a number or literal this file ends in
/// (the next file's first byte may go on with it, #4305), hands this file's rest and every later
/// file to the eager reader ([`hand_off_later_sources`]). Answers whether it did.
///
/// `lines` is the producer's line counter, where it stands in `lazy.text`. A lone source read in
/// windows (#7023) has the text the documents read are over dropped before the next window is read,
/// and the counter is moved with it.
fn lazy_scan_on(
    lazy: &mut LazyJsonInputs,
    later: &mut [LazyJsonInputs],
    tail: &mut Box<dyn Iterator<Item = jq::ProducedInput>>,
    exhausted: &mut Option<(u32, u64)>,
    lines: &mut Option<LinePlace>,
    carry: &mut model_lazy::Carry,
) -> bool {
    let Some(mut more) = lazy.more.take() else {
        lazy.spans.clear();
        return false;
    };
    if let Some(&(start, end)) = lazy.spans.last() {
        more.last_span = Some((lazy.text.as_bytes()[start], end));
        // #7987 step 7b: the last sync point among them, for a fault met before the next newline.
        if more.model {
            let from = lazy.spans[0].0;
            if let Some(newline) =
                model_window::newline_between_values(lazy.text.as_bytes(), from, end, &lazy.spans)
            {
                more.sync_before = Some(newline + 1);
            }
        }
    }
    lazy.spans.clear();
    // #6451, #7023: the text after the front of a lone source is read a window at a time, when the
    // scan gets to it, and the text before the documents read goes.
    if more.rest.is_some() {
        slide_lazy_window(lazy, &mut more, lines);
    }
    let mut chunk;
    let mut read_on = false;
    // #7024: one of several files read in windows starts its scan on its first window, where the first
    // chunk's test for a text of white space alone (which is no lazy stream) is not this source's: white
    // space is read past, and a file of nothing else holds no document, as a blank file of several holds
    // none on the route that reads them whole.
    let starts_on_a_window = more.rest.is_some() && more.scanned_to == 0;
    // #7812: jq's parser over the value a stream is read on for, once it is long ([`open_value_faults`]).
    let mut open_check: Option<OpenValueCheck> = None;
    loop {
        if more.rest.is_some() {
            let ahead = lazy.text.len() - more.scanned_to;
            // The front of a source ends where its read did, mid-line: a scan reads the line
            // breaks after a document to count its line, so the text ends at one.
            if read_on || ahead < lazy_window_bytes() || !lazy.text.ends_with('\n') {
                // Twice what is held past the documents when a document did not fit (it is read
                // to the end of the source once the scan has had to ask for several windows).
                let want = if read_on {
                    ahead.max(lazy_window_bytes())
                } else {
                    lazy_window_bytes()
                };
                read_lazy_window(lazy, &mut more, want);
            }
        }
        #[cfg(test)]
        LAZY_TEXT_PEAK.with(|n| n.set(n.get().max(lazy.text.len())));
        chunk = if starts_on_a_window
            && lazy
                .text
                .bytes()
                .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            LazyChunk {
                spans: Vec::new(),
                end: ChunkEnd::Done,
                open_tail: false,
            }
        } else {
            lazy_json_scan_chunk(&lazy.text, more.scanned_to, lazy_chunk_budget(more.chunks))
        };
        if more.rest.is_none() {
            break;
        }
        // The text goes on: the end of what was read is no end of the stream, and a container or
        // string open at it may be finished by the next window.
        match chunk.end {
            ChunkEnd::Done if chunk.spans.is_empty() => read_on = true,
            ChunkEnd::Done => {
                chunk.end = ChunkEnd::More;
                break;
            }
            // #7812: a stream is read on for an open value only while jq's parser holds it open: a
            // fault inside it ends the read there, as jq reports it.
            ChunkEnd::Fault
                if chunk.open_tail
                    && later.is_empty()
                    && open_value_faults(lazy, &mut more, &chunk, &mut open_check) =>
            {
                chunk.open_tail = false;
                break;
            }
            ChunkEnd::Fault if chunk.open_tail => read_on = true,
            ChunkEnd::More | ChunkEnd::Fault => break,
        }
    }
    // A fault hands the stream to the eager reader, which reads it to its end. #7738: a lone stream
    // is not read to its end for it (it may never end): the eager reader reads what has been read, up
    // to the fault, and the rest only when the program asks past it ([`fault_tail`]).
    let stream_fault = chunk.end == ChunkEnd::Fault
        && later.is_empty()
        && more
            .rest
            .as_mut()
            .is_some_and(|rest| rest.windows.is_stream());
    // #7987 step 7b: jq's reader model reads the fault, from the last sync point before it to the next
    // one after, and the scan goes on from there: the rest of the source is not read for it.
    let by_model = more.model && chunk.end == ChunkEnd::Fault;
    if chunk.end == ChunkEnd::Fault && more.rest.is_some() && !stream_fault && !by_model {
        read_lazy_rest(lazy, &mut more);
    }
    more.chunks += 1;
    #[cfg(test)]
    LAZY_CHUNKS_SCANNED.with(|n| {
        let (chunks, faults) = n.get();
        n.set((
            chunks + 1,
            faults + usize::from(chunk.end == ChunkEnd::Fault),
        ));
    });
    // At a fault the chunk's documents before it are still read lazily, and the eager reader takes
    // the stream from the end of the last of them (a number or literal directly before the fault
    // is left to it, `lazy_json_scan_chunk`).
    lazy.spans.extend(chunk.spans);
    let bare_end = !later.is_empty()
        && chunk.end == ChunkEnd::Done
        && lazy.spans.last().is_some_and(|&(start, end)| {
            end == lazy.text.len() && !matches!(lazy.text.as_bytes()[start], b'{' | b'[' | b'"')
        });
    let bare = if bare_end { lazy.spans.pop() } else { None };
    let end_of_last = lazy.spans.last().map_or(more.scanned_to, |&(_, end)| end);
    if !later.is_empty() && (chunk.end == ChunkEnd::Fault || bare_end) {
        // #7480: a document this file ends inside, or a number or literal it ends in, goes on in the
        // next file, which reads on from it lazily: the stitch the eager reader would make, made here
        // for this file's end alone. Only a fault no later byte can mend hands the stream over.
        let cut = match bare {
            Some((start, _)) => Some((start, Vec::new())),
            None if chunk.open_tail => cut_document_start(&lazy.text, end_of_last),
            None => None,
        };
        if let Some((start, before)) = cut.filter(|_| !lazy.stitched && lazy.lossy.is_none()) {
            lazy.spans.extend(before);
            carry_cut_document(lazy, start, &mut later[0], lines, more.last_source);
            return false;
        }
        if by_model {
            match lazy_fault_by_model(lazy, &mut more, end_of_last, carry, exhausted) {
                Some(true) => {
                    lazy.more = Some(more);
                    return false;
                }
                // patchcov: coverage tolerate-line reason="unreachable: the end of input is in the last file, which has no file after it"
                Some(false) => return false,
                // The region runs on into the next file: the eager reader reads the stream.
                None => read_lazy_rest(lazy, &mut more),
            }
        }
        let (handed, end) = hand_off_later_sources(lazy, end_of_last, later, more.last_source);
        *tail = handed;
        *exhausted = end;
        return true;
    }
    if by_model {
        match lazy_fault_by_model(lazy, &mut more, end_of_last, carry, exhausted) {
            Some(true) => {
                lazy.more = Some(more);
                return false;
            }
            Some(false) => return false,
            None if !stream_fault => {
                #[cfg(test)]
                LAST_SOURCE_DECLINES.with(|n| n.set(n.get() + 1));
                read_lazy_rest(lazy, &mut more);
            }
            None => {}
        }
    }
    let settled = |tail: EofTail| (!tail.unknown).then_some((more.last_source, tail.newlines));
    match chunk.end {
        ChunkEnd::More => {
            more.scanned_to = end_of_last;
            lazy.more = Some(more);
        }
        // The next file reads on from the end of this one.
        ChunkEnd::Done if !later.is_empty() => {}
        ChunkEnd::Done => {
            let bytes = lazy.text.as_bytes();
            let last = lazy
                .spans
                .last()
                .map(|&(start, end)| (bytes[start], end))
                .or(more.last_span);
            let recorded = more.recorded_tail.or_else(|| lossy_stream_end(lazy, &more));
            *exhausted = settled(recorded.unwrap_or_else(|| {
                // A lone file has no seam; the last of several starts its lines after the bytes
                // the stitch moved onto it (#6450).
                lazy.dropped
                    .count_in(EofTail::of_clean_text(bytes, last, lazy.seam.base))
            }));
        }
        ChunkEnd::Fault if stream_fault => {
            let (items, _) = fault_tail(lazy, &more, end_of_last);
            // The items up to the first parse error are the ones jq's reader hands out from the text
            // read: the fault is one no later byte changes (`lazy_json_scan_chunk`). A tail with no
            // error is not one this stops early for.
            let mut items: Vec<jq::ProducedInput> = items.collect();
            match items
                .iter()
                .position(|item| matches!(item, jq::ProducedInput::Error(..)))
            {
                Some(first) => {
                    items.truncate(first + 1);
                    let after = items.len();
                    let mut rest_of = LazyAfterFault::new(lazy, more, end_of_last, after);
                    *tail = Box::new(
                        items
                            .into_iter()
                            .chain(std::iter::from_fn(move || rest_of.next_item())),
                    );
                }
                // patchcov: coverage tolerate reason="defensive: the scan's fault is a parse error the eager reader meets in the same text"
                None => {
                    read_lazy_rest(lazy, &mut more);
                    let (items, end) = fault_tail(lazy, &more, end_of_last);
                    *tail = items;
                    *exhausted = end;
                } // patchcov: coverage end
            }
        }
        ChunkEnd::Fault => {
            let (items, end) = fault_tail(lazy, &more, end_of_last);
            *tail = items;
            *exhausted = end;
        }
    }
    false
}

/// A source read a window at a time, as jq's reader model reads a region of it (#7987 step 7b).
struct LazyRegionHeld<'a> {
    lazy: &'a mut LazyJsonInputs,
    more: &'a mut LazyMore,
}

/// The text of a lazy source as jq's reader model reads it (#7987 step 7b); `read_whole` when no
/// window of the source is left to read.
fn lazy_text_view(lazy: &LazyJsonInputs, read_whole: bool) -> model_lazy::TextView<'_> {
    // The file offset as read of the text's first byte of the file's own: the mark jq's first read
    // held, and the file's own bytes the windows dropped.
    let front = lazy.seam.lead + lazy.dropped.own_read;
    model_lazy::TextView {
        text: lazy.text.as_bytes(),
        lossy: lazy.lossy.as_ref(),
        base: lazy.seam.base.min(lazy.text.len()),
        front,
        // The mark is before the text only while nothing of the file was dropped.
        lead: if front == lazy.seam.lead {
            lazy.seam.lead
        } else {
            0
        },
        // Bytes moved off the end onto the next file are this file's, which the text no longer
        // holds.
        to_end: read_whole && lazy.seam.moved_len == 0,
    }
}

impl model_lazy::LazyHeld for LazyRegionHeld<'_> {
    fn view(&self) -> model_lazy::TextView<'_> {
        lazy_text_view(self.lazy, self.more.rest.is_none())
    }

    fn read_on(&mut self) -> bool {
        if self.more.rest.is_none() {
            return false;
        }
        read_lazy_window(self.lazy, self.more, lazy_window_bytes());
        true
    }
}

/// jq's reader model reads the fault a lazy source's scan stopped at (#7987 step 7b,
/// [`model_lazy`]): entered at the last sync point before the value the scan stopped in (which starts
/// at the first byte from `end_of_last` that is not white space), it reads to the first sync point
/// past that byte, and its answers are queued in `carry` after the documents the scan found before
/// the entry, which `lazy.spans` keeps. `Some(true)` when it handed back (the scan goes on from
/// `more.scanned_to`), `Some(false)` when it read to the end of the input (`exhausted` is settled),
/// and `None` when it was not entered or needed a read of another file: nothing was handed out, and
/// the caller reads the fault as before.
#[cold]
#[inline(never)]
fn lazy_fault_by_model(
    lazy: &mut LazyJsonInputs,
    more: &mut LazyMore,
    end_of_last: usize,
    carry: &mut model_lazy::Carry,
    exhausted: &mut Option<(u32, u64)>,
) -> Option<bool> {
    let text = lazy.text.as_bytes();
    let base = lazy.seam.base.min(text.len());
    let end_of_last = end_of_last.min(text.len());
    let fault_from = text[end_of_last..]
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .map_or(text.len(), |at| end_of_last + at);
    // A fault in the bytes an earlier file's cut document moved onto this one: its sync point is in
    // that file, whose text is gone.
    if fault_from < base {
        return None;
    }
    let file = lazy.source as usize;
    let dropped = lazy.dropped;
    let seed = line_seed();
    // The file's own line breaks before the text, and the 1-based stream line the text starts on.
    let (own_before, line0) = if dropped.bytes == 0 {
        (0, lazy.file_start.0)
    } else {
        (
            dropped.newlines.saturating_sub(seed),
            dropped.window_start(lazy.file_start).0.saturating_sub(seed),
        )
    };
    let held = LazyRegionHeld {
        lazy: &mut *lazy,
        more: &mut *more,
    };
    let view = model_lazy::LazyHeld::view(&held);
    let text = view.text;
    // The documents handed out end by `handed`: the entry is after them, or they are dropped.
    let handed = held.more.last_span.map_or(0, |(_, end)| end);
    let carried = carry
        .at
        .filter(|&(at, _)| at >= view.front)
        .map(|(at, state)| (view.text_offset(at), state))
        .filter(|&(at, _)| at <= fault_from);
    let low = base.max(handed).max(carried.map_or(0, |(at, _)| at));
    let newline = model_window::newline_between_values(text, low, fault_from, &held.lazy.spans);
    // The last sync point before the fault: a line start after the documents handed out, where the
    // model last handed back, a line start among the documents handed out, or the file's front.
    let line_start = newline.map(|newline| newline + 1).or_else(|| {
        held.more
            .sync_before
            .filter(|&at| at >= base && at <= fault_from && carried.is_none_or(|(c, _)| at > c))
    });
    let at_line = |entry: usize| {
        model_lazy::at_line_start(
            file,
            view.file_offset(entry),
            own_before + count_newlines(&text[base..entry]),
            line0 + count_newlines(&text[..entry]) - 1,
            carry.lag,
        )
    };
    let (entry, state, front) = match (line_start, carried) {
        (Some(entry), Some((at, state))) if entry <= at => (at, state, false),
        (Some(entry), _) => (entry, at_line(entry), false),
        (None, Some((at, state))) => (at, state, false),
        (None, None) if dropped.bytes == 0 && base == 0 => {
            let (line, column) = held.lazy.file_start;
            let front = (line, column) == StreamOrigin::ALONE.file;
            let parsed = carry
                .columns
                .filter(|&(at, _)| at == (line, column))
                .map_or(column, |(_, parsed)| parsed);
            let state = model_lazy::at_file_start(file, line, parsed, front, carry.lag);
            (0, state, front)
        }
        // No sync point the text holds: the eager reader reads the fault.
        (None, None) => return None,
    };
    let region = model_lazy::Entry {
        state,
        file,
        files: held.more.last_source as usize + 1,
        front,
        drop_through: view.file_offset(entry.max(handed.min(fault_from))),
        past: view.file_offset(fault_from),
    };
    #[cfg(test)]
    LAZY_MODEL_REGIONS.with(|n| n.set(n.get() + 1));
    let mut held = held;
    let pending = carry.pending.len();
    let end = model_lazy::read_region(&mut held, &region, carry)?;
    // The scan's documents from the entry on are the model's.
    let kept = held.lazy.spans.partition_point(|&(_, end)| end <= entry);
    held.lazy.spans.truncate(kept);
    debug_assert!(
        pending == 0,
        "a region's answers are handed out before the next scan"
    );
    let view = model_lazy::LazyHeld::view(&held);
    let last_span = carry
        .last_value
        .take()
        .map(|(first, end)| (first, view.text_offset(end.max(view.front))));
    // Where the scan reads on, the reader there, and the stream's 1-based line there, which the
    // parser's count lags by the line breaks the faults dropped.
    let handed_back = match end {
        model_lazy::RegionEnd::HandBack(at, state) => {
            let resume = view.text_offset(at);
            let line = line0 + count_newlines(&view.text[..resume.min(view.text.len())]);
            Some((at, state, resume, line))
        }
        model_lazy::RegionEnd::End(at) => {
            *exhausted = model_lazy::exhausted_at(at, held.more.last_source);
            None
        }
    };
    if last_span.is_some() {
        held.more.last_span = last_span;
    }
    let Some((at, state, resume, line)) = handed_back else {
        // The model read to the end of the input.
        return Some(false);
    };
    carry.lag = line.saturating_sub(state.parser.line);
    carry.at = Some((at, state));
    held.more.scanned_to = resume;
    Some(true)
}

#[cfg(test)]
thread_local! {
    /// Test-only: how many regions of a lazy source jq's reader model was entered for (#7987 step 7b).
    static LAZY_MODEL_REGIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// jq's parser reading the value a lone stream is read on for (#7812): where the value starts in the text,
/// the reader, and how far it has read.
struct OpenValueCheck {
    start: usize,
    reader: jq::JqOpenTail,
    read_to: usize,
}

/// Whether the value a lone stream's scan ends inside holds a fault jq's parser meets in what has been
/// read (#7812). The scan's judgement of an open tail is a bracket and quote count, so a fault inside a
/// container that is still open (`[tru,`, `{x`, `[1 2`, random bytes after a `{`) left it reading on for
/// the close, which a stream may never bring: the run grew until killed, where jq reports the fault as its
/// reader gets to it. jq's parser model ([`jq::JqOpenTail`], #7750) reads the value instead, a piece at a
/// time as the stream is read on, and its first fault ends the read. It reads only a value open past
/// [`OPEN_VALUE_CHECK_WINDOWS`] windows, as the plain route checks one past its look-ahead: a value shorter
/// than that is read on to its close or its end as before, at no cost, and memory stays within that much
/// past it. A regular file keeps its route: its length bounds the read.
fn open_value_faults(
    lazy: &LazyJsonInputs,
    more: &mut LazyMore,
    chunk: &LazyChunk,
    check: &mut Option<OpenValueCheck>,
) -> bool {
    let from = chunk.spans.last().map_or(more.scanned_to, |&(_, end)| end);
    // Asked of the source only once the value is long: a stream (standard input is judged by `fstat`).
    open_value_faults_in(lazy.text.as_bytes(), from, check)
        && more
            .rest
            .as_mut()
            .is_some_and(|rest| rest.windows.is_stream())
}

/// [`open_value_faults`] over `text`, whose value open at its end starts at the first byte from `from`
/// that is not white space: `false` while it is open for less than [`OPEN_VALUE_CHECK_WINDOWS`] windows.
fn open_value_faults_in(text: &[u8], from: usize, check: &mut Option<OpenValueCheck>) -> bool {
    let mut start = from;
    while text
        .get(start)
        .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    {
        start += 1;
    }
    if text.len().saturating_sub(start) < OPEN_VALUE_CHECK_WINDOWS * lazy_window_bytes() {
        return false;
    }
    let check = match check {
        Some(check) if check.start == start => check,
        _ => check.insert(OpenValueCheck {
            start,
            reader: jq::JqOpenTail::new(),
            read_to: start,
        }),
    };
    let read = check.reader.read(&text[start..], check.read_to - start);
    check.read_to = text.len();
    read == jq::TailRead::Fault
}

/// How many windows a value a stream is read on for may be open past before jq's parser reads it (#7812):
/// the plain route's look-ahead ([`window::LOOKAHEAD_WINDOWS`]).
const OPEN_VALUE_CHECK_WINDOWS: usize = window::LOOKAHEAD_WINDOWS;

/// The rest of a lone stream past the parse error the lazy route reported from what it had read (#7738):
/// jq's reader goes on after a parse error that `input` raises, so a program that asks past it gets what
/// the eager reader reads after it. The stream is read to its end then, and not before: a program that
/// stops at the error (`-n input`, `first(inputs)`) never waits for a stream that does not end. The items
/// already handed out are the first `skip` the eager reader reads over the whole of it.
struct LazyAfterFault {
    lazy: LazyJsonInputs,
    more: Option<LazyMore>,
    end_of_last: usize,
    skip: usize,
    items: Option<Box<dyn Iterator<Item = jq::ProducedInput>>>,
    /// The end of the stream, handed out after the last item.
    end: Option<jq::ProducedInput>,
}

impl LazyAfterFault {
    fn new(lazy: &LazyJsonInputs, more: LazyMore, end_of_last: usize, skip: usize) -> Self {
        let lazy = LazyJsonInputs {
            // A text of its own, not the producer's (which hands out the documents before the fault
            // from it): the windows read after it are read onto it ([`read_lazy_window`]).
            text: std::rc::Rc::new(lazy.text.as_str().to_owned()),
            spans: Vec::new(),
            source: lazy.source,
            seam: lazy.seam.clone(),
            more: None,
            file_start: lazy.file_start,
            ends_stream: lazy.ends_stream,
            stitched: lazy.stitched,
            dropped: lazy.dropped,
            // Its own as well: the producer counts the lines of the documents before the fault in it.
            lossy: lazy.lossy.clone(),
        };
        Self {
            lazy,
            more: Some(more),
            end_of_last,
            skip,
            items: None,
            end: None,
        }
    }

    /// The next item past the ones handed out, and then the end of the stream, once.
    fn next_item(&mut self) -> Option<jq::ProducedInput> {
        if self.items.is_none() {
            let mut more = self.more.take()?;
            read_lazy_rest(&mut self.lazy, &mut more);
            let (items, end) = fault_tail(&self.lazy, &more, self.end_of_last);
            self.items = Some(Box::new(items.skip(self.skip)));
            self.end = Some(jq::ProducedInput::End(end));
        }
        match self.items.as_mut().and_then(Iterator::next) {
            Some(item) => Some(item),
            None => self.end.take(),
        }
    }
}

/// What the eager reader reads of a lazy source from the end of its last document read, at a fault
/// (#5853): its documents and parse errors in order, and how the stream ends (`exhausted`).
fn fault_tail(
    lazy: &LazyJsonInputs,
    more: &LazyMore,
    end_of_last: usize,
) -> (
    Box<dyn Iterator<Item = jq::ProducedInput>>,
    Option<(u32, u64)>,
) {
    let settled = |tail: EofTail| (!tail.unknown).then_some((more.last_source, tail.newlines));
    let tail: Box<dyn Iterator<Item = jq::ProducedInput>>;
    let text = lazy.text.as_str();
    let cx = TailContext {
        stream: false,
        file_start: lazy.dropped.window_start(lazy.file_start),
        src: lazy.source as usize,
        seam: &lazy.seam,
        lossy: lazy.lossy.as_ref(),
        ends_stream: lazy.ends_stream,
        lines_before: lazy.dropped.newlines,
        stop_at_fault: false,
    };
    let (mut values, mut ends, mut errors) = (Vec::new(), Vec::new(), Vec::new());
    match read_json_tail(
        text,
        end_of_last,
        &cx,
        &mut values,
        &mut ends,
        &mut errors,
        &mut None,
    ) {
        Ok(()) => {
            // A stream scanned a chunk at a time has nothing queued behind its lazy
            // documents: it is the only source, or the last of several whose earlier ones
            // have all been read (#6450), and it was clean when it was deferred.
            let mut locations = InputLocations::new(Vec::new());
            locations.extend_from_ends_after(
                lazy.source as usize,
                text,
                lazy.seam.clone(),
                lazy.lossy.as_ref(),
                &ends,
                values.len(),
                lazy.dropped.newlines,
            );
            // #6678: as in `hand_off_later_sources`.
            note_fault_ends(errors.iter().map(|(_, fault)| &fault.error.message));
            tail = Box::new(lazy_tail_items(values, &locations, None, errors));
        }
        // patchcov: coverage tolerate reason="unreachable: the splitter is the more lenient of the two parsers and the prefix parse materializes from its spans, so it cannot find fewer values (the guard `read_json_tail` keeps per segment, #4311)"
        Err(error) => {
            tail = Box::new(std::iter::once(jq::ProducedInput::Error(
                EvalError::new(error.to_string()),
                (lazy.source, UNKNOWN_LINE),
            )));
        } // patchcov: coverage end
    }
    let exhausted = settled(
        more.recorded_tail
            .or_else(|| lossy_stream_end(lazy, more))
            .unwrap_or_else(|| {
                lazy.dropped.count_in(EofTail::of(
                    &[blank_consumed(text.as_bytes(), lazy.dropped, more.scanned_to).as_slice()],
                    false,
                    &more.seams,
                    false,
                ))
            }),
    );
    (tail, exhausted)
}

/// Where the document a file's text ends inside starts, for a chunk that ended at a fault that is only
/// that (`LazyChunk::open_tail`) after its documents up to `from`: the container or string the text
/// does not finish, as [`open_tail_start`] finds it for the stitch, and the documents between `from` and
/// it (a number or literal the scan left before the fault, which the next byte, the cut one's opener,
/// ends). `None` when the text from `from` on is not that.
fn cut_document_start(text: &str, from: usize) -> Option<(usize, Vec<(usize, usize)>)> {
    let bytes = text.as_bytes();
    let past_space = |at: usize| {
        bytes[at.min(bytes.len())..]
            .iter()
            .position(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
            .map_or(bytes.len(), |offset| at + offset)
    };
    let mut start = past_space(from);
    if !matches!(bytes.get(start), Some(b'{' | b'[' | b'"')) {
        start = past_space(token_end(bytes, start));
    }
    if !matches!(bytes.get(start), Some(b'{' | b'[' | b'"')) || !token_runs_to_end(&bytes[start..])
    {
        return None; // patchcov: coverage tolerate-line reason="unreachable: an open tail is the splitter's fault at an opener the text does not close, after at most the one number or literal the scan gives back"
    }
    if past_space(from) == start {
        return Some((start, Vec::new()));
    }
    let gap = lazy_json_scan_chunk(&text[..start], from, usize::MAX);
    (gap.end == ChunkEnd::Done).then_some((start, gap.spans))
}

/// Moves the document `lazy`'s text ends inside, from byte `start`, onto the front of `next`, the file
/// after it (#7480), as [`stitch_json_file_seams`] moves it for the files read whole: `lazy` is then
/// read to `start` and done, and `next` reads on from the moved bytes, its seam saying they are not its
/// lines. The producer's line count of `lazy` (`lines`) learns the bytes moved off its end, which its
/// last reads run on into. `next` has read nothing yet: a file read a window at a time holds no text,
/// one read whole its own.
///
/// The eager reader took the rest of the stream here before, and turned every document left into a
/// value before the first was read: about ten times the text (995 MiB for 100 MB in three files).
fn carry_cut_document(
    lazy: &mut LazyJsonInputs,
    start: usize,
    next: &mut LazyJsonInputs,
    lines: &mut Option<LinePlace>,
    last_source: u32,
) {
    debug_assert!(
        next.spans.is_empty() && next.seam == Seam::NONE && !next.stitched,
        "the next file has read nothing"
    );
    let mut head = std::mem::take(std::rc::Rc::make_mut(&mut lazy.text)).into_bytes();
    let tail = head.split_off(start);
    let mut stitcher = SeamStitcher::default();
    stitcher.move_tail(
        lazy.source as usize,
        &mut lazy.seam,
        start,
        tail,
        &head,
        true,
    );
    *std::rc::Rc::make_mut(&mut lazy.text) = stitched_text(head);
    if let Some(place) = lines.as_mut() {
        place.seam.moved_len = lazy.seam.moved_len;
        place.seam.moved_newline = lazy.seam.moved_newline;
        // The next line break it found may be among the bytes moved off: it is found again.
        place.next_newline = None;
    }
    let carry = stitched_text(stitcher.take_carry(&mut next.seam));
    // The line breaks a window of `lazy` dropped are ahead of its share.
    next.seam = std::mem::take(&mut next.seam)
        .with_lines_before_source(lazy.source as usize, lazy.dropped.newlines);
    std::rc::Rc::make_mut(&mut next.text).insert_str(0, &carry);
    // A file of white space, which the route that reads them whole does not scan, scans the moved bytes.
    let more = next.more.get_or_insert_with(|| LazyMore {
        scanned_to: 0,
        chunks: 0,
        seams: Vec::new(),
        last_source,
        last_span: None,
        recorded_tail: None,
        rest: None,
        model: false,
        sync_before: None,
    });
    more.seams = vec![next.seam.clone()];
}

/// The eager reader of a stream of several files from byte `from` of `lazy` on (#6455), for a
/// fault there or a number or literal it ends in: what [`get_inputs`]' loop reads of these files
/// for a stream it reads eagerly, queued for `input`, and the end of the stream (named on
/// `last_source`). The files before `lazy` were clean and ended between documents, so the stitch
/// over the files from `lazy` on is the one the whole stream's would have been (a stream stitched
/// up front keeps its own), and `lazy`'s position in jq's input was counted through them.
///
/// Files read a window at a time (#7024) are read whole from here: `lazy` has read its rest already
/// ([`read_lazy_rest`]), and a later file has read nothing yet. `lazy`'s text then starts at a line
/// start past the text its windows dropped, maybe inside the last document read, so what comes before
/// `from` is blanked for the stitch and the end of the stream, which read the text from its front.
fn hand_off_later_sources(
    lazy: &LazyJsonInputs,
    from: usize,
    later: &mut [LazyJsonInputs],
    last_source: u32,
) -> (
    Box<dyn Iterator<Item = jq::ProducedInput>>,
    Option<(u32, u64)>,
) {
    #[cfg(test)]
    HAND_OFFS.with(|n| n.set(n.get() + 1));
    let ends_stream = later
        .last()
        .map_or(lazy.ends_stream, |source| source.ends_stream);
    let tags: Vec<u32> = std::iter::once(lazy.source)
        .chain(later.iter().map(|source| source.source))
        .collect();
    // `lazy` goes on handing out the documents before `from` from its own text.
    let mut raws: Vec<Vec<u8>> =
        std::iter::once(blank_consumed(lazy.text.as_bytes(), lazy.dropped, from))
            .chain(later.iter_mut().map(|source| {
                let text = std::mem::take(std::rc::Rc::make_mut(&mut source.text)).into_bytes();
                match source.more.as_mut().and_then(|more| more.rest.as_mut()) {
                    // A later file read in windows has read none of its text yet (the producer has not
                    // reached it): the rest is all of it, and its buffer is taken over, not copied.
                    Some(rest) => {
                        debug_assert!(text.is_empty(), "a later file is not read yet");
                        rest.windows.take_rest(report_input_read_failure)
                    }
                    None => text,
                }
            }))
            .collect();
    let seams = if lazy.stitched {
        std::iter::once(lazy.seam.clone())
            .chain(later.iter().map(|source| source.seam.clone()))
            .collect()
    } else {
        // A seam names the file its moved bytes came from by its position among the files stitched,
        // which is its tag: the files before `lazy` stand in empty, as they carry nothing on.
        let before = lazy.source as usize;
        let mut all: Vec<Vec<u8>> = std::iter::repeat_with(Vec::new)
            .take(before)
            .chain(std::mem::take(&mut raws))
            .collect();
        // #7480: `lazy` may start with a document an earlier file ended inside, carried onto it by the
        // producer; the stitch goes on from that, and records what it moves off `lazy`'s end itself.
        let carried = Seam {
            moved_len: 0,
            moved_newline: None,
            ..lazy.seam.clone()
        };
        let mut seeds = vec![Seam::NONE; before];
        seeds.push(carried);
        let mut seams = stitch_json_file_seams_onto(all.iter_mut(), true, false, seeds);
        raws = all.split_off(before);
        // The line breaks ahead of what the stitch moved off `lazy` are counted from its text's front,
        // past what its windows dropped.
        seams
            .split_off(before)
            .into_iter()
            .map(|seam| seam.with_lines_before_source(before, lazy.dropped.newlines))
            .collect::<Vec<_>>()
    };
    let texts: Vec<String> = raws.into_iter().map(stitched_text).collect();
    let last = texts.len() - 1;
    let mut next_file = lazy.dropped.window_start(lazy.file_start);
    let (mut values, mut errors) = (Vec::new(), Vec::new());
    let mut locations = InputLocations::new(Vec::new());
    for (pos, (text, seam)) in texts.iter().zip(&seams).enumerate() {
        let src = tags[pos] as usize;
        let file_start = next_file;
        if pos < last {
            next_file = advance_position(next_file, text.as_bytes());
        }
        // The line breaks `lazy`'s windows dropped come before its text; a later file's text is whole.
        let lines_before = if pos == 0 { lazy.dropped.newlines } else { 0 };
        let cx = TailContext {
            stream: false,
            file_start,
            src,
            seam,
            // Every file is UTF-8 on this route, so none is a substitution.
            lossy: None,
            ends_stream: pos == last && ends_stream,
            lines_before,
            stop_at_fault: false,
        };
        let before = values.len();
        let mut ends = Vec::new();
        let offset = if pos == 0 { from } else { 0 };
        match read_json_tail(
            text,
            offset,
            &cx,
            &mut values,
            &mut ends,
            &mut errors,
            &mut None,
        ) {
            Ok(()) => {}
            // patchcov: coverage tolerate reason="unreachable: the splitter is the more lenient of the two parsers and the prefix parse materializes from its spans, so it cannot find fewer values (the guard `read_json_tail` keeps per segment, #4311)"
            Err(error) => {
                let failed = jq::ProducedInput::Error(
                    EvalError::new(error.to_string()),
                    (tags[pos], UNKNOWN_LINE),
                );
                return (Box::new(std::iter::once(failed)), None);
            } // patchcov: coverage end
        }
        locations.extend_from_ends_after(
            src,
            text,
            seam.clone(),
            None,
            &ends,
            values.len() - before,
            lines_before,
        );
    }
    let sources: Vec<&[u8]> = texts.iter().map(String::as_bytes).collect();
    let end = EofTail::of(&sources, false, &seams, false);
    // #6678: the faults the eager reader found are the stream's all, and the hook places the
    // failures behind each by whether it is at the end of the text, as for a stream read eagerly.
    note_fault_ends(errors.iter().map(|(_, fault)| &fault.error.message));
    (
        Box::new(lazy_tail_items(values, &locations, None, errors)),
        (!end.unknown).then_some((last_source, end.newlines)),
    )
}

/// Where the producer is in the source it is reading: every field is an offset into that source's
/// text, so the next source starts from a fresh one.
struct LazyCursor {
    /// The next document of the source.
    next: usize,
    /// The line counter's place in the text, kept between reads without a borrow of it; `None`
    /// before the first read.
    lines: Option<LinePlace>,
    /// The index over the documents being read (#5854).
    batch: Option<LazyBatch>,
    /// How much text the next batch covers.
    batch_bytes: usize,
    /// The member counts of the documents before, which size the next one's map (#7260).
    siblings: jq::SiblingShape,
}

impl Default for LazyCursor {
    fn default() -> Self {
        Self {
            next: 0,
            lines: None,
            batch: None,
            batch_bytes: LAZY_BATCH_FIRST_BYTES,
            siblings: jq::SiblingShape::default(),
        }
    }
}

mod lazy_tail;
use lazy_tail::*;

/// A `--seq` stream's records, converted as the program reads them (#6500).
///
/// The walk of [`crate::cli::jq_seq_reader`] has already found every record's bytes, its place, and the
/// faults between the records, so nothing here is parsed again to decide anything: a record is
/// turned into its value when the queue asks for it, and the value is dropped once the program has
/// read it. The eager route built every record's value before the program ran, which held about
/// ten times the stream (1.1 GB at 100 MB) and spent 40% of the run before the first output.
struct LazySeqInputs {
    /// The sources' bytes as one stream, which a record's range indexes.
    combined: Vec<u8>,
    /// [`first_invalid_utf8`] of `combined`.
    first_invalid: usize,
    /// Each record's `(start, end)` in `combined`.
    ranges: Vec<(usize, usize)>,
    /// `(source tag, line)` of every record, as jq's reader stood when it yielded it, at 8 bytes a
    /// record below 2^32 lines (#7472).
    places: jq::LineTable,
    /// The reader's faults, each with how many records come before it.
    errors: std::iter::Peekable<std::vec::IntoIter<(usize, TrailingParseError)>>,
    /// The record [`LazySeqInputs::next`] reads next.
    next: usize,
}

impl LazySeqInputs {
    /// The stream `sources` make, with the records the walk found in it (`ranges`, and each one's
    /// `(source index, line)` in `value_locations`) and the faults between them.
    fn new(
        mut sources: Vec<(Option<usize>, Vec<u8>)>,
        ranges: Vec<(usize, usize)>,
        value_locations: &[(usize, usize)],
        errors: Vec<(usize, TrailingParseError)>,
    ) -> Self {
        debug_assert_eq!(value_locations.len(), ranges.len(), "one place per record");
        let places = value_locations
            .iter()
            .map(|&(source, line)| {
                (
                    u32::try_from(sources[source].0.unwrap_or(0)).unwrap_or(u32::MAX),
                    line as u64,
                )
            })
            .collect();
        // One source (stdin, or a single file) is the stream as it is; only a multi-file stream,
        // whose records can span a boundary, is copied into one buffer (as `build_seq_values`).
        let combined = if sources.len() == 1 {
            sources.pop().map(|(_, raw)| raw).unwrap_or_default()
        } else {
            let mut all = Vec::with_capacity(sources.iter().map(|(_, raw)| raw.len()).sum());
            for (_, raw) in &sources {
                all.extend_from_slice(raw);
            }
            all
        };
        Self {
            first_invalid: first_invalid_utf8(&combined),
            combined,
            ranges,
            places,
            errors: errors.into_iter().peekable(),
            next: 0,
        }
    }

    /// The next record or fault, or `None` once both are all out. A fault comes ahead of the record
    /// its count names, and the faults after the last record come last, as the queue the eager
    /// route builds orders them ([`LazyTail`] does the same for a lazy JSON stream).
    fn next(&mut self) -> Option<jq::ProducedInput> {
        loop {
            let error_next = self
                .errors
                .peek()
                .is_some_and(|&(before, _)| before <= self.next || self.next >= self.ranges.len());
            if error_next {
                // As a plain error: jq's `try input catch .` catches a parse error like any
                // other, where the materializer's own error is tagged as an uncatchable decode
                // failure.
                return self.errors.next().map(|(_, t)| {
                    jq::ProducedInput::Error(EvalError::new(t.error.message), (t.source, t.line))
                });
            }
            let &(start, end) = self.ranges.get(self.next)?;
            let (source, line) = self.places.get(self.next)?;
            self.next += 1;
            // A record the checked materializer refuses is dropped, with its place.
            if let Some(value) = seq_record_value(&self.combined, self.first_invalid, start, end) {
                return Some(jq::ProducedInput::Document(value, source, line));
            }
        }
    }

    /// The producer the `input` queue pulls the stream from; `exhausted` is where its end is read.
    fn into_producer(mut self, exhausted: Option<(u32, u64)>) -> jq::InputProducer {
        Box::new(move || self.next().unwrap_or(jq::ProducedInput::End(exhausted)))
    }
}

/// A source [`WalkedSeqInputs`] reads, with its tag: standard input (or the bytes a probe of it read),
/// with whether a read of it never waits; or a file named on the command line, opened when the walk
/// reaches it, as jq's reader opens each file only once it has used every byte of the one before.
enum WalkedSeqSource {
    Reader(Box<dyn Read>, bool),
    File {
        path: PathBuf,
        /// Whether it is the last file named: jq's reader does not report a directory there (#6472).
        last: bool,
    },
}

/// The sources of a `--seq` stream the `input` queue reads, when it can be walked as it is read
/// (#7775): every file named is a regular file or a named pipe that `stat` finds and the run may read
/// ([`readable`]; no directory, no `-`, no `/dev/fd/N`, none of the run's own descriptors), or
/// standard input is a pipe, a socket or a terminal. Nothing is opened here: a file is opened when the
/// walk reaches it, as jq's reader opens it, so a run that stops early never touches the files after
/// the records it read, a named pipe among them. A regular file on standard input is read whole, as
/// before: a run that stops early leaves its descriptor at the end, where the whole read leaves it. A
/// path that is missing or will not open, `-s`, `--stream`, `--validate` and a program the main loop
/// alone reads keep the routes they had, but for a main loop that can halt over a pipe
/// ([`halting_seq_stdin`]). So does a file with no RS the windowed route read to its end and handed
/// on as where it ended (#7889): there are no bytes left to walk.
fn walked_seq_sources(
    args: &JqCommand,
    track_eof: bool,
    files: &[PathBuf],
) -> Option<Vec<(Option<usize>, WalkedSeqSource)>> {
    if !args.seq
        || args.raw_input
        || args.input_dsv.is_some()
        || args.stream
        || args.stream_errors
        || args.slurp
        || args.validate
        || !track_eof
        // A program the main loop alone reads keeps its routes, but for one that can halt over
        // standard input (`halting_seq_stdin`): only `input` and `halt` stop early.
        || !(PROGRAM_READS_INPUTS.with(std::cell::Cell::get)
            || (files.is_empty() && PROGRAM_HALTS.with(std::cell::Cell::get)))
        || lazy_route_forced_off()
        || window::whole_file_forced()
    {
        return None;
    }
    if files.is_empty() {
        if crate::cli::stdin_access::unreadable() {
            return None;
        }
        if let Some(bytes) = STDIN_PUSHBACK.with(|slot| slot.borrow_mut().take()) {
            if STDIN_PUSHBACK_ERROR.with(|slot| slot.borrow().is_some()) {
                STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(bytes));
                return None;
            }
            let source = WalkedSeqSource::Reader(Box::new(std::io::Cursor::new(bytes)), true);
            return Some(vec![(None, source)]);
        }
        let source = WalkedSeqSource::Reader(Box::new(stdin_unless_regular()?), false);
        return Some(vec![(None, source)]);
    }
    let run = RunFiles::new();
    for path in files {
        if is_stdin_dash(path) || path.starts_with("/dev/fd/") {
            return None;
        }
        let meta = std::fs::metadata(path).ok()?;
        if !walked_seq_file_kind(&meta) || run.names(&meta) || !readable(path) {
            return None;
        }
    }
    Some(
        files
            .iter()
            .enumerate()
            .map(|(at, path)| {
                let source = WalkedSeqSource::File {
                    path: path.clone(),
                    last: at + 1 == files.len(),
                };
                (Some(at), source)
            })
            .collect(),
    )
}

/// Whether the run may read `path`, asked of `access(2)`, which opens nothing: a file that will not
/// open is the whole-file route's, which reports it where jq does (#6480, #7197). One that passes and
/// then will not open when the walk reaches it (it was replaced in between) is said as jq says it,
/// then, and the run exits 2.
fn readable(path: &Path) -> bool {
    crate::cli::stdin_access::readable(path)
}

/// Whether a file `stat` describes so is one [`walked_seq_sources`] walks: a regular file or a named
/// pipe.
#[cfg(unix)]
fn walked_seq_file_kind(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::FileTypeExt;
    meta.is_file() || meta.file_type().is_fifo()
}

#[cfg(not(unix))]
fn walked_seq_file_kind(meta: &std::fs::Metadata) -> bool {
    meta.is_file()
}

/// Standard input as a file of its own (a duplicate of descriptor 0) when it is a pipe, a socket or a
/// terminal, which [`WalkedSeqInputs`] reads a `read` at a time (#7775). A regular file, a directory
/// and anything else keep the routes they had.
#[cfg(unix)]
fn stdin_unless_regular() -> Option<std::fs::File> {
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileTypeExt;
    let file = std::fs::File::from(std::io::stdin().as_fd().try_clone_to_owned().ok()?);
    let kind = file.metadata().ok()?.file_type();
    (kind.is_fifo() || kind.is_socket() || kind.is_char_device()).then_some(file)
}

#[cfg(not(unix))]
fn stdin_unless_regular() -> Option<std::fs::File> {
    None
}

/// Whether a `--seq` main loop that can halt reads standard input that is not a regular file, with
/// no file named (#7775): [`walked_seq_sources`] then walks it as it is read, so the run answers at
/// the record it halts on, where the windowed pipe (#7164) and the probe of a clean stream (#5674)
/// read 4 MiB, or the whole pipe, first. A regular file keeps its routes, which stop at the window
/// the run halts in (#7262's gate, [`windowed_seq_file`]).
fn halting_seq_stdin(args: &JqCommand) -> bool {
    args.seq
        && !args.null_input
        && !args.slurp
        && !args.validate
        && PROGRAM_HALTS.with(std::cell::Cell::get)
        && get_input_files(args).is_empty()
        && !lazy_route_forced_off()
        && !window::whole_file_forced()
        && !crate::cli::stdin_access::unreadable()
        && STDIN_PUSHBACK.with(|slot| slot.borrow().is_none())
        && stdin_unless_regular().is_some()
}

/// A `--seq` stream read and walked as the `input` queue asks for its records (#7775): the bytes of
/// each source are read a block at a time, and the reader model's walk
/// ([`model_seq_walk::ModelSeqWalk`], #7987 step 10a) walks them, so the records the program reads,
/// and the faults before them, are all that is read; and each record is taken out of the walk as it
/// is handed on, so what is held is what jq's reader holds, however long the stream.
struct WalkedSeqInputs {
    walk: Box<model_seq_walk::ModelSeqWalk>,
    /// The sources not yet read to their end, the one being read first.
    sources: std::collections::VecDeque<(Option<usize>, WalkedSeqSource)>,
    /// The front source once it is open, with whether a read of it never waits.
    reading: Option<(Box<dyn Read>, bool)>,
    /// How many bytes the next read asks for: a small first read, doubling to a window
    /// ([`window::window_bytes`]).
    want: usize,
    /// Whether the end of every source has been read and the walk has finished.
    ended: bool,
}

impl WalkedSeqInputs {
    fn new(sources: Vec<(Option<usize>, WalkedSeqSource)>) -> Self {
        // ADR-0033 step 10a (#7987): the reader model reads the stream as it arrives.
        let walk = Box::new(model_seq_walk::ModelSeqWalk::new(sources.len()));
        Self {
            walk,
            sources: sources.into(),
            reading: None,
            want: 1 << 16,
            ended: false,
        }
    }

    /// Reads the next block of the stream into the walk and walks it, opening the next source when
    /// the one before has been read to its end.
    fn read_more(&mut self) {
        loop {
            let Some((tag, source)) = self.sources.front_mut() else {
                self.walk.end();
                self.walk.advance();
                self.ended = true;
                return;
            };
            let tag = *tag;
            if self.reading.is_none() {
                self.walk.start_source(tag);
                let opened = match source {
                    WalkedSeqSource::Reader(reader, regular) => Ok((
                        std::mem::replace(reader, Box::new(std::io::empty())),
                        *regular,
                    )),
                    WalkedSeqSource::File { path, .. } => {
                        window::open_not_a_directory(path).map(|(file, meta)| {
                            let reader: Box<dyn Read> = Box::new(file);
                            (reader, meta.is_file())
                        })
                    }
                };
                match opened {
                    Ok(reading) => self.reading = Some(reading),
                    Err(error) => {
                        // It passed `access` and was replaced since ([`readable`]): jq's reader says
                        // so as it moves on to the next file, which is now, the file reads as no
                        // bytes, and the run exits 2.
                        if let WalkedSeqSource::File { path, last } = source {
                            InputFileOpenError::from_io(path, &error, *last).report();
                            LAZY_OPEN_FAILED.with(|seen| seen.set(true));
                        }
                        self.end_source();
                        continue;
                    }
                }
            }
            let Some((reader, regular)) = self.reading.as_mut() else {
                continue;
            };
            match self.walk.read_from(reader.as_mut(), self.want, *regular) {
                Ok(0) => {
                    self.end_source();
                    if self.sources.is_empty() {
                        continue;
                    }
                    self.walk.advance();
                    return;
                }
                Ok(_) => {}
                Err(error) => {
                    // A source that failed part-way ended there: jq reports it and exits 2 (#5498).
                    abort_if_out_of_memory(&error);
                    if tag.is_some() {
                        report_input_read_failure(&error);
                    } else {
                        note_stdin_read_failed();
                    }
                    self.end_source();
                    continue;
                }
            }
            self.want = (self.want * 2).min(window::window_bytes().max(1 << 16));
            self.walk.advance();
            return;
        }
    }

    /// The front source has been read to its end: its descriptor is given back now.
    fn end_source(&mut self) {
        self.walk.end_source();
        self.sources.pop_front();
        self.reading = None;
    }

    /// The next record or fault, or `None` once both are out and the stream has ended. The order is
    /// [`LazySeqInputs::next`]'s.
    fn next(&mut self) -> Option<jq::ProducedInput> {
        loop {
            if let Some(fault) = self.walk.peek_fault() {
                if fault.values_before <= self.walk.taken()
                    || (self.ended && !self.walk.has_value())
                {
                    let fault = self.walk.pop_fault()?;
                    let tag = self.tag_of(fault.source);
                    let (source, line) = if fault.position_lost {
                        (NO_SOURCE, UNKNOWN_LINE)
                    } else {
                        (tag, fault.line as u64)
                    };
                    return Some(jq::ProducedInput::Error(
                        EvalError::new(fault.body),
                        (source, line),
                    ));
                }
            }
            if let Some(((start, end), (source, line))) = self.walk.pop_value() {
                let tag = self.tag_of(source);
                let (data, base) = self.walk.window();
                let first_invalid = self.walk.utf8_up_to().saturating_sub(base);
                // A record the checked materializer refuses is dropped, with its place.
                if let Some(value) = seq_record_value(data, first_invalid, start - base, end - base)
                {
                    return Some(jq::ProducedInput::Document(value, tag, line as u64));
                }
                continue;
            }
            if self.ended {
                return None;
            }
            self.read_more();
        }
    }

    /// The tag the input queue names source `index` by, as [`LazySeqInputs::new`] gives it.
    fn tag_of(&self, index: usize) -> u32 {
        self.walk
            .sources()
            .get(index)
            .and_then(|&(tag, _)| tag)
            .map_or(0, |tag| u32::try_from(tag).unwrap_or(u32::MAX))
    }

    /// Where an `input` past the end of the stream stands (#6146, [`seq_eof_tail`]): the last
    /// source's newlines, or no position when the read that reached the end completed the last value.
    fn exhausted(&self) -> Option<(u32, u64)> {
        // The model's end of input, where it was returned (#7987, step 10a).
        self.walk
            .exhausted()
            .map(|(source, line)| (self.tag_of(source), line as u64))
    }

    /// The producer the `input` queue pulls the stream from.
    fn into_producer(mut self) -> jq::InputProducer {
        Box::new(move || {
            self.next()
                .unwrap_or_else(|| jq::ProducedInput::End(self.exhausted()))
        })
    }
}

/// `--stream` and `--stream-errors` inputs read as the program asks for them (#5498): jq's streaming parser over
/// the sources' bytes, and what its source indices mean.
struct LazyStreamInputs {
    reader:
        crate::cli::jq_stream_errors::Reader<Box<dyn crate::cli::jq_stream_errors::StreamSource>>,
    /// The file each source was read from, as `get_inputs` tags its values.
    files: Vec<Option<usize>>,
    /// The tag of the last source, which the end of the stream names.
    last_source: u32,
    /// Whether a parse error is raised by the read that reaches it, as under `--stream`, and not
    /// handed over as an input of its own, as under `--stream-errors`.
    raise_errors: bool,
}

/// The producer the `input` queue pulls a [`LazyStreamInputs`] stream's inputs from: each read
/// feeds the parser the refills it takes to complete one more input, and the read after the
/// last settles the end of the stream where jq's reader stood (#5498).
fn stream_reader_producer(lazy: LazyStreamInputs) -> jq::InputProducer {
    let LazyStreamInputs {
        mut reader,
        files,
        last_source,
        raise_errors,
    } = lazy;
    // #7126: jq says nothing of a standard input that fails when it is the only source (the run's exit
    // 2 is its whole report); a file that fails part-way is reported (#5498).
    let stdin_only = files.iter().all(Option::is_none);
    // #7603: `Malformed BOM` is what every later read returns too, since jq's parser never gets past
    // it; the reader ends with it, so it is kept for the reads after.
    let mut raised: Option<(String, (u32, u64))> = None;
    Box::new(move || {
        if let Some((message, at)) = &raised {
            return jq::ProducedInput::Error(EvalError::new(message.clone()), *at);
        }
        stream_reader_produce(
            &mut reader,
            &files,
            last_source,
            raise_errors,
            stdin_only,
            &mut raised,
        )
    })
}

/// One read of [`stream_reader_producer`]'s queue.
fn stream_reader_produce<S: crate::cli::jq_stream_errors::StreamSource>(
    reader: &mut crate::cli::jq_stream_errors::Reader<S>,
    files: &[Option<usize>],
    last_source: u32,
    raise_errors: bool,
    stdin_only: bool,
    raised: &mut Option<(String, (u32, u64))>,
) -> jq::ProducedInput {
    match reader.next_yielded() {
        Some(input) => {
            let (source, line) = input.location;
            // The same tags the whole read gave: a value yielded after jq closed its input has
            // no line, and the first source is tag 0 when it is stdin.
            let (tag, line) = if line == crate::cli::jq_stream_errors::CLOSED {
                (0, UNKNOWN_LINE)
            } else {
                (
                    u32::try_from(files[source].unwrap_or(0)).unwrap_or(u32::MAX),
                    line as u64,
                )
            };
            match input.error {
                Some(message) if input.raised => {
                    *raised = Some((message.clone(), (tag, line)));
                    jq::ProducedInput::Error(EvalError::new(message), (tag, line))
                }
                Some(message) if raise_errors => {
                    jq::ProducedInput::Error(EvalError::new(message), (tag, line))
                }
                _ => jq::ProducedInput::Document(input.value, tag, line),
            }
        }
        None => {
            // A source that failed part-way ended there: jq reports it and exits 2 (#5498).
            if let Some(error) = reader.take_error() {
                if stdin_only {
                    note_stdin_read_failed();
                } else {
                    report_input_read_failure(&error);
                }
            }
            jq::ProducedInput::End(
                reader
                    .end()
                    .open_at_end
                    .map(|lines| (last_source, lines as u64)),
            )
        }
    }
}

mod lazy_scan;
use lazy_scan::*;

/// `--seq` input as the plain JSON stream it is when nothing about it is unusual (#5674).
///
/// A `--seq` stream is read by the materializing route: [`jq_seq_reader::walk_stream`] finds
/// each record, and each is indexed and converted to an owned value on its own, which costs a
/// query that touches the records 2.2x-2.9x of jq's time. A clean stream needs none of it:
/// with each RS byte (`0x1e`) turned into a space, the text is a plain JSON stream with every
/// offset and line where it was, and the lazy route reads that as it reads NDJSON.
///
/// "Clean" is decided by the same walk the materializing route runs, not a second reader: no
/// diagnostic, no deferred or lost position, one source, valid UTF-8, no byte-order mark, and
/// nothing between the walk's values but JSON whitespace -- so the lazy route finds the values
/// the walk found, and no others. Anything else gets its bytes back unchanged (stdin through
/// [`STDIN_PUSHBACK`], a file through [`SEQ_PREREAD`] or [`NAMED_PUSHBACK`]; only a run of several
/// sources, or with a source that did not open, reads its files again) and takes the route it always took.
fn seq_plain_json_inputs(args: &JqCommand) -> Result<Option<PreparedInputs>> {
    SEQ_PREREAD.with(|slot| *slot.borrow_mut() = None);
    NAMED_PUSHBACK.with(|slot| *slot.borrow_mut() = None);
    let named = get_input_files(args);
    let from_stdin = named.is_empty();
    let (files, mut raws, failures) = if from_stdin {
        (named.clone(), vec![read_stdin_bytes()?], Vec::new())
    } else {
        read_input_files(&named, false, false)
    };
    // Stdin is one source that always opens, so a file list is all that can fail this.
    if raws.len() != 1 || !failures.is_empty() {
        // #7200: several sources that all opened were read for nothing, and a pipe or FIFO among them
        // cannot be read again; a run with a source that did not open reads its files its own way.
        if !from_stdin && failures.is_empty() {
            NAMED_PUSHBACK.with(|slot| *slot.borrow_mut() = Some((named, (files, raws, failures))));
        }
        return Ok(None);
    }
    let raw = raws.pop().unwrap_or_default();
    // #6620: a stream that is not clean is walked by the route that takes it next, with the faults
    // it queues; the walk made here to decide is handed on when that route would make the same one.
    let collect_faults = seq_faults_queued(args, true);
    match seq_stream_as_plain_json_with(raw, args.slurp, (!args.slurp).then_some(collect_faults)) {
        Ok(text) => Ok(Some((files, vec![text], failures))),
        Err((raw, walk)) => {
            let len = raw.len();
            let stdin_at = if from_stdin { raw.as_ptr() as usize } else { 0 };
            let mut prepared = None;
            if from_stdin {
                STDIN_PUSHBACK.with(|slot| *slot.borrow_mut() = Some(raw));
            } else if walk.is_some() {
                prepared = Some((files, vec![raw], failures));
            } else {
                // #7200: no walk to hand on (a byte-order mark, invalid UTF-8, or a slurp), but the
                // bytes cannot always be read again: a pipe named `/dev/stdin` is empty the second
                // time and a FIFO's second open waits for a writer that has gone.
                NAMED_PUSHBACK.with(|slot| {
                    *slot.borrow_mut() = Some((named.clone(), (files, vec![raw], failures)));
                });
            }
            if let Some(walk) = walk {
                SEQ_PREREAD.with(|slot| {
                    *slot.borrow_mut() = Some(SeqPreread {
                        named,
                        len,
                        stdin_at,
                        prepared,
                        walk,
                        collect_faults,
                    });
                });
            }
            Ok(None)
        }
    }
}

/// The source a read of the input asks [`take_seq_preread`] about.
enum PrereadSource<'a> {
    /// Standard input, whose bytes the read already has (from [`STDIN_PUSHBACK`]).
    Stdin(&'a [u8]),
    /// The files named on the command line.
    Files(&'a [PathBuf]),
}

/// What [`seq_plain_json_inputs`] read of the named `files` when it kept no walk (#7200), taken by the
/// read that would otherwise open them again. A pushback of other files is left alone.
fn take_named_pushback(files: &[PathBuf]) -> Option<PreparedInputs> {
    NAMED_PUSHBACK.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref()?.0 != files {
            return None;
        }
        slot.take().map(|(_, prepared)| prepared)
    })
}

/// What [`seq_plain_json_inputs`] read of `source` (#6620), taken by the read that would otherwise
/// read it again: a named source's files and bytes, when it kept them. The walk goes to `handed`,
/// which the route that walks a `--seq` stream asks for. A preread of another source is left
/// alone, and so is one of stdin that does not hold these very bytes.
fn take_seq_preread(
    source: PrereadSource<'_>,
    handed: &mut Option<HandedWalk>,
) -> Option<PreparedInputs> {
    SEQ_PREREAD.with(|slot| {
        let mut slot = slot.borrow_mut();
        let preread = slot.as_ref()?;
        let ours = match source {
            PrereadSource::Stdin(bytes) => {
                preread.named.is_empty()
                    && preread.prepared.is_none()
                    && preread.len == bytes.len()
                    && preread.stdin_at == bytes.as_ptr() as usize
            }
            PrereadSource::Files(files) => preread.named == files && preread.prepared.is_some(),
        };
        if !ours {
            return None;
        }
        let preread = slot.take()?;
        *handed = Some(HandedWalk {
            walk: preread.walk,
            collect_faults: preread.collect_faults,
            len: preread.len,
        });
        preread.prepared
    })
}

/// [`seq_plain_json_inputs`]' decision over one source's bytes: the stream with its RS bytes
/// blanked when it is clean, the bytes as they were when it is not.
#[cfg(test)]
fn seq_stream_as_plain_json(raw: Vec<u8>, slurp: bool) -> std::result::Result<Vec<u8>, Vec<u8>> {
    // The arguments `seq_plain_json_inputs` passes, so that the tests of the verdict run the
    // shipped walk.
    seq_stream_as_plain_json_with(raw, slurp, (!slurp).then_some(true)).map_err(|(raw, _)| raw)
}

/// What [`seq_stream_as_plain_json_with`] hands back for a stream that is not clean: its bytes, and
/// the walk that found it so when it made one (#6620).
type NotPlain = (
    Vec<u8>,
    Option<Box<crate::cli::jq_seq_reader::SeqStreamWalk>>,
);

/// [`seq_stream_as_plain_json`], keeping the walk that decides when `keep_walk` says which faults
/// it should record (#6620): `Some(collect_faults)` for a stream that is not slurped, `None` to
/// walk for the verdict alone.
fn seq_stream_as_plain_json_with(
    mut raw: Vec<u8>,
    slurp: bool,
    keep_walk: Option<bool>,
) -> std::result::Result<Vec<u8>, NotPlain> {
    // `0xEF` starts a byte-order mark, which jq's reader consumes (even a partial one).
    if raw.first() == Some(&0xEF) || std::str::from_utf8(&raw).is_err() {
        return Err((raw, None));
    }
    // #6501: a stream that is RFC 7464's own framing, every record `RS value LF` with the value one
    // RFC 8259 document, is clean without the walk: a one-way check, run at the validator's speed
    // instead of the walk's. Every other stream takes the walk, as before. `-s` keeps the depth
    // check the walk's answer is given below, since the array it wraps the values in is a level
    // more than the deepest value has.
    if seq_stream_is_plain_records(&raw, slurp, crate::cli::jq_seq_reader::PlainGuards::ALL) {
        for b in &mut raw {
            if *b == ASCII_RS {
                *b = b' ';
            }
        }
        return Ok(raw);
    }
    seq_stream_walked_as_plain_json_with(raw, slurp, keep_walk)
}

/// Whether [`seq_stream_as_plain_json`] may skip the walk for `raw` (#6501): the stream is RFC 7464's
/// own framing ([`crate::cli::jq_seq_reader::plain_record_sequence`]), and under `-s` also shallow
/// enough that the array the values are wrapped in stays under the nesting ceiling (#2847), which
/// the walk's answer is given the same bound. A function of its own so that the test holds exactly
/// this to the walk, with `guards` as the shipped [`crate::cli::jq_seq_reader::PlainGuards::ALL`] or one
/// dropped.
fn seq_stream_is_plain_records(
    raw: &[u8],
    slurp: bool,
    guards: crate::cli::jq_seq_reader::PlainGuards,
) -> bool {
    crate::cli::jq_seq_reader::plain_record_sequence(raw, guards)
        && (!slurp || json_depth_at_most(raw, LAZY_JSON_MAX_DEPTH))
}

/// [`seq_stream_as_plain_json`]'s decision by the walk of jq's reader, for the streams
/// [`crate::cli::jq_seq_reader::plain_record_sequence`] does not vouch for.
#[cfg(test)]
fn seq_stream_walked_as_plain_json(
    raw: Vec<u8>,
    slurp: bool,
) -> std::result::Result<Vec<u8>, Vec<u8>> {
    seq_stream_walked_as_plain_json_with(raw, slurp, (!slurp).then_some(true))
        .map_err(|(raw, _)| raw)
}

fn seq_stream_walked_as_plain_json_with(
    raw: Vec<u8>,
    slurp: bool,
    keep_walk: Option<bool>,
) -> std::result::Result<Vec<u8>, NotPlain> {
    let mut sources = vec![(None, raw)];
    let mut warned = false;
    let kept = keep_walk.is_some() && !slurp;
    // #7987 step 10a: the verdict is the reader model's walk, the one the route that reads the
    // stream whole makes (`model_seq::walk_whole`), so the walk handed on is that route's.
    let collect_faults = keep_walk.unwrap_or(false) && !slurp;
    let walk = model_seq::walk_whole(&sources, slurp, collect_faults, false, &mut |_, _| {
        warned = true;
    });
    // What is handed on is this whole walk, which is the one the reading route makes.
    let position_lost = walk.slurp_position_lost;
    let values = &walk.values[..];
    let Some((_, mut raw)) = sources.pop() else {
        return Err((Vec::new(), None)); // patchcov: coverage tolerate-line reason="unreachable: the one source pushed above"
    };
    // Every way out from here is a stream the walk found not clean, which the next route walks
    // again unless it is handed this walk.
    macro_rules! not_plain {
        ($raw:expr, $walk:expr) => {
            return Err(($raw, kept.then(|| Box::new($walk))))
        };
    }
    if warned || position_lost || values.is_empty() {
        not_plain!(raw, walk);
    }
    // `-s` wraps the values in one array, which is a level more than the deepest value has: a
    // stream near the nesting ceiling keeps the route that places that error (#2847).
    if slurp && !json_depth_at_most(&raw, LAZY_JSON_MAX_DEPTH) {
        not_plain!(raw, walk);
    }
    // Between values (and around them) only JSON whitespace or an RS byte may stand, and every RS
    // byte of the stream stands there: one inside a value would be a character of it.
    let separator = |&b: &u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | ASCII_RS);
    let gaps = (|| {
        let mut gaps = Vec::with_capacity(values.len() + 1);
        let mut at = 0;
        for &(start, end) in values {
            if start < at || end > raw.len() || !raw[at..start].iter().all(separator) {
                return None;
            }
            gaps.push((at, start));
            at = end;
        }
        if !raw[at..].iter().all(separator) {
            return None;
        }
        gaps.push((at, raw.len()));
        Some(gaps)
    })();
    let Some(gaps) = gaps else {
        not_plain!(raw, walk);
    };
    let in_gaps: usize = gaps
        .iter()
        .map(|&(from, to)| raw[from..to].iter().filter(|&&b| b == ASCII_RS).count())
        .sum();
    if raw.iter().filter(|&&b| b == ASCII_RS).count() != in_gaps {
        not_plain!(raw, walk); // patchcov: coverage tolerate-line reason="defensive: an RS inside a value makes the walk warn (a truncated record), which returns above; kept so a walk that stopped warning cannot leave an RS in a value the lazy route then reads"
    }
    for (from, to) in gaps {
        for b in &mut raw[from..to] {
            if *b == ASCII_RS {
                *b = b' ';
            }
        }
    }
    Ok(raw)
}

/// The documents of `bytes` from `from` that are objects or arrays of plain RFC 8259 text
/// ([`jq::plain_value_end`]), up to the first that is not, and where the next document (or the
/// white space before it) starts. Stops, as [`split_json_values_until`] does, after the first that
/// ends at `stop_at` or later, which the flag says (#7260).
///
/// Each is the span that splitter finds for it and that serde reads, so [`lazy_json_scan_chunk`]
/// checks only the documents after these with the two.
fn plain_container_prefix(
    raw: &str,
    from: usize,
    stop_at: usize,
) -> (Vec<(usize, usize)>, usize, bool) {
    let bytes = raw.as_bytes();
    let mut spans = spans_with_room(stop_at.min(bytes.len()).saturating_sub(from));
    let mut pos = from;
    loop {
        let mut start = pos;
        while matches!(bytes.get(start), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            start += 1;
        }
        if !matches!(bytes.get(start), Some(b'{' | b'[')) {
            return (spans, pos, false);
        }
        let Some(end) = jq::plain_value_end(raw, start) else {
            return (spans, pos, false);
        };
        spans.push((start, end));
        pos = end;
        if end >= stop_at {
            return (spans, pos, true);
        }
    }
}

/// [`find_json_values`] without discarding what it found before a failure:
/// every value span up to the first unrecognizable one, and that one's start
/// offset if there was one.
///
/// jq's parser is incremental, so a malformed *later* value cannot retract
/// the ones before it: `printf '{"ok":1}\n[1,2,' | jq -c .` prints
/// `{"ok":1}` and then reports the parse error (#2961). The callers that
/// emit values use this to do the same; the scan itself is unchanged, so the
/// hot input path does exactly the work it did before.
fn split_json_values(bytes: &[u8]) -> (Vec<(usize, usize)>, Option<usize>) {
    let mut values = Vec::new();
    let mut pos = 0;

    while pos < bytes.len() {
        // Skip whitespace: space, tab, LF and CR only, as jq's lexer does; a form feed starts a
        // token no value can begin with (#5650).
        while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        let start = pos;

        match scan_one_json_token(bytes, pos) {
            // jq's lexer takes the whole run of bytes up to a boundary as one token, so a
            // number directly followed by another token byte (`23null`, `1true`, `0x`) is one
            // malformed token, not two values (#4358). (A keyword is already whole-run:
            // `find_literal_end`.) A container or string needs no boundary after it (`[1]2`,
            // `"a"2` are two values). `--seq`'s scanner shares `scan_one_json_token` and keeps the
            // old splitting; its records are RS-delimited.
            Some(end)
                if !matches!(bytes[start], b'{' | b'[' | b'"')
                    && bytes.get(end).is_some_and(|&b| !is_jq_token_boundary(b)) =>
            {
                return (values, Some(start));
            }
            Some(end) => {
                values.push((start, end));
                pos = end;
            }
            None => return (values, Some(start)),
        }
    }

    (values, None)
}

/// An empty vector with room for the documents of `chunk_bytes` of small ones (a chunk of 64-byte
/// documents fills it), so that the small chunks the lazy scan starts on do not grow it by doubling
/// (#7264). Out of line on purpose: written in the splitter's own body it moved the register
/// allocation of its byte loop (`lazy_json_scan_chunk`, which inlines the splitter, 1,993 to 2,081 bytes
/// and +8% of its instructions, about 1.2 per byte of string and container text), where a call keeps the
/// loop as it was (1,972 bytes, +0.04% inclusive).
#[inline(never)]
fn spans_with_room(chunk_bytes: usize) -> Vec<(usize, usize)> {
    Vec::with_capacity((chunk_bytes / 64).min(1 << 13))
}

/// [`split_json_values`] from `from`, which stops after the first value that ends at `stop_at` or
/// later and that jq reads whatever follows it: a string or container, or a number or literal
/// followed by white space. A number or literal directly followed by another byte is read with it
/// (the byte may be the fault that completes it). The flag says the stop was made, with the text
/// not yet at its end (#5856).
fn split_json_values_until(
    bytes: &[u8],
    from: usize,
    stop_at: usize,
) -> (Vec<(usize, usize)>, Option<usize>, bool) {
    let mut values = spans_with_room(stop_at.min(bytes.len()).saturating_sub(from));
    let mut pos = from;

    while pos < bytes.len() {
        // Skip whitespace: space, tab, LF and CR only, as jq's lexer does; a form feed starts a
        // token no value can begin with (#5650).
        while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        let start = pos;

        match scan_one_json_token(bytes, pos) {
            // jq's lexer takes the whole run of bytes up to a boundary as one token, so a
            // number directly followed by another token byte (`23null`, `1true`, `0x`) is one
            // malformed token, not two values (#4358). (A keyword is already whole-run:
            // `find_literal_end`.) A container or string needs no boundary after it (`[1]2`,
            // `"a"2` are two values). `--seq`'s scanner shares `scan_one_json_token` and keeps the
            // old splitting; its records are RS-delimited.
            Some(end)
                if !matches!(bytes[start], b'{' | b'[' | b'"')
                    && bytes.get(end).is_some_and(|&b| !is_jq_token_boundary(b)) =>
            {
                return (values, Some(start), false);
            }
            Some(end) => {
                values.push((start, end));
                pos = end;
                if end >= stop_at
                    && (matches!(bytes[start], b'{' | b'[' | b'"')
                        || bytes
                            .get(end)
                            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r')))
                {
                    return (values, None, true);
                }
            }
            None => return (values, Some(start), false),
        }
    }

    (values, None, false)
}

/// Whether `b` ends a bare token in jq's lexer: space, tab, CR, LF and `"[{,:]}` (`jv_parse.c`;
/// a form feed is part of the run, not whitespace). The one definition the splitter and the
/// open-tail search ([`token_runs_to_end`]) share.
fn is_jq_token_boundary(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'[' | b'{' | b',' | b':' | b']' | b'}'
    )
}

/// Where the JSON token starting at `pos` ends, or `None` if no token can
/// start there.
///
/// Extracted from [`find_json_values`] so `--seq`'s own lenient scanner
/// (#1723) can ask the identical per-token question without a second copy of
/// this dispatch drifting from it.
///
/// "Ends" is *mostly* structural rather than a validity verdict:
/// `{"a":1 xyz}` scans as one token because its braces match, and only
/// validation rejects it. Keeping the two separate is what lets the `--seq`
/// caller reject a whole record without ever reading a value out of the
/// middle of a malformed one.
///
/// Two arms are deliberate exceptions, both because the scan that finds the
/// token's end is already the scan that would validate it, so splitting them
/// would cost a second pass for nothing: `number_literal_end` rejects a
/// number-*shaped* span that is not a number (`-e5`, `1e`), and
/// `string_literal_end` rejects a string holding a raw `U+0000`-`U+001F`
/// (#2878). Both were verified not to move `--seq`, whose own validity
/// question (`seq_value_is_valid`) already rejected these inputs -- so the
/// two routes still agree, they just now agree earlier.
fn scan_one_json_token(bytes: &[u8], pos: usize) -> Option<usize> {
    match bytes[pos] {
        // Object or array - find matching close
        // Object or array. The walk (`container_end`, #4177) is
        // `#[inline(never)]` in the library for the reason this call site
        // once had its own wrapper (#3350): inlined here, LLVM's ARM64
        // allocator spilled its state to the stack inside the splitter.
        b'{' | b'[' => succinctly::json::light::container_end(bytes, pos),
        // String. `string_literal_end` (shared with `light.rs`, same
        // one-validated-implementation reasoning as `number_literal_end`
        // below) both finds the end of and validates the token: it rejects
        // a raw, unescaped control character `U+0000`-`U+001F` outright,
        // matching real jq on every input path, while still accepting
        // `0x7F` the way jq's own signed-char check does (#2878).
        b'"' => succinctly::json::light::string_literal_end(bytes, pos),
        // true, false, null. Only `t…`, `f…` and `nu…` take the keyword
        // path -- jq's own `check_literal` (`jv_parse.c`) reads exactly
        // that, and sends a bare `n` to its number parser, which is how
        // `nan` and `nan12` are numbers there (#2877; `jq_seq_reader.rs`
        // models the same split for `--seq`).
        b't' | b'f' => find_literal_end(bytes, pos),
        b'n' if bytes.get(pos + 1) == Some(&b'u') => find_literal_end(bytes, pos),
        // Number. `jq_number_token_end` (shared with `light.rs`'s own
        // materializer, #1171 review -- one validated implementation
        // instead of independently-maintained copies) both finds the
        // end of and validates the token: a `.` is accepted as a
        // leading byte when at least one digit follows (`.5` -> `0.5`,
        // matching real jq's own leniency beyond strict JSON), a leading
        // `+` is peeled like `-`, decNumber's special words (`nan`,
        // `sNaN12`, `-Infinity`, `inf`) are numbers (#2877), and a byte
        // sequence that only *looks* number-shaped (`-e5`, `1e`, a bare
        // `.`, `nanx`, `+-1`) is rejected outright rather than silently
        // accepted as a truncated or zero-length span.
        b'+' | b'-' | b'.' | b'0'..=b'9' | b'n' | b'N' | b'i' | b'I' | b's' | b'S' => {
            succinctly::json::light::jq_number_token_end(bytes, pos)
        }
        _ => None,
    }
}

/// Why [`slurp_documents`] could not produce a document.
enum SlurpFailure {
    /// `--validate` rejected a file; its report is already printed. The exit
    /// code to leave with.
    Validation(i32),
    /// A file's splitter gave up (a truncated container, a byte that starts
    /// no token): the stream cannot be slurped. Carries jq's own parse error for it (#5555),
    /// when its parser stops there too.
    Unsplittable(Option<String>),
    /// jq's parse-depth limit refuses the document the splitter gave up on, before the fault it
    /// stopped at (#5497). Carries jq's own parse error for it, with the position of the bracket
    /// it refuses (#6628), when the stream can be read again to place it.
    DepthLimit(Option<String>),
}

/// What [`slurp_documents`] hands the lazy per-document loop (#2847).
struct SlurpedInput {
    /// `[`, every top-level value's own bytes joined by `,`, `]`.
    combined: Vec<u8>,
    /// Index of the last source on the command line (0 for stdin).
    last_source: usize,
    /// The last source's own newline count at EOF, the line jq's `(at ...)`
    /// marker names for a value slurped out of the whole stream (#1520).
    eof_line: usize,
}

/// The bytes of the regular file `path`, read again, or `None` when it cannot be (#6628): a named
/// pipe, a socket or a device gives its bytes once, and opening it again waits for a writer that is
/// not coming. A message that needs the re-read is then left as the run found it.
///
/// Two more read again (#7444). The null device (any path to it) gave nothing and gives nothing
/// again. And a regular file is read from its start by position, because a path naming a held
/// descriptor (`/dev/fd/N`, `/dev/stdin`) can open as that descriptor (macOS duplicates it), whose
/// offset the run's own read left at the end, so a plain read would see nothing. A positional read
/// neither uses nor moves that offset.
fn read_again(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if is_dev_null(&meta) {
        return Some(Vec::new());
    }
    if !meta.is_file() {
        return None;
    }
    read_from_start(&std::fs::File::open(path).ok()?)
}

/// Whether `meta` is that of the null device.
#[cfg(unix)]
fn is_dev_null(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    meta.file_type().is_char_device()
        && std::fs::metadata("/dev/null").is_ok_and(|null| null.rdev() == meta.rdev())
}

#[cfg(not(unix))]
fn is_dev_null(_: &std::fs::Metadata) -> bool {
    false
}

/// Every byte of the regular file `file` from offset 0, read by position (see [`read_again`]).
#[cfg(unix)]
fn read_from_start(file: &std::fs::File) -> Option<Vec<u8>> {
    use std::os::unix::fs::FileExt;
    let mut bytes = Vec::with_capacity(file.metadata().ok()?.len().try_into().unwrap_or(0));
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match file.read_at(&mut chunk, bytes.len() as u64) {
            Ok(0) => return Some(bytes),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

#[cfg(not(unix))]
fn read_from_start(mut file: &std::fs::File) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok().map(|_| bytes)
}

/// jq's parse error for a `--slurp` stream the splitter gave up on in `raw`, file `idx` of `files`
/// (#5555), or `None` when jq's parser reads it all.
///
/// A value the splitter delimits can hold a fault ahead of the one it stopped at, in this file or
/// an earlier one, so the stream is read again from its start. The earlier files' buffers are
/// gone by now, so they are read from disk; stdin is one source, and `raw` is all of it. A file
/// that cannot be read again leaves jq's parser to start at this file, where `origin` places it.
fn slurp_fault(
    files: &[PathBuf],
    idx: usize,
    raw: &[u8],
    origin: (usize, usize),
) -> Option<String> {
    let earlier: Option<Vec<Vec<u8>>> = files.get(..=idx).and_then(|files| {
        files
            .iter()
            // A `-` is stdin, which cannot be read again (and not a file of that name).
            .map(|path| (!is_stdin_dash(path)).then(|| read_again(path)).flatten())
            .collect()
    });
    match earlier {
        Some(mut all) if idx > 0 => {
            strip_leading_json_bom(all.iter_mut());
            jq::jq_stream_fault(all.iter().map(Vec::as_slice), 1, 0)
        }
        _ => jq::jq_stream_fault([raw], origin.0, origin.1),
    }
}

/// jq's parse error for the stream `files` hold, read again from disk one file at a time, or
/// `None` when jq's parser reads it all or a file cannot be read again (#5576). Stdin has no file
/// to read again, so a stream slurped from it keeps the evaluator's own wording.
///
/// Each file is read as the default route reads it, a BOM skipped at the front of the stream, and
/// counted as the bytes it holds, an invalid one included, so the position is the one a stream
/// that was not slurped names.
fn reread_stream_fault(files: &[PathBuf]) -> Option<String> {
    let mut unreadable = false;
    // The bytes as read, not as substituted: jq's parser counts those (#5964).
    let mut raws = files.iter().map_while(|path| {
        let raw = if is_stdin_dash(path) {
            None
        } else {
            read_again(path)
        };
        unreadable |= raw.is_none();
        raw
    });
    // The mark at the front may be cut across the first files with bytes (#7566): the files that
    // hold the stream's first three bytes settle it.
    let mut front: Vec<Vec<u8>> = Vec::new();
    while front.iter().map(Vec::len).sum::<usize>() < crate::cli::front_matter::UTF8_BOM.len() {
        let Some(raw) = raws.next() else { break };
        front.push(raw);
    }
    strip_leading_json_bom(front.iter_mut());
    let fault = jq::jq_stream_fault(front.into_iter().chain(raws), 1, 0);
    (!unreadable).then_some(fault).flatten()
}

/// Join every top-level value of every input, in order, into one JSON array
/// for `--slurp` to index, without materializing any of them (#2847).
///
/// Each value is copied as the bytes it already has -- number spellings,
/// string escapes and whitespace inside it are untouched -- so the lazy route
/// reads exactly what the document route would have decoded. Nothing is
/// validated beyond what [`split_json_values`] checks to find a value's end,
/// which is the same rule the default route applies (#2103): a malformed
/// *member* is reported only if the filter reads it, where the splitter's own
/// failures (and `--validate`) still stop the whole stream, as they always did
/// under `--slurp`.
///
/// `raw_inputs` is consumed so each file's buffer is freed once it has been
/// copied: a run over several files gives memory back as the join grows, while
/// a single file is held alongside its copy until the copy is complete, so the
/// transient peak is about twice that file (the index then replaces it). The
/// spans cost 16 bytes per top-level value on top. Failures surface in file
/// order, each file validated and split before the next is looked at, as
/// `get_inputs` has always done.
fn slurp_documents(
    raw_inputs: Vec<Vec<u8>>,
    originals: &[Option<LossySource>],
    files: &[PathBuf],
    validate: bool,
    seams: &[Seam],
) -> core::result::Result<SlurpedInput, SlurpFailure> {
    let last = raw_inputs.len().saturating_sub(1);
    // #7576: the join is a second copy of the input; when there is no room for it, the answer is jq's
    // to an allocation that fails, as for the read before it.
    let mut combined = Vec::new();
    if combined
        .try_reserve_exact(raw_inputs.iter().map(Vec::len).sum::<usize>() + 2)
        .is_err()
    {
        abort_cannot_allocate(); // patchcov: coverage tolerate-line reason="a run that aborts writes no coverage profile (#7576)"
    }
    let mut eof_line = 0;
    combined.push(b'[');
    let mut wrote_value = false;
    // Where the current file starts in jq's input, which counts lines across files (#5555).
    let mut origin = StreamOrigin::ALONE.file;
    for (idx, raw) in raw_inputs.into_iter().enumerate() {
        if validate {
            let filename = files.get(idx).map(|p| input_display_name(p));
            validate_json_input(&raw, filename.as_deref()).map_err(SlurpFailure::Validation)?;
        }
        let (spans, split_error) = split_json_values(&raw);
        if let Some(offset) = split_error {
            let read = originals
                .get(idx)
                .and_then(Option::as_ref)
                .map_or(raw.as_slice(), |lossy| lossy.original.as_slice());
            // #5497: jq meets its depth limit first when the refused bracket comes first.
            if jq::jq_depth_fault_offset(&raw[offset..]).is_some() {
                // #6628: and names where its parser stood, as the stream route does. The first
                // fault of the stream is the one jq meets, an earlier one included.
                return Err(SlurpFailure::DepthLimit(slurp_fault(
                    files, idx, read, origin,
                )));
            }
            // #7807: a bare token straight before the stream's last byte, an opener (`1[`), is no
            // exception: jq 1.7.1 put it in the array before the error (#6004), and jq 1.8.2 meets
            // the fault before it closes the array ([`jq_stream_errors::slurp`]).
            return Err(SlurpFailure::Unsplittable(slurp_fault(
                files, idx, read, origin,
            )));
        }
        if idx != last {
            // The next file starts where jq's line and column counts leave off here.
            // (counted over the bytes as read, #5964)
            origin = advance_position(
                origin,
                originals
                    .get(idx)
                    .and_then(Option::as_ref)
                    .map_or(raw.as_slice(), |lossy| lossy.original.as_slice()),
            );
        }
        for (start, end) in spans {
            if wrote_value {
                combined.push(b',');
            }
            combined.extend_from_slice(&raw[start..end]);
            wrote_value = true;
        }
        if idx == last {
            // The last file's own lines, without a token moved onto it (#4316).
            let own = seams.get(idx).map_or(&raw[..], |seam| seam.own(&raw));
            eof_line = line_at(own, own.len());
        }
    }
    combined.push(b']');
    Ok(SlurpedInput {
        combined,
        last_source: last,
        eof_line,
    })
}

/// Find the end of a literal (true, false, null) starting at `pos`.
/// Where a `true`/`false`/`null` keyword token starting at `pos` ends, under
/// jq 1.7.1's own reader, for the **top-level document splitter** (#3035).
///
/// The answer is [`succinctly::json::light::keyword_span`]'s whole-token
/// rule: the *entire* run up to jq's literal boundary
/// (`jq_literal_run_end` -- whitespace and `"[{,:]}`) must be exactly the
/// keyword. Anything else -- a longer token (`null1`, `truex`, `nully`, a
/// punctuation-suffixed `null-`, `true!`) or a truncated one (`nul`,
/// `tru`, `fals`) -- returns `None`, so the splitter does not carve a valid
/// `null` out of the middle of a token jq reports `Invalid literal` for, the
/// way an alphabetic-only run used to split `null1` into `null` + `1`.
fn find_literal_end(bytes: &[u8], pos: usize) -> Option<usize> {
    let kw: &[u8] = match bytes.get(pos) {
        Some(b't') => b"true",
        Some(b'f') => b"false",
        Some(b'n') => b"null",
        _ => return None,
    };
    succinctly::json::light::keyword_span(bytes, pos, kw)
}

/// Parse a JSON value from a string (`--argjson`/`--jsonargs`), preserving
/// the original number-literal spelling the way document-sourced numbers
/// already do (#1058) -- unlike `serde_json::Value::Number`, which
/// round-trips only through Rust's own `f64`/`i64` `Display` and loses e.g.
/// trailing zeros (`1.500` -> `1.5`) or exponent notation (`1e100` -> the
/// fully-expanded digit string), the way a filter-literal number
/// (`Literal::NumberLiteral`, #1035) or a document-sourced one
/// (`OwnedValue::from_number_bytes`) does not.
///
/// #2052: the gate is [`validate::validate_jq_lenient`] -- this crate's own
/// RFC 8259 validator in jq's accept-set -- then
/// [`json_bytes_to_owned_value_checked`] over the same, now-known-valid
/// text. It used to be `serde_json::from_str::<serde_json::Value>` followed,
/// on failure, by a retry against a text-rewriting normalizer chain, one
/// normalizer per leniency jq allows and `serde_json` does not
/// (#1094/#2012/#2240). That shape cost a fourth normalizer per new
/// leniency and had already shipped one composition bug (#2012: two
/// normalizers applied independently against the untouched original
/// rejected `[007,"\udc00"]`, which needs both); stating the accept-set
/// once, in the validator, replaces the chain, the retry and the second
/// validation pass together.
///
/// **Dropping `serde_json` here is a fidelity gain, not a trade.** #1095
/// chose `serde_json::Value` over the cheaper `IgnoredAny` to reject a
/// magnitude-overflowing literal, on the reasoning that `1e400` would
/// otherwise materialize as `null`. Both halves have since stopped holding:
/// the materializer preserves the literal (`1E+400`, the same answer the
/// `--slurpfile` and primary-input paths already give), and jq 1.7.1 does
/// not reject it either -- `jq -nc --argjson x 1e400 '$x'` is `1E+400`, so
/// the rejection was a divergence only `--argjson`/`--jsonargs` still
/// carried.
fn parse_json_value(s: &str) -> Result<OwnedValue> {
    #[cfg(test)]
    ARG_JSON_PARSES.with(|n| n.set(n.get() + 1));
    // #5291: jq's parser skips a leading BOM here too, but a BOM-only text is still not JSON.
    let s = match s.strip_prefix('\u{feff}') {
        Some(rest) if !trim_json_whitespace(rest).is_empty() => rest,
        _ => s,
    };
    let s = trim_json_whitespace(s);
    // Nothing to parse is not `null`: jq refuses `--argjson x ''` (exit 2), as it does `' '`.
    if s.is_empty() {
        anyhow::bail!("Invalid JSON: empty text");
    }

    // #7881: first the one-pass reader of plain RFC 8259 text, as a `--slurpfile` file is read
    // (#6110). It builds a value as the route below does and declines anything else (a leniency,
    // a repeated key, a lone surrogate escape, `nan`, nesting past its own ceiling, an error),
    // which that route then decides, so every refusal stays its own.
    if let Some(value) = jq::parse_plain(s) {
        return Ok(value);
    }
    parse_json_value_indexed(s)
}

/// [`parse_json_value`]'s route for a text the one-pass reader declines (#7881), and the one that
/// decides every refusal: the validator in jq's accept-set, then the index and the checked
/// materializer over the same text. `s` is the text without its BOM and surrounding white space.
fn parse_json_value_indexed(s: &str) -> Result<OwnedValue> {
    // #6637: containers may nest as deep as jq's parse-depth ceiling, not the validator's default
    // of 128 (as `fromjson` reads them, #5688). jq counts an object as two entries of that
    // ceiling, so a text past the old default is also put to jq's own count.
    let mut validator = validate::Validator::new(s.as_bytes())
        .jq_lenient()
        .with_max_depth(jq::JQ_MAX_PARSING_DEPTH);
    validator
        .validate()
        .map_err(|e| anyhow::anyhow!("Invalid JSON: {s}: {e}"))?;
    if validator.deepest() > jq::JQ_MAX_PARSING_DEPTH / 2
        && jq::jq_depth_fault_offset(s.as_bytes()).is_some()
    {
        anyhow::bail!("Invalid JSON: {s}: Exceeds depth limit for parsing");
    }
    // #2295: the checked materializer, not the bare panicking one -- `s` is
    // genuinely external text, and the depth guard has to be this call's
    // own rather than an incidental by-product of whatever validated it.
    json_bytes_to_owned_value_checked(s.as_bytes())
        .map_err(|e| anyhow::anyhow!("Invalid JSON: {s}: {e}"))
}

#[cfg(test)]
std::thread_local! {
    /// How many texts [`parse_json_value`] has parsed on this thread, for the tests that pin one
    /// parse of each `--argjson` text and `--jsonargs` word (#7881).
    static ARG_JSON_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The four bytes jq's lexer skips between tokens. Not `char::is_whitespace`, which also takes a
/// form feed, a vertical tab and the Unicode spaces that jq refuses (#5654).
pub(crate) fn is_json_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// `s` without the JSON whitespace at either end (#5654).
fn trim_json_whitespace(s: &str) -> &str {
    s.trim_matches(is_json_whitespace)
}

/// Parse a JSON stream (multiple JSON values) from a string. Backs both
/// `--slurpfile` and, more heavily, the crate's own default/primary JSON
/// document-input path (see the `evaluate_input_streaming` call site above, reached
/// on every ordinary `sjq`/`succinctly jq` invocation that isn't
/// `--seq`/`--raw-input`/`--input-dsv`).
///
/// Preserves number-literal source fidelity the same way `parse_json_value`
/// does for `--argjson` (#1058, extended here to `--slurpfile`, #1093):
/// `serde_json::Deserializer::byte_offset()` delimits each value's own
/// span within the stream, and [`json_bytes_to_owned_value_checked`]
/// materializes the real result from that span.
///
/// Doesn't *primarily* share span-finding with `find_json_values` (above,
/// #1163 follow-up question), despite both walking a byte string to
/// delimit consecutive JSON values: `find_json_values` is a permissive,
/// jq-compatible scanner (accepts a leading `.` as a number start, doesn't
/// reject trailing garbage) with no `serde_json` dependency at all, while
/// this function's own validation strictness is load-bearing for more than
/// just `--slurpfile`'s CLI-arg error message -- the main input path's
/// [`parse_json_stream_prefix`], which shares this function's accept-set
/// value by value, depends on rejecting everything the splitter would
/// reject, so `get_inputs`' span cross-check never diverges.
///
/// It *does* fall back to `find_json_values` on a `serde_json` failure,
/// though (#1243): real jq's own number parser tolerates a leading zero
/// (`007`) that strict JSON doesn't (#1094), and unlike `parse_json_value`,
/// which since #2052 states that leniency directly in
/// `validate::validate_jq_lenient`'s accept-set, this function also backs
/// plain `--slurp` on the crate's own *primary* document-input path, where
/// stripping leading zeros from a re-validated copy but still needing to
/// materialize spans from the *original* text hits the same
/// offset-doesn't-shrink-in-lockstep problem `find_json_values` was built
/// to solve for a single document already. `find_json_values` already
/// tolerates a leading zero on its own (`number_literal_end` has no
/// leading-zero rejection), so retrying through it instead, only on
/// failure, fixes the divergence without weakening the happy path's
/// validation: this function's accepted-input set only ever *grows* to
/// match `find_json_values`'s own (never shrinks below `serde_json`'s), so
/// the main input path's cross-check invariant above still holds -- it
/// still never diverges, just via equality now instead of strict subset.
/// A `--slurpfile` file or a data import's file (`import "d" as $d;`) read as jq reads it: its
/// bytes parsed as one stream of JSON values ([`parse_json_stream`]), the bytes of a string that
/// are not UTF-8 decoded as the main input's are (#7436, #7604).
///
/// A file it refuses is refused in the words of jq's parser for the first fault it meets, with
/// jq's line and column (#7769): `Unfinished JSON term at EOF at line 2, column 0`, where
/// `serde_json` and the splitter word the same faults their own way. jq's parser reads the bytes
/// as they are, so the model reads them too, past the byte-order mark jq skips: a byte that is not
/// UTF-8 is one column to it, where the decoded text holds three for its U+FFFD. Where the model
/// reads every value (a fault of succinctly's own, such as a nesting depth the materializer
/// refuses past jq's), the refusal keeps its own words.
///
/// A NUL outside a string is the model's `Invalid character` at the NUL (#7966), as on the main
/// input.
fn parse_json_file(bytes: &[u8]) -> Result<Vec<OwnedValue>> {
    let parsed = match core::str::from_utf8(bytes) {
        Ok(text) => parse_json_stream(text),
        Err(_) => parse_json_stream(
            &succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(bytes),
        ),
    };
    let error = match parsed {
        Ok(values) => return Ok(values),
        Err(error) => error,
    };
    let read = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if let Some(message) = jq::jq_stream_fault([read], 1, 0) {
        return Err(anyhow::anyhow!(message));
    }
    Err(error)
}

fn parse_json_stream(s: &str) -> Result<Vec<OwnedValue>> {
    // #5291: jq's parser skips a leading BOM before anything else, so whitespace ahead of one
    // leaves it standing, to be refused.
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    // Each `--slurpfile` file is an input of its own to jq, its lines counted from 1 (#5497).
    let (text, lead) = (
        s.as_bytes(),
        s.len() - s.trim_start_matches(is_json_whitespace).len(),
    );
    let s = trim_json_whitespace(s);
    if s.is_empty() {
        return Ok(vec![]);
    }

    let origin = Some(StreamOrigin::ALONE);
    match parse_json_stream_strict(s, origin, text, lead) {
        Ok(values) => Ok(values),
        Err(e) => {
            let bytes = s.as_bytes();
            // #7758: a text the strict pass refuses for an escape jq's parser refuses, or one whose
            // fallback below would accept it (a key that does not decode becomes its source
            // span), is refused in the words of jq's parser for the first fault it meets.
            if jq::jq_refused_escape_offset(bytes).is_some() {
                if let Some(message) = jq::jq_stream_fault([text], 1, 0) {
                    return Err(anyhow::anyhow!(message));
                }
            }
            match find_json_values(bytes) {
                Ok(spans) => spans
                    .into_iter()
                    .map(|(start, end)| {
                        stream_document_checked(&bytes[start..end], origin, text, lead + start)
                    })
                    // Wrapped rather than flattened, for the same reason as
                    // the sibling site in `parse_json_stream_strict`: the
                    // caller reports a document error in jq's channel at
                    // exit 5, and can only recognise it by type (#1194).
                    .collect::<core::result::Result<Vec<_>, _>>()
                    .map_err(|de| anyhow::Error::from(MalformedJsonError::new(de))),
                Err(_) => Err(e),
            }
        }
    }
}

/// [`parse_json_stream`] for a document input stream: every value before the
/// first malformed one, and that one's error, rather than all or nothing
/// (#2961).
///
/// Accepts exactly what [`parse_json_stream`] accepts value by value: the
/// strict pass first, and on its failure the same splitter-plus-checked-
/// materializer fallback. The only difference is what a failure keeps.
/// A splitter failure reads `Invalid JSON text`, the wording the lazy path
/// already reports for the same failure.
///
/// `origin` places `s` in jq's input for the depth limit's message, or is `None` for a stream
/// jq reads with no depth limit (`--stream`, #5497). `form` is what each document becomes.
fn parse_json_stream_prefix(
    s: &str,
    origin: Option<StreamOrigin<'_>>,
) -> (Vec<OwnedValue>, Option<EvalError>) {
    // The same trim as [`parse_json_stream`]'s (#5654), so the two accept the same text.
    let (text, lead) = (
        s.as_bytes(),
        s.len() - s.trim_start_matches(is_json_whitespace).len(),
    );
    let s = trim_json_whitespace(s);
    if s.is_empty() {
        return (vec![], None);
    }
    if let Ok(values) = parse_json_stream_strict(s, origin, text, lead) {
        return (values, None);
    }
    // #7758: the first escape jq's parser refuses. The strict pass refuses a text with one, and the
    // walk below stops at the document that holds it: a key that does not decode becomes its source
    // span, so that document would convert.
    let escape_fault = jq::jq_refused_escape_offset(s.as_bytes());
    // #5555: jq's parser names the first fault of the text, which can sit inside a value the
    // splitter delimits and the delimiter walk rejects, ahead of the one the splitter stopped at.
    // It reads the text as written: the newline after a bare token is part of its fault.
    let jq_fault = || {
        origin.and_then(|origin| {
            let (line, column) = origin.position(text, 0);
            jq::jq_stream_fault([origin.read.unwrap_or(text)], line, column)
        })
    };
    let bytes = s.as_bytes();
    let (spans, split_error) = split_json_values(bytes);
    let mut values = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        // #7758: jq stops at the document that holds the escape, whether or not it converts.
        if escape_fault.is_some_and(|at| end > at) {
            return match jq_fault() {
                Some(message) => (values, Some(EvalError::new(message))),
                None => (values, Some(EvalError::new("Invalid JSON text"))),
            };
        }
        match stream_document_checked(&bytes[start..end], origin, text, lead + start) {
            Ok(value) => values.push(value),
            Err(error) if error.is_decode_failure() => {
                return match jq_fault() {
                    Some(message) => (values, Some(EvalError::new(message))),
                    None => (values, Some(error)),
                };
            }
            // #6454: a fault the walk names in jq's own words (the depth limit) leaves jq's
            // parser where jq's model of it stops, which is not past the bytes jq drops.
            // #6465: the walk counts a depth refusal's column over the substituted text, jq over
            // the bytes it read, so where the two disagree on a depth refusal the model's is jq's.
            Err(error) => {
                let walked = error.to_string();
                return match jq_fault().filter(|message| {
                    *message == walked
                        || (jq::is_jq_depth_fault(message) && jq::is_jq_depth_fault(&walked))
                }) {
                    Some(message) => (values, Some(EvalError::new(message))),
                    None => (values, Some(error)),
                };
            }
        }
    }
    // #5497: jq meets its depth limit first when the refused bracket comes before the fault
    // the splitter stopped at.
    match split_error.map(|_| jq_fault()) {
        None => (values, None),
        Some(Some(message)) => (values, Some(EvalError::new(message))),
        Some(None) => (values, Some(EvalError::new("Invalid JSON text"))),
    }
}

/// The `serde_json`-validated core of [`parse_json_stream`], split out so
/// its own doc comment can describe the fallback wrapping it without also
/// re-explaining this half's mechanics inline.
///
/// `s` starts `lead` bytes into `text`, which `origin` places in jq's input (#5497). `form` is
/// what each document becomes.
fn parse_json_stream_strict(
    s: &str,
    origin: Option<StreamOrigin<'_>>,
    text: &[u8],
    lead: usize,
) -> Result<Vec<OwnedValue>> {
    // #6110: first the one-pass reader of plain RFC 8259 text, which is what a stream almost
    // always holds. It builds each value as the route below does and declines anything else
    // (a leniency, a repeated key, a lone surrogate, nesting past 64, an error), in which case
    // its values are dropped and that route runs over the whole text, so every message and
    // position stays its own.
    if let Some(values) = jq::parse_plain_stream(s) {
        return Ok(values);
    }
    // #7758: serde's `IgnoredAny` reads a `\u` escape without looking at the code it names, and a
    // key that does not decode becomes its source span, so a text with an escape jq's parser
    // refuses (a high surrogate with no low one after it) would pass. The one-pass reader declines
    // every such text, so only one it declined is searched, and the callers' fallbacks word it.
    if jq::jq_refused_escape_offset(s.as_bytes()).is_some() {
        anyhow::bail!("Invalid JSON text: an escape jq refuses");
    }
    parse_json_stream_serde(s, origin, text, lead)
}

/// [`parse_json_stream_strict`]'s route for everything the one-pass reader declines (#6110): the
/// `serde_json` validation and the materializer, which also decides every error.
fn parse_json_stream_serde(
    s: &str,
    origin: Option<StreamOrigin<'_>>,
    text: &[u8],
    lead: usize,
) -> Result<Vec<OwnedValue>> {
    // Validate the whole stream via `serde_json::Deserializer` (for its own error message and its
    // rejection of anything that isn't valid, whitespace-or-self-delineated-separated JSON) --
    // but build nothing from it: the value is discarded, and the real result is materialized from
    // the same byte span instead, via this crate's own fidelity-preserving semi-indexer (#1058's
    // fix for `--argjson`, extended here to `--slurpfile`, #1093). `byte_offset()` gives each
    // value's own end position after a successful `.next()`; its start is the first
    // non-whitespace byte after the previous value's end -- JSON ASCII whitespace specifically
    // (`is_ascii_whitespace`, matching `find_json_values`'s own convention below, not Rust's
    // broader Unicode `char::is_whitespace`), since that's the same set `serde_json`'s own
    // separator-skipping recognizes between stream values.
    //
    // #5608: the validation target is `IgnoredAny`, not `Value`. That is the same trade
    // `parse_json_value` records for #1095 (`Value` was chosen there to reject a
    // magnitude-overflowing literal, a rejection the materializer made unnecessary and jq never
    // made), and it changes two things on this route, neither of them visible in the output
    // (`strict_stream_route_agrees_with_the_checked_route_5608` pins both):
    //
    // - what the pass accepts: a number outside `f64` (`1e999`) and a lone trailing surrogate
    //   escape, which `Value` refused and sent to the fallback below, are taken here, and
    //   materialize to the same values the fallback built;
    // - how deep it goes: `IgnoredAny` skips a value iteratively and has no recursion limit, so
    //   the nesting ceiling is the materializer's own, not `serde_json`'s 128 levels.
    //
    // The delimiters of a span it accepts are in place by construction, so the materializer does
    // not walk them again ([`Delimiters::SerdeValidated`]); the fallback's spans, which it has
    // not seen, do.
    let mut values = Vec::new();
    let mut deserializer =
        serde_json::Deserializer::from_str(s).into_iter::<serde::de::IgnoredAny>();
    let mut prev_end = 0;
    let bytes = s.as_bytes();

    while let Some(result) = deserializer.next() {
        result.context("Invalid JSON in stream")?;
        let end = deserializer.byte_offset();
        let start = bytes[prev_end..end]
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .map_or(prev_end, |offset| prev_end + offset);
        values.push(
            // Wrapped, not flattened to an `anyhow!` string: this is a data
            // error about the document, so the caller has to be able to tell
            // it apart from an I/O failure and report it in jq's own channel
            // at exit 5. Flattening lost that, and the run exited 1 with an
            // `Error:` prefix jq never prints (#1194).
            //
            // #2295: the checked materializer, whose own nesting check is
            // this call's guard rather than an incidental by-product of
            // whatever validated the text -- and since #5608 it is the only
            // one: `IgnoredAny` has no recursion limit to lean on.
            stream_document_validated(&bytes[start..end], origin, text, lead + start)
                .map_err(|e| anyhow::Error::from(MalformedJsonError::new(e)))?,
        );
        prev_end = end;
    }

    Ok(values)
}

/// Build the values (and, when `!slurp`, one `(source, line)` location per
/// value) for `--seq` input across the whole file list at once (#1571).
///
/// Concatenates every file's raw bytes, in order, and materializes the
/// value ranges the reader's single raw-byte walk found over that same
/// concatenation (`jq_seq_reader::SeqStreamWalk::values`, #3247) -- matching real
/// jq's own `-s` reader, which treats the entire multi-file input as one
/// continuous RFC 7464 byte stream and doesn't stop scanning a record at a
/// file boundary. The reader's own EOF-location rule
/// (`jq_seq_reader::SeqStreamWalk::slurp_position_lost`) walks the same
/// full stream for the same reason: it can only ever see genuine
/// end-of-input, never a false EOF at some earlier file's own end -- no
/// separate per-file special-casing needed for that interaction.
///
/// `!slurp` locations come from the same walk, one per value
/// (`jq_seq_reader::SeqStreamWalk::locations`, #3250): the file and line
/// jq's reader stood at when it *yielded* the value, not the file holding
/// its end offset. A value dropped by the materializer drops its location
/// with it, since both are looked up by the value's index.
fn build_seq_values(
    // The raw sources, before any UTF-8 substitution (#3247).
    raw_sources: &[(Option<usize>, Vec<u8>)],
    // `jq_seq_reader::SeqStreamWalk::values` for these same sources: raw
    // offsets into their concatenation.
    ranges: &[(usize, usize)],
    // `jq_seq_reader::SeqStreamWalk::locations`, parallel to `ranges`: each
    // value's `(source index, line)` as jq reports it (#3250).
    value_locations: &[(usize, usize)],
    locations: &mut InputLocations,
    slurp: bool,
) -> Vec<OwnedValue> {
    // One source (stdin, or a single file) is borrowed as is; only a
    // multi-file stream, whose records can span a boundary, is copied into
    // one buffer.
    let combined: std::borrow::Cow<'_, [u8]> = match raw_sources {
        [(_, only)] => std::borrow::Cow::Borrowed(only),
        _ => {
            let mut all = Vec::with_capacity(raw_sources.iter().map(|(_, raw)| raw.len()).sum());
            for (_, raw) in raw_sources {
                all.extend_from_slice(raw);
            }
            std::borrow::Cow::Owned(all)
        }
    };
    let parsed = seq_values_with_indices(&combined, ranges);

    if !slurp {
        debug_assert_eq!(
            value_locations.len(),
            ranges.len(),
            "one location per value"
        );
        for &(_, index) in &parsed {
            let (source, line) = value_locations[index];
            locations.push(raw_sources[source].0.unwrap_or(0), line);
        }
    }

    parsed.into_iter().map(|(v, _)| v).collect()
}

/// Build the values and one `(source, line)` location per value for
/// raw-input (`-R`) mode across the whole file list at once (#1809).
///
/// Concatenates the files like [`build_seq_values`] and maps each line's
/// end offset back to a file and line with [`remap_ends_to_locations`]
/// (`--seq` no longer does: its locations come from where jq's reader
/// yielded each value, #3250): real jq's `-R` reader treats multiple files as one
/// continuous byte stream for line-splitting too -- confirmed live against
/// jq 1.7.1 that a file's own unterminated trailing line joins with the
/// next file's first line, the same way `--seq` joins a boundary-split
/// record. This can't reuse the `--seq` reader itself
/// (RS-delimited/JSON-shaped, not newline-shaped), so it does its own `\n`
/// scan to find each line's byte range instead.
///
/// Splits on `\n` matching [`str::lines`]'s own rule that a trailing `\n`
/// does not open an extra empty final line, but -- unlike `str::lines()`
/// -- keeps a trailing `\r` as part of each line's content rather than
/// stripping it: real jq's `-R` reader never strips `\r` either (confirmed
/// live: `printf 'abc\r\n' | jq -R -c '.'` => `"abc\r"`, not `"abc"`). This
/// needs its own scan rather than calling `str::lines()` regardless, since
/// that discards the byte offsets this needs for the remap.
///
/// Attributing each line's *end* offset to a file via
/// `remap_ends_to_locations` also fixes a real jq 1.7.1 line-number quirk
/// single-file `-R` already had wrong: a final line with no trailing `\n`
/// reports the *previous* completed line's number, not one past it
/// (confirmed live: `printf 'abc\ndef' | jq -R -c '., input_line_number'`
/// reports `1` for both lines, not `1` then `2`) -- no test previously
/// covered this, since every existing `-R` fixture's lines were all
/// `\n`-terminated.
///
/// Never called under `--slurp`: `-R -s` without `--input-dsv` returns
/// early above this point, and `-R -s --input-dsv` takes the per-file DSV
/// branch instead (DSV is checked first in that loop's `if`/`else`), so
/// `args.raw_input && args.input_dsv.is_none()` -- this function's own
/// call-site guard -- can only be reached with `slurp == false`.
fn build_raw_input_values(
    raw_inputs: &[(Option<usize>, String)],
    locations: &mut InputLocations,
) -> Vec<OwnedValue> {
    let (combined, file_ends) = concat_with_file_ends(raw_inputs);

    // ((content start, content end), line's own attribution-end offset --
    // the `\n`'s own position, or `combined.len()` for a final unterminated
    // line).
    let mut lines: Vec<((usize, usize), usize)> = Vec::new();
    let bytes = combined.as_bytes();
    let mut start = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            lines.push(((start, idx), idx));
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        lines.push(((start, bytes.len()), bytes.len()));
    }

    remap_ends_to_locations(
        lines.iter().map(|&(_, end)| end),
        raw_inputs,
        &file_ends,
        locations,
    );

    lines
        .into_iter()
        .map(|((content_start, content_end), _)| {
            OwnedValue::String(combined[content_start..content_end].to_string().into())
        })
        .collect()
}

/// Concatenate every file's decoded content, in order, into one string,
/// with `jq_seq_reader::source_ends` for it -- [`build_raw_input_values`]'s
/// view of the whole multi-file input as one continuous stream of lines.
fn concat_with_file_ends(raw_inputs: &[(Option<usize>, String)]) -> (String, Vec<usize>) {
    let combined: String = raw_inputs.iter().map(|(_, raw)| raw.as_str()).collect();
    (combined, crate::cli::jq_seq_reader::source_ends(raw_inputs))
}

/// Map each `end` offset in `ends` (non-decreasing, an exclusive position
/// within the `combined` stream `file_ends` was built from -- see
/// [`concat_with_file_ends`]) to its owning file and file-local line
/// number, pushing one `(source, line)` location per `end` onto
/// `locations` in the same order. [`build_raw_input_values`]'s (`-R`) only:
/// `--seq` names a value from where jq's reader yielded it instead
/// (`jq_seq_reader::value_locations`, #3250), which this end-offset rule
/// gets wrong for a value ending at a file's end.
///
/// A value/line ending *exactly* at a file boundary is attributed to the
/// file *starting* there, not the file ending there: `partition_point`'s
/// `fe <= end` predicate (not `fe < end`) is what makes that call, since
/// `file_ends[i]` is both file `i`'s own exclusive end and file `i+1`'s
/// start offset -- an `end` equal to that offset means the byte the
/// line's own trailing delimiter occupies is the *first* byte of
/// file `i+1`, not the last byte of file `i`. Getting this wrong (an
/// earlier version of both callers used `fe < end`) misattributes the
/// line/record to the wrong file entirely whenever a file's sole content is
/// the delimiter that terminates the *previous* file's unterminated
/// trailing content -- confirmed live against jq 1.7.1 in exactly that
/// degenerate case (three files `"abc"`, `"\n"`, `"def\n"`): both the
/// reported line number and the `error(...)` location moved to the correct
/// (second) file once fixed, matching jq exactly; before the fix both
/// pointed at the first file instead.
///
/// `current` caches the one [`LineCounter`] in use, replaced only when
/// `partition_point` reports a new file index -- since `end` values are
/// non-decreasing, that index is too, so this never backtracks to a file
/// already passed.
fn remap_ends_to_locations<S: AsRef<[u8]>>(
    ends: impl Iterator<Item = usize>,
    raw_inputs: &[(Option<usize>, S)],
    file_ends: &[usize],
    locations: &mut InputLocations,
) {
    let mut current: Option<(usize, LineCounter<'_>)> = None;
    for end in ends {
        let file_idx = file_ends
            .partition_point(|&fe| fe <= end)
            .min(file_ends.len().saturating_sub(1));
        if current.as_ref().map(|(idx, _)| *idx) != Some(file_idx) {
            current = Some((file_idx, LineCounter::new(raw_inputs[file_idx].1.as_ref())));
        }
        let file_start = if file_idx == 0 {
            0
        } else {
            file_ends[file_idx - 1]
        };
        let src = raw_inputs[file_idx].0.unwrap_or(0);
        let line = current
            .as_mut()
            .expect("just set above")
            .1
            .advance_to(end.saturating_sub(file_start));
        locations.push(src, line);
    }
}

/// Materialize the `--seq` values [`jq_seq_reader::walk_stream`] found:
/// each `(start, end)` range is raw offsets into `combined`, the
/// concatenated raw sources, and comes back paired with its index in
/// `ranges`, which is also its index in the walk's locations.
///
/// The reader already checked every value's grammar, so this only
/// decodes; `json_bytes_to_owned_value_checked` stays as defense in depth
/// (#2295). It keeps number-literal source fidelity (#1058/#1093), jq's
/// leading-zero tolerance (`007e5`, #1243), and an `f64`-overflowing
/// literal (`1e400` -> `1E+400`, #1267), all pinned by this module's
/// tests.
///
/// UTF-8 substitution happens here, per value, and only when the stream
/// has invalid UTF-8 at all (#3247). A value the reader accepted has
/// invalid bytes only inside its strings, and the substitution is scoped
/// per string (#1743), so this is what substituting the whole document
/// would have given -- without rewriting the bytes between values that the
/// reader decides on.
///
/// [`jq_seq_reader::walk_stream`]: crate::cli::jq_seq_reader::walk_stream
fn seq_values_with_indices(combined: &[u8], ranges: &[(usize, usize)]) -> Vec<(OwnedValue, usize)> {
    let first_invalid = first_invalid_utf8(combined);
    ranges
        .iter()
        .enumerate()
        .filter_map(|(index, &(start, end))| {
            seq_record_value(combined, first_invalid, start, end).map(|value| (value, index))
        })
        .collect()
}

/// Where the first invalid UTF-8 byte of a `--seq` stream is, `usize::MAX` for a valid one.
/// One pass over the whole stream: almost every stream is valid, and then no record needs a
/// check of its own; otherwise only a record reaching past it can hold one.
fn first_invalid_utf8(combined: &[u8]) -> usize {
    succinctly::text::utf8::validate_utf8(combined)
        .err()
        .map_or(usize::MAX, |e| e.offset)
}

/// The value of the record at `start..end` of the `--seq` stream `combined`, for
/// [`seq_values_with_indices`] and [`LazySeqInputs`] (#6500), which must agree on every record.
/// `first_invalid` is [`first_invalid_utf8`] of the stream. `None` for a record the checked
/// materializer refuses, which both routes drop.
fn seq_record_value(
    combined: &[u8],
    first_invalid: usize,
    start: usize,
    end: usize,
) -> Option<OwnedValue> {
    let raw = &combined[start..end];
    let substituted;
    let bytes = if end <= first_invalid || succinctly::text::utf8::validate_utf8(raw).is_ok() {
        raw
    } else {
        substituted = succinctly::jq::utf8_document::substitute_invalid_utf8_jq_document(raw);
        substituted.as_bytes()
    };
    seq_record_plain_value(bytes).or_else(|| seq_record_general_value(bytes))
}

/// A record of plain RFC 8259 text read in one pass (#6620), where [`seq_record_general_value`]
/// indexes the record, walks it twice (its delimiters, then its conversion) and builds it from the
/// cursor: 52% of a 100 MB `--seq` stream with one truncated record (Apple M5), whose records all
/// take this route. `None` for anything the one-pass reader does not take (the leniencies jq has,
/// a repeated key, a depth past 128 levels, any grammar error), which the general route decides
/// exactly as it did.
fn seq_record_plain_value(bytes: &[u8]) -> Option<OwnedValue> {
    succinctly::jq::parse_plain(std::str::from_utf8(bytes).ok()?)
}

/// The record read by the checked materializer: the route every record took before #6620, and
/// still the one that decides each record the one-pass reader declines (jq's leniencies such as
/// `nan` and leading zeros, a repeated key, nesting past 128 levels, a grammar error). Not
/// redundant: without it those records would be dropped.
fn seq_record_general_value(bytes: &[u8]) -> Option<OwnedValue> {
    // #2295: it also holds the record to the nesting ceiling and the grammar, which the walk has
    // already checked and which this keeps as defense in depth.
    json_bytes_to_owned_value_checked(bytes).ok()
}

/// Real jq's own stderr warning ("`jq: ignoring parse error: ...`") for a
/// `--seq` (RFC 7464) input with no RS byte anywhere at all -- one of
/// jq's several message templates for a dropped malformed record; see
/// `get_inputs`'s own call site for which combinations must never reach
/// this at all (`-R`, DSV, `-n` + a forced real read). `None` if `raw_bytes`
/// contains an RS byte anywhere (a different, unimplemented set of
/// templates applies then -- #1723) or is fully empty of any source.
///
/// A single pass over every source's bytes, bailing out the moment an RS
/// byte is seen, rather than one pass to check for an RS byte and a
/// second to count line/column -- the two were separate passes over the
/// identical bytes in an earlier version of this function, found by
/// review. Operates on raw bytes, not `--seq`'s later UTF-8-decoded
/// `String`s: an invalid byte becomes a 3-byte U+FFFD once
/// `substitute_invalid_utf8_jq_style` (#1617) runs, which would overcount
/// the column real jq counts against the *original* stream.
///
/// A leading UTF-8 BOM is stripped before counting, matching real jq
/// (oracle-verified: `printf '\xef\xbb\xbf1 2' | jq --seq '.'` reports
/// column 3, not 6) -- tracked via `bytes_seen_before_this_source == 0`,
/// not "is this the first element of `raw_bytes`": an earlier version
/// used the latter and silently failed to strip a BOM that lived in the
/// first *non-empty* source when preceded by an empty one (found by
/// review, oracle-verified: `jq --seq -c '.' empty.txt bom.txt` strips
/// the BOM in the second file, since real jq treats every source as one
/// continuous stream).
///
/// Every byte is counted and searched for an RS, a NUL and what follows it in an
/// `fgets` chunk with no newline included: jq 1.7.1 measured such a chunk by
/// `strlen`, so `ab\0cd` reported column 2, which the reader does not reproduce
/// (#7966), and reports column 5 as jq 1.8.2 does. jq's BOM detection consumes a
/// *partial*, never-completed `EF`/`EF BB` prefix too, not just a full 3-byte
/// match (`jq_seq_reader::bom_prefix`).
fn seq_no_rs_byte_warning(raw_bytes: &[(Option<usize>, Vec<u8>)]) -> Option<String> {
    let (line, column) = seq_no_rs_byte_position(raw_bytes)?;
    Some(crate::cli::jq_seq_reader::ignored_parse_error(&format!(
        "Unfinished abandoned text at EOF at line {line}, column {column}"
    )))
}

/// The `(line, column)` of the end of a `--seq` stream with no RS byte anywhere, which is where
/// jq's `Unfinished abandoned text at EOF` is reported (#1525); `None` when an RS byte exists or
/// there is no source at all. [`seq_no_rs_byte_warning`] words it as the warning a non-`-n` run
/// prints; `-n` with `input`/`inputs` raises it as an error instead (#5636).
fn seq_no_rs_byte_position(raw_bytes: &[(Option<usize>, Vec<u8>)]) -> Option<(usize, usize)> {
    if raw_bytes.is_empty() {
        return None;
    }
    // A *malformed* BOM is the one case where "no RS byte anywhere" does not imply #1525's
    // template: it costs jq a `parser_reset` that leaves the parser reading rather than waiting
    // for an RS, so the reader owns that case (#1723); the scan says so as it says it met an RS.
    // Each source is fed whole: jq starts a read at each file's start. #7260: one definition with
    // the windowed route's scan.
    let mut scan = crate::cli::jq_seq_reader::NoRsScan::default();
    for (_, raw) in raw_bytes {
        scan.feed(raw, true)?;
    }
    Some(scan.position())
}

mod dsv_input;
use dsv_input::*;

/// Evaluate the expression against an input value, handing each output to
/// `on_value` the moment the evaluator produces it (#1653).
///
/// Replaced the eager `evaluate_input`, which collected a whole input's
/// results into a `Vec` and returned them for the caller to write
/// afterwards; once every call site streamed, that function had no callers
/// left and was removed rather than kept as a second, divergent copy of the
/// same per-variant materialization.
///
/// Real jq is a lazy generator, so a filter that writes to stdout *and*
/// triggers a stderr side effect (`debug`, `stderr`, `halt_error`) or raises
/// mid-stream interleaves the two in real time. Collecting first cannot
/// reproduce that ordering however the writes are buffered -- every stderr
/// write has already happened before the first stdout write runs -- which is
/// why `--unbuffered`'s per-write `flush()` alone never fixed it.
///
/// `on_value` is handed the same `&mut ErrorSink` this function holds, rather
/// than capturing it: the writer needs it for `route_write_error`, and the
/// borrow checker cannot see that the two uses never overlap in time.
///
/// `on_value` returns `false` to stop the generator (a write error the caller
/// is already reporting). An uncaught error is reported to `sink` and yields
/// no values, so evaluation continues with the next input the way jq does and
/// `sink` drives the exit code (#355) -- but it is reported *after* the
/// outputs that preceded it have been written, which is what makes
/// `1, error("x"), 3` print `1` before its diagnostic like jq.
///
/// The filter `.` is answered without a cursor at all (#5624): the input is handed on as it is,
/// so there is no bridge document to materialize from. Everything below describes the other
/// programs, which are evaluated against one.
///
/// A per-item materialization failure (`materialize_stream_item`'s
/// `sink.materialize` calls) is defense-in-depth rather than reachable in
/// practice: `cursor` is always rooted in `input.to_json_input_bridge()`/
/// `input.to_json_jq_preserve()` (#2852), a fresh serialization of an
/// already-decoded `OwnedValue` -- a Rust `String`, which by construction
/// cannot hold an undecodable byte sequence, and whose escapes this crate's
/// own serializer writes. Same argument `eval_generic.rs`'s
/// textually-similar bridge relies on (search "defense-in-depth" there).
/// Kept as a reported diagnostic rather than an `unwrap()` so a real
/// failure, if that invariant is ever violated, surfaces as an ordinary
/// `EvalError` instead of a panic.
enum InputDoc {
    /// `--preserve-input`: text carries no bridge token, indexed like any
    /// ordinary document.
    Preserve(String, JsonIndex),
    /// The reindex bridge's own text, paired with its flagged index
    /// (`OwnedValue::input_bridge_doc`).
    Bridge(succinctly::jq::ReindexedDoc),
}

impl InputDoc {
    fn root(&self) -> JsonCursor<'_> {
        match self {
            Self::Preserve(text, index) => index.root(text.as_bytes()),
            Self::Bridge(doc) => doc.root(),
        }
    }
}

/// The bridge document of an owned input (see [`InputDoc::Bridge`]); the one place it is built, so
/// a test can count the inputs that needed one (#5624). An error for an input whose text no index
/// can hold (#7425).
fn bridge_doc_of(
    input: &OwnedValue,
) -> core::result::Result<succinctly::jq::ReindexedDoc, EvalError> {
    #[cfg(test)]
    bridge_docs::bump();
    input.try_input_bridge_doc()
}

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

/// `generic_to_owned_checked`'s nesting ceiling ([`check_nesting_depth`]) applied to a value that is
/// handed on without being converted (#5624): every container level is held to it, and the walk stops at
/// the first level that is not, so a deeper value costs no more than the ceiling. A scalar is held to
/// nothing (#6631): it recurses no deeper, and the ceiling counts containers.
fn check_output_nesting(value: &OwnedValue, depth: usize) -> core::result::Result<(), EvalError> {
    match value {
        OwnedValue::Array(items) => {
            check_nesting_depth(depth)?;
            items
                .iter()
                .try_for_each(|item| check_output_nesting(item, depth + 1))
        }
        OwnedValue::Object(fields) => {
            check_nesting_depth(depth)?;
            fields
                .values()
                .try_for_each(|item| check_output_nesting(item, depth + 1))
        }
        _ => Ok(()),
    }
}

/// Whether `expr` is the filter `.` -- on its own, in parentheses, or as every stage of a pipe --
/// whose answer is its input unchanged (#5624).
fn is_identity_filter(expr: &jq::Expr) -> bool {
    match expr {
        jq::Expr::Identity => true,
        jq::Expr::Paren(inner) => is_identity_filter(inner),
        jq::Expr::Pipe(stages) => {
            !stages.as_slice().is_empty() && stages.as_slice().iter().all(is_identity_filter)
        }
        _ => false,
    }
}

#[cfg(test)]
fn evaluate_input_streaming(
    input: &OwnedValue,
    expr: &jq::Expr,
    _context: &EvalContext,
    at: &ErrorAt<'_>,
    sink: &mut ErrorSink,
    output_config: &OutputConfig,
    on_value: &mut dyn FnMut(&mut ErrorSink, OwnedValue) -> Result<bool>,
) -> Result<()> {
    evaluate_input_streaming_via(
        input,
        expr,
        _context,
        at,
        sink,
        output_config,
        OwnedRoute::Off,
        on_value,
    )
    .map(|_| ())
}

/// Runs `expr` over a document no [`JsonIndex`] can hold (#7425), read into a tree by
/// [`unindexable_document_value`] and evaluated where it is, as the owned evaluator evaluates a
/// `--stream` event; a document that reader refuses is reported to `sink` as the lazy route
/// reports a malformed one, which words it as jq's parser does.
fn evaluate_unindexable_document(
    bytes: &[u8],
    expr: &jq::Expr,
    context: &EvalContext,
    at: &ErrorAt<'_>,
    sink: &mut ErrorSink,
    output_config: &OutputConfig,
    on_value: &mut dyn FnMut(&mut ErrorSink, OwnedValue) -> Result<bool>,
) -> Result<()> {
    match unindexable_document_value(bytes) {
        Ok(value) => evaluate_input_streaming_via(
            &value,
            expr,
            context,
            at,
            sink,
            output_config,
            OwnedRoute::Always,
            on_value,
        )
        .map(|_| ()),
        Err(error) => {
            sink.report(DiagStyle::Jq, &error, &at.resolve());
            Ok(())
        }
    }
}

/// The route `run_jq` gives an input that is already a tree (#5681, #5764): a
/// `--stream` event or a `-R` line (`events`, `raw_line`) always reads it where it is; the array
/// `--stream -s` slurps (`slurped_stream_array`) does so only for a program the owned evaluator
/// answers without re-indexing, as does a `--seq` record the queue converted (#6620,
/// `where_answered`: the caller's [`DoorMemory`] still has the door open); anything else is
/// written out and read through its own index.
fn owned_route_for(events: bool, raw_line: bool, where_answered: bool) -> OwnedRoute {
    if events || raw_line {
        OwnedRoute::Always
    } else if where_answered {
        OwnedRoute::WhereAnswered
    } else {
        OwnedRoute::Off
    }
}

/// The route of a record the main loop pops off the input queue (#5498, #6620): a `--stream` event
/// is read where it is, a `--seq` record that is not slurped is too for a program the owned
/// evaluator answers (while `door` has not seen enough declines to close, [`DoorMemory`]), and
/// anything else reads its own index.
fn queue_record_route(args: &JqCommand, door: &DoorMemory) -> OwnedRoute {
    // #7567: a `--stream-errors` event is one too (it takes the slot a `-R` line takes in the
    // document loop, which is `false` here). Written out and indexed, each event cost its path's
    // length, so the closes of a document nested `n` deep cost `O(n^2)`.
    owned_route_for(
        args.stream,
        args.stream_errors,
        args.seq && !args.slurp && door.is_open(),
    )
}

/// [`evaluate_input_streaming_via`] for a record the main loop popped off the input queue, over
/// the route [`queue_record_route`] picks, with the outcome counted by `door` (#6620).
#[allow(clippy::too_many_arguments)]
fn evaluate_queue_record(
    args: &JqCommand,
    door: &mut DoorMemory,
    input: &OwnedValue,
    expr: &jq::Expr,
    context: &EvalContext,
    at: &ErrorAt<'_>,
    sink: &mut ErrorSink,
    output_config: &OutputConfig,
    on_value: &mut dyn FnMut(&mut ErrorSink, OwnedValue) -> Result<bool>,
) -> Result<()> {
    let outcome = evaluate_input_streaming_via(
        input,
        expr,
        context,
        at,
        sink,
        output_config,
        queue_record_route(args, door),
        on_value,
    )?;
    door.note(outcome);
    Ok(())
}

/// How [`evaluate_input_streaming_via`] reads an input that is already a tree.
#[derive(Clone, Copy, PartialEq)]
enum OwnedRoute {
    /// Written out as JSON, indexed and read through its cursor.
    Off,
    /// Evaluated where it is (#5681), re-indexing only the stages the owned evaluator declines.
    Always,
    /// [`Self::Always`] for a program the owned evaluator answers without re-indexing, and
    /// [`Self::Off`] for any other (#5764).
    WhereAnswered,
}

/// What [`evaluate_input_streaming_via`] did with the owned door for one input (#6620).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DoorOutcome {
    /// The door was not asked: the route is not [`OwnedRoute::WhereAnswered`], or the program was
    /// answered before any route (`.`, `--preserve-input`).
    NotAsked,
    /// [`OwnedRoute::WhereAnswered`] evaluated the program.
    Answered,
    /// [`OwnedRoute::WhereAnswered`] found no door for the program, and the input was read through
    /// its own index.
    Declined,
}

/// How many records in a row [`OwnedRoute::WhereAnswered`] may decline before a stream stops
/// asking for a while (#6620).
const DOOR_DECLINES_BEFORE_CLOSING: u8 = 4;
/// How many records the door stays closed for the first time, and at most (it doubles each time
/// the record that follows is declined too).
const DOOR_FIRST_CLOSE: u32 = 64;
const DOOR_LONGEST_CLOSE: u32 = 1 << 16;

/// What a stream that reads its records one at a time remembers of [`OwnedRoute::WhereAnswered`]
/// (#6620).
///
/// A program the owned evaluator's doors do not answer is declined by the records it declines, and
/// each decline costs the doors' look at the record: 2-6% of a `--seq` run's time on a 7950X and
/// an M4 Pro (`[.id,.name]`, `keys`). A run of declines closes the door for a stretch of records,
/// which read through their own index as they did before the door; the record that follows the
/// stretch asks again, and a decline of it closes the door for twice as long, up to
/// [`DOOR_LONGEST_CLOSE`]. A record the door answers ends the run and the backoff, so a stream
/// whose records the program answers in some shapes and declines in others (`if type == "array"
/// then .[0] else keys end`) gets the door back when its records change shape, and one that never
/// is answered asks about once in 65,536 records. Closing is only a choice of route: both routes
/// print the same.
#[derive(Default)]
struct DoorMemory {
    declined_in_a_row: u8,
    /// Records still to read without asking; the door is open at 0.
    closed_for: u32,
    /// How long the door closes for next time (0 reads as [`DOOR_FIRST_CLOSE`]).
    next_close: u32,
}

impl DoorMemory {
    fn is_open(&self) -> bool {
        self.closed_for == 0
    }

    /// Counts the record just evaluated, which [`Self::is_open`] decided the route of.
    fn note(&mut self, outcome: DoorOutcome) {
        match outcome {
            DoorOutcome::NotAsked => self.closed_for = self.closed_for.saturating_sub(1),
            DoorOutcome::Answered => {
                self.declined_in_a_row = 0;
                self.next_close = DOOR_FIRST_CLOSE;
            }
            DoorOutcome::Declined => {
                self.declined_in_a_row += 1;
                if self.declined_in_a_row >= DOOR_DECLINES_BEFORE_CLOSING {
                    self.closed_for = self.next_close.max(DOOR_FIRST_CLOSE);
                    self.next_close = (self.closed_for * 2).min(DOOR_LONGEST_CLOSE);
                    // The record that asks again is declined or not on its own.
                    self.declined_in_a_row = DOOR_DECLINES_BEFORE_CLOSING - 1;
                }
            }
        }
    }
}

/// Evaluates `expr` over one input that is already a tree and hands each answer to `on_value`.
/// Returns what it did with the owned door (#6620), which the caller's [`DoorMemory`] counts.
#[allow(clippy::too_many_arguments)]
fn evaluate_input_streaming_via(
    input: &OwnedValue,
    expr: &jq::Expr,
    _context: &EvalContext,
    at: &ErrorAt<'_>,
    sink: &mut ErrorSink,
    output_config: &OutputConfig,
    owned_route: OwnedRoute,
    on_value: &mut dyn FnMut(&mut ErrorSink, OwnedValue) -> Result<bool>,
) -> Result<DoorOutcome> {
    // #2852: `to_json()` always reformats a `NumberLiteral` to jq's own
    // spelling -- before this, every call site here reindexed through it
    // unconditionally, silently reformatting this one input value's own
    // numbers regardless of `--preserve-input` (a document read via the
    // `input`/`inputs` builtin themselves was unaffected, since those
    // resolve from an already-materialized queue that never reaches this
    // function or either `to_json` variant).
    //
    // #2874: the *choice* now reads off the one convention value rather than
    // an independent bool. The `to_json*` family itself deliberately stays
    // outside a `JsonConvention`-keyed mapping: `to_json_at_depth` hardcodes
    // jq's escape table for all three of its callers, so `to_json_yq` is
    // "`Preserve` numbers + *jq* escaping", and keying the family on the
    // enum would assert an equivalence that does not hold. See
    // `OwnedValue::to_json_yq`'s own doc comment.
    //
    // #2877: `to_json_input_bridge`, not `to_json` -- a document `nan`/
    // `Infinity` is a bare non-finite `Float` here, and the printer's
    // `null`/`DBL_MAX` substitutions would re-read as a real `null` and a
    // finite literal. The bridge variant writes the reindex tokens the
    // reparse already decodes. The `--preserve-input` arm keeps
    // `to_json_jq_preserve` (see that variant's doc comment for why).
    //
    // #3034: only the bridge variant's text is indexed as bridge text
    // (`JsonIndex::build_reindex`), the one index its tokens decode under.
    // `to_json_jq_preserve` writes no token, so its text is indexed like any
    // document. `input_bridge_doc` pairs the bridge text with its flagged
    // index (`OwnedValue::input_bridge_doc`'s own doc comment) so this site
    // can't forget the flag the way a hand-rolled `to_json_input_bridge` +
    // `JsonIndex::build_reindex` pair could.
    let preserve = output_config.convention.preserves_source_values();
    // #5624: the filter `.` answers its input, so there is nothing to evaluate -- writing the value
    // out, indexing the text and converting the cursor's answer back (about 9,000 instructions for
    // a 35-byte `--stream` event) only to hand the same value on. `--preserve-input` writes its own
    // text and keeps the route.
    if !preserve && is_identity_filter(expr) {
        // The two gates every output here goes through (see below), applied to the value itself:
        // the nesting ceiling `materialize_stream_item`'s checked conversion holds an answer to,
        // which a value that is never converted would otherwise skip (a `--seq -s` record of 256
        // empty arrays is 257 levels with the slurp wrapper, and is refused), then the tree depth.
        if let Err(e) = check_output_nesting(input, 0).and_then(|()| input.check_tree_depth()) {
            sink.report(DiagStyle::Jq, &e, &at.resolve());
            return Ok(DoorOutcome::NotAsked);
        }
        on_value(sink, input.clone())?;
        return Ok(DoorOutcome::NotAsked);
    }
    let mut write_err: Option<anyhow::Error> = None;
    // What `OwnedRoute::WhereAnswered` did (#6620).
    let outcome = std::cell::Cell::new(DoorOutcome::NotAsked);
    // Hands one answer to the writer: `None` is nothing to write (genuinely no value, or a failure
    // or halt the caller stops the generator on). No depth gate: this runner writes under jq's
    // conventions, whose writers print what lies past jq's print depth as `<skipped: too deep>`, so
    // a value built past the tree ceiling is printed as jq prints it and never refused here (#5554).
    let mut deliver = |sink: &mut ErrorSink, item: Option<OwnedValue>| -> bool {
        match item {
            None => true,
            Some(v) => match on_value(sink, v) {
                Ok(keep_going) => keep_going,
                Err(e) => {
                    write_err = Some(e);
                    false
                }
            },
        }
    };
    // The evaluator asserts `MAX_VALUE_TREE_DEPTH` where it splices a built
    // value back into the AST (`last(f)`, `+=`, `//=`) or renders one for
    // `error(...)`, with no `Result` to thread that through (#5526). Caught
    // here, like the lazy route's nets, as the ordinary error exit-5 report
    // `reduce` already gets from `check_tree_depth`; any other panic still
    // unwinds.
    let evaluated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !preserve {
            // #5681: the value is already a tree, so the filter reads it where it is.
            match owned_route {
                OwnedRoute::Always => {
                    return jq::eval_generic::eval_each_owned_input(expr, input, &mut |v| {
                        deliver(sink, Some(v))
                    });
                }
                // #5764: `None` is a program no door answers, with nothing delivered.
                OwnedRoute::WhereAnswered => {
                    if let Some(control) =
                        jq::eval_generic::eval_each_owned_input_if_answered(expr, input, &mut |v| {
                            deliver(sink, Some(v))
                        })
                    {
                        outcome.set(DoorOutcome::Answered);
                        return control;
                    }
                    outcome.set(DoorOutcome::Declined);
                }
                OwnedRoute::Off => {}
            }
        }
        let doc = if preserve {
            let text = input.to_json_jq_preserve();
            // #7425, #7537: no index holds a text of 4 GiB or more with more than 2^31 values.
            // Every shorter one is built in place (`JsonIndex::try_build`).
            let index = if JsonIndex::can_index(text.len()) {
                JsonIndex::build(text.as_bytes())
            } else if let Some(index) = JsonIndex::try_build(text.as_bytes()) {
                index
            } else {
                return Some(jq::Control::Error(EvalError::resource_limit(
                    jq::index_ceiling_message(text.len()),
                )));
            };
            InputDoc::Preserve(text, index)
        } else {
            match bridge_doc_of(input) {
                Ok(doc) => InputDoc::Bridge(doc),
                // #7425: an input whose text no index holds is read where it is, by the owned
                // evaluator, whose own bridge refuses only a stage it would have to index it for.
                Err(_) => {
                    return jq::eval_generic::eval_each_owned_input(expr, input, &mut |v| {
                        deliver(sink, Some(v))
                    });
                }
            }
        };
        let cursor = doc.root();
        jq::eval_generic::eval_each_with_cursor_prechecked::<JqSemantics, _>(
            expr,
            cursor,
            &mut |result| {
                // Mirror `evaluate_bytes_streaming`: a conversion failure (#5785) or `halt`/
                // `halt_error` (#8534) inside a lazy item stops the generator once any value
                // produced before it is delivered, without counting what `on_value` reports.
                let reports_before = sink.report_count();
                let item = materialize_stream_item(result, sink, at);
                let stopped = sink.report_count() != reports_before || sink.halted().is_some();
                deliver(sink, item) && !stopped
            },
        )
    }));
    let control = match evaluated {
        Ok(control) => control,
        Err(payload) => {
            let Some(message) = depth_guard_panic_message(&*payload) else {
                std::panic::resume_unwind(payload);
            };
            Some(jq::Control::Error(EvalError::resource_limit(message)))
        }
    };
    // The control is reported *before* any write error is surfaced. The eager
    // path reported it during evaluation, i.e. always before the caller's
    // write loop could fail; returning `Err` first here would let an I/O
    // failure swallow the evaluator's own diagnostic (review finding).
    match control {
        None => {}
        Some(jq::Control::Error(e)) => sink.report(DiagStyle::Jq, &e, &at.resolve()),
        Some(jq::Control::Break(label)) => sink.report_break(DiagStyle::Jq, &label, &at.resolve()),
        // `halt`/`halt_error` (#791): not a diagnostic, so no `sink.report*`
        // call -- matching the eager path's own `Halt` arm.
        Some(jq::Control::Halt(code)) => sink.request_halt(code),
    }
    if let Some(e) = write_err {
        return Err(e);
    }
    Ok(outcome.get())
}

/// One streamed output as an `OwnedValue`, or `None` when there is nothing to
/// write (a decode failure already reported to `sink`, or an empty result).
///
/// Carries the per-variant materialization the eager `evaluate_input` used to
/// do inline (removed in #1653, once every call site streamed), for exactly
/// the variants a *single* sink item can be.
///
/// That is a strictly smaller set than `GenericResult`'s: a sink item is
/// always a `GenericItem`, and `generic_item_to_result` maps its variants
/// onto `One`/`OneCursor`/`Owned`/`LazyKeys`/`LazyIndexRange`/`LazySeq`/
/// `LazyObject` and nothing else. The remaining eight -- `None`, `Error`, `Break`, `Halt`, and
/// the four multi-value shapes -- are therefore unreachable *by
/// construction*, not merely unlikely, so they share one arm rather than
/// eight speculative ones that could never run (an earlier draft spelled all
/// eight out, which read as real handling and left a dozen permanently
/// uncovered lines behind). A control never arrives as an item either: it is
/// returned as the `Flow`'s own outcome and reported by the caller.
fn materialize_stream_item<V: succinctly::jq::document::DocumentValue>(
    result: GenericResult<V>,
    sink: &mut ErrorSink,
    at: &ErrorAt<'_>,
) -> Option<OwnedValue> {
    match result {
        // #2299: `generic_to_owned_checked` (`eval_generic::to_owned_checked`),
        // not the plain `generic_to_owned` this file's other call sites use
        // -- that one panics past `MAX_NESTING_DEPTH` deliberately (it's the
        // evaluator's own hot-path recursion guard, not meant to be
        // `try`/`catch`-able), but this is a CLI-output boundary with no
        // filter evaluation left to protect, the same reasoning
        // `json_bytes_to_owned_value_checked` already applies on the input
        // side. Confirmed live: `--slurp`'s own extra array-wrapping level
        // pushed an otherwise-safe 255-deep document one level past the
        // ceiling here specifically, panicking (exit 101) instead of
        // reporting a clean, catchable error.
        GenericResult::One(v) => sink.materialize(
            DiagStyle::Jq,
            generic_to_owned_checked::<JqSemantics, _>(&v),
            &at.resolve(),
        ),
        GenericResult::OneCursor(c) => sink.materialize(
            DiagStyle::Jq,
            generic_to_owned_checked::<JqSemantics, _>(
                &succinctly::jq::document::DocumentCursor::value(&c),
            ),
            &at.resolve(),
        ),
        GenericResult::Owned(v) => Some(v),
        // Same fallback reasoning the eager path's `LazyKeys` arm carried:
        // a fast-pathed `keys | length` never reaches this boundary, so this
        // only fires for bare `keys`/`keys_unsorted`. Sort iff `sorted`
        // (#683), matching eager `Keys`.
        GenericResult::LazyKeys {
            fields,
            sorted,
            collapse,
        } => {
            let keys = sink.materialize(
                DiagStyle::Jq,
                if sorted {
                    sorted_effective_keys_shared(&fields, collapse)
                } else {
                    effective_keys_shared(&fields, collapse)
                },
                &at.resolve(),
            )?;
            Some(OwnedValue::Array(
                keys.into_iter().map(OwnedValue::String).collect(),
            ))
        }
        GenericResult::LazyIndexRange(len) => Some(OwnedValue::Array(
            (0..len).map(|i| OwnedValue::Int(i as i64)).collect(),
        )),
        GenericResult::LazySeq(seq) => match seq.materialize_atomic::<JqSemantics>() {
            Ok(v) => Some(v),
            Err(jq::Control::Error(e)) => {
                sink.report(DiagStyle::Jq, &e, &at.resolve());
                None
            }
            Err(jq::Control::Break(label)) => {
                sink.report_break(DiagStyle::Jq, &label, &at.resolve());
                None
            }
            Err(jq::Control::Halt(code)) => {
                sink.request_halt(code);
                None
            }
        },
        GenericResult::LazyObject(obj) => sink.materialize(
            DiagStyle::Jq,
            obj.materialize_atomic::<JqSemantics>(),
            &at.resolve(),
        ),
        // The eight shapes a sink item provably never takes (see this
        // function's doc comment). `None` rather than `unreachable!()` so a
        // future regression cannot take the process down -- but it would drop
        // values rather than print them, so the trade is stated here instead
        // of being dressed up as a graceful fallback it is not.
        GenericResult::None
        | GenericResult::Error(_)
        | GenericResult::Break(_)
        | GenericResult::Halt(_)
        | GenericResult::Many(_)
        | GenericResult::ManyCursor(_)
        | GenericResult::ManyOwned(_)
        | GenericResult::Partial(..) => None,
    }
}

/// One printable result, in whichever representation the evaluator already
/// had it in (#3009).
///
/// `GenericResult` arrives in two shapes: some arms carry cursors into the
/// source document, which `JqValue` exists to print lazily, and others
/// (`Owned`, `ManyOwned`, `Partial`, the sorted-`keys` arm) carry a finished
/// `OwnedValue`. Those used to be converted into `JqValue` via
/// `JqValue::try_from_owned` before printing -- a full rebuild of a tree that
/// was already owned, freeing each source map and allocating the destination
/// one, which since #3000's layout change lands in a different allocator bin
/// and shows up as peak RSS. This enum lets each shape reach its own writer
/// instead.
///
/// Deliberately *not* a new `JqValue::Owned` variant, which would have been
/// the smaller diff: `JqValue` is `pub`, matched across nine files, and
/// `src/jq/lazy.rs` alone answers ~19 questions about it through `_ =>`
/// wildcards (`is_truthy`, `as_str`, `as_i64`, `length`, ...). Every one of
/// those would compile clean and answer *wrongly* for an owned arm --
/// `is_truthy`'s `_ => true` is a wrong `-e` exit code, `as_str`'s
/// `_ => None` silently drops `-r`. A print-path optimisation must not be
/// able to move `-r`/`-e` semantics at all. Here the compiler checks every
/// destructure, and there are only two of them plus the sink closure.
#[derive(Debug)]
enum OutputItem<'a, W = Vec<u64>> {
    /// A result that is (or contains) a cursor into the source document.
    Lazy(JqValue<'a, W>),
    /// A result the evaluator already materialised.
    Owned(OwnedValue),
}

/// One M2 output, handed to the caller's writer. Named so the `&mut dyn`
/// spelling below stays inside clippy's `type_complexity` budget.
type JqValueSink<'a, 'w> = dyn FnMut(&mut ErrorSink, OutputItem<'a>) -> Result<bool> + 'w;

/// Writes the newline jq puts after every top-level output value. Generic
/// over `W: core::fmt::Write` so the same function works as
/// `GenericResult::stream_json`'s `on_value` callback whether the concrete
/// writer is a `String` buffer or an `FmtWriter` (#1576) -- a closure value
/// has one fixed concrete signature, which the two call sites below don't
/// share.
fn write_result_newline<W: core::fmt::Write>(w: &mut W) -> core::fmt::Result {
    w.write_char('\n')
}

/// Whether `expr` is guaranteed to produce *at most one* top-level result
/// (#1576) -- the extra condition `can_json_fast_path` requires on top of
/// `can_use_m2_streaming`'s own AST whitelist, jq-only. See
/// `evaluate_m2_fast_path`'s own doc comment for why this matters: that
/// function falls back to the general path on any detected malformation,
/// which is only safe when a *later* result's failure can't follow
/// already-written earlier ones. "Safe" here means no *stdout* written
/// before the failure; a program that also writes stderr as it runs is
/// excluded separately by [`m2_has_stderr_effect`] (#3470).
///
/// `Expr::Iterate` (`.[]`) and `Builtin::Select` are the two exclusions --
/// the base whitelist's own only multi-result-capable shapes (a fanning
/// `cond` can republish `select`'s input more than once). Everything else
/// admitted by `can_use_m2_streaming` produces exactly one result by
/// construction: `map`/`sort`/`sort_by`/`unique`/`unique_by`/`reverse`/
/// `keys_unsorted` each build one array; `min`/`min_by`/`max`/`max_by`
/// pick one value; `first`/`last`/`nth` bound themselves to one result
/// (or none) regardless of what their own body could otherwise yield --
/// including a body containing `.[]`, which is why those three don't
/// recurse into their inner expression here at all, unlike
/// `can_use_m2_streaming`'s own recursion for the same shapes (that
/// recursion answers a different question: whether the inner shape can
/// stream a cursor at all, not how many results the outer wrapper emits).
fn m2_json_fallback_safe(expr: &Expr) -> bool {
    match expr {
        Expr::Iterate => false,
        Expr::Builtin(Builtin::Select(_)) => false,
        Expr::Pipe(exprs) => exprs.iter().all(m2_json_fallback_safe),
        Expr::Optional(inner) | Expr::Paren(inner) => m2_json_fallback_safe(inner),
        Expr::FirstExpr(_)
        | Expr::LastExpr(_)
        | Expr::NthExpr { .. }
        | Expr::Builtin(
            Builtin::FirstStream(_) | Builtin::LastStream(_) | Builtin::NthStream(_, _),
        ) => true,
        // `limit(n; ...)` can yield up to `n` results, unlike `first`/
        // `last`/`nth` above -- `Expr::Limit` isn't safe here even though
        // `can_use_m2_streaming` allows it.
        Expr::Limit { .. } => false,
        // `IndexExpr` (a computed index, `.[expr]`) is excluded, unlike
        // `Index` (a fixed literal index) -- confirmed live (#1576 review)
        // that a computed index target/key can itself raise mid-stream
        // after already producing output (`test_computed_index_*_streams_
        // prefix_*` in `tests/jq_cli_tests.rs`), which falling back on
        // would duplicate the already-written prefix rather than replace
        // it. `can_use_m2_streaming` still allows it for yq, whose own
        // gate doesn't fall back on error at all.
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
        Expr::Builtin(
            Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::Unique
            | Builtin::UniqueBy(_)
            | Builtin::Min
            | Builtin::MinBy(_)
            | Builtin::Max
            | Builtin::MaxBy(_)
            | Builtin::Reverse,
        ) => true,
        Expr::Builtin(Builtin::Map(_)) => true,
        // `keys_unsorted` (`GenericResult::LazyKeys`) writes through
        // `stream_lazy_keys_json` (`src/jq/stream.rs`), a separate writer
        // from `JsonCursor::stream_json`'s buffering (#1576 review) --
        // confirmed live that it doesn't yet detect a malformed key the
        // way `stream_json_pretty`'s object arm does (`keys_unsorted` on
        // `{invalid}` silently answers `[]` instead of erroring), so its
        // own fallback-safety hasn't been established. Excluding it here
        // routes it to the general path unconditionally, not just on a
        // detected error -- a well-scoped follow-up, not something this
        // change needs to fix.
        Expr::Builtin(Builtin::KeysUnsorted) => false,
        _ => false,
    }
}

/// Whether `expr` contains a builtin whose effect lands on stderr as it runs:
/// `stderr`, `debug`, `debug(msg)` (#3470).
///
/// [`evaluate_m2_fast_path`] falls back to the general path on *any* detected
/// error, and re-evaluates the whole document there. [`m2_json_fallback_safe`]
/// only guarantees that nothing reached stdout before the failure; it says
/// nothing about stderr, so a shape it admits (`first(.[("x"|stderr)])`,
/// `sort_by(("x"|stderr) | error("e"))`, `map(.[("x"|debug)])`) would run its
/// side effect once on the fast path and again on the fallback. jq runs it
/// once. Such programs are rare, so they take the general path outright rather
/// than teaching the fast path to tell a malformed document from a genuine
/// evaluation error.
///
/// `halt_error` is not listed: a halt returns from the fast path before the
/// fallback check, so it never runs twice.
fn m2_has_stderr_effect(expr: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(expr, &mut |node| {
        matches!(
            node,
            Expr::Builtin(Builtin::Stderr | Builtin::Debug | Builtin::DebugMsg(_))
        )
    })
}

/// Whether `expr` contains `recurse(f; cond)` (#4095).
///
/// The shared M2 gate admits a gated `recurse(.[]?; cond)` because yq mode's evaluator delivers each
/// kept node as a live cursor. jq mode's collecting route keeps the owned walk (a `cond` is answered
/// from the tree there), so a wrapper the fast path admits without looking inside (`map`, `last`,
/// `nth`) gets owned items, whose writer prints a number beyond the `f64` range as `null`
/// (`[[1e1000]] | map(recurse(.[]?; true))` printed `[[null],null]` where jq prints `1E+1000`).
/// Such a program takes the general path, as it did before the gate knew the builtin.
fn m2_has_recurse_cond(expr: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(expr, &mut |node| {
        matches!(node, Expr::Builtin(Builtin::RecurseCond(_, _)))
    })
}

/// How deep a document may nest for [`colored_stream_safe`] to vouch for it:
/// well inside the 256 levels past which the materializing writer refuses.
const COLORED_STREAM_MAX_DEPTH: usize = 128;

/// Whether `json` is a document whose `-C` render the streaming printers give
/// the same bytes, and the same refusals, as the materializing writer `-C`
/// used to render every record with (#5415). `false` is "not proven", never
/// "malformed": such a document is rendered the old way, which is correct for
/// any input. A sufficient test, made in one pass per document:
///
/// - every string is one the materializer decodes: each `\` escape is a
///   valid one, and no `\u` names a surrogate. The streaming printers echo a
///   string's source text, so an unpaired surrogate (`"\ud800"`, #1247) would
///   print where the materializer refuses it;
/// - nesting stays within [`COLORED_STREAM_MAX_DEPTH`], where the materializer
///   refuses past 256 with a diagnostic of its own and the printers past 384
///   with another (#1818, #2850);
/// - no word other than `true`, `false` and `null` stands as a value: jq reads
///   `nan`, `NaN`, `sNaN12` and `Infinity` as numbers (#2877). The streamers
///   print a NaN as a plain `null` where the colorizer needs the marker to
///   color it as jq does (#3413), and echo `Infinity` under `--preserve-input`.
///   Outside a string the letters of those three words and an exponent's `E`
///   are the only ones allowed, and an `n` is followed by a `u`, not an `a`.
fn colored_stream_safe(json: &[u8]) -> bool {
    let mut depth = 0usize;
    let mut at = 0;
    while let Some(&byte) = json.get(at) {
        at += 1;
        match byte {
            b'"' => loop {
                // An unterminated string is the old route's to report.
                let Some(len) = json[at..].iter().position(|&b| b == b'"' || b == b'\\') else {
                    return false;
                };
                at += len;
                if json[at] == b'"' {
                    at += 1;
                    break;
                }
                match json.get(at + 1) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => at += 2,
                    Some(b'u') => {
                        let Some(hex) = json.get(at + 2..at + 6) else {
                            return false;
                        };
                        let surrogate =
                            hex[0] | 0x20 == b'd' && matches!(hex[1] | 0x20, b'8'..=b'f');
                        if surrogate || !hex.iter().all(u8::is_ascii_hexdigit) {
                            return false;
                        }
                        at += 6;
                    }
                    _ => return false,
                }
            },
            b'[' | b'{' => {
                depth += 1;
                if depth > COLORED_STREAM_MAX_DEPTH {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b'n' if json.get(at).is_some_and(|b| b | 0x20 == b'a') => return false,
            b if b.is_ascii_alphabetic()
                && !matches!(
                    b,
                    b't' | b'r' | b'u' | b'e' | b'f' | b'a' | b'l' | b's' | b'n' | b'E'
                ) =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}

/// Evaluate one JSON document through the M2 fast path (#1576): stream
/// straight from `GenericResult`'s cursors instead of the materializing
/// `generic_result_to_jq_values`/`print_json` stack that feeds
/// [`evaluate_bytes_streaming`]. Only reached when the caller's own
/// `can_json_fast_path` (AST shape + flags) already holds -- which,
/// crucially, only admits expressions [`m2_json_fallback_safe`] confirms
/// produce *at most one* top-level result (`map`/`sort`/etc., plain
/// navigation, `keys_unsorted`, `first`/`last`/`nth` -- never `.[]`/
/// `Iterate` or `select`, which can yield several).
///
/// Returns `Ok(true)` when the result was written (or a genuine `halt`/
/// `halt_error` was requested) and the caller should move to the next
/// document; `Ok(false)` when this path detected a malformed/undecodable
/// document and deliberately wrote *nothing*, so the caller should fall
/// back to the general [`evaluate_bytes_streaming`] path for this one
/// document instead of reporting from here.
///
/// **Why fall back rather than report directly** (#1576 review): jq's own
/// `print_json`/`to_owned_cursor`/`DistinctKeyCursors` stack has
/// accumulated years of issue-specific, sometimes deliberately
/// *inconsistent* malformed-input handling (#1641 raises on a bad *value*,
/// and since #3265 leaves none of that record on stdout; #1676 wants zero
/// output for a bad *delimiter*; #1642's `DisplayKeyGuard` catches a narrower colliding-
/// decode-failure-key case none of this writer's checks replicate) --
/// re-deriving every one of those exactly in this new writer is its own,
/// separately-scoped effort. Falling back to the already-correct general
/// path for the rare malformed case keeps this fast path's own contract
/// simple (validate then write, or write nothing) while still getting
/// every one of those existing behaviors for free, at the cost of
/// re-evaluating the one malformed document twice.
///
/// **Atomicity for the happy path** (#2066): real jq's array construction
/// is all-or-nothing -- `[1,2,"x"]|map(.+1)` prints nothing to stdout,
/// only the stderr diagnostic, verified against the regression that fix
/// closed (`map(.)` on `[1, {"bad": xyz123}]` used to print a garbled
/// `[1,{"bad":` prefix before erroring). `GenericResult::stream_json`'s
/// `LazySeq` arm streams from cursors as it goes, which is fine for yq --
/// its own cursor-streaming path already accepts a partial prefix on a
/// later element's decode failure as a settled trade
/// (`stream_maybe_colored`'s own doc comment, #1641/#1679) -- so this
/// buffers a `LazySeq` result locally and only copies it to `out` (or
/// falls back) once fully resolved. The non-`LazySeq` branch is safe
/// *without* its own buffer here for the same reason: `m2_json_fallback_
/// safe` guarantees at most one top-level result, and `JsonCursor::
/// stream_json` (`src/json/light.rs`) already buffers internally per
/// value for exactly this reason, or writes the value from a span it has
/// certified, checked whole first (#7271, #7346), so nothing reaches `out`
/// (the real writer, not the `FmtWriter` wrapping it) until that one result
/// is known good.
#[allow(clippy::too_many_arguments)] // one caller, one gate (`can_json_fast_path`); a struct would hide the 1:1 relationship each param has to a specific CLI flag.
fn evaluate_m2_fast_path_cursor<'a, W: Write>(
    cursor: JsonCursor<'a>,
    expr: &jq::Expr,
    sink: &mut ErrorSink,
    out: &mut W,
    indent: IndentSpec,
    sort_keys: bool,
    numbers: JsonConvention,
    color: Option<&ColorScheme>,
    exit_status: bool,
    had_output: &mut bool,
    last_output: &mut Option<OwnedValue>,
    pre_canonical_scan: Option<succinctly::json::light::PreCanonicalScan<'a>>,
) -> Result<bool> {
    if let Some(pre_scan) = pre_canonical_scan {
        if color.is_none() && expr.is_identity() {
            let mut writer = FmtWriter::new(out);
            match cursor.stream_json_with_pre_scan(
                &mut writer,
                indent,
                sort_keys,
                numbers,
                pre_scan,
            ) {
                Ok(()) => {
                    write_result_newline(&mut writer)
                        .map_err(|_| formatted_write_failure(writer.failed.take()))?;
                    *had_output = true;
                    if exit_status {
                        *last_output = Some(OwnedValue::Bool(!cursor.is_falsy()));
                    }
                    return Ok(true);
                }
                Err(succinctly::jq::stream::StreamFailure::Fmt) => {
                    return Err(formatted_write_failure(writer.failed.take()));
                }
                Err(succinctly::jq::stream::StreamFailure::Decode(_)) => {
                    return Ok(false);
                }
            }
        }
    }
    // #5497/#8330: the caller applied jq's parse-depth limit with the document's stream position.
    let result = eval_with_cursor_prechecked::<JqSemantics, _>(expr, cursor);

    // `stats.last_was_falsy` (not the value itself) is all `-e`'s own check
    // downstream ever reads out of `last_output` (`matches!(last,
    // OwnedValue::Null | OwnedValue::Bool(false))`) -- `Bool(false)` is a
    // faithful stand-in for "the real last value was falsy" regardless of
    // whether that value was actually `null` or `false`, and `Bool(true)`
    // likewise for "was truthy", regardless of the real value's own type.
    let record_exit_status = |last_output: &mut Option<OwnedValue>, stats: &StreamStats| {
        if exit_status && stats.count > 0 {
            *last_output = Some(OwnedValue::Bool(!stats.last_was_falsy));
        }
    };

    // A colored render takes a result that is one cursor into the document
    // and nothing else: every other result is owned, or a sequence of values,
    // and is streamed by a writer that spells an overflowing literal (`1e999`
    // in `map(.)?`) differently from the one `-C` used to render through. It
    // is left to the general path, which renders as `print_json` does, and
    // nothing has been written (#5415).
    if color.is_some() && !matches!(result, GenericResult::OneCursor(_)) {
        return Ok(false);
    }

    if matches!(result, GenericResult::LazySeq(_)) {
        let mut buf = String::new();
        let stats = result
            .stream_json::<_, JqSemantics>(
                &mut buf,
                indent,
                sort_keys,
                numbers,
                write_result_newline,
            )
            .map_err(|_| anyhow::anyhow!("write error"))?;
        if let Some(code) = stats.halt {
            sink.request_halt(code);
            return Ok(true);
        }
        if stats.error.is_some() {
            return Ok(false);
        }
        *had_output = *had_output || stats.count > 0;
        record_exit_status(last_output, &stats);
        out.write_all(buf.as_bytes())?;
        Ok(true)
    } else if let Some(scheme) = color {
        // #5415: the same single result, colored a block at a time on its way
        // to `out`. The streamer's own per-value buffer is still the only
        // whole-result copy; an error means it has written nothing to
        // `colored`, so dropping it unfinished discards nothing.
        let mut colored = output::JsonColorWriter::new(out, scheme);
        let stats = result
            .stream_json::<_, JqSemantics>(
                &mut colored,
                indent,
                sort_keys,
                numbers,
                write_result_newline,
            )
            .map_err(|_| formatted_write_failure(colored.take_failure()))?;
        if let Some(code) = stats.halt {
            colored.finish()?; // patchcov: coverage tolerate-line reason="unreachable: no M2-streamable program halts, so stats.halt is None here, as in the uncolored arm below (#5415)"
            sink.request_halt(code); // patchcov: coverage tolerate-line reason="unreachable: see the line above (#5415)"
            return Ok(true); // patchcov: coverage tolerate-line reason="unreachable: see the line above (#5415)"
        }
        if stats.error.is_some() {
            return Ok(false);
        }
        colored.finish()?;
        *had_output = *had_output || stats.count > 0;
        record_exit_status(last_output, &stats);
        Ok(true)
    } else {
        let mut writer = FmtWriter::new(out);
        let stats = result
            .stream_json::<_, JqSemantics>(
                &mut writer,
                indent,
                sort_keys,
                numbers,
                write_result_newline,
            )
            .map_err(|_| formatted_write_failure(writer.failed.take()))?;
        if let Some(code) = stats.halt {
            sink.request_halt(code);
            return Ok(true);
        }
        // `m2_json_fallback_safe` guarantees at most one top-level result
        // for every expression that reaches this branch, and
        // `JsonCursor::stream_json` either buffers that one result internally
        // before ever touching `writer`/`out`, or writes it from a span it has
        // certified (#7271, #7346), after which only the writer can fail -- so
        // an error here means nothing has reached `out` yet, same as the
        // `LazySeq` branch above, and falling back is equally safe.
        if stats.error.is_some() {
            return Ok(false);
        }
        *had_output = *had_output || stats.count > 0;
        record_exit_status(last_output, &stats);
        Ok(true)
    }
}

/// Evaluate against raw JSON bytes, handing each output to `on_value` the
/// moment the evaluator produces it (#1653).
///
/// The M2 counterpart of [`evaluate_input_streaming`], and deliberately not a
/// call into it: that one takes an already-materialized `OwnedValue` and
/// re-indexes it through `to_json()`/`to_json_jq_preserve()` (#2852), where
/// this streams from the `JsonIndex` the caller already built and keeps the
/// lazy [`write_output_jq_value`] writer, so a transparent filter still
/// writes raw source spans rather than materializing every output.
///
/// `on_value` returns `false` to stop the generator. `sink` is passed *into*
/// it rather than captured, so this function can keep its own `&mut` for the
/// control arms below -- the same shape `evaluate_input_streaming` uses.
fn evaluate_bytes_streaming_cursor<'a>(
    cursor: JsonCursor<'a>,
    expr: &jq::Expr,
    at: &LazyLocation<'_, '_>,
    sink: &mut ErrorSink,
    on_value: &mut JqValueSink<'a, '_>,
) -> Result<()> {
    let mut write_err: Option<anyhow::Error> = None;
    let control = jq::eval_generic::eval_each_with_cursor_prechecked::<JqSemantics, _>(
        expr,
        cursor,
        &mut |result| {
            // A failure or halt of the result itself ends the generator once what converted before
            // it is written: jq abandons the input at its first uncaught error (#5785) and halts
            // immediately on `halt`/`halt_error` (#8534). Conversion errors bump `report_count`
            // and `halt`/`halt_error` sets `sink.halted()`, so checking both across that call is
            // the signal; what `on_value` reports afterwards is not.
            let reports_before = sink.report_count();
            let mut keep_going = true;
            emit_generic_result(result, cursor, at, sink, &mut |sink, value| {
                if !keep_going {
                    return;
                }
                match on_value(sink, value) {
                    Ok(true) => {}
                    Ok(false) => keep_going = false,
                    Err(e) => {
                        write_err = Some(e);
                        keep_going = false;
                    }
                }
            });
            let stopped = sink.report_count() != reports_before || sink.halted().is_some();
            keep_going && !stopped
        },
    );
    // Reported *before* any write error is surfaced, for the reason
    // `evaluate_input_streaming` gives at its own copy of this match: the
    // eager path reported the control during evaluation, always before the
    // caller's write loop could fail, so returning `Err` first here would let
    // an I/O failure swallow the evaluator's own diagnostic.
    match control {
        None => {}
        Some(jq::Control::Error(e)) => sink.report(DiagStyle::Jq, &e, at.get()),
        Some(jq::Control::Break(label)) => sink.report_break(DiagStyle::Jq, &label, at.get()),
        Some(jq::Control::Halt(code)) => sink.request_halt(code),
    }
    if let Some(e) = write_err {
        return Err(e);
    }
    Ok(())
}

/// How deep [`validate_cursor`] already counts a `LazySeq` element to be,
/// restated against the canonical echo scan's ceiling (#3909).
///
/// The scan stops at [`MAX_VALUE_TREE_DEPTH`] (384) and `validate_cursor` at
/// `eval_generic::MAX_NESTING_DEPTH` (256), counting each from the element's
/// own root. Starting the scan at the difference makes it refuse exactly the
/// documents `validate_cursor` refuses for depth, so it can stand in for the
/// walk without a 256-to-383-level document slipping past the check.
const LAZY_SEQ_ECHO_START_DEPTH: usize =
    MAX_VALUE_TREE_DEPTH - succinctly::jq::eval_generic::MAX_NESTING_DEPTH;

/// [`validate_cursor`] for one `LazySeq` element, with the canonical echo scan
/// as a cheaper way to the same `Ok` (#3909).
///
/// A span the scan certifies is already well-formed, canonical JSON of bounded
/// depth: it has no malformed member or delimiter, no scalar that fails to
/// decode, and no repeated key. That is everything `validate_cursor` looks for,
/// so `Ok` from the scan is `Ok` from the walk -- `canonical_span_implies_
/// validate_cursor_ok_3909` in `eval_generic.rs` holds the two to it over
/// random documents. The converse does not hold (`1.0` fails the scan and is
/// perfectly valid), which is why a refusal falls back to the walk and never
/// stands as an answer itself.
///
/// The scan is a single pass over the text and the walk builds a cursor per
/// node, which is what made `[.users]` cost 3.6x `.users`.
fn validate_lazy_seq_cursor<Wrd: Clone + AsRef<[u64]>>(
    cursor: &JsonCursor<'_, Wrd>,
) -> Result<(), EvalError> {
    if cursor
        .canonical_compact_span(LAZY_SEQ_ECHO_START_DEPTH)
        .is_some()
    {
        return Ok(());
    }
    validate_cursor::<JqSemantics, _>(cursor)
}

#[cfg(test)]
fn generic_result_to_jq_values<'a, W: Clone + AsRef<[u64]>>(
    result: GenericResult<StandardJson<'a, W>>,
    cursor: JsonCursor<'a, W>,
    at: &LazyLocation<'_, '_>,
    sink: &mut ErrorSink,
) -> Vec<OutputItem<'a, W>> {
    let mut out = Vec::new();
    emit_generic_result(result, cursor, at, sink, &mut |_, item| out.push(item));
    out
}

/// Convert one `GenericResult` and hand each produced `OutputItem` directly to
/// `on_item`, avoiding a per-element heap `Vec` allocation on the common
/// single-output variants (`One`, `OneCursor`, `Owned`, `Lazy*`).
fn emit_generic_result<'a, W: Clone + AsRef<[u64]>>(
    result: GenericResult<StandardJson<'a, W>>,
    cursor: JsonCursor<'a, W>,
    at: &LazyLocation<'_, '_>,
    sink: &mut ErrorSink,
    on_item: &mut impl FnMut(&mut ErrorSink, OutputItem<'a, W>),
) {
    match result {
        GenericResult::One(v) => match standard_json_to_jq_value(v, &cursor) {
            Ok(jq_value) => on_item(sink, OutputItem::Lazy(jq_value)),
            Err(e) => sink.report(DiagStyle::Jq, &e, at.get()),
        },
        // OneCursor: directly use the cursor - most memory efficient for unchanged values
        GenericResult::OneCursor(c) => on_item(sink, OutputItem::Lazy(JqValue::Cursor(c))),
        GenericResult::Many(vs) => {
            for v in vs {
                match standard_json_to_jq_value(v, &cursor) {
                    Ok(jq_value) => on_item(sink, OutputItem::Lazy(jq_value)),
                    Err(e) => {
                        sink.report(DiagStyle::Jq, &e, at.get());
                        break;
                    }
                }
            }
        }
        GenericResult::ManyCursor(cs) => {
            for c in cs {
                on_item(sink, OutputItem::Lazy(JqValue::Cursor(c)));
            }
        }
        GenericResult::LazyKeys {
            fields,
            sorted: false,
            collapse,
        } => on_item(
            sink,
            OutputItem::Lazy(JqValue::LazyKeysArray { fields, collapse }),
        ),
        GenericResult::LazyKeys {
            fields,
            sorted: true,
            collapse,
        } => match sorted_effective_keys_shared(&fields, collapse) {
            Ok(keys) => on_item(
                sink,
                OutputItem::Owned(OwnedValue::Array(
                    keys.into_iter().map(OwnedValue::String).collect(),
                )),
            ),
            Err(e) => sink.report(DiagStyle::Jq, &e, at.get()),
        },
        GenericResult::LazyIndexRange(len) => {
            on_item(sink, OutputItem::Lazy(JqValue::LazyIndexRange(len)));
        }
        GenericResult::LazySeq(seq) => {
            if let Some(groups) = seq.plain_groups() {
                let groups = groups
                    .into_iter()
                    .map(|group| {
                        JqValue::Array(group.iter().copied().map(JqValue::Cursor).collect())
                    })
                    .collect();
                on_item(sink, OutputItem::Lazy(JqValue::Array(groups)));
                return;
            }
            match seq.drain_atomic() {
                Ok(elems) => {
                    let converted: Result<Vec<JqValue<'_, W>>, EvalError> = elems
                        .into_iter()
                        .map(|elem| match elem {
                            LazyElem::Cursor(c) => {
                                validate_lazy_seq_cursor(&c).map(|()| JqValue::Cursor(c))
                            }
                            LazyElem::Owned(v) => JqValue::try_from_owned(v),
                        })
                        .collect();
                    match converted {
                        Ok(out) => on_item(sink, OutputItem::Lazy(JqValue::Array(out))),
                        Err(e) => sink.report(DiagStyle::Jq, &e, at.get()),
                    }
                }
                Err(jq::Control::Error(e)) => sink.report(DiagStyle::Jq, &e, at.get()),
                Err(jq::Control::Break(label)) => {
                    sink.report_break(DiagStyle::Jq, &label, at.get());
                }
                Err(jq::Control::Halt(code)) => sink.request_halt(code),
            }
        }
        GenericResult::LazyObject(obj) => {
            let entries = obj.into_entries();
            let mut map: FieldMap<JqValue<'_, W>> = FieldMap::with_capacity(entries.len());
            for (key, elem) in entries {
                let value = match elem {
                    LazyElem::Cursor(c) => {
                        validate_lazy_seq_cursor(&c).map(|()| JqValue::Cursor(c))
                    }
                    LazyElem::Owned(v) => JqValue::try_from_owned(v),
                };
                match value {
                    Ok(value) => {
                        map.insert_shared(key, value);
                    }
                    Err(e) => {
                        sink.report(DiagStyle::Jq, &e, at.get());
                        return;
                    }
                }
            }
            on_item(sink, OutputItem::Lazy(JqValue::Object(map.into())));
        }
        GenericResult::None => {}
        GenericResult::Error(e) => sink.report(DiagStyle::Jq, &e, at.get()),
        GenericResult::Owned(v) => on_item(sink, OutputItem::Owned(v)),
        GenericResult::ManyOwned(vs) => {
            for v in vs {
                on_item(sink, OutputItem::Owned(v));
            }
        }
        GenericResult::Break(label) => sink.report_break(DiagStyle::Jq, &label, at.get()),
        GenericResult::Halt(code) => sink.request_halt(code),
        GenericResult::Partial(vs, jq::Control::Error(e)) => {
            sink.report(DiagStyle::Jq, &e, at.get());
            for v in vs {
                on_item(sink, OutputItem::Owned(v));
            }
        }
        GenericResult::Partial(vs, jq::Control::Break(label)) => {
            sink.report_break(DiagStyle::Jq, &label, at.get());
            for v in vs {
                on_item(sink, OutputItem::Owned(v));
            }
        }
        GenericResult::Partial(vs, jq::Control::Halt(code)) => {
            sink.request_halt(code);
            for v in vs {
                on_item(sink, OutputItem::Owned(v));
            }
        }
    }
}

mod json_checks;
pub(crate) use json_checks::json_bytes_to_owned_value_checked;
use json_checks::*;

/// `--raw-output0` (#1830) uses NUL as its own record terminator, so a NUL
/// byte embedded in a raw-output string's own content is genuinely
/// ambiguous to any NUL-delimited consumer downstream (`xargs -0`,
/// `read -d ''`) -- it would look identical to a record boundary. Real jq
/// refuses rather than emit it: confirmed live against jq 1.7.1,
/// `jq -r --raw-output0 '.'` on a string with an embedded NUL raises `jq:
/// error (at <stdin>:0): Cannot dump a string containing NUL with
/// --raw-output0 option`, exit 5 -- verified this fires only under
/// `--raw-output0` specifically, not `-r`/`-j` alone (those use newline/no
/// separator, where an embedded NUL creates no comparable ambiguity), and
/// only when the *rendered* bytes would actually contain a raw NUL (JSON's
/// own quoted output always escapes it to \u0000, six ASCII bytes, never
/// a raw byte -- this check is unreachable from that path and is not
/// wired there).
///
/// Checked here, immediately before the raw bytes reach the writer -- not
/// via a buffer-then-scan pass over previously-written output -- so an
/// already-good prior record (written by an earlier call to this same
/// function inside the caller's own per-record loop) is never buffered or
/// retroactively undone by a later record's violation. This mirrors real
/// jq's own confirmed flush-then-error ordering: `.[]` over
/// `[1, "bad value", 2]` under `--raw-output0` writes `1` (with its
/// own NUL terminator) to stdout, then errors on the second value without
/// writing any of its content, never reaching the third. This issue's
/// (#1830) yq-mode sibling, #1709, found the opposite design ("materialize
/// the whole rendered
/// result, scan it, then write") on the yq side caused three separate
/// regressions -- silently discarding already-good earlier results,
/// leaving a dangling partial write on an error mid-multi-document-stream,
/// and forcing full in-memory materialization of output this crate's own
/// M2/P9 streaming architecture exists specifically to avoid (+65% peak
/// RSS, measured). This function avoids all three by never buffering
/// anything beyond the one string already in hand.
fn reject_raw_output0_nul(s: &str, config: &OutputConfig) -> Result<()> {
    if config.raw_output0 && s.as_bytes().contains(&0) {
        return Err(MalformedJsonError::new(EvalError::new(
            "Cannot dump a string containing NUL with --raw-output0 option",
        ))
        .into());
    }
    Ok(())
}

/// Write a single output JqValue (preserves number formatting when possible).
///
/// All or nothing per record: a value that fails to decode leaves none of
/// the record on `out` (#3265). `scratch` is the caller's reusable buffer
/// for that; its contents on entry and on return are unspecified.
#[cfg(test)]
fn write_output_jq_value<Out: Write, Wrd: Clone + AsRef<[u64]>>(
    out: &mut Out,
    value: &JqValue<'_, Wrd>,
    config: &OutputConfig,
    scratch: &mut Vec<u8>,
) -> Result<()> {
    write_output_jq_value_colored(out, value, config, scratch, false)
}

/// [`write_output_jq_value`], with `stream_color` set when `-C` may render
/// this record through `print_json` rather than materializing it: the
/// caller has proved the record's document is one the two give the same
/// bytes for (`colored_stream_safe`, #5415).
#[cfg(test)]
fn write_output_jq_value_colored<Out: Write, Wrd: Clone + AsRef<[u64]>>(
    out: &mut Out,
    value: &JqValue<'_, Wrd>,
    config: &OutputConfig,
    scratch: &mut Vec<u8>,
    stream_color: bool,
) -> Result<()> {
    write_output_jq_value_with_scratch(
        out,
        value,
        config,
        scratch,
        &mut Vec::new(),
        &mut Vec::new(),
        stream_color,
    )
}

#[allow(clippy::too_many_arguments)]
fn write_output_jq_value_with_scratch<Out: Write, Wrd: Clone + AsRef<[u64]>>(
    out: &mut Out,
    value: &JqValue<'_, Wrd>,
    config: &OutputConfig,
    scratch: &mut Vec<u8>,
    field_scratch: &mut Vec<PreparedField>,
    array_scratch: &mut Vec<(usize, usize)>,
    stream_color: bool,
) -> Result<()> {
    // Raw-output string, if any -- resolved and NUL-checked before
    // writing *any* byte of this record, including the `--seq` RS
    // separator below (code review, #1830: checking only after that
    // write left a dangling, unterminated RS byte on stdout for a
    // rejected record under `--seq --raw-output0`). A single RS write
    // below then covers both the raw and non-raw cases, rather than one
    // copy per branch.
    //
    // #2662: `--ascii-output` wins over `-r`/`-j` for a *string* value --
    // confirmed live against jq 1.7.1: `-acr '"café"'` prints `"café"`,
    // quoted and escaped, not the unquoted raw string `-r` alone would give.
    // `-a` on a non-string value (`-ar '42'` -> `42`) is unaffected, since
    // `as_str()` is `None` there regardless. Skipping the raw branch here
    // (rather than escaping its content in place) reproduces that exactly:
    // falls through to the quoted/escaped write below, the same as if `-r`
    // had never been passed.
    //
    // `as_str` is resolved once, gated only on `raw_output` (not also
    // `ascii_output`), and reused for both the `--seq` decision below and
    // the raw-content decision just after -- computing it twice would
    // decode the same string twice for no reason. The two *uses* of it
    // still differ deliberately: `--seq`'s RS-suppression must key on
    // whether this value *would have been* raw-shaped by `-r` alone (a
    // string, full stop), not on whether `-a` went on to override that
    // shaping -- confirmed live against jq 1.7.1, which suppresses the RS
    // byte for `--seq -acr` on a string exactly as it does for plain
    // `--seq -r`, even though the printed bytes are quoted+escaped either
    // way. Keying it off the post-override `raw_str` instead (this
    // function's first cut at the `-a`-wins fix) emitted a spurious RS byte
    // under `--seq -a -r`, contradicting the reference.
    let as_str = if config.raw_output {
        value.as_str()
    } else {
        None
    };

    // #6047: `-C` is dropped for a string `-a` keeps quoted under a raw mode.
    let uncolored;
    let (config, stream_color) = if drops_color_for_ascii_raw(&as_str, config) {
        uncolored = config.without_color();
        (&uncolored, false)
    } else {
        (config, stream_color)
    };

    // #3909: a cursor whose source text is already the compact record needs no
    // render and so no buffer -- the scan that certified it is the validation
    // the buffer exists to wait for (#3265), and nothing after it can fail.
    // Without this a node the M2 path echoes straight out of the document
    // (`.users`) cost 2.5x that and a second copy of itself in memory here.
    if !is_raw_record(&as_str, config) {
        if let Some(span) = echoable_span(value, config, 0) {
            write_output_raw_prologue(out, as_str, config)?;
            out.write_all(span.as_bytes())?;
            return write_terminator(out, config);
        }
    }

    // #3265: a JSON body is rendered into `scratch` in full, and only copied
    // to `out` once it has rendered without error. `print_json` checks each
    // container's structure before writing its opening bracket, but a
    // child's *value* is only decoded when the walk reaches it, so a
    // malformed scalar (`{"a":tru}`, `{"a":1.2.3}`) raised after the
    // enclosing brackets, keys and earlier siblings were already on stdout.
    // jq parses a document before printing any of it, so it writes nothing.
    // A per-level pre-check cannot close this: in `[[1],[tru]]` the inner
    // level only checks its own children, after `[[1],` is written. This is
    // the per-value buffer the M2 fast path (`JsonCursor::stream_json`)
    // already keeps for the same query, applied to the general path.
    //
    // The body is rendered *before* the prologue, so a rejected record
    // leaves no `--seq` RS either (the #1830 rule). That order is safe
    // because the prologue writes nothing but the RS for a record that is
    // not a raw string. A raw string never reaches this buffer: it is
    // already decoded, so nothing after the NUL check can fail.
    // `write_terminator` stays on `out`, so `--unbuffered` still flushes
    // once per record.
    scratch.clear();
    field_scratch.clear();
    array_scratch.clear();
    let written = (|| {
        if !is_raw_record(&as_str, config) {
            render_json_body(
                scratch,
                value,
                config,
                stream_color,
                field_scratch,
                array_scratch,
            )?;
        }
        if write_output_raw_prologue(out, as_str, config)? {
            return Ok(());
        }
        write_json_body(out, scratch, config)?;
        write_terminator(out, config)
    })();
    // Don't pin one huge record's buffer for the rest of a long stream,
    // including one that rendered most of a large record and then failed.
    if scratch.capacity() > MAX_RETAINED_RECORD_SCRATCH {
        *scratch = Vec::new();
    }
    if field_scratch.capacity() > 4096 {
        *field_scratch = Vec::new();
    }
    if array_scratch.capacity() > 4096 {
        *array_scratch = Vec::new();
    }
    written
}

/// Whether a record is written by the streaming writers (`print_json`,
/// `print_owned_json`) rather than materialized and handed to `format_json`:
/// `-S` and `-a` stream directly through `print_json` / `print_owned_json`
/// without whole-document materialization; only `-C` wraps the writer in
/// `JsonColorWriter`.
fn writes_lazily(config: &OutputConfig) -> bool {
    !config.color_output
}

/// Every `-C` record is streamed through `JsonColorWriter` (including `-S` and `-a`).
fn streams_colored(config: &OutputConfig) -> bool {
    config.color_output
}

/// The source text of a cursor-backed `value` when the compact jq-compat
/// render would write exactly those bytes (#3909), or `None` when it would
/// not, the config rules a verbatim span out, or `value` is not a cursor.
fn echoable_span<'a, Wrd: Clone + AsRef<[u64]>>(
    value: &JqValue<'a, Wrd>,
    config: &OutputConfig,
    depth: usize,
) -> Option<&'a str> {
    let JqValue::Cursor(cursor) = value else {
        return None;
    };
    if config.sort_keys
        || config.color_output
        || config.ascii_output
        || config.convention.preserves_source_values()
        || !config.compact
    {
        return None;
    }
    cursor.canonical_compact_span(depth)
}

/// The largest record buffer [`write_output_jq_value`] keeps between
/// records. A larger one is dropped after its record is written, so peak
/// RSS is one rendered record either way, but a stream's steady state isn't
/// its largest record.
const MAX_RETAINED_RECORD_SCRATCH: usize = 8 << 20;

/// [`write_output_jq_value`]'s JSON body, rendered into the empty `out`
/// with no prologue or terminator. It can fail after rendering part of the
/// body, which is why it renders into a buffer rather than stdout (#3265).
fn render_json_body<Wrd: Clone + AsRef<[u64]>>(
    out: &mut Vec<u8>,
    value: &JqValue<'_, Wrd>,
    config: &OutputConfig,
    stream_color: bool,
    field_scratch: &mut Vec<PreparedField>,
    array_scratch: &mut Vec<(usize, usize)>,
) -> Result<()> {
    if writes_lazily(config) {
        if config.convention.preserves_source_values() {
            print_json(
                out,
                value,
                &PreserveFormatter,
                config,
                0,
                field_scratch,
                array_scratch,
                None,
            )?;
        } else {
            print_json(
                out,
                value,
                &JqCompatFormatter,
                config,
                0,
                field_scratch,
                array_scratch,
                None,
            )?;
        }
    } else if stream_color && streams_colored(config) {
        print_json(
            out,
            value,
            &NanMarkingFormatter(JqCompatFormatter),
            config,
            0,
            field_scratch,
            array_scratch,
            None,
        )?;
    } else {
        // For complex output (pretty-print, sort_keys, colors, ascii),
        // materialize first -- and surface a decode failure rather than
        // printing the empty string it used to become (#1247).
        //
        // #2662: wrapped in `MalformedJsonError`, not a bare `anyhow::anyhow!`
        // -- this function's only caller (`route_write_error`) downcasts for
        // that exact type to route a malformed-document failure into jq's
        // own diagnostic channel (exit 5) rather than `anyhow`'s (exit 1).
        // Before this issue, `sort_keys`/`color_output` were the only two
        // flags that could reach this branch at all, and both were already
        // excluded from the lazy path entirely (`can_use_lazy_path`), so
        // this branch -- and the bare-anyhow bug in it -- was unreachable
        // in practice. Moving `-S`/`-C`/`-a` onto the lazy path here is what
        // first exercises it: `printf '{invalid}' | succinctly jq -cS .`
        // used to exit 1 with a bare `Error: ...` where real jq (and this
        // crate's own default lazy route) exits 5 with `jq: error (at ...)`.
        //
        // `try_materialize`, not `materialize` (#2850): this is a
        // CLI-output-boundary call site, not the evaluator's own hot
        // recursion, so a nesting-depth violation belongs in this same
        // `Result`/`MalformedJsonError` channel rather than as an
        // uncaught-by-design panic. #2662's move of `-S`/`-C`/`-a` onto this
        // branch is what makes this the confirmed, live path #2850 is filed
        // over: `succinctly jq -cS .` on deeply-nested input used to leak
        // Rust's raw panic backtrace to stderr the same way bare `-e` did.
        let owned = value
            .try_materialize()
            .map_err(|e| anyhow::Error::from(MalformedJsonError::new(e)))?;
        // Nothing can fail past `try_materialize`, so take the formatted
        // `String`'s allocation as the buffer rather than copying into it.
        *out = format_json_text(&owned, config).into_bytes();
    }
    Ok(())
}

/// Write a single output value.
/// ASCII RS (Record Separator) character for JSON sequence format (RFC 7464)
const ASCII_RS: u8 = 0x1E;

/// Whether `--seq` should prepend the RS separator to this record (#1913).
///
/// Real jq writes it before each *JSON* output, but not before a
/// genuinely raw string produced by `-r`/`-j` -- confirmed live against jq
/// 1.7.1 (`--seq -r` produces no leading `\x1e` at all). `is_raw_output`
/// is the caller's own `raw_str.is_some()`, which already distinguishes
/// "not in raw-output mode" and "`-r`'s value isn't a string" from a
/// genuine raw write -- reusing it here (rather than checking `config.seq`
/// alone) gets a real-jq subtlety right for free: when `-r` falls back to
/// JSON output for a non-string value, `raw_str` is `None` there too, so
/// the separator is still written, matching jq.
///
/// Shared by both `write_output_jq_value` and `write_output` so the
/// condition can't drift between them -- see `write_output_jq_value`'s own
/// call site for why one of the two is currently unreachable under
/// `--seq` regardless.
///
/// Caveat this function doesn't attempt to fix: `raw_str`'s `None` can
/// also mean "the string failed to decode" (e.g. an unpaired UTF-16
/// surrogate `JqValue::as_str()` gives up on) rather than "genuinely not a
/// string" -- a separate, pre-existing gap in how undecodable strings are
/// classified, not a `--seq`-specific one. In practice this particular
/// codebase's parser already accepts input real jq rejects as a parse
/// error before either write path is ever reached, so no live divergence
/// was found for this combination; not investigated further here.
fn should_write_seq_separator(config: &OutputConfig, is_raw_output: bool) -> bool {
    config.seq && !is_raw_output
}

/// The record prologue every jq-mode writer shares: NUL rejection, the
/// `--seq` record separator, and the `-r`/`-j`/`--raw-output0` raw-string
/// write that short-circuits the JSON body entirely.
///
/// Returns `true` when the record was fully written as a raw string (the
/// caller must not write a body or a terminator), `false` when the caller
/// still owes a JSON body.
///
/// Extracted (#3009) for the reason `should_write_seq_separator` was already
/// extracted out of the same two prologues -- "so the condition can't drift
/// between them". Adding an owned-value writer would otherwise have made a
/// *third* copy of an ordering that took two issues to get right, both
/// confirmed live against jq 1.7.1 and neither obvious from reading:
///
/// - #1830: the NUL check runs before *any* byte of the record, including
///   the `--seq` RS. Checking after it left a dangling, unterminated RS on
///   stdout for a record `--raw-output0` then rejected.
/// - #2662: `-a` beats `-r` for a string (`-acr '"café"'` prints `"café"`,
///   quoted and escaped), so `raw_str` is `as_str` filtered by
///   `ascii_output` -- but `--seq`'s RS suppression keys on the *pre*-override
///   shape, because jq suppresses the RS for `--seq -acr` on a string exactly
///   as for plain `--seq -r`. Keying it off the post-override value emits a
///   spurious RS.
///
/// The `as_str` resolution itself stays at each call site: it is
/// `JqValue::as_str()` on one and a `String` match on the others, and the
/// lazy one wants it computed once for both uses here.
fn write_output_raw_prologue<Out: Write>(
    out: &mut Out,
    as_str: Option<Cow<'_, str>>,
    config: &OutputConfig,
) -> Result<bool> {
    let was_raw_shaped = as_str.is_some();
    let raw_str = if is_raw_record(&as_str, config) {
        as_str
    } else {
        None
    };
    if let Some(s) = &raw_str {
        reject_raw_output0_nul(s, config)?;
    }
    if should_write_seq_separator(config, was_raw_shaped) {
        out.write_all(&[ASCII_RS])?;
    }

    if let Some(s) = raw_str {
        out.write_all(s.as_bytes())?;
        write_terminator(out, config)?;
        return Ok(true);
    }
    Ok(false)
}

/// Whether [`write_output_raw_prologue`] writes this record as a raw string
/// rather than leaving a JSON body to its caller: it is raw-shaped, and `-a`
/// doesn't override that (#2662). One definition, so
/// [`write_output_jq_value`]'s choice of whether to render a body first
/// can't drift from the prologue's.
fn is_raw_record(as_str: &Option<Cow<'_, str>>, config: &OutputConfig) -> bool {
    as_str.is_some() && !config.ascii_output
}

/// Whether `-a` makes this raw-shaped record print uncolored (#6047). jq writes a top-level string
/// under `-a` with `-r`, `-j` or `--raw-output0` through its own `jv_dumpf(.., JV_PRINT_ASCII)` branch,
/// which has no color flag: the quotes stay (#2662) and `-C` is dropped, for any string, not only
/// a non-ASCII one. A string inside a container, and a non-string, are colored as before.
fn drops_color_for_ascii_raw(as_str: &Option<Cow<'_, str>>, config: &OutputConfig) -> bool {
    as_str.is_some() && config.ascii_output && config.color_output
}

/// The `-r`/`-j`/`--raw-output0` string of an owned value, or `None` when
/// this record is not raw-shaped. `OwnedValue`'s counterpart to
/// `JqValue::as_str()`, which the lazy writer uses for the same purpose --
/// but trivially total, since an owned string is already decoded and so
/// cannot fail the way a cursor-backed one can.
fn owned_raw_str<'v>(value: &'v OwnedValue, config: &OutputConfig) -> Option<Cow<'v, str>> {
    if !config.raw_output {
        return None;
    }
    match value {
        OwnedValue::String(s) => Some(Cow::Borrowed(s.as_str())),
        _ => None,
    }
}

/// [`write_output_jq_value`]'s twin for an already-owned result (#3009).
///
/// Same record shape as its sibling -- shared prologue, then a JSON body,
/// then the terminator -- and the same fast/slow split on the flags that
/// `print_json` has no hook for. What it does *not* do is rebuild the value
/// as a `JqValue` first:
///
/// - the fast branch streams through [`print_owned_json`], whose whole
///   contract is byte-equality with `print_json` over a rebuilt value;
/// - the slow branch (`-S`/`-C`/`-a`) hands `format_json` the `OwnedValue`
///   it already has. That is where the old route was worst: it converted an
///   owned tree *into* a `JqValue` only for `try_materialize` to convert it
///   straight back, three traversals to print one value.
///
/// Also serves the eager `-n`/`--slurp`/DSV-input route (formerly a separate
/// `write_output`, which formatted through `format_json` unconditionally for
/// every config, including plain `-c`): `write_output_owned_value_matches_old_write_output_3155`
/// proves the fast branch is byte-identical to that route's old
/// always-`format_json` output before this function took over its call
/// sites, the same discipline as the differential test against
/// `write_output_jq_value` below.
fn write_output_owned_value<Out: Write>(
    out: &mut Out,
    value: &OwnedValue,
    config: &OutputConfig,
) -> Result<()> {
    let raw = owned_raw_str(value, config);
    // #6047: `-C` is dropped for a string `-a` keeps quoted under a raw mode.
    let uncolored;
    let config = if drops_color_for_ascii_raw(&raw, config) {
        uncolored = config.without_color();
        &uncolored
    } else {
        config
    };
    if write_output_raw_prologue(out, raw, config)? {
        return Ok(());
    }

    // Same static `if` over two monomorphisations as the lazy sibling, and
    // for the same reason (#2874/#2603): this is the default `-c` route and
    // a vtable call in its per-scalar inner loop is not worth buying.
    if writes_lazily(config) {
        if config.convention.preserves_source_values() {
            print_owned_json(out, value, &PreserveFormatter, config, 0)?;
        } else {
            print_owned_json(out, value, &JqCompatFormatter, config, 0)?;
        }
    } else if streams_colored(config) {
        // #5415: streamed through the colorizer, no whole-record `String`.
        // `print_owned_json` stops at jq's print depth by itself (#5497).
        let mut colored = output::JsonColorWriter::new(out, &config.color_scheme);
        if config.convention.preserves_source_values() {
            print_owned_json(
                &mut colored,
                value,
                &NanMarkingFormatter(PreserveFormatter),
                config,
                0,
            )?;
        } else {
            print_owned_json(
                &mut colored,
                value,
                &NanMarkingFormatter(JqCompatFormatter),
                config,
                0,
            )?;
        }
        colored.finish()?;
    } else if config.color_output {
        output::write_colorized_json(
            out,
            format_json_text(value, config).as_bytes(),
            &config.color_scheme,
        )?;
    } else {
        out.write_all(format_json(value, config).as_bytes())?;
    }

    write_terminator(out, config)?;
    Ok(())
}

/// Write the appropriate line terminator based on config. The NUL/newline/
/// join three-way choice itself is shared with yq_runner.rs's own
/// `terminator_from_config` via `output::Terminator` (#1711) -- jq mode's
/// own `--unbuffered` flush has no yq-mode equivalent at this call site,
/// so it stays local rather than folding into the shared type.
fn write_terminator<W: Write>(out: &mut W, config: &OutputConfig) -> Result<()> {
    Terminator::from_flags(config.raw_output0, config.join_output).write_io(out)?;
    if config.unbuffered {
        out.flush()?;
    }
    Ok(())
}

// =============================================================================
// LiteralFormatter trait and implementations
// =============================================================================

use std::borrow::Cow;

/// Trait for formatting JSON literals (scalars).
///
/// Streams formatted bytes directly into `out` so canonical numbers, integers,
/// and floats avoid temporary per-scalar `String` allocations.
trait LiteralFormatter {
    /// Format a raw number from source JSON bytes (kept for unit tests).
    #[cfg(test)]
    fn format_raw_number<'a>(&self, raw: &'a [u8]) -> Cow<'a, str> {
        let mut buf = Vec::new();
        let _ = self.write_raw_number(&mut buf, raw);
        Cow::Owned(String::from_utf8(buf).expect("formatted number is ASCII"))
    }

    /// Write a raw number from source JSON bytes directly into `out`.
    fn write_raw_number<Out: Write>(&self, out: &mut Out, raw: &[u8]) -> std::io::Result<()>;

    /// Write a computed floating-point number directly into `out`.
    fn write_float<Out: Write>(&self, out: &mut Out, f: f64) -> std::io::Result<()>;

    /// Write a computed integer directly into `out`.
    fn write_int<Out: Write>(&self, out: &mut Out, i: i64) -> std::io::Result<()> {
        let mut buf = [0u8; 20];
        out.write_all(format_i64_bytes(i, &mut buf))
    }

    /// Whether a NaN is spelled `NAN_COLOR_MARKER` (#5415). A constant per
    /// formatter, so the uncolored printers compile it away.
    fn marks_nan(&self) -> bool {
        false
    }
}

/// Write a computed `f64` using jq's bare-float or nonfinite display rule directly
/// into `out` with zero heap allocations.
#[inline]
fn write_jq_float<Out: Write>(out: &mut Out, f: f64) -> std::io::Result<()> {
    if f.is_finite() {
        let mut buf = [0u8; 48];
        out.write_all(format_jq_bare_float_bytes(f, &mut buf))
    } else {
        out.write_all(nonfinite_display_string::<JqSemantics>(f).as_bytes())
    }
}

/// jq-compatible formatter: reformats numbers according to jq's rules.
///
/// - Scientific notation normalized: `4e4` → `4E+4`
/// - Small negative exponents expanded: `1e-3` → `0.001`
/// - Uppercase E with explicit + sign
struct JqCompatFormatter;

impl LiteralFormatter for JqCompatFormatter {
    #[inline]
    fn write_raw_number<Out: Write>(&self, out: &mut Out, raw: &[u8]) -> std::io::Result<()> {
        // Fast path: an already-canonical RFC 8259 integer/decimal (no exponent,
        // no redundant leading zeros, no `0.000000x` scientific cutoff) echoes
        // verbatim with zero allocation and a single inline pass (#2206).
        if is_jq_canonical_number(raw) {
            return out.write_all(raw);
        }
        // The semi-index scanner accepts number *spans* more leniently than
        // RFC 8259 (leading zeros, multiple decimal points -- #966).
        if !validate::is_valid_number(raw) {
            return match OwnedValue::from_number_bytes::<JqSemantics>(raw) {
                OwnedValue::Int(i) => self.write_int(out, i),
                OwnedValue::Float(f) => self.write_float(out, f),
                OwnedValue::NumberLiteral(_, literal) => {
                    out.write_all(format_number_jq_compat(literal.as_bytes()).as_bytes())
                }
                _ => out.write_all(b"null"),
            };
        }
        out.write_all(format_number_jq_compat(raw).as_bytes())
    }

    #[inline]
    fn write_float<Out: Write>(&self, out: &mut Out, f: f64) -> std::io::Result<()> {
        write_jq_float(out, f)
    }
}

/// Preservation formatter: outputs raw bytes unchanged.
///
/// Useful for maintaining original number formatting from the source JSON.
struct PreserveFormatter;

impl LiteralFormatter for PreserveFormatter {
    #[inline]
    fn write_raw_number<Out: Write>(&self, out: &mut Out, raw: &[u8]) -> std::io::Result<()> {
        if raw.is_ascii() {
            return out.write_all(raw);
        }
        out.write_all(String::from_utf8_lossy(raw).as_bytes())
    }

    #[inline]
    fn write_float<Out: Write>(&self, out: &mut Out, f: f64) -> std::io::Result<()> {
        write_jq_float(out, f)
    }
}

/// Wraps a formatter so a NaN is spelled `NAN_COLOR_MARKER` rather than
/// `null`, for text only the colorizer will read (#5415). `format_json` does
/// the same through `JsonFormatOpts::mark_nan_for_color` (#3413): jq colors a
/// NaN's `null` as a number wrapping a null, not as a plain null.
struct NanMarkingFormatter<F>(F);

impl<F: LiteralFormatter> LiteralFormatter for NanMarkingFormatter<F> {
    #[inline]
    fn write_raw_number<Out: Write>(&self, out: &mut Out, raw: &[u8]) -> std::io::Result<()> {
        self.0.write_raw_number(out, raw)
    }

    #[inline]
    fn write_float<Out: Write>(&self, out: &mut Out, f: f64) -> std::io::Result<()> {
        if f.is_nan() {
            return out.write_all(output::NAN_COLOR_MARKER.as_bytes());
        }
        self.0.write_float(out, f)
    }

    #[inline]
    fn write_int<Out: Write>(&self, out: &mut Out, i: i64) -> std::io::Result<()> {
        self.0.write_int(out, i)
    }

    fn marks_nan(&self) -> bool {
        true
    }
}

/// Writes a rendered JSON body to `out`, colored when `-C` asks for it, a
/// block at a time (#5415).
fn write_json_body<Out: Write>(
    out: &mut Out,
    body: &[u8],
    config: &OutputConfig,
) -> std::io::Result<()> {
    if config.color_output {
        output::write_colorized_json(out, body, &config.color_scheme)
    } else {
        out.write_all(body)
    }
}

/// The bracket/brace-delimited, comma-and-indent-joined skeleton shared by
/// `print_json`'s and `print_owned_json`'s `Array`/`Object` arms (#3009
/// review): both walked a `len == 0` special case, a `compact` branch and a
/// pretty branch with identical comma/separator/indent placement, differing
/// only in what one element's own bytes are. Factored out so that skeleton
/// has one definition instead of four near-identical copies (two containers
/// x two printers) to keep in sync.
///
/// `write_item` gets `out` and one `T` (an array element, or an object's
/// `(key, value)` pair) and owns writing that element's bytes -- including,
/// for an object, the `"key":` prefix, since key escaping differs per
/// printer's `ascii_output` handling only in which string it escapes, not in
/// this skeleton.
///
/// `layout` bundles the four values `print_json`/`print_owned_json` already
/// compute together from `config`/`level` at the top of each function
/// (`compact` plus the three strings it gates) -- one group, not
/// `#[allow(clippy::too_many_arguments)]`'s usual `scratch`/`array_scratch`
/// situation of independent buffers that only look related.
/// Static newline + indentation tables so pretty-printing writes `\n` + indent
/// in a single `write_all` call with zero heap allocations at any depth.
const NL_SPACES: &[u8; 65] = b"\n                                                                ";
const SPACES: &[u8; 64] = b"                                                                ";
const NL_TABS: &[u8; 65] = b"\n\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t";
const TABS: &[u8; 64] = b"\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t";

/// Write `\n` followed by `indent` repeated `level` times with zero heap allocations.
#[inline]
fn write_newline_indent<Out: Write>(
    out: &mut Out,
    indent: &str,
    level: usize,
) -> std::io::Result<()> {
    let unit = indent.as_bytes();
    if level == 0 || unit.is_empty() {
        return out.write_all(b"\n");
    }
    let total = unit.len() * level;
    if unit[0] == b' ' {
        if total <= SPACES.len() {
            return out.write_all(&NL_SPACES[..=total]);
        }
        out.write_all(NL_SPACES)?;
        let mut rem = total - SPACES.len();
        while rem > 0 {
            let chunk = rem.min(SPACES.len());
            out.write_all(&SPACES[..chunk])?;
            rem -= chunk;
        }
        Ok(())
    } else if unit[0] == b'\t' {
        if total <= TABS.len() {
            return out.write_all(&NL_TABS[..=total]);
        }
        out.write_all(NL_TABS)?;
        let mut rem = total - TABS.len();
        while rem > 0 {
            let chunk = rem.min(TABS.len());
            out.write_all(&TABS[..chunk])?;
            rem -= chunk;
        }
        Ok(())
    } else {
        out.write_all(b"\n")?;
        for _ in 0..level {
            out.write_all(unit)?;
        }
        Ok(())
    }
}

struct JsonContainerLayout<'a> {
    compact: bool,
    indent: &'a str,
    level: usize,
}

fn write_json_container<Out, I, T>(
    out: &mut Out,
    items: I,
    len: usize,
    brackets: (u8, u8),
    layout: &JsonContainerLayout<'_>,
    mut write_item: impl FnMut(&mut Out, T) -> Result<()>,
) -> Result<()>
where
    Out: Write,
    I: IntoIterator<Item = T>,
{
    let (open, close) = brackets;
    let JsonContainerLayout {
        compact,
        indent,
        level,
    } = *layout;
    if len == 0 {
        out.write_all(&[open, close])?;
        return Ok(());
    }
    out.write_all(&[open])?;
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        if !compact {
            write_newline_indent(out, indent, level + 1)?;
        }
        write_item(out, item)?;
    }
    if !compact {
        write_newline_indent(out, indent, level)?;
    }
    out.write_all(&[close])?;
    Ok(())
}

/// Print a JqValue as JSON using the provided literal formatter.
///
/// This is the unified printer that handles JSON structure (arrays, objects,
/// indentation) while delegating literal formatting to the formatter.
///
/// **Since #5497 the recursion stops at jq's print depth**: anything more than
/// [`succinctly::jq::JQ_MAX_PRINT_DEPTH`] (256) levels down is written as jq's
/// `<skipped: too deep>` marker, so this writer never recurses past 257 levels
/// and the `MAX_VALUE_TREE_DEPTH` guard the rest of this comment describes was
/// removed from it as unreachable. The history stays for the ceiling's other
/// consumers.
///
/// Guarded against adversarially deep JSON input (thousands of nested
/// arrays/objects, which would otherwise recurse this writer once per
/// nesting level and overflow the stack) by the
/// [`succinctly::jq::MAX_VALUE_TREE_DEPTH`] ceiling (384) -- **not**
/// [`succinctly::jq::eval_generic::MAX_NESTING_DEPTH`] (256), despite this
/// function importing that constant too for an unrelated panic-message
/// check elsewhere in this file. Before #1819, this writer used
/// `MAX_NESTING_DEPTH` for its own guard, one level lower than
/// `MAX_VALUE_TREE_DEPTH` -- the ceiling every *other* value-tree consumer
/// in the binary already honors (`OwnedValue::to_json`, `compare_values`,
/// `eval.rs`'s own `to_owned`, `reconcile_presentation`,
/// `format_json_impl`). A value strictly between the two limits passed
/// every construction-time guard, started printing, and only failed
/// **mid-write** -- after this function had already flushed up to 256
/// levels of syntactically-incomplete JSON to `out` (`anyhow::ensure!`
/// fires per-level, so every shallower stack frame's own opening
/// delimiter is already written by the time a deeper frame raises).
/// Matching `MAX_VALUE_TREE_DEPTH` closes that gap: nothing that passes
/// this crate's own construction-time depth ceiling can trip a *stricter*
/// one at print time. This function's own measured debug-build crash
/// boundary is 600-700 (see `MAX_NESTING_DEPTH`'s doc comment), so 384
/// leaves the same order of headroom `MAX_VALUE_TREE_DEPTH` itself was
/// tuned against for its own tightest consumer (580) -- comfortably safe.
/// A pure-cursor document deeper than 384 (no `OwnedValue` construction
/// involved at all) still hits this same corrupted-partial-output pattern,
/// just at the higher threshold -- eliminating that residual would need a
/// depth pre-check ahead of any writing, which isn't cheap to do generically
/// for an arbitrary cursor; #1819 scopes this fix to closing the
/// construction/print ceiling mismatch, not that broader limitation.
/// Unlike `eval_generic::to_owned`'s own guard (a panic, since that
/// function sits too deep in the evaluator's hot path for a `Result`-based
/// fix), this one is a clean, catchable `anyhow` error: a query like the
/// bare identity `.` never materializes an `OwnedValue` tree at all (it
/// stays lazy, streaming straight from the `JsonCursor`), so `to_owned`'s
/// own guard never gets a chance to fire for it -- this is the one
/// recursive step that shape always goes through, and it already returns
/// `Result` and already threads a `level` parameter (previously used only
/// for indentation, reused here as the depth counter), so there's no reason
/// to give up the clean failure mode the way `to_owned` had to.
#[allow(clippy::too_many_arguments)] // STYLE-0004: `array_scratch` (#1643) joins `scratch`
                                     // (#1385) as a second recursion-threaded buffer with its own distinct element type -- each
                                     // exists solely to give one specific container arm (object, array) a shared allocation instead
                                     // of a fresh `Vec` per container, so bundling them into one struct would hide that they're
                                     // independent, not a related group the way `DirectEvalOptions`'s bools are.
fn print_json<F, Out, Wrd>(
    out: &mut Out,
    value: &JqValue<'_, Wrd>,
    formatter: &F,
    config: &OutputConfig,
    level: usize,
    scratch: &mut Vec<PreparedField>,
    // #1643: shared stack for the array arm's own single-walk validation,
    // same `base`/`truncate` discipline as `scratch` above and for the same
    // reason -- a fresh `Vec` per array measured as a real cost here, not
    // just for objects: the `arrays` perf-guard shape (#1523) is a top-level
    // array of ~100K 5-element arrays, so a fresh heap allocation per *inner*
    // array (100K of them) was still enough on its own to push
    // `arrays_identity` over the 5% threshold even after the double-walk fix
    // removed the dominant cost. Holds `(bp_pos, value_start)` pairs -- see
    // `PreparedField::value_start`'s doc comment for why `usize::MAX` is the
    // sentinel rather than `Option<usize>`.
    array_scratch: &mut Vec<(usize, usize)>,
    // #1643: when `value` is a `JqValue::Cursor` and the caller has
    // *already* called `text_position()` on it (to check the delimiter
    // preceding it against a sibling), it's passed through here so the
    // `Cursor` arm below can call `value_at` instead of `value` --
    // `text_position()` is a rank/select lookup, not free, and every
    // array/object element already pays for it once at the call site.
    // `None` for a value with no such caller-side lookup (the top-level
    // call, or any non-`Cursor` variant, which ignores this either way).
    known_text_pos: Option<usize>,
) -> Result<()>
where
    F: LiteralFormatter,
    Out: Write,
    Wrd: Clone + AsRef<[u64]>,
{
    // STYLE-0013-TAIL: same pre-resolved-position shape as
    // `validate_json_delimiters` above -- an explicit `is_empty()` arm
    // checking `trailing_element_gap_ok(open_pos + 1, ..)`, which is
    // `container_gap_ok`'s body, and a `last_gap_end` arm for the rest. Both
    // halves are covered, so this is not a #2594 site; it simply cannot
    // route through a helper that dispatches on `Option<last>` instead of
    // taking the gap position it already holds.
    // STYLE-0013: the object arm below calls `preceding_gap_ok` directly,
    // not `key_delimiter_ok`/`value_delimiter_ok` -- this is the streaming
    // writer's own single-walk validate-then-write pass (#1643), reusing
    // `k.start()`/`field.value_cursor().text_position()` this same walk
    // already resolved to build the output rather than a second decode.
    // Routing through the library-side wrappers only accepts an
    // already-resolved `DocumentValue`/cursor pair, which is exactly what
    // this walk is resolving for the first time as it goes.
    // #5497: past jq's print depth, jq's writer prints a marker where the value would be. A
    // formatter that marks a NaN writes text that is about to be colored, which takes the
    // marker's colored placeholder.
    if level > succinctly::jq::JQ_MAX_PRINT_DEPTH {
        let marker = output::SkippedKind::of_jq_value(value).marker(formatter.marks_nan());
        return Ok(out.write_all(marker.as_bytes())?);
    }
    // `config.compact` alone: `--indent 0` sets an empty indent with `compact` false, and jq
    // 1.8 prints that with its newlines and no indentation (jqlang/jq#3232, "Fix `--indent 0`
    // implicitly enabling `--compact-output`"; #7605). jq 1.7.1 printed it compactly, which
    // #3155 had pinned on every route. `format_json` (`output.rs`) reads the same flag.
    let compact = config.compact;
    let indent = config.indent_string.as_str();
    let space_after_colon = if compact { "" } else { " " };
    let container_layout = JsonContainerLayout {
        compact,
        indent,
        level,
    };

    match value {
        JqValue::Null => out.write_all(b"null")?,
        JqValue::Bool(true) => out.write_all(b"true")?,
        JqValue::Bool(false) => out.write_all(b"false")?,
        JqValue::Int(n) => formatter.write_int(out, *n)?,
        JqValue::Float(f) => formatter.write_float(out, *f)?,
        JqValue::RawNumber(bytes) => {
            formatter.write_raw_number(out, bytes)?;
        }
        JqValue::NumberLiteral(literal) => {
            formatter.write_raw_number(out, literal.as_bytes())?;
        }
        JqValue::Cursor(c) => {
            use succinctly::json::light::StandardJson;
            // #1643: reuse the caller's `text_position()` lookup when it
            // handed one in, instead of `value()` redoing it -- see
            // `known_text_pos`'s own doc comment above. Kept as its own
            // binding (rather than only inside the `Some` arm below) so the
            // container arms further down can reuse it for #1676's
            // trailing/empty-gap check without a second rank/select call.
            let container_pos = known_text_pos.or_else(|| c.text_position());
            let resolved = match container_pos {
                Some(text_pos) => c.value_at(text_pos),
                None => StandardJson::Error("invalid cursor position"),
            };
            match resolved {
                StandardJson::Null => out.write_all(b"null")?,
                StandardJson::Spelled(kind, _) => {
                    out.write_all(kind.canonical_text().as_bytes())?;
                }
                StandardJson::Bool(true) => out.write_all(b"true")?,
                StandardJson::Bool(false) => out.write_all(b"false")?,
                // A cursor can point into reindex-bridge text: its tokens
                // print as the value they stand for, never as a spelling
                // (#3034) -- the `JqValue::Float` arm above.
                StandardJson::Number(n) => match n.bridge_value() {
                    Some(f) => formatter.write_float(out, f)?,
                    None => formatter.write_raw_number(out, n.raw_bytes())?,
                },
                StandardJson::String(s) => {
                    // Zero-copy optimization when the source span needs no
                    // re-encoding under jq's own escape convention -- see
                    // `write_json_string_zero_copy`'s own doc comment
                    // (#2591/#2592) for the raw-DEL-byte exception.
                    let (raw, escaped, has_del) = s.raw_and_escaped();
                    write_json_string_zero_copy(out, raw, escaped, has_del, s, config)?;
                }
                StandardJson::Array(elements) => {
                    if elements.is_empty() {
                        // #1676: a stray `,`/`:` inside an apparently-empty
                        // array (`[,]`) -- cheap since there's no subtree
                        // to scan, just the gap between `[` and `]`.
                        if let Some(open_pos) = container_pos {
                            if !c.trailing_element_gap_ok(open_pos + 1, b']') {
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(c.text()),
                                )
                                .into());
                            }
                        }
                        out.write_all(b"[]")?;
                    } else {
                        // #1643: validate every element's preceding
                        // delimiter *before* writing anything, same
                        // discipline as the object arm below. Since #3265
                        // `out` is a per-record buffer, so this fails fast
                        // rather than guarding stdout.
                        //
                        // Walked exactly once: a first cut called
                        // `elements.cursor_iter()` a second time for the
                        // write loop, re-navigating the same BP siblings
                        // it had just walked for the check -- the same
                        // shape of re-walk the object arm's own comment
                        // below measured at 8-9% of `sjq '.'` over a 10 MB
                        // document, and here it cost 12-15% of instruction
                        // count on a large flat array (#1643 perf-guard
                        // failure, arrays_identity). Recording each
                        // element's BP position -- not a whole
                        // `JsonCursor`, for the same reason `PreparedField`
                        // hoists `text`/`index` into `Frame` rather than
                        // storing them per element -- plus its
                        // already-resolved `text_position()` lets the
                        // write loop reconstruct the cursor via
                        // `Frame::cursor` instead of re-deriving it.
                        //
                        // `array_scratch` is the shared buffer threaded
                        // through the whole recursion (see its own doc
                        // comment on `print_json`'s signature): this
                        // array's elements occupy `base..`, a nested array
                        // appends past that and truncates back on the way
                        // out, same stack discipline `scratch` already uses
                        // for object fields.
                        let frame = Frame {
                            text: c.text(),
                            index: c.index(),
                        };
                        let base = array_scratch.len();
                        // #1676: the last element's own end position (cheap
                        // for a scalar; `None` for a container -- see
                        // `scalar_text_end`'s own doc comment) lets a
                        // trailing `,` before `]` (`[1,2,]`) be caught
                        // below, before anything is written. Reuses `pos`
                        // (already resolved by `check_preceding_delimiter`)
                        // via `value_at` rather than `child_cursor.value()`,
                        // which would re-derive the same position a second
                        // time -- see `scalar_text_end`'s own doc comment on
                        // why that matters on this hot path specifically.
                        // Resolved for the last element only, after the
                        // loop: every element's value used to be built here
                        // and discarded, and since #3222 building a number
                        // validates its span.
                        let mut last_child = None;
                        for (i, child_cursor) in elements.cursor_iter().enumerate() {
                            let pos = check_preceding_delimiter(&child_cursor, i)?;
                            array_scratch
                                .push((child_cursor.bp_position(), pos.unwrap_or(usize::MAX)));
                            last_child = Some((child_cursor, pos));
                        }
                        let last_gap_end = last_child.and_then(|(child_cursor, pos)| {
                            pos.and_then(|s| child_cursor.last_child_text_end(s))
                        });
                        if let Some(gap_start) = last_gap_end {
                            if !c.trailing_element_gap_ok(gap_start, b']') {
                                array_scratch.truncate(base);
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(c.text()),
                                )
                                .into());
                            }
                        }
                        if compact {
                            out.write_all(b"[")?;
                            for i in base..array_scratch.len() {
                                let (bp, value_start) = array_scratch[i];
                                if i > base {
                                    out.write_all(b",")?;
                                }
                                let child_value = JqValue::Cursor(frame.cursor(bp));
                                let known_text_pos =
                                    (value_start != usize::MAX).then_some(value_start);
                                print_json(
                                    out,
                                    &child_value,
                                    formatter,
                                    config,
                                    level + 1,
                                    scratch,
                                    array_scratch,
                                    known_text_pos,
                                )?;
                            }
                            out.write_all(b"]")?;
                        } else {
                            out.write_all(b"[")?;
                            for i in base..array_scratch.len() {
                                let (bp, value_start) = array_scratch[i];
                                if i > base {
                                    out.write_all(b",")?;
                                }
                                write_newline_indent(out, indent, level + 1)?;
                                let child_value = JqValue::Cursor(frame.cursor(bp));
                                let known_text_pos =
                                    (value_start != usize::MAX).then_some(value_start);
                                print_json(
                                    out,
                                    &child_value,
                                    formatter,
                                    config,
                                    level + 1,
                                    scratch,
                                    array_scratch,
                                    known_text_pos,
                                )?;
                            }
                            write_newline_indent(out, indent, level)?;
                            out.write_all(b"]")?;
                        }
                        array_scratch.truncate(base);
                    }
                }
                StandardJson::Object(fields) => {
                    if fields.is_empty() {
                        // #1676: a stray `,`/`:` inside an apparently-empty
                        // object (`{,}`) -- same reasoning as the array
                        // arm's own empty-case check above.
                        if let Some(open_pos) = container_pos {
                            if !c.trailing_element_gap_ok(open_pos + 1, b'}') {
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(c.text()),
                                )
                                .into());
                            }
                        }
                        out.write_all(b"{}")?;
                    } else {
                        // #1385: jq collapses a repeated key to its first
                        // position holding its last value, so the printer --
                        // the only place a cursor-backed object reaches
                        // output -- must too. That one change settles `.`,
                        // `.[0]`, `first(.[])` and `last(.[])` together: they
                        // diverged only because the value arriving here was
                        // still a cursor.
                        //
                        // A source-preserving convention keeps every
                        // occurrence *on output*. Reproducing the input
                        // verbatim is that extension's purpose, and ADR-0018
                        // rule 5 allows it because no reference-defined
                        // filter is perturbed. The evaluator is not exempt --
                        // see `docs/compliance/jq/limitations.md`.
                        //
                        // The field list is walked exactly once. `uncons` is
                        // BP navigation -- two sibling hops per field -- so
                        // re-walking it purely to probe for duplicates cost
                        // 8-9% of `sjq '.'` over a 10 MB document, an order
                        // more than the key text scan did. Recording each
                        // key's span on the way past costs nothing extra and
                        // hands the write loops below a span they no longer
                        // have to find for themselves.
                        //
                        // `scratch` is one buffer shared by the whole
                        // recursion, used as a stack: this object's fields
                        // occupy `base..end`, a nested object appends past
                        // `end` and truncates back on the way out. A fresh
                        // `Vec` per object instead measured ~3% on the same
                        // document -- small objects are the common case, so
                        // the allocator traffic showed up rather than the
                        // copying.
                        let frame = Frame {
                            text: c.text(),
                            index: c.index(),
                        };
                        let base = scratch.len();
                        // Driven by `uncons` rather than `for field in fields`
                        // so the walk's final position survives the loop: the
                        // `Iterator` adaptor discards it, and recovering it
                        // afterwards would mean a second `uncons` per field --
                        // the very re-walk the comment above measured at 8-9%
                        // of `sjq '.'` over 10 MB. This is the same single
                        // walk, just keeping its own tail.
                        let mut remaining = fields;
                        let mut field_index = 0usize;
                        // #1676: mirrors the array arm's own tracking, for
                        // the last field's *value* rather than an element --
                        // resolved after the loop, for the last field only.
                        let mut last_value = None;
                        while let Some((field, rest)) = remaining.uncons() {
                            // The `_` arm is *not* unreachable, whatever this
                            // comment used to claim: nothing enforces the JSON
                            // grammar on the default path, so `{invalid: 1}`
                            // reaches here with a bareword key (#1194). It
                            // used to record an empty span, which
                            // `write_object_key` then wrote as nothing at all
                            // -- including the colon -- producing `{1}`.
                            //
                            // Raised here rather than left to
                            // `write_object_key` so the whole object is
                            // rejected before its opening `{` goes out: that
                            // one still raises, but by then the brace has been
                            // written and stdout carries a stray `{`.
                            let StandardJson::String(k) = field.key() else {
                                scratch.truncate(base);
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(frame.text),
                                )
                                .into());
                            };
                            // #1643: this key must be preceded by a `,` (or
                            // nothing, if it's the object's first field), and
                            // its value must be preceded by a `:` -- neither
                            // is enforced anywhere else on this path. See
                            // `preceding_gap_ok` for why a missing/doubled
                            // trailing comma is what this catches, not a
                            // trailing one. `k.start()` reuses the position
                            // `field.key()` just resolved above rather than
                            // asking `field.key_cursor()` to re-derive it.
                            let key_start = k.start();
                            let value_start = field.value_cursor().text_position();
                            if let Some(value_start) = value_start {
                                let comma_expected =
                                    if field_index == 0 { None } else { Some(b',') };
                                if !preceding_gap_ok(frame.text, key_start, comma_expected)
                                    || !preceding_gap_ok(frame.text, value_start, Some(b':'))
                                {
                                    scratch.truncate(base);
                                    return Err(MalformedJsonError::new(
                                        EvalError::malformed_json_text(frame.text),
                                    )
                                    .into());
                                }
                            }
                            // #1676: same last-child tracking as the array
                            // arm, reusing `value_start` via `value_at`
                            // rather than `field.value_cursor().value()`,
                            // which would re-derive it.
                            last_value = Some((field.value_cursor(), value_start));
                            let (raw, escaped, has_del) = k.raw_and_escaped();
                            scratch.push(PreparedField {
                                key_bp: field.key_cursor().bp_position(),
                                value_bp: field.value_cursor().bp_position(),
                                value_start: value_start.unwrap_or(usize::MAX),
                                raw_start: key_start,
                                raw_len: raw.len(),
                                escaped,
                                has_del,
                            });
                            remaining = rest;
                            field_index += 1;
                        }
                        // An odd number of BP children means the text was
                        // never `key: value` -- `{invalid}`, `{"a"}`, or the
                        // trailing `2` of `{invalid, "b":2}`. `uncons` drops
                        // that child silently, so without this the object
                        // printed as `{}` (or one field short) at exit 0
                        // (#1194). Checked before the opening `{` is written
                        // so the raise leaves no partial record behind.
                        //
                        // Free for a well-formed object: the walk ends with a
                        // `None` key cursor, which `ends_unpaired` answers
                        // without touching the BP tree at all.
                        if remaining.ends_unpaired() {
                            scratch.truncate(base);
                            return Err(MalformedJsonError::new(EvalError::malformed_json_text(
                                frame.text,
                            ))
                            .into());
                        }
                        let last_gap_end = last_value.and_then(|(value_cursor, value_start)| {
                            value_start.and_then(|s| value_cursor.last_child_text_end(s))
                        });
                        if let Some(gap_start) = last_gap_end {
                            if !c.trailing_element_gap_ok(gap_start, b'}') {
                                scratch.truncate(base);
                                return Err(MalformedJsonError::new(
                                    EvalError::malformed_json_text(frame.text),
                                )
                                .into());
                            }
                        }
                        // The collapse compacts this object's own slots,
                        // `base..base + count`; the slots after them stay
                        // where they are until the truncate below, so a
                        // nested object still appends past the end.
                        let count = if !config.convention.preserves_source_values() {
                            match collapse_duplicate_fields(&mut scratch[base..], &frame) {
                                Ok(count) => count,
                                Err(e) => {
                                    scratch.truncate(base);
                                    return Err(MalformedJsonError::new(e).into());
                                }
                            }
                        } else {
                            scratch.len() - base
                        };
                        if config.sort_keys && count > 1 {
                            if let Err(e) =
                                sort_cursor_object_fields(&mut scratch[base..base + count], &frame)
                            {
                                scratch.truncate(base);
                                return Err(e);
                            }
                        }

                        out.write_all(b"{")?;
                        for i in 0..count {
                            let field = scratch[base + i];
                            if i > 0 {
                                out.write_all(b",")?;
                            }
                            if !compact {
                                write_newline_indent(out, indent, level + 1)?;
                            }
                            write_object_key(out, &frame, &field, config, space_after_colon)?;
                            let child_value = JqValue::Cursor(frame.cursor(field.value_bp));
                            // #1643: `value_start` was already resolved by
                            // the check above (or is the sentinel, if that
                            // check's own lookup came back `None`) -- see
                            // `PreparedField::value_start`'s doc comment.
                            let known_text_pos =
                                (field.value_start != usize::MAX).then_some(field.value_start);
                            print_json(
                                out,
                                &child_value,
                                formatter,
                                config,
                                level + 1,
                                scratch,
                                array_scratch,
                                known_text_pos,
                            )?;
                        }
                        if !compact {
                            write_newline_indent(out, indent, level)?;
                        }
                        out.write_all(b"}")?;
                        // Hand this object's slots back to the shared stack.
                        // Without it the buffer would keep every field of
                        // every object printed so far, growing with the whole
                        // document rather than with its nesting depth.
                        scratch.truncate(base);
                    }
                }
                // A structurally malformed value the semi-index accepted as a
                // span but could not classify (`[xyz123]`, `[tru]`). An
                // earlier attempt to raise here predated `MalformedJsonError`
                // (added for the object-member check just above): without
                // it, bailing produced a truncated document at a *generic*
                // exit 1 -- worse on every axis than the silent `null` it
                // replaced, so it was reverted back to `null` (#1194). That
                // convention exists now, so reuse it: a clean diagnostic and
                // jq's own exit 5 instead of a silent wrong answer (#1641).
                // Since #3265 `out` is the record buffer, so the siblings
                // already rendered here never reach stdout.
                StandardJson::Error(_) => {
                    return Err(
                        MalformedJsonError::new(EvalError::malformed_json_text(c.text())).into(),
                    );
                }
            }
        }
        JqValue::String(s) => {
            write_json_string_escaped(out, s, config.ascii_output)?;
        }
        JqValue::Array(arr) => {
            write_json_container(
                out,
                arr.iter(),
                arr.len(),
                (b'[', b']'),
                &container_layout,
                |out, v| {
                    // #3909: an element that is a cursor (a `LazySeq`'s) is
                    // echoed whole when it can be, not walked field by field.
                    if let Some(span) = echoable_span(v, config, level + 1) {
                        return Ok(out.write_all(span.as_bytes())?);
                    }
                    print_json(
                        out,
                        v,
                        formatter,
                        config,
                        level + 1,
                        scratch,
                        array_scratch,
                        None,
                    )
                },
            )?;
        }
        JqValue::Object(obj) => {
            if config.sort_keys && obj.len() > 1 {
                print_jq_object_sorted(
                    out,
                    obj,
                    formatter,
                    config,
                    level,
                    &container_layout,
                    scratch,
                    array_scratch,
                )?;
            } else {
                write_json_container(
                    out,
                    obj.iter(),
                    obj.len(),
                    (b'{', b'}'),
                    &container_layout,
                    |out, (k, v)| {
                        write_json_string_escaped(out, k, config.ascii_output)?;
                        out.write_all(if compact { b":" } else { b": " })?;
                        // #3909: as the array arm above.
                        if let Some(span) = echoable_span(v, config, level + 1) {
                            return Ok(out.write_all(span.as_bytes())?);
                        }
                        print_json(
                            out,
                            v,
                            formatter,
                            config,
                            level + 1,
                            scratch,
                            array_scratch,
                            None,
                        )
                    },
                )?;
            }
        }
        // Genuinely lazy: stream each key's raw bytes straight from its
        // cursor, same zero-copy convention as `JqValue::Cursor`'s
        // `StandardJson::Object` arm above — never collects a `Vec<String>`
        // first. Compact/pretty duplicated as two full loops, matching the
        // `StandardJson::Array`/`StandardJson::Object` arms above rather
        // than branching mid-loop.
        JqValue::LazyKeysArray { fields, collapse } => {
            use succinctly::json::light::StandardJson as SJ;
            // The unpaired-child half of #1194, checked before the `[` --
            // it is O(1) (`ends_unpaired` answers from a `None` cursor
            // without touching the BP tree), so it is free on well-formed
            // input.
            //
            // The non-string-key half is *not* checked up front, and that is
            // deliberate. This writer streams straight to `out` and cannot
            // rewind, so catching it early would mean a second walk over
            // every key -- and `keys_unsorted` over a 2 MB `wide` document is
            // one of the workloads `scripts/perf-guard.py` pins precisely
            // because it is sensitive to exactly that. The per-key arms below
            // raise instead, after the bracket and earlier keys are
            // rendered. Since #3265 that render goes to the record buffer in
            // `write_output_jq_value`, so stdout gets none of it.
            if let Some(tail) = fields.unpaired_tail() {
                return Err(
                    MalformedJsonError::new(EvalError::malformed_json_text(tail.text())).into(),
                );
            }
            if fields.is_empty() {
                out.write_all(b"[]")?;
            } else if compact {
                out.write_all(b"[")?;
                // Iterated by `by_ref` so the walk's own
                // answer to "did this object end on an orphan?" survives it
                // (#1194). `unpaired_tail` above cannot see that: asked of
                // the list's *head* it reports only on the first child, so
                // `{"a":1, invalid}` reads as well formed there and used to
                // print a complete, wrong `["a"]` at exit 0.
                let mut keys = DistinctKeyCursors::new(fields, *collapse);
                let mut doc_text: Option<&[u8]> = None;
                for (i, (key, key_cursor)) in keys.by_ref().enumerate() {
                    if i > 0 {
                        out.write_all(b",")?;
                    }
                    doc_text = Some(key_cursor.text());
                    let SJ::String(k) = key else {
                        // Reachable, and the reason this raise comes after
                        // the `[` is rendered: the check above it is the
                        // O(1) `unpaired_tail` one, which catches `{invalid}`
                        // but says nothing about a key's *type*. Catching
                        // that before the bracket would need a second walk
                        // over every key, on a path `scripts/perf-guard.py`
                        // pins -- so it is caught here instead, after the
                        // bracket is already out. Raising still beats the
                        // `[,"b"]` this used to print at exit 0 (#1194); see
                        // `docs/compliance/jq/limitations.md`.
                        return Err(MalformedJsonError::new(EvalError::malformed_json_text(
                            key_cursor.text(),
                        ))
                        .into());
                    };
                    // Zero-copy optimization when the source span needs no
                    // re-encoding under jq's own escape convention -- see
                    // `write_json_string_zero_copy`'s own doc comment
                    // (#2591/#2592) for the raw-DEL-byte exception.
                    let (raw, escaped, has_del) = k.raw_and_escaped();
                    write_json_string_zero_copy(out, raw, escaped, has_del, k, config)?;
                }
                bail_if_keys_malformed(&keys, doc_text)?;
                out.write_all(b"]")?;
            } else {
                out.write_all(b"[")?;
                // See the compact branch above for why the iterator is kept
                // alive past the loop (#1194).
                let mut keys = DistinctKeyCursors::new(fields, *collapse);
                let mut doc_text: Option<&[u8]> = None;
                for (i, (key, key_cursor)) in keys.by_ref().enumerate() {
                    if i > 0 {
                        out.write_all(b",")?;
                    }
                    doc_text = Some(key_cursor.text());
                    write_newline_indent(out, indent, level + 1)?;
                    let SJ::String(k) = key else {
                        return Err(MalformedJsonError::new(EvalError::malformed_json_text(
                            key_cursor.text(),
                        ))
                        .into());
                    };
                    let (raw, escaped, has_del) = k.raw_and_escaped();
                    write_json_string_zero_copy(out, raw, escaped, has_del, k, config)?;
                }
                bail_if_keys_malformed(&keys, doc_text)?;
                write_newline_indent(out, indent, level)?;
                out.write_all(b"]")?;
            }
        }
        // Genuinely lazy, same convention as `LazyKeysArray` above: no
        // `Vec<OwnedValue::Int>`/child `JqValue`s ever built, just ASCII
        // digits written straight to `out` (#684).
        JqValue::LazyIndexRange(len) => {
            let mut num_buf = [0u8; 20];
            if *len == 0 {
                out.write_all(b"[]")?;
            } else if compact {
                out.write_all(b"[")?;
                for i in 0..*len {
                    if i > 0 {
                        out.write_all(b",")?;
                    }
                    out.write_all(format_u64_bytes(i as u64, &mut num_buf))?;
                }
                out.write_all(b"]")?;
            } else {
                out.write_all(b"[")?;
                for i in 0..*len {
                    if i > 0 {
                        out.write_all(b",")?;
                    }
                    write_newline_indent(out, indent, level + 1)?;
                    out.write_all(format_u64_bytes(i as u64, &mut num_buf))?;
                }
                write_newline_indent(out, indent, level)?;
                out.write_all(b"]")?;
            }
        }
    }
    Ok(())
}

/// [`print_json`]'s twin for a result that is **already owned** (#3009).
///
/// `GenericResult::Owned`/`ManyOwned`/`Partial` and the sorted-`keys` arm all
/// hand `jq_runner` a finished `OwnedValue`. Printing it used to mean
/// rebuilding it as a `JqValue` first (`JqValue::try_from_owned`), which
/// walks the tree object by object, freeing each source map and immediately
/// allocating the destination one. Since #3000 the two enums are 32 and 40
/// bytes, so those two chunk sizes land in different allocator bins and
/// nothing freed fits what is asked for next -- DHAT on
/// `wide_10mb | to_entries` measured *less* live heap at peak than the
/// pre-#3000 base (454 MB vs 533 MB) with more RSS, the difference being
/// holes. See ADR-0024 option G.
///
/// **This function's contract is byte-for-byte equality with
/// `print_json(&JqValue::try_from_owned(v))`, not "correct JSON".** That is
/// achievable by construction rather than by care, because
/// `JqValue::from_owned_at_depth` (`src/jq/lazy.rs`) is a total, structure-
/// preserving map from `OwnedValue`'s 7 variants onto 7 of `JqValue`'s: each
/// arm below is therefore the composition of that map with `print_json`'s
/// corresponding arm, and can be read off against it side by side.
/// `print_owned_json_matches_print_json_3009` sweeps the pair over every
/// output configuration rather than trusting the reading.
///
/// Two arms carry the whole risk, both number-shaped:
///
/// - `NumberLiteral`'s `NumberRepr` is **deliberately discarded** (`_`), the
///   way `from_owned_at_depth` discards it. It is not spare information to
///   make use of here: `stream.rs`'s own owned writer does dispatch on it,
///   and that is exactly why it prints `null` for `1e400` where this path
///   must print `1E+400` (pinned in `tests/jq_cli_tests.rs`). The `_` is
///   load-bearing.
/// - Every scalar goes through the caller's `F: LiteralFormatter` rather
///   than any local formatting. That is what keeps a computed `infinite`
///   printing as `1.7976931348623157e+308`: the non-finite rule lives in
///   `format_float`'s `nonfinite_display_string` call, and re-deriving it
///   here would be a second copy to drift.
///
/// No `scratch`/`array_scratch`/`known_text_pos`: those exist for
/// `print_json`'s `Cursor` arm, and `Cursor`/`RawNumber`/`LazyKeysArray`/
/// `LazyIndexRange` are all unreachable from an owned tree.
///
/// Past [`succinctly::jq::JQ_MAX_PRINT_DEPTH`] levels it writes jq's
/// `<skipped: too deep>` marker, as `print_json` does (#5497), so it never
/// recurses past 257 levels. The depth `ensure!` it used to mirror from
/// `print_json` went with that. An over-deep owned value used to be refused before any byte was
/// written; #5554 retired that refusal, so this marker is the only bound and is what such a value
/// prints. `print_owned_json_stops_at_print_depth_3009` pins it.
fn print_owned_json<F, Out>(
    out: &mut Out,
    value: &OwnedValue,
    formatter: &F,
    config: &OutputConfig,
    level: usize,
) -> Result<()>
where
    F: LiteralFormatter,
    Out: Write,
{
    // #5497: as in `print_json`.
    if level > succinctly::jq::JQ_MAX_PRINT_DEPTH {
        let marker = output::SkippedKind::of(value).marker(formatter.marks_nan());
        return Ok(out.write_all(marker.as_bytes())?);
    }
    // `config.compact` alone: `--indent 0` sets an empty indent with `compact` false, and jq
    // 1.8 prints that with its newlines and no indentation (jqlang/jq#3232, "Fix `--indent 0`
    // implicitly enabling `--compact-output`"; #7605). jq 1.7.1 printed it compactly, which
    // #3155 had pinned on every route. `format_json` (`output.rs`) reads the same flag.
    let compact = config.compact;
    let indent = config.indent_string.as_str();
    let container_layout = JsonContainerLayout {
        compact,
        indent,
        level,
    };

    match value {
        OwnedValue::SpelledScalar(kind, _) => {
            return print_owned_json(out, &kind.canonical(), formatter, config, level);
        }
        OwnedValue::Null => out.write_all(b"null")?,
        OwnedValue::Bool(true) => out.write_all(b"true")?,
        OwnedValue::Bool(false) => out.write_all(b"false")?,
        OwnedValue::Int(n) => formatter.write_int(out, *n)?,
        OwnedValue::Float(f) => formatter.write_float(out, *f)?,
        // The `_` on the repr is load-bearing -- see this function's doc.
        //
        // A computed NaN is a literal whose text is `null` and whose repr says
        // NaN, so a marking formatter reads it from there (#5415).
        OwnedValue::NumberLiteral(succinctly::jq::NumberRepr::Float(f), _)
            if formatter.marks_nan() && f.is_nan() =>
        {
            out.write_all(output::NAN_COLOR_MARKER.as_bytes())?;
        }
        OwnedValue::NumberLiteral(_, literal) => {
            formatter.write_raw_number(out, literal.as_bytes())?;
        }
        OwnedValue::String(s) => {
            write_json_string_escaped(out, s, config.ascii_output)?;
        }
        OwnedValue::Array(arr) => {
            write_json_container(
                out,
                arr.iter(),
                arr.len(),
                (b'[', b']'),
                &container_layout,
                |out, v| print_owned_json(out, v, formatter, config, level + 1),
            )?;
        }
        OwnedValue::Object(obj) => {
            if config.sort_keys && obj.len() > 1 {
                print_owned_object_sorted(out, obj, formatter, config, level, &container_layout)?;
            } else {
                write_json_container(
                    out,
                    obj.iter(),
                    obj.len(),
                    (b'{', b'}'),
                    &container_layout,
                    |out, (k, v)| {
                        write_json_string_escaped(out, k, config.ascii_output)?;
                        out.write_all(if compact { b":" } else { b": " })?;
                        print_owned_json(out, v, formatter, config, level + 1)
                    },
                )?;
            }
        }
    }
    Ok(())
}

/// Out-of-line `-S` key sorter for cursor-backed JSON objects so the recursive
/// `print_json` frame stays small when `-S` is off.
#[cold]
#[inline(never)]
fn sort_cursor_object_fields<Wrd: Clone + AsRef<[u64]>>(
    fields_slice: &mut [PreparedField],
    frame: &Frame<'_, Wrd>,
) -> Result<()> {
    let text = frame.text;
    if fields_slice.iter().all(|f| !f.escaped) {
        succinctly::util::sort::sort_slice_by(fields_slice, |a, b| {
            let ra = a.raw(text);
            let rb = b.raw(text);
            let ka = ra.get(1..ra.len().saturating_sub(1)).unwrap_or(ra);
            let kb = rb.get(1..rb.len().saturating_sub(1)).unwrap_or(rb);
            ka.cmp(kb)
        });
    } else {
        let mut keyed: Vec<(Cow<'_, str>, bool, PreparedField)> =
            Vec::with_capacity(fields_slice.len());
        let mut any_fallback = false;
        for &field in fields_slice.iter() {
            let raw = field.raw(text);
            let inner = raw.get(1..raw.len().saturating_sub(1)).unwrap_or(raw);
            let (key, is_fallback) = if !field.escaped {
                match std::str::from_utf8(inner) {
                    Ok(s) => (Cow::Borrowed(s), false),
                    Err(_) => (String::from_utf8_lossy(inner), true),
                }
            } else {
                match frame.cursor(field.key_bp).value() {
                    StandardJson::String(k) => match k.as_str() {
                        Ok(s) => (s, false),
                        Err(_) => (String::from_utf8_lossy(inner), true),
                    },
                    _ => {
                        return Err(MalformedJsonError::new(EvalError::malformed_json_text(
                            frame.text,
                        ))
                        .into());
                    }
                }
            };
            any_fallback |= is_fallback;
            keyed.push((key, is_fallback, field));
        }
        succinctly::util::sort::sort_slice_by(&mut keyed, |a, b| a.0.cmp(&b.0));
        if any_fallback {
            for pair in keyed.windows(2) {
                if pair[0].0 == pair[1].0 && (pair[0].1 || pair[1].1) {
                    return Err(decode_failure_malformed("object key is ambiguous"));
                }
            }
        }
        for (dst, (_, _, field)) in fields_slice.iter_mut().zip(keyed) {
            *dst = field;
        }
    }
    Ok(())
}

/// Out-of-line `-S` object writer for `JqValue::Object` so the recursive
/// `print_json` frame stays small when `-S` is off.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn print_jq_object_sorted<'a, F, Out, Wrd>(
    out: &mut Out,
    obj: &succinctly::jq::ObjectMapOf<JqValue<'a, Wrd>>,
    formatter: &F,
    config: &OutputConfig,
    level: usize,
    container_layout: &JsonContainerLayout<'_>,
    scratch: &mut Vec<PreparedField>,
    array_scratch: &mut Vec<(usize, usize)>,
) -> Result<()>
where
    F: LiteralFormatter,
    Out: Write,
    Wrd: Clone + AsRef<[u64]>,
{
    let compact = config.compact;
    let mut sorted: Vec<(&str, &JqValue<'a, Wrd>)> = obj.iter().collect();
    succinctly::util::sort::sort_slice_by(&mut sorted, |a, b| a.0.cmp(b.0));
    write_json_container(
        out,
        sorted,
        obj.len(),
        (b'{', b'}'),
        container_layout,
        |out, (k, v)| {
            write_json_string_escaped(out, k, config.ascii_output)?;
            out.write_all(if compact { b":" } else { b": " })?;
            if let Some(span) = echoable_span(v, config, level + 1) {
                return Ok(out.write_all(span.as_bytes())?);
            }
            print_json(
                out,
                v,
                formatter,
                config,
                level + 1,
                scratch,
                array_scratch,
                None,
            )
        },
    )
}

/// Out-of-line `-S` object writer for `OwnedValue::Object` so the recursive
/// `print_owned_json` frame stays small when `-S` is off.
#[cold]
#[inline(never)]
fn print_owned_object_sorted<F, Out>(
    out: &mut Out,
    obj: &succinctly::jq::ObjectMapOf<OwnedValue>,
    formatter: &F,
    config: &OutputConfig,
    level: usize,
    container_layout: &JsonContainerLayout<'_>,
) -> Result<()>
where
    F: LiteralFormatter,
    Out: Write,
{
    let compact = config.compact;
    let mut sorted: Vec<(&str, &OwnedValue)> = obj.occurrences().collect();
    succinctly::util::sort::sort_slice_by(&mut sorted, |a, b| a.0.cmp(b.0));
    let count = sorted.len();
    write_json_container(
        out,
        sorted,
        count,
        (b'{', b'}'),
        container_layout,
        |out, (k, v)| {
            write_json_string_escaped(out, k, config.ascii_output)?;
            out.write_all(if compact { b":" } else { b": " })?;
            print_owned_json(out, v, formatter, config, level + 1)
        },
    )
}

/// Format a value as JSON.
fn format_json(value: &OwnedValue, config: &OutputConfig) -> String {
    let json = format_json_text(value, config);
    if config.color_output {
        output::colorize_json(&json, &config.color_scheme)
    } else {
        json
    }
}

/// [`format_json`]'s text before it is colored: with `-C`, a NaN is
/// `NAN_COLOR_MARKER` rather than `null`, so it is only valid input to the
/// colorizer (#3413). Split out so a caller can color it in blocks (#5415).
fn format_json_text(value: &OwnedValue, config: &OutputConfig) -> String {
    let opts = JsonFormatOpts {
        indent: if config.compact {
            ""
        } else {
            &config.indent_string
        },
        compact: config.compact,
        sort_keys: config.sort_keys,
        ascii: config.ascii_output,
        // #2852: `-S`/`-a`/`-C`/`-s` used to reformat a `NumberLiteral`
        // regardless of `--preserve-input`, disagreeing with `print_json`'s
        // `JqCompatFormatter`/`PreserveFormatter` split on the default `-c`
        // route; #2874 replaced the `(control_escape, jq_compat)` pair that
        // fix left behind with the one convention value both routes now read.
        convention: config.convention,
        // Only meaningful alongside `JsonConvention::Preserve` (see
        // `JsonFormatOpts::json_sourced`'s own doc comment) -- jq mode
        // never consults it.
        json_sourced: false,
        // Only meaningful when actually colorizing below (#3413) -- a NaN's
        // marker text is not valid JSON on its own, so it must never reach
        // the non-colorized branch.
        mark_nan_for_color: config.color_output,
    };
    output::format_json(value, &opts)
}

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
