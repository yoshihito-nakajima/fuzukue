//! Bundled research skills and the native card data used by method readers.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use anyhow::{bail, ensure, Context, Result};
use fuzukue_cards::{workspace_paths, Graph, Severity};
use serde::Serialize;

// List public assets explicitly so local corpus files never enter a binary.
macro_rules! assets {
    ($($path:literal),+ $(,)?) => {
        &[$(($path, include_bytes!(concat!("../../../skills/", $path)).as_slice())),+]
    };
}

const ASSETS: &[(&str, &[u8])] = assets![
    "book-harness/SKILL.md",
    "book-harness/references/source-reference.md",
    "literature-harness/SKILL.md",
    "literature-harness/references/inhibitor.md",
    "literature-harness/references/source-reference.md",
    "slide-harness/SKILL.md",
    "slide-harness/references/native-slides.md",
    "slide-harness/references/source-impact.md",
    "slide-harness/references/source-reference.md",
    "method-harness/SKILL.md",
    "method-harness/assets/native-check.toml",
    "method-harness/assets/native-preview-scripts.html",
    "method-harness/assets/native-preview.css",
    "method-harness/assets/native-reader.html",
    "method-harness/assets/native.toml",
    "method-harness/agents/openai.yaml",
    "method-harness/references/harness.md",
    "method-harness/references/source-reference.md",
    "paper-structure/SKILL.md",
    "paper-structure/agents/openai.yaml",
    "paper-writing/SKILL.md",
    "paper-writing/references/manuscript-conventions.md",
    "paper-writing/references/style-corpus.md",
    "writing-harness/SKILL.md",
    "writing-harness/agents/openai.yaml",
    "writing-harness/assets/card-templates/en/definition.md",
    "writing-harness/assets/card-templates/en/explanation.md",
    "writing-harness/assets/card-templates/en/proposition.md",
    "writing-harness/assets/card-templates/ja/definition.md",
    "writing-harness/assets/card-templates/ja/explanation.md",
    "writing-harness/assets/card-templates/ja/proposition.md",
    "writing-harness/assets/comment-layer.js",
    "writing-harness/assets/native-reader.html",
    "writing-harness/assets/native-viewer.html",
    "writing-harness/assets/native.toml",
    "writing-harness/assets/review-README.md",
    "writing-harness/assets/template/harness.toml",
    "writing-harness/assets/template/story.md",
    "writing-harness/assets/template/structure.yaml",
    "writing-harness/assets/template/style.toml",
    "writing-harness/assets/template/vocab.toml",
    "writing-harness/references/cards.md",
    "writing-harness/references/harnesses.md",
    "writing-harness/references/outputs-and-editor.md",
    "writing-harness/references/review-loop.md",
    "writing-harness/references/source-reference.md",
];

const FAMILIES: &[&str] = &["book", "literature", "method", "slide", "writing"];
mod worker;
mod audit;

pub(crate) fn stage(dir: &Path) -> Result<()> {
    for (name, bytes) in ASSETS {
        let destination = dir.join(name);
        fs::create_dir_all(destination.parent().unwrap())?;
        fs::write(destination, bytes)?;
    }
    let executable = std::env::current_exe()?;
    let executable = executable.to_str().context("Server executable path is not UTF-8")?;
    for family in FAMILIES {
        fs::write(dir.join(format!("{family}-harness")).join("fuzukue-server-path.txt"), executable)?;
    }
    Ok(())
}

#[derive(Serialize)]
struct BookFact<'a> {
    title: &'a str,
    path: &'a Path,
    statement: &'a str,
    proof_id: &'a str,
    proof: &'a str,
    requires: Vec<&'a str>,
}

fn book_facts(graph: &Graph) -> Result<BTreeMap<&str, BookFact<'_>>> {
    let local = || graph.cards.values().filter(|card| !card.external);
    let mut author_proofs = BTreeMap::new();
    for proof in local().filter(|card| {
        matches!(card.kind.as_str(), "explanation" | "expl") && card.role.as_deref() == Some("proof")
    }) {
        for id in &proof.explains {
            ensure!(author_proofs.insert(id.as_str(), proof).is_none(), "multiple author proofs for {id}");
        }
    }
    let mut facts = BTreeMap::new();
    for card in local() {
        let Some(statement) = card.statement.as_ref().filter(|part| !part.text.trim().is_empty()) else {
            continue;
        };
        let author = author_proofs.get(card.id.as_str()).copied();
        let proof = author
            .and_then(|card| card.prose.as_ref().map(|part| (card.id.as_str(), part.text.as_str())))
            .or_else(|| card.proof.as_ref().map(|part| (card.id.as_str(), part.text.as_str())));
        let (proof_id, proof) = proof.unwrap_or_default();
        let requires = card.links.iter().chain(author.into_iter().flat_map(|proof| &proof.links))
            .filter(|link| link.rel == "requires").map(|link| link.to.as_str()).collect();
        facts.insert(card.id.as_str(), BookFact {
            title: &card.title,
            path: &card.path,
            statement: &statement.text,
            proof_id,
            proof,
            requires,
        });
    }
    Ok(facts)
}

fn load_book_graph(workspace: &Path, deck: &Path) -> Result<Graph> {
    let workspace = workspace.canonicalize()?;
    let deck = workspace_paths::resolve(&workspace, &workspace, deck)?;
    ensure!(deck.is_dir(), "deck is not a directory: {}", deck.display());
    let graph = Graph::open_local_in_workspace(&deck, &workspace)?;
    if let Some(issue) = graph.diagnostics.iter().find(|issue| issue.severity == Severity::Error) {
        bail!("{}: {}", issue.path.display(), issue.message);
    }
    Ok(graph)
}

fn load_book_facts(workspace: &Path, deck: &Path) -> Result<serde_json::Value> {
    Ok(serde_json::to_value(book_facts(&load_book_graph(workspace, deck)?)?)?)
}

mod native;
pub(crate) use native::{method_source_card, writing_source_card};

pub fn cli(args: impl Iterator<Item = OsString>) -> Result<()> {
    let args: Vec<_> = args.collect();
    if matches!(args.first().and_then(|value| value.to_str()), Some("studio" | "read-batch" | "book" | "literature" | "method" | "slide" | "writing" | "comment-layer" | "source-reference" | "source-impact")) {
        let status = native::dispatch(&args);
        if status != 0 {
            std::process::exit(status);
        }
        return Ok(());
    }
    let usage = native::USAGE;
    match args.as_slice() {
        [flag] if flag == OsStr::new("--help") => println!("{usage}"),
        [command, options @ ..] if command == OsStr::new("audit-skills") => audit::check(options)?,
        [command, family, rest @ ..] if command == OsStr::new("guide") && rest.len() <= 1 => {
            let bytes = worker::guide(family, rest.first().map(OsString::as_os_str))?;
            io::stdout().lock().write_all(bytes)?;
        }
        [command, dir] if command == OsStr::new("export-worker-skills") => worker::export(Path::new(dir), None)?,
        [command, dir, flag, launcher] if command == OsStr::new("export-worker-skills") && flag == OsStr::new("--launcher") => {
            worker::export(Path::new(dir), Some(Path::new(launcher)))?;
        }
        [command, dir] if command == OsStr::new("export-skills") => {
            let dir = Path::new(dir);
            fs::create_dir(dir).with_context(|| format!("create {}", dir.display()))?;
            stage(dir)?;
        }
        [command, workspace, deck] if command == OsStr::new("cards") => {
            let graph = load_book_graph(Path::new(workspace), Path::new(deck))?;
            serde_json::to_writer(std::io::stdout().lock(), &book_facts(&graph)?)?;
        }
        _ => bail!("{usage}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_impact_and_reference_guides_are_exported_audited_and_loaded_on_demand() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let assets = root.join("skills");
        let workers = root.join("workers");
        fs::create_dir(&assets).unwrap();
        stage(&assets).unwrap();
        worker::export(&workers, None).unwrap();
        let args = [
            "--assets".into(), assets.clone().into_os_string(),
            "--workers".into(), workers.clone().into_os_string(),
        ];
        audit::check(&args).unwrap();
        let reference = "references/source-reference.md";
        for family in FAMILIES {
            let name = format!("{family}-harness");
            let skill = worker::guide(OsStr::new(family), None).unwrap();
            let detail = worker::guide(OsStr::new(family), Some(OsStr::new(reference))).unwrap();
            assert_eq!(fs::read(assets.join(&name).join(reference)).unwrap(), detail);
            let route = format!("guide {family} {reference}");
            assert!(std::str::from_utf8(skill).unwrap().contains(&route));
            let worker = fs::read_to_string(workers.join(&name).join("SKILL.md")).unwrap();
            assert!(worker.contains(&route));
            assert!(worker.len() < 2048);
            assert!(!worker.contains("printf"));
            assert!(!workers.join(&name).join(reference).exists());
        }
        let impact = "references/source-impact.md";
        let detail = worker::guide(OsStr::new("slide"), Some(OsStr::new(impact))).unwrap();
        assert_eq!(fs::read(assets.join("slide-harness").join(impact)).unwrap(), detail);
        assert!(!workers.join("slide-harness").join(impact).exists());
        for root in [&assets, &workers] {
            let skill = fs::read_to_string(root.join("slide-harness/SKILL.md")).unwrap();
            assert!(skill.contains("guide slide references/source-impact.md"));
            assert!(!skill.contains("--allow-fingerprint"));
        }
        fs::write(assets.join("book-harness").join(reference), b"changed").unwrap();
        assert!(audit::check(&args).is_err());
    }

    #[test]
    fn literature_reference_and_slide_reference_match_exports_and_stay_on_demand() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let assets = root.join("skills");
        let workers = root.join("workers");
        let launcher = root.join("worker launcher");
        fs::write(&launcher, "").unwrap();
        stage(&assets).unwrap();
        worker::export(&workers, Some(&launcher)).unwrap();
        audit::check(&[
            "--assets".into(),
            assets.clone().into_os_string(),
            "--workers".into(),
            workers.clone().into_os_string(),
            "--launcher".into(),
            launcher.into_os_string(),
        ])
        .unwrap();

        let literature = OsStr::new("literature");
        let reference = "references/inhibitor.md";
        let guide = worker::guide(literature, Some(OsStr::new(reference))).unwrap();
        let full = assets.join("literature-harness");
        assert_eq!(fs::read(full.join(reference)).unwrap(), guide);
        let default = worker::guide(literature, None).unwrap();
        assert_eq!(fs::read(full.join("SKILL.md")).unwrap(), default);
        let default = std::str::from_utf8(default).unwrap();
        assert!(default.contains("[the inhibitor guide](references/inhibitor.md)"));
        assert!(default.contains("## Reading evidence"));

        let guide = std::str::from_utf8(guide).unwrap();
        let case_rules = [
            "Tocris", "bibliographic_leads", "DEG", "問い01", "問い02", "問い03", "rights_note",
            "七群", "not_measured", "IC50",
        ];
        let slide = OsStr::new("slide");
        let slide_reference = "references/native-slides.md";
        let slide_guide = worker::guide(slide, Some(OsStr::new(slide_reference))).unwrap();
        let full = assets.join("slide-harness");
        assert_eq!(fs::read(full.join(slide_reference)).unwrap(), slide_guide);
        let slide_default = worker::guide(slide, None).unwrap();
        assert_eq!(fs::read(full.join("SKILL.md")).unwrap(), slide_default);
        let slide_default = std::str::from_utf8(slide_default).unwrap();
        assert!(slide_default.contains("(references/native-slides.md)"));
        assert!(slide_default.contains("export DECK --out OUTPUT.tex"));
        assert!(guide.contains("guide slide references/native-slides.md"));

        let slide_guide = std::str::from_utf8(slide_guide).unwrap();
        let slide_rules = ["evidence_study", "evidence_figures", "evidence_sections"];
        for rule in slide_rules {
            assert!(slide_guide.contains(rule), "slide guide lost {rule}");
            assert!(!slide_default.contains(rule), "default slide skill includes {rule}");
        }
        for rule in case_rules {
            assert!(guide.contains(rule), "guide lost {rule}");
            assert!(!default.contains(rule), "default skill includes {rule}");
            assert!(!slide_default.contains(rule), "default slide skill includes {rule}");
            assert!(!slide_guide.contains(rule), "slide guide includes {rule}");
        }
        for family in FAMILIES {
            let dir = workers.join(format!("{family}-harness"));
            let text = fs::read_to_string(dir.join("SKILL.md")).unwrap();
            assert_eq!(dir.read_dir().unwrap().count(), 1);
            assert!(text.len() < 2048, "{family} worker exceeds the size budget");
            assert_eq!(
                text.contains("guide literature references/inhibitor.md"),
                *family == "literature",
            );
            assert_eq!(
                text.contains("guide slide references/native-slides.md"),
                *family == "slide",
            );
            for rule in case_rules {
                assert!(!text.contains(rule), "{family} worker includes {rule}");
            }
            for rule in slide_rules {
                assert!(!text.contains(rule), "{family} worker includes {rule}");
            }
        }
        assert!(worker::guide(OsStr::new("writing"), Some(OsStr::new(reference))).is_err());
        assert!(worker::guide(literature, Some(OsStr::new(slide_reference))).is_err());
        assert!(worker::guide(slide, Some(OsStr::new(reference))).is_err());
        assert!(worker::guide(literature, Some(OsStr::new("references/../SKILL.md"))).is_err());
        assert!(worker::guide(OsStr::new("writing"), Some(OsStr::new("references/cards.md"))).is_ok());
    }
}
