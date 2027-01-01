//! yq's `text | from_yaml | EDIT | to_yaml` writes no line break at the end where `text` has none
//! (#10132). Its encoders end a text with one, and take it away again for a node that the same pipe
//! decoded from a text without one.
//!
//! yq looks the node up by its path, so only stages that answer the decoded node, changed or not,
//! may stand between the two; behind any other stage the line break stays. The pair is read as
//! `. as $text | from_yaml | EDIT | to_yaml | CHOMP`, with `CHOMP` ([`chomp`]) asking `$text`.

use super::*;
use crate::jq::eval::unwrap_paren;
use crate::jq::walk::{search_subexpr, Visit};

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

/// Whether `stage` encodes a node to a text that ends with a line break.
fn is_encoder(stage: &Expr) -> bool {
    matches!(
        stage,
        Expr::Format(
            FormatType::Yaml | FormatType::YqYaml(_) | FormatType::YqJson(_) | FormatType::Props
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
/// with none. A stage with a decoder of its own may replace what yq noted for the node.
fn reencoded_len(stages: &[Expr]) -> usize {
    let mut len = 0;
    for (at, stage) in stages.iter().enumerate().skip(1) {
        if is_encoder(unwrap_paren(stage)) {
            len = at + 1;
        } else if !keeps_path(stage) || any_subexpr(stage, &mut is_decoder) {
            break;
        }
    }
    len
}

/// `if ($text | tostring | endswith("\n")) or endswith("\n\n") or length < 2 then . else
/// rtrimstr("\n") end`: yq keeps a text that ends with several line breaks, or is only one.
fn chomp() -> Expr {
    let text = |text: &str| Box::new(Expr::Literal(Literal::String(text.into())));
    let ends_with = |end: &str| Expr::Builtin(Builtin::Endswith(text(end)));
    let source_ends = Expr::pipe(vec![
        Expr::Var(TEXT_VAR.to_string()),
        Expr::Builtin(Builtin::ToString),
        ends_with("\n"),
    ]);
    let short = Expr::Compare {
        op: CompareOp::Lt,
        left: Box::new(Expr::Builtin(Builtin::Length)),
        right: Box::new(Expr::Literal(Literal::Int(2))),
    };
    Expr::If {
        cond: Box::new(Expr::Or(
            Box::new(source_ends),
            Box::new(Expr::Or(Box::new(ends_with("\n\n")), Box::new(short))),
        )),
        then_branch: Box::new(Expr::Identity),
        else_branch: Box::new(Expr::Builtin(Builtin::Rtrimstr(text("\n")))),
    }
}

/// `stages` with each decoder from index `from` on that an encoder follows read as the module says.
fn chomped(stages: Vec<Expr>, from: usize) -> Expr {
    let (mut out, mut at, mut found) = (Vec::with_capacity(stages.len()), 0, false);
    while at < stages.len() {
        let len = if at >= from && is_decoder(unwrap_paren(&stages[at])) {
            reencoded_len(&stages[at..])
        } else {
            0
        };
        if len == 0 {
            out.push(stages[at].clone());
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
        found = true;
    }
    if found {
        Expr::pipe(out)
    } else {
        // A pipe of one stage marks a dotless bracket, which `Expr::pipe` would drop.
        Expr::Pipe(stages.into())
    }
}

/// `expr`, which no top-level pipe starts with, with every pipe in it [`chomped`].
fn rewritten(expr: &Expr) -> Expr {
    match map_subexprs(expr, &mut rewritten) {
        Expr::Pipe(stages) => chomped(stages.to_vec(), 0),
        other => other,
    }
}

/// [`rewritten`] for the program itself: yq forgets what the first stage of the program decoded
/// (`from_yaml | to_yaml` over a string document keeps the line break, `. | from_yaml | to_yaml`
/// does not).
fn rewritten_program(expr: &Expr) -> Expr {
    match expr {
        Expr::Paren(inner) => Expr::Paren(Box::new(rewritten_program(inner))),
        Expr::Comma(items) => Expr::Comma(items.iter().map(rewritten_program).collect()),
        Expr::Pipe(stages) => {
            let stages = stages.iter().enumerate().map(|(at, stage)| match at {
                0 => rewritten_program(stage),
                _ => rewritten(stage),
            });
            chomped(stages.collect(), 1)
        }
        _ => rewritten(expr),
    }
}

/// The program `expr` with yq's rule for the line break of a text that is decoded and encoded again.
///
/// A mapping key has a path of its own that decoding it does not keep, so a program that may hand
/// one to a decoder (`key`, and `...` but for a write of a literal to all it names) stays as it is.
pub(super) fn yq_chomp_reencoded(expr: Expr) -> Expr {
    let (mut decodes, mut encodes) = (false, false);
    let names_keys = search_subexpr(&expr, &mut |e: &Expr| {
        decodes |= is_decoder(e);
        encodes |= is_encoder(e);
        match e {
            Expr::Builtin(Builtin::Key) | Expr::RecursiveDescentWithKeys => Visit::Found,
            Expr::MetaAssign { target, value, .. }
                if matches!(unwrap_paren(target), Expr::RecursiveDescentWithKeys)
                    && matches!(unwrap_paren(value), Expr::Literal(_)) =>
            {
                Visit::Skip
            }
            _ => Visit::Descend,
        }
    });
    if names_keys || !decodes || !encodes {
        return expr;
    }
    rewritten_program(&expr)
}
