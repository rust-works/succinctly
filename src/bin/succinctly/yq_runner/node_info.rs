//! yq's `--debug-node-info` (#7025): each result is printed as a description of its node (kind,
//! style, anchor, tag, comments, value and position) in place of the node itself.
//!
//! A result that is a node of the document is described from its cursor. Anything the filter
//! computed has no node here, so it is described from its value, with no position, style, anchor
//! or comment. A write is refused: what it leaves is such a value, and the evaluation that keeps a
//! write's aliases and presentation does not hand back nodes.

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use succinctly::yaml::go_yaml_resolved_tag;

/// Whether this run describes its results. Set once from the flags.
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Whether `-P` cleared every node's style before it is described.
static PLAIN_STYLES: AtomicBool = AtomicBool::new(false);

pub(super) fn set_enabled(on: bool, plain_styles: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    PLAIN_STYLES.store(plain_styles, Ordering::Relaxed);
}

pub(super) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// What yq prints for one node, in the order it prints the fields. An empty field is left out.
#[derive(Default)]
struct NodeInfo {
    kind: &'static str,
    style: String,
    anchor: String,
    tag: String,
    head_comment: String,
    line_comment: String,
    foot_comment: String,
    value: String,
    line: usize,
    column: usize,
    content: Vec<ResultWithComments>,
}

impl NodeInfo {
    /// The mapping to print, with the quoting yq gives each of its strings.
    fn into_result(self) -> ResultWithComments {
        let mut fields = vec![("kind".to_string(), OwnedValue::string(self.kind))];
        let mut trees: IndexMap<String, CommentTree> = IndexMap::new();
        for (name, text) in [
            ("style", self.style),
            ("anchor", self.anchor),
            ("tag", self.tag),
            ("headComment", self.head_comment),
            ("lineComment", self.line_comment),
            ("footComment", self.foot_comment),
            ("value", self.value),
        ] {
            if !text.is_empty() {
                if needs_double_quotes(&text) {
                    let quoted = NodeMeta::empty().with_style("double");
                    trees.insert(name.to_string(), CommentTree::leaf(quoted));
                }
                fields.push((name.to_string(), OwnedValue::string(text)));
            }
        }
        for (name, at) in [("line", self.line), ("column", self.column)] {
            if at != 0 {
                fields.push((name.to_string(), OwnedValue::Int(at as i64)));
            }
        }
        if !self.content.is_empty() {
            let (values, items): (Vec<_>, Vec<_>) = self.content.into_iter().unzip();
            fields.push(("content".to_string(), OwnedValue::array_from(values)));
            let items = CommentTree::array(NodeMeta::empty(), items);
            trees.insert("content".to_string(), items);
        }
        let tree = CommentTree::object(NodeMeta::empty(), trees, IndexMap::new());
        (OwnedValue::object_from(fields), tree)
    }
}

/// Whether yq's encoder double-quotes this string: it is only line breaks, which no block holds,
/// or it is one line that read plain would be something other than a string, to YAML 1.2 or (the
/// old booleans and the base-60 numbers) to YAML 1.1.
fn needs_double_quotes(text: &str) -> bool {
    const OLD_BOOLS: [&str; 16] = [
        "y", "Y", "yes", "Yes", "YES", "n", "N", "no", "No", "NO", "on", "On", "ON", "off", "Off",
        "OFF",
    ];
    if text.contains('\n') {
        return text.bytes().all(|b| b == b'\n');
    }
    go_yaml_resolved_tag(text) != "!!str" || OLD_BOOLS.contains(&text) || is_base60(text)
}

/// YAML 1.1's base-60 number, `[-+]?[0-9][0-9_]*(:[0-5]?[0-9])+(\.[0-9_]*)?`.
fn is_base60(text: &str) -> bool {
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    let whole = match unsigned.split_once('.') {
        Some((whole, fraction)) if fraction.bytes().all(|b| b.is_ascii_digit() || b == b'_') => {
            whole
        }
        Some(_) => return false,
        None => unsigned,
    };
    let mut parts = whole.split(':');
    let leading = parts.next().unwrap_or_default().as_bytes();
    let mut sixties = parts.peekable();
    leading.first().is_some_and(u8::is_ascii_digit)
        && leading.iter().all(|b| b.is_ascii_digit() || *b == b'_')
        && sixties.peek().is_some()
        && sixties.all(|part| match part.as_bytes() {
            [one] => one.is_ascii_digit(),
            [tens, one] => (b'0'..=b'5').contains(tens) && one.is_ascii_digit(),
            _ => false,
        })
}

/// [`evaluate_yaml_cursor`] for a `--debug-node-info` run: the filter's results on this document,
/// each as the description to print.
pub(super) fn evaluate<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
) -> Result<Vec<ResultWithComments>> {
    if writes(expr) {
        let refusal = EvalError::new("--debug-node-info cannot describe the result of a write");
        sink.report(DiagStyle::Yq, &refusal, &no_location());
        return Ok(Vec::new());
    }
    // Each branch of a comma on its own, so that a node stays a node beside a computed value.
    let branches: Vec<&Expr> = match expr {
        Expr::Comma(branches) => branches.iter().collect(),
        _ => vec![expr],
    };
    let mut described: Vec<ResultWithComments> = Vec::new();
    // The content of a document that has none (`---`, a comment alone, `-n`) is not a node of the
    // text: yq has no position or comment for it.
    let node_of = |node: YamlCursor<'_, W>| {
        if node.bp_position() == cursor.bp_position() && matches!(node.value(), YamlValue::Null) {
            of_value(&OwnedValue::Null, 0).map(|(mut empty, tree)| {
                if let OwnedValue::Object(fields) = &mut empty {
                    fields.shift_remove("value");
                }
                (empty, tree)
            })
        } else {
            of_node(node, 0)
        }
    };
    for branch in branches {
        let results = match eval_with_cursor_using::<YqSemantics, _>(branch, cursor) {
            GenericResult::OneCursor(node) => node_of(node).map(|one| vec![one]),
            GenericResult::ManyCursor(nodes) => nodes.into_iter().map(node_of).collect(),
            computed => {
                let (values, control) = computed
                    .collect_owned_with_escape::<YqSemantics>()
                    .unwrap_or_else(|e| (Vec::new(), Some(jq::Control::Error(e))));
                // As for the printed results: an error or a `break` leaves nothing of the
                // document, and a `halt` keeps what came before it.
                match control {
                    None => values.iter().map(|value| of_value(value, 0)).collect(),
                    Some(jq::Control::Halt(code)) => {
                        sink.request_halt(code);
                        values.iter().map(|value| of_value(value, 0)).collect()
                    }
                    Some(jq::Control::Error(e)) => Err(e),
                    Some(jq::Control::Break(label)) => {
                        sink.report_break(DiagStyle::Yq, &label, &no_location());
                        return Ok(Vec::new());
                    }
                }
            }
        };
        match results {
            Ok(results) => described.extend(results),
            Err(e) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                return Ok(Vec::new());
            }
        }
        if sink.halted().is_some() {
            break;
        }
    }
    Ok(described)
}

/// Whether `expr` can change a node: an assignment, a deletion, a builtin that rewrites in place,
/// or `eval`, whose program is not known here.
fn writes(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Assign { .. }
                | Expr::Update { .. }
                | Expr::CompoundAssign { .. }
                | Expr::AlternativeAssign { .. }
                | Expr::MetaAssign { .. }
                | Expr::Builtin(
                    Builtin::Del(_)
                        | Builtin::SetPath(..)
                        | Builtin::DelPaths(_)
                        | Builtin::SortKeys(_)
                        | Builtin::Explode
                        | Builtin::EvalExpr(..)
                )
        )
    })
}

/// The description of a document node.
fn of_node<W: AsRef<[u64]> + Clone>(
    node: YamlCursor<'_, W>,
    depth: usize,
) -> Result<ResultWithComments, EvalError> {
    check_nesting_depth(depth)?;
    let mut info = NodeInfo {
        anchor: node.anchor().unwrap_or_default().to_string(),
        // Without the file's header, which yq sets aside before it parses.
        head_comment: DocumentCursor::head_comment_yq_raw(&node).join("\n"),
        line_comment: DocumentCursor::line_comment_raw(&node).unwrap_or_default(),
        foot_comment: DocumentCursor::foot_comment_raw(&node).join("\n"),
        line: DocumentCursor::line(&node),
        column: DocumentCursor::column(&node),
        ..NodeInfo::default()
    };
    if let Some(name) = node.alias() {
        info.kind = "AliasNode";
        info.value = name.to_string();
        return Ok(info.into_result());
    }
    let shape = match node.style() {
        "double" => Some("DoubleQuotedStyle"),
        "single" => Some("SingleQuotedStyle"),
        "literal" => Some("LiteralStyle"),
        "folded" => Some("FoldedStyle"),
        "flow" => Some("FlowStyle"),
        _ => None,
    };
    let tagged = node.explicit_tag().is_some().then_some("TaggedStyle");
    if !PLAIN_STYLES.load(Ordering::Relaxed) {
        info.style = tagged
            .into_iter()
            .chain(shape)
            .collect::<Vec<_>>()
            .join(",");
    }
    info.tag = match eval_with_cursor_using::<YqSemantics, _>(&Expr::Builtin(Builtin::Tag), node)
        .into_owned::<YqSemantics>()?
    {
        Some(OwnedValue::String(tag)) => tag.to_string(),
        _ => String::new(),
    };
    match node.value() {
        YamlValue::Sequence(mut items) => {
            info.kind = "SequenceNode";
            while let Some((item, rest)) = items.uncons_resolved_cursor() {
                info.content.push(of_node(item, depth + 1)?);
                items = rest;
            }
        }
        // The entries as written: a `<<` is the key it is spelled as, not the mapping it merges.
        YamlValue::Mapping(_) => {
            info.kind = "MappingNode";
            let mut child = node.first_child();
            let mut is_key = true;
            while let Some(entry) = child {
                let described = if is_key { key_node(entry) } else { entry };
                info.content.push(of_node(described, depth + 1)?);
                child = entry.next_sibling();
                is_key = !is_key;
            }
        }
        scalar => {
            info.kind = "ScalarNode";
            if let YamlValue::String(text) = scalar {
                info.value = text
                    .as_str()
                    .map_err(|e| EvalError::new(e.to_string()))?
                    .to_string();
                // yq reads a JSON number and holds its own spelling of it (`1.50` is `1.5`), which
                // is what the printer writes.
                if DocumentCursor::canonicalize_numbers(&node)
                    && matches!(info.tag.as_str(), "!!int" | "!!float")
                {
                    let mut printed = String::new();
                    node.stream_yaml(&mut printed, IndentSpec::for_yaml(4, false), false)
                        .map_err(|_| EvalError::new("failed to print a number".to_string()))?;
                    info.value = printed.trim_end().to_string();
                }
                // go-yaml reads a plain `<<` as the merge tag wherever it is written.
                if info.value == "<<" && node.style().is_empty() && node.explicit_tag().is_none() {
                    info.tag = "!!merge".to_string();
                }
            }
        }
    }
    Ok(info.into_result())
}

/// The node of a mapping's key. The index holds a key that is itself a collection (`? [1, 2]`)
/// inside a wrapper that starts where it does and has no other child.
fn key_node<W: AsRef<[u64]> + Clone>(key: YamlCursor<'_, W>) -> YamlCursor<'_, W> {
    match key.first_child() {
        Some(inner)
            if inner.next_sibling().is_none()
                && inner.text_position() == key.text_position()
                && matches!(
                    inner.value(),
                    YamlValue::Mapping(_) | YamlValue::Sequence(_)
                ) =>
        {
            inner
        }
        _ => key,
    }
}

/// The description of a value the filter built, which has no node to read.
fn of_value(value: &OwnedValue, depth: usize) -> Result<ResultWithComments, EvalError> {
    check_nesting_depth(depth)?;
    let mut info = NodeInfo::default();
    match value {
        OwnedValue::Array(elements) => {
            info.kind = "SequenceNode";
            info.tag = "!!seq".to_string();
            for element in elements {
                info.content.push(of_value(element, depth + 1)?);
            }
        }
        OwnedValue::Object(fields) => {
            info.kind = "MappingNode";
            info.tag = "!!map".to_string();
            for (key, field) in fields {
                let key = OwnedValue::string(key.clone());
                info.content.push(of_value(&key, depth + 1)?);
                info.content.push(of_value(field, depth + 1)?);
            }
        }
        OwnedValue::String(text) => {
            info.kind = "ScalarNode";
            info.tag = "!!str".to_string();
            info.value = text.to_string();
        }
        // A number, boolean or null: the text it is printed as, and the tag that text reads as.
        _ => {
            info.kind = "ScalarNode";
            info.value = evaluate_input_quiet(value, &Expr::Builtin(Builtin::ToString))
                .and_then(|mut answers| answers.pop())
                .and_then(|text| match text {
                    OwnedValue::String(text) => Some(text.to_string()),
                    _ => None,
                })
                .unwrap_or_default();
            info.tag = go_yaml_resolved_tag(&info.value).to_string();
        }
    }
    Ok(info.into_result())
}
