//! Where a program's compile and module errors are found and printed, in jq's order and wording.

use super::*;

/// Report a single compile-time syntax error in jq 1.7.1's report shape
/// (#2703), the same family the undefined-name path
/// ([`report_compile_errors`]) builds inline:
///
/// ```text
/// jq: error: unexpected end of input at <top-level>, line 1:
/// 1 +
/// jq: 1 compile error
/// ```
///
/// The `at ...` label is `<top-level>` for the main filter and a module's
/// canonical absolute path for a module-body parse failure. `source` is the
/// text the error lives in and `offset` its byte position; the line the
/// error is on, and the echoed line's trailing padding, come from
/// [`line_at_offset`] -- the "existing reporter's own helper" the issue
/// points Path 2/Path 4 at.
///
/// Two fidelity limits, both recorded in
/// `docs/compliance/jq/limitations.md`:
///
/// - **Wording is succinctly's own, not jq's.** jq's `syntax error,
///   unexpected ...` phrasing -- which token name, which "expecting ..."
///   list, and the `(Unix shell quoting issues?)` suffix -- is a function of
///   its bison parse state, and a lone [`jq::ParseError`] reason cannot
///   reproduce it (`1 +` and `."` are both "end of input" here, but jq
///   distinguishes them, the latter appending a QQSTRING expect-list).
/// - **Padding is the column rule, not a formula.** jq's own
///   `locfile_locate` `%*s` width is not formula-derived (probing `1 +`,
///   `[1,]`, `def f: ;`, `1 2`, `if then`, `?` gives no consistent rule), so
///   this points at the error column and differs from jq, where it differs
///   at all, only in trailing whitespace.
///
/// This is the main filter's report, a single error with no blank line before
/// the trailer, as in jq. A *module's* syntax error is a [`ReportEntry::Syntax`]
/// among the other entries and is printed by [`print_report_entry`].
///
/// A parse error can carry others jq reports after it (#5510: every constant non-string object
/// key, and whatever syntax error follows them): each is printed in jq's order and the trailer
/// counts them all.
pub(super) fn report_syntax_error(errors: &[jq::ParseError], source: &str, location: &str) {
    for each in errors {
        print_syntax_error(&each.message, source, each.position, location);
    }
    let count = errors.len();
    eprintln!(
        "jq: {count} compile error{}",
        if count == 1 { "" } else { "s" }
    );
}

/// The position-and-echo part of [`report_syntax_error`], without the
/// trailer, so a module's syntax error can sit among other entries in one
/// report (#3573).
pub(super) fn print_syntax_error(message: &str, source: &str, offset: usize, location: &str) {
    let (line_no, line_text, column) = syntax_error_site(source, offset);
    print_position_error(
        format_args!("{message}"),
        location,
        line_no,
        &line_text,
        column,
    );
}

/// Print `"{message} at {location}, line {line_no}:"` followed by the
/// offending source line and its caret-padding -- the two-line position+caret
/// shape every "compile error at a known byte position" diagnostic in this
/// file needs ([`report_syntax_error`] and, through [`report_site_error`],
/// every "name is not defined" report), so a caret-format change (added
/// column info, a third line, a different style) has exactly one definition
/// to update. `message` is `std::fmt::Arguments` rather than an owned
/// `String` so building it (often just a name with a sigil glued on) never
/// allocates.
fn print_position_error(
    message: std::fmt::Arguments,
    location: &str,
    line_no: usize,
    line_text: &str,
    column: usize,
) {
    eprint!(
        "{}",
        position_error_text(message, location, line_no, line_text, column)
    );
}

/// [`print_position_error`]'s two lines as text, for the one caller that has to carry them
/// to stderr itself (`modulemeta`'s load failure, #5321).
pub(super) fn position_error_text(
    message: std::fmt::Arguments,
    location: &str,
    line_no: usize,
    line_text: &str,
    column: usize,
) -> String {
    format!(
        "jq: error: {message} at {location}, line {line_no}:\n{line_text}{}\n",
        " ".repeat(column)
    )
}

/// Validate JSON bytes and print a formatted error message if invalid.
/// Returns Ok(()) if valid, Err with exit code if invalid.
pub(super) fn validate_json_input(input: &[u8], filename: Option<&str>) -> Result<(), i32> {
    if let Err(err) = validate::validate(input) {
        print_validation_error(&err, input, filename);
        Err(exit_codes::COMPILE_ERROR) // Use compile error exit code for validation failures
    } else {
        Ok(())
    }
}

/// Print a formatted validation error message.
fn print_validation_error(err: &ValidationError, input: &[u8], filename: Option<&str>) {
    let pos = &err.position;

    // Print error header
    eprintln!("jq: validation error: {}", err.kind);

    // Print location
    let location = match filename {
        Some(f) => format!("{}:{}:{}", f, pos.line, pos.column),
        None => format!("<stdin>:{}:{}", pos.line, pos.column),
    };
    eprintln!("  --> {location}");

    // Print context snippet if possible
    if let Some((line_content, caret_offset)) = get_error_line(input, pos.line, pos.column) {
        let line_num_width = pos.line.to_string().len().max(3);
        let blank_padding = " ".repeat(line_num_width + 2);

        eprintln!("{blank_padding}|");
        eprintln!(
            " {:>width$} | {}",
            pos.line,
            line_content,
            width = line_num_width
        );
        eprintln!("{}| {}^", blank_padding, " ".repeat(caret_offset));
    }

    eprintln!();
}

/// Report every diagnostic the compile-time resolution pass could not
/// resolve, in jq's own compile-error shape (#1473, extended to all of them
/// by #2037, extended again to unbound `$variable`s by #2734):
///
/// ```text
/// jq: error: f/3 is not defined at <top-level>, line 1:
/// def f(x): x; if false then f(1;2;3) else 1 end
/// jq: 1 compile error
/// ```
///
/// **Each line is read off a real call-site position where one exists**
/// (#2085). `Expr::FuncCall` still carries no source position — adding one
/// would grow `Expr` and perturb its `Debug`/`PartialEq` — so `call_sites`
/// is the parallel table [`jq::collect_call_sites`] builds during a parse
/// instead, holding the byte offset of every *call*'s own identifier. Because
/// only the generic call-parsing path records into it, an object key, a
/// `$`-variable, or a string that merely spells the same identifier is absent
/// from it by construction. A `$variable` diagnostic has no equivalent table
/// (there is no call-site-style scan for variable references) — it always
/// uses the text-search fallback below, on `${name}` rather than the bare
/// name, so it cannot mistake an unrelated `nope` occurrence (a field, a
/// call) for the `$nope` reference that actually failed.
///
/// That closes the misfire this used to have. Before #2085 every line was
/// found by searching `filter` for the offending identifier, which matched any
/// occurrence of the spelling rather than a call specifically — so
/// `{nosuch: 1} | nosuch` cited the harmless object key on line 1 instead of
/// the failing call on line 2 (jq 1.7.1 says line 2).
///
/// **The text search is still the fallback**, for the cases the table cannot
/// answer: a call inlined from an `include`d module or `~/.jq` has no
/// occurrence in `filter`, and a filter whose own parse differed from the one
/// `collect_call_sites` performs may under-record. Repeated undefined names
/// are still matched positionally against the table in source order, and the
/// fallback keeps its own resume-after-previous-match behaviour so a repeated
/// name still finds its own occurrence rather than repeating the first.
///
/// A filter whose failing call came from an `include`d module or `~/.jq` has
/// no occurrence in `filter` at all, and drops the line marker and source
/// echo rather than inventing a position.
///
/// jq pads the echoed line with trailing spaces (a `%*s` in its own
/// `locfile_locate`); the padding width follows the failing node's start
/// column for a simple undefined name but points elsewhere for an
/// arity mismatch, so this reproduces the column rule rather than every case.
/// It is trailing whitespace either way.
///
/// Diagnostics are reported in `errors`' own order — [`jq::resolve_all_jq`]
/// puts them in jq's own order (a block's closures in instruction order, not
/// always source order, #3583) and drops the errors jq itself never reports
/// (those beneath a compile unit with an error of its own, #3391), and
/// real jq interleaves a program's undefined calls and undefined variables by
/// position rather than grouping by kind (confirmed live: `$bar, foo, $baz`
/// reports all three left to right), so this function must not re-sort or
/// re-group them.
/// Report one unresolved call, in jq's own `name/arity is not defined at
/// {location}[, line N:]` shape. Tries `source`'s own call-site table first
/// (the real, parser-recorded position -- see [`jq::CallSite`], and since
/// #3010 this includes a namespaced call, recorded under its joined
/// `namespace::name` spelling), then a text-search fallback for a call the
/// table does not record -- an `include`d module or `~/.jq` call with no
/// occurrence in `source` at all, or a filter whose own parse differed from
/// the one that built the table -- and finally the bare `at {location}` form
/// if even that fails.
///
/// `taken`/`resume_from` are the caller's own per-name counters (each
/// caller keys its own map, since `filter` and a given module are unrelated
/// namespaces of occurrences), kept in step across *both* the table and
/// text-search paths so a repeated name walks its own successive
/// occurrences rather than re-citing a position already used (#2085
/// review, finding 1) -- shared by both callers below so that discipline
/// cannot drift between them the way it did before this was one function.
fn report_unresolved_call(
    name: &str,
    arity: usize,
    location: &str,
    source: &str,
    call_sites: &[jq::CallSite],
    occurrence_index: usize,
    resume_from: &mut usize,
) {
    // #2955: a link-run pruning gap could in principle leave a stub's target
    // unresolved, surfacing its internal `\0link:<id>::name` spelling here.
    // `display_name` is a no-op for every ordinary name, so this costs
    // nothing on the common path.
    let name = jq::ModuleRun::display_name(name);
    // #2635: `occurrence_index` (from `resolve::UnresolvedCall`, computed
    // while walking the same tree in the same source order) counts *every*
    // earlier call to this `(name, arity)` pair, resolved or not -- not
    // just the earlier ones that also happened to fail, which is what a
    // simple "how many times have *we* reported this name" counter would
    // give. That distinction is exactly what made `(def f: 1; f) | f` cite
    // the resolving `f` inside the parens instead of the failing one after
    // the pipe: both are `f/0`, but only the second is actually this
    // error's own occurrence.
    let from_table = call_sites
        .iter()
        .filter(|c| c.name == name && c.arity == arity)
        .nth(occurrence_index)
        .map(|c| c.offset);
    if let Some(offset) = from_table {
        *resume_from = offset + name.len();
        let (line_no, line_text, column) = line_at_offset(source, offset);
        report_site_error(
            format_args!("{name}/{arity}"),
            location,
            Some((line_no, &line_text, column)),
        );
        return;
    }

    match locate_identifier_from(source, name, *resume_from) {
        Some((line_no, line_text, column, end)) => {
            *resume_from = end;
            report_site_error(
                format_args!("{name}/{arity}"),
                location,
                Some((line_no, &line_text, column)),
            );
        }
        None => {
            report_site_error(format_args!("{name}/{arity}"), location, None);
        }
    }
}

/// Print one "`header` is not defined"-shaped compile-error line against
/// `location`, given the site's resolved `(line_no, line_text, column)` if a
/// lookup found one -- the print body [`report_unresolved_call`],
/// [`report_unbound_var`], and [`report_unresolved_label`] all need, on top
/// of [`print_position_error`]'s own shared caret rendering, so a format
/// change (added column info, a third line, a different caret style) has
/// exactly one definition to update. `header` is `std::fmt::Arguments`
/// rather than an owned `String` so a call site never allocates just to glue
/// a sigil onto a name.
fn report_site_error(
    header: std::fmt::Arguments,
    location: &str,
    site: Option<(usize, &str, usize)>,
) {
    match site {
        Some((line_no, line_text, column)) => {
            print_position_error(
                format_args!("{header} is not defined"),
                location,
                line_no,
                line_text,
                column,
            );
        }
        None => {
            eprintln!("jq: error: {header} is not defined at {location}");
        }
    }
}

/// Report one unbound `$name` against `source` (the main filter, or a
/// module's own text), at its `site_index`-th recorded site -- the variable
/// twin of [`report_unresolved_call`].
///
/// Unlike calls, no text-search fallback: `collect_var_sites` records every
/// `$name` a parse sees (a `$name` token has none of the retry, shadow or
/// builtin-fallback machinery that can make the call-site table diverge from
/// the real parse). A text search could land on a coincidental `$name` in a
/// string or comment, so a missing table entry gets a file-only report.
/// `site_index` is always a resolver-computed occurrence count (#3107), so
/// callers have nothing left to do with whether the table had that site --
/// unlike `report_unresolved_call`'s own fallback-driving `bool`, this one
/// had no remaining reader once that was true for both call sites.
fn report_unbound_var(
    name: &str,
    location: &str,
    source: &str,
    var_sites: &[jq::VarSite],
    site_index: usize,
) {
    let offset = var_sites
        .iter()
        .filter(|v| v.name == name)
        .nth(site_index)
        .map(|v| v.offset);
    let site = offset.map(|offset| line_at_offset(source, offset));
    report_site_error(
        format_args!("${name}"),
        location,
        site.as_ref()
            .map(|(line_no, line_text, column)| (*line_no, line_text.as_str(), *column)),
    );
}

/// Report one out-of-scope `break $name` against `source` (the main filter,
/// or a module's own text), at its `occurrence`-th recorded site --
/// [`report_unbound_var`]'s sibling for labels (#2964).
///
/// `occurrence` is not a counter this function advances: `resolve::check`
/// already counted it while walking the tree (`UnresolvedLabel`'s own doc
/// comment), and a module caller has already narrowed `break_sites` to the
/// def it was counted in, so a single lookup is enough.
fn report_unresolved_label(
    name: &str,
    location: &str,
    source: &str,
    break_sites: &[jq::BreakSite],
    occurrence: usize,
) {
    let site = break_sites
        .iter()
        .filter(|b| b.name == name)
        .nth(occurrence)
        .map(|b| b.offset)
        .map(|offset| line_at_offset(source, offset));
    report_site_error(
        format_args!("$*label-{name}"),
        location,
        site.as_ref()
            .map(|(line_no, line_text, column)| (*line_no, line_text.as_str(), *column)),
    );
}

/// Which kind of compile error a module-site key names, so a call, a variable
/// and a break that happen to share a name and index stay distinct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SiteKind {
    Call,
    Var,
    Break,
}

/// One module's source, re-read on the compile-error path, with its site
/// tables parsed on first use (#2991, #2962, #2964) and its module-level def
/// spans (#3085).
struct ModuleSource {
    pub(super) source: String,
    pub(super) defs: Vec<jq::DefSite>,
    pub(super) calls: std::cell::OnceCell<Vec<jq::CallSite>>,
    vars: std::cell::OnceCell<Vec<jq::VarSite>>,
    breaks: std::cell::OnceCell<Vec<jq::BreakSite>>,
}

impl ModuleSource {
    pub(super) fn read(path: &str) -> Option<Self> {
        let source = read_library(Path::new(path)).ok()?;
        let defs = jq::collect_def_sites(&source, jq::ParserMode::Jq, true);
        Some(Self {
            source,
            defs,
            calls: std::cell::OnceCell::new(),
            vars: std::cell::OnceCell::new(),
            breaks: std::cell::OnceCell::new(),
        })
    }

    fn calls(&self) -> &[jq::CallSite] {
        self.calls
            .get_or_init(|| jq::collect_call_sites(&self.source, jq::ParserMode::Jq, true))
    }

    fn vars(&self) -> &[jq::VarSite] {
        self.vars
            .get_or_init(|| jq::collect_var_sites(&self.source, jq::ParserMode::Jq, true))
    }

    fn breaks(&self) -> &[jq::BreakSite] {
        self.breaks
            .get_or_init(|| jq::collect_break_sites(&self.source, jq::ParserMode::Jq, true))
    }

    /// The part of `sites` (sorted by offset) inside module-level def `def`,
    /// which is what a module diagnostic's occurrence index counts within
    /// (`jq::ModuleDef`). The whole table when the def cannot be found.
    fn within<'s, T>(
        &self,
        sites: &'s [T],
        offset: impl Fn(&T) -> usize,
        def: Option<&jq::ModuleDef>,
    ) -> &'s [T] {
        let span = def.and_then(|def| {
            self.defs
                .iter()
                .filter(|d| d.name == def.name && d.arity == def.arity)
                .nth(def.ordinal)
        });
        match span {
            Some(span) => {
                let lo = sites.partition_point(|t| offset(t) < span.offset);
                let hi = sites.partition_point(|t| offset(t) < span.end);
                &sites[lo..hi]
            }
            None => sites, // patchcov: coverage tolerate-line reason="unreachable in practice today: `def` is only `None` when `occurrences.module_def()` is `None`, which (given `origin` is `Some`) would require an open run whose innermost frame has no def set at a `check` point that isn't itself inside a module-level def body -- but every module run is a strict chain of `def` nodes (the loader's own defs, each wrapping its dependency stubs INSIDE its own body via `wrap_defs`/`dep_stubs_for`) terminated by the run's own end marker, so a diagnosable call/var/break site is always reached either inside a module-level def's body (module_def Some) or outside every run (origin None) -- and even when `def` is `Some`, `self.defs` is always `ModuleSource::read`'s own re-parse of the exact same file `run_id_for` interned this origin's id from, so `collect_def_sites` always finds the matching (name, arity, ordinal) span. Kept as a defensive fallback rather than a panic/unwrap in case that invariant is ever violated (#3085)"
        }
    }
}

/// `errors` in jq 1.7.1's report order (#3313): every module's errors by
/// [`ModuleLoader::error_report_rank`], then `~/.jq`'s, then the main
/// filter's. The sort is stable, so errors within one module keep the
/// resolver's order, which already matches jq's.
///
/// `~/.jq` (`AUTO_LOAD_RUN_ID`) is never in the rank map. A module id
/// missing from it is sorted with `~/.jq`; every run that carries a body is
/// a top-level directive or reached from one, so that is defensive only.
pub(super) fn jq_report_order<'e>(
    errors: &'e [jq::ResolveError],
    loader: &ModuleLoader,
) -> Vec<&'e jq::ResolveError> {
    let mut ordered: Vec<&jq::ResolveError> = errors.iter().collect();
    if errors.iter().any(|e| e.origin().is_some()) {
        let rank = loader.error_report_rank();
        ordered.sort_by_cached_key(|e| match e.origin() {
            None => (2, 0),
            Some(AUTO_LOAD_RUN_ID) => (1, 0),
            Some(id) => rank.get(&id).map_or((1, 0), |&r| (0, r)),
        });
    }
    ordered
}

pub(super) fn report_compile_errors(
    errors: &[jq::ResolveError],
    filter: &str,
    loader: &ModuleLoader,
) {
    // #3085: a file may be spliced in by several import/include directives,
    // and the resolver visits every copy, but jq diagnoses each physical
    // module site once. A module diagnostic's def and occurrence identify
    // its site the same way in every copy (`jq::ModuleDef`), so a repeat of
    // an already reported key is another copy's report of the same site.
    type ModuleSiteKey = (u32, SiteKind, String, usize, Option<jq::ModuleDef>, usize);
    let mut reported_module_sites: BTreeSet<ModuleSiteKey> = BTreeSet::new();
    let mut duplicates = 0;
    // Byte offset to resume searching from, per name, so a second call to the
    // same undefined name finds its own occurrence rather than repeating the
    // first one's. Used only by the text-search fallback below, which only
    // calls have (see `report_unbound_var`).
    let mut call_resume_from: HashMap<&str, usize> = HashMap::new();

    // #2991: a module-body error's `origin` names a *different* source than
    // `filter`, so it needs its own text and its own site tables -- built
    // lazily, once per module, and cached here rather than up front, since
    // most runs raise no module-body errors at all. `None` marks a module
    // whose file could not be re-read (deleted between load and this error
    // path, or similar); such an error keeps today's file-name-only report
    // rather than panicking or guessing a line.
    let mut module_sources: HashMap<u32, Option<ModuleSource>> = HashMap::new();
    // The module-body counterpart of `call_resume_from` above, for the same
    // text-search fallback -- see the `origin` branch's own doc comment for
    // why a module needs one too.
    let mut module_call_resume_from: HashMap<(u32, &str), usize> = HashMap::new();

    // #2085: real positions for the calls this filter's own text contains.
    // Only consulted on this error path, so the extra parse is never on
    // anyone's hot path -- see `jq::collect_call_sites`.
    let call_sites = jq::collect_call_sites(filter, jq::ParserMode::Jq, true);
    // #2734: the same, for `$name` variable references -- see
    // `jq::collect_var_sites`.
    let var_sites = jq::collect_var_sites(filter, jq::ParserMode::Jq, true);
    // #2964: the same, for `break $name` sites written directly in `filter`
    // -- see `jq::collect_break_sites`. A module-body break uses its
    // module's own table instead, built lazily from that module's source.
    let break_sites = jq::collect_break_sites(filter, jq::ParserMode::Jq, true);

    for error in jq_report_order(errors, loader) {
        match error {
            jq::ResolveError::Call(jq::UnresolvedCall {
                name,
                arity,
                origin,
                occurrence_index,
                module_def,
            }) => {
                // #2951: a call that failed inside a *module* body has no
                // occurrence in `filter` at all, so neither the call-site
                // table nor the text-search fallback below can honestly
                // place it -- and the fallback can actively mislead, by
                // finding a coincidental occurrence of the same name in the
                // main filter and citing that line. `origin` is the first
                // thing this pass has ever had that distinguishes the two,
                // so a module-body error names the right file instead of
                // guessing.
                //
                // #2991: real jq also names the line and echoes the source,
                // which needs the module's *own* text and its *own*
                // call-site table -- re-derived here (never at load time:
                // this is a cold error path, and most runs never take it) by
                // re-reading the file `run_origin` already resolved.
                // `report_unresolved_call` gives it the same lookup the main
                // filter's own diagnostic uses below, so `def f: ns::g;`
                // inside a module finds `ns::g`'s real occurrence the same
                // way: from the table directly since #3010 (its own
                // `namespace::name`-joined `CallSite`), falling back to a
                // text search only for what the table still cannot record.
                if let Some(id) = origin {
                    let key = (
                        *id,
                        SiteKind::Call,
                        name.clone(),
                        *arity,
                        module_def.clone(),
                        *occurrence_index,
                    );
                    if !reported_module_sites.insert(key) {
                        duplicates += 1;
                        continue;
                    }
                    let at = loader
                        .run_origin(*id)
                        .map_or_else(|| "<module>".to_string(), ToString::to_string);
                    let cached = module_sources
                        .entry(*id)
                        .or_insert_with(|| ModuleSource::read(&at));

                    match cached {
                        Some(module) => {
                            let sites =
                                module.within(module.calls(), |c| c.offset, module_def.as_ref());
                            let resume = module_call_resume_from
                                .entry((*id, name.as_str()))
                                .or_insert(0);
                            report_unresolved_call(
                                name,
                                *arity,
                                &at,
                                &module.source,
                                sites,
                                *occurrence_index,
                                resume,
                            );
                        }
                        None => {
                            let name = jq::ModuleRun::display_name(name);
                            eprintln!("jq: error: {name}/{arity} is not defined at {at}");
                        }
                    }
                    continue;
                }
                let resume = call_resume_from.entry(name.as_str()).or_insert(0);
                report_unresolved_call(
                    name,
                    *arity,
                    "<top-level>",
                    filter,
                    &call_sites,
                    *occurrence_index,
                    resume,
                );
            }
            jq::ResolveError::Var(jq::UnboundVar {
                name,
                origin,
                occurrence,
                module_def,
            }) => {
                // #2962: a module body's unbound variable is reported against
                // that module's own file, as jq does -- the same route the
                // `Call` arm's `origin` branch takes, with the module's own
                // variable sites.
                if let Some(id) = origin {
                    let key = (
                        *id,
                        SiteKind::Var,
                        name.clone(),
                        0,
                        module_def.clone(),
                        *occurrence,
                    );
                    if !reported_module_sites.insert(key) {
                        duplicates += 1;
                        continue;
                    }
                    let at = loader
                        .run_origin(*id)
                        .map_or_else(|| "<module>".to_string(), ToString::to_string);
                    let cached = module_sources
                        .entry(*id)
                        .or_insert_with(|| ModuleSource::read(&at));
                    match cached {
                        Some(module) => {
                            let sites =
                                module.within(module.vars(), |v| v.offset, module_def.as_ref());
                            report_unbound_var(name, &at, &module.source, sites, *occurrence);
                        }
                        None => {
                            eprintln!("jq: error: ${name} is not defined at {at}");
                        }
                    }
                    continue;
                }
                // #2734: the real reference position from `var_sites`, not a
                // text search -- a blind search for
                // `${name}` can land inside a string literal, or on an
                // earlier, genuinely *bound* occurrence of the same name,
                // neither of which is the failing reference. `occurrence`
                // (from `resolve::check`'s `Expr::Var` arm, #3085) already
                // counts every reference to this name in source order, bound
                // ones included, the same way `occurrence_index` does for
                // calls (#2635) -- so this indexes `var_sites` directly,
                // exactly like the module-body branch above already does,
                // rather than approximating it with a failures-only counter
                // that could pick a genuinely bound occurrence instead of
                // the actually-unbound one (#3107; confirmed live:
                // `(. as $x | $x),\n$x` cited line 1 -- the bound occurrence
                // -- instead of jq's own line 2).
                report_unbound_var(name, "<top-level>", filter, &var_sites, *occurrence);
            }
            jq::ResolveError::Break(jq::UnresolvedLabel {
                name,
                occurrence,
                origin,
                module_def,
            }) => {
                // #2964: a break inside a module body is reported against
                // that module's own file, the same route `Call`/`Var` take
                // above -- `occurrence` was counted within `module_def` (see
                // `UnresolvedLabel`'s own doc comment), so it indexes
                // straight into that def's part of the module's break-site
                // table with no separate resume counter needed.
                if let Some(id) = origin {
                    let key = (
                        *id,
                        SiteKind::Break,
                        name.clone(),
                        0,
                        module_def.clone(),
                        *occurrence,
                    );
                    if !reported_module_sites.insert(key) {
                        duplicates += 1;
                        continue;
                    }
                    let at = loader
                        .run_origin(*id)
                        .map_or_else(|| "<module>".to_string(), ToString::to_string);
                    let cached = module_sources
                        .entry(*id)
                        .or_insert_with(|| ModuleSource::read(&at));
                    match cached {
                        Some(module) => {
                            let sites =
                                module.within(module.breaks(), |b| b.offset, module_def.as_ref());
                            report_unresolved_label(name, &at, &module.source, sites, *occurrence);
                        }
                        // patchcov: coverage tolerate reason="unreachable in a single-process run by construction: `run_id_for` (the sole source of an `origin` id) always inserts a `run_origins` entry for the id it hands back -- from a real load's canonical path, or its own literal-path fallback on a resolve failure -- and a def body only ever gets stamped with an `origin` after its module loaded successfully, so `at` always names a file that existed and was readable moments earlier. Reaching this arm needs that same file to vanish (or become unreadable) in the narrow window between that load and this re-read, entirely outside this process's control (#2964)"
                        None => {
                            eprintln!("jq: error: $*label-{name} is not defined at {at}");
                        } // patchcov: coverage end
                    }
                    continue;
                }
                // #2964: the real `break` keyword position from
                // `break_sites`, not a text search. The resolver counts the
                // breaks inside unreferenced `def` bodies too (#3085), so
                // the index lines up with this table; see `jq::BreakSite`'s
                // own doc comment for what it still cannot place.
                report_unresolved_label(name, "<top-level>", filter, &break_sites, *occurrence);
            }
        }
    }

    let count = errors.len() - duplicates;
    let noun = if count == 1 { "error" } else { "errors" };
    eprintln!("jq: {count} compile {noun}");
}

/// Find the first occurrence of `name` in `filter`, at or after byte offset
/// `start_from`, that stands alone as an identifier — returning its 1-based
/// line, that line's text, its 0-based column, and the byte offset just past
/// the match (so a caller can resume from there to find the *next*
/// occurrence).
///
/// "Stands alone" means neither neighbour is an identifier character, so a
/// search for `f` does not match the `f` inside `first` — but `::` is allowed
/// on the left, since a namespaced call arrives here as `ns::f` while the
/// source spells the two halves either side of the separator.
fn locate_identifier_from(
    filter: &str,
    name: &str,
    start_from: usize,
) -> Option<(usize, String, usize, usize)> {
    fn is_ident_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }

    let bytes = filter.as_bytes();
    let mut search_from = start_from;
    let start = loop {
        let hit = search_from + filter[search_from..].find(name)?;
        let before_ok = hit == 0 || !is_ident_byte(bytes[hit - 1]);
        let after = hit + name.len();
        let after_ok = after >= bytes.len() || !is_ident_byte(bytes[after]);
        if before_ok && after_ok {
            break hit;
        }
        // Advance by one byte, not by `name.len()`: overlapping candidates
        // (`ff` searched for in `fff`) would otherwise be skipped. `find`
        // returns a char boundary and `name` is a non-empty identifier, so
        // `hit + 1` cannot land mid-character.
        search_from = hit + 1;
    };

    let line_start = filter[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_no = filter[..line_start].matches('\n').count() + 1;
    let line_end = filter[line_start..]
        .find('\n')
        .map_or(filter.len(), |i| line_start + i);

    Some((
        line_no,
        filter[line_start..line_end].to_string(),
        start - line_start,
        start + name.len(),
    ))
}

/// [`line_at_offset`] for a syntax error: one the parser found at the end of the text is placed
/// where jq places it, at the start of its lexer's last match (#7711, see [`eof_location`]), so a
/// program ending in a newline names the line of its last token or comment, as jq does, and not
/// the empty line after it.
pub(super) fn syntax_error_site(source: &str, offset: usize) -> (usize, String, usize) {
    let mut offset = if offset >= source.len() {
        eof_location::last_match_start(source)
    } else {
        offset
    };
    // jq's lexer matches a stray non-ASCII character a byte at a time; the line is the same.
    while !source.is_char_boundary(offset) {
        offset -= 1;
    }
    line_at_offset(source, offset)
}

/// The 1-based line number, that line's text, and the 0-based column, for a
/// byte `offset` into `filter` (#2085).
///
/// The positional counterpart of [`locate_identifier_from`]'s own line
/// arithmetic, for an offset that is already known to be a real call site
/// rather than one that had to be searched for.
fn line_at_offset(filter: &str, offset: usize) -> (usize, String, usize) {
    let line_start = filter[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line_no = filter[..line_start].matches('\n').count() + 1;
    let line_end = filter[line_start..]
        .find('\n')
        .map_or(filter.len(), |i| line_start + i);
    (
        line_no,
        filter[line_start..line_end].to_string(),
        offset - line_start,
    )
}

/// Extract the line containing an error for display.
fn get_error_line(input: &[u8], line: usize, column: usize) -> Option<(String, usize)> {
    let text = String::from_utf8_lossy(input);
    let mut current_line = 1;
    let mut line_start = 0;

    for (i, ch) in text.char_indices() {
        if current_line == line {
            line_start = i;
            break;
        }
        if ch == '\n' {
            current_line += 1;
        }
    }

    if current_line != line && line > 1 {
        return None;
    }

    let line_end = text[line_start..]
        .find('\n')
        .map_or(text.len(), |i| line_start + i);

    let line_content = &text[line_start..line_end];

    // Truncate long lines (on character boundaries, #5988)
    let (display_content, caret_offset) =
        crate::cli::error_snippet::truncate_line(line_content, column);

    Some((display_content, caret_offset))
}
