//! yq's `text | from_yaml | EDIT | to_yaml` writes no line break at the end where `text` has none
//! (#10132). Its encoders end a text with one, and take it away again for a node that the same pipe
//! decoded from a text without one.
//!
//! yq looks the node up by its path, so only stages that answer the decoded node, changed or not,
//! may stand between the two; behind any other stage the line break stays. The pair is read as
//! `. as $text | from_yaml | EDIT | to_yaml | CHOMP`, with `CHOMP` ([`chomp`]) asking `$text`.
//!
//! Only a decoder that reads a node below the document's root is rewritten. yq does not take the line
//! break away where the first stage of the program decodes the document itself, and `.` at the root
//! is every document of an `--eval-all`.

use super::*;
use crate::jq::eval::unwrap_paren;

/// The variable that holds the decoded text. No program can spell it.
const TEXT_VAR: &str = "%decoded text";

/// Whether `stage` decodes a text in place (yq's decode operator).
fn is_decoder(stage: &Expr) -> bool {
    match stage {
        Expr::Builtin(Builtin::FromYaml | Builtin::FromJson)
        | Expr::Format(FormatType::Base64d | FormatType::Urid) => true,
        Expr::Builtin(Builtin::TextCodec(codec)) => !matches!(codec, TextCodec::ToXml(_)),
        _ => false,
    }
}

/// Whether `stage` encodes a node to a text that ends with a line break (`to_json(0)` adds none).
fn is_encoder(stage: &Expr) -> bool {
    matches!(
        stage,
        Expr::Format(
            FormatType::Yaml | FormatType::YqYaml(_) | FormatType::YqJson(1..) | FormatType::Props
        ) | Expr::Builtin(Builtin::ToJson | Builtin::TextCodec(TextCodec::ToXml(_)))
    )
}

/// Whether what `stage` answers is at the path of its input in yq, whatever the input is.
fn keeps_path(stage: &Expr) -> bool {
    match stage {
        Expr::Identity
        | Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::MetaAssign { .. } => true,
        Expr::Paren(inner) => keeps_path(inner),
        Expr::Pipe(stages) => stages.iter().all(keeps_path),
        // yq computes on a copy of the left operand.
        Expr::Arithmetic { left, .. } => keeps_path(left),
        Expr::Builtin(builtin) => matches!(
            builtin,
            Builtin::Del(_)
                | Builtin::Select(_)
                | Builtin::SortKeys(_)
                | Builtin::Pick(_)
                | Builtin::Omit(_)
                | Builtin::MapValues(_)
                | Builtin::ToEntries
                | Builtin::Sort
                | Builtin::SortBy(_)
                | Builtin::Reverse
                | Builtin::Unique
                | Builtin::UniqueBy(_)
                | Builtin::Flatten
                | Builtin::FlattenDepth(_)
                | Builtin::Length
        ),
        _ => false,
    }
}

/// How many of `stages`, which start with a decoder, lead up to the last encoder of its node; 0
/// with none. A stage with a decoder of its own may replace what yq noted for the node, and a
/// `document_index` in the body of a binding is not the one an `--eval-all` assignment reads.
fn reencoded_len(stages: &[Expr]) -> usize {
    let mut stops = |e: &Expr| is_decoder(e) || matches!(e, Expr::Builtin(Builtin::DocumentIndex));
    let mut len = 0;
    for (at, stage) in stages.iter().enumerate().skip(1) {
        if is_encoder(unwrap_paren(stage)) {
            len = at + 1;
        } else if !keeps_path(stage) || any_subexpr(stage, &mut stops) {
            break;
        }
    }
    len
}

/// `if ($text | tostring | endswith("\n")) or endswith("\n\n") or . == "\n" then . else
/// rtrimstr("\n") end`: yq keeps a text that ends with several line breaks, or is only one. Not
/// `length`, which reads an alias as its name and so has an update run again at each alias (#8519).
fn chomp() -> Expr {
    let text = |text: &str| Box::new(Expr::Literal(Literal::String(text.into())));
    let ends_with = |end: &str| Expr::Builtin(Builtin::Endswith(text(end)));
    let source_ends = Expr::pipe(vec![
        Expr::Var(TEXT_VAR.to_string()),
        Expr::Builtin(Builtin::ToString),
        ends_with("\n"),
    ]);
    let only_break = Expr::Compare {
        op: CompareOp::Eq,
        left: Box::new(Expr::Identity),
        right: text("\n"),
    };
    Expr::If {
        cond: Box::new(Expr::Or(
            Box::new(source_ends),
            Box::new(Expr::Or(Box::new(ends_with("\n\n")), Box::new(only_break))),
        )),
        then_branch: Box::new(Expr::Identity),
        else_branch: Box::new(Expr::Builtin(Builtin::Rtrimstr(text("\n")))),
    }
}

/// Whether `stage` answers only nodes below the document's root, where `below` tells that of its
/// input.
fn answers_below(stage: &Expr, below: bool) -> bool {
    match stage {
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
        Expr::Paren(inner) => answers_below(inner, below),
        Expr::Pipe(stages) => stages
            .iter()
            .fold(below, |below, stage| answers_below(stage, below)),
        Expr::Comma(items) => items.iter().all(|item| answers_below(item, below)),
        _ => below && (keeps_path(stage) || is_decoder(stage) || is_encoder(stage)),
    }
}

/// The pipe `stages` with each decoder that an encoder follows read as the module says.
fn chomped(stages: &[Expr], mut below: bool) -> Expr {
    let (mut out, mut at) = (Vec::with_capacity(stages.len()), 0);
    while at < stages.len() {
        let len = if below && is_decoder(unwrap_paren(&stages[at])) {
            reencoded_len(&stages[at..])
        } else {
            0
        };
        if len == 0 {
            let mut stage = stages[at].clone();
            rewrite(&mut stage, below);
            out.push(stage);
            below = answers_below(&stages[at], below);
            at += 1;
            continue;
        }
        let mut body = Vec::with_capacity(len + 1);
        for stage in &stages[at..at + len] {
            body.push(stage.clone());
            if is_encoder(unwrap_paren(stage)) {
                body.push(chomp());
            }
        }
        out.push(Expr::Paren(Box::new(Expr::As {
            expr: Box::new(Expr::Identity),
            var: TEXT_VAR.to_string(),
            body: Box::new(Expr::pipe(body)),
        })));
        at += len;
    }
    if out.len() < stages.len() {
        Expr::pipe(out)
    } else {
        // A pipe of one stage marks a dotless bracket, which `Expr::pipe` would drop.
        Expr::Pipe(out.into())
    }
}

/// Rewrites the pipes of `expr` whose value is stored or answered as it is: not those in the path of
/// a write or a `del`, which must stay a path, nor in an operand or a condition.
fn rewrite(expr: &mut Expr, below: bool) {
    match expr {
        Expr::Paren(inner) | Expr::Array(inner) => rewrite(inner, below),
        Expr::Comma(items) => {
            for item in items {
                rewrite(item, below);
            }
        }
        Expr::Object(entries) => {
            for entry in entries {
                rewrite(&mut entry.value, below);
            }
        }
        Expr::Builtin(Builtin::Map(body) | Builtin::MapValues(body)) => rewrite(body, true),
        Expr::Assign { value, .. } => rewrite(value, below),
        Expr::Update { path, filter } => rewrite(filter, answers_below(path, below)),
        Expr::Pipe(stages) => *expr = chomped(stages, below),
        _ => {}
    }
}

/// The program `expr` with yq's rule for the line break of a text that is decoded and encoded again.
///
/// A program that ends with `to_yaml` stays as it is: the runner encodes the decoded node with its
/// own style, tags and key types there, which the value a binding's body answers has lost.
pub(super) fn yq_chomp_reencoded(mut expr: Expr) -> Expr {
    let ends_in_yaml = matches!(&expr, Expr::Pipe(stages) if matches!(
        stages.last(),
        Some(Expr::Format(FormatType::Yaml | FormatType::YqYaml(_)))
    ));
    if !ends_in_yaml && any_subexpr(&expr, &mut is_decoder) {
        rewrite(&mut expr, false);
    }
    expr
}
