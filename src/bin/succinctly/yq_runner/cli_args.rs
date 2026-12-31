//! Resolving command-line arguments: variables, subcommand, expression and input files.

use super::*;

/// Parse a `--argjson` value into an `OwnedValue`.
///
/// #2052: validated by [`validate::validate_jq_lenient`] -- this crate's own
/// RFC 8259 validator in jq's accept-set -- then materialized through the
/// *same* `JsonIndex` + `to_owned_canonicalizing_numbers_at_depth` pair
/// `parse_input`'s own `--input-format json` arm uses. Before that it was
/// `serde_json::from_str` with a retry against `jq_runner`'s text-rewriting
/// normalizer chain; see `jq_runner::parse_json_value` for why the chain
/// went away.
///
/// Materializing the way yq's own JSON input already does, rather than
/// through `serde_json::Value`, is what keeps this function's #978
/// convention intact now that the normalized copy it used to reparse no
/// longer exists: `--argjson` still discards a number literal's source
/// spelling (`1.500` -> `1.5`, `1.0` -> `1`) exactly as `-p json` does, and
/// still does *not* preserve it the way `succinctly jq`'s own `--argjson`
/// does (#1058 fixed fidelity for jq mode deliberately, not for yq -- real
/// mikefarah/yq has no `--argjson` flag at all, so there is no oracle to
/// match on fidelity, and yq's `--input-format json` path discards it on
/// purpose). It also brings the stray-comma rejection that materializer
/// already carries (`[1,]`, `[,]`, #2262/#2781) to this flag for free,
/// where `serde_json` was previously the only thing refusing them.
///
/// A magnitude-overflowing literal (`--argjson x 1e400`) stays rejected,
/// which `serde_json`'s own "number out of range" used to provide for free
/// and [`has_non_finite_number`] now provides deliberately. **This is the
/// half of #2052 where the two modes part company** (ADR-0018 rule 2 -- the
/// mode decides): jq 1.7.1 accepts `1e400` as `1E+400`, so jq mode now does
/// too, but real yq's own JSON input path refuses it
/// (`printf '{"a":1e400}' | yq -p json '.a'` is
/// `strconv.ParseFloat: parsing "1e400": value out of range`, v4.53.3), and
/// this materializer has nowhere to put an infinity: YAML output would
/// render `.inf` -- which real yq then cannot read back
/// (`yq -o=json` on `.inf` is `strconv.ParseFloat: parsing ".inf": invalid
/// syntax`) -- and `-o=json` printed a silent `null` until #6867, exactly the
/// outcome #1095 added the serde gate to prevent.
fn parse_json_value(s: &str) -> Result<OwnedValue> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(OwnedValue::Null);
    }
    // A bare trailing dot (`5.`) is read, as the `-p json` reader reads it (#6063).
    validate::Validator::new(s.as_bytes())
        .jq_lenient()
        .validate()
        .map_err(|e| anyhow::anyhow!("invalid JSON: {s}: {e}"))?;
    let index = JsonIndex::build(s.as_bytes());
    let cursor = index.root(s.as_bytes());
    let value = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
        .map_err(|e| anyhow::anyhow!("invalid JSON: {s}: {e}"))?;
    if has_non_finite_number(&value) {
        return Err(anyhow::anyhow!("invalid JSON: {s}: number out of range"));
    }
    Ok(value)
}

/// Whether `value` holds a number too large for `f64` to represent, at any
/// depth (#2052).
///
/// The acceptance half of `parse_json_value`'s overflow rule above: an
/// `f64` that came from a literal is non-finite only if that literal
/// overflowed. jq's own non-finite spellings (`nan`, `NaN5`, `Infinity`,
/// `-inf`), which the shared lenient validator admits since #2877, never
/// get this far -- `to_owned_canonicalizing_numbers_at_depth` refuses them
/// at the arm they reach, so this stays the overflow check it was. A
/// leading `+` (`+1`) is finite and *is* admitted, consistent with the
/// `007`/`.5` this flag already takes under #2052's `-p json` mirroring
/// convention; real yq has no `--argjson` at all, so there is no oracle
/// either way. Checked over the materialized value rather than the source
/// text because the overflow is a property of the conversion, not of the
/// spelling -- `1e400`, `-1e400` and `1e400000000000` are all different
/// texts and one outcome.
fn has_non_finite_number(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Float(f) => !f.is_finite(),
        OwnedValue::Array(items) => items.iter().any(has_non_finite_number),
        OwnedValue::Object(map) => map.values().any(has_non_finite_number),
        _ => false,
    }
}

/// Parse variables from command line arguments.
pub(super) fn parse_variables(args: &YqCommand) -> Result<EvalContext> {
    let mut context = EvalContext::default();

    // Process --arg (string values)
    for chunk in args.arg.chunks(2) {
        if chunk.len() == 2 {
            let name = chunk[0].clone();
            let value = OwnedValue::String(chunk[1].clone().into());
            context.named.insert(name, value);
        }
    }

    // Process --argjson (JSON values)
    for chunk in args.argjson.chunks(2) {
        if chunk.len() == 2 {
            let name = chunk[0].clone();
            let value = parse_json_value(&chunk[1])
                .with_context(|| format!("invalid JSON for --argjson {name}"))?;
            context.named.insert(name, value);
        }
    }

    Ok(context)
}

/// Build the `$ARGS` special variable (`{named, positional}`), mirroring
/// `jq_runner::build_args_var`.
///
/// yq has no positional-argument flags (`--args`/`--jsonargs`), so `positional`
/// is always an empty array; `named` carries the `--arg`/`--argjson` values.
pub(super) fn build_args_var(context: &EvalContext) -> OwnedValue {
    let mut args_obj = IndexMap::new();
    args_obj.insert(
        "named".to_string(),
        OwnedValue::Object(context.named.clone().into()),
    );
    args_obj.insert("positional".to_string(), OwnedValue::array());
    OwnedValue::Object(args_obj.into())
}

/// Whether `expr` mentions the `split_doc` builtin anywhere.
///
/// Decides whether output uses per-result document separators.
///
/// Was 199 lines of hand-written traversal, exhaustive over `Expr` but ending
/// its inner `Builtin` match in `_ => false` -- so twelve sub-expression-
/// carrying builtins were treated as leaves and `split_doc` hidden inside one
/// of them went unreported. `jq::walk::builtin_kids` has no wildcard arm, so
/// that class of miss is now a compile error rather than a silent wrong
/// answer (#1309).
pub(super) fn contains_split_doc(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::SplitDoc))
}

/// yq's `eval` (`e`) and `eval-all` (`ea`) subcommands (#7040).
///
/// cobra takes the first positional argument as the subcommand when it names one, wherever the
/// flags stand around it (`yq -n e 1`, `yq e -n 2`), and only the first (`yq .a e d.yaml` reads
/// `e` as a file). `eval` is the root command's own behaviour, so the word is dropped; `eval-all`
/// also evaluates once over every document, as `--eval-all` does. The word is case-sensitive.
pub(super) fn resolve_subcommand(args: &mut YqCommand) {
    let all_at_once = match args.filter.as_deref() {
        Some("e" | "eval") => false,
        Some("ea" | "eval-all") => true,
        _ => return,
    };
    args.eval_all |= all_at_once;
    // The next positional is the expression, or the first file when there is none to take.
    args.filter = (!args.files.is_empty()).then(|| args.files.remove(0));
}

/// Whether yq reads `path` as a file when it decides what its first positional argument is: it
/// exists (a symlink is followed) and is not a directory (`maybeFile`, `cmd/utils.go`).
fn names_a_file(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| !meta.is_dir())
}

/// yq's `processArgs` (#7027): which positional arguments are the expression and which are files.
///
/// With neither `--expression` nor `--from-file`, the first positional is looked up on the file
/// system, because yq lets the expression be left out:
///
/// - a name that ends in `.yq` and is a file holds the expression (`yq x.yq d.yaml`);
/// - `-` and any other file are inputs, and the expression is `.` (`yq d.yaml`);
/// - anything else, including a directory, is the expression.
///
/// An empty `--expression` is no `--expression`, as in yq.
pub(super) fn resolve_positionals(args: &mut YqCommand) {
    if args.expression.as_deref() == Some("") {
        args.expression = None;
    }
    if args.from_file.is_some() || args.expression.is_some() {
        return;
    }
    let Some(first) = args.filter.clone() else {
        return;
    };
    if first.ends_with(".yq") && names_a_file(&first) {
        // The rest are inputs: `from_file` makes the next positional the first of them.
        args.from_file = Some(std::path::PathBuf::from(first));
        args.filter = (!args.files.is_empty()).then(|| args.files.remove(0));
    } else if first == "-" || names_a_file(&first) {
        // An empty expression is `.`, and every positional is a file.
        args.expression = Some(String::new());
    }
}

/// Get input files from arguments.
pub(super) fn get_input_files(args: &YqCommand) -> Vec<String> {
    // When --from-file is used, the 'filter' field becomes the first input file
    // because the filter comes from a file instead of command line
    let mut files = Vec::new();

    if args.from_file.is_some() || args.expression.is_some() {
        // When --from-file or --expression (#7025) is used, the first positional arg (if any) is an
        // input file
        if let Some(ref first_file) = args.filter {
            files.push(first_file.clone());
        }
    }

    // Add remaining files
    files.extend(args.files.iter().cloned());

    files
}

/// The text of the filter: `--from-file`, else `--expression`, else the filter positional, else `.`.
pub(super) fn filter_text(args: &YqCommand) -> Result<String> {
    let filter_str = if let Some(ref path) = args.from_file {
        // yq reads the file with every CRLF turned into LF (even inside a string literal) and
        // nothing else touched: a lone CR stays and is refused as whitespace (#5616).
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read filter file: {}", path.display()))?;
        if text.contains('\r') {
            text.replace("\r\n", "\n")
        } else {
            text
        }
    } else if let Some(ref expression) = args.expression {
        // #7025: `--expression` is the filter, and an empty one is the identity, as in yq.
        if expression.is_empty() {
            ".".to_string()
        } else {
            expression.clone()
        }
    } else {
        args.filter.clone().unwrap_or_else(|| ".".to_string())
    };
    Ok(filter_str)
}

/// Refuses the flags that cannot be given together. The first conflict found is the one reported.
/// Reads `--null-input` as given, so it runs before [`run_yq_inner`] clears it.
pub(super) fn refuse_conflicting_flags(
    args: &YqCommand,
    string_format: Option<TranscodedInput>,
) -> Result<()> {
    // Validate flag compatibility
    if args.document.is_some() && args.raw_input {
        anyhow::bail!("--doc and --raw-input are incompatible");
    }

    if args.front_matter.is_some() {
        if args.document.is_some() {
            anyhow::bail!("--front-matter and --doc are incompatible");
        }
        if args.null_input {
            anyhow::bail!("--front-matter and --null-input are incompatible");
        }
        if args.raw_input {
            anyhow::bail!("--front-matter and --raw-input are incompatible");
        }
        if args.input_format == InputFormat::Json || string_format.is_some() {
            // Front matter is YAML by definition (the `---`-fenced header),
            // so `apply_front_matter` always forces `InputFormat::Yaml` once
            // a mode is set -- reject an explicit, contradictory
            // `--input-format json` instead of silently overriding it. A
            // transcoded format is read as JSON or YAML by now and is named as given (#6925).
            let given = string_format.map_or("json", TranscodedInput::name);
            anyhow::bail!("--front-matter and --input-format {given} are incompatible");
        }
        if args.front_matter == Some(FrontMatterMode::Extract) && args.inplace {
            // `extract` never captures a body to reattach (only `process`
            // does, see `apply_front_matter`), so `--inplace` would
            // overwrite the file with just the transformed front matter,
            // silently discarding everything after the closing fence.
            anyhow::bail!(
                "--front-matter=extract and --inplace are incompatible (would discard the file's body); use --front-matter=process instead"
            );
        }
        if args.front_matter == Some(FrontMatterMode::Process) && args.slurp {
            anyhow::bail!("--front-matter=process and --slurp are incompatible");
        }
    }

    if args.split_exp.is_some() {
        if args.slurp {
            anyhow::bail!("--split-exp and --slurp are incompatible");
        }
        if args.inplace {
            anyhow::bail!("--split-exp and --inplace are incompatible");
        }
        if args.raw_input {
            anyhow::bail!("--split-exp with --raw-input is not yet supported");
        }
        if args.front_matter.is_some() {
            anyhow::bail!("--split-exp and --front-matter are incompatible");
        }
    }

    if args.eval_all && args.inplace {
        // #7042: yq reads `-` as stdin, which has no file to write back to; refused before anything
        // is read, as the other `-i` routes do (#4367).
        if get_input_files(args)
            .iter()
            .any(|file| is_stdin_file_argument(Path::new(file)))
        {
            anyhow::bail!(
                "write in place flag only applicable when giving an expression and at least one file"
            );
        }
    }
    if args.eval_all {
        if args.slurp {
            anyhow::bail!(
                "--eval-all and --slurp are incompatible: both combine inputs into a single evaluation"
            );
        }
        if args.raw_input {
            anyhow::bail!("--eval-all and --raw-input are incompatible");
        }
        if args.front_matter.is_some() {
            anyhow::bail!("--eval-all and --front-matter are incompatible");
        }
    }

    Ok(())
}

/// Refuses what `-o hcl` does not write yet (#7245): its encoder needs the style of every node, so it
/// reads YAML and JSON documents, through a filter that hands on their nodes as they are.
pub(super) fn refuse_hcl_run(
    args: &YqCommand,
    string_format: Option<TranscodedInput>,
    filter: &Expr,
) -> Result<()> {
    let rebuilds = args.eval_all || args.slurp || args.raw_input || args.split_exp.is_some();
    let restyles = args.pretty_print || args.sort_keys || args.front_matter.is_some();
    if rebuilds || restyles || string_format.is_some() || !is_pure_navigation(filter) {
        anyhow::bail!(
            "-o hcl supports only YAML and JSON input, a filter that navigates (`.`, `.a`, `.[0]`, \
             `.[]`), and none of --eval-all, --slurp, --raw-input, --split-exp, --front-matter, \
             --prettyPrint and --sort-keys yet (#7245)"
        );
    }
    Ok(())
}

/// Collapse a top-level `Partial(prefix, Error|Break)` into a bare
/// `Error`/`Break`, discarding `prefix`. Real yq streams nothing before a
/// top-level error/break (#2392) — `evaluate_yaml_cursor` and
/// `query_result_to_owned_values` apply the identical rule by merging into
/// their existing `Error`/`Break` match arms directly, but the M2 streaming
/// path (`stream_cursor!` below) has no match statement to merge into, so
/// this collapses the result before it reaches `produces_output()`/
/// `stream_yaml`/`stream_json`. `Halt` keeps its prefix (jq's own `halt`
/// contract, #791/#1897) and passes through unchanged.
pub(super) fn discard_yq_partial_prefix<V: DocumentValue>(
    result: GenericResult<V>,
) -> GenericResult<V> {
    match result {
        GenericResult::Partial(_, jq::Control::Error(e)) => GenericResult::Error(e),
        GenericResult::Partial(_, jq::Control::Break(label)) => GenericResult::Break(label),
        other => other,
    }
}
