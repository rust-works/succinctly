//! Writing the results of a document as they are produced, instead of holding every one until the
//! run prints them (#6813).

use super::*;

/// The JSON of each document whose results were written as they were built, for one input file.
///
/// yq prints nothing of a document its program fails on (#2392), so the text of a document is
/// kept until its evaluation is over and dropped if that failed. It is a fraction of the size of
/// the values it was written from.
pub(super) struct ResultTexts<'a> {
    config: &'a OutputConfig,
    no_comments: CommentTree,
    /// Each text with its document's place among the file's documents with results, and whether
    /// any of its results is a match for `-e`.
    texts: Vec<(usize, Vec<u8>, bool)>,
}

impl<'a> ResultTexts<'a> {
    pub(super) fn new(config: &'a OutputConfig) -> Self {
        Self {
            config,
            no_comments: CommentTree::empty(),
            texts: Vec::new(),
        }
    }

    /// Writes the results of `expr` over the document at `cursor`, the `place`-th with results.
    ///
    /// `false` leaves the document to [`evaluate_yaml_cursor`] as if this had not run: one with an
    /// alias or a merge key, whose expansion the printer reads from the presentation tree, one
    /// with no result, and one where anything failed, whose error is then reported in its place.
    /// `expr` is one [`streams_json_results`] accepts, so running it twice has no effect.
    pub(super) fn write_document<W: AsRef<[u64]> + Clone>(
        &mut self,
        cursor: YamlCursor<'_, W>,
        expr: &Expr,
        place: usize,
    ) -> bool {
        if cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor) {
            return false;
        }
        let _tostring_style = jq::tostring_style::enter();
        let mut text = Vec::new();
        let mut truthy = false;
        let mut any_result = false;
        let mut written = true;
        let control = eval_each_with_cursor_using::<YqSemantics, _>(expr, cursor, &mut |result| {
            any_result = true;
            written = self.write_result(result, &mut text, &mut truthy);
            written
        });
        if control.is_some() || !written || !any_result {
            return false;
        }
        self.texts.push((place, text, truthy));
        true
    }

    fn write_result<W: AsRef<[u64]> + Clone>(
        &self,
        result: GenericResult<YamlValue<'_, W>>,
        text: &mut Vec<u8>,
        truthy: &mut bool,
    ) -> bool {
        match result {
            GenericResult::Owned(value) => self.write_owned(&value, text, truthy),
            GenericResult::OneCursor(node) => {
                if succinctly::jq::yq_cursor_json_int_error(&node.value(), Some(&node)).is_some() {
                    return false;
                }
                match generic_to_owned_cursor::<YqSemantics, _>(&node) {
                    Ok(value) => {
                        *truthy |=
                            !jq::yq_cursor_no_match(&node, false, jq::yq_owned_no_match(&value));
                        output_value(text, &value, &self.no_comments, self.config, None).is_ok()
                    }
                    Err(_) => false, // patchcov: coverage tolerate-line reason="YAML cursors fail materialization only on nesting/malformed errors that the fallback reports"
                }
            }
            GenericResult::LazySeq(seq) => match seq.materialize_atomic::<YqSemantics>() {
                Ok(value) => self.write_owned(&value, text, truthy),
                Err(_) => false, // patchcov: coverage tolerate-line reason="pure-read array elements fail materialization only on nesting/malformed errors that the fallback reports"
            },
            _ => false, // patchcov: coverage tolerate-line reason="fallback for any other GenericResult variant"
        }
    }

    fn write_owned(&self, value: &OwnedValue, text: &mut Vec<u8>, truthy: &mut bool) -> bool {
        *truthy |= !jq::yq_owned_no_match(value);
        output_value(text, value, &self.no_comments, self.config, None).is_ok()
    }

    pub(super) fn into_texts(self) -> Vec<(usize, Vec<u8>, bool)> {
        self.texts
    }
}

/// Whether `expr` is a fan-out whose JSON results [`ResultTexts`] can write one by one: field
/// reads, `[]` (at least one) and pure `select(PRED)` filters (after an iteration), optionally
/// ending in a non-empty `{...}` of literal non-merge keys or a non-empty `[...]` over field
/// reads, literals, `.` and other such constructions. Each result is built from one node and
/// does not depend on the other nodes of the list yq evaluates a stage over.
pub(super) fn streams_json_results(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    stages.split_last().is_some_and(|(last, prefix)| {
        let mut saw_iterate = false;
        for stage in prefix {
            match strip_parens(stage) {
                Expr::Iterate => saw_iterate = true,
                Expr::Field(_) => {}
                Expr::Builtin(Builtin::Select(cond)) if saw_iterate && is_pure_predicate(cond) => {}
                _ => return false,
            }
        }
        match strip_parens(last) {
            Expr::Iterate => true,
            Expr::Field(_) => saw_iterate,
            Expr::Builtin(Builtin::Select(cond)) => saw_iterate && is_pure_predicate(cond),
            built => saw_iterate && is_value_of_reads(built),
        }
    })
}

/// Whether `expr` is a non-empty `{...}` of literal non-merge keys or a non-empty `[...]` over
/// pure read values.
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

/// Whether every `,`-separated element of an array body is a pure read value.
fn is_read_list(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Comma(items) => !items.is_empty() && items.iter().all(is_read_list),
        item => is_read_value(item),
    }
}

/// Whether `expr` is a field path, literal, `.`, or a nested object/array of the same.
fn is_read_value(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Identity | Expr::Field(_) | Expr::Literal(_) => true,
        Expr::Pipe(steps) => {
            !steps.is_empty()
                && steps
                    .iter()
                    .all(|step| matches!(strip_parens(step), Expr::Field(_)))
        }
        value => is_value_of_reads(value),
    }
}

/// Whether `expr` is a pure, single-valued predicate over the current node: comparisons,
/// `and`/`or`, `not`, literals, `.` and field paths.
fn is_pure_predicate(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Compare { left, right, .. } => {
            is_predicate_operand(left) && is_predicate_operand(right)
        }
        Expr::And(left, right) | Expr::Or(left, right) => {
            is_pure_predicate(left) && is_pure_predicate(right)
        }
        Expr::Pipe(steps) => {
            !steps.is_empty()
                && steps
                    .iter()
                    .all(|step| matches!(strip_parens(step), Expr::Field(_) | Expr::Not))
        }
        leaf => is_predicate_operand(leaf),
    }
}

fn is_predicate_operand(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Identity | Expr::Field(_) | Expr::Literal(_) => true,
        Expr::Negate(inner) => matches!(strip_parens(inner), Expr::Literal(_)),
        Expr::Pipe(steps) => {
            !steps.is_empty()
                && steps
                    .iter()
                    .all(|step| matches!(strip_parens(step), Expr::Field(_)))
        }
        _ => false,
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
            ".users[] | [.tags[]]",
            ".users[] | {\"n\": (.name | length)}",
            ".users[] | {\"n\": key}",
            ".users[] | select(.a | length) | {\"n\": .name}",
            ".users[] | select(.tags[]) | .name",
            ".users[] | select(key == \"a\") | .name",
            ".users[] | select(.a == (.b | length)) | .name",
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
        let YamlValue::Sequence(docs) = index.root(input.as_bytes()).value() else {
            panic!("the documents of a stream are a sequence")
        };
        let (cursor, _) = docs.uncons_cursor().unwrap();
        let mut texts = ResultTexts::new(config);
        let done = texts.write_document(cursor, &expr, 0);
        let texts = texts.into_texts();
        assert_eq!(done, texts.len() == 1);
        texts
            .into_iter()
            .next()
            .map(|(_, text, truthy)| (String::from_utf8(text).unwrap(), truthy))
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
        ] {
            assert_eq!(written(input, prog), None, "{input} | {prog}");
        }
    }
}
