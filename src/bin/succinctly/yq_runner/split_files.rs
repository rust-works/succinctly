//! Naming and writing the files of a `--split-exp` run.

use super::*;

/// What a `--split-exp` run knows about the files it names (#7028): the paths written so far, to warn
/// when one is written twice, and the output format the run was asked for, which decides the extension
/// yq appends to a name that has none. `OutputConfig` cannot say the latter, since an encoder format
/// (`-o=props` and the rest) runs as a YAML-output run over the encoded text.
///
/// It also holds the output encoder of the run, if there is one (#7036): without `--split-exp` the
/// program is wrapped in it, so every result is the encoded text, but a name expression has to read the
/// result itself (`-o=props -s '.a'` names the file after `.a`, not after `a = 1`). A split run leaves
/// the program unwrapped and encodes each result here, after its name is known.
pub(super) struct SplitFiles {
    pub(super) written: std::collections::HashSet<String>,
    pub(super) name_format: OutputFormat,
    pub(super) encoder: Option<YqOutputEncoder>,
    /// Set when the encoder refused a result, or the name expression raised an error, and yq's
    /// stop-at-the-first-error rule ends the run (#2810, #7036, #7065): the loops stop writing.
    pub(super) run_ended: bool,
    /// Whether an earlier result of the run has been written (#7053). yq writes every file through
    /// one printer, which keeps its "document already printed" state across them: the first result
    /// of a document after the run's first is written with the `---` separator, as it is on stdout.
    pub(super) doc_streamed: bool,
    /// The same state where the results' documents and files are known (#9399).
    pub(super) printed: PrintedOrigins,
}

impl SplitFiles {
    pub(super) fn new(name_format: OutputFormat, encoder: Option<YqOutputEncoder>) -> Self {
        Self {
            written: std::collections::HashSet::new(),
            name_format,
            encoder,
            run_ended: false,
            doc_streamed: false,
            printed: PrintedOrigins::default(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum SplitCursor<'a> {
    Yaml(YamlCursor<'a, Vec<u64>>),
    Json(JsonCursor<'a>),
}

#[derive(Default)]
pub(super) struct SplitNode<'a>(
    pub(super) Option<SplitCursor<'a>>,
    pub(super) Option<YamlCursor<'a, Vec<u64>>>,
);

pub(super) fn split_reads_context(e: &Expr) -> bool {
    reads_node_context(e) || jq::walk::contains_builtin(e, |b| matches!(b, Builtin::Type))
}

#[cold]
#[inline(never)]
fn eval_cursor<C: DocumentCursor + Copy>(c: C, e: &Expr, sink: &mut ErrorSink) -> Vec<OwnedValue> {
    let qr: QueryResult<'_, Vec<u64>> = match eval_with_cursor_using::<YqSemantics, _>(e, c)
        .collect_owned_with_escape::<YqSemantics>()
    {
        Ok((vals, None)) => QueryResult::ManyOwned(vals),
        Ok((vals, Some(ctrl))) => QueryResult::Partial(vals, ctrl),
        Err(err) => QueryResult::Error(err), // patchcov: coverage tolerate-line reason="unreachable: cursor was already validated when parsed"
    };
    query_result_to_owned_values(qr, sink)
}

#[cold]
#[inline(never)]
fn split_name_values(
    val: &OwnedValue,
    tree: &CommentTree,
    expr: &Expr,
    node: &SplitNode<'_>,
    sort: bool,
    sink: &mut ErrorSink,
) -> Result<Vec<OwnedValue>> {
    // #9511: the encoder may have replaced the result's aliases, and the name may write.
    let _alias_operands = jq::enter_alias_refusal_scope(None);
    if let Some(c) = node.0 {
        return Ok(match c {
            SplitCursor::Yaml(c) => eval_cursor(c, expr, sink),
            SplitCursor::Json(c) => eval_cursor(c, expr, sink),
        });
    }
    let mut buf = Vec::new();
    let lc = jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::Line | Builtin::Column));
    if !lc
        && !matches!(tree, CommentTree::Silent(_))
        && !matches!(tree, CommentTree::Leaf(m) if m.is_empty())
        && split_reads_context(expr)
    {
        let _w = WrapScalarsGuard::enable();
        let cfg = OutputConfig::read_back_probe(sort);
        let _ = write_result(&mut buf, val, tree, &cfg, None);
    }
    if let Some(Ok(idx)) = (!buf.is_empty()).then(|| YamlIndex::build_yq(&buf)) {
        if let Some(root) = idx.root(&buf).first_child() {
            return Ok(eval_cursor(root, expr, sink));
        }
    }
    evaluate_input(val, expr, sink)
}

#[cold]
#[inline(never)]
fn split_encode(
    enc: &YqOutputEncoder,
    val: &OwnedValue,
    tree: &CommentTree,
    node: &SplitNode<'_>,
    sort: bool,
    sink: &mut ErrorSink,
) -> Option<OwnedValue> {
    if let Some(SplitCursor::Yaml(c)) = node.0.filter(|_| !sort) {
        let fmt = Expr::Format(FormatType::YqOutput(enc.clone()));
        match eval_with_cursor_using::<YqSemantics, _>(&fmt, c) {
            GenericResult::Owned(text @ OwnedValue::String(_)) => return Some(text),
            GenericResult::Error(e) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                return None;
            }
            _ => {} // patchcov: coverage tolerate-line reason="unreachable: Expr::Format only returns Owned(String) or Error"
        }
    }
    match jq::format_yq_encoder_from_tree(enc, val, tree, node.1.as_ref(), None) {
        Ok(text) => Some(OwnedValue::String(text.into())),
        Err(e) => {
            sink.report(DiagStyle::Yq, &e, &no_location());
            None
        }
    }
}

pub(super) type SplitNodes = (usize, bool, Vec<Option<usize>>);

thread_local! {
    pub(super) static SPLIT_NODES: core::cell::RefCell<Option<SplitNodes>> =
        const { core::cell::RefCell::new(None) };
}

pub(super) struct SplitNodesGuard;

impl Drop for SplitNodesGuard {
    fn drop(&mut self) {
        SPLIT_NODES.with(|s| *s.borrow_mut() = None);
    }
}

thread_local! {
    pub(super) static JSON_OUTPUT_MODE: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

pub(super) struct JsonOutputModeGuard(pub(super) bool);

impl JsonOutputModeGuard {
    pub(super) fn enter(active: bool) -> Self {
        Self(JSON_OUTPUT_MODE.with(|s| s.replace(active)))
    }
}

impl Drop for JsonOutputModeGuard {
    fn drop(&mut self) {
        JSON_OUTPUT_MODE.with(|s| s.set(self.0));
    }
}

/// Where a result stands in a `--split-exp` run (#7053, #9427).
pub(super) struct SplitPosition<'a> {
    /// Its zero-based output index, which `$index` is bound to.
    pub(super) output_index: i64,
    /// Its document and file, and whether it was built with none (#9399, #9474): yq's printer
    /// separates the results by them, and `di`, `fi` and `filename` in the name expression read
    /// them.
    pub(super) origin: Option<jq::ResultOrigin>,
    /// Whether a separator comes before it where `origin` does not say: it is the first result its
    /// document produced.
    pub(super) first_in_doc: bool,
    /// The document number `split_doc` gave it, and its file where that is known (#10205). Only the
    /// name expression reads it: `origin` says nothing of a result under `split_doc`.
    pub(super) split_document: Option<(usize, Option<usize>)>,
    pub(super) node: SplitNode<'a>,
    /// What the name expression answers, where the result itself cannot say (#10259).
    pub(super) name: Option<OwnedValue>,
}

/// Whether `split_doc` is the last thing `expr` does (#10205), so that result number `n` of one
/// evaluation is the node yq gave document `n`. Not under an `as`, whose body yq runs once per value
/// bound, nor in a branch of a comma, which counts its own results.
pub(super) fn ends_in_split_doc(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Pipe(stages) => stages.last().is_some_and(ends_in_split_doc),
        last => matches!(last, Expr::Builtin(Builtin::SplitDoc)),
    }
}

/// Evaluate `split_expr` against `result` with `$index` bound to
/// `output_index`, name the file after the first value it produces as yq does
/// (see below), and write `result` (serialized through `output_config`, color
/// forced off, matching `--inplace`) to that path.
///
/// The name is the first value's scalar text (#7029): a string as it is, a number,
/// boolean or `null` as it prints, and nothing for a mapping, a sequence or no value, as
/// yq v4.53.3 does; later values are ignored. An error the expression raises is
/// reported through `sink` — the same "continue, exit 1 at the end" convention used
/// for other uncaught evaluation errors in this file — rather than aborting
/// the run outright.
///
/// The printer's document separator comes before `result` when `at` says its document is another than
/// the one before it (#7053): never before the run's first result, never under `--no-doc`, and only
/// for the encodings that write one. Two results of one document are written back to back as they
/// are on stdout (#2486), and a document that opens with a `---` of its own has no second one.
pub(super) fn write_split_result(
    result: &OwnedValue,
    comments: &CommentTree,
    split_expr: &Expr,
    at: SplitPosition<'_>,
    output_config: &OutputConfig,
    files: &mut SplitFiles,
    sink: &mut ErrorSink,
) -> Result<()> {
    let SplitPosition {
        output_index,
        origin,
        first_in_doc,
        split_document,
        node,
        name,
    } = at;
    let json_node = matches!(node.0, Some(SplitCursor::Json(_)));
    // #10205: `di` is the number `split_doc` gave the result.
    let named = split_document.map_or(origin, |(document, file)| {
        Some(jq::ResultOrigin {
            document,
            file: file.unwrap_or(0),
            detached: false,
        })
    });
    // A file that is not known has no name, rather than the first file's.
    let _no_names = split_document
        .filter(|(_, file)| file.is_none() && !json_node)
        .map(|_| jq::enter_file_names_scope(Vec::new()));
    let _origin_scope = if EMPTY_DOCUMENT_RUN.with(Cell::get) {
        None
    } else if json_node {
        Some(jq::enter_json_result_origin_scope(named))
    } else {
        named.map(jq::enter_result_origin_scope)
    };
    let index_val = OwnedValue::Int(output_index);
    let per_result_expr = jq::substitute_vars_yq(split_expr, [("index", &index_val)]);

    // Snapshotted before evaluating the split-filename expression, so the
    // check below can tell "this call's own expression halted" from "the
    // *main* expression already halted and `result` is an output-bearing
    // `Partial` prefix that still owes its file" (#791): `sink.halted()` is
    // sticky for the whole run (`request_halt`'s "first halt wins"), so
    // without this snapshot every `write_split_result` call after a
    // mid-stream halt would misread the already-set flag as its own and
    // skip writing a result that must still be split out.
    let halted_before = sink.halted().is_some();

    let reports_before = sink.report_count();
    let program_errors_before = sink.program_error_count();
    let sort = output_config.sort_keys;
    let filename_results = match name {
        Some(name) => vec![name],
        None => split_name_values(result, comments, &per_result_expr, &node, sort, sink)?,
    };

    // #7065: an error the name expression raises ends the run as one the program raises does
    // (#2810): yq has written the files before it and writes none after it.
    if sink.ends_run_since(program_errors_before) {
        files.run_ended = true;
        return Ok(());
    }

    // halt/halt_error (#791) inside *this* split expression: not a
    // diagnostic (no `report_count` bump), so an empty result must be
    // checked before the `[]` arms below, or it would be misreported as
    // "produced no output". But a halt that already produced a value (e.g.
    // `"out\($index).yml", halt`) must still fall through to the match below
    // so that value gets written -- only bail early when the halt left
    // nothing behind, or a legitimately-produced filename is silently lost.
    if !halted_before && sink.halted().is_some() && filename_results.is_empty() {
        return Ok(());
    }

    // #7029: yq names the file after the *first* value the expression produced, as that node's scalar
    // text: a number, a boolean or `null` is spelled as it prints (`1.yml`, `null.yml`), and a mapping,
    // a sequence or no value at all is an empty name (`.yml`). Later values are ignored. What yq does
    // not do is refuse any of them, so none is an error here either; an error the expression itself
    // raised was reported by `evaluate_input` (`report_count()` is what tells this call's apart from
    // an earlier result's, #715 follow-up).
    if filename_results.is_empty() && sink.report_count() > reports_before {
        return Ok(());
    }
    let filename = filename_results
        .first()
        .map(jq::yq_node_scalar_text)
        .unwrap_or_default();

    // #7028: yq names the file `<expression result>.<extension>` unless the result already ends in one.
    let filename = split_exp_file_name(&filename, files.name_format);
    if !files.written.insert(filename.clone()) {
        eprintln!("Warning: --split-exp path '{filename}' written more than once; overwriting");
    }

    // #7029: yq's help says "The necessary directories will be created".
    create_split_exp_directories(&filename)?;
    let write_failure = || format!("failed to write --split-exp output file: {filename}");

    // #7036: the result is encoded here, once its name is known. yq opens the file before it encodes,
    // so a result the encoder refuses (`-o=csv` over a mapping) leaves an empty file behind (written
    // below, only for that case) and the error is reported as usual.
    let encoded;
    let (content, content_comments) = match &files.encoder {
        None => (result, comments),
        Some(encoder) => {
            let errors_before_encode = sink.program_error_count();
            let Some(text) = split_encode(encoder, result, comments, &node, sort, sink) else {
                std::fs::write(&filename, b"").with_context(write_failure)?;
                files.run_ended = sink.ends_run_since(errors_before_encode);
                return Ok(());
            };
            encoded = text;
            (&encoded, &CommentTree::empty())
        }
    };

    let mut buf = Vec::new();
    let mut no_color_config = output_config.clone();
    no_color_config.use_color = false;
    // The separator opens a file that is not the run's first. JSON has no separator; every
    // encoder but kyaml is `--no-doc` (see `run_yq`).
    let separates = match origin {
        Some(origin) => files.printed.separates(origin),
        None => first_in_doc,
    };
    if separates && no_color_config.output_format == OutputFormat::Yaml {
        emit_yaml_doc_separator(
            &mut buf,
            &mut files.doc_streamed,
            true,
            no_color_config.no_doc || prints_own_marker(content, content_comments),
        )?;
    }
    files.doc_streamed = true;
    if let Some(origin) = origin {
        files.printed.printed(origin);
    }
    output_value(&mut buf, content, content_comments, &no_color_config, None)?;
    std::fs::write(&filename, &buf).with_context(write_failure)
}

/// The directory yq creates for a `--split-exp` file (#7029): Go's `filepath.Dir`, which is
/// the path with its last element removed and the rest *lexically cleaned* (`.` and empty elements
/// dropped, `x/..` folded away), `.` when nothing is left. So `d/../x.yml` has the directory `.`, nothing
/// is created, and the write fails on the missing `d` as yq's does.
pub(super) fn split_exp_directory(path: &str) -> std::path::PathBuf {
    use std::path::{Component, Path, PathBuf};
    let mut cleaned: Vec<Component<'_>> = Vec::new();
    let parent = Path::new(path).parent().unwrap_or_else(|| Path::new(""));
    for component in parent.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match cleaned.last() {
                Some(Component::Normal(_)) => {
                    cleaned.pop();
                }
                // `/..` is `/`, and a leading `..` stays.
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => cleaned.push(component),
            },
            other => cleaned.push(other),
        }
    }
    let dir: PathBuf = cleaned.iter().collect();
    if dir.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        dir
    }
}

/// `os.MkdirAll(filepath.Dir(path), 0750)`: every missing directory of the file's path, with mode `0750`
/// (less the umask) on Unix. A component that exists and is not a directory is an error (#7029).
fn create_split_exp_directories(path: &str) -> Result<()> {
    let dir = split_exp_directory(path);
    // The directory of a bare name is the working one: nothing to make, and a run that splits into it
    // would otherwise ask the OS once per result.
    if dir == std::path::Path::new(".") {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o750);
    builder
        .create(&dir)
        .with_context(|| format!("failed to create --split-exp directory: {}", dir.display()))
}

/// The extension yq (v4.53.3) appends to a `--split-exp` file name for `format` (#7028): `json` and
/// `properties` for those two encoders, `yml` for every other, `xml`, `toml`, `csv` and `lua` among
/// them (captured per `-o`, not inferred).
fn split_exp_extension(format: OutputFormat) -> &'static str {
    match format {
        OutputFormat::Json => "json",
        OutputFormat::Props => "properties",
        // Listed, not a wildcard, so a new format has to choose its extension here.
        OutputFormat::Yaml
        | OutputFormat::Auto
        | OutputFormat::Shell
        | OutputFormat::Csv
        | OutputFormat::Tsv
        | OutputFormat::Lua
        | OutputFormat::Xml
        | OutputFormat::Kyaml
        | OutputFormat::Toml
        | OutputFormat::Ini
        | OutputFormat::Hcl
        | OutputFormat::Base64
        | OutputFormat::Uri => "yml",
    }
}

/// Whether `name` already ends in an extension in the sense yq tests: a `.` followed by one or more
/// ASCII letters or digits at the very end, `\.[a-zA-Z0-9]+$` (#7028). Not `Path::extension`: a name
/// that ends in `.`, in `.a-b` or in a non-ASCII letter has none, and `x.1`, `x.tar.gz` and `x.YML` do.
pub(super) fn split_exp_name_has_extension(name: &str) -> bool {
    let tail = name
        .bytes()
        .rev()
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    // A name that is all letters and digits (`x1`) has no byte before its tail.
    tail > 0
        && name
            .len()
            .checked_sub(tail + 1)
            .is_some_and(|dot| name.as_bytes()[dot] == b'.')
}

/// The path `--split-exp` writes for the expression's `name`: `name` itself when it already ends in an
/// extension, else `name.<extension of the output format>` (#7028).
pub(super) fn split_exp_file_name(name: &str, format: OutputFormat) -> String {
    if split_exp_name_has_extension(name) {
        name.to_owned()
    } else {
        format!("{name}.{}", split_exp_extension(format))
    }
}
