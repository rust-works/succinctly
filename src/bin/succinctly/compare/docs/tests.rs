use super::*;
use serde_json::json;

fn run() -> Value {
    json!({
        "env": {"system": {"cpu": "Test CPU"}, "git": {"commit_short": "abc1234"}},
        "features": {"matching_pct": 98.1},
        "cli": [{"verdict": "match"}, {"verdict": "differs"}],
        "differential": [{"matching": 3, "total": 4}, {"matching": 1, "total": 1}],
        "perf": [{"speedup_primary": 2.0}, {"speedup_primary": 8.0}, {"speedup_primary": null}]
    })
}

#[test]
fn index_row_summarises_a_run() {
    assert_eq!(
        index_row("linux-x86_64", &run()),
        "| [linux-x86_64](jq-linux-x86_64.md) | Test CPU | `abc1234` | 98.1% | 1/2 | 4/5 | 4.00x |"
    );
}

#[test]
fn a_sparse_run_renders_placeholders_not_a_panic() {
    let row = index_row("p", &json!({}));
    assert!(row.contains("n/a") && row.contains("0/0"));
}

#[test]
fn the_index_is_marked_generated_and_lists_every_platform() {
    let s = index(&[("a".into(), run()), ("b".into(), run())]);
    assert!(s.starts_with("<!-- Generated"));
    assert_eq!(s.matches("| [").count(), 2);
}

#[test]
fn the_checkout_path_is_replaced_in_plain_and_escaped_forms() {
    let root = std::path::Path::new("/home/me/src/succinctly");
    let text = "a /home/me/src/succinctly/target/x b \"/home/me/src/succinctly\" c";
    assert_eq!(sanitize(text, root), "a <repo>/target/x b \"<repo>\" c");
    assert_eq!(sanitize("nothing here", root), "nothing here");
}

#[test]
fn the_platform_name_is_known() {
    assert_ne!(PLATFORM, "");
}

#[test]
fn patching_replaces_only_the_named_block() {
    let doc = "a\n<!-- compare:x -->\nold\n<!-- /compare:x -->\n\
                   <!-- compare:y -->\nkeep\n<!-- /compare:y -->\nb\n";
    let out = patch_block(doc, "x", "new\n").unwrap();
    assert_eq!(
        out,
        "a\n<!-- compare:x -->\nnew\n<!-- /compare:x -->\n\
             <!-- compare:y -->\nkeep\n<!-- /compare:y -->\nb\n"
    );
    assert_eq!(patch_block(&out, "x", "new\n").unwrap(), out);
    assert!(patch_block(doc, "z", "new").is_err());
    let reversed = "<!-- /compare:x -->\n<!-- compare:x -->\n";
    assert!(patch_block(reversed, "x", "new").is_err());
    // A second copy would never be patched and could go stale unseen.
    let twice = format!("{doc}{doc}");
    let err = patch_block(&twice, "x", "new").unwrap_err();
    assert!(err.to_string().contains("more than one"), "{err}");
}

#[test]
fn a_block_must_sit_in_the_section_for_the_runs_cpu() {
    let doc = "# Apple M1 Max\n\n**CPU**: Apple M1 Max\n\n\
                   # Apple M4 Pro\n\n**CPU**: Apple M4 Pro (12 cores)\n\n\
                   <!-- compare:jq-macos-aarch64 -->\n<!-- /compare:jq-macos-aarch64 -->\n";
    assert!(check_block_cpu(doc, "jq-macos-aarch64", "Apple M4 Pro").is_ok());
    let err = check_block_cpu(doc, "jq-macos-aarch64", "Apple M1 Max").unwrap_err();
    assert!(
        err.to_string()
            .contains("section for Apple M4 Pro (12 cores)"),
        "{err}"
    );
    let bare = "# X\n\n<!-- compare:jq-p -->\n<!-- /compare:jq-p -->\n";
    assert!(check_block_cpu(bare, "jq-p", "X").is_err());
    assert!(check_block_cpu("no block", "jq-p", "X").is_err());
}

#[test]
fn the_perf_block_names_the_timed_binary() {
    let mut v = perf_run();
    assert!(perf_block("p", &v).contains(
        "**Timed binary**: the harness itself, built with `cli,simd` plus `bench-runner`. \
             The release archives are built with `cli` alone, and no figure here is of that build"
    ));
    v["env"]["subject_is_harness"] = json!(false);
    let separate = perf_block("p", &v);
    assert!(separate.contains(
        "a separate build (not the harness), built with `cli,simd`. \
             The release archives are built with `cli` alone"
    ));
    assert!(!separate.contains("bench-runner"), "{separate}");
    // A separate build with the release's own features is what ships: no caveat.
    v["env"]["succinctly_features"] = json!(["cli"]);
    let shipped = perf_block("p", &v);
    assert!(shipped.contains("a separate build (not the harness), built with `cli`.\n"));
    assert!(!shipped.contains("release archives are built"), "{shipped}");
}

/// The index and every report say which binary the figures are of (#7385): the harness
/// carries `bench-runner`, which `env.json`'s feature list does not name, and neither it nor
/// a separate build with other features is what the release archives hold.
#[test]
fn the_index_and_the_report_line_name_the_measured_binary() {
    let harness = subject_note(true, "cli,simd,regex,serde", "G");
    assert_eq!(
        harness,
        "the harness itself, built with `cli,simd,regex,serde` plus `bench-runner`. The \
             release archives are built with `cli` alone, and no figure here is of that build; \
             `--subject` measures another build (G)"
    );
    assert_eq!(
        subject_note(false, "cli", "G"),
        "a separate build (`cli`, the features of the release archives), not the harness \
             (#5570, #7385)"
    );
    let other = subject_note(false, "cli,simd,regex,serde", "G");
    assert!(other.starts_with("a separate build (`cli,simd,regex,serde`), not the harness"));
    assert!(
        other.ends_with("no figure here is of that build (G)"),
        "{other}"
    );

    // One sentence when the platforms agree; a run without the field measured the harness.
    let mut a = perf_run();
    let mut b = perf_run();
    b["env"]
        .as_object_mut()
        .unwrap()
        .remove("subject_is_harness");
    let same = index(&[("a".into(), a.clone()), ("b".into(), b.clone())]);
    assert!(same.contains(&format!(
        "**Measured binary** (every platform): {}.\n\n| Platform |",
        subject_note(true, "cli,simd", SUBJECT_GUIDE_LINK)
    )));
    a["env"]["subject_is_harness"] = json!(false);
    let mixed = index(&[("a".into(), a), ("b".into(), b)]);
    assert!(mixed.contains("**Measured binary**, per platform:\n\n- a: a separate build"));
    assert!(
        mixed.contains("\n- b: the harness itself, built with"),
        "{mixed}"
    );
    assert!(!index(&[]).contains("Measured binary"));

    // The blocks of the root pages say it in brief, and defer to the index when runs differ.
    let harness_runs = [("a".to_string(), perf_run()), ("b".to_string(), perf_run())];
    let brief = "The measured binary is the comparison harness's own build (`cli,simd` plus \
                     `bench-runner`), not a release archive's (`cli`): \
                     [docs/compare/jq.md](docs/compare/jq.md).";
    assert!(summary_block(&harness_runs).contains(&format!("do not edit.\n\n{brief}\n\n|")));
    assert!(identity_block(&harness_runs).ends_with(brief));
    let mut separate = perf_run();
    separate["env"]["subject_is_harness"] = json!(false);
    let differing = [("a".to_string(), perf_run()), ("b".to_string(), separate)];
    let mixed_summary = summary_block(&differing);
    assert!(mixed_summary.contains("Which binary each platform measured"));
    assert!(mixed_summary.contains("`--build-subject` / `--subject`"));
    assert!(!mixed_summary.contains("The measured binary is"));

    // When every platform measured a separate `cli` build (the release archives' features),
    // the root blocks say so in one sentence without the harness caveat (#7385).
    let mut shipped_a = perf_run();
    shipped_a["env"]["subject_is_harness"] = json!(false);
    shipped_a["env"]["succinctly_features"] = json!(["cli"]);
    let shipped_b = shipped_a.clone();
    let shipped_runs = [("a".to_string(), shipped_a), ("b".to_string(), shipped_b)];
    let shipped_brief = "The measured binary is a separate `cli` build (the release archives' \
                             feature set, without `bench-runner`): \
                             [docs/compare/jq.md](docs/compare/jq.md).";
    assert!(summary_block(&shipped_runs).contains(&format!("do not edit.\n\n{shipped_brief}\n\n|")));
    assert!(identity_block(&shipped_runs).ends_with(shipped_brief));
    assert!(index(&shipped_runs).contains(&format!(
        "**Measured binary** (every platform): {}.\n\n| Platform |",
        subject_note(false, "cli", SUBJECT_GUIDE_LINK)
    )));
}

/// The generated text states the release's features, so it must follow `release.yml`; and
/// the guide section it links must exist.
#[test]
fn the_stated_release_features_are_the_release_workflows() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workflow = std::fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
    let builds: Vec<&str> = workflow
        .lines()
        .filter(|l| l.contains("cargo build") && l.contains("--release"))
        .collect();
    assert_ne!(builds.len(), 0, "release.yml has no release build");
    for line in builds {
        assert!(
            line.contains(&format!(" --features {RELEASE_FEATURES} ")),
            "release.yml builds with other features than `{RELEASE_FEATURES}`: {line}"
        );
    }
    let guide =
        std::fs::read_to_string(root.join("docs/guides/reproducing-the-jq-comparison.md")).unwrap();
    assert!(guide.contains("\n## Which binary a run measures\n"));
    assert!(SUBJECT_GUIDE_LINK.ends_with("#which-binary-a-run-measures)"));
}

/// [`reproduce_section`] of a committed run, as `report::render` calls it with the run's
/// `env` and `command`. A run with no `subject_is_harness` measured the harness.
fn reproduce_section_of(v: &Value) -> String {
    reproduce_section(
        v["env"]["subject_is_harness"].as_bool() != Some(false),
        &features_of(v),
        v["command"].as_str().unwrap_or_default(),
    )
}

/// The "Reproduce" section builds what the run measured: `manifest.toml`'s features match
/// `release.yml`'s (`RELEASE_FEATURES`), plus `bench-runner` for the harness (#7385).
#[test]
fn the_reproduce_section_builds_the_measured_features() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let (manifest, _) = super::super::manifest::Manifest::load(root).unwrap();
    let features = manifest.succinctly.features.as_str();
    assert_eq!(features, RELEASE_FEATURES);
    assert_eq!(
        reproduce_section(
            true,
            "cli,simd,regex,serde",
            "./target/release/succinctly dev compare jq --full"
        ),
        "\n## Reproduce\n\n```bash\ncargo build --release --features cli,simd,regex,serde,bench-runner\n\
             ./target/release/succinctly dev compare jq --full\n```\n"
    );
    assert_eq!(
        reproduce_section(false, features, "C"),
        "\n## Reproduce\n\n```bash\ncargo build --release --features cli,bench-runner\n\
             cargo build --release --features cli --target-dir target/subject\nC\n```\n"
    );
    // `--build-subject` builds the subject itself, so no redundant second `cargo build` line.
    assert_eq!(
        reproduce_section(
            false,
            features,
            "./target/release/succinctly dev compare jq --full --build-subject"
        ),
        "\n## Reproduce\n\n```bash\ncargo build --release --features cli,bench-runner\n\
             ./target/release/succinctly dev compare jq --full --build-subject\n```\n"
    );
    // Only a standalone `--build-subject` token skips the manual subject build line: a
    // `--subject` path that happens to contain the substring still keeps it.
    assert_eq!(
        reproduce_section(
            false,
            features,
            "./target/release/succinctly dev compare jq --full \
                 --subject target/--build-subject/succinctly --subject-features cli"
        ),
        "\n## Reproduce\n\n```bash\ncargo build --release --features cli,bench-runner\n\
             cargo build --release --features cli --target-dir target/subject\n\
             ./target/release/succinctly dev compare jq --full \
             --subject target/--build-subject/succinctly --subject-features cli\n```\n"
    );
    // Never `bench-runner` twice, and never an empty feature before it.
    assert!(
        reproduce_section(true, "cli,bench-runner", "C").contains("--features cli,bench-runner\n")
    );
    assert!(reproduce_section(true, "", "C").contains("--features bench-runner\nC\n"));
    let mut v = perf_run();
    assert_eq!(
        reproduce_section_of(&v),
        reproduce_section(true, "cli,simd", "succinctly dev compare jq --quick")
    );
    v["env"]["subject_is_harness"] = json!(false);
    assert!(reproduce_section_of(&v).contains("--target-dir target/subject\n"));
    v["command"] = json!("./target/release/succinctly dev compare jq --full --build-subject");
    assert!(!reproduce_section_of(&v).contains("--target-dir target/subject"));

    assert_eq!(
        dependencies_note(Some(52)),
        "Rust dependencies of the manifest's feature set (`cargo tree -e normal`): 52."
    );
    assert!(dependencies_note(None).ends_with(": n/a."));
}

/// A platform's committed report is written only by its own `--write-docs` run, so
/// `--render-docs` cannot add a line to it: each must carry the line the report renderer
/// gives its committed json (`report::render` writes the same call).
#[test]
fn every_committed_report_names_the_measured_binary() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("docs/compare");
    let runs = committed_runs(&dir, None).unwrap();
    assert_ne!(runs.len(), 0, "no committed run in docs/compare");
    for (p, v) in &runs {
        let report = std::fs::read_to_string(dir.join(format!("jq-{p}.md"))).unwrap();
        let line = format!(
            "\n> Measured binary: {}.\n",
            subject_note_of(v, SUBJECT_GUIDE_PATH)
        );
        assert_eq!(report.matches(&line).count(), 1, "jq-{p}.md lacks:{line}");
        // The build that section names is the one the run measured, not `bench-runner`
        // alone; and the dependency count is not called the release's.
        let reproduce = format!("\n{}\nmanifest sha256 `", reproduce_section_of(v));
        assert_eq!(
            report.matches(&reproduce).count(),
            1,
            "jq-{p}.md lacks:{reproduce}"
        );
        assert_eq!(report.matches("## Reproduce").count(), 1, "jq-{p}.md");
        let count = v["operational"]["rust_dependencies"]
            .as_u64()
            .map(|n| n as usize);
        let dependencies = format!(
            "\nA ratio near 1.00 means one thread. {}",
            dependencies_note(count)
        );
        assert_eq!(
            report.matches(&dependencies).count(),
            1,
            "jq-{p}.md lacks:{dependencies}"
        );
        assert!(!report.contains("shipped feature set"), "jq-{p}.md");
    }
    let index_doc = std::fs::read_to_string(dir.join("jq.md")).unwrap();
    assert!(
        index_doc == index(&runs),
        "docs/compare/jq.md is not the rendered index"
    );
}

/// A run that timed a stripped copy says so; one that predates #7321 has no such field and
/// renders as before, so a committed report does not change when it is re-rendered.
#[test]
fn the_perf_block_says_when_a_stripped_copy_was_timed() {
    let mut v = perf_run();
    assert!(!perf_block("p", &v).contains("stripped"));
    v["env"]["timed_binary_stripped"] = json!(false);
    assert!(!perf_block("p", &v).contains("stripped"));
    v["env"]["timed_binary_stripped"] = json!(true);
    assert!(perf_block("p", &v).contains(
        "**Timed binary**: the harness itself (timed as a copy stripped like the release \
             archive's binary), built with `cli,simd` plus `bench-runner`."
    ));
}

/// Bold marks a printed win: a ratio that prints as 1.00x is not one.
#[test]
fn bold_follows_the_printed_ratio() {
    let mut v = perf_run();
    for (i, x) in [0.996, 1.004, 1.006].into_iter().enumerate() {
        v["perf"][i]["speedup_primary"] = json!(x);
    }
    let s = perf_block("p", &v);
    let table = &s[s.find("| Query").unwrap()..];
    assert!(!table.contains("**1.00x**"), "{s}");
    assert_eq!(table.matches("1.00x").count(), 2, "{s}");
    assert!(table.contains("| **1.01x** |"), "{s}");
}

fn tool(name: &str, min: f64, median: f64) -> Value {
    json!({"tool": name, "stats": {"min_ms": min, "median_ms": median}})
}

fn perf_run() -> Value {
    let tools = json!([tool("succinctly jq", 1.0, 2.0), tool("jq-1.7.1", 4.0, 8.0)]);
    json!({
        "command": "succinctly dev compare jq --quick",
        "run_id": "r1",
        "reps": 5,
        "env": {"system": {"cpu": "Test CPU", "os_version": "Test OS"}, "git": {"commit_short": "abc1234"},
                "subject_is_harness": true, "succinctly_features": ["cli", "simd"]},
        "perf": [
            {"query": "fast", "input": "users-1mb", "tools": tools, "ratio_from_min": false,
             "speedup_primary": 4.0, "rss_ratio_primary": 0.25},
            {"query": "long", "input": "users-1mb", "tools": tools, "ratio_from_min": true,
             "speedup_primary": 4.0, "rss_ratio_primary": null},
            {"query": "slow", "input": "none", "tools": tools, "ratio_from_min": false,
             "speedup_primary": 0.25, "rss_ratio_primary": 2.0},
            {"query": "wrong", "input": "wide-1mb", "tools": tools, "ratio_from_min": false,
             "speedup_primary": null}
        ]
    })
}

/// The times beside a ratio are of the basis it was taken from, so a reader
/// can check one from the other.
#[test]
fn the_perf_block_quotes_the_basis_of_each_ratio() {
    let s = perf_block("p", &perf_run());
    let table = "\
| Query  | Input     | jq-1.7.1 (ms) | succinctly jq (ms) |    Speedup | Memory ratio |
|--------|-----------|---------------|--------------------|------------|--------------|
| `fast` | users-1mb |           8.0 |                2.0 |  **4.00x** |        0.25x |
| `long` | users-1mb |           4.0 |                1.0 | **4.00x**† |          n/a |
| `slow` | none      |           8.0 |                2.0 |      0.25x |        2.00x |
";
    assert!(s.ends_with(table), "{s}");
    assert!(
        s.contains("**1.59x** across 3 timed rows; jq-1.7.1 is faster on 1 of them"),
        "{s}"
    );
    assert!(s.contains("[jq-p.json](../compare/jq-p.json)"));
}

#[test]
fn a_differing_row_is_named_and_untimed() {
    let s = perf_block("p", &perf_run());
    assert!(s.contains("- `wrong` on `wide-1mb`"), "{s}");
    assert!(!s.contains("| `wrong`"), "{s}");
}

#[test]
fn a_sparse_run_renders_a_perf_block_not_a_panic() {
    let s = perf_block("p", &json!({}));
    assert!(s.contains("**n/a** across 0 timed rows"), "{s}");
}

#[test]
fn a_run_without_a_block_in_the_doc_is_an_error() {
    let runs = [("p".to_string(), perf_run())];
    let err = patch_benchmarks("no markers\n", &runs).unwrap_err();
    assert!(err.to_string().contains("<!-- compare:jq-p -->"), "{err}");
}

/// The blocks in the benchmarks doc are generated, so each must equal what its
/// platform's committed run renders: editing either alone fails here, and a
/// platform's first committed run fails until its section has the markers.
#[test]
fn benchmarks_doc_quotes_the_committed_results() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let runs = committed_runs(&root.join("docs/compare"), None).unwrap();
    assert_ne!(runs.len(), 0, "no committed run in docs/compare");
    let doc = std::fs::read_to_string(root.join(BENCHMARKS_DOC)).unwrap();
    let patched = patch_benchmarks(&doc, &runs).unwrap();
    assert!(
        patched == doc,
        "{BENCHMARKS_DOC} does not quote docs/compare/jq-<platform>.json: regenerate it with \
             `succinctly dev compare jq --write-docs`, never by hand"
    );
}

#[test]
fn summary_block_gives_each_tier_its_own_geomean() {
    let v = json!({
        "env": {"system": {"cpu": "Test CPU"}, "git": {"commit_short": "abc1234"}},
        "perf": [
            {"tier": "startup", "speedup_primary": 0.5, "tools": [{"tool": "succinctly jq"}, {"tool": "jq-1.7.1"}]},
            {"tier": "1mb", "speedup_primary": 2.0},
            {"tier": "1mb", "speedup_primary": 8.0},
            {"tier": "10mb", "speedup_primary": 3.0},
            {"tier": "1mb", "speedup_primary": null}
        ]
    });
    let b = summary_block(&[("linux-x86_64".into(), v)]);
    assert!(b.contains("over jq-1.7.1"), "{b}");
    assert!(
        b.contains("[Test CPU](docs/compare/jq-linux-x86_64.md)"),
        "{b}"
    );
    // 1 MB is geomean(2, 8) = 4; 100 MB has no row; all four timed rows: (0.5*2*8*3)^(1/4).
    let row = b.lines().find(|l| l.contains("[Test CPU]")).unwrap();
    assert!(
        row.contains("0.50x") && row.contains("4.00x") && row.contains("3.00x"),
        "{row}"
    );
    assert!(
        row.contains("n/a") && row.contains("2.21x") && row.contains("1 of 4"),
        "{row}"
    );
}

#[test]
fn patch_summary_replaces_only_the_marked_block() {
    let runs = vec![("p".to_string(), run())];
    let doc = "a\n<!-- compare:jq-summary -->\nold\n<!-- /compare:jq-summary -->\nz\n";
    let once = patch_summary(doc, &runs).unwrap();
    assert!(
        once.starts_with("a\n<!-- compare:jq-summary -->\n")
            && once.ends_with("<!-- /compare:jq-summary -->\nz\n")
    );
    assert!(!once.contains("old"));
    assert_eq!(patch_summary(&once, &runs).unwrap(), once, "not a fixpoint");
    assert!(patch_summary("no markers\n", &runs).is_err());
}

#[test]
fn summary_doc_quotes_the_committed_results() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let runs = committed_runs(&root.join("docs/compare"), None).unwrap();
    assert_ne!(runs.len(), 0, "no committed run in docs/compare");
    let doc = std::fs::read_to_string(root.join(SUMMARY_DOC)).unwrap();
    assert!(
        patch_summary(&doc, &runs).unwrap() == doc,
        "{SUMMARY_DOC}'s jq summary does not quote docs/compare/jq-<platform>.json: \
             regenerate it with `succinctly dev compare jq --render-docs`, never by hand"
    );
}

#[test]
fn guide_doc_quotes_the_committed_results() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let runs = committed_runs(&root.join("docs/compare"), None).unwrap();
    assert_ne!(runs.len(), 0, "no committed run in docs/compare");
    let doc = std::fs::read_to_string(root.join(GUIDE_DOC)).unwrap();
    assert!(
        patch_guide(&doc, &runs).unwrap() == doc,
        "{GUIDE_DOC}'s by-category table does not quote docs/compare/jq-<platform>.json: \
             regenerate it with `succinctly dev compare jq --render-docs`, never by hand"
    );
}

#[test]
fn patch_guide_replaces_only_the_marked_block() {
    let runs = vec![("p".to_string(), run())];
    let doc = "a\n<!-- compare:jq-categories -->\nold\n<!-- /compare:jq-categories -->\nz\n";
    let once = patch_guide(doc, &runs).unwrap();
    assert!(
        once.starts_with("a\n<!-- compare:jq-categories -->\n")
            && once.ends_with("<!-- /compare:jq-categories -->\nz\n")
    );
    assert!(!once.contains("old"));
    assert_eq!(patch_guide(&once, &runs).unwrap(), once, "not a fixpoint");
    assert!(patch_guide("no markers\n", &runs).is_err());
}

#[test]
fn every_group_has_timed_rows_in_every_committed_run() {
    // A renamed or removed query would otherwise print `n/a` into the guide and pass.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for (platform, v) in committed_runs(&root.join("docs/compare"), None).unwrap() {
        let queries: Vec<String> = v["perf"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["speedup_primary"].as_f64().is_some())
            .map(|r| r["query"].as_str().unwrap().to_string())
            .collect();
        for (name, _, keep) in QUERY_GROUPS {
            assert!(
                queries.iter().any(|q| keep(q)),
                "{name} holds no timed row of {platform}"
            );
        }
    }
}

#[test]
fn a_group_holds_no_query_another_group_holds() {
    // The test of one group is a name list or a prefix: a query in two would be counted twice.
    for row in committed_runs(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/compare"),
        None,
    )
    .unwrap()
    .iter()
    .flat_map(|(_, v)| v["perf"].as_array().cloned().unwrap_or_default())
    {
        let q = row["query"].as_str().unwrap();
        let holding = QUERY_GROUPS.iter().filter(|(_, _, keep)| keep(q)).count();
        assert!(holding <= 1, "{q} is in {holding} groups");
    }
}

fn identity_row(input: &str, tier: &str, jq: f64, us: f64) -> Value {
    json!({
        "query": "identity", "input": input, "tier": tier,
        "ratio_from_min": false, "speedup_primary": jq / us, "rss_ratio_primary": 0.5,
        "tools": [
            {"tool": "succinctly jq", "stats": {"median_ms": us, "min_ms": us}, "peak_rss_kb": 20480},
            {"tool": "jq-1.7.1", "stats": {"median_ms": jq, "min_ms": jq}, "peak_rss_kb": 40960}
        ]
    })
}

#[test]
fn identity_block_lists_the_10mb_identity_rows_fastest_first() {
    let v = json!({"env": {"system": {"cpu": "Test CPU"}}, "perf": [
        identity_row("a-10mb", "10mb", 20.0, 10.0),
        identity_row("b-10mb", "10mb", 90.0, 10.0),
        identity_row("c-1mb", "1mb", 90.0, 10.0),
        {"query": "length", "input": "d-10mb", "tier": "10mb", "speedup_primary": 5.0},
        {"query": "identity", "input": "e-10mb", "tier": "10mb", "speedup_primary": null},
    ]});
    let s = identity_block(&[("p".into(), v)]);
    assert!(
        s.starts_with("#### Test CPU (10 MB files, jq-1.7.1)\n\n"),
        "{s}"
    );
    let (a, b) = (s.find("**a**").unwrap(), s.find("**b**").unwrap());
    assert!(b < a, "9.0x must come before 2.0x:\n{s}");
    assert!(
        s.contains("9.0x") && s.contains("2.0x") && s.contains("40 MB |    20 MB"),
        "{s}"
    );
    assert!(
        !s.contains("c-1mb") && !s.contains("**c") && !s.contains("**d") && !s.contains("**e"),
        "{s}"
    );
}

#[test]
fn identity_block_skips_a_run_with_no_identity_rows() {
    let with = json!({"env": {"system": {"cpu": "X"}}, "perf": [identity_row("a-10mb", "10mb", 2.0, 1.0)]});
    let s = identity_block(&[("p".into(), json!({})), ("q".into(), with)]);
    assert_eq!(s.matches("#### ").count(), 1, "{s}");
    assert!(!identity_block(&[]).contains("####"));
}

#[test]
fn patch_readme_replaces_only_the_marked_block() {
    let runs = vec![(
        "p".to_string(),
        json!({"perf": [identity_row("a-10mb", "10mb", 2.0, 1.0)]}),
    )];
    let doc = "a\n<!-- compare:jq-identity -->\nold\n<!-- /compare:jq-identity -->\nz\n";
    let once = patch_readme(doc, &runs).unwrap();
    assert!(
        once.starts_with("a\n<!-- compare:jq-identity -->\n")
            && once.ends_with("<!-- /compare:jq-identity -->\nz\n")
    );
    assert!(!once.contains("old"));
    assert_eq!(patch_readme(&once, &runs).unwrap(), once, "not a fixpoint");
    assert!(patch_readme("no markers\n", &runs).is_err());
}

#[test]
fn readme_quotes_the_committed_results() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let runs = committed_runs(&root.join("docs/compare"), None).unwrap();
    assert_ne!(runs.len(), 0, "no committed run in docs/compare");
    let doc = std::fs::read_to_string(root.join(README_DOC)).unwrap();
    assert!(
        patch_readme(&doc, &runs).unwrap() == doc,
        "{README_DOC}'s jq identity table does not quote docs/compare/jq-<platform>.json: \
             regenerate it with `succinctly dev compare jq --render-docs`, never by hand"
    );
}
