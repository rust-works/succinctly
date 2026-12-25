use super::*;

// #7214: a failed write to standard output keeps its identity through `flush_then_err` and `anyhow`.
#[test]
fn jq_stdout_tags_a_failed_write_but_not_a_closed_pipe_7214() {
    use std::io::ErrorKind;
    let tagged = JqStdout::tag(std::io::Error::from_raw_os_error(9));
    assert!(is_output_write_failed(&tagged));
    assert_eq!(
        output_write_failure(&anyhow::Error::new(tagged)),
        Some("Bad file descriptor")
    );
    for kind in [ErrorKind::BrokenPipe, ErrorKind::Interrupted] {
        assert!(
            !is_output_write_failed(&JqStdout::tag_with(kind.into(), false)),
            "{kind:?}"
        );
    }
    // #7732: started with SIGPIPE ignored, a closed pipe is jq's failed write, with jq's strerror.
    #[cfg(unix)]
    {
        let closed = JqStdout::tag_with(std::io::Error::from_raw_os_error(libc::EPIPE), true);
        assert_eq!(closed.kind(), ErrorKind::BrokenPipe);
        assert_eq!(
            output_write_failure(&anyhow::Error::new(closed)),
            Some("Broken pipe")
        );
    }
    assert!(!is_output_write_failed(&JqStdout::tag_with(
        ErrorKind::Interrupted.into(),
        true
    )));
    assert_eq!(OutputWriteFailed("x".into()).to_string(), "x");
    assert!(output_write_failure(&anyhow::anyhow!("other")).is_none());
}

/// `JqStdout` writes to descriptor 1 without owning it (#7477), so it has no `Drop` that could close it, and
/// `Default` is `new`. An empty write is a no-op on any descriptor.
#[cfg(unix)]
#[test]
fn jq_stdout_does_not_own_descriptor_1_7477() {
    assert!(!std::mem::needs_drop::<JqStdout>());
    let mut out = JqStdout::new();
    assert_eq!(out.write(b"").unwrap(), 0);
    assert!(out.flush().is_ok());
    let mut again = JqStdout::default();
    assert_eq!(again.write(b"").unwrap(), 0);
}

#[test]
fn flush_then_err_keeps_a_failed_stdout_write_as_the_error_7214() {
    struct Failing;
    impl Write for Failing {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(JqStdout::tag(std::io::Error::from_raw_os_error(9)))
        }
    }
    // The flush fails with a stdout write failure: it replaces a plain error ...
    let e = flush_then_err::<_, ()>(&mut Failing, anyhow::anyhow!("boom")).unwrap_err();
    assert_eq!(output_write_failure(&e), Some("Bad file descriptor"));
    // ... and an error that already is one is returned as it was.
    let first = anyhow::Error::new(JqStdout::tag(std::io::Error::from_raw_os_error(28)));
    let e = flush_then_err::<_, ()>(&mut Failing, first).unwrap_err();
    assert_eq!(output_write_failure(&e), Some("No space left on device"));
}
use indexmap::IndexMap;

/// A `Write` mock whose `flush()` always fails while `write`/`write_all`
/// always succeed, counting how many times the inner `flush()` was
/// actually invoked -- used to verify `LoudFlushWriter` (#1680) always
/// gives `Drop` a real, independent flush attempt of its own.
struct FlushFailsWriter {
    flush_calls: std::rc::Rc<std::cell::Cell<usize>>,
}

impl std::io::Write for FlushFailsWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flush_calls.set(self.flush_calls.get() + 1);
        Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "mock broken pipe",
        ))
    }
}

/// `Drop` always attempts its own flush, even after an explicit caller
/// flush already failed -- deliberately not deduplicated (see the type's
/// own doc comment for why: a dedup flag keyed only on explicit
/// `.flush()` calls would miss the equally-common case where the
/// failure is only ever observed through a plain `write`/`write_all`
/// call, silently disabling the backstop for the rest of the writer's
/// life). The accepted cost is this occasional second, cosmetic
/// diagnostic line for the same underlying failure.
#[test]
fn loud_flush_writer_drop_always_attempts_its_own_flush_1680() {
    let flush_calls = std::rc::Rc::new(std::cell::Cell::new(0));
    {
        let mut w = LoudFlushWriter::new(FlushFailsWriter {
            flush_calls: flush_calls.clone(),
        });
        w.write_all(b"hello").unwrap();
        assert!(w.flush().is_err());
        assert_eq!(flush_calls.get(), 1);
    }
    assert_eq!(
        flush_calls.get(),
        2,
        "Drop's own attempt runs regardless of an earlier explicit flush"
    );
}

/// The actual #1680 fix: a caller that never explicitly flushes (every
/// early-return `?` this issue names) still gets exactly one flush
/// attempt, from `Drop` -- unlike `std::io::BufWriter`'s own `Drop`,
/// which would also attempt this but silently discard the result.
#[test]
fn loud_flush_writer_flushes_on_drop_when_never_flushed_explicitly_1680() {
    let flush_calls = std::rc::Rc::new(std::cell::Cell::new(0));
    {
        let mut w = LoudFlushWriter::new(FlushFailsWriter {
            flush_calls: flush_calls.clone(),
        });
        w.write_all(b"hello").unwrap();
    }
    assert_eq!(
        flush_calls.get(),
        1,
        "Drop's own attempt is the only one, and it must happen"
    );
}

/// A `write`/`write_all` failure doesn't leave `LoudFlushWriter` in a
/// state where `Drop` skips its own flush attempt -- there is no
/// tracked "already failed" state to leave stale, unlike an earlier
/// version of this type that tracked explicit-flush failures only and
/// risked exactly this once extended to writes (see the type's own doc
/// comment).
#[test]
fn loud_flush_writer_drop_still_flushes_after_a_write_failure_1680() {
    struct WriteFailsWriter {
        flush_calls: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl std::io::Write for WriteFailsWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "mock broken pipe",
            ))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.flush_calls.set(self.flush_calls.get() + 1);
            Ok(())
        }
    }

    let flush_calls = std::rc::Rc::new(std::cell::Cell::new(0));
    {
        let mut w = LoudFlushWriter::new(WriteFailsWriter {
            flush_calls: flush_calls.clone(),
        });
        // A small `write_all` just lands in `BufWriter`'s own internal
        // buffer without ever reaching the inner writer at all -- write
        // past its default capacity so this actually exercises the
        // inner `write()` call the real bug (#1680 review) is about.
        assert!(w.write_all(&vec![0u8; 64 * 1024]).is_err());
    }
    assert_eq!(
        flush_calls.get(),
        1,
        "a write failure must not suppress Drop's own flush attempt"
    );
}

/// The jq default spec, spelled out. Parsing this must be a no-op.
/// Null color is `0;90`, matching jq 1.7.1's own default (#3413,
/// confirmed live against both the macOS and Linux release binaries).
const DEFAULT_SPEC: &str = "0;90:0;39:0;39:0;39:0;32:1;39:1;39:1;34";

/// The two upstreams disagree on the exit code for an uncaught error, and
/// both runners route through this mapping. Pinning it here keeps the jq
/// and yq call sites from drifting apart independently (#355).
#[test]
fn test_error_exit_code_per_style() {
    assert_eq!(DiagStyle::Jq.error_exit_code(), 5, "jq exits 5");
    assert_eq!(DiagStyle::Yq.error_exit_code(), 1, "mikefarah/yq exits 1");
    // Distinct from -e's codes, which describe a *successful* falsy result.
    assert_ne!(DiagStyle::Jq.error_exit_code(), exit_codes::NO_OUTPUT);
    assert_ne!(DiagStyle::Jq.error_exit_code(), exit_codes::FALSE_OR_NULL);
}

/// A bare `halt_error` (no explicit exit code) is documented to exit with
/// the same code as an uncaught error in the same mode (#791) — but the
/// two constants live in different crates (`JqSemantics`/`YqSemantics`'s
/// `DEFAULT_HALT_ERROR_CODE` in the library, `DiagStyle::error_exit_code`
/// here in the binary) linked only by a comment on each side, with
/// nothing that would catch one drifting from the other. Pinning the
/// equality directly, rather than each side only asserting against its
/// own hardcoded expectation, is what actually enforces the invariant.
#[test]
fn test_bare_halt_error_default_matches_uncaught_error_exit_code() {
    use succinctly::jq::{EvalSemantics, JqSemantics, YqSemantics};

    assert_eq!(
        JqSemantics::DEFAULT_HALT_ERROR_CODE,
        DiagStyle::Jq.error_exit_code(),
        "bare halt_error in jq mode must exit like an uncaught error"
    );
    assert_eq!(
        YqSemantics::DEFAULT_HALT_ERROR_CODE,
        DiagStyle::Yq.error_exit_code(),
        "bare halt_error in yq mode must exit like an uncaught error"
    );
}

#[test]
fn test_input_location_display() {
    assert_eq!(InputLocation::at(Some("a.json"), 2).to_string(), "a.json:2");
    // No file means stdin, matching `print_validation_error`'s convention.
    assert_eq!(InputLocation::at(None, 1).to_string(), "<stdin>:1");
    // `-n`: no input to point at.
    assert_eq!(InputLocation::unknown().to_string(), "<unknown>");
}

/// jq flags a raised payload that is not a string; internal errors, which
/// carry no payload, are message-shaped and never flagged.
#[test]
fn test_not_a_string_marker_tracks_the_payload() {
    assert!(!EvalError::new("expected object, got number").payload_is_not_a_string());
    assert!(!EvalError::from_value(OwnedValue::String("boom".into())).payload_is_not_a_string());
    assert!(EvalError::from_value(OwnedValue::Null).payload_is_not_a_string());
    assert!(EvalError::from_value(OwnedValue::Int(42)).payload_is_not_a_string());
    // The rendered message is unchanged by retaining the payload.
    assert_eq!(
        EvalError::from_value(OwnedValue::String("boom".into())).message,
        "boom"
    );
    assert_eq!(EvalError::from_value(OwnedValue::Int(42)).message, "42");
}

#[test]
fn test_error_sink_starts_clean_and_latches() {
    let mut sink = ErrorSink::default();
    assert!(!sink.hit(), "a run with no error must not fail");
    sink.report(
        DiagStyle::Jq,
        &EvalError::new("boom"),
        &InputLocation::at(None, 1),
    );
    assert!(sink.hit(), "an uncaught error must fail the run");
}

/// #5576: a decode failure is worded as jq's parse error when jq's parser has one for the
/// stream, and stops the run; when it has none, the evaluator's own report stands and the
/// stream is not read again for the next one.
#[test]
fn test_error_sink_words_a_decode_failure_as_jqs_parse_error_5576() {
    use std::cell::Cell;
    let asked = Rc::new(Cell::new(0));
    let mut sink = ErrorSink::default();
    let counter = Rc::clone(&asked);
    sink.set_stream_fault(StreamFault::new(move || {
        counter.set(counter.get() + 1);
        None
    }));
    let at = InputLocation::at(Some("a.json"), 1);
    let decode = EvalError::decode_failure("bad");
    sink.report(DiagStyle::Jq, &decode, &at);
    sink.report(DiagStyle::Jq, &decode, &at);
    assert_eq!(
        asked.get(),
        1,
        "jq's parser is asked once, then its answer stands"
    );
    assert!(!sink.parse_stopped(), "no parse error, so the run reads on");
    assert!(sink.hit() && sink.beyond_jq());

    let mut sink = ErrorSink::default();
    sink.set_stream_fault(StreamFault::new(|| Some(String::from("jq's message"))));
    assert!(
        format!("{sink:?}").contains("StreamFault"),
        "a held hook prints by name"
    );
    sink.report(DiagStyle::Jq, &EvalError::new("a type error"), &at);
    assert!(
        !sink.parse_stopped(),
        "only a decode failure is worded by jq's parser"
    );
    sink.report(DiagStyle::Jq, &decode, &at);
    assert!(sink.parse_stopped());
    assert!(!sink.beyond_jq(), "jq's own error, not one beyond it");
    assert_eq!(sink.report_count(), 2);
}

#[test]
fn test_error_sink_input_failed_counts_from_the_last_input_start() {
    let at = InputLocation::at(None, 1);
    let mut sink = ErrorSink::default();
    assert!(!sink.input_failed());
    sink.report(DiagStyle::Jq, &EvalError::new("boom"), &at);
    assert!(
        sink.input_failed(),
        "an error fails the input it was raised in"
    );
    sink.start_input();
    assert!(!sink.input_failed(), "the next input starts clean (#5471)");
    assert!(sink.hit(), "the run still remembers it");
    sink.report(DiagStyle::Jq, &EvalError::new("boom"), &at);
    assert!(sink.input_failed());
}

#[test]
fn test_error_sink_errors_jq_never_raises_stay_failed_across_inputs() {
    let at = InputLocation::at(None, 1);
    for err in [
        EvalError::decode_failure("bad"),
        EvalError::resource_limit("cap"),
    ] {
        let mut sink = ErrorSink::default();
        sink.report(DiagStyle::Jq, &EvalError::new("boom"), &at);
        sink.start_input();
        assert!(!sink.beyond_jq(), "a program error is the input's own");
        sink.report(DiagStyle::Jq, &err, &at);
        sink.start_input();
        assert!(!sink.input_failed());
        assert!(sink.beyond_jq(), "{} stays failed (#5471)", err.message);
        assert_eq!(
            sink.program_error_count(),
            1,
            "{} is not the program's",
            err.message
        );
    }
}

#[test]
fn test_jq_colors_valid_sgr() {
    assert!(is_valid_sgr("0;31"));
    assert!(is_valid_sgr("1"));
    assert!(is_valid_sgr("0;31;4"));
    // An empty field is valid and selects the empty SGR sequence.
    assert!(is_valid_sgr(""));
    // A trailing separator is accepted, as in jq.
    assert!(is_valid_sgr("0;31;"));

    // Anything that is not a digit or ';' is rejected, so arbitrary text can
    // never be interpolated into the escape sequence.
    assert!(!is_valid_sgr("0;3a"));
    assert!(!is_valid_sgr("0;31m"));
    assert!(!is_valid_sgr("31 "));
    assert!(!is_valid_sgr("-1"));
    assert!(!is_valid_sgr("bogus"));
}

#[test]
fn test_jq_colors_spec_sets_every_field_in_order() {
    let scheme = ColorScheme::from_spec("1:2:3:4:5:6:7:8").expect("spec is valid");
    assert_eq!(scheme.null, "\x1b[1m");
    assert_eq!(scheme.false_, "\x1b[2m");
    assert_eq!(scheme.true_, "\x1b[3m");
    assert_eq!(scheme.number, "\x1b[4m");
    assert_eq!(scheme.string, "\x1b[5m");
    assert_eq!(scheme.array, "\x1b[6m");
    assert_eq!(scheme.object, "\x1b[7m");
    assert_eq!(scheme.key, "\x1b[8m");
    // reset is not settable via JQ_COLORS.
    assert_eq!(scheme.reset, default_colors::RESET);
}

#[test]
fn test_jq_colors_default_spec_round_trips() {
    let scheme = ColorScheme::from_spec(DEFAULT_SPEC).expect("spec is valid");
    assert_eq!(scheme.null, default_colors::NULL);
    assert_eq!(scheme.string, default_colors::STRING);
    assert_eq!(scheme.key, default_colors::KEY);
}

#[test]
fn test_jq_colors_empty_field_selects_empty_sgr() {
    // jq treats an empty field as "\x1b[m", not as "keep the default".
    let scheme = ColorScheme::from_spec("0;31:::::::").expect("spec is valid");
    assert_eq!(scheme.null, "\x1b[0;31m");
    assert_eq!(scheme.false_, "\x1b[m");
    assert_eq!(scheme.object, "\x1b[m");
    assert_eq!(scheme.key, default_colors::KEY);
}

/// #5751: the loop ends when the text after a `:` is empty, so a trailing empty field is
/// never read and an empty spec sets nothing. Expected values captured from jq 1.7.1.
#[test]
fn test_jq_colors_loop_ends_at_empty_remainder_5751() {
    let none = ColorScheme::from_spec("").unwrap();
    assert_eq!(none.null, default_colors::NULL);
    let three = ColorScheme::from_spec(":::").unwrap();
    assert_eq!(three.null, "\x1b[m");
    assert_eq!(three.true_, "\x1b[m");
    assert_eq!(three.number, default_colors::NUMBER);
    let one = ColorScheme::from_spec("1:").unwrap();
    assert_eq!(one.null, "\x1b[1m");
    assert_eq!(one.false_, default_colors::FALSE);
    let colon = ColorScheme::from_spec(":").unwrap();
    assert_eq!(colon.null, "\x1b[m");
    assert_eq!(colon.false_, default_colors::FALSE);
    // Seven colons is eight fields' worth of text but only seven are read.
    let seven = ColorScheme::from_spec("1:::::::").unwrap();
    assert_eq!(seven.key, default_colors::KEY);
}

/// #5750: a field over the colour buffer rejects the whole spec; twelve bytes still fits.
#[test]
fn test_jq_colors_overlong_field_rejects_whole_spec_5750() {
    assert!(ColorScheme::from_spec("123456789012").is_some());
    assert!(ColorScheme::from_spec("1234567890123").is_none());
    assert!(ColorScheme::from_spec("1;2;3;4;5;6;7;8;9").is_none());
    // Only the first eight fields are read, so an overlong ninth is ignored.
    assert!(ColorScheme::from_spec("1:2:3:4:5:6:7:8:1234567890123").is_some());
    // A later field is checked too, and so is one after a good one.
    assert!(ColorScheme::from_spec("1:1234567890123").is_none());
}

#[test]
fn test_jq_colors_short_spec_keeps_remaining_defaults() {
    let scheme = ColorScheme::from_spec("0;31").expect("spec is valid");
    assert_eq!(scheme.null, "\x1b[0;31m");
    assert_eq!(scheme.false_, default_colors::FALSE);
    assert_eq!(scheme.key, default_colors::KEY);
}

#[test]
fn test_jq_colors_extra_fields_are_ignored_unvalidated() {
    // jq only looks at the first eight fields, so a ninth is dropped even when
    // it would not have validated.
    let scheme = ColorScheme::from_spec(&format!("{DEFAULT_SPEC}:bogus")).expect("spec is valid");
    assert_eq!(scheme.null, default_colors::NULL);
    assert_eq!(scheme.key, default_colors::KEY);
}

#[test]
fn test_jq_colors_invalid_field_rejects_whole_spec() {
    // One bad field discards the good ones too, rather than applying them.
    assert!(ColorScheme::from_spec("bogus:0;39:0;39:0;39:0;32:1;39:1;39:9;95").is_none());
    assert!(ColorScheme::from_spec("0;31:bogus").is_none());
    assert!(ColorScheme::from_spec("0;31;4:0;39:0;39:0;39:0;32:1;39:1;39:0;31m").is_none());
}

/// #808: yq's `--colors -o=json` colors a streamed render in the pieces the streamers write,
/// so coloring it piecewise must give the bytes coloring it whole does -- including a
/// keyword, number or the NaN marker split between two pieces, or ending the input.
#[test]
fn test_json_colorizer_output_is_independent_of_chunking_808() {
    let scheme = ColorScheme::default();
    for json in [
        r#"{"a":[true,false,null,-1.5e+3,"s\"x"],"b":nan,"c":{}}"#,
        "[nan]",
        "nan",
        "na",
        "n",
        "tru",
        "12",
        "[\"é\",\"\\\\\"]\n\0",
    ] {
        let whole = colorize_json(json, &scheme);
        let ends: Vec<usize> = json.char_indices().map(|(i, _)| i).skip(1).collect();
        let in_pieces = |cuts: &[usize]| {
            let mut colorizer = JsonColorizer::default();
            let mut result = String::new();
            let mut start = 0;
            for &cut in cuts {
                colorizer.push_str(&json[start..cut], &scheme, &mut result);
                start = cut;
            }
            colorizer.push_str(&json[start..], &scheme, &mut result);
            colorizer.finish(&scheme, &mut result);
            result
        };
        assert_eq!(in_pieces(&ends), whole, "{json:?} one character at a time");
        for &cut in &ends {
            assert_eq!(in_pieces(&[cut]), whole, "{json:?} cut at {cut}");
        }
    }
}

/// #5415: [`JsonColorWriter`] gives the bytes [`colorize_json`] does however its input is cut
/// into writes -- one byte at a time, across a block, or inside a multi-byte character -- and
/// whichever of its two `Write` impls feeds it.
#[test]
fn test_json_color_writer_matches_colorize_json_at_every_cut_5415() {
    let scheme = ColorScheme::default();
    let long = format!(
        "[{}]",
        (0..2500)
            .map(|i| format!(r#"{{"k{i}":"é☃\u00e9{i}","n":[{i},nan,true,null]}}"#))
            .collect::<Vec<_>>()
            .join(",")
    );
    assert!(long.len() > 4 * COLOR_BLOCK_BYTES);
    for json in [
        r#"{"a":[true,false,null,-1.5e+3,"s\"x"],"b":nan,"c":{}}"#,
        "[\"é☃😀\"]",
        "nan",
        "n",
        "tru",
        "12",
        "",
        long.as_str(),
    ] {
        let whole = colorize_json(json, &scheme);
        let bytes = json.as_bytes();
        let write_in = |cuts: &[usize]| {
            let mut out = Vec::new();
            let mut writer = JsonColorWriter::new(&mut out, &scheme);
            let mut at = 0;
            for &cut in cuts.iter().chain(&[bytes.len()]) {
                writer.write_all(&bytes[at..cut]).unwrap();
                at = cut;
            }
            writer.finish().unwrap();
            String::from_utf8(out).unwrap()
        };
        assert_eq!(write_in(&[]), whole, "one write: {json:.40}");
        if bytes.len() < 200 {
            for cut in 0..=bytes.len() {
                assert_eq!(write_in(&[cut]), whole, "cut at {cut}: {json}");
            }
            let every: Vec<usize> = (0..=bytes.len()).collect();
            assert_eq!(write_in(&every), whole, "a byte at a time: {json}");
        } else {
            // Cuts inside a character and either side of a block boundary.
            for cut in [
                1,
                2,
                3,
                COLOR_BLOCK_BYTES - 1,
                COLOR_BLOCK_BYTES,
                COLOR_BLOCK_BYTES + 1,
            ] {
                assert_eq!(write_in(&[cut]), whole, "cut at {cut}");
            }
            let sevens: Vec<usize> = (1..bytes.len() / 7).map(|i| i * 7).collect();
            assert_eq!(write_in(&sevens), whole, "in sevens");
        }
        let mut sink = Vec::new();
        let mut writer = JsonColorWriter::new(&mut sink, &scheme);
        core::fmt::Write::write_str(&mut writer, json).unwrap();
        writer.finish().unwrap();
        assert_eq!(
            String::from_utf8(sink).unwrap(),
            whole,
            "fmt::Write: {json:.40}"
        );
        let mut blocks = Vec::new();
        write_colorized_json(&mut blocks, bytes, &scheme).unwrap();
        assert_eq!(
            String::from_utf8(blocks).unwrap(),
            whole,
            "write_colorized_json"
        );
    }
}

/// #5415: a byte the renderers never write -- invalid UTF-8 -- is replaced, not dropped, and
/// a character cut short by the end of the text is closed by `finish`.
#[test]
fn test_json_color_writer_replaces_invalid_utf8_5415() {
    let scheme = ColorScheme::default();
    for bytes in [
        &b"[\"a\xffb\"]"[..],
        &b"\"\xc3"[..],
        &b"\"\xe2\x98"[..],
        &b"\"\x80\x80\x80\x80"[..],
    ] {
        let mut out = Vec::new();
        write_colorized_json(&mut out, bytes, &scheme).unwrap();
        let want = colorize_json(&String::from_utf8_lossy(bytes), &scheme);
        assert_eq!(String::from_utf8(out).unwrap(), want, "{bytes:?}");
    }
}

/// Bytes that no character completes are not held back for one.
#[test]
fn test_incomplete_tail_5415() {
    assert_eq!(incomplete_tail(b""), 0);
    assert_eq!(incomplete_tail(b"ab"), 0);
    assert_eq!(incomplete_tail("é".as_bytes()), 0);
    assert_eq!(incomplete_tail(&"é".as_bytes()[..1]), 1);
    assert_eq!(incomplete_tail(&"☃".as_bytes()[..2]), 2);
    assert_eq!(incomplete_tail(&"😀".as_bytes()[..3]), 3);
    assert_eq!(incomplete_tail(b"a\x80\x80\x80\x80"), 0);
}

/// An invalid byte does not take a character split across two writes down with it.
#[test]
fn test_json_color_writer_keeps_a_split_character_after_an_invalid_byte_5415() {
    let scheme = ColorScheme::default();
    let mut out = Vec::new();
    let mut writer = JsonColorWriter::new(&mut out, &scheme);
    // Enough to fill a block, so the first `color_raw` runs between the halves.
    let filler = "1,".repeat(COLOR_BLOCK_BYTES / 2);
    writer.write_all(b"[\"\xff").unwrap();
    writer.write_all(filler.as_bytes()).unwrap();
    writer.write_all(b"\xe2\x98").unwrap();
    writer.write_all(b"\x83\"]").unwrap();
    writer.finish().unwrap();
    let want = colorize_json(&format!("[\"\u{fffd}{filler}\u{2603}\"]"), &scheme);
    assert_eq!(String::from_utf8(out).unwrap(), want);
}

/// A writer whose `write` fails is reported, at the write that fills a block or at `finish`.
#[test]
fn test_json_color_writer_reports_a_failed_write_5415() {
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let scheme = ColorScheme::default();
    assert!(Broken.write(b"x").is_err());
    Broken.flush().unwrap();
    let mut broken = Broken;
    let mut writer = JsonColorWriter::new(&mut broken, &scheme);
    writer.write_all(b"[1]").unwrap();
    writer.flush().unwrap();
    assert!(writer.finish().is_err());
    let mut broken = Broken;
    let mut writer = JsonColorWriter::new(&mut broken, &scheme);
    let block = "1".repeat(COLOR_BLOCK_BYTES);
    assert!(writer.write_all(block.as_bytes()).is_err());
    let mut broken = Broken;
    let mut writer = JsonColorWriter::new(&mut broken, &scheme);
    assert!(core::fmt::Write::write_str(&mut writer, &block).is_err());
}

#[test]
fn test_colorize_json_token_aware() {
    let out = colorize_json(r#"{"a":true}"#, &ColorScheme::default());
    // Object keys are colored as keys, not as string values.
    assert!(out.contains("\x1b[1;34m\"a\""));
    // Keywords are colored once as whole tokens, never letter-by-letter.
    assert!(out.contains("\x1b[0;39mtrue\x1b[0m"));
    assert!(!out.contains("\x1b[0;39mt\x1b[0m"));
}

#[test]
fn test_escape_json_string() {
    assert_eq!(escape_json_string("hello"), "hello");
    assert_eq!(escape_json_string("hello\nworld"), "hello\\nworld");
    assert_eq!(escape_json_string("say \"hi\""), "say \\\"hi\\\"");
}

#[test]
fn test_format_json_sorts_keys() {
    let mut obj = IndexMap::new();
    obj.insert("z".to_string(), OwnedValue::Int(1));
    obj.insert("a".to_string(), OwnedValue::Int(2));
    let value = OwnedValue::Object(obj.into());

    let opts = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "",
        compact: true,
        sort_keys: true,
        ascii: false,
        convention: JsonConvention::JqCompat,
        json_sourced: false,
    };
    assert_eq!(format_json(&value, &opts), r#"{"a":2,"z":1}"#);
}

/// #6814: containers append into one buffer, so their punctuation and
/// indentation are written by hand. `serde_json` is the independent oracle
/// for compact and 2-space output over nesting, empties and every
/// first/middle/last-child position (key sorting has its own test above).
#[test]
fn format_json_containers_match_serde_json_6814() {
    fn owned(v: &serde_json::Value) -> OwnedValue {
        match v {
            serde_json::Value::Null => OwnedValue::Null,
            serde_json::Value::Bool(b) => OwnedValue::Bool(*b),
            serde_json::Value::Number(n) => OwnedValue::Int(n.as_i64().unwrap()),
            serde_json::Value::String(s) => OwnedValue::String(s.as_str().into()),
            serde_json::Value::Array(a) => {
                OwnedValue::Array(a.iter().map(owned).collect::<Vec<_>>().into())
            }
            serde_json::Value::Object(o) => OwnedValue::Object(
                o.iter()
                    .map(|(k, v)| (k.clone(), owned(v)))
                    .collect::<IndexMap<_, _>>()
                    .into(),
            ),
        }
    }
    let doc = r#"{"e":{},"a":[],"n":[[],[[]],{"x":{}},[{"b":[1,2,{"c":null}]}]],
            "z":{"b":1,"a":{"y":true,"x":[false,"s"]}},"m":[{"q":1},{"q":2}],"last":0}"#;
    let value: serde_json::Value = serde_json::from_str(doc).unwrap();
    let value_owned = owned(&value);
    for indent in ["", "  "] {
        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent,
            compact: indent.is_empty(),
            sort_keys: false,
            ascii: false,
            convention: JsonConvention::JqCompat,
            json_sourced: false,
        };
        let expected = if indent.is_empty() {
            serde_json::to_string(&value).unwrap()
        } else {
            serde_json::to_string_pretty(&value).unwrap()
        };
        assert_eq!(
            format_json(&value_owned, &opts),
            expected,
            "indent {indent:?}"
        );
    }
}

/// jq mode's `OwnedValue::Float` arm always uses [`jq_bare_float_display`]
/// (Rust's shortest representation: a whole float drops its trailing
/// `.0`) -- #2988 removed the dead `PreserveWholeFloat` alternative this
/// test used to also exercise here, since jq mode never took it (see
/// that issue for why: it was reachable only through a yq-mode
/// construction site whose result `format_json_impl` never read).
#[test]
fn test_format_json_float_jq_mode_shortest() {
    let opts = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "",
        compact: true,
        sort_keys: false,
        ascii: false,
        convention: JsonConvention::JqCompat,
        json_sourced: false,
    };
    assert_eq!(format_json(&OwnedValue::Float(1.0), &opts), "1");
    assert_eq!(format_json(&OwnedValue::Float(1.5), &opts), "1.5");
}

/// Oracle-verified against real yq v4.53.3 (#997): threshold boundaries
/// on both sides of zero, sign handling, and the `e+NN`/`e-NN` spelling.
#[test]
fn test_format_float_yq_997() {
    assert_eq!(format_float_yq(0.0), "0.0");
    assert_eq!(format_float_yq(-0.0), "-0.0");
    // In-range: decimal, always with a fractional part.
    assert_eq!(format_float_yq(150000.0), "150000.0");
    assert_eq!(format_float_yq(0.00015), "0.00015");
    assert_eq!(format_float_yq(1.5), "1.5");
    // Past the threshold: scientific, lowercase `e`, signed, exponent
    // padded to at least 2 digits.
    assert_eq!(format_float_yq(1_500_000.0), "1.5e+06");
    assert_eq!(format_float_yq(0.000015), "1.5e-05");
    assert_eq!(format_float_yq(-1_500_000.0), "-1.5e+06");
    assert_eq!(format_float_yq(1e100), "1e+100");
    assert_eq!(format_float_yq(1e-100), "1e-100");
}

/// yq mode's `OwnedValue::Float` arm must use [`format_float_yq`],
/// matching real yq's own behavior (#997) -- distinct from the jq-mode
/// rendering in [`test_format_json_float_jq_mode_shortest`] above (a
/// whole float keeps its `.0` here, unlike jq mode's shortest form,
/// which drops it).
#[test]
fn test_format_json_yq_mode_computed_float_scientific_notation_997() {
    let opts = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "",
        compact: true,
        sort_keys: false,
        ascii: false,
        convention: JsonConvention::Preserve,
        json_sourced: false,
    };
    let huge = OwnedValue::Float(1e100);
    assert_eq!(format_json(&huge, &opts), "1e+100");
    let whole = OwnedValue::Float(150000.0);
    assert_eq!(format_json(&whole, &opts), "150000.0");
}

#[test]
fn test_escape_json_string_control_and_specials() {
    assert_eq!(escape_json_string("a\\b"), "a\\\\b");
    assert_eq!(escape_json_string("\x08\x0C"), "\\b\\f");
    assert_eq!(escape_json_string("\r\t"), "\\r\\t");
    // Other C0 controls fall back to \uXXXX, and so does DEL.
    assert_eq!(escape_json_string("\x01"), "\\u0001");
    assert_eq!(escape_json_string("\u{7f}"), "\\u007f");
    // C1 controls (U+0080..=U+009F) do NOT: jq emits them raw, and only
    // `char::is_control()` — which this used to branch on — calls them
    // controls. Pinned against jq-1.7.1 (#385):
    //
    //     $ printf '"\302\205"' | jq -r tojson | od -An -c
    //         "  302 205   "  \n
    assert_eq!(escape_json_string("\u{85}"), "\u{85}");
    assert_eq!(escape_json_string("\u{80}\u{9f}"), "\u{80}\u{9f}");
    // Non-ASCII passes through unescaped.
    assert_eq!(escape_json_string("café"), "café");
}

#[test]
fn test_escape_json_string_ascii_escapes_non_ascii() {
    // Shared escape arms match the non-ASCII escaper.
    assert_eq!(escape_json_string_ascii("say \"hi\""), "say \\\"hi\\\"");
    assert_eq!(
        escape_json_string_ascii("a\\b\x08\x0C\r\t\n"),
        "a\\\\b\\b\\f\\r\\t\\n"
    );
    assert_eq!(escape_json_string_ascii("\x01"), "\\u0001");
    // BMP characters escape as a single \uXXXX unit.
    assert_eq!(escape_json_string_ascii("é"), "\\u00e9");
    // Astral characters escape as a UTF-16 surrogate pair.
    assert_eq!(escape_json_string_ascii("😀"), "\\ud83d\\ude00");
}

#[test]
fn test_escape_json_string_yq_matches_mikefarah_yq() {
    // Backspace/form-feed use the long \u00xx form (NOT jq's \b/\f) — #262.
    assert_eq!(escape_json_string_yq("\x08\x0C"), "\\u0008\\u000c");
    // \t/\n/\r keep their short forms.
    assert_eq!(escape_json_string_yq("\t\n\r"), "\\t\\n\\r");
    // Quotes/backslashes escape as usual.
    assert_eq!(escape_json_string_yq("a\"\\b"), "a\\\"\\\\b");
    // Other C0 controls fall back to \u00xx.
    assert_eq!(
        escape_json_string_yq("\x00\x07\x0b\x1b"),
        "\\u0000\\u0007\\u000b\\u001b"
    );
    // DEL (0x7f) and C1 controls (0x80..=0x9f) are emitted RAW, like yq.
    assert_eq!(escape_json_string_yq("\u{7f}"), "\u{7f}");
    assert_eq!(escape_json_string_yq("\u{85}"), "\u{85}");
    assert_eq!(escape_json_string_yq("\u{80}\u{9f}"), "\u{80}\u{9f}");
    // Printable ASCII and non-ASCII pass through unescaped.
    assert_eq!(escape_json_string_yq("café"), "café");
}

#[test]
fn test_escape_json_string_ascii_yq_escapes_non_ascii() {
    // Quote/backslash and the \n/\r/\t short forms escape as usual.
    assert_eq!(
        escape_json_string_ascii_yq("a\"\\b\n\r\t"),
        "a\\\"\\\\b\\n\\r\\t"
    );
    // Same control-char rules as escape_json_string_yq...
    assert_eq!(escape_json_string_ascii_yq("\x08\x0C"), "\\u0008\\u000c");
    assert_eq!(escape_json_string_ascii_yq("\u{7f}"), "\u{7f}"); // DEL stays raw (ASCII)
                                                                 // ...but non-ASCII (including C1) escapes as \uXXXX.
    assert_eq!(escape_json_string_ascii_yq("\u{85}"), "\\u0085");
    assert_eq!(escape_json_string_ascii_yq("é"), "\\u00e9");
    assert_eq!(escape_json_string_ascii_yq("😀"), "\\ud83d\\ude00");
}

#[test]
fn test_format_json_yq_ascii_routes_through_ascii_yq_escaper() {
    // yq control-escape + ASCII mode escapes both keys and values via
    // escape_json_string_ascii_yq: BS -> \u0008 (long form), C1/non-ASCII
    // -> \uXXXX. Exercises the (Yq, ascii) dispatch arm in format_json.
    let mut obj = IndexMap::new();
    obj.insert(
        "ké".to_string(),
        OwnedValue::String("a\x08\u{85}é".to_string().into()),
    );
    let opts = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "",
        compact: true,
        sort_keys: false,
        ascii: true,
        convention: JsonConvention::Preserve,
        json_sourced: false,
    };
    assert_eq!(
        format_json(&OwnedValue::Object(obj.into()), &opts),
        r#"{"k\u00e9":"a\u0008\u0085\u00e9"}"#
    );
}

#[test]
fn test_format_json_non_finite_floats_1087() {
    // NaN has no fallback text and stays "null" in jq mode; a computed
    // Infinity (no source literal) renders jq's own DBL_MAX text
    // instead, matching #1087's fix to `value.rs`'s `to_json` and
    // `jq_runner/json_printer.rs`'s CLI formatters -- this is the third formatter
    // that needed the identical split.
    let opts = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "",
        compact: true,
        sort_keys: false,
        ascii: false,
        convention: JsonConvention::JqCompat,
        json_sourced: false,
    };
    assert_eq!(format_json(&OwnedValue::Float(f64::NAN), &opts), "null");
    assert_eq!(
        format_json(&OwnedValue::Float(f64::INFINITY), &opts),
        "1.7976931348623157e+308"
    );
    assert_eq!(
        format_json(&OwnedValue::Float(f64::NEG_INFINITY), &opts),
        "-1.7976931348623157e+308"
    );

    // yq mode is deliberately left unchanged (#1087's own open design
    // question -- real yq's Go encoding/json errors on Infinity rather
    // than substituting anything).
    let yq_opts = JsonFormatOpts {
        convention: JsonConvention::Preserve,
        json_sourced: false,
        ..opts
    };
    assert_eq!(
        format_json(&OwnedValue::Float(f64::INFINITY), &yq_opts),
        "null"
    );
}

/// #2874: the three conventions are the *only* three number-literal
/// renderings this formatter has, and each one is reached by naming its
/// variant -- not by a `(control_escape, jq_compat)` pair whose fourth
/// combination was unconstructible-but-expressible.
///
/// Written as an exhaustive `match` over the enum rather than a list of
/// three asserts: a fourth variant makes *this test* fail to compile
/// too, so the invariant the refactor buys (`format_json_impl`'s number
/// arms cannot silently inherit a body) has a pin of its own and is not
/// left resting on a doc comment.
#[test]
fn format_json_number_literal_is_exhaustive_over_conventions_2874() {
    // `0.1e1` separates the reformatting convention from the two
    // preserving ones: both of those echo it verbatim, while jq's own
    // reader canonicalizes it to `1` (confirmed live against jq 1.7.1 --
    // `format_number_jq_compat` agrees with real jq on this spelling).
    let literal = OwnedValue::NumberLiteral(NumberRepr::Float(1.0), "0.1e1".into());
    for convention in [
        JsonConvention::Preserve,
        JsonConvention::JqPreserveInput,
        JsonConvention::JqCompat,
    ] {
        let opts = JsonFormatOpts {
            mark_nan_for_color: false,
            indent: "",
            compact: true,
            sort_keys: false,
            ascii: false,
            convention,
            json_sourced: false,
        };
        let expected = match convention {
            JsonConvention::Preserve | JsonConvention::JqPreserveInput => "0.1e1",
            JsonConvention::JqCompat => "1",
        };
        assert_eq!(
            format_json(&literal, &opts),
            expected,
            "convention={convention:?}"
        );
    }
}

/// #2874: the escape table is the *other* axis, and `JqPreserveInput`
/// sits on the jq side of it while preserving numbers -- the exact
/// independence #2209 established. A test per axis, because collapsing
/// the two fields into one enum is only safe if neither axis quietly
/// picked up the other's answer.
#[test]
fn format_json_escape_table_follows_mode_not_preserve_2874() {
    // Backspace: jq's table has the `\b` short form, yq's spells it
    // `\u0008`.
    let value = OwnedValue::String("a\u{8}b".to_string().into());
    let opts = |convention| JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "",
        compact: true,
        sort_keys: false,
        ascii: false,
        convention,
        json_sourced: false,
    };
    assert_eq!(
        format_json(&value, &opts(JsonConvention::JqCompat)),
        r#""a\bb""#
    );
    assert_eq!(
        format_json(&value, &opts(JsonConvention::JqPreserveInput)),
        r#""a\bb""#,
        "--preserve-input keeps jq's escape table (#2209)"
    );
    assert_eq!(
        format_json(&value, &opts(JsonConvention::Preserve)),
        r#""a\u0008b""#,
        "yq's bundle uses yq's escape table"
    );
}

#[test]
fn test_format_json_non_finite_number_literal_1087() {
    // A `NumberLiteral` whose source text overflows f64 to infinity
    // (`1e400`) still has its own text to fall back to -- jq mode
    // echoes the mantissa-preserving reformat (`format_number_jq_compat`
    // already handles this correctly), not `DBL_MAX` text or "null" --
    // confirmed live against jq 1.7.1, `1e400 | .` echoes `1E+400`.
    let opts = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "",
        compact: true,
        sort_keys: false,
        ascii: false,
        convention: JsonConvention::JqCompat,
        json_sourced: false,
    };
    let overflowed = OwnedValue::NumberLiteral(
        succinctly::jq::NumberRepr::Float(f64::INFINITY),
        "1e400".into(),
    );
    assert_eq!(format_json(&overflowed, &opts), "1E+400");

    // yq mode echoes the literal verbatim regardless of finiteness
    // (#1008's byte-for-byte preservation convention) -- confirmed live
    // against real yq.
    let yq_opts = JsonFormatOpts {
        convention: JsonConvention::Preserve,
        json_sourced: false,
        ..opts
    };
    assert_eq!(format_json(&overflowed, &yq_opts), "1e400");

    // NaN still has no fallback text in either mode.
    let nan_lit =
        OwnedValue::NumberLiteral(succinctly::jq::NumberRepr::Float(f64::NAN), "nan".into());
    assert_eq!(format_json(&nan_lit, &opts), "null");
}

#[test]
fn test_format_json_empty_containers() {
    let pretty = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "  ",
        compact: false,
        sort_keys: false,
        ascii: false,
        convention: JsonConvention::JqCompat,
        json_sourced: false,
    };
    assert_eq!(format_json(&OwnedValue::array(), &pretty), "[]");
    assert_eq!(
        format_json(&OwnedValue::Object(IndexMap::new().into()), &pretty),
        "{}"
    );
}

#[test]
fn test_format_json_pretty_ascii_object() {
    let mut obj = IndexMap::new();
    obj.insert(
        "é".to_string(),
        OwnedValue::array_from(vec![OwnedValue::String("ü".to_string().into())]),
    );
    let value = OwnedValue::Object(obj.into());
    let opts = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "  ",
        compact: false,
        sort_keys: false,
        ascii: true,
        convention: JsonConvention::JqCompat,
        json_sourced: false,
    };
    assert_eq!(
        format_json(&value, &opts),
        "{\n  \"\\u00e9\": [\n    \"\\u00fc\"\n  ]\n}"
    );
}

#[test]
fn test_colorize_json_arrays_keywords_numbers_escapes() {
    let out = colorize_json(r#"[false,12.5e+1,"a\"b",null]"#, &ColorScheme::default());
    // jq 1.7.1's bytes (#5473): the array color before `[` and, once more, before `]`, with
    // a reset only after the closing bracket.
    assert_eq!(
        out,
        concat!(
            "\x1b[1;39m[",
            "\x1b[0;39mfalse",
            "\x1b[0m",
            "\x1b[1;39m,",
            "\x1b[0;39m12.5e+1",
            "\x1b[0m",
            "\x1b[1;39m,",
            "\x1b[0;32m\"a\\\"b\"",
            "\x1b[0m",
            "\x1b[1;39m,",
            "\x1b[0;90mnull",
            "\x1b[0m",
            "\x1b[1;39m",
            "\x1b[1;39m]",
            "\x1b[0m",
        )
    );
}

/// #3413: a NaN's `null` spelling colors differently from a real `null`
/// -- jq wraps it in the number color, then the null color, confirmed
/// live against jq 1.7.1 on both the macOS and Linux release binaries
/// (`\e[0;39m\e[0;90mnull\e[0m\e[0m`). `format_json`'s NaN branches emit
/// [`NAN_COLOR_MARKER`] instead of a bare `null` when
/// `mark_nan_for_color` is set, and `colorize_json` is what turns that
/// back into the correctly-colored literal `null` text.
#[test]
fn test_colorize_json_nan_marker_gets_the_jq_double_wrap_3413() {
    let scheme = ColorScheme::default();
    assert_eq!(
        colorize_json(NAN_COLOR_MARKER, &scheme),
        "\x1b[0;39m\x1b[0;90mnull\x1b[0m\x1b[0m"
    );
    // A real `null` alongside a NaN marker: each keeps its own color,
    // proving the two are told apart positionally, not just in isolation.
    assert_eq!(
        colorize_json(&format!("[null,{NAN_COLOR_MARKER},1,null]"), &scheme),
        concat!(
            "\x1b[1;39m[",
            "\x1b[0;90mnull",
            "\x1b[0m",
            "\x1b[1;39m,",
            "\x1b[0;39m",
            "\x1b[0;90mnull",
            "\x1b[0m",
            "\x1b[0m",
            "\x1b[1;39m,",
            "\x1b[0;39m1",
            "\x1b[0m",
            "\x1b[1;39m,",
            "\x1b[0;90mnull",
            "\x1b[0m",
            "\x1b[1;39m",
            "\x1b[1;39m]",
            "\x1b[0m",
        )
    );
}

/// #3413: `format_json` emits [`NAN_COLOR_MARKER`] for a NaN only when
/// `mark_nan_for_color` asks for it -- the marker is not valid JSON on
/// its own, so the default (non-colorizing) behavior must still be the
/// plain `null` text every other caller of `format_json` relies on.
#[test]
fn test_format_json_nan_marker_gated_by_option_3413() {
    let nan = OwnedValue::Float(f64::NAN);
    let mut opts = JsonFormatOpts {
        indent: "",
        compact: true,
        sort_keys: false,
        ascii: false,
        convention: JsonConvention::JqCompat,
        json_sourced: false,
        mark_nan_for_color: false,
    };
    assert_eq!(format_json(&nan, &opts), "null");
    opts.mark_nan_for_color = true;
    assert_eq!(format_json(&nan, &opts), NAN_COLOR_MARKER);

    // The `NumberLiteral` arm (a parsed NaN, not a computed one) takes
    // the same path.
    let nan_literal =
        OwnedValue::NumberLiteral(succinctly::jq::NumberRepr::Float(f64::NAN), "nan".into());
    opts.mark_nan_for_color = false;
    assert_eq!(format_json(&nan_literal, &opts), "null");
    opts.mark_nan_for_color = true;
    assert_eq!(format_json(&nan_literal, &opts), NAN_COLOR_MARKER);
}

/// #3110: the `:` takes the object color and the `,` its enclosing
/// container's color (array vs object), exactly as jq colors them.
/// Uses a custom scheme where objects (`1;37`) and arrays (`1;36`)
/// differ, so the two container colors are distinguishable -- with the
/// default scheme both are `1;39` and a wrong assignment would be
/// invisible. All rows byte-confirmed against jq 1.7.1 under the same
/// `JQ_COLORS`.
#[test]
fn test_colorize_json_wraps_separators_3110() {
    let scheme = ColorScheme::from_spec("1;31:1;32:1;33:1;34:1;35:1;36:1;37:1;30").unwrap();

    // Object: `{`, `}`, `:` and the `,` all take the object color. The bytes are
    // jq 1.7.1's (#5473): no reset after `{` or `,`, one before each key and after each
    // `:`, the color again after each value and before `}`.
    assert_eq!(
        colorize_json(r#"{"a":1,"b":2}"#, &scheme),
        concat!(
            "\x1b[1;37m{",
            "\x1b[0m",
            "\x1b[1;30m\"a\"",
            "\x1b[0m",
            "\x1b[1;37m:",
            "\x1b[0m",
            "\x1b[1;34m1",
            "\x1b[0m",
            "\x1b[1;37m,",
            "\x1b[0m",
            "\x1b[1;30m\"b\"",
            "\x1b[0m",
            "\x1b[1;37m:",
            "\x1b[0m",
            "\x1b[1;34m2",
            "\x1b[0m",
            "\x1b[1;37m",
            "\x1b[1;37m}",
            "\x1b[0m",
        )
    );

    // Array: `[`, `]` and the `,`s all take the array color.
    assert_eq!(
        colorize_json("[1,2,3]", &scheme),
        concat!(
            "\x1b[1;36m[",
            "\x1b[1;34m1",
            "\x1b[0m",
            "\x1b[1;36m,",
            "\x1b[1;34m2",
            "\x1b[0m",
            "\x1b[1;36m,",
            "\x1b[1;34m3",
            "\x1b[0m",
            "\x1b[1;36m",
            "\x1b[1;36m]",
            "\x1b[0m",
        )
    );

    // Nested: inside an object that lives in an array, the `:` and `{`
    // keep the object color while the *array's* own `,` is array-colored.
    assert_eq!(
        colorize_json(r#"[{"a":1},2]"#, &scheme),
        concat!(
            "\x1b[1;36m[",
            "\x1b[1;37m{",
            "\x1b[0m",
            "\x1b[1;30m\"a\"",
            "\x1b[0m",
            "\x1b[1;37m:",
            "\x1b[0m",
            "\x1b[1;34m1",
            "\x1b[0m",
            "\x1b[1;37m",
            "\x1b[1;37m}",
            "\x1b[0m",
            "\x1b[1;36m,",
            "\x1b[1;34m2",
            "\x1b[0m",
            "\x1b[1;36m",
            "\x1b[1;36m]",
            "\x1b[0m",
        )
    );
}

#[test]
fn test_print_build_configuration_smoke() {
    // Diagnostic output; assert it runs without panicking for both tools.
    print_build_configuration("jq");
    print_build_configuration("yq");
}

/// `depth` levels of single-element array nesting: `[[[...[Null]...]]]`.
fn linear_array_nest(depth: usize) -> OwnedValue {
    let mut v = OwnedValue::Null;
    for _ in 0..depth {
        v = OwnedValue::array_from(vec![v]);
    }
    v
}

/// #1005: `value` is a filter's evaluated output (e.g. a `reduce`
/// accumulator growing one level per iteration), which has no
/// adversarial *document* behind it — `format_json_impl` must
/// independently refuse to recurse past the same limit rather than
/// overflow the stack. Under jq's conventions it stops at jq's print depth
/// first (#5497, `format_json_writes_the_marker_past_print_depth_5497`), so
/// the limit is yq's.
#[test]
fn format_json_panics_past_nesting_depth_limit_1005() {
    use succinctly::jq::MAX_VALUE_TREE_DEPTH;

    let opts = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "",
        compact: true,
        sort_keys: false,
        ascii: false,
        convention: JsonConvention::Preserve,
        json_sourced: false,
    };

    let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
    let _ = format_json(&under, &opts);

    let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| format_json(&over, &opts)));
    assert!(
        result.is_err(),
        "format_json should panic at MAX_VALUE_TREE_DEPTH"
    );
}

/// Every kind of value, owned or read through a cursor, maps to the kind jq colors its
/// marker with, and its placeholder comes back from the colorizer as the marker in that
/// color (#5497).
#[test]
fn skipped_kind_maps_marks_and_colors_every_kind_5497() {
    use succinctly::jq::JqValue;
    use succinctly::json::light::StandardJson;
    use succinctly::json::JsonIndex;
    use SkippedKind::*;

    let owned = [
        (OwnedValue::Null, Null),
        (OwnedValue::Bool(false), False),
        (OwnedValue::Bool(true), True),
        (OwnedValue::Int(1), Number),
        (OwnedValue::Float(1.5), Number),
        (OwnedValue::String("s".into()), String),
        (OwnedValue::array_from(vec![]), Array),
        (OwnedValue::Object(IndexMap::new().into()), Object),
    ];
    for (value, kind) in &owned {
        assert_eq!(SkippedKind::of(value), *kind, "{value:?}");
    }

    let lazy: Vec<(JqValue<'_, Vec<u64>>, SkippedKind)> = vec![
        (JqValue::Null, Null),
        (JqValue::Bool(false), False),
        (JqValue::Bool(true), True),
        (JqValue::Int(1), Number),
        (JqValue::Float(1.5), Number),
        (JqValue::RawNumber(b"1"), Number),
        (JqValue::NumberLiteral("1".into()), Number),
        (JqValue::String("s".into()), String),
        (JqValue::Array(vec![]), Array),
        (JqValue::LazyIndexRange(0), Array),
        (
            JqValue::Object(succinctly::jq::ObjectMapOf::default()),
            Object,
        ),
    ];
    for (value, kind) in &lazy {
        assert_eq!(SkippedKind::of_jq_value(value), *kind);
    }
    for (text, kind) in [
        ("null", Null),
        ("false", False),
        ("true", True),
        ("1", Number),
        ("\"s\"", String),
        ("[1]", Array),
        ("{}", Object),
    ] {
        let index = JsonIndex::build(text.as_bytes());
        let cursor = index.root(text.as_bytes());
        assert_eq!(
            SkippedKind::of_jq_value(&JqValue::Cursor(cursor)),
            kind,
            "{text}"
        );
        if let StandardJson::Object(fields) = cursor.value() {
            let keys = JqValue::LazyKeysArray {
                fields,
                collapse: false,
            };
            assert_eq!(SkippedKind::of_jq_value(&keys), Array);
        }
    }

    let scheme = ColorScheme::default();
    for kind in [Null, False, True, Number, String, Array, Object] {
        assert_eq!(kind.marker(false), SKIPPED_TOO_DEEP);
        let placeholder = kind.marker(true);
        let middle = placeholder.chars().nth(1).unwrap();
        assert_eq!(SkippedKind::from_placeholder(middle), Some(kind));
        assert_eq!(
            colorize_json(placeholder, &scheme),
            format!("{}{SKIPPED_TOO_DEEP}{}", kind.color(&scheme), scheme.reset)
        );
    }
    assert_eq!(SkippedKind::from_placeholder('?'), None);
}

/// jq's conventions print anything more than jq's print depth down as the marker, or, in
/// text about to be colored, as the placeholder the colorizer turns into the marker in the
/// skipped value's color (#5497).
#[test]
fn format_json_writes_the_marker_past_print_depth_5497() {
    use succinctly::jq::JQ_MAX_PRINT_DEPTH;

    let mut opts = JsonFormatOpts {
        mark_nan_for_color: false,
        indent: "",
        compact: true,
        sort_keys: false,
        ascii: false,
        convention: JsonConvention::JqCompat,
        json_sourced: false,
    };
    let open = "[".repeat(JQ_MAX_PRINT_DEPTH + 1);
    let close = "]".repeat(JQ_MAX_PRINT_DEPTH + 1);
    let past = linear_array_nest(JQ_MAX_PRINT_DEPTH + 1);
    assert_eq!(
        format_json(&past, &opts),
        format!("{open}{SKIPPED_TOO_DEEP}{close}")
    );
    opts.mark_nan_for_color = true;
    let text = format_json(&past, &opts);
    assert_eq!(text, format!("{open}<n>{close}"));
    let colored = colorize_json(&text, &ColorScheme::default());
    let marker = format!(
        "{}{SKIPPED_TOO_DEEP}{}",
        default_colors::NULL,
        default_colors::RESET
    );
    assert!(colored.contains(&marker), "{colored}");
}

/// Pins `Terminator::from_flags`'s precedence table by name (#1711),
/// mirroring `env_config::ColorChoice::from_flags`'s own
/// `from_flags_maps_each_flag_combination` test for the identical
/// "two mutually exclusive CLI bools" shape -- nul wins if both are
/// somehow set.
#[test]
fn terminator_from_flags_maps_each_flag_combination() {
    assert_eq!(Terminator::from_flags(false, false), Terminator::Newline);
    assert_eq!(Terminator::from_flags(false, true), Terminator::None);
    assert_eq!(Terminator::from_flags(true, false), Terminator::Nul);
    assert_eq!(Terminator::from_flags(true, true), Terminator::Nul);
}
