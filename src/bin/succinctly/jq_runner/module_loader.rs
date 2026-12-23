//! `import`, `include` and `~/.jq`: finding, loading and linking a program's modules.

use super::*;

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
pub(super) type FuncDefList = Vec<(String, Vec<Param>, Expr)>;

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
pub(super) const AUTO_LOAD_RUN_ID: u32 = 0;

/// Module loader for resolving and loading jq modules.
#[derive(Debug)]
pub struct ModuleLoader {
    /// Search path for modules (in order of priority): the current directory (#5327), then
    /// [`Self::lib_dirs`]
    search_path: Vec<PathBuf>,
    /// The library directories alone, which `modulemeta` searches (#5321)
    pub(super) lib_dirs: Vec<PathBuf>,
    /// The note a `module not found` on [`Self::search_path`] or [`Self::lib_dirs`] carries: jq
    /// cannot expand the `~/` of `~/.jq` or of a `-L` entry with `HOME` unset, and says so (#7608).
    pub(super) default_note: Option<String>,
    /// The directory a relative `search` entry in the main program's own directives is
    /// relative to: the working directory, or the `-f` file's directory (#5338)
    pub(super) prog_origin: PathBuf,
    /// jq's own directory, which a `search` entry's `$ORIGIN/` stands for (#5338)
    pub(super) jq_origin: PathBuf,
    /// Loaded modules, keyed by [`Self::run_key`] -- the same canonical-file
    /// key [`Self::run_ids`]/[`Self::run_origins`] intern by, not the literal
    /// path a caller happened to write (function definitions: name, params,
    /// body). Two different literal spellings of one module (`"dep"` from one
    /// includer, `"./dep"` from another) canonicalize to the same key here,
    /// so the module loads once regardless of how many spellings reach it
    /// (#2955) -- keying on the literal path used to let each spelling load
    /// and cache its own copy.
    pub(super) loaded_modules: BTreeMap<String, FuncDefList>,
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
    pub(super) deps_of: BTreeMap<u32, Vec<(usize, u32)>>,
    /// Each top-level `include`/non-data `import`'s `(decl_index, run id)`,
    /// exactly as [`Self::process_program`] resolved them via
    /// [`Self::run_id_for`] while wrapping their runs -- kept rather than
    /// re-derived from `Program`'s paths so [`Self::walk_modules`] does not
    /// repeat those filesystem lookups.
    pub(super) top_ids: Vec<(usize, u32)>,
}

/// A parsed `~/.jq` whose `include`/`import` directives are not resolved yet (#5339).
#[derive(Debug)]
struct DotJq {
    pub(super) program: Program,
    contents: String,
    pub(super) path: PathBuf,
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
    pub(super) entries: Vec<ReportEntry>,
    /// The trailer's `N compile errors`. Not always `entries.len()`: a missing
    /// module returns `1` for the level it stops, discarding what that level
    /// had counted, and the level that loaded a module adds that `1` to its
    /// own count.
    pub(super) errors: usize,
}

impl ModuleLoadError {
    /// A single directive failure, counted once.
    pub(super) fn single(entry: ReportEntry) -> Self {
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
    pub(super) path: PathBuf,
    pub(super) detail: String,
}

/// Print one [`ReportEntry`] the way jq prints it (#2703, #2956, #3573).
pub(super) fn print_report_entry(entry: &ReportEntry) {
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
pub(super) fn report_module_load_error(e: &ModuleLoadError) {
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
pub(super) enum BuildContextError {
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
pub(super) fn read_library(path: &Path) -> std::io::Result<String> {
    std::fs::read(path).map(|bytes| {
        String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    })
}

/// Strip Rust's `std::io::Error` Display's own `" (os error N)"` suffix,
/// which has no jq equivalent -- jq's C `strerror()` call never appends an
/// errno number. Leaves any other message untouched.
pub(super) fn strerror_only(e: &std::io::Error) -> String {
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
pub(super) fn load_file_detail(e: &std::io::Error) -> String {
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
pub(super) fn read_arg_file(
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
pub(super) fn jq_raw_file_text(bytes: Vec<u8>) -> String {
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

/// jq's `Bad JSON in --<flag> <name> <file>: <detail>` (#3051), `name` and `file` as the bytes of
/// their argv words (#7426).
pub(super) fn bad_arg_file(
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
pub(super) struct Target<'a> {
    pub(super) path: &'a str,
    search: Option<Vec<PathBuf>>,
    /// The note a `module not found` for `search` carries ([`unexpanded_home_note`]).
    search_note: Option<String>,
}

#[cfg(test)]
impl<'a> Target<'a> {
    /// A directive without `search` metadata, resolved on the default list.
    pub(super) const fn plain(path: &'a str) -> Self {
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
pub(super) fn directive_search(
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
pub(super) fn expand_search_entry_with(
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
pub(super) fn module_meta_outcome(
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
    pub(super) path: &'a str,
    /// A data import (`import "f" as $d;`), read from `{path}.json` rather
    /// than loaded as a module.
    pub(super) data: bool,
    /// The directories its `search` metadata names in place of the default list (#5338).
    search: Option<Vec<PathBuf>>,
    /// The note a `module not found` for `search` carries (#7608).
    search_note: Option<String>,
    /// A data import whose metadata says `raw: true`, read as text (#7645).
    pub(super) raw: bool,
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
    pub(super) default_note: Option<&'a str>,
    /// jq's own directory, which a `search` entry's `$ORIGIN/` stands for (#5338).
    pub(super) jq_origin: &'a Path,
    /// The modules already reached, by canonical file, whether or not they
    /// parsed: jq loads a module once, so a second path to it reports and
    /// counts nothing. Recorded when a module is finished, not when it starts,
    /// so a module still being walked is a cycle, not a repeat. A module that
    /// could not be read is never recorded, as jq never caches one (#7709).
    visited: BTreeSet<PathBuf>,
    /// The modules whose own directives are being walked, by canonical file.
    pub(super) chain: Vec<PathBuf>,
    pub(super) entries: Vec<ReportEntry>,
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
    pub(super) fn lib_dirs(&self) -> &[PathBuf] {
        &self.lib_dirs
    }

    /// The run id for `module_path`, interned by canonical file so the same
    /// module included and imported shares one id (#2951).
    ///
    /// Falls back to the path as written when the module cannot be resolved:
    /// the caller is about to fail the load anyway, and a run id is only ever
    /// a diagnostic key, never a correctness one -- `scan_scope` pairs a
    /// begin with an end by nesting, not by id.
    pub(super) fn run_id_for(&mut self, target: &Target<'_>) -> u32 {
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
    pub(super) fn ensure_module_loaded(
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
    pub(super) fn error_report_rank(&self) -> BTreeMap<u32, usize> {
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
pub(super) fn rewrite_namespaced_calls(expr: Expr) -> Expr {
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
