use super::*;

fn entry(id: &str) -> Entry {
    Entry {
        id: id.into(),
        category: "to-triage".into(),
        reason: "r".into(),
        issue: None,
        platform: None,
        volatile: false,
        subject_class: None,
        reference_class: None,
    }
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn unlisted_and_stale_are_both_reported() {
    let e = [entry("cli:a"), entry("cli:b")];
    let o = check(&e, &set(&["cli:b", "cli:c"]), &["cli"]);
    assert_eq!(
        (o.unlisted, o.stale),
        (vec!["cli:c".into()], vec!["cli:a".into()])
    );
    assert!(check(&e, &set(&["cli:a", "cli:b"]), &["cli"]).is_clean());
}

#[test]
fn an_entry_for_another_os_is_not_stale_here() {
    let mut other = entry("cli:a");
    other.platform = Some("not-this-os".into());
    let mut here = entry("cli:b");
    here.platform = Some(std::env::consts::OS.into());
    assert!(check(&[other.clone(), here.clone()], &set(&["cli:b"]), &["cli"]).is_clean());
    let o = check(&[here], &set(&[]), &["cli"]);
    assert_eq!(o.stale, ["cli:b"]);
}

#[test]
fn a_volatile_entry_is_expected_but_not_stale_when_absent() {
    let mut v = entry("robust:slow");
    v.volatile = true;
    assert!(check(&[v.clone()], &set(&[]), &["robust"]).is_clean());
    assert!(check(&[v.clone()], &set(&["robust:slow"]), &["robust"]).is_clean());
    let o = check(&[v], &set(&["robust:other"]), &["robust"]);
    assert_eq!((o.unlisted, o.stale), (vec!["robust:other".into()], vec![]));
}

#[test]
fn a_partial_run_does_not_call_other_suites_stale() {
    let e = [entry("cli:a"), entry("features:x/0")];
    assert!(check(&e, &set(&["cli:a"]), &["cli"]).is_clean());
}

#[test]
fn an_id_is_the_path_with_the_arity_dotted() {
    for (suite, file, id) in [
        ("cli", "version.toml", "cli:version"),
        ("cli", "help-exit.toml", "cli:help-exit"),
        ("features", "strftime.1.toml", "features:strftime/1"),
        (
            "features",
            "get_jq_origin.0.toml",
            "features:get_jq_origin/0",
        ),
        ("since-secondary", "add.1.toml", "since-secondary:add/1"),
        ("upstream-jq.test", "1942.toml", "upstream-jq.test:1942"),
        ("upstream-man.test", "12.toml", "upstream-man.test:12"),
    ] {
        assert_eq!(id_of(suite, file).unwrap(), id);
    }
    for (suite, file) in [
        ("cli", "version.json"),
        ("cli", "version"),
        ("cli", ".toml"),
        ("cli", "a b.toml"),
        ("cli", "a:b.toml"),
        ("cli", "a.b.toml"),
        ("cli", "a..1.toml"),
        ("cli", "a.1.2.toml"),
        ("", "a.toml"),
        ("c li", "a.toml"),
        (".hidden", "a.toml"),
        ("upstream-jq.test", "a.b.toml"),
        ("upstream:jq.test", "a.toml"),
    ] {
        assert!(id_of(suite, file).is_err(), "{suite}/{file}");
    }
}

#[test]
fn an_entry_file_is_the_other_fields_and_nothing_else() {
    let ok = "category='to-triage'\nreason='y'\nissue='#1'\nplatform='linux'\nvolatile=true\n";
    let e = parse_entry("robust", "slow.toml", ok).unwrap();
    assert_eq!(
        (
            e.id.as_str(),
            e.issue.as_deref(),
            e.platform.as_deref(),
            e.volatile
        ),
        ("robust:slow", Some("#1"), Some("linux"), true)
    );
    // The id is the path, so a second copy of it is refused.
    assert!(parse_entry("cli", "a.toml", &format!("id='cli:a'\n{ok}")).is_err());
    assert!(parse_entry("cli", "a.toml", "category='to-triage'\n").is_err());
    assert!(parse_entry("cli", "a.toml", &ok.replace("to-triage", "whatever")).is_err());
    assert!(parse_entry("cli", "a.toml", &format!("{ok}extra='x'\n")).is_err());
}

const ROBUST: &str = "category='by-design'\nreason='y'\n";

fn robust(extra: &str) -> Result<Entry> {
    parse_entry("robust", "p.toml", &format!("{ROBUST}{extra}"))
}

/// One class, a list, or a table per OS; absent means unchecked.
#[test]
fn an_entry_states_the_classes_it_accepts_in_three_shapes() {
    let none = robust("").unwrap();
    assert_eq!((none.subject_class, none.reference_class), (None, None));
    let e = robust("subject_class = 'error'\nreference_class = ['crash', 'timeout']\n").unwrap();
    assert_eq!(
        e.subject_class,
        Some(Classes::Everywhere(vec![Class::Error]))
    );
    assert_eq!(
        e.reference_class,
        Some(Classes::Everywhere(vec![Class::Crash, Class::Timeout]))
    );
    let e = robust("subject_class = { linux = 'timeout', macos = ['error', 'ok'] }\n").unwrap();
    let spec = e.subject_class.unwrap();
    assert_eq!(spec.on("linux"), Some(&[Class::Timeout][..]));
    assert_eq!(spec.on("macos"), Some(&[Class::Error, Class::Ok][..]));
    // An OS the table does not name is not checked.
    assert_eq!(spec.on("freebsd"), None);
    // An entry restricted to one OS may name that OS in the table.
    let e = robust("platform = 'linux'\nsubject_class = { linux = 'crash' }\n").unwrap();
    assert_eq!(
        e.subject_class.unwrap().on("linux"),
        Some(&[Class::Crash][..])
    );
}

#[test]
fn a_class_field_the_loader_cannot_check_is_a_load_error() {
    for (extra, needle) in [
        ("subject_class = 'crashed'\n", "unknown class `crashed`"),
        ("subject_class = 'Crash'\n", "unknown class `Crash`"),
        (
            "reference_class = ['crash', 'abort']\n",
            "unknown class `abort`",
        ),
        (
            "subject_class = { linux = 'signal' }\n",
            "unknown class `signal`",
        ),
        ("subject_class = 1\n", "a class is a string"),
        ("subject_class = ['error', 2]\n", "a class is a string"),
        ("subject_class = []\n", "an empty list"),
        ("subject_class = {}\n", "an empty table"),
        ("subject_class = { linux = [] }\n", "an empty list"),
        ("subject_class = ['error', 'error']\n", "listed twice"),
        ("subject_class = { macosx = 'error' }\n", "`macosx` is not"),
        (
            "platform = 'linux'\nsubject_class = { macos = 'error' }\n",
            "names `macos`",
        ),
        ("subject_classes = 'error'\n", "unknown field"),
    ] {
        let err = format!("{:#}", robust(extra).unwrap_err());
        assert!(err.contains(needle), "{extra}: {err}");
    }
    // The message names the entry and the field.
    let err = format!("{:#}", robust("reference_class = 'x'\n").unwrap_err());
    assert!(
        err.contains("`robust:p`") && err.contains("`reference_class`"),
        "{err}"
    );
    // Only a robustness row has a class.
    let err = parse_entry(
        "cli",
        "p.toml",
        &format!("{ROBUST}subject_class = 'error'\n"),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("only a `robust` entry"), "{err}");
}

fn classed(id: &str, subject: Option<Classes>, reference: Option<Classes>) -> Entry {
    Entry {
        subject_class: subject,
        reference_class: reference,
        ..entry(id)
    }
}

/// No mismatch.
const NONE: [ClassMismatch; 0] = [];

fn row(id: &str, reference: Class, subject: Class) -> (String, Class, Class) {
    (id.into(), reference, subject)
}

/// The case of #7891: the row still differs, so its id is neither unlisted nor stale, and
/// only the class says that succinctly now dies on a signal.
#[test]
fn a_row_that_changes_class_under_an_unchanged_id_is_reported() {
    let e = [classed(
        "robust:m",
        Some(Classes::Everywhere(vec![Class::Error])),
        Some(Classes::Everywhere(vec![Class::Ok])),
    )];
    let ids = set(&["robust:m"]);
    assert!(check(&e, &ids, &["robust"]).is_clean());
    assert_eq!(
        check_classes(&e, &[row("robust:m", Class::Ok, Class::Error)]),
        NONE
    );
    let moved = check_classes(&e, &[row("robust:m", Class::Ok, Class::Crash)]);
    assert_eq!(
        moved,
        [ClassMismatch {
            id: "robust:m".into(),
            tool: "subject",
            expected: vec![Class::Error],
            observed: Class::Crash,
        }]
    );
    assert_eq!(
        moved[0].to_string(),
        "robust:m: subject class `crash`, expected `error`"
    );
    // A mismatch fails the run like an unlisted divergence.
    let mut o = check(&e, &ids, &["robust"]);
    o.class = moved;
    assert!(!o.is_clean());
    // The reference is judged by its own field, and both can be wrong at once.
    let both = check_classes(&e, &[row("robust:m", Class::Timeout, Class::Ok)]);
    let said: Vec<String> = both.iter().map(ToString::to_string).collect();
    assert_eq!(
        said,
        [
            "robust:m: reference class `timeout`, expected `ok`",
            "robust:m: subject class `ok`, expected `error`"
        ]
    );
}

#[test]
fn a_list_accepts_each_of_its_classes_and_names_them_all_on_a_mismatch() {
    let e = [classed(
        "robust:m",
        Some(Classes::Everywhere(vec![Class::Error, Class::Crash])),
        None,
    )];
    for ok in [Class::Error, Class::Crash] {
        assert_eq!(check_classes(&e, &[row("robust:m", Class::Ok, ok)]), NONE);
    }
    let m = check_classes(&e, &[row("robust:m", Class::Ok, Class::Timeout)]);
    assert_eq!(
        m[0].to_string(),
        "robust:m: subject class `timeout`, expected `error` or `crash`"
    );
}

/// Without the field an entry behaves as it did before the field existed, whatever the
/// classes are; so does a row with no entry, which `check` reports as unlisted.
#[test]
fn an_entry_without_the_field_accepts_every_class() {
    let e = [entry("robust:m")];
    for r in Class::ALL {
        for s in Class::ALL {
            assert_eq!(check_classes(&e, &[row("robust:m", r, s)]), NONE);
            assert_eq!(check_classes(&e, &[row("robust:other", r, s)]), NONE);
        }
    }
}

#[test]
fn a_class_is_checked_on_the_os_it_is_stated_for() {
    let per_os = |pairs: &[(&str, Class)]| {
        Classes::PerOs(
            pairs
                .iter()
                .map(|(os, c)| ((*os).to_string(), vec![*c]))
                .collect(),
        )
    };
    let e = [classed(
        "robust:m",
        Some(per_os(&[
            ("linux", Class::Timeout),
            ("macos", Class::Error),
        ])),
        None,
    )];
    let rows = [row("robust:m", Class::Ok, Class::Timeout)];
    assert_eq!(check_classes_on(&e, &rows, "linux"), NONE);
    assert_eq!(
        check_classes_on(&e, &rows, "macos")[0].what(),
        "subject class `timeout`, expected `error`"
    );
    // Not named: not checked.
    assert_eq!(check_classes_on(&e, &rows, "freebsd"), NONE);
    // An entry for another OS is not this host's entry at all.
    let mut linux_only = classed(
        "robust:m",
        Some(Classes::Everywhere(vec![Class::Error])),
        None,
    );
    linux_only.platform = Some("linux".into());
    assert_eq!(
        check_classes_on(&[linux_only.clone()], &rows, "macos"),
        NONE
    );
    assert_eq!(check_classes_on(&[linux_only], &rows, "linux").len(), 1);
}

/// A recorded run keeps the expectation beside the entry, in the shape the file has it.
#[test]
fn an_entry_is_recorded_with_its_classes_only_when_it_states_them() {
    let plain = serde_json::to_value(entry("robust:m")).unwrap();
    assert!(plain.get("subject_class").is_none() && plain.get("reference_class").is_none());
    let e =
        robust("subject_class = ['error', 'crash']\nreference_class = { linux = 'ok' }\n").unwrap();
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(v["subject_class"], serde_json::json!(["error", "crash"]));
    assert_eq!(v["reference_class"], serde_json::json!({"linux": ["ok"]}));
    let back: Entry = serde_json::from_value(v).unwrap();
    assert_eq!(
        (back.subject_class, back.reference_class),
        (e.subject_class, e.reference_class)
    );
    // An empty mismatch list leaves `results.json` as it was.
    let o = serde_json::to_value(Outcome::default()).unwrap();
    assert!(o.get("class").is_none(), "{o}");
}

/// Every class a checked-in entry states is for a probe that exists.
#[test]
fn the_checked_in_class_expectations_name_real_robustness_probes() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("comparison/jq/divergences");
    let probes = super::super::robust::parse_probes(include_str!(
        "../../../../../comparison/jq/probes/robust.tsv"
    ))
    .unwrap();
    let classed: Vec<Entry> = load(&dir)
        .unwrap()
        .into_iter()
        .filter(|e| e.subject_class.is_some() || e.reference_class.is_some())
        .collect();
    assert!(!classed.is_empty());
    for e in classed {
        let probe = e.id.strip_prefix("robust:").unwrap();
        assert!(probes.iter().any(|p| p.id == probe), "{}", e.id);
    }
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const BODY: &str = "category='to-triage'\nreason='y'\n";

#[test]
fn load_reads_the_directory_sorted_by_id() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("divergences");
    write(&dir, "README.md", "fields\n");
    write(&dir, ".DS_Store", "x");
    write(&dir, "cli/.DS_Store", "x");
    write(&dir, "features/strftime.1.toml", BODY);
    write(&dir, "cli/b.toml", BODY);
    write(&dir, "cli/a.toml", BODY);
    let ids: Vec<String> = load(&dir).unwrap().into_iter().map(|e| e.id).collect();
    assert_eq!(ids, ["cli:a", "cli:b", "features:strftime/1"]);
}

#[test]
fn load_rejects_stray_files_and_the_old_single_file_ledger() {
    for (rel, what) in [
        ("stray.toml", "a file beside the suites"),
        ("cli/notes.txt", "a non-toml file in a suite"),
        ("cli/sub/a.toml", "a directory in a suite"),
        ("cli/bad name.toml", "a name no id maps to"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("divergences");
        write(&dir, "cli/ok.toml", BODY);
        write(&dir, rel, BODY);
        assert!(load(&dir).is_err(), "{what}");
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("divergences");
    write(&dir, "cli/ok.toml", BODY);
    assert!(load(&dir).is_ok());
    // A rebased branch that brings the old file back is refused.
    std::fs::write(tmp.path().join("divergences.toml"), "").unwrap();
    let err = load(&dir).unwrap_err().to_string();
    assert!(err.contains("one file per entry"), "{err}");
}

#[test]
fn ids_in_lists_this_hosts_probes_of_one_suite_without_the_prefix() {
    let mut other = entry("cli:elsewhere");
    other.platform = Some("not-this-os".into());
    let e = [
        entry("cli:a"),
        entry("cli:b:with-colon"),
        entry("robust:c"),
        other,
    ];
    assert_eq!(ids_in(&e, "cli"), set(&["a", "b:with-colon"]));
    assert_eq!(ids_in(&e, "robust"), set(&["c"]));
    assert!(ids_in(&e, "features").is_empty());
    // `cli` must not match a suite that merely starts with it.
    assert!(ids_in(&[entry("cli-extra:x")], "cli").is_empty());
}

#[test]
fn unchecked_names_other_os_entries_and_suites_that_did_not_run() {
    let mut other = entry("cli:elsewhere");
    other.platform = Some("not-this-os".into());
    let e = [
        entry("cli:a"),
        other,
        entry("since-secondary:add/1"),
        entry("perf:q@1mb"),
    ];
    assert_eq!(
        unchecked(&e, &["cli"]),
        [
            ("cli:elsewhere", "listed for another OS"),
            ("since-secondary:add/1", "its suite was not run"),
            ("perf:q@1mb", "its suite was not run"),
        ]
    );
}

#[test]
fn the_checked_in_ledger_parses() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("comparison/jq/divergences");
    assert!(load(&dir).unwrap().len() >= 10);
}
