use super::*;
use crate::source_reference::SourceKind;
use fuzukue_reading::deck;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

const STUDY: &str = include_str!("../../../../fuzukue-reading/examples/references.study.md");
const EXPANDED: &str = include_str!("../../../../fuzukue-reading/examples/references.slides.json");
const METHOD: &str = include_str!(
    "../../../../../tests/fixtures/source-reference/method/route/demo/card/compare.md"
);
const LEDGER: &str = include_str!(
    "../../../../../tests/fixtures/source-reference/literature/pool/records/harbor.yaml"
);
const BOOK: &str =
    include_str!("../../../../../tests/fixtures/source-reference/book/pool/datum.md");
const WRITING: &str =
    include_str!("../../../../../tests/fixtures/writing-harness/cards/def/def-settled.md");
const PDF_STUDY: &str =
    include_str!("../../../../../tests/fixtures/study-reader/garden-pdf.study.md");
const PDF: &[u8] = include_bytes!("../../../../../tests/fixtures/study-reader/source.pdf");
const EVIDENCE: &str =
    include_str!("../../../../../tests/fixtures/study-reader/evidence.slides.json");

struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    scope: SourceScope,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let scope = SourceScope::open(&root, "fixture").unwrap();
        Self {
            _dir: dir,
            root,
            scope,
        }
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.root.join(name), bytes).unwrap();
    }

    fn run(&self, bindings: &[SourceBinding<'_>], operation: Operation, request: Value) -> Report {
        super::run(
            &self.scope,
            bindings,
            operation,
            serde_json::from_value(request).unwrap(),
        )
        .unwrap()
    }
}

fn bind<'a>(id: &'a str, kind: SourceKind, name: &'a str) -> SourceBinding<'a> {
    SourceBinding {
        id,
        kind,
        relative_path: Path::new(name),
        allow_excerpt: true,
    }
}

fn at(source: &str, locator: Value) -> Value {
    json!({"source": source, "locator": locator})
}

fn section(id: &str) -> Value {
    at("study", json!({"type": "section", "id": id}))
}

fn item(source: &str, id: &str, item: &str) -> Value {
    at(source, json!({"type": "slide", "id": id, "item": item}))
}

fn get(report: &Report, point: Value) -> &Finding {
    let point: Point = serde_json::from_value(point).unwrap();
    report
        .points
        .iter()
        .find(|finding| finding.point == point)
        .unwrap()
}

#[test]
fn native_compact_and_expanded_decks_trace_both_directions() {
    let project = Project::new();
    let compact = deck::from_study_evidence(
        STUDY,
        r#"{"version":1,"section":"chart","purpose":"Compare the readings."}"#,
        |_| panic!("no image requested"),
    )
    .unwrap();
    let expanded = deck::enrich(
        deck::parse(EXPANDED).unwrap(),
        STUDY,
        r#"{"version":1,"items":[
            {"slide":"compare","item":"point","sections":["log","chart"]},
            {"slide":"next","item":"point","sections":["chart"]}
        ]}"#,
        |_| panic!("no image requested"),
    )
    .unwrap();
    let compact = deck::to_json(&compact).unwrap();
    let expanded = deck::to_json(&expanded).unwrap();
    for (path, data) in [
        ("compact.slides.json", compact.as_str()),
        ("expanded.slides.json", expanded.as_str()),
        ("harbor.study.md", STUDY),
    ] {
        project.write(path, data);
    }
    let bindings = [
        bind("compact", SourceKind::Slide, "compact.slides.json"),
        bind("expanded", SourceKind::Slide, "expanded.slides.json"),
        bind("study", SourceKind::Study, "harbor.study.md"),
    ];
    let forward = project.run(
        &bindings,
        Operation::Forward,
        json!({"seeds":[section("chart")]}),
    );
    assert_eq!(forward.files_checked, 3);
    assert_eq!(
        forward.bytes_read,
        STUDY.len() + compact.len() + expanded.len()
    );
    assert_eq!(
        get(&forward, item("expanded", "next", "point")).page,
        Some(2)
    );
    assert_eq!(
        get(&forward, item("compact", "chart:1", "observation")).page,
        Some(1)
    );
    assert!(forward
        .links
        .iter()
        .any(|edge| edge.reason == Reason::NativeItemEvidence));
    assert!(forward
        .links
        .iter()
        .any(|edge| edge.reason == Reason::LegacyStudy));
    assert!(forward
        .links
        .iter()
        .all(|edge| edge.status == Status::Unknown));

    let page = at("expanded", json!({"type":"slide","id":"compare"}));
    let reverse = project.run(&bindings, Operation::Reverse, json!({"seeds":[page]}));
    assert_eq!(get(&reverse, section("chart")).page, Some(7));
    assert_eq!(get(&reverse, section("log")).page, Some(4));
    assert!(get(&reverse, section("log"))
        .current
        .as_ref()
        .unwrap()
        .selection
        .is_none());
    assert!(reverse
        .gaps
        .iter()
        .any(|gap| gap.reason == Reason::UnboundPdf));
    assert!(!serde_json::to_string(&reverse)
        .unwrap()
        .contains("除外する原文"));
}

#[test]
fn recorded_study_change_keeps_unchanged_siblings_and_old_versions() {
    let project = Project::new();
    project.write("harbor.study.md", STUDY);
    let bindings = [bind("study", SourceKind::Study, "harbor.study.md")];
    let seeds = json!([section("chart"), section("method"), section("log")]);
    let recorded = project.run(&bindings, Operation::Record, json!({"seeds":seeds}));
    assert!(recorded
        .points
        .iter()
        .all(|finding| finding.status == Status::Recorded));
    let baseline: Vec<_> = recorded
        .points
        .iter()
        .map(|finding| &finding.current)
        .collect();
    project.write(
        "harbor.study.md",
        STUDY.replace("実測は一日分", "実測は二日分"),
    );
    let changed = project.run(
        &bindings,
        Operation::Recheck,
        json!({"seeds":seeds,"baseline":baseline}),
    );
    assert_eq!(
        get(&changed, section("chart")).reason,
        Reason::SelectionChanged
    );
    assert_eq!(get(&changed, section("method")).status, Status::Unchanged);
    assert_eq!(
        get(&changed, section("method")).reason,
        Reason::SelectionMatches
    );
    let restricted_text = get(&changed, section("log"));
    assert_eq!(restricted_text.reason, Reason::RevisionChanged);
    assert!(restricted_text
        .current
        .as_ref()
        .unwrap()
        .selection
        .is_none());
    assert_ne!(
        restricted_text.previous_revision.as_ref().unwrap(),
        restricted_text
            .current
            .as_ref()
            .unwrap()
            .reference
            .revision()
    );
    assert_eq!(changed.files_checked, 1);

    let old = recorded.points[0]
        .current
        .as_ref()
        .unwrap()
        .reference
        .clone();
    assert_eq!(
        project.scope.recheck(&bindings[0], &old, false),
        Err(LookupFailure::Stale)
    );
    let legacy = project.run(
        &bindings,
        Operation::Recheck,
        json!({
            "seeds":[section("chart")], "baseline":[{"reference":old}]
        }),
    );
    assert_eq!(legacy.points[0].reason, Reason::RevisionChanged);
}

#[test]
fn section_recheck_reaches_a_consumer_that_cites_only_a_quote() {
    let project = Project::new();
    project.write("harbor.study.md", STUDY);
    project.write("compare.md", METHOD);
    let bindings = [
        bind("study", SourceKind::Study, "harbor.study.md"),
        bind("method", SourceKind::Method, "compare.md"),
    ];
    let quote = at(
        "study",
        json!({"type":"evidence","id":"chart","field":"quote"}),
    );
    let method = at("method", json!({"type":"question","id":"compare"}));
    let recorded = project.run(
        &bindings,
        Operation::Record,
        json!({"seeds":[section("chart"),section("method")]}),
    );
    assert_eq!(recorded.files_checked, 1);
    let baseline: Vec<_> = recorded
        .points
        .iter()
        .map(|finding| &finding.current)
        .collect();
    project.write(
        "harbor.study.md",
        STUDY.replace("the same datum", "a common datum"),
    );
    let report = project.run(
        &bindings,
        Operation::Recheck,
        json!({
            "seeds":[section("chart"),section("method")],
            "links":[{"dependent":method,"source":quote}],
            "baseline":baseline
        }),
    );
    assert_eq!(get(&report, section("chart")).status, Status::Changed);
    assert_eq!(get(&report, section("method")).status, Status::Unchanged);
    assert_eq!(get(&report, method).status, Status::Unknown);
    assert!(report
        .links
        .iter()
        .any(|edge| edge.reason == Reason::EvidenceSelection));
}

#[test]
fn versioned_citation_card_aliases_cycles_and_edge_dedup() {
    let project = Project::new();
    for (path, data) in [
        ("compare.md", METHOD),
        ("harbor.yaml", LEDGER),
        ("datum.md", BOOK),
        ("def-settled.md", WRITING),
    ] {
        project.write(path, data);
    }
    let bindings = [
        bind("method", SourceKind::Method, "compare.md"),
        bind("ledger", SourceKind::Literature, "harbor.yaml"),
        bind("book", SourceKind::Book, "datum.md"),
        bind("writing", SourceKind::Writing, "def-settled.md"),
    ];
    let method = at("method", json!({"type":"question","id":"compare"}));
    let ledger = at(
        "ledger",
        json!({"type":"evidence","id":"east-reading","field":"finding"}),
    );
    let book = at(
        "book",
        json!({"type":"card","id":"def:datum","section":"Body"}),
    );
    let writing = at(
        "writing",
        json!({"type":"card","id":"def:settled","section":"Statement"}),
    );
    let coordinate = serde_json::from_value::<Point>(ledger.clone())
        .unwrap()
        .locator;
    let citation = project
        .scope
        .resolve(&bindings[1], &coordinate, true)
        .unwrap();
    let links = json!([
        {"dependent":method,"source":citation},
        {"dependent":method,"source":citation},
        {"dependent":book,"source":method},
        {"dependent":writing,"source":book},
        {"dependent":book,"source":writing}
    ]);
    let back = project.run(
        &bindings,
        Operation::Reverse,
        json!({"seeds":[writing],"links":links}),
    );
    assert_eq!((back.points.len(), back.links.len()), (5, 5));
    assert_eq!(
        back.links
            .iter()
            .filter(|edge| edge.status == Status::Unchanged)
            .count(),
        1
    );
    assert_eq!(
        get(&back, method.clone()).question.as_deref(),
        Some("compare")
    );
    assert_eq!(
        get(
            &back,
            at("book", json!({"type":"card","id":"datum","section":"本文"}))
        )
        .status,
        Status::Unknown
    );
    assert!(!serde_json::to_string(&back)
        .unwrap()
        .contains(citation.excerpt().unwrap()));

    project.write("harbor.yaml", LEDGER.replace("12 cm", "13 cm"));
    let forward = project.run(
        &bindings,
        Operation::Forward,
        json!({"seeds":[ledger],"links":links}),
    );
    assert_eq!((forward.points.len(), forward.links.len()), (4, 4));
    assert_eq!(forward.links[0].status, Status::Changed);
    assert_eq!(
        forward.links[0].recorded_revision.as_ref(),
        Some(citation.revision())
    );
}

#[test]
fn missing_ambiguous_denied_and_no_known_edge_are_distinct() {
    let project = Project::new();
    project.write("valid.study.md", STUDY);
    std::os::unix::fs::symlink("valid.study.md", project.root.join("linked.study.md")).unwrap();
    project.write("harbor.yaml", format!("{LEDGER}{LEDGER}"));
    let bindings = [
        bind("study", SourceKind::Study, "valid.study.md"),
        bind("absent", SourceKind::Study, "missing.study.md"),
        bind("ledger", SourceKind::Literature, "harbor.yaml"),
        bind("denied", SourceKind::Study, "linked.study.md"),
        bind("absolute", SourceKind::Study, "/not-granted.study.md"),
    ];
    let select = |file| at(file, json!({"type":"section","id":"chart"}));
    let ledger = at("ledger", json!({"type":"evidence","id":"east-reading"}));
    let report = project.run(&bindings, Operation::Reverse, json!({"seeds":[
        select("study"),select("absent"),select("denied"),select("absolute"),select("unbound"),ledger,section("nonexistent")
    ]}));
    assert!(report.links.is_empty());
    for (point, status) in [
        (select("study"), Status::Unknown),
        (select("absent"), Status::Missing),
        (select("denied"), Status::Restricted),
        (select("absolute"), Status::Restricted),
        (select("unbound"), Status::Restricted),
        (ledger, Status::Ambiguous),
        (section("nonexistent"), Status::Missing),
    ] {
        assert_eq!(get(&report, point).status, status);
    }
    assert_eq!(report.unavailable.len(), 3);
    assert_eq!(report.bytes_read, STUDY.len() + LEDGER.len() * 2);
}

#[test]
fn pdf_native_page_links_require_exact_grants_even_for_missing_files() {
    let project = Project::new();
    project.write("garden.study.md", PDF_STUDY);
    project.write("source.pdf", PDF);
    let bindings = [
        bind("study", SourceKind::Study, "garden.study.md"),
        bind("pdf", SourceKind::Pdf, "source.pdf"),
        bind("missing-pdf", SourceKind::Pdf, "missing.pdf"),
    ];
    let report = project.run(
        &bindings,
        Operation::Reverse,
        json!({"seeds":[section("noon"),section("evening")]}),
    );
    let pdf = at("pdf", json!({"type":"pdf_page","page":2}));
    assert_eq!(get(&report, pdf).page, Some(2));
    assert_eq!(
        get(
            &report,
            at("missing-pdf", json!({"type":"pdf_page","page":1}))
        )
        .status,
        Status::Missing
    );
    assert!(report
        .links
        .iter()
        .any(|edge| edge.reason == Reason::StudyPdf && edge.status == Status::Missing));
    let report = project.run(
        &bindings[..1],
        Operation::Reverse,
        json!({"seeds":[section("noon")]}),
    );
    assert_eq!(report.gaps[0].reason, Reason::UnboundPdf);
}

#[test]
fn reader_override_legacy_fallback_and_question_keep_their_coordinates() {
    let project = Project::new();
    project.write("reader.slides.json", EVIDENCE);
    let deck: Value = serde_json::from_str(EVIDENCE).unwrap();
    let study = format!("```fuzukue-study\n{}\n```\n", deck["evidence_study"]);
    project.write("one.study.md", &study);
    project.write("two.study.md", &study);
    let bindings = [
        bind("reader", SourceKind::Slide, "reader.slides.json"),
        bind("one", SourceKind::Study, "one.study.md"),
        bind("two", SourceKind::Study, "two.study.md"),
    ];
    let check = item("reader", "method", "check");
    let question = at("reader", json!({"type":"question","id":"method"}));
    let reverse = project.run(
        &bindings,
        Operation::Reverse,
        json!({"seeds":[check, question]}),
    );
    assert_eq!(
        get(&reverse, item("reader", "method", "question"))
            .question
            .as_deref(),
        Some("method")
    );
    let ids = |point: &Value| {
        let point: Point = serde_json::from_value(point.clone()).unwrap();
        reverse
            .links
            .iter()
            .filter(|edge| edge.dependent == point)
            .map(|edge| match &edge.source.locator {
                SourceLocator::Evidence { id, .. } => id.as_str(),
                _ => panic!("expected embedded evidence"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&check), ["peak", "chart"]);
    assert_eq!(ids(&item("reader", "method", "question")), ["method"]);
    assert_eq!(reverse.gaps.len(), 3);
    assert!(reverse
        .gaps
        .iter()
        .all(|gap| gap.status == Status::Ambiguous));
}

#[test]
fn cli_accepts_phase_four_references_and_requires_current_bindings_and_rights() {
    let project = Project::new();
    project.write("harbor.study.md", STUDY);
    let request = json!({"seeds":[section("chart")]});
    let mut output = Vec::new();
    cli::run(
        &project.root,
        &[
            "record",
            "--scope",
            "fixture",
            "--bind",
            "study=study:harbor.study.md",
        ],
        request.to_string().as_bytes(),
        &mut output,
    )
    .unwrap();
    let response: Value = serde_json::from_slice(&output).unwrap();
    let current = &response["report"]["points"][0]["current"];
    assert_eq!(current["reference"]["version"], 1);
    assert!(current.get("selection").is_none());
    let phase_four: SourceReference = serde_json::from_value(current["reference"].clone()).unwrap();
    let binding = bind("study", SourceKind::Study, "harbor.study.md");
    assert!(project.scope.recheck(&binding, &phase_four, false).is_ok());
    let denied = project.run(
        &[],
        Operation::Recheck,
        json!({
            "seeds":[section("chart")], "baseline":[current]
        }),
    );
    assert_eq!(denied.points[0].status, Status::Restricted);
    let mut wrong_scope = current.clone();
    wrong_scope["reference"]["scope"] = json!("another-project");
    let request =
        serde_json::from_value(json!({"seeds":[section("chart")],"baseline":[wrong_scope]}))
            .unwrap();
    assert!(matches!(
        super::run(&project.scope, &[binding], Operation::Recheck, request),
        Err(Restricted)
    ));
}
