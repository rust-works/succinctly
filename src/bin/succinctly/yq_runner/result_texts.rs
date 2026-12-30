//! Writing the results of a document as they are produced, instead of holding every one until the
//! run prints them (#6813).

use super::*;

/// The rendered text of each document whose results were written as they were built, for one
/// input file.
///
/// yq prints nothing of a document its program fails on (#2392), so the text of a document is
/// kept until its evaluation is over and dropped if that failed. It is a fraction of the size of
/// the values it was written from.
pub(super) struct DocumentText {
    pub(super) place: usize,
    pub(super) bytes: Vec<u8>,
    pub(super) truthy: bool,
    pub(super) own_marker: bool,
}

pub(super) struct ResultTexts<'a> {
    config: &'a OutputConfig,
    no_comments: CommentTree,
    later: bool,
    strip_style: bool,
    /// Each text with its document's place among the file's documents with results, whether any
    /// of its results is a match for `-e`, and whether its first result prints its own `---`.
    texts: Vec<DocumentText>,
}

/// What [`ResultTexts::write_document`] did with a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Written {
    /// It has results, and their text is kept.
    Results,
    /// It was evaluated and has no result, so nothing is left to do for it.
    Nothing,
    /// It is for [`evaluate_yaml_cursor`], as if it had not been looked at.
    Left,
}

struct NoWrappedEmptyLineGuard(bool);

impl NoWrappedEmptyLineGuard {
    fn enter(later: bool) -> Self {
        Self(NO_WRAPPED_EMPTY_LINE.with(|cell| cell.replace(later)))
    }
}

impl Drop for NoWrappedEmptyLineGuard {
    fn drop(&mut self) {
        NO_WRAPPED_EMPTY_LINE.with(|cell| cell.set(self.0));
    }
}

#[derive(Clone, Copy)]
struct DocFlags {
    is_yaml: bool,
    yaml_comments: bool,
    has_line_comments: bool,
}

#[derive(Default)]
struct DocOut {
    bytes: Vec<u8>,
    truthy: bool,
    own_marker: bool,
    any_result: bool,
}

impl<'a> ResultTexts<'a> {
    pub(super) fn new(config: &'a OutputConfig, later: bool, strip_style: bool) -> Self {
        Self {
            config,
            no_comments: CommentTree::empty(),
            later,
            strip_style,
            texts: Vec::new(),
        }
    }

    /// Writes the results of `expr` over the document at `cursor`, the `place`-th with results.
    ///
    /// [`Written::Left`] is a document with an alias or a merge key, whose expansion the printer
    /// reads from the presentation tree, or one where anything failed, whose error is then reported
    /// in its place. `expr` is one [`streams_json_results`] accepts, so running it twice has no
    /// effect. A document with no result is not run twice: a `select` that keeps nothing reads as
    /// much as one that keeps everything.
    pub(super) fn write_document<W: AsRef<[u64]> + Clone>(
        &mut self,
        cursor: YamlCursor<'_, W>,
        expr: &Expr,
        place: usize,
    ) -> Written {
        if cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor) {
            return Written::Left;
        }
        let is_yaml = self.config.output_format == OutputFormat::Yaml;
        let yaml_comments = is_yaml && !cursor.canonicalize_numbers();
        let bad_int_json = self.config.output_format == OutputFormat::Json
            && DocumentCursor::document_may_hold_bad_int(&cursor);
        let flags = DocFlags {
            is_yaml,
            yaml_comments,
            has_line_comments: yaml_comments && cursor.index().has_line_comments(),
        };
        let _tostring_style = jq::tostring_style::enter();
        let _no_wrapped_empty_line = NoWrappedEmptyLineGuard::enter(self.later);
        let _presentation_gate = (yaml_comments || bad_int_json)
            .then(|| jq::presentation_src::enter(DocumentCursor::document_token(&cursor)));
        let mut out = DocOut::default();
        let mut written = true;
        let control = eval_each_with_cursor_using::<YqSemantics, _>(expr, cursor, &mut |result| {
            written = self.write_result(result, &cursor, flags, &mut out);
            out.any_result = true;
            written
        });
        if control.is_some() || !written {
            return Written::Left;
        }
        if !out.any_result {
            return Written::Nothing;
        }
        self.texts.push(DocumentText {
            place,
            bytes: out.bytes,
            truthy: out.truthy,
            own_marker: out.own_marker,
        });
        Written::Results
    }

    fn write_result<W: AsRef<[u64]> + Clone>(
        &self,
        result: GenericResult<YamlValue<'_, W>>,
        cursor: &YamlCursor<'_, W>,
        flags: DocFlags,
        out: &mut DocOut,
    ) -> bool {
        match result {
            GenericResult::Owned(value) => {
                if self.config.output_format == OutputFormat::Json
                    && succinctly::jq::yq_owned_json_int_error_msg(&value, cursor, 1).is_some()
                {
                    return false;
                }
                self.write_owned(&value, cursor, flags, out)
            }
            GenericResult::OneCursor(node) => {
                if !flags.is_yaml
                    && succinctly::jq::yq_cursor_json_int_error(&node.value(), Some(&node))
                        .is_some()
                {
                    return false;
                }
                if flags.yaml_comments {
                    match to_owned_with_comments::<_, YqSemantics>(&node.value(), Some(&node)) {
                        Ok((value, comments)) => {
                            let mut tree =
                                without_scalar_root_head_after_bom(&node, &value, comments);
                            self.write_yaml_value(&value, &mut tree, flags, out)
                        }
                        Err(_) => false, // patchcov: coverage tolerate-line reason="YAML cursors fail materialization only on nesting/malformed errors that the fallback reports"
                    }
                } else {
                    match generic_to_owned_cursor::<YqSemantics, _>(&node) {
                        Ok(value) => {
                            out.truthy |= !jq::yq_cursor_no_match(
                                &node,
                                flags.is_yaml,
                                jq::yq_owned_no_match(&value),
                            );
                            output_value(
                                &mut out.bytes,
                                &value,
                                &self.no_comments,
                                self.config,
                                None,
                            )
                            .is_ok()
                        }
                        Err(_) => false, // patchcov: coverage tolerate-line reason="YAML cursors fail materialization only on nesting/malformed errors that the fallback reports"
                    }
                }
            }
            GenericResult::LazySeq(seq) => {
                if flags.yaml_comments {
                    let Ok(items) = seq.drain_atomic() else {
                        return false; // patchcov: coverage tolerate-line reason="pure-read array elements fail materialization only on nesting/malformed errors that the fallback reports"
                    };
                    let Ok((value, mut tree)) =
                        reshape_presentation::sequence_of_nodes_with(items, |v| {
                            source_presentation::tree_of(v, cursor)
                        })
                    else {
                        return false; // patchcov: coverage tolerate-line reason="pure-read array elements fail materialization only on nesting/malformed errors that the fallback reports"
                    };
                    self.write_yaml_value(&value, &mut tree, flags, out)
                } else if self.config.output_format == OutputFormat::Json {
                    if DocumentCursor::document_may_hold_bad_int(cursor) {
                        return false;
                    }
                    match succinctly::jq::yq_materialize_lazy_seq_checked(*seq, true) {
                        Ok(value) => self.write_owned(&value, cursor, flags, out),
                        Err(_) => false,
                    }
                } else {
                    match seq.materialize_atomic::<YqSemantics>() {
                        Ok(value) => self.write_owned(&value, cursor, flags, out),
                        Err(_) => false, // patchcov: coverage tolerate-line reason="pure-read array elements fail materialization only on nesting/malformed errors that the fallback reports"
                    }
                }
            }
            _ => false, // patchcov: coverage tolerate-line reason="fallback for any other GenericResult variant"
        }
    }

    fn write_owned<W: AsRef<[u64]> + Clone>(
        &self,
        value: &OwnedValue,
        cursor: &YamlCursor<'_, W>,
        flags: DocFlags,
        out: &mut DocOut,
    ) -> bool {
        if flags.yaml_comments {
            if let Some(mut tree) = source_presentation::tree_of(value, cursor) {
                return self.write_yaml_value(value, &mut tree, flags, out);
            }
        }
        out.truthy |= !jq::yq_owned_no_match(value);
        output_value(&mut out.bytes, value, &self.no_comments, self.config, None).is_ok()
    }

    fn write_yaml_value(
        &self,
        value: &OwnedValue,
        tree: &mut CommentTree,
        flags: DocFlags,
        out: &mut DocOut,
    ) -> bool {
        if !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst) {
            unwrap_bare_scalar_tree(value, tree, true);
        }
        if self.strip_style || flags.has_line_comments {
            defer_held_line_comments(value, tree, self.strip_style);
        }
        if self.strip_style {
            *tree = strip_presentation_style(value, tree);
        }
        if !out.any_result {
            out.own_marker = prints_own_marker(value, tree);
        }
        out.truthy |= !jq::yq_result_no_match(value, tree.meta(), true);
        output_value(&mut out.bytes, value, tree, self.config, None).is_ok()
    }

    pub(super) fn into_texts(self) -> Vec<DocumentText> {
        self.texts
    }
}

/// Whether `expr` is a fan-out whose results [`ResultTexts`] can write one by one: static steps
/// ([`is_static_step`]), `[]` (at least one) and pure `select(PRED)` filters (after an iteration),
/// optionally ending in a field read, a non-empty `{...}` of literal non-merge keys or a non-empty
/// `[...]` over static paths, their `length`, literals, `.`, arithmetic and `//` of these
/// ([`is_computed_value`]), other such constructions and, in an array, a fan-out of its own
/// (`[.tags[]]`). Each result is built from one node and does not depend on the other nodes of the
/// list yq evaluates a stage over.
///
/// A fan-out that ends in arithmetic or `//` itself (`.u[] | .a // "d"`) is not one. Its answer can
/// be an operand's own node, and the other route keeps that node's style and comments only where
/// every result of the document is a node.
pub(super) fn streams_json_results(expr: &Expr) -> bool {
    is_fan_out(expr, false)
}

/// Whether `expr` is a fan-out as [`streams_json_results`] describes it. `in_array` is one that
/// lists the elements of an array: it can also end in `.[n]`, `length` or a computed value.
fn is_fan_out(expr: &Expr, in_array: bool) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    stages.split_last().is_some_and(|(last, prefix)| {
        let mut saw_iterate = false;
        for stage in prefix {
            match strip_parens(stage) {
                Expr::Iterate => saw_iterate = true,
                step if is_static_step(step) => {}
                Expr::Builtin(Builtin::Select(cond)) if saw_iterate && is_pure_predicate(cond) => {}
                _ => return false,
            }
        }
        match strip_parens(last) {
            Expr::Iterate => true,
            Expr::Field(_) => saw_iterate,
            Expr::Builtin(Builtin::Select(cond)) => saw_iterate && is_pure_predicate(cond),
            step if in_array
                && (is_static_step(step) || is_length(step) || is_computed_value(step)) =>
            {
                saw_iterate
            }
            built => saw_iterate && is_value_of_reads(built),
        }
    })
}

/// Whether `expr` is `.name` or `.[n]` with a plain integer: a step that reads one node of the
/// one it is given, so that the node before it is the only thing its answer depends on.
fn is_static_step(expr: &Expr) -> bool {
    matches!(
        strip_parens(expr),
        Expr::Field(_) | Expr::Index { key: None, .. }
    )
}

/// Whether `steps` is a non-empty pipe of [`is_static_step`]s.
fn is_static_path(steps: &[Expr]) -> bool {
    !steps.is_empty() && steps.iter().all(is_static_step)
}

/// Whether `expr` is a non-empty `{...}` of literal non-merge keys over pure read values, or a
/// non-empty `[...]` over those and fan-outs.
fn is_value_of_reads(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Object(entries) => {
            !entries.is_empty()
                && entries.iter().all(|entry| {
                    // A `<<` key is a merge the printer may expand.
                    matches!(&entry.key, ObjectKey::Literal(key) if key != "<<")
                        && is_read_value(&entry.value)
                })
        }
        Expr::Array(inner) => is_read_list(inner),
        _ => false,
    }
}

/// Whether every `,`-separated part of an array body is a pure read value or a fan-out from the
/// node the array is built from, whose results are elements of that one array.
fn is_read_list(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Comma(items) => !items.is_empty() && items.iter().all(is_read_list),
        item => is_read_value(item) || is_fan_out(item, true),
    }
}

/// Whether `expr` is a static path, `length` or the `length` of a path, a literal, `.`, a computed
/// value, or a nested object/array of the same.
fn is_read_value(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Identity | Expr::Literal(_) => true,
        Expr::Pipe(steps) => is_static_path(steps) || is_piped_from_path(steps, is_length),
        value => {
            is_static_step(value)
                || is_length(value)
                || is_computed_value(value)
                || is_value_of_reads(value)
        }
    }
}

/// Whether `expr` is arithmetic or `//` over read values: at most one answer per node, computed from
/// that node alone. Not `*` with merge flags.
fn is_computed_value(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Arithmetic {
            op: ArithOp::Mul(flags),
            ..
        } if *flags != MergeFlags::default() => false,
        Expr::Arithmetic { left, right, .. } | Expr::Alternative(left, right) => {
            is_operand(left) && is_operand(right)
        }
        _ => false,
    }
}

/// Whether `expr` is a read value or a negated literal.
fn is_operand(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Negate(inner) => matches!(strip_parens(inner), Expr::Literal(_)),
        value => is_read_value(value),
    }
}

/// Whether `steps` is a static path piped to a stage `is_last` accepts. A path of several steps is
/// a pipe inside this one (`.a.b | length`).
fn is_piped_from_path(steps: &[Expr], is_last: fn(&Expr) -> bool) -> bool {
    steps.split_last().is_some_and(|(last, path)| {
        is_last(last) && !path.is_empty() && path.iter().all(is_path_stage)
    })
}

/// Whether `expr` is a static step or a pipe of them.
fn is_path_stage(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Pipe(steps) => is_static_path(steps),
        step => is_static_step(step),
    }
}

/// Whether `expr` is `length`: one number per node, with no presentation of its own.
fn is_length(expr: &Expr) -> bool {
    matches!(strip_parens(expr), Expr::Builtin(Builtin::Length))
}

/// Whether `expr` is `length` or `has` of a literal: one answer per node, read from it alone.
fn is_length_or_has(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Builtin(Builtin::Has(key)) => matches!(strip_parens(key), Expr::Literal(_)),
        other => is_length(other),
    }
}

/// Whether `expr` is a pure, single-valued predicate over the current node: comparisons,
/// `and`/`or`, `not`, literals, `.`, static paths, `length` and `has`, and such a predicate over
/// the node a static path leads to (`.tags | length > 0`).
fn is_pure_predicate(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Compare { left, right, .. } => {
            is_predicate_operand(left) && is_predicate_operand(right)
        }
        Expr::And(left, right) | Expr::Or(left, right) => {
            is_pure_predicate(left) && is_pure_predicate(right)
        }
        Expr::Pipe(steps) => {
            let is_not = |step: &Expr| matches!(strip_parens(step), Expr::Not);
            let mut rest = steps.iter().skip_while(|step| is_path_stage(step));
            !steps.is_empty()
                && rest
                    .next()
                    .is_none_or(|stage| is_not(stage) || is_computed_predicate(stage))
                && rest.all(|step| is_static_step(step) || is_not(step))
        }
        leaf => is_predicate_operand(leaf),
    }
}

/// Whether `expr` is a pure predicate that computes its answer, as opposed to a read or a literal.
fn is_computed_predicate(expr: &Expr) -> bool {
    matches!(
        strip_parens(expr),
        Expr::Compare { .. } | Expr::And(..) | Expr::Or(..) | Expr::Builtin(_)
    ) && is_pure_predicate(expr)
}

fn is_predicate_operand(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Identity | Expr::Literal(_) => true,
        Expr::Negate(inner) => matches!(strip_parens(inner), Expr::Literal(_)),
        Expr::Pipe(steps) => is_static_path(steps) || is_piped_from_path(steps, is_length_or_has),
        step => is_static_step(step) || is_length_or_has(step),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yq(program: &str) -> Expr {
        jq::parse_with_mode(program, jq::ParserMode::Yq).unwrap()
    }

    #[test]
    fn accepted_and_rejected_shapes_6813() {
        for program in [
            ".users[]",
            ".users[] | .name",
            ".users[].addr.zip",
            ".users[] | [.name, .age]",
            ".users[] | [., .name]",
            ".users[] | {\"n\": .name}",
            ".users[] | ({\"n\": (.name), \"k\": 1, \"z\": .addr.zip})",
            ".users[] | {\"n\": .name, \"t\": [.a, .b]}",
            ".users[] | [{\"n\": .name}, .age]",
            ".a[].b[] | {\"o\": {\"n\": .name}}",
            ".users[] | select(.a)",
            ".users[] | select(.a == 1 and .b != \"x\") | .name",
            ".users[] | select(.a >= -1 or (.b | not)) | [.name, .age]",
            ".users[] | select(.) | {\"n\": .name}",
            ".users[] | select(true) | .name",
            ".users[] | .a | select(. >= 2)",
            ".users[] | select(.a == .b.c) | .name",
            ".users[] | select(.a == -1) | .name",
            ".users[] | select(.a.b == 1) | .name",
            ".[0].users[] | {\"n\": .name}",
            ".users[] | {\"n\": .name, \"t\": .tags[0], \"z\": .a[-1].b[2].c}",
            ".users[] | [.tags[0], .[1]]",
            ".users[].tags[0][]",
            ".users[] | .tags[0] | {\"n\": .name}",
            ".users[] | select(.tags[0] == \"a\" and (.a | not)) | {\"n\": .name}",
            ".users[] | {\"n\": .name, \"t\": (.tags | length)}",
            ".users[] | {\"t\": .tags | length}",
            ".users[] | {\"t\": (.a.b[0].c | length), \"u\": {\"v\": ((.a.b) | length)}}",
            ".users[] | [.name, (.tags[-1] | length)]",
            ".users[] | select(.a == 1) | [(.tags | length)]",
            ".users[] | select((.tags | length) > 0) | {\"n\": .name}",
            ".users[] | select(.tags | length > 0) | {\"n\": .name}",
            ".users[] | select(.a.b[0].c | length == 2 | not) | .name",
            ".users[] | select(.tags | (length > 0 and length < 3)) | .name",
            ".users[] | select(length > 1 or 0 < (.a.b | length)) | .name",
            ".users[] | select(.a | length) | {\"n\": .name}",
            ".users[] | select(.a == (.b | length)) | .name",
            ".users[] | select(has(\"a\") and (.b | has(0) | not)) | [.name]",
            ".users[] | select((.b.c | has(\"a\")) == false) | [.name]",
            ".users[] | [.tags[]]",
            ".users[] | [.[]]",
            ".users[] | {\"n\": .name, \"t\": [.a.b[0].tags[]]}",
            ".users[] | [.name, .a[].b[].c, .a[].t[0]]",
            ".users[] | {\"t\": [(.a[] | .b.c)], \"l\": [.a[] | length]}",
            ".users[] | [.a[] | select(.b == 1 and (.c | length) > 0) | .d]",
            ".users[] | {\"a\": [.a[] | {\"n\": .b, \"t\": [.c[]]}]}",
            ".users[] | [length]",
            ".users[] | {\"n\": .a + 1, \"m\": (.a.b - .c) * 2 / 3 % 4}",
            ".users[] | {\"n\": ((.tags | length) + 1), \"s\": \"x-\" + .s + \"-y\"}",
            ".users[] | {\"n\": .a.b // .c // \"none\", \"t\": .t + [\"x\"]}",
            ".users[] | [.a * -1, {\"n\": .b // 0}]",
            ".users[] | [.tags[] | . + 1]",
            ".users[] | {\"t\": [.a[] | select(.b) | .c // \"d\"]}",
        ] {
            assert!(streams_json_results(&yq(program)), "{program}");
        }
        for program in [
            ".",
            ".user | {\"n\": .name}",
            "{\"n\": .name}",
            ".users[] | {}",
            ".users[] | []",
            ".users[] | {\"<<\": .name}",
            ".users[] | {(.k): .name}",
            ".users[] | {\"n\": .tags[]}",
            ".users[] | {\"n\": .tags[1:]}",
            ".users[] | {\"n\": .tags[.i]}",
            ".users[] | .tags[0]",
            ".users[0] | {\"n\": .name}",
            ".users[] | {\"n\": (.tags[] | length)}",
            ".users[] | [.tags[] + 1]",
            ".users[] | [.tags[] | . + key]",
            ".users[] | [.tags[] | key]",
            ".users[] | [.tags[1:][]]",
            ".users[] | [.tags[] | select(.a[])]",
            ".users[] | [.tags[] | {(.k): .v}]",
            ".users[] | [.tags[] | length | length]",
            ".users[] | [.tags[]] | length",
            ".users[] | {\"n\": (.tags | length | length)}",
            ".users[] | .a + 1",
            ".users[] | .a // \"d\"",
            ".users[] | {\"n\": .a + .tags[]}",
            ".users[] | {\"n\": .a // .tags[]}",
            ".users[] | {\"n\": .a *+ .b}",
            ".users[] | {\"n\": .a + key}",
            ".users[] | {\"n\": (.a = 1) + 1}",
            ".users[] | {\"n\": .a + 1 | . + 2}",
            ".users[] | {\"n\": (.tags | keys)}",
            ".users[] | .tags | length",
            ".users[] | {\"n\": key}",
            ".users[] | select(.tags[]) | .name",
            ".users[] | select(.tags[] | length > 0) | .name",
            ".users[] | select(.tags | length | length) | .name",
            ".users[] | select((.tags | length) + 1 > 2) | .name",
            ".users[] | select(.tags | 1) | .name",
            ".users[] | select(has(.k)) | .name",
            ".users[] | {\"n\": has(\"a\")}",
            ".users[] | select(key == \"a\") | .name",
            ".users[] | {\"n\": .name} | .n",
            ".users | select(.a) | .b[]",
        ] {
            assert!(!streams_json_results(&yq(program)), "{program}");
        }
    }

    /// The text and `-e` truthiness of the first document of `input`, or `None` where it is left
    /// to the other route.
    fn written(input: &str, program: &str) -> Option<(String, bool)> {
        let config = OutputConfig {
            output_format: OutputFormat::Json,
            compact: true,
            ..OutputConfig::read_back_probe(false)
        };
        written_with(input, program, &config)
    }

    fn written_with(input: &str, program: &str, config: &OutputConfig) -> Option<(String, bool)> {
        let expr = yq(program);
        assert!(streams_json_results(&expr));
        let index = build_yq_source_with_controls(input.as_bytes(), false, false).unwrap();
        written_from_index(input, &index, &expr, config, false, false).map(|(s, t, _)| (s, t))
    }

    fn written_from_index(
        input: &str,
        index: &YamlIndex<Vec<u64>>,
        expr: &Expr,
        config: &OutputConfig,
        later: bool,
        strip_style: bool,
    ) -> Option<(String, bool, bool)> {
        let YamlValue::Sequence(docs) = index.root(input.as_bytes()).value() else {
            panic!("the documents of a stream are a sequence")
        };
        let (cursor, _) = docs.uncons_cursor().unwrap();
        let mut texts = ResultTexts::new(config, later, strip_style);
        let done = texts.write_document(cursor, expr, 0);
        let texts = texts.into_texts();
        assert_eq!(done == Written::Results, texts.len() == 1);
        texts.into_iter().next().map(|doc| {
            (
                String::from_utf8(doc.bytes).unwrap(),
                doc.truthy,
                doc.own_marker,
            )
        })
    }

    #[test]
    fn yaml_documents_are_written_with_presentation_and_json_sourced_6813() {
        let yaml = OutputConfig::read_back_probe(false);
        let jcfg = OutputConfig {
            json_sourced_floats: true,
            ..OutputConfig::read_back_probe(false)
        };
        let y = |strip: bool, inp: &str, prog: &str, want: &str| {
            let idx = build_yq_source_with_controls(inp.as_bytes(), false, false).unwrap();
            let got = written_from_index(inp, &idx, &yq(prog), &yaml, false, strip);
            assert_eq!(got, Some((want.to_string(), true, false)), "{prog}");
        };
        let j = |inp: &str, prog: &str, want: &str, t: bool| {
            let (idx, _) = build_json_sourced_streaming(inp.as_bytes()).unwrap();
            let got = written_from_index(inp, &idx, &yq(prog), &jcfg, false, false);
            assert_eq!(got, Some((want.to_string(), t, false)), "{prog}");
        };
        let a = "u: [{n: \"a\", a: 0x1f}]\n";
        y(
            false,
            a,
            ".u[] | {\"n\": .n, \"a\": .a}",
            "n: \"a\"\na: 0x1f\n",
        );
        y(false, "u: [{n: \"a\"}]\n", ".u[] | {\"n\": 1}", "n: 1\n");
        y(
            false,
            "u: [{n: \"a\"}]\n",
            ".u[] | {\"1\": .n}",
            "\"1\": \"a\"\n",
        );
        y(false, a, ".u[] | [.n, .a]", "- \"a\"\n- 0x1f\n");
        y(
            false,
            "u: [{t: [\"a\", {n: 0x1f}]}]\n",
            ".u[] | {\"n\": .t[0], \"m\": .t[-1].n}",
            "n: \"a\"\nm: 0x1f\n",
        );
        y(
            false,
            "u: [{n: \"a\", t: [1, 2]}, {n: b}]\n",
            ".u[] | {\"n\": .n, \"1\": (.t | length)}",
            "n: \"a\"\n\"1\": 2\nn: b\n\"1\": 0\n",
        );
        y(
            false,
            "u: [{n: \"a\", t: [0x1f, \"b\", {k: [1]}]}, {t: []}]\n",
            ".u[] | {\"n\": .n, \"1\": [.t[]]}",
            "n: \"a\"\n\"1\":\n  - 0x1f\n  - \"b\"\n  - {k: [1]}\nn: null\n\"1\": []\n",
        );
        y(
            false,
            "u: [{n: \"a\", a: 1}, {a: 2}]\n",
            ".u[] | {\"n\": .n // \"d\", \"1\": 1 + .a}",
            "n: \"a\"\n\"1\": 2\nn: d\n\"1\": 3\n",
        );
        y(false, "u: [{n: &x !!str \"a\"}]\n", ".u[] | .n", "a\n");
        y(true, "u: [{a: 1, b: 2} # fc\n]\n", ".u[]", "a: 1\nb: 2\n");
        y(
            false,
            "u:\n  - a: {b: 1} # fc\n",
            ".u[]",
            "a: {b: 1} # fc\n",
        );
        let js = "{\"u\":[{\"n\":\"a\",\"a\":1.0},{\"n\":\"1\",\"a\":1e2}]}";
        j(
            js,
            ".u[] | {\"n\": .n, \"a\": .a}",
            "n: a\na: 1\nn: \"1\"\na: 100\n",
            true,
        );
        j("{\"u\":[false,null]}", ".u[]", "false\nnull\n", false);
        j("{\"u\":[[1,2]]}", ".u[] | [., .]", "- - 1\n  - 2\n", true);
        j(
            "{\"u\":[[1.0,\"1\",{\"1\":\"a\"}],[]]}",
            ".u[] | [.[]]",
            "- 1\n- \"1\"\n- \"1\": a\n[]\n",
            true,
        );
        let prev = NO_WRAPPED_EMPTY_LINE.with(Cell::get);
        let idx = build_yq_source_with_controls(b"u: [a]\n", false, false).unwrap();
        assert!(written_from_index("u: [a]\n", &idx, &yq(".u[]"), &yaml, true, false).is_some());
        assert_eq!(NO_WRAPPED_EMPTY_LINE.with(Cell::get), prev);
        let nul = OutputConfig {
            nul_output: true,
            ..OutputConfig::read_back_probe(false)
        };
        assert_eq!(written_with("u: [\"a\\u0000b\"]\n", ".u[]", &nul), None);
    }

    #[test]
    fn a_document_is_written_whole_or_left_alone_6813() {
        let program = ".u[] | {\"n\": .n}";
        assert_eq!(
            written("u: [{n: 1}, {n: b}]\n", program),
            Some(("{\"n\":1}\n{\"n\":\"b\"}\n".to_string(), true))
        );
        assert_eq!(
            written("u: [{n: 1, m: a}, {n: 2, m: b}]\n", ".u[] | [.n, .m]"),
            Some(("[1,\"a\"]\n[2,\"b\"]\n".to_string(), true))
        );
        assert_eq!(
            written(
                "u: [{n: {a: 1, b: 2}}, {}]\n",
                ".u[] | [(.n | length), .n.a]"
            ),
            Some(("[2,1]\n[0,null]\n".to_string(), true))
        );
        assert_eq!(
            written("u: [{n: 1}, {n: 2}]\n", ".u[] | select(.n == 2) | .n"),
            Some(("2\n".to_string(), true))
        );
        assert_eq!(
            written("u: [false, null]\n", ".u[]"),
            Some(("false\nnull\n".to_string(), false))
        );
        assert_eq!(
            written("u: [false, true]\n", ".u[]"),
            Some(("false\ntrue\n".to_string(), true))
        );
        assert_eq!(
            written("u: [{a: 1}]\n", ".u[] | .missing"),
            Some(("null\n".to_string(), false))
        );
        let counted = "u: [{n: a, t: [1, 2]}, {n: b, t: []}, {n: c, t: xyz}]\n";
        for (cond, want) in [
            ("(.t | length) > 0", "[\"a\"]\n[\"c\"]\n"),
            (".t | length == 0", "[\"b\"]\n"),
            (".t | (length > 1 and length < 3)", "[\"a\"]\n"),
            (".t | has(1)", "[\"a\"]\n"),
        ] {
            assert_eq!(
                written(counted, &format!(".u[] | select({cond}) | [.n]")),
                Some((want.to_string(), true)),
                "{cond}"
            );
        }
        let lists = "u: [{t: [{n: 1, m: [a, b]}, {n: 2}]}, {t: []}, {}]\n";
        for (list, want) in [
            ("[.t[].n]", "[1,2]\n[]\n[]\n"),
            ("[.t[].m[]]", "[\"a\",\"b\"]\n[]\n[]\n"),
            ("[.t[] | length]", "[2,1]\n[]\n[]\n"),
            (
                "[.t[] | select(.n > 1) | {\"x\": .n}]",
                "[{\"x\":2}]\n[]\n[]\n",
            ),
        ] {
            assert_eq!(
                written(lists, &format!(".u[] | {list}")),
                Some((want.to_string(), true)),
                "{list}"
            );
        }
        let sums = "u: [{a: 1, b: 2, t: [1, 2]}, {}, {a: 3}]\n";
        for (built, want) in [
            // yq's `+` of two nulls is nothing, and an object with no value for a key is none.
            ("{\"x\": .a + .b}", "{\"x\":3}\n{\"x\":3}\n"),
            ("[.a + .b]", "[3]\n[]\n[3]\n"),
            ("[.a // \"d\"]", "[1]\n[\"d\"]\n[3]\n"),
            ("[.t[] | . + 1]", "[2,3]\n[]\n[]\n"),
        ] {
            assert_eq!(
                written(sums, &format!(".u[] | {built}")),
                Some((want.to_string(), true)),
                "{built}"
            );
        }
        // yq collects the elements of no node into one empty array.
        assert_eq!(
            written("u: []\n", ".u[] | {\"x\": [.t[]]}"),
            Some(("{\"x\":[]}\n".to_string(), true))
        );
        assert_eq!(
            written(lists, ".u[] | select(.n == 9) | [.t[]]"),
            Some(("[]\n".to_string(), true))
        );
        let raw_join = OutputConfig {
            output_format: OutputFormat::Json,
            compact: true,
            raw_output: true,
            join_output: true,
            ..OutputConfig::read_back_probe(false)
        };
        assert_eq!(
            written_with("u: [\"\"]\n", ".u[]", &raw_join),
            Some((String::new(), true))
        );
        for (input, prog) in [
            ("u: []\n", program),
            ("u: [&x {n: 1}, *x]\n", program),
            ("u: [{n: 1, <<: {m: 2}}]\n", program),
            ("u: [{n: 1}, [1]]\n", program),
            ("u: [{n: 1}, {n: .nan}]\n", program),
            ("u: [{n: 1}, {n: 2}]\n", ".u[] | select(.n == 9)"),
            ("u: [!!int 1.5]\n", ".u[]"),
            ("u: [18446744073709551615]\n", ".u[]"),
            ("u: [{n: .nan}]\n", ".u[] | [.n, 1]"),
            ("u: [{n: [1, 2]}, {n: [1]}]\n", ".u[] | [.n[-2]]"),
            ("u: [{n: [1, 2]}, {n: [1]}]\n", ".u[] | [(.n[-2] | length)]"),
            ("u: [{n: 1}, [1]]\n", ".u[] | [(.n | length)]"),
            ("u: [{t: [{n: 1}]}, {t: [[1]]}]\n", ".u[] | [.t[].n]"),
            ("u: [{t: [1, .nan]}]\n", ".u[] | [.t[]]"),
            ("u: [{t: &x [1]}, {t: *x}]\n", ".u[] | [.t[]]"),
            ("u: [{n: 1}, {n: [1]}]\n", ".u[] | [1 + .n]"),
            ("u: [{n: 1}, {n: 0}]\n", ".u[] | [1 / .n]"),
        ] {
            assert_eq!(written(input, prog), None, "{input} | {prog}");
        }
    }
}
