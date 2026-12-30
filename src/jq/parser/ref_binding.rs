//! yq's `PATH ref $x | BODY` (#7069): a binding of `$x` to the node itself, where `as` binds a copy.
//!
//! While nothing moves or replaces that node, `$x` is another way to write `PATH`, so the filter is
//! read again with `PATH` in place of each `$x` (`.a.b ref $x | $x = 1` is `.a.b = 1`). yq answers
//! the two spellings alike. They part ways where `PATH` is not in the document: yq then binds a
//! node no document holds, and drops most writes to it. A `select` in front of the body raises an
//! error unless the parent `has` the last step, which is also false where the parent is an alias or
//! gets the key from a `<<` merge; yq writes to those. A body this does not cover is refused.

use super::*;

/// What the filter raises where the parent does not `has` the last step of the path.
const NODE_NOT_THERE: &str =
    "`ref` to a node its parent does not hold itself (a missing one, or one reached through an alias or a `<<` merge) is not supported (#7069)";

/// What a stage of the body does to the binding.
enum Role {
    /// Writes to the bound node, or below it: `$x` still stands for `PATH`.
    Keeps,
    /// Deletes the bound node, or writes elsewhere: `$x` may no longer stand for `PATH`.
    Ends,
    /// Reads a node, which is the answer of the filter: no stage follows.
    Answers,
}

/// `step` where it names one member or every member, and nothing else.
fn plain_step(step: &Expr) -> Option<&Expr> {
    let step = step.yq_dotless_bracket().unwrap_or(step);
    match step {
        // What a `<<` key names depends on the merge it makes.
        Expr::Field(name) => (name != "<<").then_some(step),
        Expr::Index { idx, key: None } => (*idx >= 0).then_some(step),
        Expr::Iterate => Some(step),
        _ => None,
    }
}

/// The steps of a path that names one node (`.a.b[0]`).
fn static_steps(path: &Expr) -> Option<Vec<&Expr>> {
    let one = |step| plain_step(step).filter(|step| !matches!(step, Expr::Iterate));
    match path {
        Expr::Pipe(stages) => stages.iter().map(one).collect(),
        step => Some(vec![one(step)?]),
    }
}

/// The steps below `$var` in `$var`, `$var.k`, `$var[0]` or `$var[]`.
fn steps_below<'e>(path: &'e Expr, var: &str) -> Option<Vec<&'e Expr>> {
    let is_var = |expr: &Expr| matches!(expr, Expr::Var(name) if name == var);
    match path {
        Expr::Pipe(stages) => {
            let (head, steps) = stages.split_first()?;
            is_var(head).then(|| steps.iter().map(plain_step).collect())?
        }
        head => is_var(head).then(Vec::new),
    }
}

/// Whether `value` reads no node, or is the written node `path` with a literal added to it. A copy
/// of another node takes its comment and style along, which the `select` in front would lose.
fn is_settled_value(value: &Expr, path: &Expr) -> bool {
    match value {
        Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Sub | ArithOp::Mul(_),
            left,
            right,
            ..
        } => **left == *path && is_plain_literal(right),
        value => is_plain_literal(value),
    }
}

/// What `stage`, which names `$var` `uses` times, does; `None` for a stage that is not covered.
fn role_of(stage: &Expr, var: &str, uses: usize) -> Option<Role> {
    let written = |path: &Expr| {
        if steps_below(path, var).is_some() {
            Some(Role::Keeps)
        } else {
            static_steps(path).map(|_| Role::Ends)
        }
    };
    match stage {
        Expr::Assign { path, value } => written(path).filter(|_| is_settled_value(value, path)),
        Expr::CompoundAssign {
            op: AssignOp::Add | AssignOp::Sub | AssignOp::Mul(_),
            path,
            value,
        } => written(path).filter(|_| is_plain_literal(value)),
        Expr::Update { path, .. } => written(path).filter(|role| {
            // The body of the update names no `$x`: that would be read from the node it runs on.
            uses == usize::from(matches!(role, Role::Keeps))
        }),
        Expr::MetaAssign {
            target,
            slot,
            value,
            is_update: false,
        } => {
            let covered = !matches!(slot, MetaSlot::KeyName | MetaSlot::Explode);
            steps_below(target, var)
                .filter(|_| covered && is_plain_literal(value))
                .map(|_| Role::Keeps)
        }
        Expr::Builtin(Builtin::Del(path)) => {
            let steps = steps_below(path, var)?;
            if steps.is_empty() {
                Some(Role::Ends)
            } else {
                let one = !steps.iter().any(|step| matches!(step, Expr::Iterate));
                one.then_some(Role::Keeps)
            }
        }
        read => steps_below(read, var)
            .or_else(|| static_steps(read))
            .map(|_| Role::Answers),
    }
}

/// `name` as a yq string, or `None` where it needs an escape.
fn quoted(name: &str) -> Option<String> {
    let plain = |c: char| c != '"' && c != '\\' && !c.is_control();
    name.chars().all(plain).then(|| format!("\"{name}\""))
}

/// The key of `step` as `has(...)` and a bracket take it.
fn key_text(step: &Expr) -> Option<String> {
    match step {
        Expr::Field(name) => quoted(name),
        Expr::Index { idx, .. } => Some(idx.to_string()),
        _ => None,
    }
}

/// `steps` as the text of a path; empty for no steps.
fn path_text(steps: &[&Expr]) -> Option<String> {
    let mut text = String::new();
    for step in steps {
        match step {
            Expr::Field(name)
                if name.starts_with(is_ident_start_char)
                    && name.chars().all(is_ident_continue_char) =>
            {
                text.push('.');
                text.push_str(name);
            }
            step => {
                text.push_str(if text.is_empty() { ".[" } else { "[" });
                text.push_str(&key_text(step)?);
                text.push(']');
            }
        }
    }
    Some(text)
}

/// The stage that raises [`NODE_NOT_THERE`] unless the parent of the node at `steps` holds it.
fn presence_check(steps: &[&Expr]) -> Option<String> {
    let (last, parent) = steps.split_last()?;
    let mut parent = path_text(parent)?;
    if !parent.is_empty() {
        parent.push_str(" | ");
    }
    let key = key_text(last)?;
    Some(format!(
        "select({parent}has({key}) or error(\"{NODE_NOT_THERE}\")) | "
    ))
}

impl Parser<'_> {
    /// The rest of `node ref $x | BODY`, with the cursor on the `ref`. Out of line and cold, so that
    /// [`Self::parse_binding`], which sits in the grammar's recursion, keeps its frame.
    #[cold]
    #[inline(never)]
    pub(super) fn parse_ref_binding(&mut self, node: &Expr) -> Result<Expr, ParseError> {
        let at = self.pos;
        let refused = |what: &str| ParseError::new(format!("{what} is not supported (#7069)"), at);
        let steps = static_steps(node)
            .ok_or_else(|| refused("`ref` after anything but a path to one node"))?;
        if !self.begins_with(node) {
            return Err(refused("`ref` in a part of a filter"));
        }
        let spelled = path_text(&steps).zip(presence_check(&steps));
        let (path, mut text) =
            spelled.ok_or_else(|| refused("`ref` to a key that needs an escape"))?;

        self.consume_keyword("ref");
        self.skip_ws();
        if self.peek() != Some('$') {
            return Err(ParseError::new("expected a variable after 'ref'", self.pos));
        }
        self.next();
        let var = self.parse_variable_name()?;
        self.skip_ws();
        if self.peek() != Some('|') || self.peek_str(2) == "|=" {
            return Err(ParseError::new(YQ_AS_NEEDS_PIPE_ERROR, self.pos));
        }
        self.next();
        self.skip_ws();

        let body = self.pos;
        // The stages are read as written; `text` is what is read behind a `select`, where asked.
        let by_select = core::mem::replace(&mut self.metadata_by_select, false);
        let mut role = Role::Keeps;
        loop {
            let start = self.pos;
            let stage = self.parse_binding()?;
            let uses = self.uses_of(&var, start).len();
            role = match (role, role_of(&stage, &var, uses)) {
                (Role::Keeps, Some(next)) => next,
                (Role::Ends, Some(next)) if uses == 0 => next,
                _ => return Err(refused("this use of a `ref` variable")),
            };
            self.skip_ws();
            if self.is_eof() {
                break;
            }
            if self.peek() != Some('|') {
                return Err(refused("`ref` in a part of a filter"));
            }
            self.next();
            self.skip_ws();
        }

        self.metadata_by_select = by_select;

        let mut from = body;
        for site in self.uses_of(&var, body) {
            text.push_str(&self.input[from..site]);
            text.push_str(&path);
            from = site + 1 + var.len();
            // `$x+=1` ends the name at the `+`, where the key of `.a+=1` is `a+`.
            if !self.input[from..].starts_with(['.', '[']) {
                text.push(' ');
            }
        }
        text.push_str(&self.input[from..]);
        self.parse_in_place(&text)
            .map_err(|error| ParseError::new(error.message, at))
    }

    /// Whether the filter up to the cursor is `node` alone.
    fn begins_with(&self, node: &Expr) -> bool {
        let before = &self.input[..self.pos];
        let mut head = Parser::with_mode_and_extensions(before, self.mode, self.jq_extensions);
        head.skip_ws();
        let parsed = head.parse_expr();
        head.skip_ws();
        self.interp_depth == 0 && head.is_eof() && parsed.is_ok_and(|expr| expr == *node)
    }

    /// Where the text from `start` to the cursor names `$var`, in order.
    fn uses_of(&self, var: &str, start: usize) -> Vec<usize> {
        let mut sites: Vec<usize> = self
            .var_sites
            .iter()
            .filter(|site| site.offset >= start && site.name == var)
            .map(|site| site.offset)
            .collect();
        sites.sort_unstable();
        sites.dedup();
        sites
    }

    /// `text` parsed under the settings of this parse, as the whole filter.
    fn parse_in_place(&self, text: &str) -> Result<Expr, ParseError> {
        let mut parser = Parser::with_mode_extensions_and_extra_defs(
            text,
            self.mode,
            self.jq_extensions,
            &self.shadowable_defs,
        );
        parser.spell_tilde_keys = self.spell_tilde_keys;
        parser.metadata_by_select = self.metadata_by_select;
        parser.yq_min_max_hoists = self.yq_min_max_hoists.as_ref().map(|_| Vec::new());
        let expr = parser.parse_expr()?;
        parser.skip_ws();
        if parser.is_eof() {
            Ok(expr)
        } else {
            Err(ParseError::new("unexpected character", parser.pos))
        }
    }
}

/// Whether the yq program `expr` was written with a `ref` binding (#7069).
#[doc(hidden)]
#[must_use]
pub fn yq_binds_by_reference(expr: &Expr) -> bool {
    any_subexpr(expr, &mut |e| match e {
        Expr::Error(Some(message)) => {
            matches!(&**message, Expr::Literal(Literal::String(text)) if **text == *NODE_NOT_THERE)
        }
        _ => false,
    })
}
