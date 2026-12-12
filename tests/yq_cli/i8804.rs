//! #8804: `succinctly yq` rejects disallowed YAML control characters (C0 bytes `0x00..=0x1F` other
//! than TAB, LF, and CR, plus UTF-8 `U+FFFE` and `U+FFFF`) at parse time, matching `yq v4.53.3`.
//!
//! Covers:
//! - Every rejected C0 byte and `U+FFFE`/`U+FFFF` across scalar, key, comment, block, and flow
//!   contexts, for every filter (including `1+1`).
//! - Accepted bytes: TAB, LF, CR, DEL (`0x7F`), C1 (`U+0080..=U+009F`), BOM (`U+FEFF`), `U+FFFD`,
//!   `U+FDD0`, `U+1FFFE`, and escaped `\x01`/`\u0001`.
//! - Header-preprocess boundaries: leading `# \x01`, `--header-preprocess=false` (including
//!   comment-only `# \x01\n`), leading BOM + `# \x01`, `--eval-all` file 0 vs later files,
//!   `--- # c\n\x01\na: 1\n`, `--- # c\na: \x01\nb: 2\n`, `--- # c\na: 1\n\x01\nb: 2\n`,
//!   `--- --- \x0b\na: 1\n`, `\x0b\na: 1\n`, and `\x0c\na: 1\n`.
//! - Routes: `load()`, `from_yaml`, `env()`, `--front-matter=extract`.
//! - Opt-outs: `-p json`, `-p props`, `-p xml`, `-p csv` (plain comment/cell vs flow cell),
//!   `from_props`/`from_xml`/`from_csv`, `yq-locate`, and `succinctly jq`.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

fn run_yq_bytes(
    flags: &[&str],
    filter: &str,
    stdin: &[u8],
    files: &[(&str, &[u8])],
    env_vars: &[(&str, &str)],
) -> Result<(Vec<u8>, String, i32)> {
    let dir = TempDir::new()?;
    let mut paths = Vec::with_capacity(files.len());
    for (name, content) in files {
        let p = dir.path().join(name);
        std::fs::write(&p, content)?;
        paths.push(p);
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    cmd.arg("yq")
        .args(flags)
        .arg(filter)
        .args(&paths)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env_vars {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn()?;
    let mut pipe = child.stdin.take().expect("stdin is piped");
    let _ = pipe.write_all(stdin);
    drop(pipe);
    let output = child.wait_with_output()?;
    Ok((
        output.stdout,
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn rejected_c0_bytes_and_noncharacters_fail_at_parse_time_8804() -> Result<()> {
    // Every disallowed C0 byte (0x00..=0x1F except TAB, LF, CR) fails across scalar, key,
    // comment, block, and flow contexts, even for closed filters like `1+1`.
    for byte in 0x00u8..=0x1F {
        if matches!(byte, b'\t' | b'\n' | b'\r') {
            continue;
        }
        let doc = [b"a: \"x".as_slice(), &[byte], b"y\"\n"].concat();
        for filter in [".", "1+1"] {
            let (out, err, code) = run_yq_bytes(&[], filter, &doc, &[], &[])?;
            assert_eq!(code, 1, "byte {byte:#04x} filter={filter} err={err}");
            assert!(out.is_empty(), "byte {byte:#04x} filter={filter}");
            assert!(
                err.contains("control characters are not allowed"),
                "byte {byte:#04x} filter={filter} err={err}"
            );
        }
    }

    // Context sweep with SOH (0x01), U+FFFE, and U+FFFF.
    for (label, payload) in [
        ("soh", &b"\x01"[..]),
        ("fffe", "\u{fffe}".as_bytes()),
        ("ffff", "\u{ffff}".as_bytes()),
    ] {
        let contexts: [(&str, &[u8], &[u8]); 9] = [
            ("dq_val", b"a: \"x", b"y\"\n"),
            ("sq_val", b"a: 'x", b"y'\n"),
            ("plain_val", b"a: x", b"y\n"),
            ("lit_block", b"a: |\n  x", b"y\n"),
            ("fold_block", b"a: >\n  x", b"y\n"),
            ("key", b"k", b"y: 1\n"),
            ("comment", b"a: 1 # x", b"y\n"),
            ("flow_seq", b"[x", b"y]\n"),
            ("flow_map", b"{a: x", b"y}\n"),
        ];
        for (ctx, pre, suf) in contexts {
            let doc = [pre, payload, suf].concat();
            let (out, err, code) = run_yq_bytes(&[], ".", &doc, &[], &[])?;
            assert_eq!(code, 1, "{label} in {ctx}: err={err}");
            assert!(out.is_empty(), "{label} in {ctx}");
            assert!(
                err.contains("control characters are not allowed"),
                "{label} in {ctx}: err={err}"
            );
        }
    }
    Ok(())
}

#[test]
fn allowed_bytes_and_escaped_controls_stay_accepted_8804() -> Result<()> {
    for (label, doc) in [
        ("tab", "a: \"x\ty\"\n"),
        ("lf", "a: \"x\ny\"\n"),
        ("crlf", "a: 1\r\nb: 2\r\n"),
        ("del", "a: \"x\x7fy\"\n"),
        ("c1_80", "a: \"x\u{0080}y\"\n"),
        ("c1_85_nel", "a: \"x\u{0085}y\"\n"),
        ("c1_9f", "a: \"x\u{009f}y\"\n"),
        ("bom_mid", "a: \"x\u{feff}y\"\n"),
        ("fffd", "a: \"x\u{fffd}y\"\n"),
        ("fdd0", "a: \"x\u{fdd0}y\"\n"),
        ("1fffe", "a: \"x\u{1fffe}y\"\n"),
        ("escaped_x01", "a: \"x\\x01y\"\n"),
        ("escaped_u0001", "a: \"x\\u0001y\"\n"),
    ] {
        let (_out, err, code) = run_yq_stdin_with_stderr(".", doc, &[])?;
        assert_eq!(code, 0, "{label}: {err}");
    }
    Ok(())
}

#[test]
fn header_preprocess_and_eval_all_boundaries_match_yq_8804() -> Result<()> {
    // Default `--header-preprocess=true`: slurped leading lines are accepted.
    let accepted_header: &[(&str, &[u8])] = &[
        ("leading_comment_soh", b"# \x01\na: 1\n"),
        ("leading_comment_vt", b"# \x0b\na: 1\n"),
        ("leading_comment_ff", b"# \x0c\na: 1\n"),
        ("comment_only_soh", b"# \x01\n"),
        ("marker_nl_comment_soh", b"---\n# \x01\na: 1\n"),
        ("marker_c_glued_soh", b"--- # c\n\x01\na: 1\n"),
        ("marker_c_glued_kv_soh", b"--- # c\na: \x01\nb: 2\n"),
        ("pct_yaml_soh", b"%YAML 1.2 \x01\na: 1\n"),
    ];
    for &(label, doc) in accepted_header {
        let (_out, err, code) = run_yq_bytes(&[], ".", doc, &[], &[])?;
        assert_eq!(code, 0, "{label}: {err}");
    }

    // Slurped VT/FF lines pass the #8804 control-character pre-scan (`slurped_header_end` skips
    // them), even where the underlying YAML parser does not treat standalone VT/FF as blank lines.
    let slurped_vt_ff: &[(&str, &[u8])] = &[
        ("vt_blank_line", b"\x0b\na: 1\n"),
        ("ff_blank_line", b"\x0c\na: 1\n"),
        ("marker_vt_sep", b"--- \x0b\na: 1\n"),
        ("marker_ff_sep", b"--- \x0c\na: 1\n"),
    ];
    for &(label, doc) in slurped_vt_ff {
        let (_out, err, _code) = run_yq_bytes(&[], ".", doc, &[], &[])?;
        assert!(
            !err.contains("control characters are not allowed"),
            "{label}: unexpected control-char refusal: {err}"
        );
    }

    // Rejected under default `--header-preprocess=true`: control lands past slurped header.
    let rejected_header: &[(&str, &[u8])] = &[
        ("bom_leading_comment_soh", b"\xef\xbb\xbf# \x01\na: 1\n"),
        ("bom_comment_only_soh", b"\xef\xbb\xbf# \x01\n"),
        ("bom_marker_soh", b"\xef\xbb\xbf---\n# \x01\n"),
        ("marker_marker_vt", b"--- --- \x0b\na: 1\n"),
        ("marker_c_a_then_soh", b"--- # c\na: 1\n\x01\nb: 2\n"),
        ("marker_c_soh_then_stx", b"--- # c\n\x01\n\x02\na: 1\n"),
        ("pct_tag_soh", b"%TAG !e! tag:ex \x01\n---\na: 1\n"),
    ];
    for &(label, doc) in rejected_header {
        let (out, err, code) = run_yq_bytes(&[], ".", doc, &[], &[])?;
        assert_eq!(code, 1, "{label}: err={err}");
        assert!(out.is_empty(), "{label}");
        assert!(
            err.contains("control characters are not allowed"),
            "{label}: err={err}"
        );
    }

    // `--header-preprocess=false`: checked from byte 0, including comment-only text.
    let nohp_cases: &[(&str, &[u8])] = &[
        ("nohp_leading_comment_soh", b"# \x01\na: 1\n"),
        ("nohp_comment_only_soh", b"# \x01\n"),
        ("nohp_marker_c_soh", b"--- # c\n\x01\na: 1\n"),
    ];
    for &(label, doc) in nohp_cases {
        let (out, err, code) = run_yq_bytes(&["--header-preprocess=false"], ".", doc, &[], &[])?;
        assert_eq!(code, 1, "{label}: err={err}");
        assert!(out.is_empty(), "{label}");
        assert!(
            err.contains("control characters are not allowed"),
            "{label}: err={err}"
        );
    }
    // Valid comment-only text under `--header-preprocess=false` keeps its formatting.
    let (out, err, code) = run_yq_bytes(&["--header-preprocess=false"], ".", b"# ok\n", &[], &[])?;
    assert_eq!((code, out.as_slice()), (0, b"# ok\n".as_slice()), "{err}");

    // `--eval-all`: file 0 slurps its header; later files check from byte 0.
    let ok: &[u8] = b"a: 1\n";
    let hdr_soh: &[u8] = b"# \x01\nb: 2\n";
    let mrk_soh: &[u8] = b"---\n# \x01\n";
    let cmt_soh: &[u8] = b"# \x01\n";

    let (_out, err, code) = run_yq_bytes(
        &["ea"],
        ".",
        b"",
        &[("f0.yaml", hdr_soh), ("f1.yaml", ok)],
        &[],
    )?;
    assert_eq!(code, 0, "ea file 0 hdr_soh: {err}");

    for (label, later) in [
        ("ea_later_hdr_soh", hdr_soh),
        ("ea_later_mrk_soh", mrk_soh),
        ("ea_later_cmt_soh", cmt_soh),
    ] {
        let (out, err, code) = run_yq_bytes(
            &["ea"],
            ".",
            b"",
            &[("f0.yaml", ok), ("f1.yaml", later)],
            &[],
        )?;
        assert_eq!(code, 1, "{label}: err={err}");
        assert!(out.is_empty(), "{label}");
        assert!(
            err.contains("control characters are not allowed"),
            "{label}: err={err}"
        );
    }

    let (out, err, code) = run_yq_bytes(
        &["ea", "--header-preprocess=false"],
        ".",
        b"",
        &[("f0.yaml", hdr_soh), ("f1.yaml", ok)],
        &[],
    )?;
    assert_eq!(code, 1, "ea nohp file 0: err={err}");
    assert_eq!(out, b"");
    assert!(err.contains("control characters are not allowed"), "{err}");

    // `ea -i` on a glued leading-marker header (`--- # c\n\x01\na: 1\n`) succeeds in both 1-file
    // and 2-file invocations (matching `yq v4.53.3`).
    let glued_hdr: &[u8] = b"--- # c\n\x01\na: 1\n";
    let (_out, err, code) = run_yq_bytes(&["ea", "-i"], ".", b"", &[("f0.yaml", glued_hdr)], &[])?;
    assert_eq!(code, 0, "ea -i 1-file glued hdr: {err}");
    let (_out, err, code) = run_yq_bytes(
        &["ea", "-i"],
        ".",
        b"",
        &[("f0.yaml", glued_hdr), ("f1.yaml", ok)],
        &[],
    )?;
    assert_eq!(code, 0, "ea -i 2-file glued hdr: {err}");
    Ok(())
}

#[test]
fn load_from_yaml_env_and_front_matter_routes_match_yq_8804() -> Result<()> {
    // `load("f.yaml")` checks from byte 0 (header and body both fail).
    let dir = TempDir::new()?;
    let hdr_path = dir.path().join("hdr.yaml");
    let body_path = dir.path().join("body.yaml");
    std::fs::write(&hdr_path, b"# \x01\na: 1\n")?;
    std::fs::write(&body_path, b"a: \x01\n")?;
    for (label, path) in [("load_hdr", &hdr_path), ("load_body", &body_path)] {
        let filter = format!("load(\"{}\")", path.display());
        let (_out, err, code) = run_yq_bytes(&["-n"], &filter, b"", &[], &[])?;
        assert_eq!(code, 1, "{label}: err={err}");
        assert!(
            err.contains("control characters are not allowed"),
            "{label}: err={err}"
        );
    }

    // `from_yaml` (fed raw 0x01 bytes via `load_str` because yq filter strings keep `\u0001`
    // literal, #4916): slurped header accepted by default, rejected under
    // `--header-preprocess=false`; body rejected in both modes.
    let from_yaml_hdr = format!("load_str(\"{}\") | from_yaml", hdr_path.display());
    let from_yaml_body = format!("load_str(\"{}\") | from_yaml", body_path.display());

    let (out, err, code) = run_yq_bytes(&["-n", "-o=json", "-I=0"], &from_yaml_hdr, b"", &[], &[])?;
    assert_eq!(code, 0, "from_yaml hdr: {err}");
    assert_eq!(out, b"{\"a\":1}\n");

    let (_out, err, code) = run_yq_bytes(
        &["--header-preprocess=false", "-n"],
        &from_yaml_hdr,
        b"",
        &[],
        &[],
    )?;
    assert_eq!(code, 1, "from_yaml hdr nohp: err={err}");
    assert!(
        err.contains("control characters are not allowed"),
        "from_yaml hdr nohp: err={err}"
    );

    let (_out, err, code) = run_yq_bytes(&["-n"], &from_yaml_body, b"", &[], &[])?;
    assert_eq!(code, 1, "from_yaml body: err={err}");
    assert!(
        err.contains("control characters are not allowed"),
        "from_yaml body: err={err}"
    );

    // `env(X)`: slurped header accepted by default, rejected under `--header-preprocess=false`;
    // body rejected.
    let (out, err, code) = run_yq_bytes(
        &["-n", "-o=json", "-I=0"],
        "env(X)",
        b"",
        &[],
        &[("X", "# \x01\na: 1\n")],
    )?;
    assert_eq!(code, 0, "env hdr: {err}");
    assert_eq!(out, b"{\"a\":1}\n");

    let (_out, err, code) = run_yq_bytes(
        &["--header-preprocess=false", "-n"],
        "env(X)",
        b"",
        &[],
        &[("X", "# \x01\na: 1\n")],
    )?;
    assert_eq!(code, 1, "env hdr nohp: err={err}");
    assert!(
        err.contains("control characters are not allowed"),
        "env hdr nohp: err={err}"
    );

    let (_out, err, code) = run_yq_bytes(&["-n"], "env(X)", b"", &[], &[("X", "a: \x01\n")])?;
    assert_eq!(code, 1, "env body: err={err}");
    assert!(
        err.contains("control characters are not allowed"),
        "env body: err={err}"
    );

    // `--front-matter=extract`: slurped header accepted, body rejected; `--header-preprocess=false`,
    // single-BOM, and double-BOM reject header control too.
    let (_out, err, code) = run_yq_bytes(
        &["--front-matter=extract"],
        ".",
        b"---\n# \x01\na: 1\n---\nbody\n",
        &[],
        &[],
    )?;
    assert_eq!(code, 0, "fm hdr: {err}");

    let fm_rejected: &[(&str, &[&str], &[u8])] = &[
        (
            "fm_body",
            &["--front-matter=extract"],
            b"---\na: \x01\n---\nbody\n",
        ),
        (
            "fm_nohp_hdr",
            &["--header-preprocess=false", "--front-matter=extract"],
            b"---\n# \x01\na: 1\n---\nbody\n",
        ),
        (
            "fm_bom_hdr",
            &["--front-matter=extract"],
            b"\xef\xbb\xbf---\n# \x01\na: 1\n---\nbody\n",
        ),
        (
            "fm_double_bom_hdr",
            &["--front-matter=extract"],
            b"\xef\xbb\xbf\xef\xbb\xbf---\n# \x01\na: 1\n---\nbody\n",
        ),
    ];
    for &(label, flags, input) in fm_rejected {
        let (_out, err, code) = run_yq_bytes(flags, ".", input, &[], &[])?;
        assert_eq!(code, 1, "{label}: err={err}");
        assert!(
            err.contains("control characters are not allowed"),
            "{label}: err={err}"
        );
    }
    Ok(())
}

#[test]
fn non_yaml_formats_yq_locate_and_jq_opt_out_8804() -> Result<()> {
    // `-p json` accepts raw `\x01` inside a JSON string (matching yq's go-json reader).
    let (_out, err, code) = run_yq_bytes(&["-p=json"], ".", b"{\"a\":\"x\x01y\"}\n", &[], &[])?;
    assert_eq!(code, 0, "-p json: {err}");

    // `-p props` comment containing `\x01` stays accepted.
    let (out, err, code) = run_yq_bytes(
        &["-p=props", "-o=json", "-I=0"],
        ".",
        b"a = 1\n# hi\x01\nb = 2\n",
        &[],
        &[],
    )?;
    assert_eq!(code, 0, "-p props: {err}");
    assert_eq!(out, b"{\"a\":\"1\",\"b\":\"2\"}\n");

    // `-p xml` interior comment containing `\x01` stays accepted.
    let (out, err, code) = run_yq_bytes(
        &["-p=xml", "-o=json", "-I=0"],
        ".",
        b"<a><b>1</b><!-- hi\x01 --><c>2</c></a>",
        &[],
        &[],
    )?;
    assert_eq!(code, 0, "-p xml: {err}");
    assert_eq!(out, b"{\"a\":{\"b\":\"1\",\"c\":\"2\"}}\n");

    // `-p csv`: plain `# hi\x01` cell stays accepted, while flow cell `["hi\x01"]` stays strict
    // and falls back to string (matching yq v4.53.3).
    let (_out, err, code) = run_yq_bytes(&["-p=csv"], ".", b"a,b\n1,# hi\x01\n", &[], &[])?;
    assert_eq!(code, 0, "-p csv plain: {err}");

    let (out, err, code) = run_yq_bytes(
        &["-p=csv", "-o=json", "-I=0"],
        ".",
        b"a,b\n1,\"[\"\"hi\x01\"\"]\"\n",
        &[],
        &[],
    )?;
    assert_eq!(code, 0, "-p csv flow: {err}");
    assert_eq!(out, b"[{\"a\":1,\"b\":\"[\\\"hi\\u0001\\\"]\"}]\n");

    // `-p tsv` and `-p ini` comments/cells containing raw `\x01` stay accepted.
    let (_out, err, code) = run_yq_bytes(&["-p=tsv"], ".", b"a\tb\n1\t# hi\x01\n", &[], &[])?;
    assert_eq!(code, 0, "-p tsv: {err}");

    let (out, err, code) = run_yq_bytes(
        &["-p=ini", "-o=json", "-I=0"],
        ".",
        b"[sec]\n; hi\x01\na = 1\n",
        &[],
        &[],
    )?;
    assert_eq!(code, 0, "-p ini: {err}");
    assert_eq!(out, b"{\"sec\":{\"a\":\"1\"}}\n");

    // `from_props`, `from_xml`, `from_csv` (fed raw 0x01 via `load_str`), plus `load_props` and
    // `load_xml`, stay permissive on control bytes in decoded comments/cells.
    let dir = TempDir::new()?;
    let props_file = dir.path().join("f.props");
    let xml_file = dir.path().join("f.xml");
    let csv_file = dir.path().join("f.csv");
    std::fs::write(&props_file, b"a = 1\n# hi\x01\nb = 2\n")?;
    std::fs::write(&xml_file, b"<a><b>1</b><!-- hi\x01 --><c>2</c></a>")?;
    std::fs::write(&csv_file, b"a,b\n1,# hi\x01\n")?;

    for (label, expr) in [
        (
            "from_props",
            format!("load_str(\"{}\") | from_props", props_file.display()),
        ),
        (
            "from_xml",
            format!("load_str(\"{}\") | from_xml", xml_file.display()),
        ),
        (
            "from_csv",
            format!("load_str(\"{}\") | from_csv", csv_file.display()),
        ),
        (
            "load_props",
            format!("load_props(\"{}\")", props_file.display()),
        ),
        ("load_xml", format!("load_xml(\"{}\")", xml_file.display())),
    ] {
        let (_out, err, code) = run_yq_bytes(&["-n"], &expr, b"", &[], &[])?;
        assert_eq!(code, 0, "{label}: {err}");
    }

    // `yq-locate` opts out so diagnostic offset lookup keeps working lossily.
    let locate_file = dir.path().join("bad.yaml");
    std::fs::write(&locate_file, b"a: \"x\x01y\"\nb: 2\n")?;
    let locate_out = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq-locate", "--offset", "12"])
        .arg(&locate_file)
        .output()?;
    assert_eq!(
        locate_out.status.code(),
        Some(0),
        "yq-locate stderr: {}",
        String::from_utf8_lossy(&locate_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&locate_out.stdout).trim(), ".[0].b");

    // `succinctly jq` is untouched (escaped C0 and raw U+FFFE in JSON stay accepted, matching jq).
    let (jq_out, jq_code) = run_jq_stdin(".a", "{\"a\":\"x\\u0001y\"}\n", &["-c"])?;
    assert_eq!(jq_code, 0);
    assert_eq!(jq_out, "\"x\\u0001y\"\n");
    let (jq_fffe_out, jq_fffe_code) = run_jq_stdin(".a", "{\"a\":\"x\u{fffe}y\"}\n", &["-c"])?;
    assert_eq!(jq_fffe_code, 0);
    assert_eq!(jq_fffe_out, "\"x\u{fffe}y\"\n");
    Ok(())
}
