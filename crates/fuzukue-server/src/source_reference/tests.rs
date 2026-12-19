use super::*;
use std::fs;
use std::os::unix::fs::symlink;

use fuzukue_server_protocol::source_reference::EvidenceField;
use serde_json::{json, Value};

const CLAIM: &str =
    include_str!("../../../../tests/fixtures/source-reference/literature/pool/claims/tide.md");
const RECORDS: &str =
    include_str!("../../../../tests/fixtures/source-reference/literature/pool/records/harbor.yaml");
const METHOD: &str =
    include_str!("../../../../tests/fixtures/source-reference/method/route/demo/card/compare.md");
const BOOK: &str = include_str!("../../../../tests/fixtures/source-reference/book/pool/datum.md");
const WRITING: &str =
    include_str!("../../../../tests/fixtures/writing-harness/cards/def/def-settled.md");
const SLIDES: &str = include_str!("../../../../tests/fixtures/study-reader/evidence.slides.json");
const STUDY: &str = include_str!("../../../../tests/fixtures/study-reader/garden-pdf.study.md");
const PDF: &[u8] = include_bytes!("../../../../tests/fixtures/study-reader/source.pdf");

struct Project {
    _temp: tempfile::TempDir,
    root: PathBuf,
    scope: SourceScope,
}

impl Project {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("project");
        fs::create_dir(&root).unwrap();
        let scope = SourceScope::open(&root, "harbor").unwrap();
        Self {
            _temp: temp,
            root,
            scope,
        }
    }

    fn write(&self, path: &str, body: impl AsRef<[u8]>) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
}

fn binding(kind: SourceKind, path: &str) -> SourceBinding<'_> {
    SourceBinding {
        id: "fixture",
        kind,
        relative_path: Path::new(path),
        allow_excerpt: true,
    }
}

fn card(id: &str, section: &str) -> SourceLocator {
    SourceLocator::Card {
        id: id.into(),
        section: Some(section.into()),
    }
}

fn locator(json: Value) -> SourceLocator {
    serde_json::from_value(json).unwrap()
}

#[test]
fn literature_resolves_a_claim_section_and_one_record_field() {
    let project = Project::new();
    let claim = binding(SourceKind::Literature, "pool/claims/tide.md");
    let ledger = binding(SourceKind::Literature, "pool/records/harbor.yaml");
    project.write("pool/claims/tide.md", CLAIM);
    project.write("pool/records/harbor.yaml", RECORDS);

    let observation = project
        .scope
        .resolve(&claim, &card("tide", "Observation"), true)
        .unwrap();
    assert_eq!(observation.excerpt(), Some("East was higher at 09:00."));
    let evidence = SourceLocator::Evidence {
        id: "east-reading".into(),
        field: Some(EvidenceField::Finding),
        on: None,
    };
    let record = project.scope.resolve(&ledger, &evidence, true).unwrap();
    assert_eq!(record.excerpt(), Some("East read 12 cm."));
    assert_eq!(
        record.revision(),
        &SourceRevision::from_bytes(RECORDS.as_bytes())
    );
    assert_eq!(
        project
            .scope
            .resolve(&claim, &card("tide", "Unknown"), true),
        Err(Missing)
    );
    project.write("pool/records/harbor.yaml", format!("{RECORDS}{RECORDS}"));
    assert_eq!(
        project.scope.resolve(&ledger, &evidence, false),
        Err(LookupFailure::Ambiguous)
    );
}

#[test]
fn method_reads_the_existing_ask_card_shape() {
    let project = Project::new();
    let name = "route/demo/card/compare.md";
    project.write(name, METHOD.replace('\n', "\r\n"));
    let binding = binding(SourceKind::Method, name);
    let question = locator(json!({"type":"question","id":"compare"}));
    let result = project.scope.resolve(&binding, &question, true).unwrap();
    assert_eq!(result.excerpt(), Some("Do the readings share a datum?"));
    assert_eq!(result.locator(), &question);
    assert_eq!(
        project
            .scope
            .resolve(&binding, &card("difference", "問い"), false),
        Err(Missing)
    );
}

#[test]
fn writing_resolves_a_native_label_and_checks_the_full_revision() {
    let project = Project::new();
    let name = "cards/def/def-settled.md";
    project.write(name, WRITING);
    let binding = binding(SourceKind::Writing, name);
    let result = project
        .scope
        .resolve(&binding, &card("def:settled", "Statement"), true)
        .unwrap();
    assert!(result.excerpt().unwrap().starts_with("A real sequence"));
    assert_eq!(result.locator(), &card("def-settled", "Statement"));
    assert_eq!(
        project
            .scope
            .recheck(&binding, &result, false)
            .unwrap()
            .excerpt(),
        None
    );
    project.write(
        name,
        WRITING.replace("status: gap-free", "status: verified"),
    );
    assert_eq!(project.scope.recheck(&binding, &result, true), Err(Stale));
}

#[test]
fn book_resolves_imported_aliases_and_rejects_ambiguous_sections() {
    let project = Project::new();
    let name = "pool/datum.md";
    project.write(name, BOOK);
    let binding = binding(SourceKind::Book, name);
    let coordinate = card("def:datum", "Body");
    let result = project.scope.resolve(&binding, &coordinate, true).unwrap();
    assert_eq!(result.locator(), &card("datum", "本文"));
    assert_eq!(
        result.excerpt(),
        Some("A datum is the zero used to measure height.")
    );
    project.write(name, format!("{BOOK}\n## Body\nAnother body.\n"));
    assert_eq!(
        project.scope.resolve(&binding, &coordinate, false),
        Err(LookupFailure::Ambiguous)
    );
}

#[test]
fn slide_resolves_question_item_and_bound_evidence_without_notes_or_images() {
    let project = Project::new();
    project.write("demo.slides.json", SLIDES);
    let binding = binding(SourceKind::Slide, "demo.slides.json");
    let question = locator(json!({"type":"question","id":"observations"}));
    let result = project.scope.resolve(&binding, &question, true).unwrap();
    assert_eq!(result.excerpt(), Some("同時刻の水位から何がわかる？"));
    let item = locator(json!({"type":"slide","id":"observations","item":"difference"}));
    assert_eq!(
        project
            .scope
            .resolve(&binding, &item, true)
            .unwrap()
            .excerpt(),
        Some("東は西より 24 cm 高かった。")
    );
    let evidence = locator(json!({
        "type":"evidence","id":"chart","on":{"slide":"observations","item":"difference"}
    }));
    let data =
        serde_json::to_string(&project.scope.resolve(&binding, &evidence, false).unwrap()).unwrap();
    assert!(!data.contains("PRIVATE STAGE SENTINEL"));
    assert!(!data.contains("data:image"));
    let unrelated = locator(json!({
        "type":"evidence","id":"peak","on":{"slide":"observations","item":"difference"}
    }));
    assert_eq!(
        project.scope.resolve(&binding, &unrelated, false),
        Err(Missing)
    );
}

#[test]
fn study_resolves_only_permitted_source_excerpts_without_opening_pdf() {
    let project = Project::new();
    project.write("garden.study.md", STUDY);
    let study = binding(SourceKind::Study, "garden.study.md");
    let quote = |id| locator(json!({"type":"evidence","id":id,"field":"quote"}));
    assert_eq!(
        project.scope.resolve(&study, &quote("dawn"), true),
        Err(Restricted)
    );
    let result = project.scope.resolve(&study, &quote("noon"), true).unwrap();
    assert_eq!(result.excerpt(), Some("The roof tiles had dried."));
    let section = locator(json!({"type":"section","id":"evening"}));
    assert_eq!(
        project
            .scope
            .resolve(&study, &section, false)
            .unwrap()
            .excerpt(),
        None
    );
    let bypass = binding(SourceKind::Text, "garden.study.md");
    assert_eq!(
        project.scope.resolve(
            &bypass,
            &SourceLocator::Utf8Span { start: 0, end: 14 },
            true
        ),
        Err(Restricted)
    );
}

#[test]
fn pdf_validates_page_and_region_without_exporting_the_document() {
    let project = Project::new();
    project.write("source.pdf", PDF);
    let binding = binding(SourceKind::Pdf, "source.pdf");
    let page = locator(json!({
        "type":"pdf_page","page":1,"region":{"left":0.1,"top":0.2,"right":0.4,"bottom":0.5},"figure":"Figure 1"
    }));
    let result = project.scope.resolve(&binding, &page, false).unwrap();
    assert_eq!(result.locator(), &page);
    assert_eq!(result.excerpt(), None);
    assert_eq!(
        project.scope.resolve(&binding, &page, true),
        Err(Restricted)
    );
    assert_eq!(
        project.scope.resolve(
            &binding,
            &locator(json!({"type":"pdf_page","page":999})),
            false
        ),
        Err(Missing)
    );
    assert!(serde_json::from_value::<SourceLocator>(json!({"type":"pdf_page","page":0})).is_err());
    let invalid = locator(json!({
        "type":"pdf_page","page":1,"region":{"left":0.1,"top":0.7,"right":0.4,"bottom":0.5}
    }));
    assert_eq!(
        project.scope.resolve(&binding, &invalid, false),
        Err(Restricted)
    );
}

#[test]
fn utf8_span_checks_boundaries_scope_and_disclosure() {
    let project = Project::new();
    project.write("tide.txt", "A海B");
    let mut binding = binding(SourceKind::Text, "tide.txt");
    let span = SourceLocator::Utf8Span { start: 1, end: 4 };
    let result = project.scope.resolve(&binding, &span, true).unwrap();
    assert_eq!(result.excerpt(), Some("海"));
    assert_eq!(
        project.scope.resolve(
            &binding,
            &SourceLocator::Utf8Span { start: 2, end: 4 },
            false
        ),
        Err(Missing)
    );
    assert_eq!(
        project.scope.resolve(
            &binding,
            &SourceLocator::Utf8Span { start: 1, end: 6 },
            false
        ),
        Err(Missing)
    );
    let other = SourceScope::open(&project.root, "other-project").unwrap();
    assert_eq!(other.recheck(&binding, &result, false), Err(Restricted));
    binding.allow_excerpt = false;
    assert_eq!(
        project.scope.recheck(&binding, &result, true),
        Err(Restricted)
    );
    assert_eq!(
        project
            .scope
            .recheck(&binding, &result, false)
            .unwrap()
            .excerpt(),
        None
    );
    project.write("tide.txt", "x".repeat(1025));
    assert_eq!(
        project.scope.resolve(&binding, &span, true),
        Err(Restricted)
    );
    binding.allow_excerpt = true;
    assert_eq!(
        project.scope.resolve(
            &binding,
            &SourceLocator::Utf8Span {
                start: 0,
                end: 1025
            },
            true
        ),
        Err(Restricted)
    );
}

#[test]
fn filesystem_scope_blocks_traversal_links_sensitive_paths_and_oversize_inputs() {
    let project = Project::new();
    let outside = project.root.parent().unwrap().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("data.txt"), "outside fixture").unwrap();
    symlink(&outside, project.root.join("jump")).unwrap();
    symlink(outside.join("data.txt"), project.root.join("linked.txt")).unwrap();
    project.write(".aws/data.txt", "blocked fixture");
    project.write("credentials.txt", "blocked fixture");
    File::create(project.root.join("large.txt"))
        .unwrap()
        .set_len(TEXT_BYTES as u64 + 1)
        .unwrap();
    let span = SourceLocator::Utf8Span { start: 0, end: 1 };
    for path in [
        "../outside/data.txt",
        "jump/data.txt",
        "linked.txt",
        ".aws/data.txt",
        "credentials.txt",
        "large.txt",
        "ordinary/../large.txt",
        "foo//large.txt",
        "C:\\data.txt",
    ] {
        assert_eq!(
            project
                .scope
                .resolve(&binding(SourceKind::Text, path), &span, true),
            Err(Restricted),
            "{path}"
        );
    }
    // Some managed build sandboxes deny creating any hard link, even in a
    // temporary directory. Where creation succeeds, check the actual read.
    match fs::hard_link(outside.join("data.txt"), project.root.join("hard.txt")) {
        Ok(()) => assert_eq!(
            project
                .scope
                .resolve(&binding(SourceKind::Text, "hard.txt"), &span, true),
            Err(Restricted)
        ),
        Err(error) => assert_eq!(error.kind(), io::ErrorKind::PermissionDenied),
    }
    let absolute = outside.join("data.txt");
    assert_eq!(
        project.scope.resolve(
            &binding(SourceKind::Text, absolute.to_str().unwrap()),
            &span,
            true
        ),
        Err(Restricted)
    );
    assert_eq!(
        project
            .scope
            .resolve(&binding(SourceKind::Text, "absent.txt"), &span, true),
        Err(Missing)
    );
    assert!(matches!(
        SourceScope::open(&project.root.join("jump"), "test"),
        Err(Restricted)
    ));
}

#[test]
fn reference_wire_round_trip_and_version_bounds() {
    let reference = SourceReference::new(
        "harbor".into(),
        "reading".into(),
        SourceKind::Text,
        SourceRevision::from_bytes(b"abc"),
        SourceLocator::Utf8Span { start: 0, end: 3 },
        Some("abc".into()),
    )
    .unwrap();
    let value = serde_json::to_value(&reference).unwrap();
    assert_eq!(value["version"], 1);
    assert_eq!(
        value["revision"],
        SourceRevision::from_bytes(b"abc").as_str()
    );
    assert_eq!(
        serde_json::from_value::<SourceReference>(value.clone()).unwrap(),
        reference
    );
    for (key, invalid) in [
        ("version", json!(2)),
        ("scope", json!("a/b")),
        ("source", json!("x".repeat(257))),
        ("revision", json!("bad")),
        ("excerpt", json!("x".repeat(1025))),
        ("locator", json!({"type":"utf8_span","start":3,"end":1})),
        (
            "locator",
            json!({"type":"utf8_span","start":0,"end":1,"private_path":"dummy"}),
        ),
        ("kind", json!("pdf")),
        ("path", json!("unexpected")),
    ] {
        let mut invalid_reference = value.clone();
        invalid_reference[key] = invalid;
        assert!(
            serde_json::from_value::<SourceReference>(invalid_reference).is_err(),
            "{key}"
        );
    }
}

#[test]
fn cli_status_and_recheck_are_bounded_and_ignore_cached_text() {
    let project = Project::new();
    project.write("tide.txt", "Harbor at dawn");
    let run = |path, recheck, excerpt, input: &[u8]| {
        let options = CliOptions {
            root: &project.root,
            path: Path::new(path),
            kind: "text",
            scope: None,
            id: None,
            excerpt,
            recheck,
        };
        let mut output = Vec::new();
        cli(options, input, &mut output).unwrap();
        assert!(!std::str::from_utf8(&output)
            .unwrap()
            .contains(project.root.to_str().unwrap()));
        serde_json::from_slice::<Value>(&output).unwrap()
    };
    let span = br#"{"type":"utf8_span","start":0,"end":6}"#;
    let resolved = run("tide.txt", false, true, span);
    assert_eq!(resolved["reference"]["excerpt"], "Harbor");
    let mut forged = resolved["reference"].clone();
    forged["excerpt"] = json!("synthetic cached text");
    let input = serde_json::to_vec(&forged).unwrap();
    let rechecked = run("tide.txt", true, false, &input);
    assert_eq!(rechecked["status"], "resolved");
    assert!(rechecked["reference"].get("excerpt").is_none());
    assert_eq!(
        run("tide.txt", true, true, &input)["reference"]["excerpt"],
        "Harbor"
    );
    project.write("tide.txt", "Harbor at noon");
    assert_eq!(
        run("tide.txt", true, true, &input),
        json!({"status":"stale"})
    );
    assert_eq!(
        run("absent.txt", false, false, span),
        json!({"status":"missing"})
    );
    assert_eq!(
        run("../hidden.txt", false, true, span),
        json!({"status":"restricted"})
    );
    assert_eq!(
        run("tide.txt", false, false, &vec![b' '; 16 * 1024 + 1]),
        json!({"status":"restricted"})
    );
}
