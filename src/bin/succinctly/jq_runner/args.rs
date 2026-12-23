//! `succinctly jq`'s argv: the option order, the named arguments, the filter and the input files it names.

use super::*;

/// One word taken by `--args` (a string) or `--jsonargs` (JSON text), kept
/// in the order the command line gave it (#3412).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PositionalWord {
    Str(String),
    Json(String),
}

/// The four flags that bind a named variable (#5154), each taking a name and a value or file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NamedFlag {
    Arg,
    ArgJson,
    SlurpFile,
    RawFile,
}

/// The named-variable flags of `argv` in the order given (#5154). Every option takes the words
/// [`super::jq_option_arity`] reads off clap's own definition, so a word that spells one of the four flags as the value of
/// another option (`-f --arg`, `--arg --arg v`) is a value, not a flag. A `--` ends the scan.
pub(crate) fn named_flag_order(argv: &[String]) -> Vec<NamedFlag> {
    use clap::CommandFactory;
    let mut cmd = JqCommand::command();
    // `get_num_args` is only filled in once the command is built.
    cmd.build();
    let mut order = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        let word = argv[i].as_str();
        if word == "--" {
            break;
        }
        let flag = match word {
            "--arg" => Some(NamedFlag::Arg),
            "--argjson" => Some(NamedFlag::ArgJson),
            "--slurpfile" => Some(NamedFlag::SlurpFile),
            "--rawfile" => Some(NamedFlag::RawFile),
            _ => None,
        };
        i += 1 + match flag {
            Some(flag) => {
                order.push(flag);
                2
            }
            // A value-taking option's words are skipped; a positional word has no arity (it is not option-shaped).
            None if word.starts_with('-') && word.len() > 1 => super::jq_option_arity(&cmd, word),
            None => 0,
        };
    }
    order
}

/// [`named_flag_order`] read off the matches clap has already made, for a command line with two or more
/// named flags (fewer have no order to keep): each value pair's position in the words clap parsed.
/// `named_flag_order` builds a second `JqCommand` definition to find each option's arity, which was most of
/// the cost of eleven `--arg`s on top of `jq -n 1` (#7260); clap's own parse already knows which word
/// was a flag. Empty below two, so `run_jq` asks no further.
pub(crate) fn named_flag_order_of(matches: &clap::ArgMatches) -> Vec<NamedFlag> {
    const IDS: [(&str, NamedFlag); 4] = [
        ("arg", NamedFlag::Arg),
        ("argjson", NamedFlag::ArgJson),
        ("slurpfile", NamedFlag::SlurpFile),
        ("rawfile", NamedFlag::RawFile),
    ];
    let mut at: Vec<(usize, NamedFlag)> = Vec::new();
    for (id, kind) in IDS {
        if let Some(indices) = matches.indices_of(id) {
            // Two values per flag; the first one's index orders the flag.
            at.extend(indices.step_by(2).map(|i| (i, kind)));
        }
    }
    if at.len() < 2 {
        return Vec::new();
    }
    at.sort_unstable_by_key(|(i, _)| *i);
    at.into_iter().map(|(_, kind)| kind).collect()
}

impl JqCommand {
    /// Whether the output is indented with tabs: `--tab`, or `--indent -1`, which jq 1.7.1 treats
    /// as the same thing (#6017). The one definition for both indent derivations.
    pub(super) fn uses_tab_indent(&self) -> bool {
        self.tab || self.indent == Some(-1)
    }

    /// Turn clap's greedy `--args`/`--jsonargs` captures into the filter and
    /// the ordered positional words jq's own `main.c` produces (#3412).
    ///
    /// Both flags take every following word, hyphen-led ones included, so
    /// `jq -n --args '$ARGS.positional' a b` arrives with the filter inside
    /// `args` and no `filter` at all, and a later `--jsonargs` arrives as one
    /// more `args` value. jq's rule is: the first non-option word is the
    /// program, and every later word takes the mode of the most recent
    /// `--args`/`--jsonargs`. This walks each captured list in order applying
    /// exactly that, and a `--` ends the mode switches.
    ///
    /// Under `-f` that first word is the program's *file* (#7439): it moves
    /// from `filter` to `program_file`, so `filter` is then always `None`.
    ///
    /// Only words clap already captured are resequenced. `succinctly jq` and
    /// `sjq` never give clap a positional word: `read_jq_argv` (`main.rs`)
    /// reads them as jq does and `set_positional_words` sets them (#7494),
    /// so there is nothing here to resequence. A `JqCommand` clap parsed by
    /// itself (the `Cli` tree, the unit tests below) still arrives with
    /// captures, and an option-shaped word among them is never taken as the
    /// program before a `--`. After one it is: `jq -n --args -- -c .` runs
    /// the program `-c`, as jq does.
    pub(super) fn resolve_positional_args(&mut self) {
        // (starts in `--jsonargs` mode, the words clap captured under it)
        let captured = [
            (false, std::mem::take(&mut self.args)),
            (true, std::mem::take(&mut self.jsonargs)),
        ];
        self.positional_mode = captured.iter().any(|(_, words)| !words.is_empty());
        for (starts_json, words) in captured {
            let mut json = starts_json;
            let mut options_ended = false;
            for word in words {
                if !options_ended {
                    match word.as_str() {
                        "--args" => {
                            json = false;
                            continue;
                        }
                        "--jsonargs" => {
                            json = true;
                            continue;
                        }
                        "--" => {
                            options_ended = true;
                            continue;
                        }
                        _ => {}
                    }
                }
                let option_shaped = !options_ended
                    && word.starts_with('-')
                    && !super::looks_like_negative_filter(&word);
                if self.filter.is_none() && !option_shaped {
                    self.filter = Some(word.into());
                } else if json {
                    self.positional_words.push(PositionalWord::Json(word));
                } else {
                    self.positional_words.push(PositionalWord::Str(word));
                }
            }
        }
        if self.from_file {
            // With no positional word at all `program_file` stays `None`, which `run_jq` answers
            // with jq's usage text (#7439, [`jq_short_usage`]).
            self.program_file = self.filter.take().map(PathBuf::from);
        }
    }
}

/// What jq 1.8.2 prints to standard error, before exiting 2, for `-f` with no program file
/// (`usage(2, 1)` in its `main.c`), with this build's version in jq's (#7439).
///
/// jq 1.7.1 fell back to the program `.` whenever standard input or output is not a terminal,
/// and then tried to open `.` as the program file (`jq: Could not open .: It's a directory`, exit
/// 2). jq fixed that in 1.8 (jqlang/jq commit 7a1fd72d, "Fix missing program from file": the `.`
/// default no longer applies under `-f`), so this follows 1.8.2; the exit status is 2 in both.
pub(super) fn jq_short_usage() -> String {
    format!(
        "jq - commandline JSON processor [version {}]\n\
         \nUsage:\tjq [options] <jq filter> [file...]\n\
         \tjq [options] --args <jq filter> [strings...]\n\
         \tjq [options] --jsonargs <jq filter> [JSON_TEXTS...]\n\n\
         jq is a tool for processing JSON inputs, applying the given filter to\n\
         its JSON text inputs and producing the filter's results as JSON on\n\
         standard output.\n\n\
         The simplest filter is ., which copies jq's input to its output\n\
         unmodified except for formatting. For more advanced filters see\n\
         the jq(1) manpage (\"man jq\") and/or https://jqlang.org/.\n\n\
         Example:\n\n\t$ echo '{{\"foo\": 0}}' | jq .\n\
         \t{{\n\t  \"foo\": 0\n\t}}\n\n\
         For listing the command options, use jq --help.\n",
        env!("CARGO_PKG_VERSION")
    )
}

/// Print a [`BuildContextError::Usage`] message the way `run_jq`'s call
/// site needs to (mirrors [`report_module_load_error`]'s own one-line-vs-
/// scattered-`eprintln!` reasoning): a bare `jq:` prefix, no `error:`
/// (unlike [`report_module_load_error`]'s own compile-error shape) --
/// jq's own usage-error wording never includes it.
pub(super) fn report_usage_error(message: &str) {
    eprintln!("jq: {message}");
}

/// [`report_usage_error`] of a message that may hold bytes that are not UTF-8: a file name as
/// jq's `fprintf` prints it (#7426).
pub(super) fn report_usage_error_bytes(message: &[u8]) {
    use std::io::Write;
    let mut line = Vec::with_capacity(message.len() + 5);
    line.extend_from_slice(b"jq: ");
    line.extend_from_slice(message);
    line.push(b'\n');
    // As `eprintln!` would, but a closed standard error is no reason to stop.
    let _ = std::io::stderr().write_all(&line);
}

/// jq's refusal of an `--argjson` text or a `--jsonargs` word that is not JSON, with its usage hint:
/// jq's wording does not name the variable, the value or its position (#3051, #3096).
fn invalid_json_text_passed_to(flag: &str) -> String {
    format!(
        "invalid JSON text passed to --{flag}\n\
         Use jq --help for help with command-line options,\n\
         or see the jq manpage, or online docs  at https://jqlang.github.io/jq"
    )
}

/// The values of the `--argjson` texts and `--jsonargs` words jq's option loop has checked where
/// it read them (#7712), kept for the run to bind (#7881).
///
/// Whether a word is JSON as `--argjson` reads it is only known by parsing it
/// ([`parse_json_value`]), and the run needs that same value to bind, so the check keeps it and
/// [`build_context`] takes it instead of parsing the text a second time. Both read the words in
/// argv order, so the next value wanted is the oldest one kept.
///
/// A value is kept under the place of its word in argv, not under a copy of its text, and is
/// handed over only for a text whose bytes are that word's: a request for any other text gets
/// nothing and the caller parses it, so what is kept can only save a parse, never change what a
/// text binds. A word that is not UTF-8 is checked through the text jq makes of it and keeps
/// nothing.
#[derive(Debug, Default)]
pub(crate) struct CheckedJson {
    /// argv, which the kept values index.
    pub(super) words: Vec<std::ffi::OsString>,
    pub(super) argjson: std::collections::VecDeque<(usize, OwnedValue)>,
    pub(super) jsonargs: std::collections::VecDeque<(usize, OwnedValue)>,
}

impl CheckedJson {
    /// Whether `word`, at `index` in argv, is one JSON text as `--argjson` reads it; its value is
    /// kept when it is.
    pub(crate) fn check_argjson(&mut self, word: &std::ffi::OsStr, index: usize) -> bool {
        Self::check(&mut self.argjson, word, index)
    }

    /// Whether `word`, at `index` in argv, is one JSON text as a `--jsonargs` word is read; its
    /// value is kept when it is.
    pub(crate) fn check_jsonargs_word(&mut self, word: &std::ffi::OsStr, index: usize) -> bool {
        Self::check(&mut self.jsonargs, word, index)
    }

    /// Whether any check kept a value: only then is argv worth keeping ([`Self::set_words`]).
    pub(crate) fn kept_any(&self) -> bool {
        !(self.argjson.is_empty() && self.jsonargs.is_empty())
    }

    /// Take `argv`, the words the checks were made on, so that a kept value can be matched to
    /// the text that asks for it.
    pub(crate) fn set_words(&mut self, argv: Vec<std::ffi::OsString>) {
        self.words = argv;
    }

    pub(super) fn check(
        kept: &mut std::collections::VecDeque<(usize, OwnedValue)>,
        word: &std::ffi::OsStr,
        index: usize,
    ) -> bool {
        match word.to_str() {
            Some(text) => match parse_json_value(text) {
                Ok(value) => {
                    kept.push_back((index, value));
                    true
                }
                Err(_) => false,
            },
            None => parse_json_value(&crate::cli::jq_word_text(word)).is_ok(),
        }
    }

    /// The value of `text`: the oldest one kept when it was parsed from a word of exactly these
    /// bytes, otherwise a parse of it.
    pub(super) fn value_of(
        kept: &mut std::collections::VecDeque<(usize, OwnedValue)>,
        words: &[std::ffi::OsString],
        text: &str,
    ) -> Result<OwnedValue> {
        let checked = kept.front().is_some_and(|(index, _)| {
            words
                .get(*index)
                .is_some_and(|word| *crate::cli::os_word_bytes(word) == *text.as_bytes())
        });
        if checked {
            if let Some((_, value)) = kept.pop_front() {
                return Ok(value);
            }
        }
        parse_json_value(text)
    }
}

/// [`invalid_json_text_passed_to`] on standard error, and jq's exit status for it (2), where jq's
/// option loop stops at the word (#7712).
pub(crate) fn exit_invalid_json_text(flag: &str) -> ! {
    report_usage_error_bytes(invalid_json_text_passed_to(flag).as_bytes());
    std::process::exit(exit_codes::USAGE_ERROR)
}

/// The error `run_jq` would report binding `args`' named and positional arguments, reported, and
/// the status to exit with (#7712); `None` when they all bind. `parse_jq` asks it of the options
/// before the word jq's option loop stops at, which jq reads first.
pub(crate) fn report_named_argument_error(args: &mut JqCommand) -> Option<i32> {
    match build_context(args) {
        Ok(context) => {
            // As `run_jq` keeps its context: a `--slurpfile` value is not worth freeing at exit (#5673).
            std::mem::forget(context);
            None
        }
        Err(BuildContextError::Usage(message)) => {
            report_usage_error_bytes(&message);
            Some(exit_codes::USAGE_ERROR)
        }
        Err(BuildContextError::Other(e)) => {
            // As `main` reports an error `run_jq` returns.
            eprintln!("Error: {e:?}");
            Some(1)
        }
    }
}

/// Build the evaluation context from command-line arguments.
///
/// An `--argjson` text or `--jsonargs` word the option walk already parsed binds the value kept
/// in `args.checked_json`, which this takes (#7881).
pub(super) fn build_context(args: &mut JqCommand) -> Result<EvalContext, BuildContextError> {
    let mut checked = std::mem::take(&mut args.checked_json);
    let args = &*args;
    let mut context = EvalContext::default();

    // The four flags apply in the order given, and a name keeps its first value (#5154). `named_order` comes from argv; when
    // it does not account for exactly the values clap captured (a flag spelled some way this scan does not see), the flags
    // apply grouped by kind, as they did before.
    let mut arg_pairs = args.arg.chunks_exact(2);
    let mut argjson_pairs = args.argjson.chunks_exact(2);
    let mut slurpfile_pairs = args.slurpfile.chunks_exact(2);
    let mut rawfile_pairs = args.rawfile.chunks_exact(2);
    let counted = |kind: NamedFlag| args.named_order.iter().filter(|k| **k == kind).count();
    let order: Vec<NamedFlag> = if counted(NamedFlag::Arg) == args.arg.len() / 2
        && counted(NamedFlag::ArgJson) == args.argjson.len() / 2
        && counted(NamedFlag::SlurpFile) == args.slurpfile.len() / 2
        && counted(NamedFlag::RawFile) == args.rawfile.len() / 2
    {
        args.named_order.clone()
    } else {
        let grouped = [
            (NamedFlag::Arg, args.arg.len() / 2),
            (NamedFlag::ArgJson, args.argjson.len() / 2),
            (NamedFlag::SlurpFile, args.slurpfile.len() / 2),
            (NamedFlag::RawFile, args.rawfile.len() / 2),
        ];
        grouped
            .into_iter()
            .flat_map(|(kind, n)| (0..n).map(move |_| kind))
            .collect()
    };
    for kind in order {
        match kind {
            // Process --arg name value pairs
            NamedFlag::Arg => {
                if let Some([name, value]) = arg_pairs.next() {
                    if !context.named.contains_key(name) {
                        context
                            .named
                            .insert(name.clone(), OwnedValue::String(value.clone().into()));
                    }
                }
            }
            // Process --argjson name value pairs. jq's own wording and usage-hint
            // trailer, confirmed live (#3051) -- unlike --slurpfile/--rawfile below,
            // there's no file read here to report a `strerror` detail for.
            NamedFlag::ArgJson => {
                // A repeated name is skipped before its value is read or parsed, as jq does: a malformed later duplicate is
                // not an error (`--arg a 1 --argjson a '{bad'`).
                if let Some([name, value]) = argjson_pairs
                    .next()
                    .filter(|pair| !context.named.contains_key(&pair[0]))
                {
                    // jq's own wording doesn't name the flag's variable (`x`) at all.
                    let json_value =
                        CheckedJson::value_of(&mut checked.argjson, &checked.words, value)
                            .map_err(|_| {
                                BuildContextError::Usage(
                                    invalid_json_text_passed_to("argjson").into(),
                                )
                            })?;
                    context.named.insert(name.clone(), json_value);
                }
            }
            // Process --slurpfile name file pairs. jq wraps both an unreadable file
            // and malformed JSON in it under the identical "Bad JSON in --slurpfile
            // ..." wording (#3051, confirmed live), and the detail after the colon is
            // jq's parser's message and position (#7769, `parse_json_file`). `{e:#}`,
            // not `{e}`: a refusal the model does not word keeps `parse_json_stream`'s
            // `.context("Invalid JSON in stream")` chain, which a bare `{e}` would cut
            // to its outermost line.
            NamedFlag::SlurpFile => {
                if let Some(([raw_name, file], name)) = slurpfile_pairs
                    .next()
                    .map(|pair| (pair, crate::cli::jq_word_text(&pair[0])))
                    .filter(|(_, name)| !context.named.contains_key(name))
                {
                    // jq's parser reads the bytes, and a string's that are not UTF-8 are U+FFFD by
                    // the rule the main input's are (#7436).
                    let bytes = read_arg_file("slurpfile", raw_name, file)?;
                    let values = parse_json_file(&bytes).map_err(|e| {
                        bad_arg_file("slurpfile", raw_name, file, &format!("{e:#}"))
                    })?;
                    context.named.insert(name, OwnedValue::array_from(values));
                }
            }
            // Process --rawfile name file pairs. Same "Bad JSON in --rawfile ..."
            // wrapper as --slurpfile above even though a raw file is never actually
            // parsed as JSON -- jq's own generic arg-file reader uses this wording
            // unconditionally (#3051, confirmed live).
            NamedFlag::RawFile => {
                if let Some(([raw_name, file], name)) = rawfile_pairs
                    .next()
                    .map(|pair| (pair, crate::cli::jq_word_text(&pair[0])))
                    .filter(|(_, name)| !context.named.contains_key(name))
                {
                    let contents = jq_raw_file_text(read_arg_file("rawfile", raw_name, file)?);
                    context
                        .named
                        .insert(name, OwnedValue::String(contents.into()));
                }
            }
        }
    }

    // Process --args/--jsonargs words in argv order (#3412): strings stay
    // strings, and a bad JSON value is jq's own usage error (exit 2), same
    // wording as --argjson above (#3096): both flags' failures route through
    // `parse_json_value`, so the two share the identical
    // `invalid JSON text passed to --<flag>` message and usage-hint trailer
    // -- confirmed live against jq 1.7.1.
    for word in &args.positional_words {
        match word {
            PositionalWord::Str(text) => context
                .positional
                .push(OwnedValue::String(text.clone().into())),
            PositionalWord::Json(text) => {
                // jq's own wording doesn't name the offending value or position.
                let json_value = CheckedJson::value_of(&mut checked.jsonargs, &checked.words, text)
                    .map_err(|_| {
                        BuildContextError::Usage(invalid_json_text_passed_to("jsonargs").into())
                    })?;
                context.positional.push(json_value);
            }
        }
    }

    Ok(context)
}

/// Whether `expr` may read `$ARGS` (#5713): a use of it anywhere in the tree, or a call that
/// still carries a `builtin_fallback`. `any_subexpr` does not descend into a fallback -- it
/// assumes the compile-time resolution has run, which it has not yet -- and a call whose name a
/// `def` shadows at another arity keeps its arguments there (`def limit(f): 1; limit(1; $ARGS)`),
/// so such a call is taken to name it. A binder alone (`. as $ARGS | 1`) does not: nothing reads it.
pub(super) fn names_args_variable(expr: &jq::Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| match e {
        jq::Expr::Var(name) => name == "ARGS",
        jq::Expr::FuncCall {
            builtin_fallback, ..
        } => builtin_fallback.is_some(),
        _ => false,
    })
}

/// Promote each top-level named string (`--arg`, `--rawfile`, a string `--argjson`) to shared
/// storage once (#5713), so a `$s` read, a `def` parameter and the `$ARGS` object take a
/// refcount instead of a copy of the whole string.
///
/// Called before `args_var_if_named` and `substitute_vars`, which clone from `context.named`.
/// Only a top-level string is promoted: a string inside a `--slurpfile` or `--argjson`
/// container, a data module's binding and `succinctly yq`'s named strings keep their copies.
pub(super) fn share_named_strings(context: &mut EvalContext) {
    for value in context.named.values_mut() {
        if let OwnedValue::String(s) = value {
            s.promote();
        }
    }
}

/// The `$ARGS` object, built only when [`names_args_variable`] says the program may read it.
pub(super) fn args_var_if_named(expr: &jq::Expr, context: &EvalContext) -> Option<OwnedValue> {
    names_args_variable(expr).then(|| build_args_var(context))
}

/// Build the $ARGS special variable containing named and positional args.
fn build_args_var(context: &EvalContext) -> OwnedValue {
    let mut args_obj = IndexMap::new();

    // `positional` first, as jq builds it (#5152): `$ARGS`, `$ARGS | keys_unsorted` and `$ARGS | tojson` show the order.
    args_obj.insert(
        "positional".to_string(),
        OwnedValue::Array(context.positional.clone().into()),
    );

    // Build named object from context.named
    let named_obj: IndexMap<String, OwnedValue> = context.named.clone();
    args_obj.insert("named".to_string(), OwnedValue::Object(named_obj.into()));

    OwnedValue::Object(args_obj.into())
}

/// jq 1.7.1's `skip_shebang` (`src/main.c`, #7481), which it applies to the text of a `-f` program
/// file and to nothing else: the first three lines are dropped when the file is a shell/jq
/// polyglot,
///
/// ```text
/// #!/bin/sh
/// # \
/// exec jq -n -f "$0" "$@"
/// ```
///
/// that is, when line 1 starts with `#!`, line 2 starts with `#` and ends in exactly one `\`
/// (a second backslash before it, or a CR after it, is no match), line 2 is followed by a line
/// that does not start with `#` and is not the end of the text, and that line ends in a newline.
/// Every other file is the program as it stands; in particular a comment that ends in a backslash
/// still ends at its newline, anywhere else (jq 1.8.2 gets the same answer for the polyglot
/// through a language change, Tcl-style comment continuation everywhere, jqlang/jq#2989, which
/// this does not adopt). Returns the program text to run.
fn skip_shebang(text: &str) -> &str {
    let bytes = text.as_bytes();
    let line_end = |from: usize| {
        bytes[from..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|i| from + i)
    };
    if !bytes.starts_with(b"#!") {
        return text;
    }
    let Some(first_end) = line_end(0) else {
        return text;
    };
    if bytes.get(first_end + 1) != Some(&b'#') {
        return text;
    }
    let Some(second_end) = line_end(first_end + 1) else {
        return text;
    };
    // The second line is at least `#`, so `second_end - 1` is inside it; the byte before that
    // is the newline ending line 1 at the least.
    if matches!(bytes.get(second_end + 1), None | Some(b'#'))
        || bytes[second_end - 1] != b'\\'
        || bytes[second_end - 2] == b'\\'
    {
        return text;
    }
    match line_end(second_end + 1) {
        Some(third_end) => &text[third_end + 1..],
        None => text,
    }
}

/// Get the filter expression from arguments.
///
/// An unreadable `-f`/`--from-file` filter file is jq's *own* usage error
/// (exit 2, `jq: Could not open <path>: <detail>`), not a generic `anyhow`
/// exit-1 failure (#3098) -- and its wording deliberately lacks both the
/// `error:` prefix and the `file` noun the main input file's own
/// `jq: error: Could not open file ...` uses (confirmed live against jq
/// 1.7.1), so it flows through [`BuildContextError::Usage`] like
/// [`build_context`]'s flag errors rather than sharing the main-input
/// wording.
pub(super) fn get_filter(args: &JqCommand) -> Result<String, BuildContextError> {
    if let Some(ref path) = args.program_file {
        // Filter comes from file.
        let open_error = |e: std::io::Error| {
            // #7576: a program file there is no room for is jq's `cannot allocate memory`.
            abort_if_out_of_memory(&e);
            // jq builds this one as a `jv` string, so the file reads as its U+FFFD text (#7426).
            BuildContextError::Usage(
                format!(
                    "Could not open {}: {}",
                    crate::cli::jq_word_text(path.as_os_str()),
                    load_file_detail(&e)
                )
                .into(),
            )
        };
        let bytes = std::fs::read(path).map_err(open_error)?;
        // jq 1.8.2 refuses a program file holding a NUL byte (CVE-2026-41256, #7434); 1.7.1
        // read it as a C string and ended the program at the NUL. The check runs before the
        // UTF-8 one, as jq's runs on the loaded text.
        if bytes.contains(&0) {
            return Err(BuildContextError::Usage(
                "program file contains NUL bytes".into(),
            ));
        }
        // A byte that is not UTF-8 reads as jq reads it, U+FFFD (#7436): harmless in a string or a
        // comment, and a compile error anywhere else.
        let mut text = jq_raw_file_text(bytes);
        // The shebang line goes in place, so the program is not copied (#7814).
        let skipped = text.len() - skip_shebang(&text).len();
        text.drain(..skipped);
        Ok(text)
    } else if let Some(ref filter) = args.filter {
        Ok(crate::cli::jq_word_text(filter))
    } else {
        Ok(".".to_string()) // Default: identity filter
    }
}

/// Get input files from arguments.
pub(super) fn get_input_files(args: &JqCommand) -> Vec<std::path::PathBuf> {
    // `--args`/`--jsonargs` take every word after them, so `files` holds only
    // the words *before* the flag, which jq still reads as input files
    // (`jq . data.json --args a`, #3447). The words after it are in
    // `positional_words`, never here. Under `-f` the first positional word
    // is the program file, already moved out of `filter` (#7439), so the
    // input files are `files` alone either way.
    args.files.iter().map(std::path::PathBuf::from).collect()
}

/// What the program reads from standard input, one item at a time, for where a run that stops early
/// leaves a regular file there (#7455): `None` when it reads standard input in a way whose offset
/// stays where the read left it (`--slurp`, `--seq`, DSV, `--stream-errors`, `--validate`). Named
/// input files are left to [`super::stdin_offset::set_run`], which follows a `-` among them (#7568).
pub(super) fn stdin_items(args: &JqCommand) -> Option<super::stdin_offset::Items> {
    use super::stdin_offset::Items;
    if args.slurp
        || args.input_dsv.is_some()
        || args.validate
        || (!args.raw_input && (args.seq || args.stream_errors))
    {
        return None;
    }
    Some(if args.raw_input {
        Items::Lines
    } else if args.stream {
        Items::Events
    } else {
        Items::Values
    })
}

/// Whether a run with no program is jq's usage error: jq's `main.c` defaults the program to `.`
/// `if (!isatty(STDOUT_FILENO) || !isatty(STDIN_FILENO))` and prints its usage (exit 2) otherwise, so
/// only a run with a terminal on both sides refuses (#7462). jq 1.7.1 and 1.8.2 agree, whatever the
/// options (`-n`, `-c`, `-e`, `--arg x 1` are all options, not a program).
pub(super) fn no_program_is_a_usage_error(
    has_program: bool,
    stdin_is_terminal: bool,
    stdout_is_terminal: bool,
) -> bool {
    !has_program && stdin_is_terminal && stdout_is_terminal
}
