//! Output helpers shared by the jq and yq CLI runners.
//!
//! Exit codes, JSON string escaping, JSON pretty-printing, ANSI colorization
//! (including `JQ_COLORS` support), line-terminator selection (`Terminator`),
//! and build-configuration diagnostics.

use std::io::{BufWriter, Write};
use std::rc::Rc;

// Aliased: this module already has an `escape_json_body` of its own, which
// picks *which* convention to use; the library's runs a chosen writer.
use succinctly::jq::document::JsonConvention;
use succinctly::jq::escape::{
    escape_json_body as run_escaper, write_json_body_jq, write_json_body_jq_ascii,
    write_json_body_yq, write_json_body_yq_ascii,
};
use succinctly::jq::{
    assert_value_tree_depth, format_number_jq_compat, jq_bare_float_display,
    nonfinite_display_string, EvalError, JqSemantics, JqValue, NumberRepr, OwnedValue, StreamError,
    JQ_MAX_PRINT_DEPTH, SKIPPED_TOO_DEEP,
};
pub use succinctly::yaml::format_float_yq;

/// Which terminator follows a written value: NUL (`-0`/`--nul-output`),
/// a bare newline (the default), or nothing (jq's `-j`/`--join-output`). `nul`
/// wins over `join` in the jq runner's precedence -- verified against
/// real *jq* 1.7.1 (`--raw-output0 -j`, order-independent either way). yq has
/// no join-output flag: real yq's own `-j` is a deprecated `--tojson` alias
/// (#1731), so the yq runner always passes `join = false`.
///
/// Shared by `jq_runner.rs` and `yq_runner.rs` (#1701, #1711) -- both
/// binaries' own `OutputConfig` agree on this exact three-way rule but
/// don't share a type (different field names: `raw_output0` vs
/// `nul_output`), so each keeps a thin local `Terminator::from_flags(nul,
/// join)` wrapper reading its own config's fields rather than this module
/// taking either `OutputConfig` directly. Named `from_flags` to match
/// `env_config::ColorChoice::from_flags`'s identical "two mutually
/// exclusive CLI bools -> precedence-resolved enum" shape, rather than
/// introducing a second, differently-named idiom for the same pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminator {
    Nul,
    Newline,
    None,
}

impl Terminator {
    pub fn from_flags(nul: bool, join: bool) -> Self {
        if nul {
            Self::Nul
        } else if !join {
            Self::Newline
        } else {
            Self::None
        }
    }

    /// Write this terminator to an `io::Write` sink. `write_all` rather
    /// than `writeln!(writer)` for the newline case -- this is
    /// jq_runner.rs's own default-output-path terminator write, not just
    /// yq's occasional doc-separator one, so it keeps the exact zero-
    /// formatting-overhead shape jq_runner.rs used before this hoist
    /// rather than detouring through `fmt::Arguments` machinery on every
    /// value.
    pub fn write_io<W: std::io::Write>(self, writer: &mut W) -> std::io::Result<()> {
        writer.write_all(self.as_str().as_bytes())
    }

    /// This terminator's text: what the two writers below write, and what
    /// yq's streamed `--colors -o=json` feeds its colorizer (#808).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nul => "\0",
            Self::Newline => "\n",
            Self::None => "",
        }
    }

    /// Write this terminator to a `core::fmt::Write` sink, for a caller
    /// writing into a buffered `fmt::Write` target rather than the
    /// process's own `io::Write` sink directly (yq's M2 fast path's
    /// per-result callbacks, at the time of writing).
    pub fn write_fmt<W: core::fmt::Write>(self, writer: &mut W) -> core::fmt::Result {
        writer.write_str(self.as_str())
    }
}

/// Exit codes matching jq behavior
pub mod exit_codes {
    pub const SUCCESS: i32 = 0;
    // With -e: jq exits 1 when the LAST output was false/null; yq exits 1
    // when NO result was truthy (its "no matches found" failure).
    pub const FALSE_OR_NULL: i32 = 1;
    /// yq's uniform failure code. Numerically the same as [`FALSE_OR_NULL`] but
    /// for an unrelated reason: mikefarah/yq exits 1 for *any* failure, where
    /// jq reserves distinct codes per failure kind (#355).
    pub const YQ_FAILURE: i32 = 1;
    pub const USAGE_ERROR: i32 = 2; // Usage problem or system error
    pub const COMPILE_ERROR: i32 = 3; // jq program compile error
    pub const NO_OUTPUT: i32 = 4; // With -e, no valid result produced (jq-only; yq folds into 1)
    /// Uncaught runtime error (and bare `halt_error`). jq exits 5 so that a
    /// failed filter is distinguishable from a successful one in a pipeline.
    pub const RUNTIME_ERROR: i32 = 5;
}

/// Which tool's diagnostic conventions to follow.
///
/// The two upstreams disagree, and both are drop-in targets for us:
///
/// | | jq 1.7.1 | mikefarah/yq v4 |
/// |---|---|---|
/// | text | `jq: error (at <stdin>:1): boom` | `Error: boom` |
/// | position marker | yes | no |
/// | `(not a string)` marker | yes | no |
/// | exit code | 5 | 1 |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagStyle {
    Jq,
    Yq,
}

impl DiagStyle {
    /// Process exit code for an uncaught evaluation error in this style.
    pub fn error_exit_code(self) -> i32 {
        match self {
            Self::Jq => exit_codes::RUNTIME_ERROR,
            Self::Yq => exit_codes::YQ_FAILURE,
        }
    }
}

/// Where an input value came from, for jq's `(at <file>:<line>)` marker.
///
/// jq reports the number of newlines its reads have consumed once the value is
/// complete (#4308: a value that completes mid-line takes that line's newline),
/// and falls back to `<stdin>` when reading a pipe and `<unknown>` under `-n`
/// (there is no input to point at).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputLocation {
    /// Source file, or `None` for stdin.
    pub file: Option<String>,
    /// 1-based line, or `None` when there is no input to point at (`-n`).
    pub line: Option<usize>,
}

impl InputLocation {
    /// A location with no input to point at — jq prints `<unknown>` (e.g. `-n`).
    pub fn unknown() -> Self {
        Self {
            file: None,
            line: None,
        }
    }

    /// A location in `file` (or stdin when `None`) at 1-based `line`.
    pub fn at(file: Option<&str>, line: usize) -> Self {
        Self {
            file: file.map(str::to_string),
            line: Some(line),
        }
    }
}

impl core::fmt::Display for InputLocation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.line {
            // Matches `print_validation_error`'s `<stdin>` convention, minus the
            // column: jq's uncaught-error marker carries a line only.
            Some(line) => match &self.file {
                Some(path) => write!(f, "{path}:{line}"),
                None => write!(f, "<stdin>:{line}"),
            },
            None => write!(f, "<unknown>"),
        }
    }
}

/// Collects uncaught evaluation errors from the runners.
///
/// jq's evaluation *continues* after an uncaught error — it reports the diagnostic
/// and moves to the next input — so the failure has to be remembered rather
/// than returned. jq mode's exit code reads [`Self::input_failed`] and
/// [`Self::beyond_jq`], or `hit()` under `--on-error` (#355, #5471). yq's runner
/// stops at the first error the program raises ([`Self::program_error_count`], #2810).
///
/// One definition shared by both runners: the jq and yq paths previously each
/// carried their own `eprintln!`, which is how the two drifted from upstream
/// independently.
#[derive(Debug, Default)]
pub struct ErrorSink {
    stream_fault: Option<StreamFault>,
    parse_stopped: bool,
    hit: bool,
    report_count: usize,
    /// How many of the reports the program itself raised (see [`Self::program_error_count`]).
    program_errors: usize,
    /// `report_count` when the current top-level input started (see [`Self::input_failed`]).
    input_start: usize,
    /// Whether an error with no jq counterpart was reported (see [`Self::beyond_jq`]).
    beyond_jq: bool,
    /// `--on-error=continue` on `succinctly yq`: an error the program raised no longer ends the
    /// run (see [`Self::ends_run_since`], #5507).
    continue_past_program_errors: bool,
    /// `succinctly yq --inplace`: print nothing after the first error the program raised (see
    /// [`Self::print_through_first_program_error`], #8204).
    print_through_first_program_error: bool,
    /// Set once that first program error has been printed: later reports are counted, not printed.
    printing_stopped: bool,
    halt: Option<i32>,
    /// `-e` on `succinctly jq`: a negative halt code exits as its absolute value (see
    /// [`Self::request_halt`], #7440).
    halt_negative_as_abs: bool,
}

/// jq's own parse error for the input stream, asked for only when a document turns out to be
/// malformed (#5576). `None` from it means jq's parser reads the whole stream.
#[derive(Clone)]
pub struct StreamFault(Rc<dyn Fn() -> Option<String>>);

impl StreamFault {
    pub fn new(fault: impl Fn() -> Option<String> + 'static) -> Self {
        Self(Rc::new(fault))
    }
}

impl core::fmt::Debug for StreamFault {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("StreamFault")
    }
}

impl ErrorSink {
    /// A sink that counts what is reported to it and prints none of it: for a trial run whose
    /// failure sends the work to another route, which then reports it (#8244).
    pub fn silent() -> Self {
        Self {
            printing_stopped: true,
            ..Self::default()
        }
    }

    /// Word a document the lazy route finds malformed as jq's parser does, by asking `fault` for
    /// the stream's first parse error when one is reported (#5576). The lazy route reads a
    /// member only when the filter does, so it knows its own slice and nothing of the stream;
    /// `fault` re-reads the stream, on that error path alone.
    pub fn set_stream_fault(&mut self, fault: StreamFault) {
        self.stream_fault = Some(fault);
    }

    /// Whether a malformed document was reported as jq's parse error. jq reads no further after
    /// one, so the caller reads no further input either (#5576).
    pub fn parse_stopped(&self) -> bool {
        self.parse_stopped
    }

    /// Report an uncaught evaluation error and mark the run as failed.
    pub fn report(&mut self, style: DiagStyle, err: &EvalError, at: &InputLocation) {
        if err.is_decode_failure() {
            // Asked once: when jq's parser reads the stream clean, a later decode failure has
            // no parse error to be worded as, and re-reading the stream for each would make a
            // run of malformed documents quadratic.
            if let Some(fault) = self.stream_fault.take() {
                if let Some(message) = (fault.0)() {
                    // #7575: the document the error is in was counted when it was handed over.
                    super::stdin_offset::note_fault_was_taken();
                    self.report_parse_error(&message);
                    self.parse_stopped = true;
                    return;
                }
            }
        }
        if err.is_decode_failure() || err.is_resource_limit() {
            self.beyond_jq = true;
        } else {
            self.program_errors += 1;
        }
        self.emit(style, &err.message, err.payload_is_not_a_string(), at);
    }

    /// Unwrap `result`, or report it as an uncaught error and return `None`
    /// -- one shared definition for a report-and-bail step previously
    /// copy-pasted as three independent `macro_rules! materialized` blocks,
    /// one per materialization call site (#1822). Callers pair this with
    /// `let Some(v) = sink.materialize(...) else { return <empty>; };`,
    /// since each call site's own "no results" shape (`vec![]`,
    /// `Ok(vec![])`, ...) differs and can't be baked in here.
    pub fn materialize<T>(
        &mut self,
        style: DiagStyle,
        result: core::result::Result<T, EvalError>,
        at: &InputLocation,
    ) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(e) => {
                self.report(style, &e, at);
                None
            }
        }
    }

    /// Records a `halt`/`halt_error` request with its exit code (#791).
    ///
    /// Unlike `report`/`report_break`, this is not a diagnostic: no message
    /// is printed here (`halt_error`'s stderr write already happened inside
    /// the evaluator, and bare `halt` prints nothing), and `hit`/
    /// `report_count` are left untouched — `halt` outranks every other exit
    /// code path (uncaught errors, `-e`) rather than participating in their
    /// bookkeeping. First halt seen wins; callers are expected to stop
    /// evaluating further input immediately after this is set, so a second
    /// call should never happen in practice.
    ///
    /// A negative code is what `halt_error(-3)` asked for (the evaluator hands it over
    /// unclamped): jq's `-e` exits with its absolute value, and without `-e` it exits 0
    /// (#7440). `i32::MIN` has no positive twin and stays itself, as in jq, so it exits 0.
    pub fn request_halt(&mut self, exit_code: i32) {
        let exit_code = match (exit_code < 0, self.halt_negative_as_abs) {
            (false, _) => exit_code,
            (true, true) => exit_code.wrapping_abs(),
            (true, false) => 0,
        };
        self.halt = self.halt.or(Some(exit_code));
        super::stdin_offset::note_halt();
    }

    /// Make a negative `halt_error` code exit as its absolute value, which jq's `-e` does
    /// (`jq_exit_with_status`; plain `jq_exit` clamps a negative status to 0, #7440).
    pub fn set_halt_negative_as_abs(&mut self, on: bool) {
        self.halt_negative_as_abs = on;
    }

    /// The exit code requested by `halt`/`halt_error` during this run, if
    /// any. Once set, it takes precedence over every other exit code path.
    pub fn halted(&self) -> Option<i32> {
        self.halt
    }

    /// Report an error surfaced by a streaming operation ([`StreamError`]).
    pub fn report_stream(&mut self, style: DiagStyle, err: &StreamError, at: &InputLocation) {
        if err.raised_by_program {
            self.program_errors += 1;
        }
        self.emit(style, &err.message, err.not_a_string, at);
    }

    /// Report jq's parser refusing an input document, as jq's `main` prints it:
    /// `jq: parse error: <message>`, with no input location (#5497). jq reads no further after
    /// one, so the caller stops the run, and this fails it like any other report.
    pub fn report_parse_error(&mut self, message: &str) {
        eprintln!("jq: parse error: {message}");
        // #7575: where jq's reader stopped, for where it leaves standard input.
        super::stdin_offset::note_main_fault();
        self.hit = true;
        self.report_count += 1;
    }

    /// Report a `break` that escaped its label — an uncaught error like any other.
    pub fn report_break(&mut self, style: DiagStyle, label: &str, at: &InputLocation) {
        self.program_errors += 1;
        self.emit(style, &format!("break ${label} not in label"), false, at);
    }

    fn emit(&mut self, style: DiagStyle, message: &str, not_a_string: bool, at: &InputLocation) {
        self.hit = true;
        self.report_count += 1;
        if self.printing_stopped {
            return;
        }
        // Every program-error report counts itself before it gets here (#8204).
        self.printing_stopped = self.print_through_first_program_error
            && !self.continue_past_program_errors
            && self.program_errors > 0;
        match style {
            DiagStyle::Jq => {
                let marker = if not_a_string { " (not a string)" } else { "" };
                let message = c_string_prefix(message);
                eprintln!("jq: error (at {at}){marker}: {message}");
            }
            // yq carries neither marker; `Error:` matches the prefix already
            // used for its "no matches found" failure.
            DiagStyle::Yq => eprintln!("Error: {message}"),
        }
    }

    /// Whether any uncaught error was reported during the run.
    pub fn hit(&self) -> bool {
        self.hit
    }

    /// How many reported errors the program itself raised: an `error(...)`, a type error, a
    /// `break` with no label. A failure to decode a value and an evaluator resource cap are
    /// reported but not counted, because real yq has no counterpart for either, so they never
    /// end a run the way one of these does (#2810).
    pub fn program_error_count(&self) -> usize {
        self.program_errors
    }

    /// `succinctly yq --on-error=continue`: keep evaluating the documents and files after an
    /// error the program raised, where yq (and so the default) stops at the first (#5507).
    pub fn continue_past_program_errors(&mut self) {
        self.continue_past_program_errors = true;
    }

    /// `succinctly yq --inplace`, which keeps editing the files after a failed one (#1615): print
    /// no report after the first error the program raised, as yq prints only the error it stops
    /// at (#8204). Each later report still counts, so a file it fails is still left untouched.
    /// Has no effect under `--on-error=continue`, which reports every error.
    pub fn print_through_first_program_error(&mut self) {
        self.print_through_first_program_error = true;
    }

    /// Whether yq's stop-at-the-first-error rule ends the run now: the program raised an error
    /// since `before` ([`Self::program_error_count`] read earlier) and `--on-error=continue`
    /// did not switch the rule off (#2810, #5507). The one definition the runner's stop sites
    /// share, so the flag cannot reach some of them and miss the rest.
    pub fn ends_run_since(&self, before: usize) -> bool {
        !self.continue_past_program_errors && self.program_errors > before
    }

    /// How many uncaught errors have been reported so far. Unlike `hit()`
    /// (sticky for the whole run, once true never false again), this lets a
    /// caller detect whether *this specific call* reported anything, by
    /// comparing the count before and after -- `hit()` alone can't tell
    /// "just reported" from "reported earlier, unrelated to this call" once
    /// any prior error has already flipped it (#715 follow-up: this is what
    /// `write_split_result` needs to avoid double-reporting).
    pub fn report_count(&self) -> usize {
        self.report_count
    }

    /// Mark the start of a top-level input: [`Self::input_failed`] counts from here (#5471).
    pub fn start_input(&mut self) {
        self.input_start = self.report_count;
    }

    /// Whether anything was reported since the last [`Self::start_input`]. jq's exit status
    /// is the last input's own outcome, so this, not [`Self::hit`], is what it reads (#5471).
    pub fn input_failed(&self) -> bool {
        self.report_count > self.input_start
    }

    /// Whether a value failed to decode or a resource limit stopped an input, at any point in
    /// the run. jq has neither error where succinctly raises it: it stops at a malformed
    /// document and exits 5, where succinctly reads on past it (it validates only what it
    /// reads), and it has no cap, so it would have produced the capped input's output. Either
    /// way the later inputs cannot make the run a success (#5471).
    pub fn beyond_jq(&self) -> bool {
        self.beyond_jq
    }
}

/// Flush `writer`'s already-buffered output, then return `err` (#1673).
///
/// A multi-file/multi-document run can hit a real error after `writer`
/// already holds output from earlier documents/files; relying on
/// `Drop`'s own best-effort flush would silently swallow a write failure
/// instead of propagating it. If the flush itself also fails, `err` is
/// not discarded in favor of the flush error -- it's kept as the
/// returned error's primary message, with the flush failure layered on
/// as additional context.
pub fn flush_then_err<W: std::io::Write, T>(
    writer: &mut W,
    err: anyhow::Error,
) -> anyhow::Result<T> {
    if let Err(flush_err) = writer.flush() {
        // A failed write to standard output stays itself, so `run_jq` reports it in jq's words and status (#7214).
        if output_write_failure(&err).is_some() {
            return Err(err);
        }
        if is_output_write_failed(&flush_err) {
            return Err(flush_err.into());
        }
        // Deliberately not `err.context(...)`: anyhow's `.context(C)` makes
        // `C` the new top-level `Display` message and demotes the receiver
        // to the cause chain (visible only via `{:?}`) -- the opposite of
        // what's documented above. Folding the flush error into a single
        // message keeps `err`'s own text as the primary, readable-under-
        // `{}` content (review of #1673).
        return Err(anyhow::anyhow!(
            "{err} (also failed to flush output: {flush_err})"
        ));
    }
    Err(err)
}

/// A `BufWriter` wrapper whose `Drop` reports a flush failure to stderr
/// instead of silently discarding it, the way `std::io::BufWriter`'s own
/// `Drop` does (#1680).
///
/// `flush_then_err` (above) is the *complete* fix at the handful of
/// early-return sites #1563/#1673 explicitly patched -- it propagates the
/// flush failure as part of the real error, so the caller's own exit code
/// and diagnostic both account for it. This wrapper is the backstop for
/// every other early-return `?` in `run_jq`/`run_yq`'s own ~5,000-line
/// bodies that doesn't route through that helper: a #1680 review found
/// three follow-up commits were still needed to fully patch even the one
/// PR's own narrow scope, "strong evidence that patching individual
/// `?`-return sites by hand isn't converging." Wrapping the writer once,
/// at construction, closes the *silent* half of the bug class everywhere
/// at once, present and future, instead of requiring another manual audit
/// pass every time a new early return is added to either function.
///
/// This does **not** recover the lost output itself -- once a `?` has
/// already unwound past the point a later write would have happened, that
/// output was never buffered in the first place, and if an *earlier*
/// buffered write's flush now fails, those bytes are still gone. What
/// changes is that the failure becomes a loud, visible diagnostic instead
/// of a process exiting 0 (or a `?`-driven non-zero code with an unrelated
/// message) while quietly dropping output. A `finish(self) -> Result<()>`
/// consumed at every exit would `Result`-propagate a flush failure
/// properly instead of merely reporting it, but that is the larger
/// refactor of both functions' control flow this issue itself deferred.
///
/// Deliberately does **not** try to suppress a redundant report when an
/// explicit `.flush()` call (`flush_then_err`'s own, or `--unbuffered`'s
/// per-value flush) already observed and reported the same failure: an
/// earlier version tracked that case with a "already failed" flag, but the
/// flag only fired on an explicit `flush()` call, not on `write`/
/// `write_all` -- and `BufWriter`'s own `write`/`write_all` can trigger a
/// real inner flush whenever an incoming write doesn't fit the remaining
/// buffer capacity (the common case once the buffer fills during
/// streaming, e.g. a broken pipe from `| head`). Extending the flag to
/// also cover writes would make one transient failure permanently disable
/// `Drop`'s own backstop for the rest of the process's life, silently
/// reintroducing exactly the data-loss risk this type exists to close, on
/// every later flush regardless of whether it might have actually
/// succeeded. An occasional cosmetic second diagnostic line for the same
/// underlying I/O condition is a much smaller cost than that, so `Drop`
/// always attempts its own flush and always reports a failure, full stop.
///
/// A closed stdout pipe is no longer one of those failures on Unix: `jq` and `yq` die of SIGPIPE
/// before the write returns (#5547), as the tools they follow do. This still reports every
/// other failure (a full disk, `EIO`), and a closed pipe where there is no SIGPIPE (Windows).
pub struct LoudFlushWriter<W: Write>(BufWriter<W>);

/// A failed write to standard output, as jq reports it: `jq: error: writing output failed: <strerror>`, exit 2 (#7214).
///
/// Carried as the custom payload of the `io::Error` that [`JqStdout`] returns, so the failure survives `?` and
/// `anyhow` up to `run_jq`, and so [`LoudFlushWriter`]'s `Drop` knows the run reports it itself.
#[derive(Debug)]
pub struct OutputWriteFailed(pub String);

impl std::fmt::Display for OutputWriteFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OutputWriteFailed {}

/// Whether `err` (or anything it wraps) is an [`OutputWriteFailed`]; the strerror text if so.
pub fn output_write_failure(err: &anyhow::Error) -> Option<&str> {
    err.chain().find_map(|cause| {
        let io = cause.downcast_ref::<std::io::Error>()?;
        io.get_ref()?
            .downcast_ref::<OutputWriteFailed>()
            .map(|f| f.0.as_str())
    })
}

/// Whether `err` is the `io::Error` [`JqStdout`] returns for a failed write.
fn is_output_write_failed(err: &std::io::Error) -> bool {
    matches!(err.get_ref(), Some(inner) if inner.is::<OutputWriteFailed>())
}

/// Standard output for `succinctly jq`, writing to file descriptor 1 directly.
///
/// `std::io::Stdout` treats `EBADF` as success (it assumes a closed descriptor is a deliberate sink), so a run
/// with `>&-` printed nothing and exited 0 where jq reports the failed write (#7214). This writer returns the
/// error, tagged [`OutputWriteFailed`]. It is unbuffered: wrap it in a [`LoudFlushWriter`].
pub struct JqStdout {
    /// Descriptor 1 itself, never closed: a duplicate of it would cost the one free descriptor a run under
    /// `ulimit -n 4` has to open its input file with (#7477), where jq needs none.
    #[cfg(unix)]
    fd: std::mem::ManuallyDrop<std::fs::File>,
    #[cfg(not(unix))]
    out: std::io::Stdout,
}

impl JqStdout {
    #[allow(unsafe_code)] // one `File::from_raw_fd(1)`, wrapped so that it is never dropped
    pub fn new() -> Self {
        #[cfg(unix)]
        {
            use std::os::fd::FromRawFd;
            Self {
                // SAFETY: descriptor 1 is open for the whole run (Rust's runtime reopens a closed one on
                // `/dev/null` before `main`, so `>&-` still has a descriptor 1), and `ManuallyDrop` leaves it
                // open when this value goes away. A write to a descriptor that cannot be written fails with
                // `EBADF`, which `write` reports.
                fd: std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(1) }),
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                out: std::io::stdout(),
            }
        }
    }

    /// What a failed write becomes. `Interrupted` is retried by the caller of `write`, and a closed pipe keeps its own
    /// handling (SIGPIPE on Unix, #5547; the `BrokenPipe` report elsewhere); anything else is jq's failed write.
    ///
    /// A closed pipe is jq's failed write too when the process was started with SIGPIPE ignored (#7732) or blocked
    /// (#7857): jq keeps that disposition and that mask, so its write fails `EPIPE` and it reports `writing output
    /// failed: Broken pipe`, exit 2.
    fn tag(e: std::io::Error) -> std::io::Error {
        Self::tag_with(e, super::sigpipe::closed_pipe_is_a_failed_write())
    }

    /// [`Self::tag`] with what the process inherited passed in, so a test can read both.
    fn tag_with(e: std::io::Error, closed_pipe_is_a_failed_write: bool) -> std::io::Error {
        match e.kind() {
            std::io::ErrorKind::Interrupted => return e,
            std::io::ErrorKind::BrokenPipe if !closed_pipe_is_a_failed_write => return e,
            _ => {}
        }
        let text = e.to_string();
        // strerror only: drop std's " (os error N)" suffix.
        let text = text.split(" (os error").next().unwrap_or(&text).to_string();
        std::io::Error::new(e.kind(), OutputWriteFailed(text))
    }
}

impl Default for JqStdout {
    fn default() -> Self {
        Self::new()
    }
}

impl Write for JqStdout {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        #[cfg(unix)]
        let r = self.fd.write(buf);
        #[cfg(not(unix))]
        let r = self.out.write(buf);
        r.map_err(Self::tag)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Where a run's results go: standard output, or (for `--eval-all --inplace`, #7042) a buffer that is
/// written to the first file once the run has produced them.
pub enum OutSink {
    Stdout(std::io::StdoutLock<'static>),
    Buffer(Vec<u8>),
}

impl Write for OutSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Stdout(out) => out.write(buf),
            Self::Buffer(bytes) => bytes.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Stdout(out) => out.flush(),
            Self::Buffer(_) => Ok(()),
        }
    }
}

impl LoudFlushWriter<OutSink> {
    /// What the run wrote to a [`OutSink::Buffer`], emptying it; nothing for standard output.
    pub fn take_buffered(&mut self) -> std::io::Result<Vec<u8>> {
        self.0.flush()?;
        Ok(match self.0.get_mut() {
            OutSink::Buffer(bytes) => std::mem::take(bytes),
            OutSink::Stdout(_) => Vec::new(),
        })
    }
}

impl<W: Write> LoudFlushWriter<W> {
    pub fn new(inner: W) -> Self {
        Self(BufWriter::new(inner))
    }

    /// Wrap `inner` in a [`BufWriter`] sized to `capacity` bytes.
    pub fn with_capacity(capacity: usize, inner: W) -> Self {
        Self(BufWriter::with_capacity(capacity, inner))
    }
}

impl<W: Write> Write for LoudFlushWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        self.0.write_all(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl<W: Write> Drop for LoudFlushWriter<W> {
    fn drop(&mut self) {
        if let Err(e) = self.0.flush() {
            // `run_jq` reports a failed write to standard output itself, in jq's words (#7214).
            if is_output_write_failed(&e) {
                return;
            }
            // Not `eprintln!`, which panics if the write to stderr itself
            // fails (its own documented behavior): if stdout is broken
            // because the process's whole stdio is being torn down, a
            // closing pipe often takes stderr down with it, and a
            // panicking diagnostic here would turn what is supposed to be
            // a graceful report into an abort -- or, if this fires while
            // already unwinding from an unrelated panic elsewhere in the
            // ~5,000-line eval call graph this writer is passed through,
            // a double-panic process abort (SIGABRT) that skips any
            // further cleanup or exit-code reporting entirely. Writing
            // directly and discarding the result can't do either.
            let _ = writeln!(std::io::stderr(), "succinctly: failed to flush output: {e}");
        }
    }
}

/// Print build configuration information (similar to jq --build-configuration)
pub fn print_build_configuration(tool: &str) {
    println!("succinctly {tool} build configuration:");
    println!();
    println!("Version: {}", env!("CARGO_PKG_VERSION"));
    println!(
        "Target: {}-{}-{}",
        std::env::consts::ARCH,
        std::env::consts::FAMILY,
        std::env::consts::OS
    );
    println!(
        "Profile: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!();
    println!("Features:");
    println!("  std: {}", cfg!(feature = "std"));
    println!("  simd: {}", cfg!(feature = "simd"));
    println!("  regex: {}", cfg!(feature = "regex"));
    println!();
    println!("Platform:");
    println!("  OS: {}", std::env::consts::OS);
    println!("  Arch: {}", std::env::consts::ARCH);
    println!("  Family: {}", std::env::consts::FAMILY);
    #[cfg(target_arch = "x86_64")]
    {
        println!();
        println!("x86_64 CPU features (runtime detected):");
        println!("  SSE2: true (baseline)");
        println!("  SSE4.2: {}", is_x86_feature_detected!("sse4.2"));
        println!("  AVX2: {}", is_x86_feature_detected!("avx2"));
        println!("  POPCNT: {}", is_x86_feature_detected!("popcnt"));
        println!("  BMI1: {}", is_x86_feature_detected!("bmi1"));
        println!("  BMI2: {}", is_x86_feature_detected!("bmi2"));
    }
    #[cfg(target_arch = "aarch64")]
    {
        println!();
        println!("aarch64 CPU features:");
        println!("  NEON: true (mandatory on aarch64)");
    }
}

/// Escape a JSON string body using jq's convention.
///
/// Returns the escaped body without surrounding quotes; callers add them. The
/// escaping itself lives in `succinctly::jq::escape`, the one place either
/// convention is defined — see `write_json_body_jq` for the full table.
pub fn escape_json_string(s: &str) -> String {
    run_escaper(write_json_body_jq, s)
}

/// [`escape_json_string`], also escaping non-ASCII as \uXXXX — jq's `-a` mode.
///
/// Returns the escaped body without surrounding quotes; callers add them.
pub fn escape_json_string_ascii(s: &str) -> String {
    run_escaper(write_json_body_jq_ascii, s)
}

/// Escape a JSON string body using yq's control-char rules.
///
/// Matches `mikefarah/yq`: only `"`, `\`, and C0 controls (`< 0x20`) are
/// escaped — with `\t`/`\n`/`\r` short forms and `\u00xx` for the rest. Unlike
/// [`escape_json_string`] (jq style), backspace/form-feed stay as
/// `\u0008`/`\u000c` (not `\b`/`\f`), and DEL (`0x7f`) plus the C1 controls
/// (`0x80..=0x9f`) are emitted raw. Returns the body without surrounding quotes.
pub fn escape_json_string_yq(s: &str) -> String {
    run_escaper(write_json_body_yq, s)
}

/// yq-style escaping (see [`escape_json_string_yq`]) that also escapes
/// non-ASCII as `\uXXXX`, for yq's ASCII output mode.
///
/// Returns the escaped body without surrounding quotes; callers add them.
pub fn escape_json_string_ascii_yq(s: &str) -> String {
    run_escaper(write_json_body_yq_ascii, s)
}

/// Options for [`format_json`].
pub struct JsonFormatOpts<'a> {
    /// Indent unit per nesting level (ignored when `compact`).
    pub indent: &'a str,
    /// Compact output: no newlines and no space after a colon. When `false`, an empty `indent`
    /// still prints the newlines and the colon's space, with no indentation: jq 1.8's
    /// `--indent 0` (jqlang/jq#3232, #7605), which jq 1.7.1 printed compactly.
    pub compact: bool,
    /// Sort object keys lexicographically.
    pub sort_keys: bool,
    /// Escape non-ASCII characters as \uXXXX.
    pub ascii: bool,
    /// The active output convention: which tool's escape table strings go
    /// through, and whether a `NumberLiteral` echoes its source spelling or
    /// is reformatted to jq's own.
    ///
    /// #2874: was two separate fields, `control_escape: ControlEscape` and
    /// `jq_compat: bool`, which between them spelled out exactly this enum's
    /// three variants — `(Yq, true) = Preserve`, `(Jq, true) = JqCompat`,
    /// `(Jq, false) = JqPreserveInput`, and `(Yq, false)` never constructed.
    /// Storing the two axes separately is what forced yq's construction site
    /// to pass a documented dummy `jq_compat: true` it never consults, and
    /// what let this decision be re-derived independently at four sites
    /// instead of read off [`JsonConvention`]'s own helper methods. A fourth
    /// variant is now a compile error in the `Float` and `NumberLiteral`
    /// arms below, which is the whole point of the exercise (#2209 was
    /// precisely a two-variant check silently missing a new case).
    pub convention: JsonConvention,
    /// Whether the source document was JSON (only meaningful alongside
    /// `convention: Preserve` — see the `Float` arm's own `json_sourced`
    /// branch below). A JSON-sourced float never keeps a decimal point in
    /// output, computed or not, compact or pretty (#978, #1398) — yq's own
    /// compact/pretty JSON output always agree with each other on float
    /// formatting regardless (see [`format_float_yq`]'s doc comment).
    ///
    /// Stays a separate field rather than folding into `convention`: it is a
    /// yq-only *sub*-axis of `Preserve` (which of real yq's two float
    /// spellings applies), not another spelling of the preserve-vs-reformat
    /// split (#2874).
    pub json_sourced: bool,
    /// Emit [`NAN_COLOR_MARKER`] instead of the literal `null` for a NaN
    /// number, so [`colorize_json`] can tell a NaN's `null` spelling apart
    /// from a genuine one and wrap it in jq's number-then-null color pair
    /// (#3413) rather than the plain null color. `false` everywhere except
    /// the one color-output call site: the marker is not valid JSON on its
    /// own, so any caller that renders this text without also colorizing it
    /// must never set this.
    pub mark_nan_for_color: bool,
}

/// [`JsonFormatOpts::mark_nan_for_color`]'s placeholder: the render-time
/// analogue of [`crate::cli::jq::value::NAN_SENTINEL`]'s parse-time one (#3413) --
/// same problem (smuggle "this is a NaN" through a text round-trip to a
/// reader with no access to the original value), different pipeline. Unlike
/// that sentinel, this one doesn't need to be digit-led: `colorize_json`
/// only ever re-lexes text `format_json_impl` itself produced, which never
/// emits any bare n-leading token except `null` and this marker, so the two
/// are unambiguous by construction, not by coincidence. Stripped and
/// recolored (as `null`) before the text ever reaches a user.
pub(crate) const NAN_COLOR_MARKER: &str = "nan";

thread_local! {
    /// Set by [`scalar_json_text`] when yq's convention writes `null` for a non-finite float
    /// (#6867); read, and cleared, by [`take_non_finite_json_write`].
    static NON_FINITE_JSON_WRITTEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a [`JsonConvention::Preserve`] write since the last call put `null` where the value
/// held a `NaN`, an infinity or a document `.inf`/`.nan` scalar, clearing the answer (#6867).
///
/// Real yq's JSON encoder fails on those (`json: unsupported value: +Inf`), and the writer has no
/// error channel, so the caller asks after the write and refuses the result before it reaches the
/// output. A flag the writer sets on the rare arm costs the hot path nothing, where a walk of
/// every result before it is written would charge every value. Call it once before the write
/// (to drop what an unrelated `format_json` left) and once after.
pub fn take_non_finite_json_write() -> bool {
    NON_FINITE_JSON_WRITTEN.replace(false)
}

fn note_non_finite_json_write() {
    NON_FINITE_JSON_WRITTEN.set(true);
}

/// The kind of a value jq's writer prints as [`SKIPPED_TOO_DEEP`], which colors the marker as
/// it would have colored the value (#5497).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkippedKind {
    Null,
    False,
    True,
    Number,
    String,
    Array,
    Object,
}

impl SkippedKind {
    pub(crate) fn of(value: &OwnedValue) -> Self {
        match value {
            OwnedValue::Null => Self::Null,
            OwnedValue::Bool(false) => Self::False,
            OwnedValue::Bool(true) => Self::True,
            OwnedValue::SpelledScalar(kind, _) => Self::of(&kind.canonical()),
            OwnedValue::Int(_) | OwnedValue::Float(_) | OwnedValue::NumberLiteral(..) => {
                Self::Number
            }
            OwnedValue::String(_) => Self::String,
            OwnedValue::Array(_) => Self::Array,
            OwnedValue::Object(_) => Self::Object,
        }
    }

    /// [`Self::of`] for a value of the CLI's lazy writer, a cursor read for its kind.
    pub(crate) fn of_jq_value<W: Clone + AsRef<[u64]>>(value: &JqValue<'_, W>) -> Self {
        use succinctly::json::light::StandardJson;
        match value {
            JqValue::Null => Self::Null,
            JqValue::Bool(false) => Self::False,
            JqValue::Bool(true) => Self::True,
            JqValue::Int(_)
            | JqValue::Float(_)
            | JqValue::RawNumber(_)
            | JqValue::NumberLiteral(_) => Self::Number,
            JqValue::String(_) => Self::String,
            JqValue::Array(_) | JqValue::LazyKeysArray { .. } | JqValue::LazyIndexRange(_) => {
                Self::Array
            }
            JqValue::Object(_) => Self::Object,
            JqValue::Cursor(c) => match c.value() {
                StandardJson::Bool(false) => Self::False,
                StandardJson::Bool(true) => Self::True,
                StandardJson::Number(_) => Self::Number,
                StandardJson::String(_) => Self::String,
                StandardJson::Array(_) => Self::Array,
                StandardJson::Object(_) => Self::Object,
                // A cursor the writer cannot read is written as an error before this is reached.
                StandardJson::Null | StandardJson::Error(_) => Self::Null,
            },
        }
    }

    /// What a writer puts where jq prints [`SKIPPED_TOO_DEEP`]: the marker itself, or, in text
    /// about to be colored (`for_color`), a `<k>` placeholder [`JsonColorizer`] replaces with
    /// the marker in the kind's color. The same smuggling as [`NAN_COLOR_MARKER`], and no
    /// other token a writer emits starts with `<`.
    pub(crate) fn marker(self, for_color: bool) -> &'static str {
        if !for_color {
            return SKIPPED_TOO_DEEP;
        }
        match self {
            Self::Null => "<n>",
            Self::False => "<f>",
            Self::True => "<t>",
            Self::Number => "<0>",
            Self::String => "<s>",
            Self::Array => "<a>",
            Self::Object => "<o>",
        }
    }

    /// The kind a [`Self::marker`] placeholder names, by its middle character.
    fn from_placeholder(kind: char) -> Option<Self> {
        Some(match kind {
            'n' => Self::Null,
            'f' => Self::False,
            't' => Self::True,
            '0' => Self::Number,
            's' => Self::String,
            'a' => Self::Array,
            'o' => Self::Object,
            _ => return None,
        })
    }

    fn color(self, scheme: &ColorScheme) -> &str {
        match self {
            Self::Null => &scheme.null,
            Self::False => &scheme.false_,
            Self::True => &scheme.true_,
            Self::Number => &scheme.number,
            Self::String => &scheme.string,
            Self::Array => &scheme.array,
            Self::Object => &scheme.object,
        }
    }
}

/// Escape a JSON string body per the opts' control-escape style and ASCII mode.
fn escape_json_body(s: &str, opts: &JsonFormatOpts) -> String {
    // The escape table is a *mode* rule, independent of the
    // preserve-vs-reformat axis — that independence is exactly what #2209
    // fixed, and `uses_jq_escape_table()` is the single place it is decided
    // (`JqPreserveInput` preserves numbers but still escapes like jq).
    match (opts.convention.uses_jq_escape_table(), opts.ascii) {
        (true, false) => escape_json_string(s),
        (true, true) => escape_json_string_ascii(s),
        (false, false) => escape_json_string_yq(s),
        (false, true) => escape_json_string_ascii_yq(s),
    }
}

/// A JSON-sourced float's yq-mode display: `format_float_yq` -- shortest digits,
/// scientific notation past yq's magnitude threshold (`1e+20`, `-1e-07`,
/// #3576). A whole float within `i64` is an integer for JSON input (#978/#1398,
/// `whole_float_as_int`), so none reaches here, and the forced decimal point
/// that formatter adds to a computed whole float never applies.
/// Named and shared rather than a hand-copied `f.to_string()` at each call
/// site, matching `jq_bare_float_display`'s own precedent for the
/// identical class of problem (CLAUDE.md's #106 lesson) -- `format_json_impl`'s
/// `Float` arm and its `NumberLiteral` arm (#1498, the same rule reached
/// through a reconstructed literal) both need this exact formatter.
pub(crate) fn json_sourced_float_display(f: f64) -> String {
    // A whole float inside `i64` is an integer to yq's JSON decoder
    // (`whole_float_as_int`), whatever route handed it here as a float.
    if f.is_finite() && (f as i64) as f64 == f {
        return (f as i64).to_string();
    }
    succinctly::yaml::format_float_yq(f)
}

/// Format a value as JSON text (compact or pretty, per `opts`).
pub fn format_json(value: &OwnedValue, opts: &JsonFormatOpts) -> String {
    format_json_impl(value, opts, 0)
}

/// The JSON text of `value`, built by [`write_json_impl`] into one buffer.
///
/// Panics past `succinctly::jq::MAX_VALUE_TREE_DEPTH` levels of nesting
/// (#1005) — see that constant's own doc comment for why. `value` is the
/// filter's evaluated output, constructible via `reduce`/`foreach`/etc.
/// with no adversarial document involved; `serde_json`'s own input-depth
/// limit (used elsewhere on this eager-output path) never sees it.
fn format_json_impl(value: &OwnedValue, opts: &JsonFormatOpts, level: usize) -> String {
    let mut out = String::new();
    write_json_impl(&mut out, value, opts, level);
    out
}

/// Appends the JSON text of `value` to `out`: a container writes its own
/// punctuation and its children straight into the one buffer, where it used to
/// build a `String` per child, a `Vec<String>` of them and a `join` per level
/// (#6814: 42-51% of the live heap at a whole-document write). A scalar is the
/// text [`scalar_json_text`] gives, unchanged.
fn write_json_impl(out: &mut String, value: &OwnedValue, opts: &JsonFormatOpts, level: usize) {
    if level > JQ_MAX_PRINT_DEPTH && opts.convention.skips_past_print_depth() {
        out.push_str(SkippedKind::of(value).marker(opts.mark_nan_for_color));
        return;
    }
    assert_value_tree_depth(level);
    let indent = opts.indent;
    let compact = opts.compact;
    let push_indent = |out: &mut String, depth: usize| {
        for _ in 0..depth {
            out.push_str(indent);
        }
    };
    match value {
        OwnedValue::Array(arr) => {
            if arr.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, v) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if !compact {
                    out.push('\n');
                    push_indent(out, level + 1);
                }
                write_json_impl(out, v, opts, level + 1);
            }
            if !compact {
                out.push('\n');
                push_indent(out, level);
            }
            out.push(']');
        }
        OwnedValue::Object(obj) => {
            if obj.is_empty() {
                out.push_str("{}");
                return;
            }
            let mut entries: Vec<(&String, &OwnedValue)> = obj.occurrences().collect();
            if opts.sort_keys {
                crate::util::sort::sort_slice_by(&mut entries, |a, b| a.0.cmp(b.0));
            }
            out.push('{');
            for (i, (k, v)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if !compact {
                    out.push('\n');
                    push_indent(out, level + 1);
                }
                out.push('"');
                out.push_str(&escape_json_body(k, opts));
                out.push_str("\":");
                if !compact {
                    out.push(' ');
                }
                write_json_impl(out, v, opts, level + 1);
            }
            if !compact {
                out.push('\n');
                push_indent(out, level);
            }
            out.push('}');
        }
        _ => out.push_str(&scalar_json_text(value, opts)),
    }
}

/// The JSON text of a scalar (anything but an array or object).
fn scalar_json_text(value: &OwnedValue, opts: &JsonFormatOpts) -> String {
    match value {
        OwnedValue::SpelledScalar(kind, _) => scalar_json_text(&kind.canonical(), opts),
        OwnedValue::Null => "null".to_string(),
        OwnedValue::Bool(b) => b.to_string(),
        OwnedValue::Int(i) => i.to_string(),
        OwnedValue::Float(f) => {
            if f.is_nan() {
                if opts.convention == JsonConvention::Preserve {
                    note_non_finite_json_write();
                }
                // JSON doesn't support NaN; it prints as "null", but jq
                // colors it differently from a real null (#3413) -- see
                // `mark_nan_for_color`'s own doc comment.
                if opts.mark_nan_for_color {
                    NAN_COLOR_MARKER.to_string()
                } else {
                    "null".to_string()
                }
            } else {
                // #2874: an exhaustive match on the convention rather than a
                // chain of `== ControlEscape::Yq` tests, so a fourth variant
                // has to state its float spelling here instead of silently
                // inheriting jq's.
                match opts.convention {
                    JsonConvention::Preserve => {
                        if f.is_infinite() {
                            // yq mode writes "null" here, and flags it: real yq's Go
                            // encoding/json refuses to marshal an infinity and errors, which
                            // the caller turns the flag into (#6867, #1087's open question).
                            note_non_finite_json_write();
                            "null".to_string()
                        } else if opts.json_sourced {
                            // A JSON-sourced float never keeps a decimal
                            // point, in any output mode (#978, #1398) -- see
                            // `json_sourced_float_display`.
                            json_sourced_float_display(*f)
                        } else {
                            // yq mode: scientific notation past yq's
                            // magnitude threshold (#997),
                            // decimal-with-fraction otherwise, regardless of
                            // compact/pretty -- real yq's Float formatting
                            // doesn't distinguish the two.
                            format_float_yq(*f)
                        }
                    }
                    JsonConvention::JqCompat | JsonConvention::JqPreserveInput => {
                        if f.is_infinite() {
                            // jq mode: a computed Infinity has no source
                            // literal to echo, so it renders jq's own
                            // DBL_MAX text instead of "null" (#1087,
                            // confirmed live against jq 1.7.1: `null |
                            // infinite` is `1.7976931348623157e+308`).
                            // Reuses #1075's `nonfinite_display_string`
                            // rather than a fourth hand-rolled copy of the
                            // same split (`value.rs`, `jq_runner.rs`'s two
                            // `LiteralFormatter` impls).
                            //
                            // `--preserve-input` shares this arm: an
                            // Infinity that was *computed* has no source
                            // spelling for preserve mode to keep either, the
                            // same reason `PreserveFormatter::format_float`
                            // applies jq's rule too.
                            nonfinite_display_string::<JqSemantics>(*f).to_string()
                        } else {
                            // #2456: was a bare `f.to_string()`, which never
                            // switches to scientific notation --
                            // `jq_bare_float_display` is the same formatter
                            // `OwnedValue::to_json` and the M2 streaming
                            // writer use, so this CLI print path stops
                            // diverging from them past the threshold. jq mode
                            // has only ever had this one rendering here --
                            // the `PreserveWholeFloat` alternative (#169's
                            // whole-float rule) was unreachable dead code,
                            // removed in #2988; that rule is pinned live by
                            // `format_float_with_fraction`'s own callers and
                            // tests (`yaml/scalar.rs`, `jq/stream.rs`,
                            // `jq/value.rs`).
                            jq_bare_float_display(*f)
                        }
                    }
                }
            }
        }
        OwnedValue::NumberLiteral(repr, literal) => {
            if value.as_f64().is_some_and(f64::is_nan) {
                if opts.convention == JsonConvention::Preserve {
                    note_non_finite_json_write();
                }
                // Same NaN-vs-null color distinction as the `Float` arm
                // above (#3413) -- a parsed NaN literal takes this arm
                // instead, but renders identically either way.
                if opts.mark_nan_for_color {
                    NAN_COLOR_MARKER.to_string()
                } else {
                    "null".to_string()
                }
            } else {
                // #2874: the point of the exercise. This is the
                // preserve-vs-reformat decision itself, and it is now an
                // exhaustive `match` on the one enum that owns the axis --
                // adding a fourth `JsonConvention` variant fails to build
                // here rather than silently inheriting one of these three
                // bodies, which is literally the failure mode #2209 was.
                match opts.convention {
                    // yq's own bundle: byte-for-byte literal preservation.
                    JsonConvention::Preserve => match repr {
                        // #1498 review: `json_sourced_float_display` (plain
                        // `f64::to_string()`) renders an infinite `f` as
                        // `inf`/`-inf`, not valid JSON -- the `Float` arm above
                        // avoids this by special-casing `is_infinite()` before
                        // its own `json_sourced` branch ever runs. No live path
                        // reconstructs an *infinite* `NumberLiteral` for
                        // JSON-sourced document input today (`to_json_for_reindex`'s
                        // unparseable sentinel gets intercepted back to a plain
                        // `Float` on reparse, never boxed into a `NumberLiteral`
                        // -- see that function's own doc comment) -- but a
                        // query-*text* literal like `1e400` reaches this same
                        // arm via the parser directly, independent of the
                        // reindex bridge, and `json_sourced` is a document-level
                        // flag that doesn't distinguish the two origins. Guarded
                        // here defensively, matching the `Float` arm's own
                        // `"null"` answer, rather than relying on that
                        // cross-file invariant to keep holding.
                        NumberRepr::Float(f) if opts.json_sourced && f.is_infinite() => {
                            note_non_finite_json_write();
                            "null".to_string()
                        }
                        // #1071: a document `.inf` is no JSON number text; the bare
                        // infinity it replaced printed `null`.
                        NumberRepr::Float(f)
                            if f.is_infinite()
                                && succinctly::yaml::NONFINITE_LITERALS.contains(&&**literal) =>
                        {
                            note_non_finite_json_write();
                            "null".to_string()
                        }
                        // #1498: a `NumberLiteral` can still reach here for
                        // JSON-sourced input despite `to_owned_canonicalizing_numbers`
                        // stripping it at parse time -- `--eval-all`'s
                        // `eval_owned_input` reindex round-trip (serialize the
                        // already-stripped `OwnedValue` back to JSON text, then
                        // re-parse it through the library's own literal-preserving
                        // `to_owned`, #918) reconstructs one. Same rule as the
                        // `Float` arm above either way: a JSON-sourced *finite*
                        // float never keeps a decimal point.
                        NumberRepr::Float(f) if opts.json_sourced => json_sourced_float_display(*f),
                        // Int literals have no such spelling ambiguity, and a
                        // non-`json_sourced` float has no rule to apply here at
                        // all -- both echo the source spelling verbatim (#1008),
                        // matching real yq's documented byte-for-byte literal
                        // preservation regardless of finiteness (confirmed live:
                        // a genuine document `1e999` literal echoes verbatim in
                        // real yq too).
                        // #1129: but an integer past `i64` is encoded as the
                        // double yq parsed, where its text is what `tostring`
                        // and YAML output echo.
                        // #6899: the float `08` is `8.0`, the `!!int 08` is `8`: the repr tells.
                        _ => succinctly::yaml::yq_json_number_text_for(literal, repr.is_float())
                            .unwrap_or_else(|| literal.to_string()),
                    },
                    // jq's default: `format_number_jq_compat`'s reformatting,
                    // which itself already reformats a non-finite literal's
                    // mantissa correctly (#1083/#1087) rather than assuming
                    // finiteness. #2852 fixed its `-0.0`-sign-loss bug (also
                    // #1008, since widening `is_preservable_float_literal` newly
                    // exposed it via YAML), but it has other pre-existing
                    // divergences from real jq, unrelated and left alone here.
                    // (#2874: the example this comment used to give, `0.1e1` ->
                    // `1E+0` vs real jq's `1`, is stale -- both spell it `1`
                    // today, confirmed live against jq 1.7.1 and pinned by
                    // `format_json_number_literal_is_exhaustive_over_conventions_2874`.)
                    JsonConvention::JqCompat => format_number_jq_compat(literal.as_bytes()),
                    // `--preserve-input`: echo the source spelling verbatim,
                    // the same rule `PreserveFormatter::format_raw_number`
                    // already applies on the default `-c` `print_json` route
                    // (#2852) -- this `format_json` route (`-S`/`-a`/`-C`/`-s`)
                    // had no such split until that fix. `literal` is already a
                    // `Box<str>` here, so this is the infallible spelling of the
                    // same verbatim echo `PreserveFormatter::format_raw_number`
                    // and `stream::real_output_finite_literal` reach through
                    // `String::from_utf8_lossy` from raw bytes (#2874).
                    JsonConvention::JqPreserveInput => literal.to_string(),
                }
            }
        }
        OwnedValue::String(s) => {
            format!("\"{}\"", escape_json_body(s, opts))
        }
        OwnedValue::Array(_) | OwnedValue::Object(_) => {
            unreachable!("write_json_impl writes the containers")
        }
    }
}

/// Default ANSI color codes for JSON syntax highlighting.
/// These match jq's default colors.
mod default_colors {
    pub const RESET: &str = "\x1b[0m";
    pub const NULL: &str = "\x1b[0;90m"; // Bright black (gray) - jq 1.7.1 default (#3413)
    pub const FALSE: &str = "\x1b[0;39m"; // Default - jq default
    pub const TRUE: &str = "\x1b[0;39m"; // Default - jq default
    pub const NUMBER: &str = "\x1b[0;39m"; // Default - jq default
    pub const STRING: &str = "\x1b[0;32m"; // Green - jq default
    pub const ARRAY: &str = "\x1b[1;39m"; // Bold default - jq default
    pub const OBJECT: &str = "\x1b[1;39m"; // Bold default - jq default
    pub const KEY: &str = "\x1b[1;34m"; // Bold blue - jq default (or 1;39)
}

/// Color scheme for JSON syntax highlighting.
/// Can be customized via JQ_COLORS environment variable.
#[derive(Clone)]
pub struct ColorScheme {
    reset: std::borrow::Cow<'static, str>,
    null: std::borrow::Cow<'static, str>,
    false_: std::borrow::Cow<'static, str>,
    true_: std::borrow::Cow<'static, str>,
    number: std::borrow::Cow<'static, str>,
    string: std::borrow::Cow<'static, str>,
    array: std::borrow::Cow<'static, str>,
    object: std::borrow::Cow<'static, str>,
    key: std::borrow::Cow<'static, str>,
}

impl Default for ColorScheme {
    fn default() -> Self {
        use std::borrow::Cow;
        Self {
            reset: Cow::Borrowed(default_colors::RESET),
            null: Cow::Borrowed(default_colors::NULL),
            false_: Cow::Borrowed(default_colors::FALSE),
            true_: Cow::Borrowed(default_colors::TRUE),
            number: Cow::Borrowed(default_colors::NUMBER),
            string: Cow::Borrowed(default_colors::STRING),
            array: Cow::Borrowed(default_colors::ARRAY),
            object: Cow::Borrowed(default_colors::OBJECT),
            key: Cow::Borrowed(default_colors::KEY),
        }
    }
}

/// Number of colors `JQ_COLORS` can set. Fields past this are ignored, as in jq.
const JQ_COLORS_FIELDS: usize = 8;

/// The longest `JQ_COLORS` field jq keeps: its colour buffer is 16 bytes, less `ESC [ m` and the NUL.
/// A longer one rejects the whole variable (`Failed to set $JQ_COLORS`).
const JQ_COLORS_FIELD_MAX: usize = 12;

/// Is `sgr` a valid `JQ_COLORS` field?
///
/// jq accepts only digits and `;`, so an SGR parameter is the only thing that can
/// reach the terminal. The empty string is valid and selects `\x1b[m`.
fn is_valid_sgr(sgr: &str) -> bool {
    sgr.bytes().all(|b| b.is_ascii_digit() || b == b';')
}

impl ColorScheme {
    /// Parse a `JQ_COLORS` spec, walking jq 1.7.1's `jq_set_colors` loop.
    ///
    /// Format: "null:false:true:numbers:strings:arrays:objects:objectkeys".
    /// Each field is an SGR parameter like "1;30" for bold black.
    ///
    /// The loop takes a field at a time while text remains, so a spec ends when the text left
    /// after a `:` is empty: `JQ_COLORS=` sets nothing, `1:` sets only the null colour, and
    /// `:::` sets the first three (each to `\x1b[m`) and leaves the number colour alone. An
    /// absent trailing field keeps its default; a field past the eighth is never looked at.
    ///
    /// Returns `None` if a field jq looks at is longer than its colour buffer
    /// ([`JQ_COLORS_FIELD_MAX`] bytes) or is not digits and `;`. jq rejects the spec as a whole
    /// rather than keeping the fields that did parse, so callers fall back to the complete
    /// default scheme (#5750, #5751).
    fn from_spec(spec: &str) -> Option<Self> {
        let mut scheme = Self::default();
        let fields: [&mut std::borrow::Cow<'static, str>; JQ_COLORS_FIELDS] = [
            &mut scheme.null,
            &mut scheme.false_,
            &mut scheme.true_,
            &mut scheme.number,
            &mut scheme.string,
            &mut scheme.array,
            &mut scheme.object,
            &mut scheme.key,
        ];

        let mut rest = spec;
        for field in fields {
            if rest.is_empty() {
                break;
            }
            let (sgr, tail) = rest.split_once(':').unwrap_or((rest, ""));
            if sgr.len() > JQ_COLORS_FIELD_MAX || !is_valid_sgr(sgr) {
                return None;
            }
            *field = std::borrow::Cow::Owned(format!("\x1b[{sgr}m"));
            rest = tail;
        }

        Some(scheme)
    }

    /// Read the color scheme from the `JQ_COLORS` environment variable.
    pub fn from_env() -> Self {
        Self::from_env_value(std::env::var_os("JQ_COLORS").as_deref())
    }

    /// The scheme for a `JQ_COLORS` value, or `None` when the variable is unset.
    ///
    /// A value whose first eight fields are not UTF-8 is as malformed as one with a bad field: jq
    /// reads bytes and rejects it, so it warns and keeps the defaults rather than ignoring it
    /// silently (#5760).
    fn from_env_value(value: Option<&std::ffi::OsStr>) -> Self {
        let Some(value) = value else {
            return Self::default();
        };

        // jq reads only the first eight fields, so only their bytes have to be UTF-8: a stray
        // byte in a ninth field is never looked at.
        let Some(bytes) = os_str_bytes(value) else {
            eprintln!("Failed to set $JQ_COLORS");
            return Self::default();
        };
        let read = bytes
            .iter()
            .enumerate()
            .filter(|&(_, &byte)| byte == b':')
            .nth(JQ_COLORS_FIELDS - 1)
            .map_or(bytes, |(end, _)| &bytes[..end]);

        std::str::from_utf8(read)
            .ok()
            .and_then(Self::from_spec)
            .unwrap_or_else(|| {
                // Matches jq: warn on stderr, use defaults, but still exit successfully.
                eprintln!("Failed to set $JQ_COLORS");
                Self::default()
            })
    }
}

/// The bytes of an environment value: all of them on unix, where a value is any byte string. On
/// other platforms a value that is not Unicode has none to read, so it is treated as malformed.
#[cfg(unix)]
fn os_str_bytes(value: &std::ffi::OsStr) -> Option<&[u8]> {
    use std::os::unix::ffi::OsStrExt;
    Some(value.as_bytes())
}

#[cfg(not(unix))]
fn os_str_bytes(value: &std::ffi::OsStr) -> Option<&[u8]> {
    value.to_str().map(str::as_bytes)
}

/// Colorize a JSON string using ANSI escape codes.
/// This is a simple parser that adds colors to JSON tokens.
pub fn colorize_json(json: &str, scheme: &ColorScheme) -> String {
    let mut result = String::with_capacity(json.len() * 2);
    let mut colorizer = JsonColorizer::default();
    colorizer.push_str(json, scheme, &mut result);
    colorizer.finish(scheme, &mut result);
    result
}

/// [`colorize_json`] with the framing `succinctly yq` has always used for JSON
/// ([`JsonColorizer::per_token`]).
pub fn colorize_json_per_token(json: &str, scheme: &ColorScheme) -> String {
    let mut result = String::with_capacity(json.len() * 2);
    let mut colorizer = JsonColorizer::per_token();
    colorizer.push_str(json, scheme, &mut result);
    colorizer.finish(scheme, &mut result);
    result
}

/// The token [`JsonColorizer`] has started but not finished: the one
/// character of lookahead [`colorize_json`] needs, kept as state so a token
/// split across two writes is colored the same as one written whole (#808).
#[derive(Clone, Copy, Default)]
enum JsonToken {
    #[default]
    None,
    /// `true`, `false` or `null`: alphabetic characters continue it.
    Keyword,
    /// A number: digits and `.eE+-` continue it.
    Number,
    /// An `n`, colored once the next character says whether it starts `null`
    /// or the [`NAN_COLOR_MARKER`] `nan`.
    N,
    /// `na` of the NaN marker: the next character, whatever it is, ends it.
    Na,
    /// A [`SkippedKind::marker`] placeholder, and its kind once read: `>` ends it.
    Skipped(Option<char>),
}

/// [`colorize_json`] one chunk at a time, for a streamed render (#808):
/// [`Self::push_str`] colors each chunk as it arrives, and [`Self::finish`]
/// closes what the last one left open. Its state is the open token plus one
/// entry per open container, so it holds none of the text it has seen.
///
/// The bytes are jq 1.7.1's (#5473), which writes a container's color before its
/// opening bracket and again after every element and before the closing bracket, with a
/// reset only after the closing one, before each object key and after each `:`; an empty
/// container is its color, the two brackets and a reset.
#[derive(Default)]
pub struct JsonColorizer {
    in_string: bool,
    escape_next: bool,
    /// Open containers: `'{'` for an object, `'['` for an array, and whether it has had an element.
    depth_stack: Vec<(char, bool)>,
    expecting_key: bool, // True when next string in object is a key
    /// Whether the string being read is an object key, which jq closes with a reset alone.
    string_is_key: bool,
    /// A `:` was written; the next token starts after a reset.
    after_colon: bool,
    /// The framing before #5473, in which each bracket, comma and colon is wrapped in its color
    /// and a reset of its own. `succinctly yq -C -o json` keeps it: real yq's bytes are neither
    /// this nor jq's, and that is a separate difference from the one #5473 closes.
    per_token: bool,
    token: JsonToken,
}

impl JsonColorizer {
    /// A colorizer with the framing `succinctly yq` has always used for JSON: a reset after
    /// every bracket, comma and colon, and one color per container bracket (see `per_token`).
    pub fn per_token() -> Self {
        Self {
            per_token: true,
            ..Self::default()
        }
    }

    /// Colors `json` into `result`, carrying any token it ends inside over to
    /// the next call.
    pub fn push_str(&mut self, json: &str, scheme: &ColorScheme, result: &mut String) {
        let mut rest = json;
        while let Some(c) = rest.chars().next() {
            // A run of bytes that cannot change the state is copied whole:
            // string content up to a quote or escape, whitespace between
            // tokens, or the rest of a keyword or number. Each run ends at an
            // ASCII byte, so on a character boundary (#808).
            let run = match self.token {
                JsonToken::None if self.escape_next => 0,
                JsonToken::None if self.in_string => plain_run(rest, |b| b == b'"' || b == b'\\'),
                JsonToken::None => plain_run(rest, |b| !b.is_ascii_whitespace()),
                JsonToken::Keyword => plain_run(rest, |b| !b.is_ascii_alphabetic()),
                JsonToken::Number => plain_run(rest, |b| {
                    !(b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
                }),
                _ => 0,
            };
            if run > 0 {
                result.push_str(&rest[..run]);
                rest = &rest[run..];
                continue;
            }
            self.push_char(c, scheme, result);
            rest = &rest[c.len_utf8()..];
        }
    }

    /// Closes the token the input ended inside, if any.
    pub fn finish(&mut self, scheme: &ColorScheme, result: &mut String) {
        match core::mem::take(&mut self.token) {
            JsonToken::None => {}
            JsonToken::Keyword | JsonToken::Number => {
                result.push_str(&scheme.reset);
                self.value_done(scheme, result);
            }
            JsonToken::N => {
                result.push_str(&scheme.null);
                result.push('n');
                result.push_str(&scheme.reset);
                self.value_done(scheme, result);
            }
            JsonToken::Na => {
                push_nan(scheme, result);
                self.value_done(scheme, result);
            }
            // Only a writer's own placeholder starts one, and it is always whole.
            JsonToken::Skipped(_) => {} // patchcov: coverage tolerate-line reason="unreachable: a writer emits a placeholder whole, so the text never ends inside one (#5497)"
        }
    }

    /// A value ended: jq writes the enclosing container's color again, whether a `,` or the
    /// closing bracket follows.
    fn value_done(&mut self, scheme: &ColorScheme, result: &mut String) {
        if self.per_token {
            return;
        }
        if let Some((kind, nonempty)) = self.depth_stack.last_mut() {
            *nonempty = true;
            result.push_str(if *kind == '{' {
                &scheme.object
            } else {
                &scheme.array
            });
        }
    }

    fn push_char(&mut self, c: char, scheme: &ColorScheme, result: &mut String) {
        // A token only starts outside a string, and nothing that continues
        // one is a quote, so an open token means `in_string` is false.
        match self.token {
            JsonToken::None => {}
            JsonToken::Keyword if c.is_alphabetic() => {
                result.push(c);
                return;
            }
            JsonToken::Number if c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-') => {
                result.push(c); // patchcov: coverage tolerate-line reason="unreachable: push_str copies every character this arm accepts as part of a run, so push_char never sees one with a number open (#808)"
                return; // patchcov: coverage tolerate-line reason="unreachable: see the line above (#808)"
            }
            JsonToken::Keyword | JsonToken::Number => {
                result.push_str(&scheme.reset);
                self.token = JsonToken::None;
                self.value_done(scheme, result);
            }
            JsonToken::N if c == 'a' => {
                self.token = JsonToken::Na;
                return;
            }
            JsonToken::N => {
                result.push_str(&scheme.null);
                result.push('n');
                self.token = JsonToken::Keyword;
                return self.push_char(c, scheme, result);
            }
            JsonToken::Na => {
                self.token = JsonToken::None;
                push_nan(scheme, result);
                self.value_done(scheme, result);
                return;
            }
            JsonToken::Skipped(None) => {
                self.token = JsonToken::Skipped(Some(c));
                return;
            }
            JsonToken::Skipped(Some(kind)) => {
                // `c` is the closing `>`. jq writes the color of the value it skipped, the
                // marker and a reset (#5497).
                self.token = JsonToken::None;
                let kind = SkippedKind::from_placeholder(kind).unwrap_or(SkippedKind::Null);
                result.push_str(kind.color(scheme));
                result.push_str(SKIPPED_TOO_DEEP);
                result.push_str(&scheme.reset);
                self.value_done(scheme, result);
                return;
            }
        }

        if self.escape_next {
            result.push(c);
            self.escape_next = false;
            return;
        }

        if self.in_string {
            if c == '\\' {
                result.push(c);
                self.escape_next = true;
            } else if c == '"' {
                result.push(c);
                result.push_str(&scheme.reset);
                self.in_string = false;
                if !self.string_is_key {
                    self.value_done(scheme, result);
                }
            } else {
                result.push(c);
            }
        } else {
            // The reset jq writes after a `:` comes after the space that follows it, so it is
            // written where the value starts.
            if self.after_colon && !c.is_whitespace() {
                result.push_str(&scheme.reset);
                self.after_colon = false;
            }
            match c {
                '"' => {
                    // Use expecting_key to determine if this is a key; jq resets before each key.
                    if self.expecting_key {
                        if !self.per_token {
                            result.push_str(&scheme.reset);
                        }
                        result.push_str(&scheme.key);
                        self.expecting_key = false; // After seeing key, next string is value
                        self.string_is_key = true;
                    } else {
                        result.push_str(&scheme.string);
                        self.string_is_key = false;
                    }
                    result.push(c);
                    self.in_string = true;
                }
                '<' => self.token = JsonToken::Skipped(None),
                '{' => {
                    result.push_str(&scheme.object);
                    result.push(c);
                    if self.per_token {
                        result.push_str(&scheme.reset);
                    }
                    self.depth_stack.push(('{', false));
                    self.expecting_key = true; // First thing in object is a key
                }
                '[' => {
                    result.push_str(&scheme.array);
                    result.push(c);
                    if self.per_token {
                        result.push_str(&scheme.reset);
                    }
                    self.depth_stack.push(('[', false));
                    // Arrays don't have keys
                }
                '}' | ']' => {
                    // A container with an element writes its color once more before the
                    // bracket (`value_done` wrote the one after the last element).
                    let color = if c == '}' {
                        &scheme.object
                    } else {
                        &scheme.array
                    };
                    let nonempty = self.depth_stack.pop().is_some_and(|(_, nonempty)| nonempty);
                    if nonempty || self.per_token {
                        result.push_str(color);
                    }
                    result.push(c);
                    result.push_str(&scheme.reset);
                    self.expecting_key = false;
                    self.value_done(scheme, result);
                }
                ':' => {
                    // #3110: real jq wraps the key/value `:` in the *object*
                    // color, same as `{`/`}` -- confirmed live against jq
                    // 1.7.1 with both the default scheme and a custom
                    // `JQ_COLORS` where objects differ from arrays. The
                    // colon can only appear inside an object, so there is no
                    // array-adjacent case to branch on.
                    result.push_str(&scheme.object);
                    result.push(c);
                    if self.per_token {
                        result.push_str(&scheme.reset);
                    } else {
                        self.after_colon = true;
                    }
                    // After colon, we're expecting a value, not a key
                    self.expecting_key = false;
                }
                ',' => {
                    // #3110/#5473: jq writes the comma bare, after the enclosing container's
                    // color that `value_done` wrote when the element before it ended.
                    if self.per_token {
                        result.push_str(if self.depth_stack.last().map(|f| f.0) == Some('{') {
                            &scheme.object
                        } else {
                            &scheme.array
                        });
                    }
                    result.push(c);
                    if self.per_token {
                        result.push_str(&scheme.reset);
                    }
                    // After comma in object context, next string is a key
                    if self.depth_stack.last().map(|f| f.0) == Some('{') {
                        self.expecting_key = true;
                    }
                }
                't' => {
                    // true; the rest of the keyword continues the token
                    result.push_str(&scheme.true_);
                    result.push(c);
                    self.token = JsonToken::Keyword;
                }
                'f' => {
                    // false
                    result.push_str(&scheme.false_);
                    result.push(c);
                    self.token = JsonToken::Keyword;
                }
                'n' => {
                    // `null`, or `NAN_COLOR_MARKER` ("nan") standing in for a
                    // NaN number that must print as "null" but color
                    // differently (#3413; the render-time analogue of
                    // `jq::value::NAN_SENTINEL`'s parse-time NaN marker,
                    // same problem, different pipeline). The two share no
                    // other letter, and `format_json_impl` never emits any
                    // other bare n-leading token here, so the second
                    // character alone decides which (`JsonToken::N`) -- no
                    // need to buffer the whole word just to compare it
                    // afterward.
                    self.token = JsonToken::N;
                }
                '0'..='9' | '-' | '.' | 'e' | 'E' | '+' => {
                    result.push_str(&scheme.number);
                    result.push(c);
                    self.token = JsonToken::Number;
                }
                _ => {
                    // Whitespace and other characters
                    result.push(c);
                }
            }
        }
    }
}

/// How much text [`JsonColorWriter`] collects before coloring and writing it:
/// the size of the `BufWriter` behind the real writer, and the block #808
/// measured against coloring every small write as it arrived.
const COLOR_BLOCK_BYTES: usize = 8 * 1024;

/// A writer that colors the JSON text written to it on its way to `out`
/// (#5415), through [`JsonColorizer`], which colors the same bytes however
/// its input is cut. A renderer writing a token at a time can stream through
/// it without the uncolored render ever being a second whole-output `String`
/// next to the colored one: the working set is one block of each.
///
/// One writer per result: [`Self::finish`] closes the token the text ended
/// inside, and a fresh writer starts outside any container. A write that is
/// not a whole number of characters is carried over to the next one.
pub struct JsonColorWriter<'a, W: Write> {
    out: &'a mut W,
    scheme: &'a ColorScheme,
    lexer: JsonColorizer,
    /// Uncolored text not yet colored; ends mid-character only between writes.
    raw: Vec<u8>,
    colored: String,
    /// The error of the last write through `core::fmt::Write`, which `core::fmt::Error` cannot carry.
    failed: Option<std::io::Error>,
}

impl<'a, W: Write> JsonColorWriter<'a, W> {
    pub fn new(out: &'a mut W, scheme: &'a ColorScheme) -> Self {
        Self {
            out,
            scheme,
            lexer: JsonColorizer::default(),
            // Grown as written: a result is often a few bytes, and this is made per result.
            raw: Vec::new(),
            colored: String::new(),
            failed: None,
        }
    }

    /// The error a write through `core::fmt::Write` failed with, if one did (#7732).
    pub fn take_failure(&mut self) -> Option<std::io::Error> {
        self.failed.take()
    }

    /// Colors and writes what is left, closing the token the text ended in.
    pub fn finish(mut self) -> std::io::Result<()> {
        self.color_raw(true)?;
        self.lexer.finish(self.scheme, &mut self.colored);
        self.drain()
    }

    /// Colors `raw` up to its last whole character (all of it when `all`) and
    /// writes the result. The renderers write `str`s, so the only partial
    /// character is a write that split one; any other invalid byte is
    /// replaced, as `String::from_utf8_lossy` would.
    fn color_raw(&mut self, all: bool) -> std::io::Result<()> {
        let whole = if all {
            self.raw.len()
        } else {
            self.raw.len() - incomplete_tail(&self.raw)
        };
        let text = String::from_utf8_lossy(&self.raw[..whole]);
        self.lexer.push_str(&text, self.scheme, &mut self.colored);
        drop(text);
        self.raw.drain(..whole);
        self.drain()
    }

    fn drain(&mut self) -> std::io::Result<()> {
        if self.colored.is_empty() {
            return Ok(());
        }
        let written = self.out.write_all(self.colored.as_bytes());
        self.colored.clear();
        written
    }
}

impl<W: Write> Write for JsonColorWriter<'_, W> {
    fn write(&mut self, mut buf: &[u8]) -> std::io::Result<usize> {
        let total = buf.len();
        // A write far larger than a block (a whole rendered record) is
        // colored a block at a time rather than copied into `raw` whole.
        while !buf.is_empty() {
            let take = buf
                .len()
                .min(COLOR_BLOCK_BYTES.saturating_sub(self.raw.len()).max(1));
            self.raw.extend_from_slice(&buf[..take]);
            buf = &buf[take..];
            if self.raw.len() >= COLOR_BLOCK_BYTES {
                self.color_raw(false)?;
            }
        }
        Ok(total)
    }

    /// Does not flush `raw`: a partial token is only closed by [`Self::finish`].
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<W: Write> core::fmt::Write for JsonColorWriter<'_, W> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        Write::write_all(self, s.as_bytes()).map_err(|e| {
            self.failed = Some(e);
            core::fmt::Error
        })
    }
}

/// The length of the character `bytes` ends in the middle of, 0 when it ends on a boundary
/// (or in bytes that no character completes).
fn incomplete_tail(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(3) {
        let byte = bytes[bytes.len() - back];
        if byte & 0xC0 == 0x80 {
            continue;
        }
        let need = match byte {
            0xF0.. => 4,
            0xE0.. => 3,
            0xC0.. => 2,
            _ => 1,
        };
        return if need > back { back } else { 0 };
    }
    0
}

/// [`colorize_json`] for a render that is already bytes, written to `out` a
/// block at a time instead of collected into a second whole `String` (#5415).
pub fn write_colorized_json<W: Write>(
    out: &mut W,
    json: &[u8],
    scheme: &ColorScheme,
) -> std::io::Result<()> {
    let mut writer = JsonColorWriter::new(out, scheme);
    writer.write_all(json)?;
    writer.finish()
}

/// The length of `text`'s leading run of bytes `stops` rejects.
pub(crate) fn plain_run(text: &str, stops: impl Fn(u8) -> bool) -> usize {
    text.bytes().position(stops).unwrap_or(text.len())
}

/// jq wraps a NaN's "null" spelling in its number color, then its null
/// color, confirmed live against jq 1.7.1 on both Linux and macOS: `nan`
/// prints `\e[0;39m\e[0;90mnull\e[0m\e[0m`.
fn push_nan(scheme: &ColorScheme, result: &mut String) {
    result.push_str(&scheme.number);
    result.push_str(&scheme.null);
    result.push_str("null");
    result.push_str(&scheme.reset);
    result.push_str(&scheme.reset);
}

/// `message` up to its first NUL byte, as jq's own `%s` writes it (#7442).
///
/// jq prints an uncaught error with `fprintf(stderr, "jq: error (at %s): %s\n", ...)` over the
/// message's C string, so the text after a NUL (`error("a\u0000b")`) is never written, in jq 1.7.1
/// and 1.8.2 alike. The error value itself stays whole: `try error("a\u0000b") catch length` is 3.
/// A non-string value is dumped as JSON, which escapes its NULs, and needs no cut.
pub(crate) fn c_string_prefix(message: &str) -> &str {
    message.split('\0').next().unwrap_or(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    // #7214: a failed write to standard output keeps its identity through `flush_then_err` and `anyhow`.
    #[test]
    fn jq_stdout_tags_a_failed_write_but_not_a_closed_pipe_7214() {
        use std::io::ErrorKind;
        let tagged = JqStdout::tag(std::io::Error::from_raw_os_error(9));
        assert!(is_output_write_failed(&tagged));
        assert_eq!(
            output_write_failure(&anyhow::Error::new(tagged)),
            Some("Bad file descriptor")
        );
        for kind in [ErrorKind::BrokenPipe, ErrorKind::Interrupted] {
            assert!(
                !is_output_write_failed(&JqStdout::tag_with(kind.into(), false)),
                "{kind:?}"
            );
        }
        // #7732: started with SIGPIPE ignored, a closed pipe is jq's failed write, with jq's strerror.
        #[cfg(unix)]
        {
            let closed = JqStdout::tag_with(std::io::Error::from_raw_os_error(libc::EPIPE), true);
            assert_eq!(closed.kind(), ErrorKind::BrokenPipe);
            assert_eq!(
                output_write_failure(&anyhow::Error::new(closed)),
                Some("Broken pipe")
            );
        }
        assert!(!is_output_write_failed(&JqStdout::tag_with(
            ErrorKind::Interrupted.into(),
            true
        )));
        assert_eq!(OutputWriteFailed("x".into()).to_string(), "x");
        assert!(output_write_failure(&anyhow::anyhow!("other")).is_none());
    }

    /// `JqStdout` writes to descriptor 1 without owning it (#7477), so it has no `Drop` that could close it, and
    /// `Default` is `new`. An empty write is a no-op on any descriptor.
    #[cfg(unix)]
    #[test]
    fn jq_stdout_does_not_own_descriptor_1_7477() {
        assert!(!std::mem::needs_drop::<JqStdout>());
        let mut out = JqStdout::new();
        assert_eq!(out.write(b"").unwrap(), 0);
        assert!(out.flush().is_ok());
        let mut again = JqStdout::default();
        assert_eq!(again.write(b"").unwrap(), 0);
    }

    #[test]
    fn flush_then_err_keeps_a_failed_stdout_write_as_the_error_7214() {
        struct Failing;
        impl Write for Failing {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(JqStdout::tag(std::io::Error::from_raw_os_error(9)))
            }
        }
        // The flush fails with a stdout write failure: it replaces a plain error ...
        let e = flush_then_err::<_, ()>(&mut Failing, anyhow::anyhow!("boom")).unwrap_err();
        assert_eq!(output_write_failure(&e), Some("Bad file descriptor"));
        // ... and an error that already is one is returned as it was.
        let first = anyhow::Error::new(JqStdout::tag(std::io::Error::from_raw_os_error(28)));
        let e = flush_then_err::<_, ()>(&mut Failing, first).unwrap_err();
        assert_eq!(output_write_failure(&e), Some("No space left on device"));
    }
    use indexmap::IndexMap;

    /// A `Write` mock whose `flush()` always fails while `write`/`write_all`
    /// always succeed, counting how many times the inner `flush()` was
    /// actually invoked -- used to verify `LoudFlushWriter` (#1680) always
    /// gives `Drop` a real, independent flush attempt of its own.
    struct FlushFailsWriter {
        flush_calls: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl std::io::Write for FlushFailsWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.flush_calls.set(self.flush_calls.get() + 1);
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "mock broken pipe",
            ))
        }
    }

    /// `Drop` always attempts its own flush, even after an explicit caller
    /// flush already failed -- deliberately not deduplicated (see the type's
    /// own doc comment for why: a dedup flag keyed only on explicit
    /// `.flush()` calls would miss the equally-common case where the
    /// failure is only ever observed through a plain `write`/`write_all`
    /// call, silently disabling the backstop for the rest of the writer's
    /// life). The accepted cost is this occasional second, cosmetic
    /// diagnostic line for the same underlying failure.
    #[test]
    fn loud_flush_writer_drop_always_attempts_its_own_flush_1680() {
        let flush_calls = std::rc::Rc::new(std::cell::Cell::new(0));
        {
            let mut w = LoudFlushWriter::new(FlushFailsWriter {
                flush_calls: flush_calls.clone(),
            });
            w.write_all(b"hello").unwrap();
            assert!(w.flush().is_err());
            assert_eq!(flush_calls.get(), 1);
        }
        assert_eq!(
            flush_calls.get(),
            2,
            "Drop's own attempt runs regardless of an earlier explicit flush"
        );
    }

    /// The actual #1680 fix: a caller that never explicitly flushes (every
    /// early-return `?` this issue names) still gets exactly one flush
    /// attempt, from `Drop` -- unlike `std::io::BufWriter`'s own `Drop`,
    /// which would also attempt this but silently discard the result.
    #[test]
    fn loud_flush_writer_flushes_on_drop_when_never_flushed_explicitly_1680() {
        let flush_calls = std::rc::Rc::new(std::cell::Cell::new(0));
        {
            let mut w = LoudFlushWriter::new(FlushFailsWriter {
                flush_calls: flush_calls.clone(),
            });
            w.write_all(b"hello").unwrap();
        }
        assert_eq!(
            flush_calls.get(),
            1,
            "Drop's own attempt is the only one, and it must happen"
        );
    }

    /// A `write`/`write_all` failure doesn't leave `LoudFlushWriter` in a
    /// state where `Drop` skips its own flush attempt -- there is no
    /// tracked "already failed" state to leave stale, unlike an earlier
    /// version of this type that tracked explicit-flush failures only and
    /// risked exactly this once extended to writes (see the type's own doc
    /// comment).
    #[test]
    fn loud_flush_writer_drop_still_flushes_after_a_write_failure_1680() {
        struct WriteFailsWriter {
            flush_calls: std::rc::Rc<std::cell::Cell<usize>>,
        }

        impl std::io::Write for WriteFailsWriter {
            fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "mock broken pipe",
                ))
            }

            fn flush(&mut self) -> std::io::Result<()> {
                self.flush_calls.set(self.flush_calls.get() + 1);
                Ok(())
            }
        }

        let flush_calls = std::rc::Rc::new(std::cell::Cell::new(0));
        {
            let mut w = LoudFlushWriter::new(WriteFailsWriter {
                flush_calls: flush_calls.clone(),
            });
            // A small `write_all` just lands in `BufWriter`'s own internal
            // buffer without ever reaching the inner writer at all -- write
            // past its default capacity so this actually exercises the
            // inner `write()` call the real bug (#1680 review) is about.
            assert!(w.write_all(&vec![0u8; 64 * 1024]).is_err());
        }
        assert_eq!(
            flush_calls.get(),
            1,
            "a write failure must not suppress Drop's own flush attempt"
        );
    }

    /// The jq default spec, spelled out. Parsing this must be a no-op.
    /// Null color is `0;90`, matching jq 1.7.1's own default (#3413,
    /// confirmed live against both the macOS and Linux release binaries).
    const DEFAULT_SPEC: &str = "0;90:0;39:0;39:0;39:0;32:1;39:1;39:1;34";

    /// The two upstreams disagree on the exit code for an uncaught error, and
    /// both runners route through this mapping. Pinning it here keeps the jq
    /// and yq call sites from drifting apart independently (#355).
    #[test]
    fn test_error_exit_code_per_style() {
        assert_eq!(DiagStyle::Jq.error_exit_code(), 5, "jq exits 5");
        assert_eq!(DiagStyle::Yq.error_exit_code(), 1, "mikefarah/yq exits 1");
        // Distinct from -e's codes, which describe a *successful* falsy result.
        assert_ne!(DiagStyle::Jq.error_exit_code(), exit_codes::NO_OUTPUT);
        assert_ne!(DiagStyle::Jq.error_exit_code(), exit_codes::FALSE_OR_NULL);
    }

    /// A bare `halt_error` (no explicit exit code) is documented to exit with
    /// the same code as an uncaught error in the same mode (#791) — but the
    /// two constants live in different crates (`JqSemantics`/`YqSemantics`'s
    /// `DEFAULT_HALT_ERROR_CODE` in the library, `DiagStyle::error_exit_code`
    /// here in the binary) linked only by a comment on each side, with
    /// nothing that would catch one drifting from the other. Pinning the
    /// equality directly, rather than each side only asserting against its
    /// own hardcoded expectation, is what actually enforces the invariant.
    #[test]
    fn test_bare_halt_error_default_matches_uncaught_error_exit_code() {
        use succinctly::jq::{EvalSemantics, JqSemantics, YqSemantics};

        assert_eq!(
            JqSemantics::DEFAULT_HALT_ERROR_CODE,
            DiagStyle::Jq.error_exit_code(),
            "bare halt_error in jq mode must exit like an uncaught error"
        );
        assert_eq!(
            YqSemantics::DEFAULT_HALT_ERROR_CODE,
            DiagStyle::Yq.error_exit_code(),
            "bare halt_error in yq mode must exit like an uncaught error"
        );
    }

    #[test]
    fn test_input_location_display() {
        assert_eq!(InputLocation::at(Some("a.json"), 2).to_string(), "a.json:2");
        // No file means stdin, matching `print_validation_error`'s convention.
        assert_eq!(InputLocation::at(None, 1).to_string(), "<stdin>:1");
        // `-n`: no input to point at.
        assert_eq!(InputLocation::unknown().to_string(), "<unknown>");
    }

    /// jq flags a raised payload that is not a string; internal errors, which
    /// carry no payload, are message-shaped and never flagged.
    #[test]
    fn test_not_a_string_marker_tracks_the_payload() {
        assert!(!EvalError::new("expected object, got number").payload_is_not_a_string());
        assert!(!EvalError::from_value(OwnedValue::String("boom".into())).payload_is_not_a_string());
        assert!(EvalError::from_value(OwnedValue::Null).payload_is_not_a_string());
        assert!(EvalError::from_value(OwnedValue::Int(42)).payload_is_not_a_string());
        // The rendered message is unchanged by retaining the payload.
        assert_eq!(
            EvalError::from_value(OwnedValue::String("boom".into())).message,
            "boom"
        );
        assert_eq!(EvalError::from_value(OwnedValue::Int(42)).message, "42");
    }

    #[test]
    fn test_error_sink_starts_clean_and_latches() {
        let mut sink = ErrorSink::default();
        assert!(!sink.hit(), "a run with no error must not fail");
        sink.report(
            DiagStyle::Jq,
            &EvalError::new("boom"),
            &InputLocation::at(None, 1),
        );
        assert!(sink.hit(), "an uncaught error must fail the run");
    }

    /// #5576: a decode failure is worded as jq's parse error when jq's parser has one for the
    /// stream, and stops the run; when it has none, the evaluator's own report stands and the
    /// stream is not read again for the next one.
    #[test]
    fn test_error_sink_words_a_decode_failure_as_jqs_parse_error_5576() {
        use std::cell::Cell;
        let asked = Rc::new(Cell::new(0));
        let mut sink = ErrorSink::default();
        let counter = Rc::clone(&asked);
        sink.set_stream_fault(StreamFault::new(move || {
            counter.set(counter.get() + 1);
            None
        }));
        let at = InputLocation::at(Some("a.json"), 1);
        let decode = EvalError::decode_failure("bad");
        sink.report(DiagStyle::Jq, &decode, &at);
        sink.report(DiagStyle::Jq, &decode, &at);
        assert_eq!(
            asked.get(),
            1,
            "jq's parser is asked once, then its answer stands"
        );
        assert!(!sink.parse_stopped(), "no parse error, so the run reads on");
        assert!(sink.hit() && sink.beyond_jq());

        let mut sink = ErrorSink::default();
        sink.set_stream_fault(StreamFault::new(|| Some(String::from("jq's message"))));
        assert!(
            format!("{sink:?}").contains("StreamFault"),
            "a held hook prints by name"
        );
        sink.report(DiagStyle::Jq, &EvalError::new("a type error"), &at);
        assert!(
            !sink.parse_stopped(),
            "only a decode failure is worded by jq's parser"
        );
        sink.report(DiagStyle::Jq, &decode, &at);
        assert!(sink.parse_stopped());
        assert!(!sink.beyond_jq(), "jq's own error, not one beyond it");
        assert_eq!(sink.report_count(), 2);
    }

    #[test]
    fn test_error_sink_input_failed_counts_from_the_last_input_start() {
        let at = InputLocation::at(None, 1);
        let mut sink = ErrorSink::default();
        assert!(!sink.input_failed());
        sink.report(DiagStyle::Jq, &EvalError::new("boom"), &at);
        assert!(
            sink.input_failed(),
            "an error fails the input it was raised in"
        );
        sink.start_input();
        assert!(!sink.input_failed(), "the next input starts clean (#5471)");
        assert!(sink.hit(), "the run still remembers it");
        sink.report(DiagStyle::Jq, &EvalError::new("boom"), &at);
        assert!(sink.input_failed());
    }

    #[test]
    fn test_error_sink_errors_jq_never_raises_stay_failed_across_inputs() {
        let at = InputLocation::at(None, 1);
        for err in [
            EvalError::decode_failure("bad"),
            EvalError::resource_limit("cap"),
        ] {
            let mut sink = ErrorSink::default();
            sink.report(DiagStyle::Jq, &EvalError::new("boom"), &at);
            sink.start_input();
            assert!(!sink.beyond_jq(), "a program error is the input's own");
            sink.report(DiagStyle::Jq, &err, &at);
            sink.start_input();
            assert!(!sink.input_failed());
            assert!(sink.beyond_jq(), "{} stays failed (#5471)", err.message);
            assert_eq!(
                sink.program_error_count(),
                1,
                "{} is not the program's",
                err.message
            );
        }
    }

    #[test]
    fn test_jq_colors_valid_sgr() {
        assert!(is_valid_sgr("0;31"));
        assert!(is_valid_sgr("1"));
        assert!(is_valid_sgr("0;31;4"));
        // An empty field is valid and selects the empty SGR sequence.
        assert!(is_valid_sgr(""));
        // A trailing separator is accepted, as in jq.
        assert!(is_valid_sgr("0;31;"));

        // Anything that is not a digit or ';' is rejected, so arbitrary text can
        // never be interpolated into the escape sequence.
        assert!(!is_valid_sgr("0;3a"));
        assert!(!is_valid_sgr("0;31m"));
        assert!(!is_valid_sgr("31 "));
        assert!(!is_valid_sgr("-1"));
        assert!(!is_valid_sgr("bogus"));
    }

    #[test]
    fn test_jq_colors_spec_sets_every_field_in_order() {
        let scheme = ColorScheme::from_spec("1:2:3:4:5:6:7:8").expect("spec is valid");
        assert_eq!(scheme.null, "\x1b[1m");
        assert_eq!(scheme.false_, "\x1b[2m");
        assert_eq!(scheme.true_, "\x1b[3m");
        assert_eq!(scheme.number, "\x1b[4m");
        assert_eq!(scheme.string, "\x1b[5m");
        assert_eq!(scheme.array, "\x1b[6m");
        assert_eq!(scheme.object, "\x1b[7m");
        assert_eq!(scheme.key, "\x1b[8m");
        // reset is not settable via JQ_COLORS.
        assert_eq!(scheme.reset, default_colors::RESET);
    }

    #[test]
    fn test_jq_colors_default_spec_round_trips() {
        let scheme = ColorScheme::from_spec(DEFAULT_SPEC).expect("spec is valid");
        assert_eq!(scheme.null, default_colors::NULL);
        assert_eq!(scheme.string, default_colors::STRING);
        assert_eq!(scheme.key, default_colors::KEY);
    }

    #[test]
    fn test_jq_colors_empty_field_selects_empty_sgr() {
        // jq treats an empty field as "\x1b[m", not as "keep the default".
        let scheme = ColorScheme::from_spec("0;31:::::::").expect("spec is valid");
        assert_eq!(scheme.null, "\x1b[0;31m");
        assert_eq!(scheme.false_, "\x1b[m");
        assert_eq!(scheme.object, "\x1b[m");
        assert_eq!(scheme.key, default_colors::KEY);
    }

    /// #5751: the loop ends when the text after a `:` is empty, so a trailing empty field is
    /// never read and an empty spec sets nothing. Expected values captured from jq 1.7.1.
    #[test]
    fn test_jq_colors_loop_ends_at_empty_remainder_5751() {
        let none = ColorScheme::from_spec("").unwrap();
        assert_eq!(none.null, default_colors::NULL);
        let three = ColorScheme::from_spec(":::").unwrap();
        assert_eq!(three.null, "\x1b[m");
        assert_eq!(three.true_, "\x1b[m");
        assert_eq!(three.number, default_colors::NUMBER);
        let one = ColorScheme::from_spec("1:").unwrap();
        assert_eq!(one.null, "\x1b[1m");
        assert_eq!(one.false_, default_colors::FALSE);
        let colon = ColorScheme::from_spec(":").unwrap();
        assert_eq!(colon.null, "\x1b[m");
        assert_eq!(colon.false_, default_colors::FALSE);
        // Seven colons is eight fields' worth of text but only seven are read.
        let seven = ColorScheme::from_spec("1:::::::").unwrap();
        assert_eq!(seven.key, default_colors::KEY);
    }

    /// #5750: a field over the colour buffer rejects the whole spec; twelve bytes still fits.
    #[test]
    fn test_jq_colors_overlong_field_rejects_whole_spec_5750() {
        assert!(ColorScheme::from_spec("123456789012").is_some());
        assert!(ColorScheme::from_spec("1234567890123").is_none());
        assert!(ColorScheme::from_spec("1;2;3;4;5;6;7;8;9").is_none());
        // Only the first eight fields are read, so an overlong ninth is ignored.
        assert!(ColorScheme::from_spec("1:2:3:4:5:6:7:8:1234567890123").is_some());
        // A later field is checked too, and so is one after a good one.
        assert!(ColorScheme::from_spec("1:1234567890123").is_none());
    }

    #[test]
    fn test_jq_colors_short_spec_keeps_remaining_defaults() {
        let scheme = ColorScheme::from_spec("0;31").expect("spec is valid");
        assert_eq!(scheme.null, "\x1b[0;31m");
        assert_eq!(scheme.false_, default_colors::FALSE);
        assert_eq!(scheme.key, default_colors::KEY);
    }

    #[test]
    fn test_jq_colors_extra_fields_are_ignored_unvalidated() {
        // jq only looks at the first eight fields, so a ninth is dropped even when
        // it would not have validated.
        let scheme =
            ColorScheme::from_spec(&format!("{DEFAULT_SPEC}:bogus")).expect("spec is valid");
        assert_eq!(scheme.null, default_colors::NULL);
        assert_eq!(scheme.key, default_colors::KEY);
    }

    #[test]
    fn test_jq_colors_invalid_field_rejects_whole_spec() {
        // One bad field discards the good ones too, rather than applying them.
        assert!(ColorScheme::from_spec("bogus:0;39:0;39:0;39:0;32:1;39:1;39:9;95").is_none());
        assert!(ColorScheme::from_spec("0;31:bogus").is_none());
        assert!(ColorScheme::from_spec("0;31;4:0;39:0;39:0;39:0;32:1;39:1;39:0;31m").is_none());
    }

    /// #808: yq's `--colors -o=json` colors a streamed render in the pieces the streamers write,
    /// so coloring it piecewise must give the bytes coloring it whole does -- including a
    /// keyword, number or the NaN marker split between two pieces, or ending the input.
    #[test]
    fn test_json_colorizer_output_is_independent_of_chunking_808() {
        let scheme = ColorScheme::default();
        for json in [
            r#"{"a":[true,false,null,-1.5e+3,"s\"x"],"b":nan,"c":{}}"#,
            "[nan]",
            "nan",
            "na",
            "n",
            "tru",
            "12",
            "[\"é\",\"\\\\\"]\n\0",
        ] {
            let whole = colorize_json(json, &scheme);
            let ends: Vec<usize> = json.char_indices().map(|(i, _)| i).skip(1).collect();
            let in_pieces = |cuts: &[usize]| {
                let mut colorizer = JsonColorizer::default();
                let mut result = String::new();
                let mut start = 0;
                for &cut in cuts {
                    colorizer.push_str(&json[start..cut], &scheme, &mut result);
                    start = cut;
                }
                colorizer.push_str(&json[start..], &scheme, &mut result);
                colorizer.finish(&scheme, &mut result);
                result
            };
            assert_eq!(in_pieces(&ends), whole, "{json:?} one character at a time");
            for &cut in &ends {
                assert_eq!(in_pieces(&[cut]), whole, "{json:?} cut at {cut}");
            }
        }
    }

    /// #5415: [`JsonColorWriter`] gives the bytes [`colorize_json`] does however its input is cut
    /// into writes -- one byte at a time, across a block, or inside a multi-byte character -- and
    /// whichever of its two `Write` impls feeds it.
    #[test]
    fn test_json_color_writer_matches_colorize_json_at_every_cut_5415() {
        let scheme = ColorScheme::default();
        let long = format!(
            "[{}]",
            (0..2500)
                .map(|i| format!(r#"{{"k{i}":"é☃\u00e9{i}","n":[{i},nan,true,null]}}"#))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(long.len() > 4 * COLOR_BLOCK_BYTES);
        for json in [
            r#"{"a":[true,false,null,-1.5e+3,"s\"x"],"b":nan,"c":{}}"#,
            "[\"é☃😀\"]",
            "nan",
            "n",
            "tru",
            "12",
            "",
            long.as_str(),
        ] {
            let whole = colorize_json(json, &scheme);
            let bytes = json.as_bytes();
            let write_in = |cuts: &[usize]| {
                let mut out = Vec::new();
                let mut writer = JsonColorWriter::new(&mut out, &scheme);
                let mut at = 0;
                for &cut in cuts.iter().chain(&[bytes.len()]) {
                    writer.write_all(&bytes[at..cut]).unwrap();
                    at = cut;
                }
                writer.finish().unwrap();
                String::from_utf8(out).unwrap()
            };
            assert_eq!(write_in(&[]), whole, "one write: {json:.40}");
            if bytes.len() < 200 {
                for cut in 0..=bytes.len() {
                    assert_eq!(write_in(&[cut]), whole, "cut at {cut}: {json}");
                }
                let every: Vec<usize> = (0..=bytes.len()).collect();
                assert_eq!(write_in(&every), whole, "a byte at a time: {json}");
            } else {
                // Cuts inside a character and either side of a block boundary.
                for cut in [
                    1,
                    2,
                    3,
                    COLOR_BLOCK_BYTES - 1,
                    COLOR_BLOCK_BYTES,
                    COLOR_BLOCK_BYTES + 1,
                ] {
                    assert_eq!(write_in(&[cut]), whole, "cut at {cut}");
                }
                let sevens: Vec<usize> = (1..bytes.len() / 7).map(|i| i * 7).collect();
                assert_eq!(write_in(&sevens), whole, "in sevens");
            }
            let mut sink = Vec::new();
            let mut writer = JsonColorWriter::new(&mut sink, &scheme);
            core::fmt::Write::write_str(&mut writer, json).unwrap();
            writer.finish().unwrap();
            assert_eq!(
                String::from_utf8(sink).unwrap(),
                whole,
                "fmt::Write: {json:.40}"
            );
            let mut blocks = Vec::new();
            write_colorized_json(&mut blocks, bytes, &scheme).unwrap();
            assert_eq!(
                String::from_utf8(blocks).unwrap(),
                whole,
                "write_colorized_json"
            );
        }
    }

    /// #5415: a byte the renderers never write -- invalid UTF-8 -- is replaced, not dropped, and
    /// a character cut short by the end of the text is closed by `finish`.
    #[test]
    fn test_json_color_writer_replaces_invalid_utf8_5415() {
        let scheme = ColorScheme::default();
        for bytes in [
            &b"[\"a\xffb\"]"[..],
            &b"\"\xc3"[..],
            &b"\"\xe2\x98"[..],
            &b"\"\x80\x80\x80\x80"[..],
        ] {
            let mut out = Vec::new();
            write_colorized_json(&mut out, bytes, &scheme).unwrap();
            let want = colorize_json(&String::from_utf8_lossy(bytes), &scheme);
            assert_eq!(String::from_utf8(out).unwrap(), want, "{bytes:?}");
        }
    }

    /// Bytes that no character completes are not held back for one.
    #[test]
    fn test_incomplete_tail_5415() {
        assert_eq!(incomplete_tail(b""), 0);
        assert_eq!(incomplete_tail(b"ab"), 0);
        assert_eq!(incomplete_tail("é".as_bytes()), 0);
        assert_eq!(incomplete_tail(&"é".as_bytes()[..1]), 1);
        assert_eq!(incomplete_tail(&"☃".as_bytes()[..2]), 2);
        assert_eq!(incomplete_tail(&"😀".as_bytes()[..3]), 3);
        assert_eq!(incomplete_tail(b"a\x80\x80\x80\x80"), 0);
    }

    /// An invalid byte does not take a character split across two writes down with it.
    #[test]
    fn test_json_color_writer_keeps_a_split_character_after_an_invalid_byte_5415() {
        let scheme = ColorScheme::default();
        let mut out = Vec::new();
        let mut writer = JsonColorWriter::new(&mut out, &scheme);
        // Enough to fill a block, so the first `color_raw` runs between the halves.
        let filler = "1,".repeat(COLOR_BLOCK_BYTES / 2);
        writer.write_all(b"[\"\xff").unwrap();
        writer.write_all(filler.as_bytes()).unwrap();
        writer.write_all(b"\xe2\x98").unwrap();
        writer.write_all(b"\x83\"]").unwrap();
        writer.finish().unwrap();
        let want = colorize_json(&format!("[\"\u{fffd}{filler}\u{2603}\"]"), &scheme);
        assert_eq!(String::from_utf8(out).unwrap(), want);
    }

    /// A writer whose `write` fails is reported, at the write that fills a block or at `finish`.
    #[test]
    fn test_json_color_writer_reports_a_failed_write_5415() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let scheme = ColorScheme::default();
        assert!(Broken.write(b"x").is_err());
        Broken.flush().unwrap();
        let mut broken = Broken;
        let mut writer = JsonColorWriter::new(&mut broken, &scheme);
        writer.write_all(b"[1]").unwrap();
        writer.flush().unwrap();
        assert!(writer.finish().is_err());
        let mut broken = Broken;
        let mut writer = JsonColorWriter::new(&mut broken, &scheme);
        let block = "1".repeat(COLOR_BLOCK_BYTES);
        assert!(writer.write_all(block.as_bytes()).is_err());
        let mut broken = Broken;
        let mut writer = JsonColorWriter::new(&mut broken, &scheme);
        assert!(core::fmt::Write::write_str(&mut writer, &block).is_err());
    }

    #[test]
    fn test_colorize_json_token_aware() {
        let out = colorize_json(r#"{"a":true}"#, &ColorScheme::default());
        // Object keys are colored as keys, not as string values.
        assert!(out.contains("\x1b[1;34m\"a\""));
        // Keywords are colored once as whole tokens, never letter-by-letter.
        assert!(out.contains("\x1b[0;39mtrue\x1b[0m"));
        assert!(!out.contains("\x1b[0;39mt\x1b[0m"));
    }

    #[test]
    fn test_escape_json_string() {
        assert_eq!(escape_json_string("hello"), "hello");
        assert_eq!(escape_json_string("hello\nworld"), "hello\\nworld");
        assert_eq!(escape_json_string("say \"hi\""), "say \\\"hi\\\"");
    }

    #[test]
    fn test_format_json_sorts_keys() {
        let mut obj = IndexMap::new();
        obj.insert("z".to_string(), OwnedValue::Int(1));
        obj.insert("a".to_string(), OwnedValue::Int(2));
        let value = OwnedValue::Object(obj.into());

        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: true,
            ascii: false,
            convention: JsonConvention::JqCompat,
            json_sourced: false,
        };
        assert_eq!(format_json(&value, &opts), r#"{"a":2,"z":1}"#);
    }

    /// #6814: containers append into one buffer, so their punctuation and
    /// indentation are written by hand. `serde_json` is the independent oracle
    /// for compact and 2-space output over nesting, empties and every
    /// first/middle/last-child position (key sorting has its own test above).
    #[test]
    fn format_json_containers_match_serde_json_6814() {
        fn owned(v: &serde_json::Value) -> OwnedValue {
            match v {
                serde_json::Value::Null => OwnedValue::Null,
                serde_json::Value::Bool(b) => OwnedValue::Bool(*b),
                serde_json::Value::Number(n) => OwnedValue::Int(n.as_i64().unwrap()),
                serde_json::Value::String(s) => OwnedValue::String(s.as_str().into()),
                serde_json::Value::Array(a) => {
                    OwnedValue::Array(a.iter().map(owned).collect::<Vec<_>>().into())
                }
                serde_json::Value::Object(o) => OwnedValue::Object(
                    o.iter()
                        .map(|(k, v)| (k.clone(), owned(v)))
                        .collect::<IndexMap<_, _>>()
                        .into(),
                ),
            }
        }
        let doc = r#"{"e":{},"a":[],"n":[[],[[]],{"x":{}},[{"b":[1,2,{"c":null}]}]],
            "z":{"b":1,"a":{"y":true,"x":[false,"s"]}},"m":[{"q":1},{"q":2}],"last":0}"#;
        let value: serde_json::Value = serde_json::from_str(doc).unwrap();
        let value_owned = owned(&value);
        for indent in ["", "  "] {
            let opts = JsonFormatOpts {
                mark_nan_for_color: false,
                indent,
                compact: indent.is_empty(),
                sort_keys: false,
                ascii: false,
                convention: JsonConvention::JqCompat,
                json_sourced: false,
            };
            let expected = if indent.is_empty() {
                serde_json::to_string(&value).unwrap()
            } else {
                serde_json::to_string_pretty(&value).unwrap()
            };
            assert_eq!(
                format_json(&value_owned, &opts),
                expected,
                "indent {indent:?}"
            );
        }
    }

    /// jq mode's `OwnedValue::Float` arm always uses [`jq_bare_float_display`]
    /// (Rust's shortest representation: a whole float drops its trailing
    /// `.0`) -- #2988 removed the dead `PreserveWholeFloat` alternative this
    /// test used to also exercise here, since jq mode never took it (see
    /// that issue for why: it was reachable only through a yq-mode
    /// construction site whose result `format_json_impl` never read).
    #[test]
    fn test_format_json_float_jq_mode_shortest() {
        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: false,
            convention: JsonConvention::JqCompat,
            json_sourced: false,
        };
        assert_eq!(format_json(&OwnedValue::Float(1.0), &opts), "1");
        assert_eq!(format_json(&OwnedValue::Float(1.5), &opts), "1.5");
    }

    /// Oracle-verified against real yq v4.53.3 (#997): threshold boundaries
    /// on both sides of zero, sign handling, and the `e+NN`/`e-NN` spelling.
    #[test]
    fn test_format_float_yq_997() {
        assert_eq!(format_float_yq(0.0), "0.0");
        assert_eq!(format_float_yq(-0.0), "-0.0");
        // In-range: decimal, always with a fractional part.
        assert_eq!(format_float_yq(150000.0), "150000.0");
        assert_eq!(format_float_yq(0.00015), "0.00015");
        assert_eq!(format_float_yq(1.5), "1.5");
        // Past the threshold: scientific, lowercase `e`, signed, exponent
        // padded to at least 2 digits.
        assert_eq!(format_float_yq(1_500_000.0), "1.5e+06");
        assert_eq!(format_float_yq(0.000015), "1.5e-05");
        assert_eq!(format_float_yq(-1_500_000.0), "-1.5e+06");
        assert_eq!(format_float_yq(1e100), "1e+100");
        assert_eq!(format_float_yq(1e-100), "1e-100");
    }

    /// yq mode's `OwnedValue::Float` arm must use [`format_float_yq`],
    /// matching real yq's own behavior (#997) -- distinct from the jq-mode
    /// rendering in [`test_format_json_float_jq_mode_shortest`] above (a
    /// whole float keeps its `.0` here, unlike jq mode's shortest form,
    /// which drops it).
    #[test]
    fn test_format_json_yq_mode_computed_float_scientific_notation_997() {
        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: false,
            convention: JsonConvention::Preserve,
            json_sourced: false,
        };
        let huge = OwnedValue::Float(1e100);
        assert_eq!(format_json(&huge, &opts), "1e+100");
        let whole = OwnedValue::Float(150000.0);
        assert_eq!(format_json(&whole, &opts), "150000.0");
    }

    #[test]
    fn test_escape_json_string_control_and_specials() {
        assert_eq!(escape_json_string("a\\b"), "a\\\\b");
        assert_eq!(escape_json_string("\x08\x0C"), "\\b\\f");
        assert_eq!(escape_json_string("\r\t"), "\\r\\t");
        // Other C0 controls fall back to \uXXXX, and so does DEL.
        assert_eq!(escape_json_string("\x01"), "\\u0001");
        assert_eq!(escape_json_string("\u{7f}"), "\\u007f");
        // C1 controls (U+0080..=U+009F) do NOT: jq emits them raw, and only
        // `char::is_control()` — which this used to branch on — calls them
        // controls. Pinned against jq-1.7.1 (#385):
        //
        //     $ printf '"\302\205"' | jq -r tojson | od -An -c
        //         "  302 205   "  \n
        assert_eq!(escape_json_string("\u{85}"), "\u{85}");
        assert_eq!(escape_json_string("\u{80}\u{9f}"), "\u{80}\u{9f}");
        // Non-ASCII passes through unescaped.
        assert_eq!(escape_json_string("café"), "café");
    }

    #[test]
    fn test_escape_json_string_ascii_escapes_non_ascii() {
        // Shared escape arms match the non-ASCII escaper.
        assert_eq!(escape_json_string_ascii("say \"hi\""), "say \\\"hi\\\"");
        assert_eq!(
            escape_json_string_ascii("a\\b\x08\x0C\r\t\n"),
            "a\\\\b\\b\\f\\r\\t\\n"
        );
        assert_eq!(escape_json_string_ascii("\x01"), "\\u0001");
        // BMP characters escape as a single \uXXXX unit.
        assert_eq!(escape_json_string_ascii("é"), "\\u00e9");
        // Astral characters escape as a UTF-16 surrogate pair.
        assert_eq!(escape_json_string_ascii("😀"), "\\ud83d\\ude00");
    }

    #[test]
    fn test_escape_json_string_yq_matches_mikefarah_yq() {
        // Backspace/form-feed use the long \u00xx form (NOT jq's \b/\f) — #262.
        assert_eq!(escape_json_string_yq("\x08\x0C"), "\\u0008\\u000c");
        // \t/\n/\r keep their short forms.
        assert_eq!(escape_json_string_yq("\t\n\r"), "\\t\\n\\r");
        // Quotes/backslashes escape as usual.
        assert_eq!(escape_json_string_yq("a\"\\b"), "a\\\"\\\\b");
        // Other C0 controls fall back to \u00xx.
        assert_eq!(
            escape_json_string_yq("\x00\x07\x0b\x1b"),
            "\\u0000\\u0007\\u000b\\u001b"
        );
        // DEL (0x7f) and C1 controls (0x80..=0x9f) are emitted RAW, like yq.
        assert_eq!(escape_json_string_yq("\u{7f}"), "\u{7f}");
        assert_eq!(escape_json_string_yq("\u{85}"), "\u{85}");
        assert_eq!(escape_json_string_yq("\u{80}\u{9f}"), "\u{80}\u{9f}");
        // Printable ASCII and non-ASCII pass through unescaped.
        assert_eq!(escape_json_string_yq("café"), "café");
    }

    #[test]
    fn test_escape_json_string_ascii_yq_escapes_non_ascii() {
        // Quote/backslash and the \n/\r/\t short forms escape as usual.
        assert_eq!(
            escape_json_string_ascii_yq("a\"\\b\n\r\t"),
            "a\\\"\\\\b\\n\\r\\t"
        );
        // Same control-char rules as escape_json_string_yq...
        assert_eq!(escape_json_string_ascii_yq("\x08\x0C"), "\\u0008\\u000c");
        assert_eq!(escape_json_string_ascii_yq("\u{7f}"), "\u{7f}"); // DEL stays raw (ASCII)
                                                                     // ...but non-ASCII (including C1) escapes as \uXXXX.
        assert_eq!(escape_json_string_ascii_yq("\u{85}"), "\\u0085");
        assert_eq!(escape_json_string_ascii_yq("é"), "\\u00e9");
        assert_eq!(escape_json_string_ascii_yq("😀"), "\\ud83d\\ude00");
    }

    #[test]
    fn test_format_json_yq_ascii_routes_through_ascii_yq_escaper() {
        // yq control-escape + ASCII mode escapes both keys and values via
        // escape_json_string_ascii_yq: BS -> \u0008 (long form), C1/non-ASCII
        // -> \uXXXX. Exercises the (Yq, ascii) dispatch arm in format_json.
        let mut obj = IndexMap::new();
        obj.insert(
            "ké".to_string(),
            OwnedValue::String("a\x08\u{85}é".to_string().into()),
        );
        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: true,
            convention: JsonConvention::Preserve,
            json_sourced: false,
        };
        assert_eq!(
            format_json(&OwnedValue::Object(obj.into()), &opts),
            r#"{"k\u00e9":"a\u0008\u0085\u00e9"}"#
        );
    }

    #[test]
    fn test_format_json_non_finite_floats_1087() {
        // NaN has no fallback text and stays "null" in jq mode; a computed
        // Infinity (no source literal) renders jq's own DBL_MAX text
        // instead, matching #1087's fix to `value.rs`'s `to_json` and
        // `jq_runner.rs`'s CLI formatters -- this is the third formatter
        // that needed the identical split.
        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: false,
            convention: JsonConvention::JqCompat,
            json_sourced: false,
        };
        assert_eq!(format_json(&OwnedValue::Float(f64::NAN), &opts), "null");
        assert_eq!(
            format_json(&OwnedValue::Float(f64::INFINITY), &opts),
            "1.7976931348623157e+308"
        );
        assert_eq!(
            format_json(&OwnedValue::Float(f64::NEG_INFINITY), &opts),
            "-1.7976931348623157e+308"
        );

        // yq mode is deliberately left unchanged (#1087's own open design
        // question -- real yq's Go encoding/json errors on Infinity rather
        // than substituting anything).
        let yq_opts = JsonFormatOpts {
            convention: JsonConvention::Preserve,
            json_sourced: false,
            ..opts
        };
        assert_eq!(
            format_json(&OwnedValue::Float(f64::INFINITY), &yq_opts),
            "null"
        );
    }

    /// #2874: the three conventions are the *only* three number-literal
    /// renderings this formatter has, and each one is reached by naming its
    /// variant -- not by a `(control_escape, jq_compat)` pair whose fourth
    /// combination was unconstructible-but-expressible.
    ///
    /// Written as an exhaustive `match` over the enum rather than a list of
    /// three asserts: a fourth variant makes *this test* fail to compile
    /// too, so the invariant the refactor buys (`format_json_impl`'s number
    /// arms cannot silently inherit a body) has a pin of its own and is not
    /// left resting on a doc comment.
    #[test]
    fn format_json_number_literal_is_exhaustive_over_conventions_2874() {
        // `0.1e1` separates the reformatting convention from the two
        // preserving ones: both of those echo it verbatim, while jq's own
        // reader canonicalizes it to `1` (confirmed live against jq 1.7.1 --
        // `format_number_jq_compat` agrees with real jq on this spelling).
        let literal = OwnedValue::NumberLiteral(NumberRepr::Float(1.0), "0.1e1".into());
        for convention in [
            JsonConvention::Preserve,
            JsonConvention::JqPreserveInput,
            JsonConvention::JqCompat,
        ] {
            let opts = JsonFormatOpts {
                mark_nan_for_color: false,
                indent: "",
                compact: true,
                sort_keys: false,
                ascii: false,
                convention,
                json_sourced: false,
            };
            let expected = match convention {
                JsonConvention::Preserve | JsonConvention::JqPreserveInput => "0.1e1",
                JsonConvention::JqCompat => "1",
            };
            assert_eq!(
                format_json(&literal, &opts),
                expected,
                "convention={convention:?}"
            );
        }
    }

    /// #2874: the escape table is the *other* axis, and `JqPreserveInput`
    /// sits on the jq side of it while preserving numbers -- the exact
    /// independence #2209 established. A test per axis, because collapsing
    /// the two fields into one enum is only safe if neither axis quietly
    /// picked up the other's answer.
    #[test]
    fn format_json_escape_table_follows_mode_not_preserve_2874() {
        // Backspace: jq's table has the `\b` short form, yq's spells it
        // `\u0008`.
        let value = OwnedValue::String("a\u{8}b".to_string().into());
        let opts = |convention| JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: false,
            convention,
            json_sourced: false,
        };
        assert_eq!(
            format_json(&value, &opts(JsonConvention::JqCompat)),
            r#""a\bb""#
        );
        assert_eq!(
            format_json(&value, &opts(JsonConvention::JqPreserveInput)),
            r#""a\bb""#,
            "--preserve-input keeps jq's escape table (#2209)"
        );
        assert_eq!(
            format_json(&value, &opts(JsonConvention::Preserve)),
            r#""a\u0008b""#,
            "yq's bundle uses yq's escape table"
        );
    }

    #[test]
    fn test_format_json_non_finite_number_literal_1087() {
        // A `NumberLiteral` whose source text overflows f64 to infinity
        // (`1e400`) still has its own text to fall back to -- jq mode
        // echoes the mantissa-preserving reformat (`format_number_jq_compat`
        // already handles this correctly), not `DBL_MAX` text or "null" --
        // confirmed live against jq 1.7.1, `1e400 | .` echoes `1E+400`.
        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: false,
            convention: JsonConvention::JqCompat,
            json_sourced: false,
        };
        let overflowed = OwnedValue::NumberLiteral(
            succinctly::jq::NumberRepr::Float(f64::INFINITY),
            "1e400".into(),
        );
        assert_eq!(format_json(&overflowed, &opts), "1E+400");

        // yq mode echoes the literal verbatim regardless of finiteness
        // (#1008's byte-for-byte preservation convention) -- confirmed live
        // against real yq.
        let yq_opts = JsonFormatOpts {
            convention: JsonConvention::Preserve,
            json_sourced: false,
            ..opts
        };
        assert_eq!(format_json(&overflowed, &yq_opts), "1e400");

        // NaN still has no fallback text in either mode.
        let nan_lit =
            OwnedValue::NumberLiteral(succinctly::jq::NumberRepr::Float(f64::NAN), "nan".into());
        assert_eq!(format_json(&nan_lit, &opts), "null");
    }

    #[test]
    fn test_format_json_empty_containers() {
        let pretty = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "  ",
            compact: false,
            sort_keys: false,
            ascii: false,
            convention: JsonConvention::JqCompat,
            json_sourced: false,
        };
        assert_eq!(format_json(&OwnedValue::array(), &pretty), "[]");
        assert_eq!(
            format_json(&OwnedValue::Object(IndexMap::new().into()), &pretty),
            "{}"
        );
    }

    #[test]
    fn test_format_json_pretty_ascii_object() {
        let mut obj = IndexMap::new();
        obj.insert(
            "é".to_string(),
            OwnedValue::array_from(vec![OwnedValue::String("ü".to_string().into())]),
        );
        let value = OwnedValue::Object(obj.into());
        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "  ",
            compact: false,
            sort_keys: false,
            ascii: true,
            convention: JsonConvention::JqCompat,
            json_sourced: false,
        };
        assert_eq!(
            format_json(&value, &opts),
            "{\n  \"\\u00e9\": [\n    \"\\u00fc\"\n  ]\n}"
        );
    }

    #[test]
    fn test_colorize_json_arrays_keywords_numbers_escapes() {
        let out = colorize_json(r#"[false,12.5e+1,"a\"b",null]"#, &ColorScheme::default());
        // jq 1.7.1's bytes (#5473): the array color before `[` and, once more, before `]`, with
        // a reset only after the closing bracket.
        assert_eq!(
            out,
            concat!(
                "\x1b[1;39m[",
                "\x1b[0;39mfalse",
                "\x1b[0m",
                "\x1b[1;39m,",
                "\x1b[0;39m12.5e+1",
                "\x1b[0m",
                "\x1b[1;39m,",
                "\x1b[0;32m\"a\\\"b\"",
                "\x1b[0m",
                "\x1b[1;39m,",
                "\x1b[0;90mnull",
                "\x1b[0m",
                "\x1b[1;39m",
                "\x1b[1;39m]",
                "\x1b[0m",
            )
        );
    }

    /// #3413: a NaN's `null` spelling colors differently from a real `null`
    /// -- jq wraps it in the number color, then the null color, confirmed
    /// live against jq 1.7.1 on both the macOS and Linux release binaries
    /// (`\e[0;39m\e[0;90mnull\e[0m\e[0m`). `format_json`'s NaN branches emit
    /// [`NAN_COLOR_MARKER`] instead of a bare `null` when
    /// `mark_nan_for_color` is set, and `colorize_json` is what turns that
    /// back into the correctly-colored literal `null` text.
    #[test]
    fn test_colorize_json_nan_marker_gets_the_jq_double_wrap_3413() {
        let scheme = ColorScheme::default();
        assert_eq!(
            colorize_json(NAN_COLOR_MARKER, &scheme),
            "\x1b[0;39m\x1b[0;90mnull\x1b[0m\x1b[0m"
        );
        // A real `null` alongside a NaN marker: each keeps its own color,
        // proving the two are told apart positionally, not just in isolation.
        assert_eq!(
            colorize_json(&format!("[null,{NAN_COLOR_MARKER},1,null]"), &scheme),
            concat!(
                "\x1b[1;39m[",
                "\x1b[0;90mnull",
                "\x1b[0m",
                "\x1b[1;39m,",
                "\x1b[0;39m",
                "\x1b[0;90mnull",
                "\x1b[0m",
                "\x1b[0m",
                "\x1b[1;39m,",
                "\x1b[0;39m1",
                "\x1b[0m",
                "\x1b[1;39m,",
                "\x1b[0;90mnull",
                "\x1b[0m",
                "\x1b[1;39m",
                "\x1b[1;39m]",
                "\x1b[0m",
            )
        );
    }

    /// #3413: `format_json` emits [`NAN_COLOR_MARKER`] for a NaN only when
    /// `mark_nan_for_color` asks for it -- the marker is not valid JSON on
    /// its own, so the default (non-colorizing) behavior must still be the
    /// plain `null` text every other caller of `format_json` relies on.
    #[test]
    fn test_format_json_nan_marker_gated_by_option_3413() {
        let nan = OwnedValue::Float(f64::NAN);
        let mut opts = JsonFormatOpts {
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: false,
            convention: JsonConvention::JqCompat,
            json_sourced: false,
            mark_nan_for_color: false,
        };
        assert_eq!(format_json(&nan, &opts), "null");
        opts.mark_nan_for_color = true;
        assert_eq!(format_json(&nan, &opts), NAN_COLOR_MARKER);

        // The `NumberLiteral` arm (a parsed NaN, not a computed one) takes
        // the same path.
        let nan_literal =
            OwnedValue::NumberLiteral(succinctly::jq::NumberRepr::Float(f64::NAN), "nan".into());
        opts.mark_nan_for_color = false;
        assert_eq!(format_json(&nan_literal, &opts), "null");
        opts.mark_nan_for_color = true;
        assert_eq!(format_json(&nan_literal, &opts), NAN_COLOR_MARKER);
    }

    /// #3110: the `:` takes the object color and the `,` its enclosing
    /// container's color (array vs object), exactly as jq colors them.
    /// Uses a custom scheme where objects (`1;37`) and arrays (`1;36`)
    /// differ, so the two container colors are distinguishable -- with the
    /// default scheme both are `1;39` and a wrong assignment would be
    /// invisible. All rows byte-confirmed against jq 1.7.1 under the same
    /// `JQ_COLORS`.
    #[test]
    fn test_colorize_json_wraps_separators_3110() {
        let scheme = ColorScheme::from_spec("1;31:1;32:1;33:1;34:1;35:1;36:1;37:1;30").unwrap();

        // Object: `{`, `}`, `:` and the `,` all take the object color. The bytes are
        // jq 1.7.1's (#5473): no reset after `{` or `,`, one before each key and after each
        // `:`, the color again after each value and before `}`.
        assert_eq!(
            colorize_json(r#"{"a":1,"b":2}"#, &scheme),
            concat!(
                "\x1b[1;37m{",
                "\x1b[0m",
                "\x1b[1;30m\"a\"",
                "\x1b[0m",
                "\x1b[1;37m:",
                "\x1b[0m",
                "\x1b[1;34m1",
                "\x1b[0m",
                "\x1b[1;37m,",
                "\x1b[0m",
                "\x1b[1;30m\"b\"",
                "\x1b[0m",
                "\x1b[1;37m:",
                "\x1b[0m",
                "\x1b[1;34m2",
                "\x1b[0m",
                "\x1b[1;37m",
                "\x1b[1;37m}",
                "\x1b[0m",
            )
        );

        // Array: `[`, `]` and the `,`s all take the array color.
        assert_eq!(
            colorize_json("[1,2,3]", &scheme),
            concat!(
                "\x1b[1;36m[",
                "\x1b[1;34m1",
                "\x1b[0m",
                "\x1b[1;36m,",
                "\x1b[1;34m2",
                "\x1b[0m",
                "\x1b[1;36m,",
                "\x1b[1;34m3",
                "\x1b[0m",
                "\x1b[1;36m",
                "\x1b[1;36m]",
                "\x1b[0m",
            )
        );

        // Nested: inside an object that lives in an array, the `:` and `{`
        // keep the object color while the *array's* own `,` is array-colored.
        assert_eq!(
            colorize_json(r#"[{"a":1},2]"#, &scheme),
            concat!(
                "\x1b[1;36m[",
                "\x1b[1;37m{",
                "\x1b[0m",
                "\x1b[1;30m\"a\"",
                "\x1b[0m",
                "\x1b[1;37m:",
                "\x1b[0m",
                "\x1b[1;34m1",
                "\x1b[0m",
                "\x1b[1;37m",
                "\x1b[1;37m}",
                "\x1b[0m",
                "\x1b[1;36m,",
                "\x1b[1;34m2",
                "\x1b[0m",
                "\x1b[1;36m",
                "\x1b[1;36m]",
                "\x1b[0m",
            )
        );
    }

    #[test]
    fn test_print_build_configuration_smoke() {
        // Diagnostic output; assert it runs without panicking for both tools.
        print_build_configuration("jq");
        print_build_configuration("yq");
    }

    /// `depth` levels of single-element array nesting: `[[[...[Null]...]]]`.
    fn linear_array_nest(depth: usize) -> OwnedValue {
        let mut v = OwnedValue::Null;
        for _ in 0..depth {
            v = OwnedValue::array_from(vec![v]);
        }
        v
    }

    /// #1005: `value` is a filter's evaluated output (e.g. a `reduce`
    /// accumulator growing one level per iteration), which has no
    /// adversarial *document* behind it — `format_json_impl` must
    /// independently refuse to recurse past the same limit rather than
    /// overflow the stack. Under jq's conventions it stops at jq's print depth
    /// first (#5497, `format_json_writes_the_marker_past_print_depth_5497`), so
    /// the limit is yq's.
    #[test]
    fn format_json_panics_past_nesting_depth_limit_1005() {
        use succinctly::jq::MAX_VALUE_TREE_DEPTH;

        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: false,
            convention: JsonConvention::Preserve,
            json_sourced: false,
        };

        let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
        let _ = format_json(&under, &opts);

        let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| format_json(&over, &opts)));
        assert!(
            result.is_err(),
            "format_json should panic at MAX_VALUE_TREE_DEPTH"
        );
    }

    /// Every kind of value, owned or read through a cursor, maps to the kind jq colors its
    /// marker with, and its placeholder comes back from the colorizer as the marker in that
    /// color (#5497).
    #[test]
    fn skipped_kind_maps_marks_and_colors_every_kind_5497() {
        use succinctly::jq::JqValue;
        use succinctly::json::light::StandardJson;
        use succinctly::json::JsonIndex;
        use SkippedKind::*;

        let owned = [
            (OwnedValue::Null, Null),
            (OwnedValue::Bool(false), False),
            (OwnedValue::Bool(true), True),
            (OwnedValue::Int(1), Number),
            (OwnedValue::Float(1.5), Number),
            (OwnedValue::String("s".into()), String),
            (OwnedValue::array_from(vec![]), Array),
            (OwnedValue::Object(IndexMap::new().into()), Object),
        ];
        for (value, kind) in &owned {
            assert_eq!(SkippedKind::of(value), *kind, "{value:?}");
        }

        let lazy: Vec<(JqValue<'_, Vec<u64>>, SkippedKind)> = vec![
            (JqValue::Null, Null),
            (JqValue::Bool(false), False),
            (JqValue::Bool(true), True),
            (JqValue::Int(1), Number),
            (JqValue::Float(1.5), Number),
            (JqValue::RawNumber(b"1"), Number),
            (JqValue::NumberLiteral("1".into()), Number),
            (JqValue::String("s".into()), String),
            (JqValue::Array(vec![]), Array),
            (JqValue::LazyIndexRange(0), Array),
            (
                JqValue::Object(succinctly::jq::ObjectMapOf::default()),
                Object,
            ),
        ];
        for (value, kind) in &lazy {
            assert_eq!(SkippedKind::of_jq_value(value), *kind);
        }
        for (text, kind) in [
            ("null", Null),
            ("false", False),
            ("true", True),
            ("1", Number),
            ("\"s\"", String),
            ("[1]", Array),
            ("{}", Object),
        ] {
            let index = JsonIndex::build(text.as_bytes());
            let cursor = index.root(text.as_bytes());
            assert_eq!(
                SkippedKind::of_jq_value(&JqValue::Cursor(cursor)),
                kind,
                "{text}"
            );
            if let StandardJson::Object(fields) = cursor.value() {
                let keys = JqValue::LazyKeysArray {
                    fields,
                    collapse: false,
                };
                assert_eq!(SkippedKind::of_jq_value(&keys), Array);
            }
        }

        let scheme = ColorScheme::default();
        for kind in [Null, False, True, Number, String, Array, Object] {
            assert_eq!(kind.marker(false), SKIPPED_TOO_DEEP);
            let placeholder = kind.marker(true);
            let middle = placeholder.chars().nth(1).unwrap();
            assert_eq!(SkippedKind::from_placeholder(middle), Some(kind));
            assert_eq!(
                colorize_json(placeholder, &scheme),
                format!("{}{SKIPPED_TOO_DEEP}{}", kind.color(&scheme), scheme.reset)
            );
        }
        assert_eq!(SkippedKind::from_placeholder('?'), None);
    }

    /// jq's conventions print anything more than jq's print depth down as the marker, or, in
    /// text about to be colored, as the placeholder the colorizer turns into the marker in the
    /// skipped value's color (#5497).
    #[test]
    fn format_json_writes_the_marker_past_print_depth_5497() {
        use succinctly::jq::JQ_MAX_PRINT_DEPTH;

        let mut opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: false,
            convention: JsonConvention::JqCompat,
            json_sourced: false,
        };
        let open = "[".repeat(JQ_MAX_PRINT_DEPTH + 1);
        let close = "]".repeat(JQ_MAX_PRINT_DEPTH + 1);
        let past = linear_array_nest(JQ_MAX_PRINT_DEPTH + 1);
        assert_eq!(
            format_json(&past, &opts),
            format!("{open}{SKIPPED_TOO_DEEP}{close}")
        );
        opts.mark_nan_for_color = true;
        let text = format_json(&past, &opts);
        assert_eq!(text, format!("{open}<n>{close}"));
        let colored = colorize_json(&text, &ColorScheme::default());
        let marker = format!(
            "{}{SKIPPED_TOO_DEEP}{}",
            default_colors::NULL,
            default_colors::RESET
        );
        assert!(colored.contains(&marker), "{colored}");
    }

    /// Pins `Terminator::from_flags`'s precedence table by name (#1711),
    /// mirroring `env_config::ColorChoice::from_flags`'s own
    /// `from_flags_maps_each_flag_combination` test for the identical
    /// "two mutually exclusive CLI bools" shape -- nul wins if both are
    /// somehow set.
    #[test]
    fn terminator_from_flags_maps_each_flag_combination() {
        assert_eq!(Terminator::from_flags(false, false), Terminator::Newline);
        assert_eq!(Terminator::from_flags(false, true), Terminator::None);
        assert_eq!(Terminator::from_flags(true, false), Terminator::Nul);
        assert_eq!(Terminator::from_flags(true, true), Terminator::Nul);
    }
}
