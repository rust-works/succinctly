//! Writes that go through a container tagged `!!null`, which yq reads as a null (#3563).
//!
//! yq v4.53.3 drops the content of `a: !!null {b: 1}` when it decodes the document, so a write
//! below it starts from a null: `.a.c = 2` gives `a: {c: 2}`. Here the content is kept until such a
//! write is made: a container the program writes below, or updates, is replaced by the null it
//! reads as, and the program runs on that document. Any other one keeps what it holds.

use super::*;

type NodePath = Vec<MetaPathStep>;

/// Whether `expr` may write through a container tagged `!!null` in some document of `bytes`. A byte
/// scan, made once for the whole input, and only for a write over an input that has a tag. Not with
/// an alias or a merge key, which may share the content.
pub(super) fn may_write_through_null_container(
    expr: &Expr,
    index: &YamlIndex,
    bytes: &[u8],
) -> bool {
    const TAG: &[u8] = b"!!null";
    index.has_explicit_tags()
        && !index.has_aliases()
        && holds_write(expr)
        && bytes.windows(TAG.len()).any(|at| at == TAG)
        && !reads_source_place(expr)
}

/// Whether `expr` asks where a node stands in the source, which the rewritten document cannot say.
fn reads_source_place(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::Line
                | Builtin::Column
                | Builtin::DocumentIndex
                | Builtin::AtOffset(_)
                | Builtin::AtPosition(..)
        )
    })
}

/// [`evaluate_yaml_cursor`] for a program that [`may_write_through_null_container`].
#[cold]
#[inline(never)]
pub(super) fn evaluate_through_null_containers<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Vec<ResultWithComments>> {
    let AliasEvalFlags {
        need_comments,
        strip_style,
        sort_keys,
    } = flags;
    if let Some(yaml) = without_written_null_containers(cursor, expr) {
        let bytes = yaml.as_bytes();
        if let Ok(mut index) = YamlIndex::build_yq(bytes) {
            index.render_merges_through_aliases_only();
            if let Some((document, _)) = source_documents(&index, bytes).uncons_cursor() {
                let results = {
                    let _pause_origins = PauseDomOrigins::enter();
                    evaluate_yaml_cursor(
                        document,
                        expr,
                        sink,
                        need_comments,
                        strip_style,
                        sort_keys,
                    )?
                };
                if !results.is_empty() && dom_may_miss_origins(results.len()) {
                    if let Some(local_idx) = cursor.document_index() {
                        ensure_dom_origins(cursor, expr, local_idx, results.len());
                    }
                }
                return Ok(results);
            }
        }
    }
    evaluate_yaml_cursor(cursor, expr, sink, need_comments, strip_style, sort_keys)
}

/// The document at `cursor` with a null for each `!!null` container `expr` writes through, or
/// `None` when it writes through none.
fn without_written_null_containers<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<String> {
    if succinctly::yaml::may_hold_merge_keys(cursor) {
        return None;
    }
    // A document that does not decode is the ordinary route's to report.
    let (mut value, mut tree) =
        to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok()?;
    let mut walk = WriteWalk {
        value: &value,
        tree: &tree,
        written: Vec::new(),
    };
    walk.nodes(expr, vec![Vec::new()]);
    let written = walk.written;
    if written.is_empty() {
        return None;
    }
    // yq prints the null as the bare tag. A comment after a bare tag is read as the next node's, so
    // the null is spelled out in a document that has one.
    let spelling = (!cursor.index().has_comments()).then(String::new);
    for path in &written {
        let steps = tree_steps(path);
        if let (Some(node), Some(sub)) = (
            owned_value_at_mut(&mut value, path),
            comment_tree_at_path_mut(&mut tree, &steps),
        ) {
            *node = OwnedValue::Null;
            let meta = sub
                .meta()
                .with_style("")
                .with_value_head(Vec::new())
                .with_value_foot(Vec::new())
                .with_spelling(spelling.clone());
            *sub = CommentTree::leaf(meta);
        }
    }
    Some(serialize_for_reindex(&value, &tree))
}

fn tree_steps(path: &[MetaPathStep]) -> Vec<TreeStep<'_>> {
    path.iter()
        .map(|step| match step {
            MetaPathStep::Key(k) => TreeStep::Key(k.as_str()),
            MetaPathStep::Index(i) => TreeStep::Index(*i),
        })
        .collect()
}

/// Follows a program's navigation over a document, noting the `!!null` containers it writes
/// through.
struct WriteWalk<'d> {
    value: &'d OwnedValue,
    tree: &'d CommentTree,
    written: Vec<NodePath>,
}

impl WriteWalk<'_> {
    /// The nodes `expr` answers over the nodes `at`. Only plain navigation and writes are followed:
    /// what any other stage answers is not known here, so nothing is noted behind it.
    fn nodes(&mut self, expr: &Expr, at: Vec<NodePath>) -> Vec<NodePath> {
        match expr {
            Expr::Identity => at,
            Expr::Paren(inner) | Expr::Optional(inner) => self.nodes(inner, at),
            Expr::Pipe(stages) => stages.iter().fold(at, |at, stage| self.nodes(stage, at)),
            Expr::Comma(branches) => branches
                .iter()
                .flat_map(|branch| self.nodes(branch, at.clone()))
                .collect(),
            Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => self
                .without_null_containers(at)
                .iter()
                .flat_map(|path| self.children(path, expr))
                .collect(),
            // The target itself is replaced, whatever it held.
            Expr::Assign { path, .. }
            | Expr::MetaAssign { target: path, .. }
            | Expr::Builtin(Builtin::Del(path)) => {
                self.nodes(path, at.clone());
                at
            }
            // These read the target too.
            Expr::CompoundAssign { path, .. } | Expr::AlternativeAssign { path, .. } => {
                let targets = self.nodes(path, at.clone());
                self.without_null_containers(targets);
                at
            }
            Expr::Update { path, filter } => {
                let targets = self.nodes(path, at.clone());
                let targets = self.without_null_containers(targets);
                self.nodes(filter, targets);
                at
            }
            _ => Vec::new(),
        }
    }

    /// `at` without the containers tagged `!!null`, which are noted. A document's root keeps its
    /// content, as in yq.
    fn without_null_containers(&mut self, at: Vec<NodePath>) -> Vec<NodePath> {
        let (nulls, rest): (Vec<_>, Vec<_>) = at.into_iter().partition(|path| {
            let tag = tree_steps(path)
                .iter()
                .fold(self.tree, |node, step| match step {
                    TreeStep::Key(k) => node.field(k),
                    TreeStep::Index(i) => node.at_index(*i),
                })
                .meta()
                .tag();
            !path.is_empty()
                && tag == Some("!!null")
                && matches!(
                    owned_value_at(self.value, path),
                    Some(OwnedValue::Object(_) | OwnedValue::Array(_))
                )
        });
        self.written.extend(nulls);
        rest
    }

    /// The children of the node at `path` that the navigation step `step` answers.
    fn children(&self, path: &[MetaPathStep], step: &Expr) -> Vec<NodePath> {
        let steps: Vec<MetaPathStep> = match (owned_value_at(self.value, path), step) {
            (Some(OwnedValue::Object(map)), Expr::Field(name))
                if map.contains_key(name.as_str()) =>
            {
                vec![MetaPathStep::Key(name.clone())]
            }
            (Some(OwnedValue::Object(map)), Expr::Iterate) => map
                .keys()
                .map(|key| MetaPathStep::Key(key.to_string()))
                .collect(),
            (Some(OwnedValue::Array(items)), Expr::Iterate) => {
                (0..items.len()).map(MetaPathStep::Index).collect()
            }
            (Some(OwnedValue::Array(items)), Expr::Index { idx, .. }) => {
                let from_end = if *idx < 0 { items.len() as i64 } else { 0 };
                usize::try_from(from_end.saturating_add(*idx))
                    .ok()
                    .filter(|i| *i < items.len())
                    .map(MetaPathStep::Index)
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        };
        steps
            .into_iter()
            .map(|step| {
                let mut child = path.to_vec();
                child.push(step);
                child
            })
            .collect()
    }
}
