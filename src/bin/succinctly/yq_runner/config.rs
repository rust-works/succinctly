//! The evaluation context and the output configuration a run builds from its flags.

use super::*;

/// Evaluation context for passing variables to the jq evaluator.
#[derive(Debug, Default)]
pub struct EvalContext {
    /// Named arguments from --arg, --argjson
    pub named: IndexMap<String, OwnedValue>,
}

/// Resolve `OutputFormat::Auto` against a concrete `InputFormat` (#1493):
/// real yq's `-o=auto` matches the input's own format -- YAML input stays
/// YAML, JSON input becomes JSON. Anything already concrete passes through
/// unchanged. `InputFormat::Auto` shouldn't reach here in practice
/// (`resolve_input_format`/`detect_format_from_path` already resolve it
/// before any source reaches this point), but it's handled the same as
/// `InputFormat::Yaml` (Yaml is the safer default of the two either way).
/// Real yq's own "nothing to match" case (`--null-input`, `--raw-input`,
/// mixed-format `--slurp`) also defaults to Yaml -- confirmed live: `yq -n
/// -p=json '{}' -o=auto` still prints YAML (with a backwards-compatibility
/// warning), not JSON, so callers with no per-source `InputFormat` of their
/// own should resolve against `InputFormat::Yaml` here too, not skip the
/// call.
pub(super) fn resolve_output_format(
    output_format: OutputFormat,
    input_format: InputFormat,
) -> OutputFormat {
    if output_format != OutputFormat::Auto {
        return output_format;
    }
    match input_format {
        InputFormat::Json => OutputFormat::Json,
        InputFormat::Yaml | InputFormat::Auto | InputFormat::Kyaml => OutputFormat::Yaml,
        // Not reached: `run_yq_inner` resolves `-o auto` and reads a string format as JSON before
        // anything asks (#6925); answered as `-o auto` would for it.
        InputFormat::Base64 => OutputFormat::Base64,
        InputFormat::Uri => OutputFormat::Uri,
        InputFormat::Props => OutputFormat::Props,
        InputFormat::Csv => OutputFormat::Csv,
        InputFormat::Tsv => OutputFormat::Tsv,
        InputFormat::Ini => OutputFormat::Ini,
        InputFormat::Xml => OutputFormat::Xml,
        InputFormat::Toml => OutputFormat::Toml,
    }
}

/// The format an unresolved `-o auto` prints in (#6703), from the run's input format as given and
/// the format it is transcoded from.
pub(super) fn auto_output_format(
    args: &YqCommand,
    string_format: Option<TranscodedInput>,
) -> OutputFormat {
    let nothing_to_match = args.null_input || args.raw_input || args.front_matter.is_some();
    let json_input = args.input_format == InputFormat::Auto
        && resolve_run_input_format(InputFormat::Auto, &get_input_files(args)) == InputFormat::Json;
    let by_extension = args.input_format == InputFormat::Auto && !nothing_to_match;
    // `*.kyaml` and `*.ky` are read as YAML and printed as KYAML (#6925).
    let kyaml_input = by_extension
        && get_input_files(args)
            .first()
            .and_then(|file| lowercase_extension(file))
            .is_some_and(|extension| matches!(extension.as_str(), "kyaml" | "ky"));
    match string_format {
        Some(TranscodedInput::Base64) if by_extension => OutputFormat::Base64,
        Some(TranscodedInput::Uri) if by_extension => OutputFormat::Uri,
        Some(TranscodedInput::Props) if by_extension => OutputFormat::Props,
        Some(TranscodedInput::Csv) if by_extension => OutputFormat::Csv,
        Some(TranscodedInput::Tsv) if by_extension => OutputFormat::Tsv,
        Some(TranscodedInput::Ini) if by_extension => OutputFormat::Ini,
        Some(TranscodedInput::Xml) if by_extension => OutputFormat::Xml,
        Some(TranscodedInput::Toml) if by_extension => OutputFormat::Toml,
        Some(_) => OutputFormat::Yaml,
        None if json_input && !nothing_to_match => OutputFormat::Json,
        None if kyaml_input => OutputFormat::Kyaml,
        None => OutputFormat::Yaml,
    }
}

/// The encoder an `-o` format writes its results through (#6850), or `None` for YAML and JSON.
pub(super) fn output_encoder(
    args: &YqCommand,
    string_format: Option<TranscodedInput>,
    unwrap_scalar: bool,
    csv_separator: char,
) -> Option<YqOutputEncoder> {
    match args.output_format {
        OutputFormat::Props => Some(YqOutputEncoder::Props {
            separator: args.properties_separator.clone(),
            array_brackets: args.properties_array_brackets,
            unwrap: unwrap_scalar,
        }),
        OutputFormat::Shell => Some(YqOutputEncoder::Shell(
            args.shell_key_separator.clone(),
            unwrap_scalar,
        )),
        OutputFormat::Csv => Some(YqOutputEncoder::Csv(csv_separator)),
        OutputFormat::Tsv => Some(YqOutputEncoder::Tsv),
        OutputFormat::Base64 => Some(YqOutputEncoder::Base64),
        OutputFormat::Uri => Some(YqOutputEncoder::Uri),
        OutputFormat::Lua => Some(YqOutputEncoder::Lua(Box::new(LuaOptions {
            prefix: unescape_lua_option(&args.lua_prefix),
            suffix: unescape_lua_option(&args.lua_suffix),
            unquoted: args.lua_unquoted,
            globals: args.lua_globals,
        }))),
        OutputFormat::Ini => Some(YqOutputEncoder::Ini),
        OutputFormat::Hcl => Some(YqOutputEncoder::Hcl),
        // A run that read TOML has its comments on the value nodes the encoder reads: the read wrote them there
        // (#7170), so they are the value nodes' own.
        OutputFormat::Toml => Some(YqOutputEncoder::Toml(
            if string_format == Some(TranscodedInput::Toml) {
                TomlCommentSource::Toml
            } else {
                TomlCommentSource::Yaml
            },
        )),
        OutputFormat::Kyaml => Some(YqOutputEncoder::Kyaml(
            usize::from(args.indent),
            args.unwrap_scalar == Some(true),
            !args.no_doc,
        )),
        OutputFormat::Xml => Some(YqOutputEncoder::Xml(Box::new(XmlOptions {
            indent: usize::from(args.indent),
            attribute_prefix: args.xml_attribute_prefix.clone(),
            content_name: args.xml_content_name.clone(),
            proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
            directive_name: args.xml_directive_name.clone(),
            empty_null: string_format == Some(TranscodedInput::Xml),
        }))),
        OutputFormat::Yaml | OutputFormat::Json | OutputFormat::Auto => None,
    }
}

/// Output configuration
#[derive(Clone)]
pub(super) struct OutputConfig {
    pub(super) output_format: OutputFormat,
    pub(super) compact: bool,
    pub(super) raw_output: bool,
    pub(super) nul_output: bool,
    /// No terminator after a result (#6850): `-o=props` and the other encoders end a result
    /// themselves, or (`base64`, `uri`) not at all.
    pub(super) join_output: bool,
    pub(super) ascii_output: bool,
    pub(super) sort_keys: bool,
    /// No `---` between results: `-N`, or a filter whose results yq builds with no document
    /// (#7019).
    pub(super) no_doc: bool,
    /// `-N` itself, which also drops the `---` lines of a document's preamble (#2795). Apart from
    /// `no_doc` because a filter of fresh results keeps them, as yq does (#7019 review).
    pub(super) no_doc_flag: bool,
    pub(super) indent_str: String,
    /// `-c`: a block sequence under a mapping key is indented by the step less two columns
    /// (#7025).
    pub(super) compact_seq_indent: bool,
    pub(super) use_color: bool,
    /// A JSON-sourced whole float literal never keeps a decimal point in
    /// output, `-o=json` or `-o=yaml`, compact or pretty (#978, confirmed
    /// live against yq v4.53.3: `1.0` is the integer `1` to its JSON decoder,
    /// so `-p json '. + 1'` on it gives `2` in every output mode, where the
    /// same computation on genuine YAML input gives `2.0` under `-o=json`).
    /// A float the filter computes keeps it: `. * 1.5` on `4` is `6.0` under
    /// `-o=json` for either input (#10169). The cursor-native
    /// evaluator (#1398) no longer routes JSON input through a text
    /// round-trip that happened to erase the decimal point as a side
    /// effect (`evaluate_input`'s reindex bridge), so this flag makes the
    /// override explicit instead of relying on that accident. Per-input-
    /// source, not global: set by the caller for the specific file/stream
    /// currently being formatted, since `--input-format auto` can mix
    /// JSON and YAML sources in one invocation.
    ///
    /// Also the DOM writer's "this text is JSON" flag for typing a string (#3588): a
    /// JSON key or value is always a string, so it takes go-yaml's quoting, where a
    /// YAML document's key or plain scalar spelled like a number, bool, null or
    /// timestamp is echoed as it was written. Named for its first use.
    pub(super) json_sourced_floats: bool,
    /// Every result is a copy of the nodes it holds ([`prints_copies`], #9696).
    pub(super) results_are_copies: bool,
}

impl OutputConfig {
    /// The configuration [`merges_not_reading_back`] writes a document with to read it back: only
    /// `sort_keys` changes what a reader resolves, by moving a key across a `<<` (#8900).
    pub(super) fn read_back_probe(sort_keys: bool) -> Self {
        Self {
            output_format: OutputFormat::Yaml,
            compact: false,
            raw_output: false,
            nul_output: false,
            join_output: false,
            ascii_output: false,
            sort_keys,
            no_doc: false,
            no_doc_flag: false,
            indent_str: "  ".to_string(),
            compact_seq_indent: false,
            use_color: false,
            json_sourced_floats: false,
            results_are_copies: false,
        }
    }

    pub(super) fn from_args(args: &YqCommand) -> Self {
        // Shares the jq runner's precedence, documented on `resolve_color`.
        let use_color = crate::cli::env_config::resolve_color(
            // #7051: yq's `-C` beats `-M` whatever their order, where jq's `-M` wins.
            crate::cli::env_config::ColorChoice::from_flags_force_color_wins(
                args.monochrome_output,
                args.color_output,
            ),
            crate::cli::env_config::no_color_from_env(),
            std::io::stdout().is_terminal(),
        );

        // Compact output when indent is 0 (yq-compatible)
        let compact = args.indent == 0;

        // `args.output_format` itself. `run_yq_inner` has already resolved an `Auto` from the CLI
        // against the run's first file (#6703), so this branch and `Self::for_source` below (#1493)
        // serve a caller that builds the config from an unresolved `Auto`, which is why they stay.
        // An explicit `-p=json` makes `-o auto` YAML (#5721, yq v4.53.3: `-p=json -o auto .`
        // prints YAML, with a backwards-compatibility warning): yq's `auto` reads the output
        // file's extension, and `-p` given keeps the old YAML default instead.
        let output_format =
            if args.output_format == OutputFormat::Auto && args.input_format == InputFormat::Json {
                OutputFormat::Yaml
            } else {
                args.output_format
            };
        let indent_str = Self::compute_indent_str(args, output_format);

        Self {
            output_format,
            compact,
            // Neither `-0` (#1996) nor `-j` (real yq's `--tojson`, #1731) implies `-r`: JSON
            // output keeps its quotes and escapes unless `-r` is explicit.
            raw_output: args.raw_output,
            nul_output: args.nul_output,
            join_output: args.output_encoder_joins,
            ascii_output: args.ascii_output,
            sort_keys: args.sort_keys,
            no_doc: args.no_doc,
            no_doc_flag: args.no_doc,
            indent_str,
            compact_seq_indent: args.yaml_compact_seq_indent,
            use_color,
            json_sourced_floats: false,
            results_are_copies: false,
        }
    }

    /// The YAML width table itself -- `0 -> 4`, `1 -> 2`, `2..=9 -> n`,
    /// `>= 10 -> 2` -- is `IndentSpec::for_yaml`'s rule (#1486, #1575,
    /// #1685, #2606; shared with the M2 streaming fast path's own indent
    /// setup below, previously an independently hand-encoded copy of the
    /// identical formula). `indent_str`
    /// is shared by both formats' DOM emitters (see its use in the JSON
    /// branch of `output_value`), so the clamp only applies when
    /// `output_value` will actually take the YAML branch, i.e.
    /// `effective_output_format == Yaml` exactly -- matching that dispatch's
    /// own condition, not its complement. JSON has no such clamp (verified
    /// live: `-I1 -o=json` genuinely indents 1 space per level in real yq,
    /// and `-I0 -o=json` means compact/flow, handled separately by
    /// `OutputConfig::compact`).
    ///
    /// `--tab` is handled once here rather than delegated to
    /// `IndentSpec::for_yaml`: unlike the clamp, a single tab character
    /// applies to *both* output formats identically, so it belongs at this
    /// shared entry point, not inside the YAML-specific constructor.
    ///
    /// Takes the caller's *effective* format rather than reading
    /// `args.output_format` directly: `Self::from_args` passes
    /// `args.output_format` itself (nothing resolved yet), while
    /// `Self::for_source` passes the per-source *resolved* format, so an
    /// `Auto` that resolves to `Yaml` for a given source still gets the
    /// clamp there, and one that resolves to `Json` doesn't (#1493) --
    /// before that fix, `Auto` was treated as "not YAML" here
    /// unconditionally, since `-o=auto` always rendered JSON regardless of
    /// input format anyway.
    fn compute_indent_str(args: &YqCommand, effective_output_format: OutputFormat) -> String {
        if args.tab {
            return "\t".to_string();
        }
        let width = if effective_output_format == OutputFormat::Yaml {
            IndentSpec::for_yaml(args.indent, false).width
        } else {
            args.indent as usize
        };
        " ".repeat(width)
    }

    /// Per-source override (#1493): resolves `OutputFormat::Auto` against
    /// this specific source's own `InputFormat` (real yq's `-o=auto`
    /// matches the input format, confirmed live), recomputing `indent_str`
    /// to match, and folds in the pre-existing `json_sourced_floats`
    /// override (#978/#1398) for the same reason -- both need the
    /// *specific* source's own format, not the invocation-wide default,
    /// since `--input-format auto` can mix JSON and YAML sources in one
    /// run.
    pub(super) fn for_source(&self, args: &YqCommand, input_format: InputFormat) -> Self {
        let output_format = resolve_output_format(self.output_format, input_format);
        // Every other field is a plain `Copy` bool -- written out
        // explicitly rather than `..self.clone()`, which would otherwise
        // heap-allocate a throwaway copy of the old `indent_str` only to
        // immediately discard it in favor of the recomputed one below.
        Self {
            output_format,
            compact: self.compact,
            raw_output: self.raw_output,
            nul_output: self.nul_output,
            join_output: self.join_output,
            ascii_output: self.ascii_output,
            sort_keys: self.sort_keys,
            no_doc: self.no_doc,
            no_doc_flag: self.no_doc_flag,
            indent_str: Self::compute_indent_str(args, output_format),
            compact_seq_indent: self.compact_seq_indent,
            use_color: self.use_color,
            json_sourced_floats: input_format == InputFormat::Json,
            results_are_copies: self.results_are_copies,
        }
    }
}
