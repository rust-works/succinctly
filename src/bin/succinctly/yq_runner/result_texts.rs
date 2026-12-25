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
    /// Each text with its document's place among the file's documents with results.
    texts: Vec<(usize, Vec<u8>)>,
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
    /// `expr` is one [`builds_objects_of_reads`] accepts, so running it twice has no effect.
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
        let mut written = true;
        let control = eval_each_with_cursor_using::<YqSemantics, _>(expr, cursor, &mut |result| {
            written = matches!(
                &result,
                GenericResult::Owned(value @ OwnedValue::Object(_))
                    if output_value(&mut text, value, &self.no_comments, self.config, None).is_ok()
            );
            written
        });
        if control.is_some() || !written || text.is_empty() {
            return false;
        }
        self.texts.push((place, text));
        true
    }

    pub(super) fn into_texts(self) -> Vec<(usize, Vec<u8>)> {
        self.texts
    }
}

/// Whether `expr` is `PATH[] | {"key": READ, ...}`, whose results [`ResultTexts`] can write one by
/// one: each object is built from one node, by field reads and literals, so it does not depend on
/// the other nodes of the list yq evaluates a stage over.
pub(super) fn builds_objects_of_reads(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    stages.split_last().is_some_and(|(built, path)| {
        path.iter().any(|step| matches!(step, Expr::Iterate))
            && path
                .iter()
                .all(|step| matches!(step, Expr::Iterate | Expr::Field(_)))
            && is_object_of_reads(built)
    })
}

/// Whether `expr` is a `{...}` of literal keys over field reads, literals and other such objects.
fn is_object_of_reads(expr: &Expr) -> bool {
    let Expr::Object(entries) = strip_parens(expr) else {
        return false;
    };
    !entries.is_empty()
        && entries.iter().all(|entry| {
            // A `<<` key is a merge the printer may expand.
            matches!(&entry.key, ObjectKey::Literal(key) if key != "<<")
                && match strip_parens(&entry.value) {
                    Expr::Field(_) | Expr::Literal(_) => true,
                    Expr::Pipe(steps) => steps.iter().all(|step| matches!(step, Expr::Field(_))),
                    value => is_object_of_reads(value),
                }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yq(program: &str) -> Expr {
        jq::parse_with_mode(program, jq::ParserMode::Yq).unwrap()
    }

    #[test]
    fn only_objects_of_reads_behind_an_iteration_are_written_6813() {
        for program in [
            ".users[] | {\"n\": .name}",
            ".users[] | ({\"n\": (.name), \"k\": 1, \"z\": .addr.zip})",
            ".a[].b[] | {\"o\": {\"n\": .name}}",
        ] {
            assert!(builds_objects_of_reads(&yq(program)), "{program}");
        }
        for program in [
            ".",
            ".users[]",
            ".user | {\"n\": .name}",
            "{\"n\": .name}",
            ".users[] | {}",
            ".users[] | {\"<<\": .name}",
            ".users[] | {(.k): .name}",
            ".users[] | {\"n\": .tags[]}",
            ".users[] | {\"n\": (.name | length)}",
            ".users[] | {\"n\": key}",
            ".users[] | select(.a) | {\"n\": .name}",
            ".users[] | [.name]",
            ".users[] | {\"n\": .name} | .n",
        ] {
            assert!(!builds_objects_of_reads(&yq(program)), "{program}");
        }
    }

    /// The text of the first document of `input`, or `None` where it is left to the other route.
    fn written(input: &str, program: &str) -> Option<String> {
        let expr = yq(program);
        assert!(builds_objects_of_reads(&expr));
        let config = OutputConfig {
            output_format: OutputFormat::Json,
            compact: true,
            ..OutputConfig::read_back_probe(false)
        };
        let index = build_yq_source_with_controls(input.as_bytes(), false, false).unwrap();
        let YamlValue::Sequence(docs) = index.root(input.as_bytes()).value() else {
            panic!("the documents of a stream are a sequence")
        };
        let (cursor, _) = docs.uncons_cursor().unwrap();
        let mut texts = ResultTexts::new(&config);
        let done = texts.write_document(cursor, &expr, 0);
        let texts = texts.into_texts();
        assert_eq!(done, texts.len() == 1);
        texts
            .into_iter()
            .next()
            .map(|(_, text)| String::from_utf8(text).unwrap())
    }

    #[test]
    fn a_document_is_written_whole_or_left_alone_6813() {
        let program = ".u[] | {\"n\": .n}";
        assert_eq!(
            written("u: [{n: 1}, {n: b}]\n", program).as_deref(),
            Some("{\"n\":1}\n{\"n\":\"b\"}\n")
        );
        for input in [
            "u: []\n",
            "u: [&x {n: 1}, *x]\n",
            "u: [{n: 1, <<: {m: 2}}]\n",
            "u: [{n: 1}, [1]]\n",
            "u: [{n: 1}, {n: .nan}]\n",
        ] {
            assert_eq!(written(input, program), None, "{input}");
        }
    }
}
